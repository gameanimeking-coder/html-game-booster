//! The game link: the page holds a WebSocket to the engine until it closes.

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

const WEBSOCKET_GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const POLL: Duration = Duration::from_millis(50);

/// SHA-1, only for the WebSocket handshake.
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_be_bytes());
    for block in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 20];
    for (i, x) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&x.to_be_bytes());
    }
    out
}

pub fn base64(data: &[u8]) -> String {
    const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

struct Page {
    sock: TcpStream,
    verified: bool,
}

/// Knows whether the game is open: the page holds a WebSocket here until it closes.
pub struct GameLink {
    server: TcpListener,
    pages: Vec<Page>,
    /// Pages must name this game before they count, so another game that happens to use
    /// the same port can't keep this one open. Copies boosted by older versions send no id.
    game_id: Option<String>,
}

impl GameLink {
    pub fn new(port: u16, game_id: Option<String>) -> std::io::Result<GameLink> {
        use socket2::{Domain, Socket, Type};
        let socket = Socket::new(Domain::IPV4, Type::STREAM, None)?;
        exclusive_address(&socket)?;
        socket.bind(&SocketAddr::from(([127, 0, 0, 1], port)).into())?;
        socket.listen(8)?;
        let server: TcpListener = socket.into();
        server.set_nonblocking(true)?;
        Ok(GameLink { server, pages: Vec::new(), game_id })
    }

    fn accept(&mut self, mut page: TcpStream) {
        // The handshake is read with a short wait; after that the page is polled.
        if page.set_nonblocking(false).is_err() || page.set_read_timeout(Some(Duration::from_secs(2))).is_err() {
            return;
        }
        let mut buf = [0u8; 4096];
        let n = match page.read(&mut buf) {
            Ok(n) => n,
            Err(_) => return,
        };
        let request: String = buf[..n].iter().map(|&b| b as char).collect(); // latin-1
        let mut origin = None;
        let mut key = None;
        for line in request.split("\r\n").skip(1) {
            let (name, value) = line.split_once(':').unwrap_or((line, ""));
            match name.trim().to_lowercase().as_str() {
                "origin" => origin = Some(value.trim().to_string()),
                "sec-websocket-key" => key = Some(value.trim().to_string()),
                _ => {}
            }
        }
        // file:// pages send "null" as their origin. Websites can't hold the engine open.
        let local = matches!(origin.as_deref(), Some("null") | Some("file://"));
        let key = match (local, key) {
            (true, Some(key)) => key,
            _ => return,
        };
        let mut digest_input = key.into_bytes();
        digest_input.extend_from_slice(WEBSOCKET_GUID);
        let reply = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
            base64(&sha1(&digest_input))
        );
        if page.write_all(reply.as_bytes()).is_err() || page.set_nonblocking(true).is_err() {
            return;
        }
        let verified = self.game_id.is_none();
        self.pages.push(Page { sock: page, verified });
    }

    /// The page sends short masked text frames: "id:<game id>" once, then its RAM limit in GB.
    fn read_messages(game_id: &Option<String>, page: &mut Page, data: &[u8], on_ram_choice: &mut dyn FnMut(u64)) {
        let mut at = 0;
        while data.len() >= at + 6 {
            let size = (data[at + 1] & 0x7F) as usize;
            let masked = data[at + 1] & 0x80 != 0;
            if !masked || size > 125 || data.len() < at + 6 + size {
                return;
            }
            if data[at] & 0x0F == 1 {
                let mask = &data[at + 2..at + 6];
                let text: Vec<u8> = data[at + 6..at + 6 + size].iter().enumerate().map(|(i, b)| b ^ mask[i % 4]).collect();
                if let Some(id) = text.strip_prefix(b"id:") {
                    if game_id.as_deref().map(str::as_bytes) == Some(id) {
                        page.verified = true;
                    }
                } else if !text.is_empty() && text.iter().all(u8::is_ascii_digit) && page.verified {
                    if let Ok(gb) = std::str::from_utf8(&text).unwrap_or("").parse::<u64>() {
                        on_ram_choice(gb);
                    }
                }
            }
            at += 6 + size;
        }
    }

    /// Blocks until the game has closed. Returns false if it never connected.
    pub fn wait_until_closed(&mut self, close_grace: Duration, first_connect: Duration, on_ram_choice: &mut dyn FnMut(u64)) -> bool {
        let started = Instant::now();
        let mut connected = false;
        let mut empty_since: Option<Instant> = None;
        let mut buf = [0u8; 4096];
        loop {
            loop {
                match self.server.accept() {
                    Ok((page, _)) => self.accept(page),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(_) => break,
                }
            }
            let game_id = self.game_id.clone();
            self.pages.retain_mut(|page| match page.sock.read(&mut buf) {
                Ok(0) => false,
                Ok(n) => {
                    Self::read_messages(&game_id, page, &buf[..n], on_ram_choice);
                    true
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => true,
                Err(_) => false,
            });
            let now = Instant::now();
            if self.pages.iter().any(|p| p.verified) {
                connected = true;
                empty_since = None;
            } else if connected {
                let since = *empty_since.get_or_insert(now);
                if now - since >= close_grace {
                    return true;
                }
            } else if now - started >= first_connect {
                return false;
            }
            std::thread::sleep(POLL);
        }
    }

    pub fn close(self) {
        // Dropping the listener and the pages closes them.
    }
}

/// Keeps other programs from binding the same port while the engine holds it.
fn exclusive_address(socket: &socket2::Socket) -> std::io::Result<()> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{setsockopt, SOL_SOCKET, SO_EXCLUSIVEADDRUSE};
    let on: i32 = 1;
    let result = unsafe {
        setsockopt(
            socket.as_raw_socket() as usize,
            SOL_SOCKET,
            SO_EXCLUSIVEADDRUSE,
            &on as *const i32 as *const u8,
            std::mem::size_of::<i32>() as i32,
        )
    };
    if result == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_matches_rfc6455() {
        let mut input = b"dGhlIHNhbXBsZSBub25jZQ==".to_vec();
        input.extend_from_slice(WEBSOCKET_GUID);
        assert_eq!(base64(&sha1(&input)), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    #[test]
    fn sha1_and_base64_known_values() {
        assert_eq!(base64(&sha1(b"")), "2jmj7l5rSw0yVb/vlWAYkK/YBwk=");
        assert_eq!(base64(&sha1(&[b'a'; 1000])), "KR6abGaZSUm1e6XmUDYemPw2sbo=");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
    }
}
