//! \[DESIGN\] An event as a line of JSON (RULES.md D40, D42). The line holds
//! its time, in UTC to the millisecond (RFC 3339), its level and its kind,
//! and then its fields. Here too are the lines the sink writes of itself,
//! of lines it dropped and of a log it could not open again.

use std::fmt::Write as _;
use std::time::{SystemTime, UNIX_EPOCH};

use turborel::db::Opened;
use turborel::diagnostics::{CheckpointTook, DatabaseChange, Event, Level, OpenFilesLimit, Overdue, ReplicaChange, Restored, StorageBound};
use turborel::error::{SqlError, SqlState};
use turborel::threads::ThreadChange;
use turborel::value::Value;

/// `event`, taken at `at`, as a line of JSON.
pub fn line(at: SystemTime, event: &Event) -> String {
    line_of(at, event, None)
}

/// `event`, taken at `at`, as a line of JSON, naming after its level the
/// database it is of, if a sink of one of a server's databases told it
/// (RULES.md D1551).
pub fn line_of(at: SystemTime, event: &Event, database: Option<&str>) -> String {
    let mut json = Json::begun(at, event.level());
    if let Some(name) = database {
        json.text("database", name);
    }
    fields(&mut json, event);
    json.done()
}

/// \[DESIGN\] The sink's own line, at `at`, that `lines` lines were
/// dropped, its queue full, since it last said so.
pub(super) fn dropped(at: SystemTime, lines: u64) -> String {
    let mut json = Json::begun(at, Level::Warning);
    json.text("event", "lines_dropped");
    json.number("lines", lines);
    json.done()
}

/// \[DESIGN\] The sink's own line, at `at`, that the log at `path` could
/// not be opened again, for `why`, so lines go on to the file it had.
pub(super) fn not_reopened(at: SystemTime, path: &str, why: &str) -> String {
    let mut json = Json::begun(at, Level::Error);
    json.text("event", "log_not_reopened");
    json.text("path", path);
    json.text("message", why);
    json.done()
}

/// The word of `level`.
fn level(level: Level) -> &'static str {
    match level {
        Level::Error => "error",
        Level::Warning => "warning",
        Level::Info => "info",
    }
}

/// A checkpoint's fields, the checkpoints taken and what this one took
/// (RULES.md D810).
fn checkpoint_taken(json: &mut Json, taken: u64, took: &CheckpointTook) {
    json.text("event", "checkpoint_taken");
    json.number("taken", taken);
    json.number("micros", took.micros);
    json.number("shut_micros", took.shut_micros);
    json.number("sync_micros", took.sync_micros);
    json.number("finish_micros", took.finish_micros);
    json.number("pages", took.pages);
}

/// A fill of an index's fields, the index and what the fill took
/// (RULES.md D1526).
fn index_built(json: &mut Json, index: &str, took: &[(&str, u64)]) {
    counts(json, "index_built", took);
    json.text("index", index);
}

/// A setting's change's fields, its name and its value now, null if it
/// was reset.
fn setting_changed(json: &mut Json, name: &str, value: Option<&Value>) {
    json.text("event", "setting_changed");
    json.text("name", name);
    match value {
        Some(value) => json.text("value", &value.to_literal()),
        None => json.raw("value", "null"),
    }
}

/// That the group of replicas was reconfigured to `members`, asked by the
/// session user `by`, or by the host program's API if none (RULES.md
/// D2954), written to `json`.
fn reconfigured(json: &mut Json, members: &str, by: Option<&str>) {
    json.texts(&[("event", "reconfigured"), ("members", members)]);
    asked_by(json, by);
}

/// That the primacy was handed to `member`, asked by the session user
/// `by`, or by the host program's API if none (RULES.md D2954), written to
/// `json`.
fn handed_over(json: &mut Json, member: u32, by: Option<&str>) {
    json.text("event", "handed_over");
    json.number("member", u64::from(member));
    asked_by(json, by);
}

/// Who asked for a change of the group of replicas, the session user
/// `by`, or null if the host program's API did, written to `json`.
fn asked_by(json: &mut Json, by: Option<&str>) {
    match by {
        Some(user) => json.text("by", user),
        None => json.raw("by", "null"),
    }
}

/// That the user `name` was made or changed, or `dropped`, written to
/// `json`.
fn user_changed(json: &mut Json, name: &str, dropped: bool) {
    json.text("event", "user_changed");
    json.text("name", name);
    json.raw("dropped", if dropped { "true" } else { "false" });
}

