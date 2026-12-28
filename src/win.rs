//! Thin wrappers around the Windows calls the booster and engine need.

use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE, WAIT_TIMEOUT};
use windows_sys::Win32::Storage::FileSystem::CreateFileW;
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentProcess, GetCurrentThread, ReleaseMutex, ResetEvent, SetEvent,
    SetPriorityClass, SetThreadPriority, WaitForSingleObject, BELOW_NORMAL_PRIORITY_CLASS,
    THREAD_MODE_BACKGROUND_BEGIN, THREAD_MODE_BACKGROUND_END,
};

pub const GENERIC_READ: u32 = 0x8000_0000;
const FILE_READ_ATTRIBUTES: u32 = 0x80;
const SHARE_ALL: u32 = 7; // read, write and delete
const OPEN_EXISTING: u32 = 3;
pub const FILE_FLAG_NO_BUFFERING: u32 = 0x2000_0000;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FSCTL_GET_RETRIEVAL_POINTERS: u32 = 0x90073;
const IOCTL_DISK_PERFORMANCE: u32 = 0x70020;
const ERROR_MORE_DATA: u32 = 234;

pub fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}

pub fn wide_str(text: &str) -> Vec<u16> {
    wide(OsStr::new(text))
}

/// An absolute path in the \\?\ form, so paths longer than 260 characters work.
pub fn long_path(path: &Path) -> Vec<u16> {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let text = abs.as_os_str();
    let units: Vec<u16> = text.encode_wide().collect();
    let starts_with_slashes = units.len() >= 2 && units[0] == b'\\' as u16 && units[1] == b'\\' as u16;
    let mut out: Vec<u16> = if starts_with_slashes { Vec::new() } else { "\\\\?\\".encode_utf16().collect() };
    out.extend(units);
    out.push(0);
    out
}

/// A handle closed when dropped.
pub struct Handle(pub HANDLE);

impl Handle {
    pub fn valid(&self) -> bool {
        !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        if self.valid() {
            unsafe { CloseHandle(self.0) };
        }
    }
}

// The handles here are only used from one thread at a time.
unsafe impl Send for Handle {}

pub fn open(path: &Path, access: u32, flags: u32) -> Handle {
    let name = long_path(path);
    Handle(unsafe { CreateFileW(name.as_ptr(), access, SHARE_ALL, null(), OPEN_EXISTING, flags, null_mut()) })
}

/// Opens a file without buffering, which makes Windows drop it from the file cache.
/// Returns false if the file couldn't be opened.
pub fn purge_from_cache(path: &Path) -> bool {
    open(path, GENERIC_READ, FILE_FLAG_NO_BUFFERING).valid()
}

/// First cluster of a file on disk, or a large number when it can't be determined.
pub fn disk_position(path: &Path) -> i64 {
    const UNKNOWN: i64 = 1 << 62;
    let handle = open(path, FILE_READ_ATTRIBUTES, FILE_FLAG_BACKUP_SEMANTICS);
    if !handle.valid() {
        return UNKNOWN;
    }
    let start: i64 = 0;
    let mut out = [0u8; 32];
    let mut got: u32 = 0;
    let ok = unsafe {
        DeviceIoControl(
            handle.0,
            FSCTL_GET_RETRIEVAL_POINTERS,
            &start as *const i64 as *const c_void,
            8,
            out.as_mut_ptr() as *mut c_void,
            out.len() as u32,
            &mut got,
            null_mut(),
        )
    };
    // More extents is fine: the first is enough.
    if ok == 0 && unsafe { GetLastError() } != ERROR_MORE_DATA {
        return UNKNOWN;
    }
    let extents = u32::from_le_bytes(out[0..4].try_into().unwrap());
    if extents == 0 {
        return UNKNOWN;
    }
    let lcn = i64::from_le_bytes(out[24..32].try_into().unwrap());
    if lcn >= 0 { lcn } else { UNKNOWN }
}

/// Total and available physical memory, in bytes.
pub fn memory() -> (u64, u64) {
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    unsafe { GlobalMemoryStatusEx(&mut status) };
    (status.ullTotalPhys, status.ullAvailPhys)
}

/// How much RAM the Windows file cache holds right now, across everything on the PC.
pub fn windows_cache_bytes() -> u64 {
    let mut info: PERFORMANCE_INFORMATION = unsafe { std::mem::zeroed() };
    info.cb = std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32;
    if unsafe { GetPerformanceInfo(&mut info, info.cb) } == 0 {
        return 0;
    }
    info.SystemCache as u64 * info.PageSize as u64
}

pub fn lower_process_priority() {
    unsafe { SetPriorityClass(GetCurrentProcess(), BELOW_NORMAL_PRIORITY_CLASS) };
}

/// Windows background mode for the calling thread: its disk reads go after everyone else's.
pub fn background_mode(on: bool) {
    let mode = if on { THREAD_MODE_BACKGROUND_BEGIN } else { THREAD_MODE_BACKGROUND_END };
    unsafe { SetThreadPriority(GetCurrentThread(), mode) };
}

/// The drive a path is on, opened for disk statistics. None for network paths.
pub fn open_drive(path: &Path) -> Option<Handle> {
    let abs = std::path::absolute(path).ok()?;
    let text = abs.to_string_lossy();
    let b = text.as_bytes();
    if b.len() < 2 || b[1] != b':' || !b[0].is_ascii_alphabetic() {
        return None;
    }
    let name = wide_str(&format!("\\\\.\\{}", &text[..2]));
    let handle = Handle(unsafe { CreateFileW(name.as_ptr(), 0, 3, null(), OPEN_EXISTING, 0, null_mut()) });
    handle.valid().then_some(handle)
}

