//! The Ouroboros Jam server on its own, for running on a home server (Chunk)
//! or in Docker. Players join it from the Jam tab in Ouroboros.
//!
//!     ouroboros-jam [--port 22150] [--code SECRET]
//!
//! The session code can also come from the OUROBOROS_JAM_CODE environment variable.

use ouroboros_jam::{self as jam, server::Server};
use std::net::UdpSocket;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

fn usage() -> ! {
    eprintln!("usage: ouroboros-jam [--port PORT] [--code SESSION_CODE]");
    std::process::exit(2)
}

fn main() {
    let mut port = std::env::var("OUROBOROS_JAM_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(jam::DEFAULT_PORT);
    let mut code = std::env::var("OUROBOROS_JAM_CODE").unwrap_or_default();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--port" | "-p" => port = args.next().and_then(|p| p.parse().ok()).unwrap_or_else(|| usage()),
            "--code" | "-c" => code = args.next().unwrap_or_else(|| usage()),
            "--help" | "-h" => usage(),
            _ => usage(),
        }
    }
    let sock = match UdpSocket::bind(("0.0.0.0", port)) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Couldn't listen on UDP port {port}: {e}");
            std::process::exit(1);
        }
    };
    println!(
        "Ouroboros Jam server listening on UDP port {port}{}",
        if code.is_empty() { " (no session code: anyone who knows the address can join)" } else { " with a session code" }
    );
    let log = Box::new(|m: String| println!("{m}"));
    Server::new(sock, code.trim().to_string(), log).run(Arc::new(AtomicBool::new(false)));
}