/// \[EXTENSION\] The TLS files taken again, the chain's file and the
/// digest of the authorities taken (RULES.md D3525), written to `json`.
fn tls_reloaded(json: &mut Json, certificate: &str, ca_digest: &str) {
    json.texts(&[("event", "tls_reloaded"), ("certificate", certificate), ("ca_digest", ca_digest)]);
}

/// \[EXTENSION\] A range seeded from a backup, what its restore did, as
/// `turboreld --restore` reports it (RULES.md D3609), written to `json`.
fn restored(json: &mut Json, done: &Restored) {
    json.text("event", "restored");
    json.number("range", done.range);
    json.texts(&[("backup", done.backup.as_str()), ("chosen", done.chosen.as_str())]);
    json.number("records", done.records);
    json.number("last", done.last);
    json.number("timeline", u64::from(done.timeline));
    if let Some(branch) = done.branch {
        json.number("branch", branch);
    }
}

/// \[EXTENSION\] A page node's seed settings or CLUSTER.DROP_RANGES
/// emptied, the event `event`, the ranges seeded or dropped under them, as
/// numbers (RULES.md D3980, D3981), written to `json`.
fn settings_emptied(json: &mut Json, event: &str, ranges: &[u64]) {
    json.text("event", event);
    let numbers: Vec<String> = ranges.iter().map(u64::to_string).collect();
    json.raw("ranges", &format!("[{}]", numbers.join(",")));
}

/// A graph index that met a change of a list it could not follow, `index`,
/// and the change's log position `at`, written to `json`.
fn index_unfollowed(json: &mut Json, index: &str, at: u64) {
    json.texts(&[("event", "index_unfollowed"), ("index", index)]);
    json.number("at", at);
}

/// The logins refused for memory, the bytes charged and the budget (RULES.md D3910).
fn over_memory(json: &mut Json, [refused, charged, budget]: [u64; 3]) {
    counts(json, "connections_over_memory", &[("refused", refused), ("charged", charged), ("budget", budget)]);
}

/// The connections not taken, `failures` in a row, and why, to `json`.
fn accept_failed(json: &mut Json, failures: u64, message: &str) {
    counts(json, "accept_failed", &[("failures", failures)]);
    json.text("message", message);
}

