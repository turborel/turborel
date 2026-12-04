//! A group of the log service as a member holds it (RULES.md D3100 to
//! D3102). A member alone, its journal on files in memory, is driven turn
//! by turn. It answers a writer's claim, appends and syncs, reads the
//! committed records without the service's own, and lets go the records
//! below a floor. Opened again from its files, it knows the claim and the
//! floor. Groups of three, under faults, run in the simulator
//! (`cluster.rs`).

use std::path::PathBuf;
use std::sync::Arc;

use turborel::db::Standby;
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::{Code, Result, SqlError};
use turborel::log::Lsn;
use turborel_replication::driver::{Joined, Ticker, Unwatched, Wait};
use turborel_replication::service::{Answer, LogMember, MemberFiles, Refusal, Request};
use turborel_replication::{Driver, ReplicaId, Transport, WholeFiles};
use turborel_test_support::replication::configuration;

/// A transport of a group of one. It sends nothing.
struct Alone;

impl Transport for Alone {
    fn send(&self, to: ReplicaId, _frame: &[u8]) -> Result<()> {
        Err(SqlError::new(Code::Api, format!("[TOOL] replica {} is no member", to.0)))
    }
    fn members(&self) -> Vec<ReplicaId> {
        vec![ReplicaId(1)]
    }
}

/// A tick at every turn.
struct EveryTurn;

impl Ticker for EveryTurn {
    fn take(&self) -> u64 {
        1
    }
}

/// A sync's wait that moves the driver on itself.
struct Stepping;

impl Wait for Stepping {
    fn wait(&self, driver: &Arc<Driver>) -> Result<()> {
        driver.step_inputs()
    }
}

/// What a member alone is joined to.
fn joined(fs: &Arc<dyn FileSystem>) -> Joined {
    Joined {
        transport: Arc::new(Alone),
        inbox: Arc::default(),
        ticker: Arc::new(EveryTurn),
        wait: Arc::new(Stepping),
        watch: Arc::new(Unwatched),
        transfer: Arc::new(WholeFiles::new(Arc::clone(fs), PathBuf::from("/log/g1/transfer"))),
    }
}

/// The member of group 1, alone, kept in `fs`, new if `new`, turned until
/// it serves.
fn member(fs: &Arc<dyn FileSystem>, new: bool) -> LogMember {
    let files = MemberFiles {
        fs: Arc::clone(fs),
        dir: PathBuf::from("/log/g1"),
        members: (configuration(&[ReplicaId(1)]), ReplicaId(1)),
        new,
        retain_bytes: 0,
    };
    let member = LogMember::open(1, &files, joined(fs)).unwrap();
    for _ in 0..500 {
        if member.status().serving {
            break;
        }
        turns(&member, 1);
    }
    assert!(member.status().serving, "{}", member.driver().describe());
    member
}

/// `count` turns of `member`'s driver over its relay.
fn turns(member: &LogMember, count: u32) {
    let relay: Arc<dyn Standby> = Arc::clone(member.relay());
    for _ in 0..count {
        member.driver().turn(&*relay).unwrap();
    }
}

/// Verifies: [EXTENSION] RULES.md D3100, D3101, D3102. A member alone,
/// new, serves. A writer's claim takes the position of its record as its
/// epoch, and synced, is committed. The writer appends at that epoch, and a
/// writer of no claim in force is fenced. The committed records are read
/// without the claim, each at its position, and a sync answers once its
/// position is committed. A floor lets the records below it go, and a
/// read from before it is refused. Opened again from its files, the member
/// knows the claim and the floor, and fences the writer before a new claim.
#[test]
fn a_member_serves_a_writer_and_keeps_its_claim() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let member = member(&fs, true);
    let claimed = member.handle(&Request::Claim { group: 1, nonce: 7, address: "c1:7400".into() }, false);
    let Answer::Claimed { epoch, at } = claimed else { panic!("{claimed:?}") };
    assert_eq!(Lsn(epoch), at);
    turns(&member, 3);
    assert_eq!(member.handle(&Request::Sync { group: 1, through: at }, true), Answer::Synced(at));
    let records = vec![b"one".to_vec(), b"two".to_vec()];
    let appended = member.handle(&Request::Append { group: 1, epoch, records: records.clone() }, false);
    assert_eq!(appended, Answer::Appended(vec![Lsn(at.0 + 1), Lsn(at.0 + 2)]));
    let stale = member.handle(&Request::Append { group: 1, epoch: epoch + 9, records: records.clone() }, false);
    assert_eq!(stale, Answer::Refused(Refusal::Fenced(epoch)));
    turns(&member, 3);
    let read = member.handle(&Request::Read { group: 1, from: Lsn(0), most: 1 << 20 }, false);
    let Answer::Records { committed, records: held } = read else { panic!("{read:?}") };
    assert!(committed >= Lsn(at.0 + 2), "{committed:?}");
    assert_eq!(held, [(Lsn(at.0 + 1), b"one".to_vec()), (Lsn(at.0 + 2), b"two".to_vec())]);
    let status = member.status();
    assert_eq!((status.epoch, status.leader.as_str()), (epoch, "c1:7400"));

    assert_eq!(member.handle(&Request::Floor { group: 1, through: Lsn(at.0 + 2) }, false), Answer::Done);
    turns(&member, 3);
    assert_eq!(member.status().floor, Lsn(at.0 + 2));
    let gone = member.handle(&Request::Read { group: 1, from: Lsn(1), most: 1 << 20 }, false);
    let Answer::Refused(Refusal::Failed(why)) = gone else { panic!("{gone:?}") };
    assert!(why.contains("let go"), "{why}");
    let store = member.handle(&Request::List { group: 1, prefix: String::new() }, false);
    assert!(matches!(store, Answer::Refused(Refusal::Failed(_))));
    drop(member);

    let again = self::member(&fs, false);
    let status = again.status();
    assert_eq!((status.epoch, status.floor), (epoch, Lsn(at.0 + 2)));
    let next = again.handle(&Request::Claim { group: 1, nonce: 8, address: "c2:7400".into() }, false);
    let Answer::Claimed { epoch: later, .. } = next else { panic!("{next:?}") };
    assert!(later > epoch);
    let fenced = again.handle(&Request::Append { group: 1, epoch, records }, false);
    assert_eq!(fenced, Answer::Refused(Refusal::Fenced(later)));
}
