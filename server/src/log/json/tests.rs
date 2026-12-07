//! Unit tests of the lines of JSON the sink writes (RULES.md R-TEST-1),
//! one of each kind of event.

use std::time::Duration;

use turborel::db::{OpenPhases, RecoveryReport};
use turborel::diagnostics::{Extension, ReplicaChange};
use turborel::error::{Code, SqlError};
use turborel::value::Value;

use super::*;

/// The time `seconds` and `millis` after the epoch.
fn at(seconds: u64, millis: u64) -> SystemTime {
    UNIX_EPOCH.checked_add(Duration::from_secs(seconds).saturating_add(Duration::from_millis(millis))).unwrap()
}

/// Verifies: [DESIGN] RULES.md D40. Times are UTC to the millisecond, as
/// RFC 3339 writes them. The cases are the epoch, the leap day of 2000,
/// the last moment of 1999, and a day of 2026.
#[test]
fn times_are_utc_as_rfc_3339_writes_them() {
    assert_eq!(timestamp(at(0, 0)), "1970-01-01T00:00:00.000Z");
    assert_eq!(timestamp(at(951_782_400, 5)), "2000-02-29T00:00:00.005Z");
    assert_eq!(timestamp(at(946_684_799, 999)), "1999-12-31T23:59:59.999Z");
    assert_eq!(timestamp(at(1_793_131_256, 701)), "2026-10-27T20:00:56.701Z");
}

