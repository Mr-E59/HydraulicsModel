//! Transports: Unix socket and Windows named pipe (length-prefixed
//! frames), and WebSocket on localhost TCP, whose port also serves the
//! browser page over plain HTTP.
//!
//! Each connection has a reader thread (control messages in) and a writer
//! thread (everything out). When either side fails the connection is
//! dead: the writer keeps taking (and dropping) what is queued, so the
//! subscription readers and the engine never wait for a dead client.

use crate::proto::{Out, T_DATA, T_JSON, read_frame, write_frame};
use crate::server::{Conn, Server};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};

/// Largest control message or WebSocket message accepted.
const MAX_MESSAGE: usize = 64 << 20;

fn spawn(name: String, f: impl FnOnce() + Send + 'static) {
    if let Err(e) = std::thread::Builder::new().name(name).spawn(f) {
        eprintln!("hm-serve: cannot start a thread: {e}");
    }
}

/// Serve one connection of a byte-stream transport (Unix socket, named
/// pipe): `r` and `w` are its two directions; `shutdown` ends both.
pub fn serve_stream<R, W>(server: &Arc<Server>, mut r: R, mut w: W, shutdown: Arc<dyn Fn() + Send + Sync>)
where
    R: Read + Send + 'static,
    W: Write + Send + 'static,
{
    let (mut conn, rx) = Conn::new(server);
    // the writer must not hold the client (its sender): the queue ends
    // when the connection and its session have let go of it
    let (cid, dead) = (conn.client.id, conn.client.dead.clone());
    let sd = shutdown.clone();
    spawn(format!("hm-serve-out{cid}"), move || {
        write_loop(&rx, &dead, &mut w, |out, w| match out {
            Out::Json(s) => write_frame(w, T_JSON, s.as_bytes()),
            Out::Data(f) => f.frames.iter().try_for_each(|b| write_frame(w, T_DATA, b)),
            Out::Pong(_) => Ok(()),
            Out::Close => Err(io::ErrorKind::ConnectionAborted.into()),
        });
        sd();
    });
    spawn(format!("hm-serve-in{}", conn.client.id), move || {
        loop {
            match read_frame(&mut r) {
                Ok(Some((T_JSON, b))) if b.len() <= MAX_MESSAGE => conn.on_text(&String::from_utf8_lossy(&b)),
                Ok(Some(_)) => {} // clients send only JSON; ignore anything else
                Ok(None) | Err(_) => break,
            }
        }
        conn.on_close();
        shutdown();
    });
}

/// Write until the connection fails, then drop what is still queued
/// until every sender is gone. Writes are buffered and flushed whenever
/// the queue is empty (few system calls while frames stream).
fn write_loop<W: Write>(
    rx: &Receiver<Out>,
    dead: &AtomicBool,
    w: W,
    mut write: impl FnMut(Out, &mut BufWriter<W>) -> io::Result<()>,
) {
    let mut w = BufWriter::with_capacity(1 << 16, w);
    loop {
        let out = match rx.try_recv() {
            Ok(o) => o,
            Err(TryRecvError::Empty) => {
                if !dead.load(Ordering::Acquire) && w.flush().is_err() {
                    dead.store(true, Ordering::Release);
                }
                match rx.recv() {
                    Ok(o) => o,
                    Err(_) => break,
                }
            }
            Err(TryRecvError::Disconnected) => break,
        };
        if dead.load(Ordering::Acquire) {
            continue; // dropped (data frames count themselves down)
        }
        if write(out, &mut w).is_err() {
            dead.store(true, Ordering::Release);
        }
    }
    let _ = w.flush();
}

// ---------------------------------------------------------------- Unix

/// Listen on a Unix socket (the file is replaced if it exists).
#[cfg(unix)]
pub fn unix(server: Arc<Server>, path: PathBuf) -> io::Result<()> {
    use std::os::unix::net::UnixListener;
    let _ = std::fs::remove_file(&path);
    let l = UnixListener::bind(&path)?;
    println!("unix {}", path.display());
    spawn("hm-serve-unix".into(), move || {
        for s in l.incoming() {
            let Ok(s) = s else { continue };
            let (Ok(r), Ok(w)) = (s.try_clone(), s.try_clone()) else { continue };
            let sd: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                let _ = s.shutdown(Shutdown::Both);
            });
            serve_stream(&server, r, w, sd);
        }
    });
    Ok(())
}