/// `event`'s kind and fields, written to `json`.
fn fields(json: &mut Json, event: &Event) {
    match event {
        Event::Opened(how) => opened(json, how),
        Event::Closed => json.text("event", "closed"),
        Event::CheckpointTaken { taken, took } => checkpoint_taken(json, *taken, took),
        Event::SettingChanged { name, value } => setting_changed(json, name, value.as_ref()),
        Event::UserChanged { name, dropped } => user_changed(json, name, *dropped),
        Event::OwnerChanged { name } => json.texts(&[("event", "owner_changed"), ("name", name)]),
        Event::OwnerKept { name, owner } => json.texts(&[("event", "owner_kept"), ("name", name), ("owner", owner)]),
        Event::RolePassedOver { user, role } => json.texts(&[("event", "role_passed_over"), ("user", user), ("role", role)]),
        Event::Reconfigured { members, by } => reconfigured(json, members, by.as_deref()),
        Event::HandedOver { member, by } => handed_over(json, *member, by.as_deref()),
        Event::Registered { kind, name } => json.texts(&[("event", "registered"), ("kind", &format!("{kind:?}")), ("name", name)]),
        Event::Failed(e) => failed(json, e),
        Event::Thread { label, change } => thread(json, label, change),
        Event::SlowStatement { user, millis, statement, trace } => slow(json, (user, *millis), statement.as_deref(), trace.as_deref()),
        Event::FilesReopened { reopened, limit } => counts(json, "files_reopened", &[("reopened", *reopened), ("limit", *limit)]),
        Event::CheckpointOverdue { changes, cause } => overdue(json, *changes, cause),
        Event::StorageBound { bound } => storage_bound(json, bound),
        Event::Fenced => json.text("event", "fenced"),
        Event::JournalDiscarded(journal) => json.texts(&[("event", "journal_discarded"), ("journal", journal)]),
        Event::Restored(done) => restored(json, done),
        Event::SeedSettingsEmptied(ranges) => settings_emptied(json, "seed_settings_emptied", ranges),
        Event::DropSettingsEmptied(ranges) => settings_emptied(json, "drop_settings_emptied", ranges),
        Event::FormatsSettled { encodings, checksum_key } => {
            json.texts(&[("event", "formats_settled"), ("encodings", encodings), ("checksum_key", checksum_key)]);
        }
        Event::IndexBuilt { index, workers, parts, entries } => {
            index_built(json, index, &[("workers", *workers), ("parts", *parts), ("entries", *entries)]);
        }
        Event::Replica { change } => replica(json, change),
        Event::Listening { addresses } => listening(json, addresses),
        Event::Stopping { connections } => counts(json, "stopping", &[("connections", *connections)]),
        Event::StopHurried { sessions } => counts(json, "stop_hurried", &[("sessions", *sessions)]),
        Event::AcceptFailed { failures, message } => accept_failed(json, *failures, message),
        Event::TlsFailed { peer, message } => json.texts(&[("event", "tls_failed"), ("peer", peer), ("message", message)]),
        Event::IndexUnfollowed { index, at } => index_unfollowed(json, index, *at),
        Event::TlsReloaded { certificate, ca_digest } => tls_reloaded(json, certificate, ca_digest),
        Event::TlsReloadFailed { message } => json.texts(&[("event", "tls_reload_failed"), ("message", message)]),
        Event::LoginFailed { user, peer, mechanism, message } => login(json, "login_failed", [user, peer, mechanism], Some(message)),
        Event::Login { user, peer, mechanism } => login(json, "login", [user, peer, mechanism], None),
        Event::ConnectionsRefused { refused, limit } => counts(json, "connections_refused", &[("refused", *refused), ("limit", *limit)]),
        Event::ConnectionsOverMemory { refused, charged, budget } => over_memory(json, [*refused, *charged, *budget]),
        Event::Database { name, change } => database(json, name, change),
        Event::MemoryLimit { limit, source, budget, pool, work, system_cache, refused } => {
            memory_limit(json, (*limit, source), [*budget, *pool, *work, *system_cache], refused.as_deref());
        }
        Event::OpenFiles(limit) => open_files(json, limit),
        // An event of a later database than this sink knows is kept whole.
        other => json.texts(&[("event", "other"), ("debug", &format!("{other:?}"))]),
    }
}

/// A login, `event`, of `who`, its user, peer and mechanism, refused for
/// `message` if it was (RULES.md D43, D3571).
fn login(json: &mut Json, event: &str, who: [&str; 3], message: Option<&str>) {
    let [user, peer, mechanism] = who;
    json.texts(&[("event", event), ("user", user), ("peer", peer), ("mechanism", mechanism)]);
    if let Some(message) = message {
        json.text("message", message);
    }
}

/// \[EXTENSION\] What became of the database `name`, served beside the
/// default (RULES.md D1551), and why it failed if it did.
fn database(json: &mut Json, name: &str, change: &DatabaseChange) {
    let (event, why) = match change {
        DatabaseChange::Opened => ("database_opened", None),
        DatabaseChange::Closed => ("database_closed", None),
        DatabaseChange::Failed(why) => ("database_failed", Some(why.as_str())),
    };
    json.texts(&[("event", event), ("name", name)]);
    if let Some(why) = why {
        json.text("message", why);
    }
}

/// \[DESIGN\] The memory limit the budgets follow, `limit` and where it is
/// read from, null for none, the budget, pool, work area and system's
/// cache sized of it, and why it could not be read, if it could not
/// (RULES.md D2963, D3701).
fn memory_limit(json: &mut Json, (limit, source): (Option<u64>, &str), sized: [u64; 4], refused: Option<&str>) {
    json.text("event", "memory_limit");
    match limit {
        Some(bytes) => json.number("limit", bytes),
        None => json.raw("limit", "null"),
    }
    json.text("source", source);
    for (name, bytes) in ["budget", "pool", "work", "system_cache"].into_iter().zip(sized) {
        json.number(name, bytes);
    }
    if let Some(why) = refused {
        json.text("message", why);
    }
}

/// \[DESIGN\] The limit of open files the server took as it started, and
/// why what was asked was refused if it was (RULES.md D3708). A limit of
/// none is null.
fn open_files(json: &mut Json, limit: &OpenFilesLimit) {
    json.texts(&[("event", "open_files"), ("asked", &limit.asked)]);
    for (name, bound) in [("soft", limit.soft), ("hard", limit.hard)] {
        match bound {
            Some(n) => json.number(name, n),
            None => json.raw(name, "null"),
        }
    }
    if let Some(why) = &limit.refused {
        json.text("message", why);
    }
}

