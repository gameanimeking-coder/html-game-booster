"""Turbo Engine - loads an HTML game into RAM so it starts and runs near instantly.

A game on a hard drive is slow because every one of its thousands of files costs a
disk seek. Once a file is in the Windows file cache it loads far faster, and the
browser benefits without being changed. This engine fills that cache, the way the
Windows prefetcher does:

  1. Reads the game's HTML and opens the game straight away.
  2. Spends up to the RAM limit (2, 4 or 8 GB, set in the in-game panel) on the rest in
     the background, where it saves the most:
     images, sounds and scripts whole, then the opening of each video, then the rest of
     the videos with whatever is left. Each group is read in the order it sits on the
     disk, so the drive head keeps moving forward.
  3. Watches the disk, and drops to Windows background mode whenever something else
     (the game) is reading, so the game's reads go first.

  4. Runs only while the game is open. The game page holds a local connection to the
     engine, and closing the page cuts it. The engine then removes the game's files
     from the Windows file cache and exits, so nothing stays in RAM.

The game still runs from file://, so saves are untouched, and nothing is written to
the game folder. The connection accepts only local game pages and carries no data.

Usage: turbo_engine.py <game.html> [--no-open]
Normally started by the "<game> - Turbo.bat" file that Boost Game.bat creates.
"""
import base64
import ctypes
import hashlib
import io
import json
import os
import re
import select
import socket
import struct
import sys
import threading
import time
import zlib
from ctypes import wintypes as w
from pathlib import Path
from urllib.parse import unquote

LOG_FILE = Path(__file__).resolve().parent / "turbo_engine.log"

SETTINGS_FILE = Path(__file__).resolve().parent / "turbo_settings.json"
RAM_CHOICES = (2, 4, 8)        # GB the engine may read into the file cache. Nothing else is accepted.
RAM_DEFAULT = 4
RAM_FLOOR = 0.10              # stop if less than this share of RAM is available
VIDEO_HEAD = 2 * 1024 ** 2     # how much of each video gets cached: enough for an instant start

CHUNK = 256 * 1024
BUSY_SAMPLES = 16              # recent disk checks to look at
BUSY_HITS = 3                  # checks finding someone else's request that mean "the game is busy"
YIELD_HOLD = 1.0               # seconds to stay in background mode after the last activity

CLOSE_GRACE = 5.0              # seconds a page may be gone before it counts as closed: reloads come back
FIRST_CONNECT = 90.0           # seconds to wait for the game page to connect at all
HANDOFF_WAIT = 30.0            # seconds a new launch waits for a closing engine to finish clearing
PORT_BASE, PORT_RANGE = 27100, 2000
WEBSOCKET_GUID = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"

MEDIA_EXT = ("webm", "mp4", "m4v", "ogv", "mov", "webp", "png", "jpg", "jpeg", "gif", "avif", "bmp", "svg",
             "ogg", "oga", "mp3", "wav", "m4a", "opus", "flac", "aac")
SUPPORT_EXT = ("js", "css", "woff2", "woff", "ttf", "otf", "json")
VIDEO_EXT = {"." + e for e in ("webm", "mp4", "m4v", "ogv", "mov")}
WARM_EXT = {"." + e for e in MEDIA_EXT + SUPPORT_EXT}
EXT_RE = re.compile(rb"\.(?:" + "|".join(MEDIA_EXT + SUPPORT_EXT).encode() + rb")(?![\w.])", re.I)
REF_DELIMITERS = frozenset(b" \t\r\n\"'`()<>[]{}|,;=\\")

kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
kernel32.CreateFileW.argtypes = [w.LPCWSTR, w.DWORD, w.DWORD, w.LPVOID, w.DWORD, w.DWORD, w.HANDLE]
kernel32.CreateFileW.restype = w.HANDLE
kernel32.DeviceIoControl.argtypes = [w.HANDLE, w.DWORD, w.LPVOID, w.DWORD, w.LPVOID, w.DWORD, w.LPDWORD, w.LPVOID]
kernel32.CloseHandle.argtypes = [w.HANDLE]
kernel32.CreateMutexW.argtypes = [w.LPVOID, w.BOOL, w.LPCWSTR]
kernel32.CreateMutexW.restype = w.HANDLE
kernel32.GetCurrentProcess.restype = w.HANDLE
kernel32.SetPriorityClass.argtypes = [w.HANDLE, w.DWORD]
kernel32.GetCurrentThread.restype = w.HANDLE
kernel32.SetThreadPriority.argtypes = [w.HANDLE, ctypes.c_int]
kernel32.WaitForSingleObject.argtypes = [w.HANDLE, w.DWORD]
kernel32.WaitForSingleObject.restype = w.DWORD
kernel32.ReleaseMutex.argtypes = [w.HANDLE]
kernel32.CreateEventW.argtypes = [w.LPVOID, w.BOOL, w.BOOL, w.LPCWSTR]
kernel32.CreateEventW.restype = w.HANDLE
kernel32.SetEvent.argtypes = [w.HANDLE]
kernel32.ResetEvent.argtypes = [w.HANDLE]
INVALID_HANDLE = w.HANDLE(-1).value
WAIT_TIMEOUT = 0x102
GENERIC_READ = 0x80000000
FILE_FLAG_NO_BUFFERING = 0x20000000
BELOW_NORMAL_PRIORITY_CLASS = 0x4000
THREAD_MODE_BACKGROUND_BEGIN = 0x10000
THREAD_MODE_BACKGROUND_END = 0x20000
FSCTL_GET_RETRIEVAL_POINTERS = 0x90073
IOCTL_DISK_PERFORMANCE = 0x70020
ERROR_MORE_DATA = 234
ERROR_ALREADY_EXISTS = 183


class MemoryStatus(ctypes.Structure):
    _fields_ = [("dwLength", w.DWORD), ("dwMemoryLoad", w.DWORD),
                ("ullTotalPhys", ctypes.c_ulonglong), ("ullAvailPhys", ctypes.c_ulonglong),
                ("ullTotalPageFile", ctypes.c_ulonglong), ("ullAvailPageFile", ctypes.c_ulonglong),
                ("ullTotalVirtual", ctypes.c_ulonglong), ("ullAvailVirtual", ctypes.c_ulonglong),
                ("ullAvailExtendedVirtual", ctypes.c_ulonglong)]


def memory():
    status = MemoryStatus()
    status.dwLength = ctypes.sizeof(status)
    kernel32.GlobalMemoryStatusEx(ctypes.byref(status))
    return status.ullTotalPhys, status.ullAvailPhys


class PerformanceInfo(ctypes.Structure):
    _fields_ = [("cb", w.DWORD)] + [(name, ctypes.c_size_t) for name in (
        "CommitTotal", "CommitLimit", "CommitPeak", "PhysicalTotal", "PhysicalAvailable", "SystemCache",
        "KernelTotal", "KernelPaged", "KernelNonpaged", "PageSize")] + [
        ("HandleCount", w.DWORD), ("ProcessCount", w.DWORD), ("ThreadCount", w.DWORD)]


def windows_cache_bytes():
    """How much RAM the Windows file cache holds right now, across everything on the PC."""
    info = PerformanceInfo()
    info.cb = ctypes.sizeof(info)
    ctypes.WinDLL("psapi").GetPerformanceInfo(ctypes.byref(info), info.cb)
    return info.SystemCache * info.PageSize


class RamLimit:
    """The limit chosen in the in-game panel, remembered for the next launch."""

    def __init__(self):
        self.gb = RAM_DEFAULT
        try:
            saved = json.loads(SETTINGS_FILE.read_text(encoding="utf-8")).get("ramGB")
            if saved in RAM_CHOICES:
                self.gb = saved
        except (OSError, ValueError, AttributeError):
            pass

    def bytes(self):
        return self.gb * 1024 ** 3

    def change(self, gb):
        """Returns True if the limit changed. Anything but an allowed choice is ignored."""
        if gb not in RAM_CHOICES or gb == self.gb:
            return False
        self.gb = gb
        try:
            SETTINGS_FILE.write_text(json.dumps({"ramGB": gb}), encoding="utf-8")
        except OSError:
            pass
        return True


