//! \[DESIGN\] (RULES.md D1584) A node's asks for runs of its graph indexes'
//! whole structure. A database following that lost its primary's stream of
//! an index's changes waits for a run of the whole index
//! (`Database::wanted_wholes`). Its node asks the primary of the view it
//! knows for one, in a frame of its own on the links the consensus's
//! frames take, which never reaches the consensus. The ask names the
//! index and the position its database replayed through. The primary logs
//! a run as a build does, so every member takes it, and takes an ask made
//! before its last run as answered (`Database::whole_wanted`). A primary
//! that holds no such index passes the ask over.
//!
//! A frame may be lost, and a primary may change before it answers. So a
//! node asks at once as an index begins to wait and as the primary it
//! knows changes, and again while any waits. It asks first after a view
//! timeout. By then the primary that took the ask has logged the run, and
//! a member hears of it within a heartbeat and a tick, the time a part
//! waits to catch up (`parts::Timing`). Each wait after doubles, up to
//! `MOST_DOUBLINGS` times, so a node cut off from its primary for long
//! asks a few times, not each tick.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::runtime::Handle;
use tokio::task::JoinHandle;
use turborel::db::Database;
use turborel::log::Lsn;
use turborel_replication::{ReplicaId, Transport};

use super::net::TcpTransport;
use super::shown::Links;

/// \[DESIGN\] The tag of an ask, 15. The consensus's frames take tags 1
/// to 14 (`turborel_replication::vr`, 13 and 14 its asks before a view
/// change) and the driver's 0xF0 to 0xF2, and no frame the links read
/// shares another's tag.
pub(super) const WHOLE_WANTED: u8 = 15;
/// \[DESIGN\] How many times the wait between asks doubles, so the longest
/// is eight view timeouts.
const MOST_DOUBLINGS: u32 = 3;

/// The ask for a run of index `name`'s whole structure, of a member that
/// replayed through `at`: the tag, the position and the name.
pub(super) fn frame(name: &str, at: Lsn) -> Vec<u8> {
    let mut frame = vec![WHOLE_WANTED];
    frame.extend_from_slice(&at.0.to_le_bytes());
    frame.extend_from_slice(name.as_bytes());
    frame
}

/// The index and position of the ask `frame`, if it is one.
pub(super) fn read(frame: &[u8]) -> Option<(String, Lsn)> {
    let (&tag, rest) = frame.split_first()?;
    let (at, name) = rest.split_first_chunk::<8>()?;
    let name = std::str::from_utf8(name).ok().filter(|n| !n.is_empty())?;
    (tag == WHOLE_WANTED).then(|| (name.to_owned(), Lsn(u64::from_le_bytes(*at))))
}

/// Has `db` answer the ask `frame`, if it is one, on a blocking thread, as
/// a run of a whole graph is long. Gives whether it is one. A frame is one
/// only if it reads back whole as an ask, not by its first byte alone, so
/// a frame of another kind is never taken for one.
pub(super) fn answered(db: &Database, frame: &[u8]) -> bool {
    let Some((name, at)) = read(frame) else {
        return false;
    };
    let db = db.clone();
    // An ask that fails is made again.
    drop(tokio::task::spawn_blocking(move || db.whole_wanted(&name, at)));
    true
}

/// When a node asks.
pub(super) struct Asks {
    /// The primary last asked, if any index waits.
    asked: Option<ReplicaId>,
    /// The wait before the next ask, and when that is.
    wait: Duration,
    next: Option<Instant>,
    /// The first wait.
    first: Duration,
}

impl Asks {
    /// A node's asks, the first wait `first`.
    pub(super) fn new(first: Duration) -> Asks {
        Asks { asked: None, wait: first, next: None, first }
    }

    /// Whether the node asks `primary`, the primary of the view it knows
    /// if another member, at `now`, if `waiting`, as some index waits.
    pub(super) fn due(&mut self, now: Instant, primary: Option<ReplicaId>, waiting: bool) -> bool {
        let Some(primary) = primary.filter(|_| waiting) else {
            *self = Asks::new(self.first);
            return false;
        };
        if self.asked != Some(primary) {
            *self = Asks { asked: Some(primary), next: now.checked_add(self.first), ..Asks::new(self.first) };
            return true;
        }
        if self.next.is_some_and(|next| now < next) {
            return false;
        }
        let most = self.first.saturating_mul(1_u32.checked_shl(MOST_DOUBLINGS).unwrap_or(u32::MAX));
        self.wait = self.wait.saturating_mul(2).min(most);
        self.next = now.checked_add(self.wait);
        true
    }
}