/// An event of kind `event` whose fields are the counts `named`.
fn counts(json: &mut Json, event: &str, named: &[(&str, u64)]) {
    json.text("event", event);
    for (name, n) in named {
        json.number(name, *n);
    }
}

/// \[DESIGN\] Where STORAGE.MAX_BYTES bound a file the database grows on
/// its own (RULES.md D3421 to D3423). A write refused names its file and
/// gives SQLSTATE 53100.
fn storage_bound(json: &mut Json, bound: &StorageBound) {
    match bound {
        StorageBound::Refused { file, used, max } => {
            counts(json, "storage_refused", &[("used", *used), ("max", *max)]);
            json.texts(&[("file", file), ("sqlstate", &SqlState::DISK_FULL.to_string())]);
        }
        StorageBound::Retained { kept, asked, max } => {
            counts(json, "storage_retained", &[("kept", *kept), ("asked", *asked), ("max", *max)]);
        }
    }
}

/// A failure's fields, its SQLCODE, SQLSTATE and message.
fn failed(json: &mut Json, e: &SqlError) {
    json.text("event", "failed");
    json.raw("sqlcode", &e.sqlcode().to_string());
    json.text("sqlstate", e.sqlstate().as_str());
    json.text("message", &e.to_string());
}

/// Where a server listens, its addresses as an array.
fn listening(json: &mut Json, addresses: &[String]) {
    json.text("event", "listening");
    let mut array = String::from("[");
    for (n, address) in addresses.iter().enumerate() {
        if n > 0 {
            array.push(',');
        }
        quoted(&mut array, address);
    }
    array.push(']');
    json.raw("addresses", &array);
}

/// A thread's event (RULES.md D55), its label and what happened, written
/// to `json`.
fn thread(json: &mut Json, label: &str, change: &ThreadChange) {
    json.text("event", "thread");
    json.text("label", label);
    match change {
        ThreadChange::Started => json.text("change", "started"),
        ThreadChange::Stopped => json.text("change", "stopped"),
        ThreadChange::Restarted => json.text("change", "restarted"),
        ThreadChange::Failed(e) => {
            json.text("change", "failed");
            json.raw("sqlcode", &e.sqlcode().to_string());
            json.text("message", &e.to_string());
        }
    }
}

/// A replica's event (RULES.md D57), what changed, written to `json`.
fn replica(json: &mut Json, change: &ReplicaChange) {
    json.text("event", "replica");
    match change {
        ReplicaChange::ViewChanged { view, primary } => {
            json.text("change", "view_changed");
            json.number("view", *view);
            json.number("primary", u64::from(*primary));
        }
        ReplicaChange::Serving { view } => numbered(json, "serving", ("view", *view)),
        ReplicaChange::Stopped => json.text("change", "stopped"),
        ReplicaChange::FrameRefused { from, why } => numbered_why(json, "frame_refused", ("from", u64::from(*from)), why),
        ReplicaChange::StateRefused { member, why } => numbered_why(json, "state_refused", ("member", u64::from(*member)), why),
        ReplicaChange::AppendRefused => json.text("change", "append_refused"),
        ReplicaChange::Recovering => json.text("change", "recovering"),
        ReplicaChange::Recovered { view, from } => {
            json.text("change", "recovered");
            json.number("view", *view);
            json.number("from", u64::from(*from));
        }
        ReplicaChange::EpochEntered { epoch, members } => {
            json.text("change", "epoch_entered");
            json.number("epoch", *epoch);
            json.text("members", members);
        }
        ReplicaChange::Removed => json.text("change", "removed"),
        ReplicaChange::Connected { member } => numbered(json, "connected", ("member", u64::from(*member))),
        ReplicaChange::Disconnected { member, why } => numbered_why(json, "disconnected", ("member", u64::from(*member)), why),
        ReplicaChange::SendsDropped { member, bound, dropped } => {
            numbered(json, "sends_dropped", ("member", u64::from(*member)));
            json.number("bound", *bound);
            json.number("dropped", *dropped);
        }
        ReplicaChange::ConnectionRefused { peer, why } => json.texts(&[("change", "connection_refused"), ("peer", peer), ("why", why)]),
        ReplicaChange::StateInstalled { position } => positioned(json, "state_installed", *position),
        ReplicaChange::ServeWaits { view, holds, op } => {
            numbered(json, "serve_waits", ("view", *view));
            json.number("holds", *holds);
            json.number("op", *op);
        }
        ReplicaChange::LogLost { ends, needs } => log_lost(json, *ends, *needs),
        ReplicaChange::TransferRefused { from, bytes, needs } => transfer_refused(json, *from, (*bytes, *needs)),
        ReplicaChange::Seeded { backup, position } => {
            json.texts(&[("change", "seeded"), ("backup", backup)]);
            json.number("position", *position);
        }
        ReplicaChange::Foreign { position } => positioned(json, "foreign", *position),
        ReplicaChange::OwnerRecovered => json.text("change", "owner_recovered"),
        ReplicaChange::OwnerRecoverySuperseded => json.text("change", "owner_recovery_superseded"),
        ReplicaChange::TakenOut { epoch } => numbered(json, "taken_out", ("epoch", *epoch)),
    }
}

