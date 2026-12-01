//! \[EXTENSION\] The sockets of the links between members (RULES.md D1515).
//! A link's frames are small and each is answered, so none waits to be
//! sent with the next. Every connection a member makes or takes sends each
//! write at once, as a client's connection does (`transport.rs`).

use std::net::SocketAddr;

use tokio::net::{TcpListener, TcpStream};

/// A connection made to `host` at `port`, sending each write at once.
pub(super) async fn connected(host: &str, port: u16) -> std::io::Result<TcpStream> {
    at_once(TcpStream::connect((host, port)).await?)
}

/// A connection `listener` took and its peer, the connection sending each
/// write at once, or why it could not be made to.
pub(super) async fn accepted(listener: &TcpListener) -> std::io::Result<(std::result::Result<TcpStream, String>, SocketAddr)> {
    let (stream, peer) = listener.accept().await?;
    Ok((at_once(stream).map_err(|e| e.to_string()), peer))
}

/// `stream`, set to send each write at once.
fn at_once(stream: TcpStream) -> std::io::Result<TcpStream> {
    stream.set_nodelay(true)?;
    Ok(stream)
}

// Unit tests. Both ends of a link send each write at once (RULES.md
// R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D1515. A connection a member makes to
    /// another, and the one the other takes, each have TCP_NODELAY set, so
    /// a small frame is sent at once and not held for the next.
    #[test]
    fn both_ends_of_a_link_send_each_write_at_once() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_io().build().unwrap();
        runtime.block_on(async {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let (made, taken) = tokio::join!(connected("127.0.0.1", port), accepted(&listener));
            assert!(made.unwrap().nodelay().unwrap(), "the connection made");
            assert!(taken.unwrap().0.unwrap().nodelay().unwrap(), "the connection taken");
        });
    }
}