class Tally:
    """Everything the engine has read this run, so all of it counts toward the limit once."""

    def __init__(self):
        self.bytes = 0
        self.files = 0
        self.seen = set()

    def first_time(self, path):
        key = os.path.normcase(os.path.normpath(path))
        if key in self.seen:
            return False
        self.seen.add(key)
        return True


GAME_ID_RE = re.compile(rb'window\.__gbData=\{[^<]*?"id":"([0-9a-f]{16})"')


def game_port(game_id):
    """The local port for a boosted game, from the id boost_game.py gave it.

    The id is random, so two games named alike don't share a port, and moving the
    game folder keeps it working."""
    return PORT_BASE + zlib.crc32(game_id.encode("ascii")) % PORT_RANGE


def legacy_port(game):
    """The port copies boosted before game ids existed use: from the folder and file name."""
    game = Path(game)
    tag = zlib.crc32(f"{game.parent.name}/{game.name}".lower().encode("utf-8"))
    return PORT_BASE + tag % PORT_RANGE


def read_game_id(raw):
    """The id in a boosted game file, or None for a copy boosted by an older version."""
    m = GAME_ID_RE.search(raw)
    return m.group(1).decode("ascii") if m else None


class GameLink:
    """Knows whether the game is open: the page holds a WebSocket here until it closes."""

    def __init__(self, port, game_id, on_ram_choice):
        self.on_ram_choice = on_ram_choice
        # Pages must name this game before they count, so another game that happens to
        # use the same port can't keep this one open. Older copies send no id.
        self.game_id = game_id
        self.verified = set()
        self.server = socket.socket()
        self.server.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE, 1)
        self.server.bind(("127.0.0.1", port))
        self.server.listen(8)
        self.pages = []

    def _accept(self):
        page, _ = self.server.accept()
        try:
            page.settimeout(2)
            request = page.recv(4096).decode("latin-1")
            headers = {}
            for line in request.split("\r\n")[1:]:
                name, _, value = line.partition(":")
                headers[name.strip().lower()] = value.strip()
            # file:// pages send "null" as their origin. Websites can't hold the engine open.
            if headers.get("origin") not in ("null", "file://") or "sec-websocket-key" not in headers:
                page.close()
                return
            accept = base64.b64encode(hashlib.sha1(headers["sec-websocket-key"].encode() + WEBSOCKET_GUID).digest())
            page.sendall(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                         b"Sec-WebSocket-Accept: " + accept + b"\r\n\r\n")
            self.pages.append(page)
            if self.game_id is None:
                self.verified.add(page)
        except OSError:
            page.close()

    def _read_messages(self, page, data):
        """The page sends short masked text frames: "id:<game id>" once, then its RAM limit in GB."""
        at = 0
        while len(data) >= at + 6:
            size = data[at + 1] & 0x7F
            masked = data[at + 1] & 0x80
            if not masked or size > 125 or len(data) < at + 6 + size:
                return
            if data[at] & 0x0F == 1:
                mask = data[at + 2:at + 6]
                text = bytes(b ^ mask[i % 4] for i, b in enumerate(data[at + 6:at + 6 + size]))
                if text.startswith(b"id:"):
                    if self.game_id is not None and text[3:].decode("ascii", "replace") == self.game_id:
                        self.verified.add(page)
                elif text.isdigit() and page in self.verified:
                    self.on_ram_choice(int(text))
            at += 6 + size

    def wait_until_closed(self):
        """Blocks until the game has closed. Returns False if it never connected."""
        started = time.perf_counter()
        connected = False
        empty_since = None
        while True:
            ready, _, _ = select.select([self.server] + self.pages, [], [], 0.25)
            for sock in ready:
                if sock is self.server:
                    self._accept()
                    continue
                try:
                    data = sock.recv(4096)
                except OSError:
                    data = b""
                if data:
                    self._read_messages(sock, data)
                else:
                    self.pages.remove(sock)
                    self.verified.discard(sock)
                    sock.close()
            now = time.perf_counter()
            if self.verified:
                connected = True
                empty_since = None
            elif connected:
                empty_since = empty_since or now
                if now - empty_since >= CLOSE_GRACE:
                    return True
            elif now - started >= FIRST_CONNECT:
                return False

    def close(self):
        self.server.close()
        for page in self.pages:
            page.close()