/// \[DESIGN\] The fields of a replica's log found lost, ending at `ends`
/// before `needs` (RULES.md D3806).
fn log_lost(json: &mut Json, ends: u64, needs: u64) {
    numbered(json, "log_lost", ("ends", ends));
    json.number("needs", needs);
}

/// \[DESIGN\] The fields of a state transfer refused room by
/// STORAGE.MAX_BYTES, fetched `from` a member, of an export of `bytes`
/// that a limit of `needs` admits (RULES.md D3661).
fn transfer_refused(json: &mut Json, from: u32, (bytes, needs): (u64, u64)) {
    numbered(json, "transfer_refused", ("from", u64::from(from)));
    json.number("bytes", bytes);
    json.number("needs", needs);
    json.text("sqlstate", SqlState::DISK_FULL.as_str());
}

/// The fields of a replica's change `change` that names a log position.
fn positioned(json: &mut Json, change: &str, position: u64) {
    numbered(json, change, ("position", position));
}

/// The fields of a replica's change `change` that names one number, its
/// field `name` of `value`.
fn numbered(json: &mut Json, change: &str, (name, value): (&str, u64)) {
    json.text("change", change);
    json.number(name, value);
}

/// The fields of a replica's change `change` that names one number, its
/// field `name` of `value`, and why, `why`.
fn numbered_why(json: &mut Json, change: &str, named: (&str, u64), why: &str) {
    numbered(json, change, named);
    json.text("why", why);
}

/// The fields of checkpoints overdue, the log keeping `changes` row
/// changes, and why.
fn overdue(json: &mut Json, changes: u64, cause: &Overdue) {
    json.text("event", "checkpoint_overdue");
    json.number("changes", changes);
    match cause {
        Overdue::Refused(e) => {
            json.text("cause", "refused");
            json.raw("sqlcode", &e.sqlcode().to_string());
            json.text("message", &e.to_string());
        }
        Overdue::Transaction(age) => {
            json.text("cause", "transaction");
            json.number("seconds", age.as_secs());
        }
        Overdue::NotTaken(policy) => {
            json.text("cause", "not_taken");
            json.text("policy", policy.word());
        }
    }
}

/// The fields of a statement of `user` whose work took `millis`, its text
/// `statement` if it may be told.
fn slow(json: &mut Json, (user, millis): (&str, u64), statement: Option<&str>, trace: Option<&str>) {
    json.text("event", "slow_statement");
    json.text("user", user);
    json.number("millis", millis);
    match statement {
        Some(text) => json.text("statement", text),
        None => json.raw("statement", "null"),
    }
    // [DESIGN] The request's trace context, where given (RULES.md D191).
    if let Some(trace) = trace {
        json.text("traceparent", trace);
    }
}

