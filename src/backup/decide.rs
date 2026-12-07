//! \[EXTENSION\] The decisions of backups and the archive of two or more
//! conditions (RULES.md D160 to D166, D1590, D1591), each a function of
//! its conditions alone, so its MC/DC cases are written out beside it
//! (RULES.md R-TEST-8).
//! Each test names the pair of cases that shows a condition decides.

use std::time::Duration;

use super::seed::RecoveryTarget;
use crate::log::Lsn;

/// \[EXTENSION\] Whether a backup's record at `at`, after the record at
/// `last` if any, is in order and within the backup's positions, from
/// `from` up to `stop` (RULES.md D161).
pub fn record_in_order(last: Option<Lsn>, at: Lsn, (from, stop): (Lsn, Lsn)) -> bool {
    last.is_none_or(|l| at > l) && at >= from && at < stop
}

/// \[EXTENSION\] Whether a chunk read is the one its manifest lists, of
/// the digest `listed` and the length `expected` (RULES.md D161).
pub fn chunk_matches<D: PartialEq>((listed, found): (Option<D>, D), (length, expected): (u64, u64)) -> bool {
    listed == Some(found) && length == expected
}

/// \[EXTENSION\] Whether an archived segment is removed, archived at
/// `archived` (if the history says when), before `cutoff`, and its last
/// record before `needed`, the newest backup's start (RULES.md D163).
pub fn segment_expired(archived: Option<i64>, cutoff: i64, (last, needed): (Lsn, Lsn)) -> bool {
    archived.is_some_and(|wall| wall < cutoff) && last < needed
}

/// \[EXTENSION\] Whether records gathered short of a segment's bytes are
/// archived now, `forced` or having `waited` ARCHIVE.TIMEOUT_MS, `timeout`
/// (RULES.md D163).
pub fn waited_enough(forced: bool, waited: Duration, timeout: Duration) -> bool {
    forced || waited >= timeout
}

/// \[EXTENSION\] How long a clean stop lets the archive be written, at
/// most ARCHIVE.TIMEOUT_MS, `timeout`, as a record waits no longer, and
/// at most `shutdown`, the time SERVER.SHUTDOWN_TIMEOUT_MS gives a
/// server's stop, if a server declares it and sets a limit (RULES.md
/// D4151).
pub fn archive_stop_bound(timeout: Duration, shutdown: Option<Duration>) -> Duration {
    shutdown.filter(|s| !s.is_zero()).map_or(timeout, |s| s.min(timeout))
}

/// \[EXTENSION\] Whether a clean stop tries the archive again after a
/// failure, one of a target out of reach, `unreachable`, having `waited`
/// less than its `bound` (RULES.md D4151). Any other failure is an answer
/// that waiting does not change.
pub fn archive_stop_retried(unreachable: bool, waited: Duration, bound: Duration) -> bool {
    unreachable && waited < bound
}

/// \[EXTENSION\] Whether the log is archived, ARCHIVE.MODE `on` and no
/// transaction `held` across the database (RULES.md D163).
pub fn archiving((on, held): (bool, bool)) -> bool {
    on && !held
}

/// \[EXTENSION\] Whether a seed's record at `at` is served, none served
/// yet (`served` 0) or past the last served, `last` (RULES.md D164).
pub fn serves(served: u64, at: Lsn, last: Lsn) -> bool {
    served == 0 || at > last
}

/// \[EXTENSION\] Whether a restore is refused, the database having files
/// open or log storage set (RULES.md D162).
pub fn restore_refused((files, log_storage): (bool, bool)) -> bool {
    files || log_storage
}

/// \[EXTENSION\] Whether a timeline's history is read, not the first
/// timeline and its history `listed` in the archive (RULES.md D165).
pub fn has_history((first, listed): (bool, bool)) -> bool {
    !first && listed
}

/// \[EXTENSION\] Whether a rescan marks a segment removed, `recorded` in
/// the history and not `found` in the target (RULES.md D166).
pub fn went((recorded, found): (bool, bool)) -> bool {
    recorded && !found
}

