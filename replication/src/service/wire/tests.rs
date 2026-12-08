//! Unit tests of a service link's messages, each read back as written, and
//! each cut short or of no kind refused (RULES.md D3102, R-TEST-1).

use super::*;
use turborel::error::Code;

/// One request of each kind.
fn requests() -> Vec<Request> {
    vec![
        Request::Status { group: 1 },
        Request::Create { group: 2 },
        Request::Claim { group: 3, nonce: 99, address: "c1:7400".into(), link: "c1:7500".into() },
        Request::Append { group: 4, epoch: 7, nonce: 99, records: vec![b"one".to_vec(), Vec::new(), vec![0_u8; 300]] },
        Request::Sync { group: 5, through: Lsn(12), view: 3 },
        Request::Read { group: 6, from: Lsn(3), most: 65_536 },
        Request::Floor { group: 7, through: Lsn(40) },
        Request::Pin { group: 8, holder: 5 },
        Request::Unpin { group: 9, holder: 5 },
        Request::Get { group: 10, name: "-m/0000000000000001".into(), offset: 64, most: 4096 },
        Request::List { group: 11, prefix: "-k/".into() },
        Request::Size { group: 12, name: "-c/1/0.1".into() },
        Request::CreateAt { group: 13, base: Lsn(1 << 40) },
        Request::Drop { group: 14 },
        Request::Follow { group: 15, holder: 77, address: "f1:7450".into() },
        Request::Followers { group: 16, nonce: 99 },
        Request::Copy { group: 15, to: 7, point: CopyPoint::End },
        Request::Copy { group: 15, to: 8, point: CopyPoint::Position(Lsn(42)) },
        Request::Copy { group: 15, to: 9, point: CopyPoint::Time(-5) },
        Request::Copy { group: 15, to: 10, point: CopyPoint::Point("BEFORE_SALE".into()) },
        Request::Restore { group: 15, point: CopyPoint::Position(Lsn(41)), order: vec![7; 32] },
        Request::Restore { group: 15, point: CopyPoint::Time(-6), order: Vec::new() },
        Request::Ordered { group: 15, order: vec![1, 2, 3] },
    ]
}

/// One answer of each kind, and each refusal.
fn answers() -> Vec<Answer> {
    let status = Status {
        known: true,
        serving: true,
        committed: Lsn(9),
        epoch: 4,
        leader: "c1:7400".into(),
        link: "c1:7500".into(),
        nonce: 7,
        floor: Lsn(2),
    };
    vec![
        Answer::Done,
        Answer::Status(status),
        Answer::Claimed { view: 2, at: Lsn(4) },
        Answer::Appended { view: 3, positions: vec![Lsn(5), Lsn(6)] },
        Answer::Synced(Lsn(6)),
        Answer::Records { committed: Lsn(6), records: vec![(Lsn(5), b"a".to_vec()), (Lsn(6), Vec::new())] },
        Answer::Pinned(Pinned { manifest: 3, start: Lsn(10), through: Lsn(20) }),
        Answer::Bytes(vec![1, 2, 3]),
        Answer::Names(vec!["a".into(), "b".into()]),
        Answer::Size(1 << 40),
        Answer::Heard(250),
        Answer::Copied(Copied { checkpoint: Lsn(10), branch: Lsn(14), records: 3, timeline: 2 }),
        Answer::Refused(Refusal::NotPrimary(Some(2))),
        Answer::Refused(Refusal::NotPrimary(None)),
        Answer::Refused(Refusal::Fenced(11)),
        Answer::Refused(Refusal::Unsettled(12)),
        Answer::Refused(Refusal::NoGroup),
        Answer::Refused(Refusal::Failed("the disk is full".into())),
        Answer::Refused(Refusal::Full("past STORAGE.MAX_BYTES".into())),
        Answer::Refused(Refusal::Unbound("bound to range 1 alone".into())),
    ]
}

/// Verifies: [EXTENSION] RULES.md D3102, D3590, D3601, D3603, D3730,
/// D3740, D3741, D3742, D3750, D3788. Every request and answer is read
/// back as it was written, its group kept, a creation at a base, a drop,
/// a copy at each kind of point, a restore and its ordered claim, a
/// follower's FOLLOW, a writer's FOLLOWERS and the answers HEARD and
/// COPIED among them, and each kind's first byte is one the registry
/// names. Among the refusals is that of a group a node's
/// certificate does not bind.
#[test]
fn every_message_is_read_back_as_written() {
    for request in requests() {
        let frame = request.encode().unwrap();
        assert!(crate::capabilities::SERVICE_KINDS.iter().any(|k| Some(&k.tag) == frame.first()));
        assert_eq!(Request::decode(&frame).unwrap(), request);
    }
    for answer in answers() {
        let frame = answer.encode().unwrap();
        assert!(crate::capabilities::SERVICE_KINDS.iter().any(|k| Some(&k.tag) == frame.first()));
        assert_eq!(Answer::decode(&frame).unwrap(), answer);
    }
    assert_eq!(Request::Append { group: 4, epoch: 1, nonce: 2, records: Vec::new() }.group(), 4);
    assert_eq!(Request::CreateAt { group: 13, base: Lsn(9) }.group(), 13);
    assert_eq!(Request::Drop { group: 14 }.group(), 14);
    assert_eq!(Request::Followers { group: 16, nonce: 1 }.group(), 16);
    let copy = Request::Copy { group: 1, to: 7, point: CopyPoint::End };
    assert_eq!((copy.group(), copy.groups()), (1, vec![1, 7]), "a copy acts on its range and on the copy's");
    assert_eq!(Request::Drop { group: 14 }.groups(), [14]);
    let mut odd = copy.encode().unwrap();
    *odd.last_mut().unwrap() = 9;
    assert!(Request::decode(&odd).unwrap_err().msg.contains("no point of a copy is of kind 9"));
}

/// Verifies: [EXTENSION] RULES.md D3102. A message cut short at any byte,
/// one with bytes past its end, and one of no kind are refused as a
/// connection's malformed message (SQLCODE -919), never read as another.
#[test]
fn a_message_cut_short_or_of_no_kind_is_refused() {
    for request in requests() {
        let frame = request.encode().unwrap();
        for cut in 0..frame.len() {
            assert_eq!(Request::decode(&frame[..cut]).unwrap_err().code, Code::Connection, "{request:?} cut at {cut}");
        }
        let mut long = frame.clone();
        long.push(0);
        assert!(Request::decode(&long).is_err(), "{request:?} with a byte past its end");
    }
    for answer in answers() {
        let frame = answer.encode().unwrap();
        for cut in 0..frame.len() {
            assert!(Answer::decode(&frame[..cut]).is_err(), "{answer:?} cut at {cut}");
        }
    }
    let mut odd = vec![0x7F];
    odd.extend_from_slice(&1_u64.to_le_bytes());
    assert!(Request::decode(&odd).unwrap_err().msg.contains("no request is of kind 127"));
    assert!(Answer::decode(&[0x7F]).unwrap_err().msg.contains("no answer is of kind 127"));
    assert!(Answer::decode(&[crate::capabilities::service::REFUSED, 9]).unwrap_err().msg.contains("no refusal is of kind 9"));
}
