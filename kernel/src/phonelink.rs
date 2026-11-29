//! iPhone clipboard over Wi-Fi: a small HTTP service on port 8642 that an
//! iOS Shortcut talks to. `POST /clip` puts the request body on AerOS's
//! clipboard and `GET /clip` returns what is on it. Every request carries
//! the pairing code from Settings > Account (`?code=` or an `X-Code`
//! header). Off until turned on there, and nothing is served while AerOS is
//! locked.

use crate::sync::TicketLock;
use crate::tcpnet;
use crate::vfs;

pub const PORT: u16 = 8642;
const PATH: &str = "/data/PHONE.DAT";
const MAGIC: &[u8; 4] = b"APL1";
const REQUEST_MAX: usize = 20 * 1024;
const SLOTS: usize = 2;
const TIMEOUT_NS: u64 = 8_000_000_000;
const MAX_FAILURES: u32 = 5;
const BLOCK_NS: u64 = 60_000_000_000;

#[derive(Clone, Copy)]
struct Pending {
    socket: usize,
    len: usize,
    started: u64,
}

struct Link {
    loaded: bool,
    enabled: bool,
    code: [u8; 6],
    listener: Option<usize>,
    pending: [Option<Pending>; SLOTS],
    failures: u32,
    blocked_until: u64,
    status: &'static str,
}

static LINK: TicketLock<Link> = TicketLock::new(Link {
    loaded: false,
    enabled: false,
    code: [b'0'; 6],
    listener: None,
    pending: [None; SLOTS],
    failures: 0,
    blocked_until: 0,
    status: "",
});
static BUFFERS: TicketLock<[[u8; REQUEST_MAX]; SLOTS]> = TicketLock::new([[0; REQUEST_MAX]; SLOTS]);

fn new_code() -> [u8; 6] {
    let mut random = [0u8; 8];
    if !crate::random::fill(&mut random) {
        random = crate::random::next_u64().to_le_bytes();
    }
    let mut value = u64::from_le_bytes(random) % 1_000_000;
    let mut code = [b'0'; 6];
    for digit in code.iter_mut().rev() {
        *digit = b'0' + (value % 10) as u8;
        value /= 10;
    }
    code
}

fn load(link: &mut Link) {
    if link.loaded {
        return;
    }
    link.loaded = true;
    let mut bytes = [0u8; 11];
    let read = vfs::open_file(PATH, false, false, false, 0, false).ok().map(|descriptor| {
        let read = vfs::read(descriptor, &mut bytes).unwrap_or(0);
        let _ = vfs::close(descriptor);
        read
    });
    if read == Some(11) && &bytes[..4] == MAGIC && bytes[5..].iter().all(u8::is_ascii_digit) {
        link.enabled = bytes[4] != 0;
        link.code.copy_from_slice(&bytes[5..]);
    } else {
        link.code = new_code();
    }
}

fn save(link: &Link) -> bool {
    let mut bytes = [0u8; 11];
    bytes[..4].copy_from_slice(MAGIC);
    bytes[4] = u8::from(link.enabled);
    bytes[5..].copy_from_slice(&link.code);
    match vfs::open_file(PATH, true, false, true, 0o600, true) {
        Ok(descriptor) => {
            let written = vfs::write(descriptor, &bytes, false).is_ok();
            let _ = vfs::close(descriptor);
            written
        }
        Err(_) => false,
    }
}

pub fn enabled() -> bool {
    let mut link = LINK.lock();
    load(&mut link);
    link.enabled
}

pub fn set_enabled(on: bool) -> bool {
    let mut link = LINK.lock();
    load(&mut link);
    link.enabled = on;
    link.failures = 0;
    link.status = if on { "Waiting" } else { "" };
    if !on {
        close_all(&mut link);
    }
    save(&link)
}

/// A fresh pairing code; the old one stops working.
pub fn renew_code() -> bool {
    let mut link = LINK.lock();
    load(&mut link);
    link.code = new_code();
    save(&link)
}

pub fn code() -> [u8; 6] {
    let mut link = LINK.lock();
    load(&mut link);
    link.code
}

pub fn status() -> &'static str {
    LINK.lock().status
}

fn close_all(link: &mut Link) {
    let listener = link.listener.take();
    let pending = core::mem::replace(&mut link.pending, [None; SLOTS]);
    tcpnet::with_tcp(|tcp, sink, now| {
        if let Some(index) = listener {
            tcp.close(index, now, sink);
        }
        for request in pending.iter().flatten() {
            tcp.abort(request.socket, now, sink);
        }
    });
}