/// Requests waiting on the drive right now, or None if the drive can't tell.
pub fn queue_depth(drive: &Handle) -> Option<u32> {
    let mut out = [0u8; 88];
    let mut got: u32 = 0;
    let ok = unsafe {
        DeviceIoControl(
            drive.0,
            IOCTL_DISK_PERFORMANCE,
            null(),
            0,
            out.as_mut_ptr() as *mut c_void,
            out.len() as u32,
            &mut got,
            null_mut(),
        )
    };
    (ok != 0).then(|| u32::from_le_bytes(out[48..52].try_into().unwrap()))
}

/// Opens a file with its default program, like double-clicking it.
pub fn start_file(path: &Path) -> bool {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    let name = wide(path.as_os_str());
    let result = unsafe { ShellExecuteW(null_mut(), null(), name.as_ptr(), null(), null(), 1) };
    result as isize > 32
}

pub struct Mutex(Handle);

impl Mutex {
    pub fn new(name: &str) -> Mutex {
        let name = wide_str(name);
        Mutex(Handle(unsafe { CreateMutexW(null(), 0, name.as_ptr()) }))
    }
    /// Waits up to `ms` for the mutex. Returns false on a timeout. An abandoned mutex counts as taken.
    pub fn take(&self, ms: u32) -> bool {
        unsafe { WaitForSingleObject(self.0 .0, ms) != WAIT_TIMEOUT }
    }
    pub fn release(&self) {
        unsafe { ReleaseMutex(self.0 .0) };
    }
}

pub struct Event(Handle);

impl Event {
    /// A manual-reset event shared by name, created unset.
    pub fn new(name: &str) -> Event {
        let name = wide_str(name);
        Event(Handle(unsafe { CreateEventW(null(), 1, 0, name.as_ptr()) }))
    }
    pub fn is_set(&self) -> bool {
        unsafe { WaitForSingleObject(self.0 .0, 0) != WAIT_TIMEOUT }
    }
    pub fn set(&self) {
        unsafe { SetEvent(self.0 .0) };
    }
    pub fn reset(&self) {
        unsafe { ResetEvent(self.0 .0) };
    }
}

/// Random bytes from the system's secure generator.
pub fn random_bytes(out: &mut [u8]) {
    use windows_sys::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
    let status = unsafe { BCryptGenRandom(null_mut(), out.as_mut_ptr(), out.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    assert!(status >= 0, "the system random number generator failed");
}

pub fn message_box(text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK};
    let text = wide_str(text);
    let title = wide_str("HTML Game Booster");
    unsafe { MessageBoxW(null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONINFORMATION) };
}

/// Makes dialogs sharp on scaled (125%+) displays instead of stretched and blurry.
pub fn dpi_aware() {
    use windows_sys::Win32::UI::HiDpi::{SetProcessDpiAwareness, PROCESS_PER_MONITOR_DPI_AWARE};
    use windows_sys::Win32::UI::WindowsAndMessaging::SetProcessDPIAware;
    if unsafe { SetProcessDpiAwareness(PROCESS_PER_MONITOR_DPI_AWARE) } < 0 {
        unsafe { SetProcessDPIAware() };
    }
}

/// Bytes free for this user on the drive holding a folder.
pub fn free_disk(folder: &Path) -> Option<u64> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let mut free = 0u64;
    let path = wide(folder.as_os_str());
    let ok = unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, null_mut(), null_mut()) };
    (ok != 0).then_some(free)
}

/// The main screen's height in real pixels (call dpi_aware first).
pub fn screen_height() -> u32 {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CYSCREEN};
    unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(0) as u32
}

/// Shows the console of the window this was started from, or a new one.
/// Returns true when a new console was made, which closes when the program ends.
pub fn console() -> bool {
    use windows_sys::Win32::System::Console::{AllocConsole, AttachConsole, SetConsoleTitleW, ATTACH_PARENT_PROCESS};
    if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } != 0 {
        return false;
    }
    unsafe { AllocConsole() };
    let title = wide_str("HTML Game Booster");
    unsafe { SetConsoleTitleW(title.as_ptr()) };
    true
}

/// The Windows file picker, for HTML games. Empty if cancelled.
pub fn pick_files() -> Vec<PathBuf> {
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    let mut buffer = vec![0u16; 1 << 16];
    let filter: Vec<u16> = "HTML games\0*.html;*.htm\0\0".encode_utf16().collect();
    let title = wide_str("Pick the HTML game(s) to boost");
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = buffer.as_mut_ptr();
    ofn.nMaxFile = buffer.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = OFN_ALLOWMULTISELECT | OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST;
    if unsafe { GetOpenFileNameW(&mut ofn) } == 0 {
        return Vec::new();
    }
    // One file: its full path. Several: the folder, then each name, each ending in a zero.
    use std::os::windows::ffi::OsStringExt;
    let parts: Vec<PathBuf> = buffer
        .split(|&c| c == 0)
        .take_while(|part| !part.is_empty())
        .map(|part| PathBuf::from(std::ffi::OsString::from_wide(part)))
        .collect();
    match parts.len() {
        0 => Vec::new(),
        1 => parts,
        _ => parts[1..].iter().map(|name| parts[0].join(name)).collect(),
    }
}