// ----------------------------------------------------------- WebSocket

/// Listen for WebSocket connections (and plain HTTP GETs of the static
/// files) on a loopback address.
pub fn websocket(server: Arc<Server>, addr: &str) -> io::Result<()> {
    let l = TcpListener::bind(addr)?;
    let local = l.local_addr()?;
    if !local.ip().is_loopback() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "--ws must be a loopback address (127.0.0.1 or ::1): the server has no authentication",
        ));
    }
    println!("ws ws://{local}/");
    spawn("hm-serve-ws".into(), move || {
        for s in l.incoming() {
            let Ok(s) = s else { continue };
            let server = server.clone();
            spawn("hm-serve-http".into(), move || {
                if let Err(e) = http(&server, s) {
                    let _ = e; // a bad request or a vanished client: nothing to do
                }
            });
        }
    });
    Ok(())
}

/// One HTTP request: a WebSocket upgrade, or a GET of a static file.
fn http(server: &Arc<Server>, s: TcpStream) -> io::Result<()> {
    let _ = s.set_nodelay(true);
    let mut r = BufReader::new(s.try_clone()?);
    let mut lines = vec![];
    let mut total = 0;
    loop {
        let mut l = String::new();
        let n = r.read_line(&mut l)?;
        total += n;
        if n == 0 || total > 64 << 10 {
            return Ok(());
        }
        let l = l.trim_end().to_owned();
        if l.is_empty() {
            break;
        }
        lines.push(l);
    }
    let Some(first) = lines.first() else { return Ok(()) };
    let mut parts = first.split_whitespace();
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or("/"));
    let header = |name: &str| {
        lines[1..].iter().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case(name).then(|| v.trim().to_owned())
        })
    };
    let mut w = s;
    let upgrade = header("upgrade").is_some_and(|u| u.eq_ignore_ascii_case("websocket"));
    if method != "GET" {
        return respond(&mut w, "405 Method Not Allowed", "text/plain", b"GET only\n");
    }
    if upgrade {
        // a page from another site must not drive the engine
        if let Some(o) = header("origin")
            && !local_origin(&o)
        {
            return respond(&mut w, "403 Forbidden", "text/plain", b"origin not allowed\n");
        }
        let Some(key) = header("sec-websocket-key") else {
            return respond(&mut w, "400 Bad Request", "text/plain", b"no Sec-WebSocket-Key\n");
        };
        let accept = tungstenite::handshake::derive_accept_key(key.as_bytes());
        write!(
            w,
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        )?;
        w.flush()?;
        serve_ws(server, r, w);
        return Ok(());
    }
    let path = target.split(['?', '#']).next().unwrap_or("/");
    match static_file(&server.static_dirs, path) {
        Some((body, ct)) => respond(&mut w, "200 OK", ct, &body),
        None => respond(&mut w, "404 Not Found", "text/plain", b"not found\n"),
    }
}

/// `http://localhost:*`, `http://127.0.0.1:*`, `http://[::1]:*` (or no
/// origin at all: not a browser).
fn local_origin(o: &str) -> bool {
    let rest = o.strip_prefix("http://").or_else(|| o.strip_prefix("https://")).unwrap_or("");
    let host = if let Some(h) = rest.strip_prefix('[') {
        h.split(']').next().unwrap_or("")
    } else {
        rest.split(':').next().unwrap_or("")
    };
    matches!(host, "localhost" | "127.0.0.1" | "::1")
}

fn respond(w: &mut TcpStream, status: &str, ct: &str, body: &[u8]) -> io::Result<()> {
    write!(
        w,
        "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    w.write_all(body)?;
    w.flush()
}

/// A file below one of the static directories (first match).
fn static_file(dirs: &[PathBuf], path: &str) -> Option<(Vec<u8>, &'static str)> {
    let rel = Path::new(path.trim_start_matches('/'));
    if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return None;
    }
    let rel = if rel.as_os_str().is_empty() { Path::new("index.html") } else { rel };
    let ct = match rel.extension().and_then(|e| e.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        _ => "application/octet-stream",
    };
    dirs.iter().find_map(|d| std::fs::read(d.join(rel)).ok()).map(|b| (b, ct))
}

