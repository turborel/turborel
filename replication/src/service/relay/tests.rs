//! Unit tests of a log service member's relay: its records wrapped and read
//! back, its state kept in its file with a digest, and what it keeps of the
//! records it is given (RULES.md D3101, R-TEST-1).

use std::path::Path;

use super::*;
use turborel::disk::memory::MemoryFileSystem;
use turborel::log::MemoryLog;

/// A relay in a file system in memory, and the file system.
fn relay() -> (Relay, Arc<dyn FileSystem>) {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    (Relay::open(Arc::clone(&fs), Path::new("/g1")).unwrap(), fs)
}

/// `records` as replay is given them, from position `from`.
fn given(from: u64, records: &[Vec<u8>]) -> Vec<Result<(Lsn, Vec<u8>)>> {
    records.iter().zip(from..).map(|(r, at)| Ok((Lsn(at), r.clone()))).collect()
}

/// Verifies: [EXTENSION] RULES.md D3101, D3788. Each record is read back
/// as it was wrapped, a claim with its writer's link address. One empty, of
/// no tag, or cut short is refused as damaged.
#[test]
fn records_are_unwrapped_as_wrapped() {
    assert_eq!(unwrap(&data(b"row")).unwrap(), Wrapped::Data(b"row"));
    assert_eq!(unwrap(&data(b"")).unwrap(), Wrapped::Data(b""));
    assert_eq!(unwrap(&claim(7, ("c1:9", "c1:10"))).unwrap(), Wrapped::Claim(7, "c1:9".into(), "c1:10".into()));
    assert_eq!(unwrap(&floor(Lsn(30))).unwrap(), Wrapped::Floor(Lsn(30)));
    assert_eq!(unwrap(&[]).unwrap_err().code, Code::Corrupt);
    assert!(unwrap(&[9, 1]).unwrap_err().msg.contains("tag 9"));
    let whole = claim(7, ("c1:9", ""));
    assert!(unwrap(&whole[..whole.len() - 1]).is_err());
    let mut long = floor(Lsn(1));
    long.push(0);
    assert!(unwrap(&long).is_err());
}

/// Verifies: [EXTENSION] RULES.md D3101, D3788. A state is read back as it
/// was written, its writer's link address too. One whose digest fails, cut short, or of another file is
/// refused as damaged.
#[test]
fn a_state_is_read_back_unless_damaged() {
    let state = RelayState { epoch: 4, nonce: 9, leader: "c1:9".into(), link: "c1:10".into(), floor: Lsn(3), through: Lsn(8) };
    let bytes = state.encode();
    assert_eq!(RelayState::decode(&bytes).unwrap(), state);
    let mut flipped = bytes.clone();
    flipped[9] ^= 1;
    assert!(RelayState::decode(&flipped).unwrap_err().msg.contains("digest"));
    assert!(RelayState::decode(&bytes[..4]).is_err());
    let mut other = b"NOTRELAY".to_vec();
    other.extend_from_slice(&xxh3_64(b"NOTRELAY").to_le_bytes());
    assert!(RelayState::decode(&other).unwrap_err().msg.contains("no relay's state"));
}

/// Verifies: [EXTENSION] RULES.md D3101. A relay given records keeps the
/// last claim, by its position, and the highest floor, and writes them to
/// its file as they change, so a relay opened again from it knows both. A
/// floor lower than the one kept changes nothing. Its export is its state,
/// with no files, and a relay importing it takes the state and its file.
#[test]
fn a_relay_keeps_the_claim_and_the_floor() {
    let (relay, fs) = relay();
    let records = [data(b"a"), claim(5, ("c1:9", "")), data(b"b"), floor(Lsn(2)), claim(6, ("c2:9", "")), floor(Lsn(1))];
    let last = relay.replay(&mut given(1, &records).into_iter()).unwrap();
    assert_eq!(last, Lsn(6));
    let kept = RelayState { epoch: 5, nonce: 6, leader: "c2:9".into(), link: String::new(), floor: Lsn(2), through: Lsn(6) };
    assert_eq!(relay.state(), kept);
    assert_eq!(relay.current(), (5, "c2:9".to_owned(), String::new()));
    let again = Relay::open(Arc::clone(&fs), Path::new("/g1")).unwrap();
    assert_eq!(again.state(), kept);
    assert_eq!(again.reopen().unwrap(), Lsn(6));
    assert_eq!(relay.replay(&mut std::iter::empty::<Result<(Lsn, Vec<u8>)>>()).unwrap(), Lsn(0), "nothing given");
    let export = relay.export().unwrap();
    assert_eq!(export.files().len(), 0);
    let (other, other_fs) = self::relay();
    assert_eq!(other.import(export).unwrap(), Lsn(6));
    assert_eq!(other.state(), kept);
    assert_eq!(Relay::open(other_fs, Path::new("/g1")).unwrap().state(), kept);
    let damaged = relay.replay(&mut given(7, &[vec![9]]).into_iter()).unwrap_err();
    assert_eq!(damaged.code, Code::Corrupt);
}

/// Verifies: [EXTENSION] RULES.md D3101. A relay takes a client's records
/// only while it serves, and only from the writer of the claim in force.
/// A claim it appends is in force at once, by its position, and a writer of
/// an earlier claim is fenced, told the epoch in force, as is a writer of
/// another nonce, whose claim the position named once. A claim not yet
/// committed takes no append. Promoted over a log
/// holding a claim not yet given, it knows that claim, so a writer fenced
/// before a view change stays fenced after.
#[test]
fn only_the_writer_of_the_claim_in_force_appends() {
    let (relay, _) = relay();
    let all = Lsn(u64::MAX);
    assert_eq!(relay.append((0, 3, all), &[b"x".to_vec()]).unwrap_err().state, Some(turborel::error::SqlState::CONNECTION_FAILURE));
    let log: Arc<dyn Log> = Arc::new(MemoryLog::new());
    log.append(&data(b"before")).unwrap();
    log.append(&claim(3, ("c3:9", ""))).unwrap();
    relay.promote(Arc::clone(&log)).unwrap();
    assert_eq!(relay.current(), (2, "c3:9".to_owned(), String::new()), "the claim held, not yet given, is in force");
    assert_eq!(relay.append((0, 3, all), &[b"x".to_vec()]).unwrap(), Taken::Fenced(2));
    assert_eq!(relay.append((2, 9, all), &[b"x".to_vec()]).unwrap(), Taken::Fenced(2), "a claim at its position is another's");
    assert_eq!(relay.append((2, 3, Lsn(1)), &[b"x".to_vec()]).unwrap(), Taken::Unsettled(2), "its claim is not committed");
    assert_eq!(relay.append((2, 3, all), &[b"y".to_vec(), b"z".to_vec()]).unwrap(), Taken::At(vec![Lsn(3), Lsn(4)]));
    let at = relay.claim(4, ("c4:9", "")).unwrap();
    assert_eq!(at, Lsn(5));
    assert_eq!(relay.append((2, 3, all), &[b"late".to_vec()]).unwrap(), Taken::Fenced(5));
    assert_eq!(relay.set_floor(Lsn(3)).unwrap(), Lsn(6));
    let held: Vec<Vec<u8>> = log.read_from(Lsn(3)).map(|r| r.unwrap().1).collect();
    assert_eq!(held, [data(b"y"), data(b"z"), claim(4, ("c4:9", "")), floor(Lsn(3))]);
    relay.depose().unwrap();
    assert!(relay.claim(1, ("x", "")).is_err() && relay.set_floor(Lsn(1)).is_err());
    relay.retire().unwrap();
    assert!(relay.log().is_none());
}