/// Verifies: [DESIGN] RULES.md D40, D191. A slow statement, told or not,
/// and the files reopened are lines of JSON. The statement's text is
/// escaped, and its request's trace context follows it where given.
#[test]
fn statements_and_files_are_lines_of_json() {
    let shown = |event: &Event| line(at(0, 0), event);
    let head = r#"{"time":"1970-01-01T00:00:00.000Z","#;
    let slow = Event::SlowStatement { user: "ANN".into(), millis: 2400, statement: Some("SELECT 'a\"b'\n\u{1}".into()), trace: None };
    assert_eq!(
        shown(&slow),
        format!(r#"{head}"level":"warning","event":"slow_statement","user":"ANN","millis":2400,"statement":"SELECT 'a\"b'\n\u0001"}}"#)
    );
    let untold = Event::SlowStatement { user: "ANN".into(), millis: 2400, statement: None, trace: Some("00-ab-cd-01".into()) };
    assert_eq!(
        shown(&untold),
        format!(
            r#"{head}"level":"warning","event":"slow_statement","user":"ANN","millis":2400,"statement":null,"traceparent":"00-ab-cd-01"}}"#
        )
    );
    let reopened = Event::FilesReopened { reopened: 3000, limit: 1024 };
    assert_eq!(shown(&reopened), format!(r#"{head}"level":"warning","event":"files_reopened","reopened":3000,"limit":1024}}"#));
}

/// The line of `recovered`'s report, past its time.
const RECOVERED: &str = concat!(
    r#""level":"warning","event":"opened","how":"recovered","records":1,"definitions":2,"committed":3,"not_committed":4,"#,
    r#""redone":5,"undone":6,"cut":7,"catalog_micros":8,"replay_micros":9,"decode_micros":13,"take_back_micros":14,"#,
    r#""mend_micros":10,"reads_micros":15,"rebuild_micros":11,"image_micros":12}"#,
);

/// A report of a recovery, each count and phase another.
fn recovered() -> RecoveryReport {
    let micros = Duration::from_micros;
    let (catalog, replay, decode, take_back) = (micros(8), micros(9), micros(13), micros(14));
    let phases =
        OpenPhases { catalog, replay, decode, take_back, mend: micros(10), reads: micros(15), rebuild: micros(11), image: micros(12) };
    RecoveryReport { records: 1, definitions: 2, committed: 3, not_committed: 4, redone: 5, undone: 6, cut: 7, phases }
}

/// Verifies: [DESIGN] RULES.md D40. Each event is a line of JSON with
/// its time, level, kind and fields, its strings escaped.
#[test]
fn events_are_lines_of_json() {
    let shown = |event: &Event| line(at(0, 0), event);
    let head = r#"{"time":"1970-01-01T00:00:00.000Z","#;
    let report = recovered();
    let cases = [
        (Event::Opened(Opened::Created), r#""level":"info","event":"opened","how":"created"}"#.to_owned()),
        (Event::Opened(Opened::Reopened), r#""level":"info","event":"opened","how":"reopened"}"#.to_owned()),
        (
            Event::Opened(Opened::Recovered(report)),
            RECOVERED.to_owned(),
        ),
        (Event::Closed, r#""level":"info","event":"closed"}"#.to_owned()),
        (Event::Fenced, r#""level":"warning","event":"fenced"}"#.to_owned()),
        (Event::JournalDiscarded("0a1b".into()), r#""level":"warning","event":"journal_discarded","journal":"0a1b"}"#.to_owned()),
        (
            Event::CheckpointTaken {
                taken: 7,
                took: CheckpointTook { micros: 6, shut_micros: 5, sync_micros: 4, finish_micros: 3, pages: 2 },
            },
            r#""level":"info","event":"checkpoint_taken","taken":7,"micros":6,"shut_micros":5,"sync_micros":4,"finish_micros":3,"pages":2}"#
                .to_owned(),
        ),
        (
            Event::SettingChanged { name: "MEMORY.WORK_BYTES".into(), value: Some(Value::Char("x".into())) },
            r#""level":"info","event":"setting_changed","name":"MEMORY.WORK_BYTES","value":"'x'"}"#.to_owned(),
        ),
        (
            Event::SettingChanged { name: "MEMORY.WORK_BYTES".into(), value: None },
            r#""level":"info","event":"setting_changed","name":"MEMORY.WORK_BYTES","value":null}"#.to_owned(),
        ),
        (Event::UserChanged { name: "ANN".into(), dropped: true }, r#""level":"info","event":"user_changed","name":"ANN","dropped":true}"#.to_owned()),
        (Event::UserChanged { name: "ANN".into(), dropped: false }, r#""level":"info","event":"user_changed","name":"ANN","dropped":false}"#.to_owned()),
        (Event::OwnerChanged { name: "ANN".into() }, r#""level":"info","event":"owner_changed","name":"ANN"}"#.to_owned()),
        (
            Event::Reconfigured { members: "1=a:1,4=d:4".into(), by: Some("OPS".into()) },
            r#""level":"info","event":"reconfigured","members":"1=a:1,4=d:4","by":"OPS"}"#.to_owned(),
        ),
        (
            Event::Registered { kind: Extension::Encoding, name: "LZ4".into() },
            r#""level":"info","event":"registered","kind":"Encoding","name":"LZ4"}"#.to_owned(),
        ),
    ];
    for (event, rest) in cases {
        assert_eq!(shown(&event), format!("{head}{rest}"));
    }
    let failed = shown(&Event::Failed(SqlError::new(Code::Io, "[DESIGN] the disk is full\t")));
    assert!(
        failed.starts_with(&format!(r#"{head}"level":"error","event":"failed","sqlcode":-915,"sqlstate":"TB915","message":""#)),
        "{failed}"
    );
    assert!(failed.ends_with(r#"the disk is full\t"}"#), "{failed}");
}

/// Verifies: [EXTENSION] RULES.md D4150, D4151, D40. What a clean stop
/// archived is a line naming the last record's position, null for none,
/// and an archive left behind is a warning naming it and why.
#[test]
fn the_archive_at_a_stop_is_a_line_of_json() {
    let shown = |event: &Event| line(at(0, 0), event);
    let head = r#"{"time":"1970-01-01T00:00:00.000Z","#;
    let archived = shown(&Event::ArchivedAtStop { through: Some(1089) });
    assert_eq!(archived, format!(r#"{head}"level":"info","event":"archived_at_stop","through":1089}}"#));
    let none = shown(&Event::ArchivedAtStop { through: None });
    assert_eq!(none, format!(r#"{head}"level":"info","event":"archived_at_stop","through":null}}"#));
    let behind = shown(&Event::ArchiveBehind { through: Some(7), error: SqlError::new(Code::Io, "[DESIGN] out of reach") });
    assert!(behind.starts_with(&format!(r#"{head}"level":"warning","event":"archive_behind","through":7,"message":""#)), "{behind}");
    assert!(behind.ends_with(r#"out of reach"}"#), "{behind}");
}

/// Verifies: [EXTENSION] RULES.md D40, D2954. A change of the group's
/// members and a hand over of its primacy tell who asked, a session user,
/// or null of the host program's API.
#[test]
fn changes_of_the_group_tell_who_asked() {
    let head = r#"{"time":"1970-01-01T00:00:00.000Z","level":"info","#;
    let cases = [
        (Event::Reconfigured { members: "1=a:1".into(), by: None }, r#""event":"reconfigured","members":"1=a:1","by":null}"#),
        (Event::HandedOver { member: 2, by: Some("OPS".into()) }, r#""event":"handed_over","member":2,"by":"OPS"}"#),
        (Event::HandedOver { member: 3, by: None }, r#""event":"handed_over","member":3,"by":null}"#),
    ];
    for (event, rest) in cases {
        assert_eq!(line(at(0, 0), &event), format!("{head}{rest}"));
    }
}

/// Verifies: [EXTENSION] RULES.md D40, D57. A replica's events are lines
/// of JSON, each naming what changed and its fields. They include the
/// view and its primary, the view served, the member of a link, and the
/// sender and reason of a frame refused.
#[test]
fn a_replicas_events_are_lines_of_json() {
    let shown = |change: ReplicaChange| line(at(0, 0), &Event::Replica { change });
    let head = r#"{"time":"1970-01-01T00:00:00.000Z","#;
    let cases = [
        (
            ReplicaChange::ViewChanged { view: 3, primary: 2 },
            r#""level":"info","event":"replica","change":"view_changed","view":3,"primary":2}"#,
        ),
        (ReplicaChange::Serving { view: 3 }, r#""level":"info","event":"replica","change":"serving","view":3}"#),
        (ReplicaChange::Stopped, r#""level":"info","event":"replica","change":"stopped"}"#),
        (
            ReplicaChange::FrameRefused { from: 9, why: "no member".into() },
            r#""level":"warning","event":"replica","change":"frame_refused","from":9,"why":"no member"}"#,
        ),
        (ReplicaChange::AppendRefused, r#""level":"warning","event":"replica","change":"append_refused"}"#),
        (ReplicaChange::Recovering, r#""level":"warning","event":"replica","change":"recovering"}"#),
        (ReplicaChange::Recovered { view: 3, from: 2 }, r#""level":"info","event":"replica","change":"recovered","view":3,"from":2}"#),
        (
            ReplicaChange::EpochEntered { epoch: 2, members: "1=a:1,4=d:4".into() },
            r#""level":"info","event":"replica","change":"epoch_entered","epoch":2,"members":"1=a:1,4=d:4"}"#,
        ),
        (ReplicaChange::Removed, r#""level":"warning","event":"replica","change":"removed"}"#),
        (ReplicaChange::Connected { member: 2 }, r#""level":"info","event":"replica","change":"connected","member":2}"#),
        (
            ReplicaChange::Disconnected { member: 2, why: "refused".into() },
            r#""level":"warning","event":"replica","change":"disconnected","member":2,"why":"refused"}"#,
        ),
        (
            ReplicaChange::SendsDropped { member: 2, bound: 4096, dropped: 7 },
            r#""level":"warning","event":"replica","change":"sends_dropped","member":2,"bound":4096,"dropped":7}"#,
        ),
        (
            ReplicaChange::ConnectionRefused { peer: "10.0.0.9:4000".into(), why: "no hello".into() },
            r#""level":"warning","event":"replica","change":"connection_refused","peer":"10.0.0.9:4000","why":"no hello"}"#,
        ),
        (ReplicaChange::StateInstalled { position: 40 }, r#""level":"info","event":"replica","change":"state_installed","position":40}"#),
        (
            ReplicaChange::Seeded { backup: "B1".into(), position: 41 },
            r#""level":"info","event":"replica","change":"seeded","backup":"B1","position":41}"#,
        ),
        (ReplicaChange::Foreign { position: 42 }, r#""level":"error","event":"replica","change":"foreign","position":42}"#),
        (ReplicaChange::OwnerRecovered, r#""level":"info","event":"replica","change":"owner_recovered"}"#),
        (ReplicaChange::OwnerRecoverySuperseded, r#""level":"warning","event":"replica","change":"owner_recovery_superseded"}"#),
        (ReplicaChange::TakenOut { epoch: 3 }, r#""level":"info","event":"replica","change":"taken_out","epoch":3}"#),
    ];
    for (change, rest) in cases {
        assert_eq!(shown(change), format!("{head}{rest}"));
    }
}

/// Verifies: [DESIGN] RULES.md D40, D4061. A link slow for its ticks is
/// a line of JSON, a warning naming the member, what was measured, the
/// milliseconds it took and REPLICATION.TICK_MS.
#[test]
fn a_slow_link_is_a_line_of_json() {
    let change = ReplicaChange::SlowLink { member: 2, measured: "round trip", millis: 301, tick_ms: 100 };
    assert_eq!(
        line(at(0, 0), &Event::Replica { change }),
        r#"{"time":"1970-01-01T00:00:00.000Z","level":"warning","event":"replica","change":"slow_link","member":2,"measured":"round trip","ms":301,"tick_ms":100}"#
    );
}

/// Verifies: [DESIGN] RULES.md D40, D3806. A replica's database whose log
/// was lost is a line of JSON, an error naming where the log ends and what
/// its last checkpoint needs.
#[test]
fn a_log_lost_is_a_line_of_json() {
    assert_eq!(
        line(at(0, 0), &Event::Replica { change: ReplicaChange::LogLost { ends: 3, needs: 40 } }),
        r#"{"time":"1970-01-01T00:00:00.000Z","level":"error","event":"replica","change":"log_lost","ends":3,"needs":40}"#
    );
}

/// Verifies: [DESIGN] RULES.md D40, D3804. A primary waiting to serve is
/// a replica's line of JSON, a warning naming the view, where its
/// database holds the log and where the log it took over ends.
#[test]
fn a_primary_waiting_to_serve_is_a_line_of_json() {
    let change = ReplicaChange::ServeWaits { view: 2, holds: 9, op: 12 };
    assert_eq!(
        line(at(0, 0), &Event::Replica { change }),
        r#"{"time":"1970-01-01T00:00:00.000Z","level":"warning","event":"replica","change":"serve_waits","view":2,"holds":9,"op":12}"#
    );
}

/// Verifies: [EXTENSION] RULES.md D40, D3624. A refused state transfer
/// is a replica's line of JSON, a warning naming the member and why.
#[test]
fn a_refused_state_transfer_is_a_line_of_json() {
    let change = ReplicaChange::StateRefused { member: 2, why: "not whole: gone".into() };
    assert_eq!(
        line(at(0, 0), &Event::Replica { change }),
        r#"{"time":"1970-01-01T00:00:00.000Z","level":"warning","event":"replica","change":"state_refused","member":2,"why":"not whole: gone"}"#
    );
}

/// Verifies: [DESIGN] RULES.md D40, D3661. A state transfer refused room
/// is a warning line of JSON naming the member fetched from, the export's
/// bytes, the limit that would admit it and SQLSTATE 53100. Regression
/// test (R-TEST-7). A refused transfer told only of a staged file.
#[test]
fn a_transfer_refused_room_is_a_line_of_json() {
    let change = ReplicaChange::TransferRefused { from: 1, bytes: 5000, needs: 12000 };
    let rest = r#""level":"warning","event":"replica","change":"transfer_refused","from":1,"bytes":5000,"needs":12000,"sqlstate":"53100"}"#;
    assert_eq!(line(at(0, 0), &Event::Replica { change }), format!(r#"{{"time":"1970-01-01T00:00:00.000Z",{rest}"#));
}

/// Verifies: [DESIGN] RULES.md D40, D48. The files settled in their
/// formats are a line of JSON, naming the encodings and the checksum's
/// key.
#[test]
fn the_files_settled_are_a_line_of_json() {
    let settled = Event::FormatsSettled { encodings: "LZ4,AES-256-GCM:SPARE".into(), checksum_key: "SPARE".into() };
    assert_eq!(
        line(at(0, 0), &settled),
        r#"{"time":"1970-01-01T00:00:00.000Z","level":"info","event":"formats_settled","encodings":"LZ4,AES-256-GCM:SPARE","checksum_key":"SPARE"}"#
    );
}

/// Verifies: [EXTENSION] RULES.md D40, D3609, D3752. A range a page node
/// seeded is a line of JSON at the info level, the event `restored`, with
/// the range, the backup, why it was chosen, the records replayed, the last
/// and the timeline begun. One restored in place has its branch too.
#[test]
fn a_range_restored_is_a_line_of_json() {
    let done =
        Restored { range: 2, backup: "B7".into(), chosen: "the newest backup".into(), records: 9, last: 40, timeline: 3, branch: None };
    assert_eq!(
        line(at(0, 0), &Event::Restored(done)),
        r#"{"time":"1970-01-01T00:00:00.000Z","level":"info","event":"restored","range":2,"backup":"B7","chosen":"the newest backup","records":9,"last":40,"timeline":3}"#
    );
    let in_place = Restored {
        range: 2,
        backup: String::new(),
        chosen: "the checkpoint kept at position 30".into(),
        records: 2,
        last: 41,
        timeline: 4,
        branch: Some(41),
    };
    assert_eq!(
        line(at(0, 0), &Event::Restored(in_place)),
        r#"{"time":"1970-01-01T00:00:00.000Z","level":"info","event":"restored","range":2,"backup":"","chosen":"the checkpoint kept at position 30","records":2,"last":41,"timeline":4,"branch":41}"#
    );
}

/// Verifies: [EXTENSION] RULES.md D40, D3980, D3981. A page node's seed
/// settings emptied are a line of JSON at the info level, the event
/// `seed_settings_emptied`, with the ranges seeded under them as numbers,
/// none as an empty list. Its CLUSTER.DROP_RANGES emptied is the event
/// `drop_settings_emptied`, with the ranges dropped.
#[test]
fn seed_settings_emptied_are_a_line_of_json() {
    assert_eq!(
        line(at(0, 0), &Event::SeedSettingsEmptied(vec![1, 3])),
        r#"{"time":"1970-01-01T00:00:00.000Z","level":"info","event":"seed_settings_emptied","ranges":[1,3]}"#
    );
    assert!(line(at(0, 0), &Event::SeedSettingsEmptied(Vec::new())).ends_with(r#""ranges":[]}"#));
    assert_eq!(
        line(at(0, 0), &Event::DropSettingsEmptied(vec![2])),
        r#"{"time":"1970-01-01T00:00:00.000Z","level":"info","event":"drop_settings_emptied","ranges":[2]}"#
    );
}

/// Verifies: [DESIGN] RULES.md D40, D1526. An index built is a line of
/// JSON at the info level, with the threads it took, its parts, its
/// entries and its name.
#[test]
fn an_index_built_is_a_line_of_json() {
    let built = Event::IndexBuilt { index: "T_X".into(), workers: 4, parts: 9, entries: 120_000 };
    assert_eq!(
        line(at(0, 0), &built),
        r#"{"time":"1970-01-01T00:00:00.000Z","level":"info","event":"index_built","workers":4,"parts":9,"entries":120000,"index":"T_X"}"#
    );
}

/// Verifies: [DESIGN] RULES.md D25, D40. Checkpoints overdue are a
/// warning, with the row changes the log keeps and the cause. The cause
/// is a refusal with an error, an open transaction and its age in
/// seconds, or none taken under the job policy named.
#[test]
fn checkpoints_overdue_are_lines_of_json() {
    use turborel::diagnostics::Overdue;
    let shown = |cause: Overdue| line(at(0, 0), &Event::CheckpointOverdue { changes: 400, cause });
    let head = r#"{"time":"1970-01-01T00:00:00.000Z","level":"warning","event":"checkpoint_overdue","changes":400,"#;
    let damaged = SqlError::new(Code::Damaged, "T is damaged");
    let refused = shown(Overdue::Refused(damaged));
    assert!(refused.starts_with(&format!(r#"{head}"cause":"refused","sqlcode":-914,"message":""#)), "{refused}");
    assert_eq!(shown(Overdue::Transaction(Duration::from_millis(90_500))), format!(r#"{head}"cause":"transaction","seconds":90}}"#));
    let policy = turborel::threads::JobPolicy::Paused;
    assert_eq!(shown(Overdue::NotTaken(policy)), format!(r#"{head}"cause":"not_taken","policy":"PAUSED"}}"#));
}

/// Verifies: [DESIGN] RULES.md D40, D42, D43. A server's own events are
/// lines of JSON with their fields. They tell where it listens, as an
/// array, its stopping, and stopping hurried. They tell accepts that
/// failed, TLS and logins that failed, with no password, and connections
/// refused. They tell an owner kept, as the program asked for another
/// (D1449). The sink's own lines tell of lines dropped and of a log not
/// opened again.
#[test]
fn a_servers_events_are_lines_of_json() {
    let shown = |event: &Event| line(at(0, 0), event);
    let head = r#"{"time":"1970-01-01T00:00:00.000Z","#;
    let cases = [
        (
            Event::Listening { addresses: vec!["127.0.0.1:7422".into(), "/tmp/\"s".into()] },
            r#""level":"info","event":"listening","addresses":["127.0.0.1:7422","/tmp/\"s"]}"#,
        ),
        (Event::Listening { addresses: vec![] }, r#""level":"info","event":"listening","addresses":[]}"#),
        (Event::Stopping { connections: 3 }, r#""level":"info","event":"stopping","connections":3}"#),
        (Event::StopHurried { sessions: 2 }, r#""level":"warning","event":"stop_hurried","sessions":2}"#),
        (
            Event::AcceptFailed { failures: 4, message: "too many open files".into() },
            r#""level":"error","event":"accept_failed","failures":4,"message":"too many open files"}"#,
        ),
        (
            Event::TlsFailed { peer: "10.0.0.1:5000".into(), message: "bad record".into() },
            r#""level":"warning","event":"tls_failed","peer":"10.0.0.1:5000","message":"bad record"}"#,
        ),
        (Event::IndexUnfollowed { index: "T_V".into(), at: 42 }, r#""level":"warning","event":"index_unfollowed","index":"T_V","at":42}"#),
        (
            Event::TlsReloaded { certificate: "/etc/c.pem".into(), ca_digest: "ab12".into() },
            r#""level":"info","event":"tls_reloaded","certificate":"/etc/c.pem","ca_digest":"ab12"}"#,
        ),
        (Event::TlsReloadFailed { message: "no key".into() }, r#""level":"warning","event":"tls_reload_failed","message":"no key"}"#),
        (
            Event::LoginFailed { user: "ANN".into(), peer: "local".into(), mechanism: "password".into(), message: "refused".into() },
            r#""level":"warning","event":"login_failed","user":"ANN","peer":"local","mechanism":"password","message":"refused"}"#,
        ),
        (
            Event::ConnectionsRefused { refused: 9, limit: 256 },
            r#""level":"warning","event":"connections_refused","refused":9,"limit":256}"#,
        ),
        (
            Event::OwnerKept { name: "bob".into(), owner: "ANN".into() },
            r#""level":"info","event":"owner_kept","name":"bob","owner":"ANN"}"#,
        ),
        (
            Event::RolePassedOver { user: "BOB".into(), role: "CLERK".into() },
            r#""level":"warning","event":"role_passed_over","user":"BOB","role":"CLERK"}"#,
        ),
    ];
    for (event, rest) in cases {
        assert_eq!(shown(&event), format!("{head}{rest}"));
    }
    assert_eq!(dropped(at(0, 0), 5), format!(r#"{head}"level":"warning","event":"lines_dropped","lines":5}}"#));
    assert_eq!(
        not_reopened(at(0, 0), "/var/log/t", "denied"),
        format!(r#"{head}"level":"error","event":"log_not_reopened","path":"/var/log/t","message":"denied"}}"#)
    );
}

/// Verifies: [EXTENSION] RULES.md D3571. A login that succeeds is a line
/// of JSON, information, with its user, peer and mechanism, and no
/// password.
#[test]
fn a_login_is_a_line_of_json() {
    let event = Event::Login { user: "ANN".into(), peer: "local".into(), mechanism: "password".into() };
    let told = r#"{"time":"1970-01-01T00:00:00.000Z","level":"info","event":"login","user":"ANN","peer":"local","mechanism":"password"}"#;
    assert_eq!(line(at(0, 0), &event), told);
}

/// Verifies: [DESIGN] RULES.md D2963. A change of the memory limit
/// followed is a line of JSON, information, with the limit, null for none,
/// its source, the budget, the pool, the work area and the system's cache
/// (RULES.md D3701). A limit that could not be read is a warning that says
/// why.
#[test]
fn the_memory_limit_followed_is_a_line_of_json() {
    let head = r#"{"time":"1970-01-01T00:00:00.000Z","#;
    let read = Event::MemoryLimit {
        limit: Some(1024),
        source: "MEMORY".into(),
        budget: 768,
        pool: 256,
        work: 48,
        system_cache: 256,
        refused: None,
    };
    let read_line =
        r#""level":"info","event":"memory_limit","limit":1024,"source":"MEMORY","budget":768,"pool":256,"work":48,"system_cache":256}"#;
    assert_eq!(line(at(0, 0), &read), format!("{head}{read_line}"));
    let unread = Event::MemoryLimit {
        limit: None,
        source: "CONTAINER".into(),
        budget: 8,
        pool: 1,
        work: 1,
        system_cache: 4,
        refused: Some("no group".into()),
    };
    let unread_line = r#""level":"warning","event":"memory_limit","limit":null,"source":"CONTAINER","budget":8,"pool":1,"work":1,"system_cache":4,"message":"no group"}"#;
    assert_eq!(line(at(0, 0), &unread), format!("{head}{unread_line}"));
}

/// Verifies: [DESIGN] RULES.md D3910. Logins refused as the budget could
/// not hold their connections are a warning line of JSON with the logins
/// refused since the last told, the bytes charged and the budget.
#[test]
fn logins_over_memory_are_a_line_of_json() {
    let over = Event::ConnectionsOverMemory { refused: 3, charged: 201_326_592, budget: 402_653_184 };
    let told = r#""level":"warning","event":"connections_over_memory","refused":3,"charged":201326592,"budget":402653184}"#;
    assert_eq!(line(at(0, 0), &over), format!(r#"{{"time":"1970-01-01T00:00:00.000Z",{told}"#));
}

/// Verifies: [DESIGN] RULES.md D40, D3421 to D3423. Where STORAGE.MAX_BYTES
/// bound a file the database grows on its own is a warning line of JSON. A
/// write refused gives the bytes counted, the limit, the file and SQLSTATE
/// 53100, and retention held gives what it kept, what it was asked to keep
/// and the limit.
#[test]
fn storage_bounds_are_lines_of_json() {
    let head = r#"{"time":"1970-01-01T00:00:00.000Z","level":"warning","#;
    let refused = StorageBound::Refused { file: "/db/tmp/a.spill".into(), used: 900, max: 1000 };
    let retained = StorageBound::Retained { kept: 125, asked: 4096, max: 1000 };
    let cases = [
        (refused, r#""event":"storage_refused","used":900,"max":1000,"file":"/db/tmp/a.spill","sqlstate":"53100"}"#),
        (retained, r#""event":"storage_retained","kept":125,"asked":4096,"max":1000}"#),
    ];
    for (bound, rest) in cases {
        assert_eq!(line(at(0, 0), &Event::StorageBound { bound }), format!("{head}{rest}"));
    }
}
