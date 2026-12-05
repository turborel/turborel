//! Unit tests of a connection's wire, its requests framed from the bytes
//! that arrive and its replies queued (RULES.md R-TEST-1).

use super::*;

/// A wire of one end of a pipe of `capacity` bytes, taking bodies of
/// at most `max_body`, and the other end.
fn piped(capacity: usize, max_body: u32) -> (Wire, tokio::io::DuplexStream) {
    let (near, far) = tokio::io::duplex(capacity);
    (Wire::new(Box::new(near), max_body, TypeRegistry::default()), far)
}

/// `request`, encoded.
fn encoded(request: &Request) -> Vec<u8> {
    let mut out = Vec::new();
    request.encode(&mut out);
    out
}

/// Verifies: [DESIGN] RULES.md D42. A request is read whole from the
/// bytes it arrives in, however they are split. The next sent with it
/// is found arrived, taken if asked for, and left if not or if it is not
/// whole. A wire that no thread reads itself reads nothing apart from
/// the runtime and sends nothing so, and the runtime sends it all.
#[test]
fn requests_are_framed_from_the_bytes_that_arrive() {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let (mut wire, mut far) = piped(1024, 1024);
        let mut bytes = encoded(&Request::Query { sql: "SELECT 1".into(), ends: false, attributes: Vec::new(), multi: false });
        bytes.extend(encoded(&Request::Terminate));
        bytes.extend(encoded(&Request::Fetch { statement: 1, cursor: 0, rows: 2, orientation: turborel::db::Orientation::Next }));
        let rest = bytes.split_off(3);
        far.write_all(&bytes).await.unwrap();
        let far = tokio::spawn(async move {
            far.write_all(&rest).await.unwrap();
            far
        });
        {
            let Request::Query { sql, .. } = wire.receive().await.unwrap() else { panic!("not the value expected") };
            assert_eq!(sql, "SELECT 1");
        }
        assert!(!wire.is_direct());
        assert!(!wire.fill_within(Duration::from_millis(1)).unwrap(), "not read apart from the runtime");
        assert!(matches!(wire.arrived(|_| None::<()>), Arrived::Left), "whole, not taken");
        let terminate = wire.arrived(|request| matches!(request, Request::Terminate).then_some(()));
        assert!(matches!(terminate, Arrived::Taken(())));
        assert!(matches!(wire.receive().await.unwrap(), Request::Fetch { statement: 1, cursor: 0, rows: 2, .. }));
        assert!(matches!(wire.arrived(|_| Some(())), Arrived::Awaited), "nothing there");
        wire.queue(&[Reply::Suspended]);
        assert!(!wire.sent_now().unwrap(), "not written apart from the runtime");
        wire.send_rest().await.unwrap();
        let mut far = far.await.unwrap();
        let mut expected = Vec::new();
        Reply::Suspended.encode(&mut expected);
        let mut got = vec![0; expected.len()];
        far.read_exact(&mut got).await.unwrap();
        assert_eq!(got, expected);
        wire.close().await;
        assert_eq!(far.read(&mut got).await.unwrap(), 0, "closed");
    });
}

/// Verifies: [DESIGN] RULES.md D231, D233. Replies queued wait behind
/// those not yet sent and go in one write. Once all are sent, the next
/// queued begins the buffer anew, so it holds one write's replies, not
/// every reply sent. A request come whole is seen without taking it.
/// Many come whole hold the inbox at `INBOX`, and the server reads no
/// more until they are taken.
#[test]
fn replies_queue_into_one_write_and_requests_are_seen_whole() {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let (mut wire, mut far) = piped(1 << 20, 1 << 20);
        let mut one = Vec::new();
        Reply::Suspended.encode(&mut one);
        wire.queue(&[Reply::Suspended]);
        wire.queue(&[Reply::Suspended]);
        assert_eq!(wire.queued(), 2 * one.len(), "behind the first");
        wire.send_rest().await.unwrap();
        assert_eq!(wire.queued(), 0);
        wire.queue(&[Reply::Suspended]);
        assert_eq!(wire.out.len(), one.len(), "begun anew");
        wire.send_rest().await.unwrap();
        let mut got = vec![0; 3 * one.len()];
        far.read_exact(&mut got).await.unwrap();
        assert_eq!(got, one.repeat(3));
        assert!(!wire.has_whole());
        let mut many = Vec::new();
        for _ in 0..2_000_u32 {
            many.extend(encoded(&Request::Fetch { statement: 1, cursor: 0, rows: 2, orientation: turborel::db::Orientation::Next }));
        }
        far.write_all(&many).await.unwrap();
        assert!(matches!(wire.receive().await.unwrap(), Request::Fetch { .. }));
        assert!(wire.has_whole(), "the next come whole, not taken");
        assert_eq!(wire.inbox.len(), INBOX, "read no further than the inbox");
    });
}

/// Whether `receiving` is still waiting after a moment.
async fn still_waiting(receiving: impl Future<Output = Result<Request>>) -> bool {
    tokio::time::timeout(Duration::from_millis(50), receiving).await.is_err()
}

/// Verifies: [DESIGN] RULES.md D42. A body longer than
/// SERVER.MAX_MESSAGE_BYTES is refused by its header, before it is
/// read. A long body allowed is taken as its bytes arrive. The inbox
/// grows by at most `RESERVED` at a time, is never reserved whole, and
/// shrinks back once the request is taken. A client closing within a
/// message fails the connection.
#[test]
fn a_body_is_taken_as_it_arrives_never_reserved_whole() {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let (mut short, mut client) = piped(1 << 20, 16);
        let long = Request::Query { sql: "x".repeat(200_000), ends: false, attributes: Vec::new(), multi: false };
        let bytes = encoded(&long);
        client.write_all(&bytes[..HEADER]).await.unwrap();
        let refused = short.receive().await.unwrap_err();
        assert!(refused.msg.contains("longer than"), "{}", refused.msg);
        let (mut wire, mut far) = piped(1 << 20, u32::MAX);
        far.write_all(&bytes[..RESERVED]).await.unwrap();
        assert!(still_waiting(wire.receive()).await);
        assert!(wire.inbox.len() <= bytes.len() && wire.inbox.len() < 2 * RESERVED, "grown by steps: {}", wire.inbox.len());
        far.write_all(&bytes[RESERVED..]).await.unwrap();
        {
            let Request::Query { sql, .. } = wire.receive().await.unwrap() else { panic!("not the value expected") };
            assert_eq!(sql.len(), 200_000);
        }
        assert_eq!(wire.inbox.len(), INBOX, "shrunk back");
        far.write_all(&bytes[..HEADER + 10]).await.unwrap();
        drop(far);
        assert!(wire.receive().await.unwrap_err().msg.contains("closed within a message"));
    });
}