/// \[EXTENSION\] Whether the history is left unread, not to be `made` and
/// its file not `there` (RULES.md D166).
pub fn history_absent((made, there): (bool, bool)) -> bool {
    !made && !there
}

/// \[EXTENSION\] Whether a history file held is the one asked for, of the
/// `same_fs` and at the `same_path` (RULES.md D166).
pub fn same_history((same_fs, same_path): (bool, bool)) -> bool {
    same_fs && same_path
}

/// \[EXTENSION\] Whether a seed's target is met at the end of its records,
/// met `pending` at the last record of its first part, or one the end
/// `ends`, the end itself or a time (RULES.md D164, D1591).
pub fn met_at_end((pending, ends): (bool, bool)) -> bool {
    pending || ends
}

/// \[EXTENSION\] Whether a backup taken on `timeline` and stopped at
/// `stop` lies on the path of timeline `along`, of `ancestry`. It is on
/// `along` itself, or on an ancestor with every record before the branch
/// the path takes from it (RULES.md D1590).
pub fn on_path((timeline, stop): (u32, Lsn), along: u32, ancestry: &[(u32, Lsn)]) -> bool {
    timeline == along || ancestry.iter().any(|&(ancestor, branch)| ancestor == timeline && stop <= branch)
}

/// \[EXTENSION\] Whether a backup stopped at `stop` and ended at `ended`
/// is sure to reach `target`, its records all before it, as its manifest
/// tells. A restore point is at `point`, as the history notes it, or made
/// after the backup if it notes none (RULES.md D1590).
pub fn reaches(target: &RecoveryTarget, (stop, ended): (Lsn, i64), point: Option<Lsn>) -> bool {
    match target {
        RecoveryTarget::End => true,
        RecoveryTarget::Position(p) => stop <= *p,
        RecoveryTarget::Time(t) => ended <= *t,
        RecoveryTarget::Point(_) => point.is_none_or(|at| stop <= at),
    }
}