/// A WebSocket connection after the handshake: control messages are text
/// messages, data frames binary messages.
fn serve_ws(server: &Arc<Server>, mut r: BufReader<TcpStream>, mut w: TcpStream) {
    let (mut conn, rx) = Conn::new(server);
    let (cid, dead) = (conn.client.id, conn.client.dead.clone());
    let sock = w.try_clone().ok();
    let ws = w.try_clone();
    spawn(format!("hm-serve-out{cid}"), move || {
        write_loop(&rx, &dead, &mut w, |out, w| match out {
            Out::Json(s) => ws_write(w, 0x1, s.as_bytes()),
            Out::Data(f) => f.frames.iter().try_for_each(|b| ws_write(w, 0x2, b)),
            Out::Pong(p) => ws_write(w, 0xA, &p),
            Out::Close => {
                let _ = ws_write(w, 0x8, &[]);
                let _ = w.flush();
                Err(io::ErrorKind::ConnectionAborted.into())
            }
        });
        if let Ok(s) = ws {
            let _ = s.shutdown(Shutdown::Both);
        }
    });
    loop {
        match ws_read(&mut r) {
            Ok(Msg::Text(t)) => conn.on_text(&t),
            Ok(Msg::Binary) => {}
            Ok(Msg::Ping(p)) => {
                let _ = conn.client.tx.send(Out::Pong(p));
            }
            Ok(Msg::Close) => {
                let _ = conn.client.tx.send(Out::Close);
                break;
            }
            Err(_) => break,
        }
    }
    conn.on_close();
    if let Some(s) = sock {
        let _ = s.shutdown(Shutdown::Read);
    }
}

enum Msg {
    Text(String),
    Binary,
    Ping(Vec<u8>),
    Close,
}

