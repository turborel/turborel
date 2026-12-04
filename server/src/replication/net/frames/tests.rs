// Unit tests of a link's frames and pieces, a service link's among them
// (RULES.md R-TEST-1, D57, D3102, D3304).

use super::blocking::write_pieces_blocking;
use super::*;

/// A runtime of one thread.
fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().build().unwrap()
}

/// Verifies: [DESIGN] RULES.md D57. A frame is read whole, its bytes
/// as they arrive, the next frame after it untouched. A header that
/// says more than then comes fails the read as cut short. One past
/// `MAX_FRAME` is refused before any of its bytes is read, and so is one
/// whose length is marked `MORE`, as a reader of a build before pieces
/// takes it.
#[test]
fn a_frame_is_read_as_its_bytes_arrive() {
    runtime().block_on(async {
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
        assert_eq!(cut.kind(), io::ErrorKind::UnexpectedEof, "{cut}");
        let past = u32::try_from(MAX_FRAME.saturating_add(1)).unwrap().to_le_bytes();
        assert!(read_frame(&mut past.as_slice()).await.is_err(), "past MAX_FRAME");
        let marked = (MORE | 3).to_le_bytes();
        assert!(read_frame(&mut [marked.as_slice(), b"abc".as_slice()].concat().as_slice()).await.is_err(), "a piece");
    });
}

/// Verifies: [DESIGN] RULES.md D3304. A message of `MAX_FRAME` and one
/// more bytes, written in pieces, is read back whole, and what the reader
/// held of it until then is counted no more. Regression test (R-TEST-7).
/// A frame past `MAX_FRAME` was refused, and its connection dropped, so a
/// view change carrying a long log never completed.
#[test]
fn a_message_past_max_frame_crosses_whole_in_pieces() {
    runtime().block_on(async {
        let (mut near, mut far) = tokio::io::duplex(1 << 20);
        let len = MAX_FRAME.saturating_add(1);
        let writing = tokio::spawn(async move {
            let mut message = vec![7_u8; len];
            *message.last_mut().unwrap() = 9;
            write_message(&mut far, &message).await.unwrap();
        });
        let counter = Counter::default();
        let whole = Pieces::new(&counter).next(&mut near).await.unwrap();
        writing.await.unwrap();
        assert_eq!(whole.len(), len);
        assert!(whole.iter().take(MAX_FRAME).all(|&b| b == 7));
        assert_eq!(whole.last(), Some(&9));
        assert_eq!(counter.bytes(), 0);
    });
}

/// Verifies: [DESIGN] RULES.md D3304. A heartbeat between the pieces of a
/// message is heard as one, and the message is then read whole. What the
/// reader holds of a message not yet whole is counted, and counted no more
/// once the reader is let go, as its connection ends.
#[test]
fn a_heartbeat_between_pieces_is_heard() {
    runtime().block_on(async {
        let (mut near, mut far) = tokio::io::duplex(1 << 10);
        write_piece(&mut far, b"one ", true).await.unwrap();
        write_frame(&mut far, &[]).await.unwrap();
        write_piece(&mut far, b"two", false).await.unwrap();
        write_piece(&mut far, b"cut", true).await.unwrap();
        let counter = Counter::default();
        let mut pieces = Pieces::new(&counter);
        assert_eq!(pieces.next(&mut near).await.unwrap(), b"", "the heartbeat");
        assert_eq!(counter.bytes(), 4, "the first piece held");
        assert_eq!(pieces.next(&mut near).await.unwrap(), b"one two");
        assert_eq!(counter.bytes(), 0);
        drop(far);
        assert!(pieces.next(&mut near).await.is_err(), "cut short");
        assert_eq!(counter.bytes(), 3);
        drop(pieces);
        assert_eq!(counter.bytes(), 0, "let go");
    });
}

/// Verifies: [DESIGN] RULES.md D3304. A piece is a frame, refused past
/// `MAX_FRAME` before any of its bytes is read, though marked `MORE`.
#[test]
fn a_piece_past_max_frame_is_refused() {
    runtime().block_on(async {
        let past = MORE | u32::try_from(MAX_FRAME.saturating_add(1)).unwrap();
        let counter = Counter::default();
        let refused = Pieces::new(&counter).next(&mut past.to_le_bytes().as_slice()).await.unwrap_err();
        assert!(refused.to_string().contains("past"), "{refused}");
        let most = MORE | u32::try_from(MAX_FRAME).unwrap();
        let mut stream = most.to_le_bytes().to_vec();
        stream.extend_from_slice(&[1_u8; 3]);
        let cut = Pieces::new(&counter).next(&mut stream.as_slice()).await.unwrap_err();
        assert_eq!(cut.kind(), io::ErrorKind::UnexpectedEof, "a piece of MAX_FRAME is read");
    });
}

/// Verifies: [DESIGN] RULES.md D3304. A message within a piece is written
/// as one frame, which a reader of a build before pieces takes.
#[test]
fn a_message_within_a_piece_is_one_frame() {
    runtime().block_on(async {
        let mut written = Vec::new();
        write_message(&mut written, b"short").await.unwrap();
        assert_eq!(read_frame(&mut written.as_slice()).await.unwrap(), b"short");
    });
}

/// Verifies: [DESIGN] RULES.md D3102, D3304. Over a service link, a
/// client's Append whose records pass the longest piece is written in
/// pieces from its blocking side and read whole by the node's, and an
/// object's bytes past it cross back whole the same way. The pieces are
/// made small here, as `MAX_FRAME` is too long for a test to pass at
/// each end. Before pieces, the node refused such a request's length and
/// dropped the link, so one transaction past `MAX_FRAME` never committed.
#[test]
fn a_service_request_past_a_piece_crosses_whole() {
    use std::io::Write as _;
    use turborel_replication::service::{Answer, Request};
    const SMALL: usize = 4096;
    let records: Vec<Vec<u8>> = (0..40_u8).map(|n| vec![n; 1000]).collect();
    let request = Request::Append { group: 1, epoch: 2, nonce: 3, records };
    let answer = Answer::Bytes((0..10 * SMALL).map(|n| u8::try_from(n.rem_euclid(251)).unwrap()).collect());
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (sent, told) = (request.clone(), answer.clone());
        let client = std::thread::spawn(move || {
            let mut stream = std::net::TcpStream::connect(address).unwrap();
            let frame = sent.encode().unwrap();
            assert!(frame.len() > 8 * SMALL, "the request passes several pieces");
            write_pieces_blocking(&mut stream, &frame, SMALL).unwrap();
            stream.flush().unwrap();
            assert_eq!(Answer::decode(&read_message_blocking(&mut stream).unwrap()).unwrap(), told);
        });
        let (mut stream, _) = listener.accept().await.unwrap();
        let counter = Counter::default();
        let taken = Pieces::new(&counter).next(&mut stream).await.unwrap();
        assert_eq!(Request::decode(&taken).unwrap(), request);
        assert_eq!(counter.bytes(), 0, "nothing held once whole");
        write_pieces(&mut stream, &answer.encode().unwrap(), SMALL).await.unwrap();
        tokio::task::spawn_blocking(move || client.join().unwrap()).await.unwrap();
    });
}