def clear_from_ram(root, game):
    """Removes the game's files from the Windows file cache: opening a file unbuffered purges it."""
    files = [path for path, _ in list_files(root)]
    files += [os.path.join(root, name) for name in os.listdir(root)
              if os.path.splitext(name)[1].lower() in (".html", ".htm")]
    cleared = 0
    for path in files:
        handle = kernel32.CreateFileW(long_path(path), GENERIC_READ, 7, None, 3, FILE_FLAG_NO_BUFFERING, None)
        if handle != INVALID_HANDLE:
            kernel32.CloseHandle(handle)
            cleared += 1
    return cleared


def long_path(path):
    path = os.path.abspath(path)
    return path if path.startswith("\\\\") else "\\\\?\\" + path


def disk_position(path):
    """First cluster of a file on disk, or a large number when it can't be determined."""
    handle = kernel32.CreateFileW(long_path(path), 0x80, 7, None, 3, 0x02000000, None)
    if handle == INVALID_HANDLE:
        return 1 << 62
    try:
        out = ctypes.create_string_buffer(32)
        start = ctypes.c_longlong(0)
        got = w.DWORD()
        ok = kernel32.DeviceIoControl(handle, FSCTL_GET_RETRIEVAL_POINTERS, ctypes.byref(start), 8,
                                      out, 32, ctypes.byref(got), None)
        if not ok and ctypes.get_last_error() != ERROR_MORE_DATA:  # more extents is fine: the first is enough
            return 1 << 62
        if not struct.unpack_from("<I", out.raw, 0)[0]:
            return 1 << 62
        lcn = struct.unpack_from("<q", out.raw, 24)[0]
        return lcn if lcn >= 0 else 1 << 62
    finally:
        kernel32.CloseHandle(handle)


class DiskWatch:
    """Yields the disk to the game: background mode while anyone else is reading it.

    Sweep reads are synchronous with read-ahead off, so between them the sweep has
    nothing outstanding. Any request still queued on the disk belongs to someone else.
    """

    def __init__(self, path):
        self.handle = None
        self.yields = 0
        self.yield_time = 0.0
        self.yielding_since = None
        self.until = 0.0
        self.recent = []
        drive = os.path.splitdrive(os.path.abspath(path))[0]
        if len(drive) == 2:
            handle = kernel32.CreateFileW(f"\\\\.\\{drive}", 0, 3, None, 3, 0, None)
            if handle != INVALID_HANDLE:
                self.handle = handle

    def _queue_depth(self):
        out = ctypes.create_string_buffer(88)
        got = w.DWORD()
        ok = kernel32.DeviceIoControl(self.handle, IOCTL_DISK_PERFORMANCE, None, 0, out, 88, ctypes.byref(got), None)
        return struct.unpack_from("<I", out.raw, 48)[0] if ok else None

    def tick(self):
        """Call after each read."""
        if self.handle is None:
            return
        depth = self._queue_depth()
        if depth is None:
            self.finish()
            self.handle = None
            return
        self.recent.append(depth > 0)
        del self.recent[:-BUSY_SAMPLES]
        now = time.perf_counter()
        if sum(self.recent) >= BUSY_HITS:
            self.until = now + YIELD_HOLD
            if self.yielding_since is None:
                kernel32.SetThreadPriority(kernel32.GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN)
                self.yielding_since = now
                self.yields += 1
        elif self.yielding_since is not None and now > self.until:
            self.finish()

    def finish(self):
        if self.yielding_since is not None:
            kernel32.SetThreadPriority(kernel32.GetCurrentThread(), THREAD_MODE_BACKGROUND_END)
            self.yield_time += time.perf_counter() - self.yielding_since
            self.yielding_since = None


