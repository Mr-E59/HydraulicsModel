//! `hm-serve`: the IPC server (docs/IPC.md, docs/INTEGRATION.md §10–§11).
//!
//! Runs simulations for clients over WebSocket (localhost), a Unix socket
//! or a Windows named pipe. Control messages are JSON; results travel as
//! Arrow IPC streams, one per subscription table. Built only on the public
//! C API (`hm.h`).

mod capi;
mod engine;
mod proto;
mod reader;
mod server;
mod transport;

use std::path::PathBuf;

const USAGE: &str = "\
usage: hm-serve [--ws ADDR] [--unix PATH] [--pipe NAME] [--static DIR]... [--inp-root DIR]

  --ws ADDR       WebSocket on a loopback address, e.g. 127.0.0.1:8765 (port 0:
                  any free port); the same port serves --static files over HTTP
  --unix PATH     Unix socket (Linux, macOS)
  --pipe NAME     Windows named pipe \\\\.\\pipe\\NAME
  --static DIR    serve the files of DIR on the WebSocket port (repeatable;
                  the first directory holding a path wins)
  --inp-root DIR  allow `open {inp_path}` for files below DIR

On start it prints one line per transport (`ws ws://127.0.0.1:PORT/`,
`unix PATH`, `pipe NAME`), then `ready`. Protocol: docs/IPC.md.";

fn main() {
    if let Err(e) = run() {
        eprintln!("hm-serve: {e}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mut ws, mut unix, mut pipe, mut statics, mut root) = (vec![], vec![], vec![], vec![], None);
    let mut i = 0;
    while i < args.len() {
        let a = args[i].clone();
        let mut val = || {
            i += 1;
            args.get(i).cloned().ok_or_else(|| format!("{a} needs a value\n{USAGE}"))
        };
        match a.as_str() {
            "--ws" => ws.push(val()?),
            "--unix" => unix.push(PathBuf::from(val()?)),
            "--pipe" => pipe.push(val()?),
            "--static" => statics.push(PathBuf::from(val()?)),
            "--inp-root" => root = Some(PathBuf::from(val()?)),
            "--version" => {
                println!(
                    "hm-serve {} (engine {}, protocol {})",
                    env!("CARGO_PKG_VERSION"),
                    capi::version(),
                    server::PROTOCOL
                );
                return Ok(());
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            a => return Err(format!("unknown argument {a:?}\n{USAGE}")),
        }
        i += 1;
    }
    if ws.is_empty() && unix.is_empty() && pipe.is_empty() {
        return Err(format!("no transport: give --ws, --unix or --pipe\n{USAGE}"));
    }
    let server = server::Server::new(root, statics);
    for a in &ws {
        transport::websocket(server.clone(), a).map_err(|e| format!("--ws {a}: {e}"))?;
    }
    #[cfg(not(unix))]
    if let Some(p) = unix.first() {
        return Err(format!("--unix {}: Unix sockets need Linux or macOS", p.display()));
    }
    #[cfg(unix)]
    for p in &unix {
        transport::unix(server.clone(), p.clone()).map_err(|e| format!("--unix {}: {e}", p.display()))?;
    }
    #[cfg(not(windows))]
    if let Some(n) = pipe.first() {
        return Err(format!("--pipe {n}: named pipes need Windows"));
    }
    #[cfg(windows)]
    for n in &pipe {
        transport::pipe(server.clone(), n).map_err(|e| format!("--pipe {n}: {e}"))?;
    }
    println!("ready");
    use std::io::Write;
    let _ = std::io::stdout().flush();
    loop {
        std::thread::park();
    }
}