/// \[EXTENSION\] Whether `target` lies before the start of a backup that
/// began at `started`, a time before it, which a commit its files hold
/// may come after (RULES.md D1591).
pub fn before_start(target: &RecoveryTarget, started: i64) -> bool {
    match target {
        RecoveryTarget::Time(t) => *t < started,
        RecoveryTarget::End | RecoveryTarget::Position(_) | RecoveryTarget::Point(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D161, R-TEST-8. A record is in order
    /// past the last (pair 1, 2), at or past the start (1, 3) and before the
    /// stop (1, 4). With none before, the first condition holds.
    #[test]
    fn record_order_shows_mcdc() {
        let span = (Lsn(10), Lsn(20));
        assert!(record_in_order(Some(Lsn(11)), Lsn(12), span), "1");
        assert!(!record_in_order(Some(Lsn(12)), Lsn(12), span), "2");
        assert!(!record_in_order(Some(Lsn(5)), Lsn(9), span), "3");
        assert!(!record_in_order(Some(Lsn(11)), Lsn(20), span), "4");
        assert!(record_in_order(None, Lsn(10), span), "none before");
    }

    /// Verifies: [EXTENSION] RULES.md D161, R-TEST-8. A chunk matches by its
    /// digest (pair 1, 2) and its length (1, 3). A chunk not listed never
    /// does.
    #[test]
    fn chunk_match_shows_mcdc() {
        assert!(chunk_matches((Some(7_u8), 7_u8), (100, 100)), "1");
        assert!(!chunk_matches((Some(8_u8), 7_u8), (100, 100)), "2");
        assert!(!chunk_matches((Some(7_u8), 7_u8), (99, 100)), "3");
        assert!(!chunk_matches((None, 7_u8), (100, 100)), "not listed");
    }

    /// Verifies: [EXTENSION] RULES.md D163, R-TEST-8. A segment is removed
    /// once old (pair 1, 2) and not needed (1, 3). One the history has no
    /// time for is kept.
    #[test]
    fn retention_shows_mcdc() {
        assert!(segment_expired(Some(5), 10, (Lsn(3), Lsn(4))), "1");
        assert!(!segment_expired(Some(10), 10, (Lsn(3), Lsn(4))), "2");
        assert!(!segment_expired(Some(5), 10, (Lsn(4), Lsn(4))), "3");
        assert!(!segment_expired(None, 10, (Lsn(3), Lsn(4))), "no time");
    }

    /// Verifies: [EXTENSION] RULES.md D163, R-TEST-8. Records are archived
    /// short of a segment when forced (pair 1, 3) or waited long enough
    /// (2, 3).
    #[test]
    fn waiting_shows_mcdc() {
        let timeout = Duration::from_millis(100);
        assert!(waited_enough(true, Duration::ZERO, timeout), "1");
        assert!(waited_enough(false, timeout, timeout), "2");
        assert!(!waited_enough(false, Duration::from_millis(99), timeout), "3");
    }

    /// Verifies: [EXTENSION] RULES.md D163, R-TEST-8. The log is archived
    /// with ARCHIVE.MODE ON (pair 1, 2) and no transaction held (1, 3).
    #[test]
    fn archiving_shows_mcdc() {
        assert!(archiving((true, false)), "1");
        assert!(!archiving((false, false)), "2");
        assert!(!archiving((true, true)), "3");
    }

    /// Verifies: [EXTENSION] RULES.md D4151, R-TEST-8. A stop's bound is
    /// ARCHIVE.TIMEOUT_MS with no server's limit (pair 1, 2), the lower of
    /// the two with one (2, 3), and a limit of 0 is none.
    #[test]
    fn archive_stop_bound_is_the_lower() {
        let (ten, three) = (Duration::from_secs(10), Duration::from_secs(3));
        assert_eq!(archive_stop_bound(ten, None), ten, "1");
        assert_eq!(archive_stop_bound(ten, Some(three)), three, "2");
        assert_eq!(archive_stop_bound(three, Some(ten)), three, "3");
        assert_eq!(archive_stop_bound(ten, Some(Duration::ZERO)), ten, "no limit");
    }

    /// Verifies: [EXTENSION] RULES.md D4151, R-TEST-8. A stop tries the
    /// archive again for a target out of reach (pair 1, 2) while within
    /// its bound (1, 3).
    #[test]
    fn archive_stop_retry_shows_mcdc() {
        let bound = Duration::from_millis(100);
        assert!(archive_stop_retried(true, Duration::from_millis(99), bound), "1");
        assert!(!archive_stop_retried(false, Duration::from_millis(99), bound), "2");
        assert!(!archive_stop_retried(true, bound, bound), "3");
    }

    /// Verifies: [EXTENSION] RULES.md D164, R-TEST-8. A seed's record is
    /// served as the first (pair 1, 3) or past the last served (2, 3).
    #[test]
    fn serving_shows_mcdc() {
        assert!(serves(0, Lsn(5), Lsn(9)), "1");
        assert!(serves(1, Lsn(10), Lsn(9)), "2");
        assert!(!serves(1, Lsn(9), Lsn(9)), "3");
    }

    /// Verifies: [EXTENSION] RULES.md D162, R-TEST-8. A restore is refused
    /// by files open (pair 1, 3) or log storage set (2, 3).
    #[test]
    fn restore_refusal_shows_mcdc() {
        assert!(restore_refused((true, false)), "1");
        assert!(restore_refused((false, true)), "2");
        assert!(!restore_refused((false, false)), "3");
    }

    /// Verifies: [EXTENSION] RULES.md D165, D166, R-TEST-8. A history is read
    /// past the first timeline (pair 1, 2) and listed (1, 3). A segment went
    /// if recorded (4, 5) and not found (4, 6). The history is absent unless
    /// made (7, 8) or there (7, 9). A held one is the one asked for by its
    /// file system (10, 11) and path (10, 12).
    #[test]
    fn history_decisions_show_mcdc() {
        assert!(has_history((false, true)), "1");
        assert!(!has_history((true, true)), "2");
        assert!(!has_history((false, false)), "3");
        assert!(went((true, false)), "4");
        assert!(!went((false, false)), "5");
        assert!(!went((true, true)), "6");
        assert!(history_absent((false, false)), "7");
        assert!(!history_absent((true, false)), "8");
        assert!(!history_absent((false, true)), "9");
        assert!(same_history((true, true)), "10");
        assert!(!same_history((false, true)), "11");
        assert!(!same_history((true, false)), "12");
    }

    /// Verifies: [EXTENSION] RULES.md D1591, R-TEST-8. A seed's target is
    /// met at the end of its records if met at its first part's last
    /// record (pair 1, 3) or one the end meets (2, 3).
    #[test]
    fn meeting_at_the_end_shows_mcdc() {
        assert!(met_at_end((true, false)), "1");
        assert!(met_at_end((false, true)), "2");
        assert!(!met_at_end((false, false)), "3");
    }

    /// Verifies: [EXTENSION] RULES.md D1590, R-TEST-8. A backup is on the
    /// path if on the timeline recovered along (pair 1, 4), or on an
    /// ancestor (2, 3) it stopped before the branch from (2, 5). One on an
    /// ancestor after the branch, or on no ancestor, is not.
    #[test]
    fn the_path_shows_mcdc() {
        let ancestry = [(1, Lsn(100))];
        assert!(on_path((3, Lsn(500)), 3, &ancestry), "1");
        assert!(on_path((1, Lsn(100)), 3, &ancestry), "2");
        assert!(!on_path((2, Lsn(100)), 3, &ancestry), "3");
        assert!(!on_path((2, Lsn(500)), 3, &ancestry), "4");
        assert!(!on_path((4, Lsn(500)), 3, &[]), "no ancestry");
        assert!(!on_path((1, Lsn(101)), 3, &ancestry), "5");
    }

    /// Verifies: [EXTENSION] RULES.md D1590, D1591, R-TEST-8. A backup
    /// reaches a position it stopped at or before (pair 1, 2), a time it
    /// ended at or before (3, 4), and a restore point the history notes
    /// none of (5, 6) or notes at or past its stop (7, 6); it reaches the
    /// end always. A time before a backup began is before its start (8, 9),
    /// and no other target is.
    #[test]
    fn the_backup_s_reach_shows_mcdc() {
        let at = (Lsn(50), 1_000);
        assert!(reaches(&RecoveryTarget::Position(Lsn(50)), at, None), "1");
        assert!(!reaches(&RecoveryTarget::Position(Lsn(49)), at, None), "2");
        assert!(reaches(&RecoveryTarget::Time(1_000), at, None), "3");
        assert!(!reaches(&RecoveryTarget::Time(999), at, None), "4");
        let point = RecoveryTarget::Point("P".into());
        assert!(reaches(&point, at, None), "5");
        assert!(!reaches(&point, at, Some(Lsn(49))), "6");
        assert!(reaches(&point, at, Some(Lsn(50))), "7");
        assert!(reaches(&RecoveryTarget::End, at, Some(Lsn(0))), "the end");
        assert!(before_start(&RecoveryTarget::Time(999), 1_000), "8");
        assert!(!before_start(&RecoveryTarget::Time(1_000), 1_000), "9");
        assert!(!before_start(&RecoveryTarget::Position(Lsn(0)), 1_000), "a position");
        assert!(!before_start(&point, 1_000), "a point");
        assert!(!before_start(&RecoveryTarget::End, 1_000), "the end");
    }

    /// Verifies: [EXTENSION] RULES.md D166, R-TEST-8. A location names a
    /// scheme of two characters or more (pair 1, 2), each a letter, digit,
    /// `+`, `-` or `.` (1, 3).
    #[test]
    fn scheme_shows_mcdc() {
        assert_eq!(super::super::scheme_of("dir:/a"), Some("dir"), "1");
        assert_eq!(super::super::scheme_of("d:/a"), None, "2");
        assert_eq!(super::super::scheme_of("d_r:/a"), None, "3");
    }
}