def warm(path, buf, watch=None, limit=None, stop=None, offset=0):
    """Read a file (or `limit` bytes of it, from `offset`) so Windows caches it. Returns bytes read."""
    try:
        fd = os.open(long_path(path), os.O_RDONLY | os.O_BINARY | os.O_RANDOM)  # O_RANDOM: read-ahead off
    except OSError:
        return 0
    if offset:
        os.lseek(fd, offset, os.SEEK_SET)
    total = 0
    with io.FileIO(fd) as f:
        try:
            while (limit is None or total < limit) and not (stop and stop.is_set()):
                n = f.readinto(buf)
                if not n:
                    break
                total += n
                if watch:
                    watch.tick()
        except OSError:
            pass
    return total


def find_refs(data):
    """File references in game text. Finds extensions first: a plain path regex is too slow on 30+ MB."""
    refs = []
    for m in EXT_RE.finditer(data):
        at = m.start() - 1
        stop = max(m.start() - 300, -1)
        while at > stop and data[at] not in REF_DELIMITERS:
            at -= 1
        refs.append(data[at + 1:m.end()])
    return refs


def startup_slices(raw):
    """Parts of the game file naming what its first screen needs: the head and the start passage."""
    story = raw.find(b"<tw-storydata")
    start_pid = None
    if story >= 0:
        m = re.search(rb'startnode="(\d+)"', raw[story:raw.find(b">", story)])
        start_pid = m and m.group(1)
    else:
        story = max(raw.find(b'id="store-area"'), raw.find(b'id="storeArea"'))
    if story < 0:
        return []
    slices = [raw[:story]]
    at = raw.find(b'pid="' + start_pid + b'"', story) if start_pid else raw.find(b'tiddler="Start"', story)
    if at >= 0:
        end = raw.find(b"</tw-passagedata>" if start_pid else b"</div>", at)
        slices.append(raw[at:end if end >= 0 else at + 200000])
    return slices


def clean_ref(ref):
    return unquote(ref.decode("utf-8", "replace")).replace("\\", "/").lower()


def list_files(root):
    found = []
    for folder, _, names in os.walk(root):
        for name in names:
            if os.path.splitext(name)[1].lower() in WARM_EXT:
                path = os.path.join(folder, name)
                try:
                    found.append((path, os.path.getsize(path)))
                except OSError:
                    pass
    return found


def build_tiers(root, html_refs):
    """Order the sweep by what saves the most per byte of the budget.

    Whole small files come before video openings, then the rest of the videos, and files
    the story names come before others. Folders the story never mentions are skipped, so
    a game sitting loose in a big folder like Downloads doesn't pull unrelated files into
    memory.
    """
    names = {clean_ref(r).rsplit("/", 1)[-1] for r in html_refs}
    named_small, named_video, other, known_top = [], [], [], set()
    for path, size in list_files(root):
        rel = os.path.relpath(path, root).replace("\\", "/").lower()
        is_video = os.path.splitext(path)[1].lower() in VIDEO_EXT
        if rel.rsplit("/", 1)[-1] in names:
            if "/" in rel:
                known_top.add(rel.split("/", 1)[0])
            (named_video if is_video else named_small).append((path, size))
        else:
            other.append((rel, path, size, is_video))
    keep_all = not known_top
    kept = [o for o in other if keep_all or o[0].split("/", 1)[0] in known_top]
    other_small = [(p, s) for _, p, s, video in kept if not video]
    other_video = [(p, s) for _, p, s, video in kept if video]
    def longer_than_head(videos):
        return [item for item in videos if item[1] > VIDEO_HEAD]

    # (label, files, how much of each to read, whether this finishes videos already opened)
    tiers = [("files the story names", named_small, None, False),
             ("video openings the story names", named_video, VIDEO_HEAD, False),
             ("other files", other_small, None, False),
             ("other video openings", other_video, VIDEO_HEAD, False),
             ("rest of the videos the story names", longer_than_head(named_video), None, True),
             ("rest of the other videos", longer_than_head(other_video), None, True)]
    return tiers, len(other) - len(kept)