/// The fields of a database opened `how`.
fn opened(json: &mut Json, how: &Opened) {
    json.text("event", "opened");
    match how {
        Opened::Created => json.text("how", "created"),
        Opened::Reopened => json.text("how", "reopened"),
        Opened::Recovered(report) => {
            json.text("how", "recovered");
            json.number("records", report.records);
            json.number("definitions", report.definitions);
            json.number("committed", report.committed);
            json.number("not_committed", report.not_committed);
            json.number("redone", report.redone);
            json.number("undone", report.undone);
            json.number("cut", report.cut);
            // How long each phase took (RULES.md D1497).
            let phases = &report.phases;
            for (name, took) in [
                ("catalog_micros", phases.catalog),
                ("replay_micros", phases.replay),
                ("decode_micros", phases.decode),
                ("take_back_micros", phases.take_back),
                ("mend_micros", phases.mend),
                ("reads_micros", phases.reads),
                ("rebuild_micros", phases.rebuild),
                ("image_micros", phases.image),
            ] {
                json.number(name, u64::try_from(took.as_micros()).unwrap_or(u64::MAX));
            }
        }
    }
}

/// A JSON object, written a field at a time.
#[derive(Default)]
struct Json(String);

impl Json {
    /// An object of a line taken at `at`, of `of`, its time and level
    /// written.
    fn begun(at: SystemTime, of: Level) -> Json {
        let mut json = Json::default();
        json.text("time", &timestamp(at));
        json.text("level", level(of));
        json
    }

    /// A field whose value is written as it is, a number or a literal.
    fn raw(&mut self, name: &str, value: &str) {
        self.0.push(if self.0.is_empty() { '{' } else { ',' });
        quoted(&mut self.0, name);
        self.0.push(':');
        self.0.push_str(value);
    }

    /// A field whose value is a string.
    fn text(&mut self, name: &str, value: &str) {
        let mut string = String::new();
        quoted(&mut string, value);
        self.raw(name, &string);
    }

    /// Text fields, in order.
    fn texts(&mut self, named: &[(&str, &str)]) {
        for (name, value) in named {
            self.text(name, value);
        }
    }

    /// A field whose value is a number.
    fn number(&mut self, name: &str, value: u64) {
        self.raw(name, &value.to_string());
    }

    /// The object, closed.
    fn done(mut self) -> String {
        self.0.push('}');
        self.0
    }
}

/// `s` as a JSON string, appended to `out` [RFC 8259 §7].
fn quoted(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{0}'..='\u{1f}' => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// `at` in UTC, to the millisecond, as RFC 3339 writes it.
fn timestamp(at: SystemTime) -> String {
    let since = at.duration_since(UNIX_EPOCH).unwrap_or_default();
    let seconds = since.as_secs();
    let (days, of_day) = (seconds.div_euclid(SECONDS_PER_DAY), seconds.rem_euclid(SECONDS_PER_DAY));
    let (year, month, day) = civil(days);
    let (hour, within) = (of_day.div_euclid(SECONDS_PER_HOUR), of_day.rem_euclid(SECONDS_PER_HOUR));
    let (minute, second) = (within.div_euclid(SECONDS_PER_MINUTE), within.rem_euclid(SECONDS_PER_MINUTE));
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{:03}Z", since.subsec_millis())
}

/// The seconds of a day, an hour and a minute, UTC's without leap seconds.
const SECONDS_PER_DAY: u64 = 86_400;
const SECONDS_PER_HOUR: u64 = 3600;
const SECONDS_PER_MINUTE: u64 = 60;

/// The year, month and day of `days` since 1970-01-01, in the proleptic
/// Gregorian calendar. It is Howard Hinnant's `civil_from_days`, for days
/// on or after the epoch.
fn civil(days: u64) -> (u64, u64, u64) {
    // Days since 0000-03-01, in eras of 400 years of 146 097 days.
    let z = days.saturating_add(719_468);
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era = day_of_era
        .saturating_sub(day_of_era.div_euclid(1_460))
        .saturating_add(day_of_era.div_euclid(36_524))
        .saturating_sub(day_of_era.div_euclid(146_096))
        .div_euclid(365);
    let day_of_year = day_of_era.saturating_sub(
        year_of_era.saturating_mul(365).saturating_add(year_of_era.div_euclid(4)).saturating_sub(year_of_era.div_euclid(100)),
    );
    // Months from March, so 0 is March and 11 February.
    let from_march = day_of_year.saturating_mul(5).saturating_add(2).div_euclid(153);
    let day = day_of_year.saturating_sub(from_march.saturating_mul(153).saturating_add(2).div_euclid(5)).saturating_add(1);
    let month = if from_march < 10 { from_march.saturating_add(3) } else { from_march.saturating_sub(9) };
    let year = era.saturating_mul(400).saturating_add(year_of_era).saturating_add(u64::from(month <= 2));
    (year, month, day)
}

#[cfg(test)]
mod tests;
