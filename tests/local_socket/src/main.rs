//! `local_socket_server PATH`: serves the test scope on the local socket at PATH until it is killed, and says
//! `listening` once programs can connect.

use std::io::Write;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or_else(|| std::io::Error::other("usage: local_socket_server PATH"))?;
    local_socket::server::serve(path.as_ref(), || {
        let mut out = std::io::stdout();
        // the starter waits for this line; without it, it is gone
        let _ = writeln!(out, "listening").and_then(|()| out.flush());
    })
    .await
}