def sweep(root, html_refs, log, stop, ram, tally, watch):
    """Read the game into the file cache in disk order, up to the RAM limit, until stopped.

    At the limit it waits, so raising the limit in the panel lets it carry on."""
    t0 = time.perf_counter()
    tiers, skipped = build_tiers(root, html_refs)
    log("scan: " + ", ".join(f"{len(t[1])} {t[0]}" for t in tiers) +
        f"; {skipped} in unrelated folders skipped ({time.perf_counter() - t0:.2f}s)")
    floor = int(memory()[0] * RAM_FLOOR)
    buf = bytearray(CHUNK)
    stop_reason = None
    for label, tier, limit, finishing in tiers:
        if not tier or stop_reason:
            continue
        ordered = sorted(tier, key=lambda item: disk_position(item[0]))
        t1 = time.perf_counter()
        tier_files = tier_bytes = 0
        for count, (path, size) in enumerate(ordered):
            if finishing:
                need = size - VIDEO_HEAD
            elif tally.first_time(path):
                need = min(size, limit or size)
            else:
                continue
            if tally.bytes + need > ram.bytes() and not stop.is_set():
                log(f"reached the {ram.gb} GB limit ({tally.bytes / 1024 ** 3:.2f} GB read): waiting")
                while tally.bytes + need > ram.bytes() and not stop.is_set():
                    stop.wait(0.5)
                if not stop.is_set():
                    log(f"limit raised to {ram.gb} GB: carrying on")
            if stop.is_set():
                stop_reason = "the game was closed"
                break
            if count % 64 == 0 and memory()[1] < floor:
                stop_reason = "Windows needs the RAM for something else"
                break
            n = warm(path, buf, watch, limit, stop, VIDEO_HEAD if finishing else 0)
            if not finishing:
                tally.files += 1
            tally.bytes += n
            tier_files += 1
            tier_bytes += n
        dt = time.perf_counter() - t1
        log(f"{label}: {tier_files}/{len(ordered)} files, {tier_bytes / 1e6:.0f} MB in {dt:.1f}s "
            f"({tier_bytes / 1e6 / max(dt, 1e-3):.0f} MB/s)")
    watch.finish()
    log(f"yielded to the game {watch.yields} times, {watch.yield_time:.1f}s in total")
    if stop_reason:
        log(f"stopped: {stop_reason}")


