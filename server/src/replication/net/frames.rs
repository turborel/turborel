//! \[EXTENSION\] The frames of the links between nodes (RULES.md D57,
//! D3103), each its length and then its bytes, and the time an attempt to
//! connect is given. The group's link, a part's and a service link frame
//! alike.

use std::future::Future;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use turborel::error::Result;

use super::refused;

/// \[DESIGN\] The longest frame taken. It is large, as a view change may
/// carry a log.
const MAX_FRAME: usize = 256 * 1024 * 1024;
/// \[DESIGN\] The most of a frame's bytes reserved before they arrive.
/// Past it, the buffer grows as they do, so a header alone holds little,
/// whatever length it says.
const RESERVED: usize = 64 * 1024;
/// The host and port of `address`, as `host:port`.
pub(in crate::replication) fn host_and_port(address: &str) -> Result<(String, u16)> {
    let (host, port) = address.rsplit_once(':').ok_or_else(|| refused(&format!("{address} is not host:port")))?;
    let port = port.parse::<u16>().map_err(|_| refused(&format!("{address} is not host:port")))?;
    Ok((host.trim().to_owned(), port))
}

/// Writes `frame`, its length and then its bytes.
pub(in crate::replication) async fn write_frame<S: AsyncWrite + Unpin>(stream: &mut S, frame: &[u8]) -> std::io::Result<()> {
    let len = u32::try_from(frame.len()).map_err(|_| std::io::Error::other("a frame too long"))?;
    stream.write_all(&len.to_le_bytes()).await?;
    stream.write_all(frame).await?;
    stream.flush().await
}

/// Reads a frame, its length and then its bytes. They are read as they
/// arrive, `RESERVED` of them reserved at first.
pub(in crate::replication) async fn read_frame<S: AsyncRead + Unpin>(stream: &mut S) -> std::io::Result<Vec<u8>> {
    let mut len = [0_u8; 4];
    stream.read_exact(&mut len).await?;
    let len = usize::try_from(u32::from_le_bytes(len)).unwrap_or(usize::MAX);
    if len > MAX_FRAME {
        return Err(std::io::Error::other(format!("a frame of {len} bytes, past {MAX_FRAME}")));
    }
    let mut frame = Vec::with_capacity(len.min(RESERVED));
    let wanted = u64::try_from(len).unwrap_or(u64::MAX);
    (&mut *stream).take(wanted).read_to_end(&mut frame).await?;
    if frame.len() < len {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    Ok(frame)
}

/// What `connecting` makes of a connection to `address`, given `attempt`
/// to do so.
pub(in crate::replication) async fn within<T>(
    attempt: Duration,
    address: &str,
    connecting: impl Future<Output = std::io::Result<T>>,
) -> std::result::Result<T, String> {
    tokio::time::timeout(attempt, connecting)
        .await
        .map_err(|_| format!("{address}: no answer within {attempt:?}"))?
        .map_err(|e| format!("{address}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    /// Verifies: [DESIGN] RULES.md D57. A frame is read whole, its bytes
    /// as they arrive, the next frame after it untouched. A header that
    /// says more than then comes fails the read as cut short. One past
    /// `MAX_FRAME` is refused before any of its bytes is read.
    #[test]
    fn a_frame_is_read_as_its_bytes_arrive() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        runtime.block_on(async {
            let (mut near, mut far) = tokio::io::duplex(16);
            let sending = tokio::spawn(async move {
                write_frame(&mut far, &[7_u8; 100]).await.unwrap();
                write_frame(&mut far, b"next").await.unwrap();
                let most = u32::try_from(MAX_FRAME).unwrap();
                far.write_all(&most.to_le_bytes()).await.unwrap();
                far.write_all(b"cut").await.unwrap();
            });
            assert_eq!(read_frame(&mut near).await.unwrap(), [7_u8; 100]);
            assert_eq!(read_frame(&mut near).await.unwrap(), b"next");
            sending.await.unwrap();
            let cut = read_frame(&mut near).await.unwrap_err();
            assert_eq!(cut.kind(), std::io::ErrorKind::UnexpectedEof, "{cut}");
            let past = u32::try_from(MAX_FRAME.saturating_add(1)).unwrap().to_le_bytes();
            assert!(read_frame(&mut past.as_slice()).await.is_err(), "past MAX_FRAME");
        });
    }
}