/// Runs a node's asks on `runtime`, each tick of `tick`, its first wait
/// `first`, as the module's documentation tells.
pub(super) fn ask(
    runtime: &Handle,
    db: Database,
    (transport, links): (Arc<TcpTransport>, Arc<Links>),
    (tick, first): (Duration, Duration),
) -> JoinHandle<()> {
    runtime.spawn(async move {
        let mut asks = Asks::new(first);
        loop {
            tokio::time::sleep(tick).await;
            let Ok((at, waiting)) = db.wanted_wholes() else { return };
            let primary = links.view().map(|(_, primary)| primary).filter(|p| *p != transport.me());
            if let Some(to) = primary.filter(|_| asks.due(Instant::now(), primary, !waiting.is_empty())) {
                for name in &waiting {
                    // A frame not sent is asked again.
                    drop(transport.send(to, &frame(name, at)));
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D1584. An ask is read back as the index
    /// and position it names, and a frame of another tag, cut short, or
    /// naming no index is no ask.
    #[test]
    fn an_ask_is_read_back() {
        assert_eq!(read(&frame("T_V", Lsn(42))), Some(("T_V".to_owned(), Lsn(42))));
        let mut other = frame("T_V", Lsn(42));
        if let Some(tag) = other.first_mut() {
            *tag = 1;
        }
        assert_eq!(read(&other), None, "another tag");
        assert_eq!(read(&[WHOLE_WANTED, 1, 2]), None, "cut short");
        assert_eq!(read(&frame("", Lsn(1))), None, "no index");
    }

    /// The tag of each `const NAME: u8 = TAG;` of `source`, decimal or
    /// hexadecimal, from the line holding `from` to the one holding `to`.
    fn tags_in(source: &str, from: &str, to: &str) -> Vec<(String, u8)> {
        let lines = source.lines().skip_while(|l| !l.contains(from)).take_while(|l| !l.contains(to));
        let tag = |v: &str| v.strip_prefix("0x").map_or_else(|| v.parse().ok(), |h| u8::from_str_radix(h, 16).ok());
        lines
            .filter_map(|l| {
                let (name, value) = l.trim().trim_start_matches("pub ").strip_prefix("const ")?.split_once(": u8 = ")?;
                Some((name.to_owned(), tag(value.strip_suffix(';')?)?))
            })
            .collect()
    }

    /// Verifies: [DESIGN] RULES.md D1584. No two frames the links between
    /// members read share a first byte: the consensus's, the driver's
    /// transfers and room, and the ask for a whole run. An ask with
    /// another's tag would be answered here and that frame never reach the
    /// consensus.
    #[test]
    fn every_tag_on_the_links_is_its_own() {
        let consensus = tags_in(include_str!("../../../replication/src/vr/frame.rs"), "Tags of the messages", "pub(crate) type Marks");
        let room = tags_in(include_str!("../../../replication/src/driver/room.rs"), "const ROOM", "REPORT_TICKS");
        assert!(consensus.len() >= 12 && room.len() == 1, "the tags are read: {consensus:?} {room:?}");
        let mut tags = consensus;
        tags.extend(room);
        tags.push(("REQUEST".to_owned(), turborel_replication::REQUEST));
        tags.push(("ANSWER".to_owned(), turborel_replication::ANSWER));
        tags.push(("WHOLE_WANTED".to_owned(), WHOLE_WANTED));
        for (i, (name, tag)) in tags.iter().enumerate() {
            let same: Vec<&String> = tags.iter().skip(i.saturating_add(1)).filter(|(_, t)| t == tag).map(|(n, _)| n).collect();
            assert!(same.is_empty(), "{name} shares tag {tag} with {same:?}");
        }
    }

    /// Verifies: [DESIGN] RULES.md D1584. A frame whose first byte is the
    /// ask's tag but which does not read back as an ask, and an ask's
    /// shape under another tag, are not answered here but go on to the
    /// consensus.
    #[test]
    fn only_a_whole_ask_is_answered() {
        let db = Database::new();
        let mut other = frame("T_V", Lsn(42));
        if let Some(tag) = other.first_mut() {
            *tag = 13;
        }
        for (frame, what) in [
            (vec![WHOLE_WANTED], "the tag alone"),
            (vec![WHOLE_WANTED, 0, 0, 0, 0, 0, 0, 0, 0], "no name"),
            (vec![WHOLE_WANTED, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF], "a name not UTF-8"),
            (other, "another tag"),
        ] {
            assert!(!answered(&db, &frame), "{what}");
        }
    }

    /// Verifies: [DESIGN] RULES.md D1584. A node asks at once as an index
    /// begins to wait and as its primary changes, again only once its wait
    /// is over, each wait doubling up to eight of the first, and not at
    /// all while nothing waits or no other member is primary.
    #[test]
    fn asks_are_made_again_after_a_primary_changes_and_a_wait() {
        let first = Duration::from_secs(1);
        let (a, b) = (Some(ReplicaId(1)), Some(ReplicaId(2)));
        let t = Instant::now();
        let mut asks = Asks::new(first);
        let steps = [
            (0, a, false, false, "nothing waits"),
            (0, None, true, false, "no primary"),
            (0, a, true, true, "an index begins to wait"),
            (0, a, true, false, "its wait not over"),
            (1, a, true, true, "its wait over"),
            (2, a, true, false, "the wait doubled"),
            (3, a, true, true, "two"),
            (7, a, true, true, "four"),
            (14, a, true, false, "eight"),
            (15, a, true, true, "eight of the first at most"),
            (22, a, true, false, "still eight"),
            (23, a, true, true, "eight again"),
            (23, b, true, true, "the primary changed"),
            (23, b, true, false, "its wait begun"),
            (23, b, false, false, "the run came"),
            (23, b, true, true, "another begins to wait"),
        ];
        for (secs, primary, waiting, asked, why) in steps {
            let now = t.checked_add(Duration::from_secs(secs)).unwrap();
            assert_eq!(asks.due(now, primary, waiting), asked, "{why}");
        }
    }
}