/// Read one message (client frames are masked; fragments are joined).
fn ws_read(r: &mut impl Read) -> io::Result<Msg> {
    let mut msg: Vec<u8> = vec![];
    let mut kind = None;
    loop {
        let mut h = [0u8; 2];
        r.read_exact(&mut h)?;
        let (fin, op, masked) = (h[0] & 0x80 != 0, h[0] & 0x0F, h[1] & 0x80 != 0);
        let mut len = u64::from(h[1] & 0x7F);
        if len == 126 {
            let mut b = [0u8; 2];
            r.read_exact(&mut b)?;
            len = u64::from(u16::from_be_bytes(b));
        } else if len == 127 {
            let mut b = [0u8; 8];
            r.read_exact(&mut b)?;
            len = u64::from_be_bytes(b);
        }
        if !masked || len as usize > MAX_MESSAGE || msg.len() + len as usize > MAX_MESSAGE {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut mask = [0u8; 4];
        r.read_exact(&mut mask)?;
        let mut p = vec![0u8; len as usize];
        r.read_exact(&mut p)?;
        for (i, b) in p.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
        match op {
            0x8 => return Ok(Msg::Close),
            0x9 => return Ok(Msg::Ping(p)),
            0xA => continue,
            0x0 if kind.is_some() => msg.extend_from_slice(&p),
            0x1 | 0x2 if kind.is_none() => {
                kind = Some(op);
                msg = p;
            }
            _ => return Err(io::ErrorKind::InvalidData.into()),
        }
        if fin {
            return Ok(match kind {
                Some(0x1) => {
                    Msg::Text(String::from_utf8(msg).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?)
                }
                _ => Msg::Binary,
            });
        }
    }
}

/// Write one unfragmented, unmasked frame.
fn ws_write(w: &mut impl Write, op: u8, p: &[u8]) -> io::Result<()> {
    let mut h = Vec::with_capacity(10);
    h.push(0x80 | op);
    match p.len() {
        n if n < 126 => h.push(n as u8),
        n if n <= 0xFFFF => {
            h.push(126);
            h.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            h.push(127);
            h.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    w.write_all(&h)?;
    w.write_all(p)
}

// --------------------------------------------------- Windows named pipe

#[cfg(windows)]
pub use pipe::pipe;

#[cfg(windows)]
mod pipe {
    //! `\\.\pipe\NAME`, overlapped so that one thread can read while
    //! another writes. Compiled on Windows only; see docs/IPC.md for its
    //! test status.
    use super::{Server, serve_stream, spawn};
    use std::io::{self, Read, Write};
    use std::sync::Arc;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile};
    use windows_sys::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
        PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };
    use windows_sys::Win32::System::Threading::CreateEventW;

    /// One pipe instance, shared by its reader and writer threads.
    struct Pipe(HANDLE);
    // SAFETY: overlapped operations on one handle from two threads are
    // allowed; each uses its own OVERLAPPED and event.
    unsafe impl Send for Pipe {}
    // SAFETY: as above.
    unsafe impl Sync for Pipe {}

    impl Drop for Pipe {
        fn drop(&mut self) {
            // SAFETY: our handle, closed once.
            unsafe {
                DisconnectNamedPipe(self.0);
                CloseHandle(self.0);
            }
        }
    }

    impl Pipe {
        /// Run one overlapped operation to completion.
        fn wait(&self, f: impl FnOnce(*mut OVERLAPPED) -> i32) -> io::Result<usize> {
            // SAFETY: a manual-reset event, unnamed.
            let ev = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
            if ev.is_null() {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: zeroed OVERLAPPED is valid.
            let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
            ov.hEvent = ev;
            let r = f(&mut ov);
            let mut n = 0u32;
            let res = if r != 0 || unsafe { GetLastError() } == ERROR_IO_PENDING {
                // SAFETY: the operation started with `ov`; wait for it.
                if unsafe { GetOverlappedResult(self.0, &ov, &mut n, 1) } != 0 {
                    Ok(n as usize)
                } else {
                    Err(io::Error::last_os_error())
                }
            } else {
                Err(io::Error::last_os_error())
            };
            // SAFETY: our event.
            unsafe { CloseHandle(ev) };
            res
        }
    }

    struct Half(Arc<Pipe>);

    impl Read for Half {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            let h = self.0.0;
            match self.0.wait(|ov| {
                // SAFETY: `b` outlives the wait.
                unsafe { ReadFile(h, b.as_mut_ptr(), b.len().min(u32::MAX as usize) as u32, std::ptr::null_mut(), ov) }
            }) {
                Ok(n) => Ok(n),
                Err(e) if e.raw_os_error() == Some(109) => Ok(0), // ERROR_BROKEN_PIPE: end of stream
                Err(e) => Err(e),
            }
        }
    }

    impl Write for Half {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            let h = self.0.0;
            self.0.wait(|ov| {
                // SAFETY: `b` outlives the wait.
                unsafe { WriteFile(h, b.as_ptr(), b.len().min(u32::MAX as usize) as u32, std::ptr::null_mut(), ov) }
            })
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn create(name: &[u16]) -> io::Result<Pipe> {
        // SAFETY: a valid NUL-terminated name.
        let h = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                1 << 16,
                1 << 16,
                0,
                std::ptr::null(),
            )
        };
        if h == INVALID_HANDLE_VALUE { Err(io::Error::last_os_error()) } else { Ok(Pipe(h)) }
    }

    /// Listen on `\\.\pipe\NAME` (local clients only).
    pub fn pipe(server: Arc<Server>, name: &str) -> io::Result<()> {
        let full = if name.starts_with(r"\\.\pipe\") { name.to_owned() } else { format!(r"\\.\pipe\{name}") };
        let wide: Vec<u16> = full.encode_utf16().chain(std::iter::once(0)).collect();
        let mut first = Some(create(&wide)?);
        println!("pipe {full}");
        spawn("hm-serve-pipe".into(), move || {
            loop {
                let p = match first.take().map_or_else(|| create(&wide), Ok) {
                    Ok(p) => p,
                    Err(e) => {
                        eprintln!("hm-serve: pipe: {e}");
                        return;
                    }
                };
                let h = p.0;
                let connected = match p.wait(|ov| {
                    // SAFETY: our handle and OVERLAPPED.
                    unsafe { ConnectNamedPipe(h, ov) }
                }) {
                    Ok(_) => true,
                    Err(e) => e.raw_os_error() == Some(ERROR_PIPE_CONNECTED as i32),
                };
                if !connected {
                    continue;
                }
                let p = Arc::new(p);
                let sd_pipe = p.clone();
                let sd: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                    // SAFETY: our handle; ends pending reads and writes.
                    unsafe { DisconnectNamedPipe(sd_pipe.0) };
                });
                serve_stream(&server, Half(p.clone()), Half(p), sd);
            }
        });
        Ok(())
    }
}