/// From the desktop loop: accepts and answers requests.
pub fn tick(signed_in: bool) {
    let Some(mut link) = LINK.try_lock() else {
        return;
    };
    load(&mut link);
    if !link.enabled || !crate::net::is_ready() {
        if link.listener.is_some() {
            close_all(&mut link);
        }
        return;
    }
    if link.listener.is_none() {
        link.listener = tcpnet::with_tcp(|tcp, sink, now| {
            let index = tcp.socket()?;
            if tcp.bind(index, PORT).is_err() || tcp.listen(index).is_err() {
                tcp.close(index, now, sink);
                return None;
            }
            Some(index)
        });
        tcpnet::activate();
        let Some(_) = link.listener else {
            link.status = "Port busy";
            return;
        };
        link.status = "Waiting";
    }
    tcpnet::poll();
    let Some(listener) = link.listener else {
        return;
    };
    let now = crate::time::monotonic_nanoseconds();
    for slot in 0..SLOTS {
        if link.pending[slot].is_none()
            && let Some(socket) = tcpnet::with_tcp(|tcp, _, _| tcp.accept(listener))
        {
            link.pending[slot] = Some(Pending { socket, len: 0, started: now });
        }
    }
    let mut buffers = BUFFERS.lock();
    for slot in 0..SLOTS {
        let Some(mut request) = link.pending[slot].take() else {
            continue;
        };
        let buffer = &mut buffers[slot];
        let (read, hung_up) = tcpnet::with_tcp(|tcp, sink, _| {
            let read = tcp.read(request.socket, &mut buffer[request.len..], sink);
            (read, tcp.hung_up(request.socket))
        });
        if let Ok(count) = read {
            request.len += count;
        }
        let finished = match framing(&buffer[..request.len]) {
            Some((head, body)) => {
                answer(&mut link, request.socket, &buffer[..request.len], head, body, signed_in, now);
                true
            }
            None if request.len == REQUEST_MAX => {
                reply(request.socket, 413, "Too long", b"That's more than AerOS takes at once.");
                true
            }
            None => hung_up || read.is_err_and(|error| error != crate::tcp::EAGAIN) || now > request.started + TIMEOUT_NS,
        };
        if finished {
            tcpnet::with_tcp(|tcp, sink, now| tcp.close(request.socket, now, sink));
        } else {
            link.pending[slot] = Some(request);
        }
    }
}

/// (end of the header block, body length) once the whole request is in.
fn framing(data: &[u8]) -> Option<(usize, usize)> {
    let head = data.windows(4).position(|window| window == b"\r\n\r\n")?;
    let length = header(&data[..head], b"content-length")
        .and_then(|value| core::str::from_utf8(value).ok())
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    (data.len() >= head + 4 + length).then_some((head, length))
}

fn header<'a>(head: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    head.split(|&byte| byte == b'\n').skip(1).find_map(|line| {
        let colon = line.iter().position(|&byte| byte == b':')?;
        line[..colon].eq_ignore_ascii_case(name).then(|| line[colon + 1..].trim_ascii())
    })
}

fn answer(link: &mut Link, socket: usize, data: &[u8], head: usize, body: usize, signed_in: bool, now: u64) {
    let line_end = data[..head].iter().position(|&byte| byte == b'\r').unwrap_or(head);
    let mut parts = data[..line_end].split(|&byte| byte == b' ');
    let method = parts.next().unwrap_or(b"");
    let target = parts.next().unwrap_or(b"");
    let (path, query) = match target.iter().position(|&byte| byte == b'?') {
        Some(at) => (&target[..at], &target[at + 1..]),
        None => (target, &b""[..]),
    };
    if path != b"/clip" {
        reply(socket, 404, "Not found", b"AerOS answers at /clip.");
        return;
    }
    if now < link.blocked_until {
        reply(socket, 429, "Too many tries", b"Wrong code too many times. Wait a minute.");
        return;
    }
    let given = header(&data[..head], b"x-code").or_else(|| {
        query.split(|&byte| byte == b'&').find_map(|pair| pair.strip_prefix(b"code="))
    });
    if !given.is_some_and(|given| crate::auth::constant_time_eq(given, &link.code)) {
        link.failures += 1;
        if link.failures >= MAX_FAILURES {
            link.failures = 0;
            link.blocked_until = now + BLOCK_NS;
        }
        link.status = "Wrong code tried";
        crate::audit::record("PHONE", format_args!("wrong code"));
        reply(socket, 403, "Wrong code", b"Check the code in AerOS Settings > Account.");
        return;
    }
    link.failures = 0;
    if !signed_in {
        reply(socket, 423, "Locked", b"Unlock AerOS first.");
        return;
    }
    match method {
        b"POST" | b"PUT" => {
            let text = &data[head + 4..head + 4 + body];
            let text = match core::str::from_utf8(text) {
                Ok(text) => text.trim_end_matches(['\r', '\n']),
                Err(_) => {
                    reply(socket, 415, "Not text", b"Send the clipboard as text.");
                    return;
                }
            };
            if text.is_empty() {
                reply(socket, 400, "Empty", b"The clipboard was empty.");
                return;
            }
            crate::clipboard::get().push(text.as_bytes());
            link.status = "Got text";
            let mut preview: crate::shell::Text<64> = crate::shell::Text::new();
            for ch in text.chars().take(48) {
                let mut utf8 = [0u8; 4];
                let piece: &str = if ch.is_control() { " " } else { ch.encode_utf8(&mut utf8) };
                let _ = preview.push_str_checked(piece);
            }
            crate::notify::push(1, "Copied from your phone", preview.as_str());
            reply(socket, 200, "OK", b"Copied to AerOS.");
        }
        b"GET" => {
            let text = crate::clipboard::scratch();
            let length = crate::clipboard::get().current().map_or(0, |current| {
                text[..current.len()].copy_from_slice(current);
                current.len()
            });
            link.status = "Sent clipboard";
            reply(socket, 200, "OK", &text[..length]);
        }
        _ => reply(socket, 405, "Use GET or POST", b"Use GET or POST."),
    }
}

fn reply(socket: usize, status: u16, reason: &str, body: &[u8]) {
    let mut head: crate::shell::Text<160> = crate::shell::Text::new();
    let _ = core::fmt::Write::write_fmt(
        &mut head,
        format_args!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        ),
    );
    tcpnet::with_tcp(|tcp, sink, now| {
        let _ = tcp.write(socket, head.as_str().as_bytes(), now, sink);
        let mut sent = 0;
        while sent < body.len() {
            match tcp.write(socket, &body[sent..], now, sink) {
                Ok(count) if count > 0 => sent += count,
                _ => break,
            }
        }
    });
}
