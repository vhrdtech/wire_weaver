//! The streams that only a program on a PC can open (feature `connect`): TCP and the pipes of a command. A browser
//! page has neither, the module is left out on `wasm32`.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use futures_util::io::{AsyncRead, AsyncWrite};
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

/// The read half of a connection.
pub type BoxRead = Box<dyn AsyncRead + Send + Unpin>;
/// The write half of a connection.
pub type BoxWrite = Box<dyn AsyncWrite + Send + Unpin>;

/// A TCP connection to `addr`, `host:port`, as its two halves.
pub async fn tcp(addr: &str) -> io::Result<(BoxRead, BoxWrite)> {
    let stream = tokio::net::TcpStream::connect(addr).await?;
    // messages are small and flushed on purpose: Nagle would only delay them
    stream.set_nodelay(true)?;
    let (r, w) = stream.into_split();
    Ok((Box::new(r.compat()), Box::new(w.compat_write())))
}

/// Starts `program` with `args`, its stdin and stdout the stream; its stderr is this program's. The command is
/// killed once the write half is dropped.
pub fn spawn(program: &str, args: &[String]) -> io::Result<(BoxRead, BoxWrite)> {
    let mut child = tokio::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(io::Error::other("the command's pipes were not made"));
    };
    let stdin = ChildStdin {
        stdin: stdin.compat_write(),
        _child: child,
    };
    Ok((Box::new(stdout.compat()), Box::new(stdin)))
}

/// A command's stdin, which holds the command: it ends with the connection.
struct ChildStdin {
    stdin: tokio_util::compat::Compat<tokio::process::ChildStdin>,
    _child: tokio::process::Child,
}

impl AsyncWrite for ChildStdin {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stdin).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stdin).poll_flush(cx)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stdin).poll_close(cx)
    }
}