def run(game, open_game=True):
    started = time.perf_counter()
    lines = []

    def log(message):
        lines.append(f"[{time.perf_counter() - started:7.2f}s] {message}")
        try:
            LOG_FILE.write_text(f"{game}\n" + "\n".join(lines) + "\n", encoding="utf-8")
        except OSError:
            pass

    root = str(game.parent)
    raw = game.read_bytes()
    game_id = read_game_id(raw)
    port = game_port(game_id) if game_id else legacy_port(game)

    # One engine per game folder, since it fills and clears the cache for the whole folder.
    # If it's already serving this game, a new launch just opens another page. If it's busy
    # clearing RAM after a close, wait and take over from it. If it's serving another game
    # from the same folder, that engine already holds the folder in RAM: just open the game.
    tag = zlib.crc32(os.path.normcase(root).encode("utf-8"))
    mutex = kernel32.CreateMutexW(None, False, f"Local\\HtmlGameTurboEngine-{tag:08x}")
    closing = kernel32.CreateEventW(None, True, False, f"Local\\HtmlGameTurboEngine-closing-{tag:08x}")
    if kernel32.WaitForSingleObject(mutex, 0) == WAIT_TIMEOUT:
        try:
            socket.create_connection(("127.0.0.1", port), timeout=1).close()
            if open_game:
                os.startfile(game)
            return
        except OSError:
            pass
        if kernel32.WaitForSingleObject(closing, 0) == WAIT_TIMEOUT:
            if open_game:
                os.startfile(game)
            log("another game from this folder is open with the engine: opened this one without a second engine")
            return
        if kernel32.WaitForSingleObject(mutex, int(HANDOFF_WAIT * 1000)) == WAIT_TIMEOUT:
            if open_game:
                os.startfile(game)
            log("the engine for this folder is still clearing RAM: opened the game without the engine")
            return
    kernel32.ResetEvent(closing)

    ram = RamLimit()

    def on_ram_choice(gb):
        if ram.change(gb):
            log(f"RAM limit set to {gb} GB")

    try:
        link = GameLink(port, game_id, on_ram_choice)
    except OSError:
        # Without the link the engine can't tell when to clear, so it doesn't fill RAM at all.
        if open_game:
            os.startfile(game)
        log(f"local port {port} is taken by another program: opened the game without the engine")
        kernel32.ReleaseMutex(mutex)
        kernel32.CloseHandle(mutex)
        kernel32.CloseHandle(closing)
        return

    if open_game:
        os.startfile(game)
    log(f"read game file ({len(raw) / 1e6:.1f} MB)" + (" and opened it" if open_game else "") +
        f". RAM limit: {ram.gb} GB")
    cache_before = windows_cache_bytes()

    def load_game(data):
        buf = bytearray(CHUNK)
        tally = Tally()
        watch = DiskWatch(root)
        for piece in startup_slices(data):
            for ref in find_refs(piece):
                rel = unquote(ref.decode("utf-8", "replace"))
                path = os.path.join(root, rel.replace("/", os.sep))
                if stop.is_set() or "://" in rel or not os.path.isfile(path) or not tally.first_time(path):
                    continue
                is_video = os.path.splitext(path)[1].lower() in VIDEO_EXT
                if tally.bytes + min(os.path.getsize(path), VIDEO_HEAD) <= ram.bytes():
                    tally.bytes += warm(path, buf, watch, VIDEO_HEAD if is_video else None, stop)
                    tally.files += 1
        log(f"start-up files ready: {tally.files}, {tally.bytes / 1e6:.0f} MB")
        sweep(root, find_refs(data), log, stop, ram, tally, watch)
        log(f"sweep finished: {tally.files} files, {tally.bytes / 1024 ** 3:.2f} GB read")

    kernel32.SetPriorityClass(kernel32.GetCurrentProcess(), BELOW_NORMAL_PRIORITY_CLASS)
    stop = threading.Event()
    loader = threading.Thread(target=load_game, args=(raw,))
    del raw
    loader.start()

    connected = link.wait_until_closed()
    closed_at = time.perf_counter()
    log("game closed" if connected else
        f"the game page never connected in {FIRST_CONNECT:.0f}s: if this is an older Boosted copy, boost it again")
    kernel32.SetEvent(closing)  # before the port closes, so a new launch knows to wait
    link.close()
    stop.set()
    loader.join()
    cache_full = windows_cache_bytes()
    cleared = clear_from_ram(root, game)
    log(f"cleared {cleared} files from RAM in {time.perf_counter() - closed_at:.1f}s. Windows file cache: "
        f"{cache_before / 1e9:.2f} GB at start, {cache_full / 1e9:.2f} GB at close, "
        f"{windows_cache_bytes() / 1e9:.2f} GB now")
    kernel32.ReleaseMutex(mutex)
    kernel32.CloseHandle(mutex)
    kernel32.CloseHandle(closing)


def main():
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    if len(args) != 1 or not os.path.isfile(args[0]):
        sys.exit("Usage: turbo_engine.py <game.html> [--no-open]")
    run(Path(args[0]).resolve(), open_game="--no-open" not in sys.argv)


if __name__ == "__main__":
    main()
