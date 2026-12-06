//! \[DESIGN\] The built-in settings (RULES.md D36), each at its key's place. They come in groups of transactions and definitions,
//! planning, the catalog's name, memory, the planner's guesses, spilling, durability, storage, limits, the executor, background
//! work (RULES.md D55), and the log's pace of syncs and durability. A default its subsystem names by a constant is that constant.

use super::{Definition, Effect, Key, Kind, SeenBy};
use crate::value::{Decimal, Value};

/// The built-in settings, each at its key's place (`builtin`).
pub const TABLES_ENGINE: Key = Key(0);
/// See [`TABLES_ENGINE`].
pub const TABLES_UNIQUE_INDEX_METHOD: Key = Key(1);
/// See [`TABLES_ENGINE`].
pub const TRANSACTION_STRICT: Key = Key(2);
/// See [`TABLES_ENGINE`].
pub const LOCKS_WAIT: Key = Key(3);
/// See [`TABLES_ENGINE`].
pub const SESSION_COMMIT_AT_END: Key = Key(4);
/// See [`TABLES_ENGINE`].
pub const OPTIMIZER_MAX_PASSES: Key = Key(5);
/// See [`TABLES_ENGINE`].
pub const INDEX_DESCENT_COST: Key = Key(6);
/// See [`TABLES_ENGINE`].
pub const SORT_COMPARE_COST: Key = Key(7);
/// See [`TABLES_ENGINE`].
pub const CATALOG_NAME: Key = Key(8);
/// See [`TABLES_ENGINE`].
pub const MEMORY_BUDGET_BYTES: Key = Key(9);
/// See [`TABLES_ENGINE`].
pub const MEMORY_WORK_BYTES: Key = Key(10);
/// See [`TABLES_ENGINE`].
pub const SPILL_BATCH_BYTES: Key = Key(11);
/// See [`TABLES_ENGINE`].
pub const EQUAL_SELECTIVITY: Key = Key(12);
/// See [`TABLES_ENGINE`].
pub const RANGE_SELECTIVITY: Key = Key(13);
/// See [`TABLES_ENGINE`].
pub const NULL_FRACTION: Key = Key(14);
/// See [`TABLES_ENGINE`].
pub const REORDER_GAIN: Key = Key(15);
/// See [`TABLES_ENGINE`].
pub const DECORRELATE_AFTER_RUNS: Key = Key(16);
/// See [`TABLES_ENGINE`].
pub const SPILL_PARTITIONS: Key = Key(17);
/// See [`TABLES_ENGINE`].
pub const SPILL_PARTITION_DEPTH: Key = Key(18);
/// See [`TABLES_ENGINE`].
pub const CHECKPOINT_AFTER_CHANGES: Key = Key(19);
/// See [`TABLES_ENGINE`].
pub const CHECKPOINT_AFTER_BYTES: Key = Key(20);
/// See [`TABLES_ENGINE`].
pub const CATALOG_COMPACT_AFTER_IMAGES: Key = Key(21);
/// See [`TABLES_ENGINE`].
pub const PAGE_BYTES: Key = Key(22);
/// See [`TABLES_ENGINE`].
pub const CHECKSUM: Key = Key(23);
/// See [`TABLES_ENGINE`].
pub const ENCODINGS: Key = Key(24);
/// See [`TABLES_ENGINE`].
pub const LOG_SEGMENT_BYTES: Key = Key(25);
/// See [`TABLES_ENGINE`].
pub const POOL_BYTES: Key = Key(26);
/// See [`TABLES_ENGINE`]. Its key comes after the others, though it is a
/// storage setting.
pub const READ_AHEAD_PAGES: Key = Key(40);
/// See [`TABLES_ENGINE`].
pub const STATEMENT_TIMEOUT_MS: Key = Key(27);
/// See [`TABLES_ENGINE`].
pub const LOCKS_TIMEOUT_MS: Key = Key(28);
/// See [`TABLES_ENGINE`].
pub const SLOW_STATEMENT_MS: Key = Key(29);
/// See [`TABLES_ENGINE`].
pub const SESSION_TIME_ZONE: Key = Key(30);
/// See [`TABLES_ENGINE`].
pub const EXECUTOR_BATCHES: Key = Key(31);
/// See [`TABLES_ENGINE`].
pub const JOBS_POLICY: Key = Key(32);
/// See [`TABLES_ENGINE`].
pub const FILES_MAX_OPEN: Key = Key(33);
/// See [`TABLES_ENGINE`].
pub const DIAGNOSTICS_LEVEL: Key = Key(34);
/// See [`TABLES_ENGINE`].
pub const SPILL_ENCODINGS: Key = Key(35);
/// See [`TABLES_ENGINE`].
pub const COMMIT_SYNC: Key = Key(36);
/// See [`TABLES_ENGINE`].
pub const FUNCTION_CALLS: Key = Key(37);
/// See [`TABLES_ENGINE`].
pub const CHECKPOINT_OVERDUE_FACTOR: Key = Key(38);
/// See [`TABLES_ENGINE`].
pub const LOG_SYNC_AFTER_MS: Key = Key(39);
/// See [`TABLES_ENGINE`].
pub const LOG_DURABILITY: Key = Key(41);
/// See [`TABLES_ENGINE`]. Its key comes after the others, though it is a
/// storage setting.
pub const SYSTEM_CACHE_BYTES: Key = Key(42);
/// See [`TABLES_ENGINE`]. Its key comes after the others, though it is a
/// storage setting.
pub const CHECKSUM_KEY: Key = Key(43);
/// See [`TABLES_ENGINE`]. Its key comes after the others, though it is a
/// storage setting.
pub const REKEY_BYTES_PER_SECOND: Key = Key(44);
/// See [`TABLES_ENGINE`]. Its key comes after the others, though it is a
/// transaction setting.
pub const TRANSACTION_ISOLATION: Key = Key(45);
/// See [`TABLES_ENGINE`]. Its key comes after the others, though it is an
/// executor setting.
pub const MAX_ITERATIONS: Key = Key(46);
/// See [`TABLES_ENGINE`]. Its key comes after the vector settings
/// (`settings/vector.rs`).
pub const XQUERY_STATIC_TYPING: Key = Key(52);
/// See [`TABLES_ENGINE`]. Its key comes after the others, though it is an
/// executor setting.
pub const GRAPH_THREADS: Key = Key(53);
/// \[EXTENSION\] See [`TABLES_ENGINE`]. It is the language a session's
/// direct statements are read in, SQL or GQL (graph standard §9).
pub const SESSION_LANGUAGE: Key = Key(59);
/// \[EXTENSION\] See [`TABLES_ENGINE`]. It is the graph a GQL statement
/// that names none reads, a GQL session's graph.
pub const GQL_GRAPH: Key = Key(60);
/// The words of `SESSION.LANGUAGE`.
pub const LANGUAGES: &[&str] = &["SQL", "GQL"];

/// The words of a two-way choice (RULES.md D36), such as `EXECUTOR.BATCHES`,
/// `LOCKS.WAIT`, `LOG.COMMIT_SYNC`, `SQL.FUNCTION_CALLS` and each optimizer
/// rule's.
pub const SWITCHES: &[&str] = &[ON, OFF];
/// The words of `TRANSACTION.ISOLATION`, the isolation levels.
pub const ISOLATION_LEVELS: &[&str] = &[READ_UNCOMMITTED, READ_COMMITTED, REPEATABLE_READ, SERIALIZABLE];
/// The isolation level of [ISO/IEC 9075:1992 §4.28] that may read what is
/// not committed, which here reads as READ COMMITTED.
pub const READ_UNCOMMITTED: &str = "READ UNCOMMITTED";
/// The isolation level of a new snapshot for each statement.
pub const READ_COMMITTED: &str = "READ COMMITTED";
/// The isolation level of one snapshot.
pub const REPEATABLE_READ: &str = "REPEATABLE READ";
/// The isolation level whose outcome is that of transactions run one at a
/// time.
pub const SERIALIZABLE: &str = "SERIALIZABLE";
/// The word of a two-way choice taken.
pub const ON: &str = "ON";
/// The word of a two-way choice not taken.
pub const OFF: &str = "OFF";

/// A character string value.
pub(super) fn text(s: &str) -> Value {
    Value::Char(s.into())
}

/// A whole number value.
pub(super) fn whole(n: i128) -> Value {
    Value::Exact(Decimal::new(n, 0))
}

/// `n` as a whole number of a setting.
pub(super) fn count(n: impl TryInto<i128>) -> Value {
    whole(n.try_into().unwrap_or(i128::MAX))
}

/// A whole number from `min` up.
pub(super) fn at_least(min: i128) -> Kind {
    Kind::Integer { min, max: i128::from(i64::MAX) }
}

/// A fraction, from 0 to 1.
const FRACTION: Kind = Kind::Number { min: 0.0, max: 1.0 };

/// One built-in setting.
pub(super) fn defined((name, kind, default): (&str, Kind, Value), (per_session, effect): (bool, Effect), doc: &str) -> Definition {
    Definition { name: name.to_owned(), kind, default, per_session, node: false, effect, doc: doc.to_owned(), seen_by: SeenBy::Everyone }
}

/// A database's setting, taking effect for the statements that begin after
/// it changes.
pub(super) const DATABASE: (bool, Effect) = (false, Effect::Statement);

/// A setting a session may set for itself, over the database's, taking
/// effect for the statements that begin after it changes.
pub(super) const SESSION: (bool, Effect) = (true, Effect::Statement);

/// The built-in settings, in the order of their keys.
pub(super) fn builtin() -> Vec<Definition> {
    let mut all = Vec::from(definitions());
    all.extend(cost());
    all.push(defined(
        ("CATALOG.NAME", Kind::Identifier, text("TURBOREL")),
        DATABASE,
        "The name of the catalog the schemata are in, as the Information Schema gives it [ISO/IEC 9075:1992 §21.2.2].",
    ));
    all.extend(memory());
    all.extend(guesses());
    all.extend(spilling());
    all.extend(durability());
    all.extend(storage());
    all.extend(limits());
    all.push(defined(
        ("EXECUTOR.BATCHES", Kind::Choice(SWITCHES), text(ON)),
        SESSION,
        "Whether a query reads its tables a batch of rows at a time where it can, ON, or a row at a time throughout, OFF, as to compare the two.",
    ));
    all.push(defined(
        ("JOBS.POLICY", Kind::Choice(&crate::threads::JobPolicy::WORDS), text("AUTOMATIC")),
        DATABASE,
        "How the database's background work, its checkpoints, maintenance, syncs of the log (LOG.SYNC_AFTER_MS), read-ahead (STORAGE.READ_AHEAD_PAGES), the writing of its files again in new formats (STORAGE.REKEY_BYTES_PER_SECOND) and the archiving of its log (ARCHIVE.MODE), runs. AUTOMATIC runs it on threads of its own as it comes due, MANUAL only when the program asks, and PAUSED not until this changes.",
    ));
    all.push(defined(
        ("FILES.MAX_OPEN", Kind::Integer { min: 0, max: i128::from(u32::MAX) }, whole(i128::try_from(crate::files::DEFAULT_MAX_OPEN).unwrap_or(512))),
        DATABASE,
        "The most files of the database open at once. Zero means no limit. A server sizes its default of the soft limit of open files it takes as it starts, less what its connections and threads hold. Past it the one used least recently is closed (one with writes not yet synced last, and synced first), and opened again as it is next used.",
    ));
    all.push(defined(
        ("DIAGNOSTICS.LEVEL", Kind::Choice(&crate::diagnostics::Level::WORDS), text("INFO")),
        DATABASE,
        "The least level of the events told to the diagnostics. ERROR tells those alone, WARNING warnings too, and INFO every event.",
    ));
    all.push(defined(
        ("SPILL.ENCODINGS", Kind::Encodings, text("")),
        DATABASE,
        "The encodings, as compression, the pages of work areas' files pass through as each is written from now on, by commas, in order, before the encryption they pass through while the database encrypts anything; none if empty.",
    ));
    all.extend(switches());
    all.push(defined(
        ("CHECKPOINT.OVERDUE_FACTOR", Kind::Integer { min: 1, max: 1_000_000 }, count(crate::db::OVERDUE)),
        DATABASE,
        "How many times CHECKPOINT.AFTER_CHANGES or CHECKPOINT.AFTER_BYTES the log, or the data file's side file, grows to with no checkpoint giving it up before the diagnostics are told that checkpoints are overdue.",
    ));
    all.push(log_sync());
    all.push(read_ahead());
    all.push(log_durability());
    all.extend(later());
    all.extend(last());
    all
}

/// The settings of the features built after the others, each at its key's place, in the order of their keys, from the vector
/// settings to the limits', the store's, the spreading of parts', the operator's hold, the memory limit's and the checkpoints'
/// period. Each feature's own module declares them, and a new feature's go at the end.
fn last() -> impl Iterator<Item = Definition> {
    let graph = super::graph::definitions().into_iter().chain(super::graph::gql_session()).chain(super::graph::later());
    let (backup, plugins) = (super::backup::definitions(), super::plugins::definitions());
    super::vector::vector()
        .into_iter()
        .chain([static_typing(), super::graph::threads()])
        .chain(graph)
        .chain(plugins)
        .chain(backup)
        .chain(super::hosted::definitions())
        .chain(super::joins::definitions())
        .chain(super::executor::definitions())
        .chain([super::joins::range_joins(), super::executor::kept_subquery_plans()])
        .chain(super::joins::streamed())
        .chain([super::joins::margin(), super::executor::dense_joins(), super::escrow::escrow(), super::executor::point_operations()])
        .chain([super::joins::predicate_transfer(), super::executor::compiled_procedures(), super::debugger::pause_timeout()])
        .chain(super::limits::definitions())
        .chain(super::limits::later())
        .chain([super::storage::fence_check()])
        .chain(super::storage::journal())
        .chain([super::checkpoint::after_ms()])
}

/// [XQuery §5.2.3] Whether the Static Typing Feature is in effect for the
/// XQuery expressions a statement prepares. Its key comes after the others.
/// It is OFF by default, because it refuses queries whose evaluation would
/// raise no error (RULES.md D106).
fn static_typing() -> Definition {
    defined(
        ("XQUERY.STATIC_TYPING", Kind::Choice(SWITCHES), text(OFF)),
        SESSION,
        "Whether the XQuery expressions of XMLQUERY, XMLEXISTS and XMLTABLE are statically typed as a statement is prepared, each type error raised then, before any is evaluated, ON, or as a query declaring the option static-typing of urn:turborel:option asks, OFF. A definition is typed as it is made, as the value of the session making it or its query's option asks, and keeps that typing whenever it is bound again.",
    )
}

/// \[DESIGN\] What a session may turn on or off for itself. These are
/// whether its commits wait for the log, and whether it takes the function
/// call syntax.
fn switches() -> [Definition; 2] {
    [
        defined(
            ("LOG.COMMIT_SYNC", Kind::Choice(SWITCHES), text(ON)),
            SESSION,
            "Whether a commit waits until its commit record is synced to the log, ON; or returns once the record is in the log's buffer, OFF. The transaction is then seen by others at once, and lost if the system fails before the log is next synced, by a commit of ON, a definition, a checkpoint, the database closing, or LOG.SYNC_AFTER_MS passing, or if the database's process fails before the buffer is written, within a second.",
        ),
        defined(
            ("SQL.FUNCTION_CALLS", Kind::Choice(SWITCHES), text(ON)),
            SESSION,
            "Whether a statement may call a function of no schema by NAME(arguments), one the program registered or a built-in routine of full-text search or of spatial data, ON, or takes calls of the schema's own functions alone, as SQL does, OFF. A definition, as a CHECK, is checked as it is written, and keeps its calls whatever the setting is later.",
        ),
    ]
}

/// \[DESIGN\] A database's files and its buffer pool. The page size,
/// checksum function and log segment size are fixed when it is created. The
/// encodings change at once (RULES.md D48). The buffer pool is made as the
/// database is opened.
fn storage() -> [Definition; 5] {
    use crate::disk::pager::{DEFAULT_PAGE_SIZE, MAX_PAGE_SIZE, MIN_PAGE_SIZE};
    use crate::log::{DEFAULT_SEGMENT_SIZE, MAX_SEGMENT_SIZE, MIN_SEGMENT_SIZE};
    let created = (false, Effect::Creation);
    [
        defined(
            ("STORAGE.PAGE_BYTES", Kind::Integer { min: MIN_PAGE_SIZE.into(), max: MAX_PAGE_SIZE.into() }, count(DEFAULT_PAGE_SIZE)),
            created,
            "The bytes of a page of the data file, a power of two.",
        ),
        defined(
            ("STORAGE.CHECKSUM", Kind::HashFunction, text(crate::hash::xxhash::XXH3_64_NAME)),
            created,
            "The hash function every file is checksummed with.",
        ),
        defined(
            (super::started::ENCODINGS_NAME, Kind::Encodings, text("")),
            DATABASE,
            "The encodings, as compression or encryption, every file passes through from now on, by commas, in order; none if empty. What was written through others before is read through them while they are registered, and written again through these by the job turborel-rekey.",
        ),
        defined(
            (
                "LOG.SEGMENT_BYTES",
                Kind::Integer { min: MIN_SEGMENT_SIZE.into(), max: MAX_SEGMENT_SIZE.into() },
                count(DEFAULT_SEGMENT_SIZE),
            ),
            created,
            "The bytes after which a segment of the log is ended and the next begun.",
        ),
        defined(
            ("STORAGE.POOL_BYTES", at_least(1_i128 << 16_i32), count(crate::db::POOL_BYTES)),
            (false, Effect::Statement),
            "The bytes of the buffer pool of the data file, reserved of MEMORY.BUDGET_BYTES, or of a database kept in memory the pool its engine and index methods share, made with its first table; a change grows or shrinks the pool at once.",
        ),
    ]
}

/// \[DESIGN\] The pages a scan has read ahead of it at once (RULES.md
/// D30), of the buffer pool of the data file or in memory. A change holds
/// from the scan's next request on, a scan under way included.
fn read_ahead() -> Definition {
    defined(
        ("STORAGE.READ_AHEAD_PAGES", Kind::Integer { min: 0, max: i128::from(u32::MAX) }, count(crate::disk::buffer::READ_AHEAD_PAGES)),
        DATABASE,
        "The pages a scan of a table of the built-in stores, or of a B-tree index, has read ahead of it at once, at most an eighth of the buffer pool's pages. They are read by the database's job turborel-read-ahead while the scan goes on, each run of them in one read of the file. Zero means none. A change holds at once, a scan under way included.",
    )
}

/// \[DESIGN\] The bytes of the data file the system's cache is taken to
/// hold beyond the buffer pool (RULES.md D35). The planner's cost of a
/// fetch the pool misses reads it, and a change holds at once.
fn system_cache() -> Definition {
    defined(
        ("STORAGE.SYSTEM_CACHE_BYTES", at_least(0), count(crate::engine::rows::SYSTEM_CACHE_BYTES)),
        DATABASE,
        "The bytes of the data file the planner takes the operating system's cache to hold beyond the buffer pool. A fetch of a page the pool misses is priced as read from that cache by the share of the file past the pool it holds, the rest as read from the disk. Zero prices every such page as read from the disk. Only the planner's costs read it, and not of a database kept in memory; a change holds for statements planned after it.",
    )
}

/// \[DESIGN\] Settings declared after the others, each at its key's place.
/// Of the storage settings they are the system's cache, the files' key and
/// the sweep's pace (RULES.md D48). Of the transaction settings it is the
/// default level. Of the executor's it is the most iterations of a
/// recursive query.
fn later() -> [Definition; 5] {
    [system_cache(), checksum_key(), rekey_rate(), transaction_isolation(), max_iterations()]
}

/// [ISO/IEC 9075-2:2023 §7.17 GR2] The most iterations a recursive query
/// takes. The fixpoint is the standard's, and a query that never reaches
/// it is refused past this. Its key comes after the others, though it is
/// an executor setting.
fn max_iterations() -> Definition {
    defined(
        ("EXECUTOR.MAX_ITERATIONS", at_least(0), count(crate::exec::DEFAULT_MAX_ITERATIONS)),
        SESSION,
        "The most iterations a recursive query of WITH RECURSIVE takes, each evaluating its recursive elements once more, before it is refused (SQLCODE -918) as never reaching its fixpoint. Zero means no limit.",
    )
}

/// \[DESIGN\] The key a keyed checksum makes digests with from now on
/// (RULES.md D48). Its key comes after the others, though it is a storage
/// setting.
fn checksum_key() -> Definition {
    defined(
        (super::started::CHECKSUM_KEY_NAME, Kind::Text { max: crate::hash::MAX_KEY_NAME }, text("")),
        DATABASE,
        "The name of the key, of the keyring, a keyed checksum (STORAGE.CHECKSUM, as HMAC-SHA-256) makes its digests with from now on; empty, the key the function was registered with. What was checksummed with a key before is verified with it while the keyring holds it.",
    )
}

/// \[EXTENSION\] The isolation level of a transaction that names none. Its
/// key comes after the others, though it is a transaction setting.
fn transaction_isolation() -> Definition {
    defined(
        ("TRANSACTION.ISOLATION", Kind::Choice(ISOLATION_LEVELS), text(READ_COMMITTED)),
        (true, Effect::Transaction),
        "The isolation level of a transaction SET TRANSACTION gives none, READ COMMITTED, where ISO/IEC 9075 says SERIALIZABLE [ISO/IEC 9075:1992 §14.1 SR2], so SERIALIZABLE here conforms.",
    )
}

/// \[DESIGN\] The pace of the sweep writing the data file's pages again in
/// the formats the settings name (RULES.md D48, `db/rekey.rs`). Its key
/// comes after the others, though it is a storage setting.
fn rekey_rate() -> Definition {
    defined(
        ("STORAGE.REKEY_BYTES_PER_SECOND", at_least(0), count(crate::db::REKEY_BYTES_PER_SECOND)),
        DATABASE,
        "The bytes of the data file the job turborel-rekey reads a second, writing again the pages still in other formats than STORAGE.ENCODINGS and STORAGE.CHECKSUM_KEY name, until every file is in them. Zero pauses it. A change holds at once.",
    )
}

/// \[DESIGN\] How long a statement, or a wait for a lock, may last, and how
/// long one may run before the diagnostics are told of it. Each is in
/// milliseconds, 0 for no limit.
fn limits() -> [Definition; 4] {
    [
        defined(
            ("STATEMENT.TIMEOUT_MS", at_least(0), whole(0)),
            SESSION,
            "The milliseconds a statement may run, each call and each fetch of a cursor alone, before it is canceled (SQLCODE -920). Zero means no limit.",
        ),
        defined(
            ("LOCKS.TIMEOUT_MS", at_least(0), whole(0)),
            SESSION,
            "The milliseconds a statement waits for a lock or a row, under LOCKS.WAIT ON, before it is refused (SQLCODE -911). Zero means no limit.",
        ),
        defined(
            ("DIAGNOSTICS.SLOW_STATEMENT_MS", at_least(0), whole(0)),
            DATABASE,
            "The milliseconds of work after which a statement is told to the diagnostics as slow. Zero means none.",
        ),
        defined(
            ("SESSION.TIME_ZONE", Kind::Displacement, text("+00:00")),
            SESSION,
            "The time zone displacement of an SQL-session, ±HH:MM from -12:59 to +14:00 [ISO/IEC 9075-2:2023 §4.7.2], of CURRENT_TIME and CURRENT_TIMESTAMP, and implied by a time or timestamp without time zone.",
        ),
    ]
}

/// Settings of definitions and transactions.
fn definitions() -> [Definition; 5] {
    [
        defined(
            ("TABLES.ENGINE", Kind::Engine, text(crate::engine::rows::ROW_STORE)),
            DATABASE,
            "The storage engine of tables a schema creates.",
        ),
        defined(
            ("TABLES.UNIQUE_INDEX_METHOD", Kind::IndexMethod, text(crate::index::BTREE_METHOD)),
            DATABASE,
            "The index method behind the UNIQUE constraints of tables created from now on.",
        ),
        defined(
            ("TRANSACTION.STRICT", Kind::Choice(SWITCHES), text(ON)),
            (false, Effect::Transaction),
            "ON refuses an engine that falls short of serializable, recoverable transactions [X3.135-1986 §4.16]; OFF allows it.",
        ),
        defined(
            ("LOCKS.WAIT", Kind::Choice(SWITCHES), text(OFF)),
            (true, Effect::Transaction),
            "ON waits for a lock, or a row, another transaction holds until it ends; OFF refuses the statement at once. ON in a database a server serves.",
        ),
        defined(
            ("SESSION.COMMIT_AT_END", Kind::Choice(SWITCHES), text(ON)),
            (true, Effect::Statement),
            "Whether a transaction open when its session ends is committed, ON, or rolled back, OFF; one that a conflict (TB911) or a rollback (class 40) failed a statement of is rolled back either way [X3.135-1986 §7.1 GR2, ISO/IEC 9075:1992 §20.1 GR2a].",
        ),
    ]
}

/// The optimizer's passes and the physical planner's cost weights.
fn cost() -> [Definition; 3] {
    let weight = Kind::Number { min: 0.0_f64, max: f64::MAX };
    [
        defined(
            ("OPTIMIZER.MAX_PASSES", Kind::Integer { min: 1, max: 1_000_000 }, count(crate::optimizer::DEFAULT_MAX_PASSES)),
            DATABASE,
            "The most passes the optimizer makes over a plan.",
        ),
        defined(
            ("PLANNER.INDEX_DESCENT_COST", weight.clone(), Value::Approx(crate::physical::DEFAULT_INDEX_DESCENT)),
            DATABASE,
            "The cost of one level of an index descent, its page held by the buffer pool, a row read in sequence costing 1.",
        ),
        defined(
            ("PLANNER.SORT_COMPARE_COST", weight, Value::Approx(crate::physical::DEFAULT_SORT_COMPARE)),
            DATABASE,
            "The cost of one comparison of a sort, a row read in sequence costing 1.",
        ),
    ]
}

/// The memory budget and operators' work areas.
fn memory() -> [Definition; 3] {
    [
        defined(
            (super::started::BUDGET_BYTES_NAME, at_least(1_i128 << 20_i32), count(crate::memory::DEFAULT_BUDGET)),
            DATABASE,
            "The bytes the database's buffer pools, work areas and caches may reserve in all, with the files of a database kept in memory, its pages, temporary tables and spills; lowering it takes back none they hold.",
        ),
        defined(
            ("MEMORY.WORK_BYTES", at_least(64_i128 << 10_i32), count(crate::spill::DEFAULT_WORK_MEMORY)),
            SESSION,
            "The most a sort, hash join, grouping, DISTINCT, EXCEPT, INTERSECT or window holds before it spills. As it starts, it holds half of what is free of the grants' share, half of what the buffer pools leave of MEMORY.BUDGET_BYTES, reserved, but 4 MiB unreserved where that is less, and itself below 4 MiB. The lesser of it and 4 MiB bounds a cursor's rows read ahead or kept to scroll, the rows a change keeps for its checks and referential actions, and a session's temporary tables' pages, the rest spilled.",
        ),
        defined(
            ("SPILL.BATCH_BYTES", Kind::Integer { min: 4_i128 << 10_i32, max: 1_i128 << 20_i32 }, count(crate::spill::DEFAULT_SPILL_BATCH)),
            SESSION,
            "The bytes of rows a spilling operator gathers before it writes them to its work area; it reads or writes a run for every two batches its MEMORY.WORK_BYTES holds.",
        ),
    ]
}

/// What the planner takes when nothing better is known, and when it
/// decorrelates.
fn guesses() -> [Definition; 5] {
    use crate::physical::{DEFAULT_EQUAL, DEFAULT_NULL, DEFAULT_RANGE, DEFAULT_REORDER_GAIN};
    [
        defined(
            ("PLANNER.EQUAL_SELECTIVITY", FRACTION, Value::Approx(DEFAULT_EQUAL)),
            DATABASE,
            "The fraction of rows an equality keeps when the statistics do not tell.",
        ),
        defined(
            ("PLANNER.RANGE_SELECTIVITY", FRACTION, Value::Approx(DEFAULT_RANGE)),
            DATABASE,
            "The fraction of rows an order comparison, a pattern or a subquery keeps when the statistics do not tell.",
        ),
        defined(
            ("PLANNER.NULL_FRACTION", FRACTION, Value::Approx(DEFAULT_NULL)),
            DATABASE,
            "The fraction of a column's values taken to be null when the statistics do not tell.",
        ),
        defined(
            ("PLANNER.REORDER_GAIN", Kind::Number { min: 0.0, max: 0.999 }, Value::Approx(DEFAULT_REORDER_GAIN)),
            DATABASE,
            "A join order is taken over the FROM clause's if its estimated cost is less than this fraction of that order's.",
        ),
        defined(
            ("EXECUTOR.DECORRELATE_AFTER_RUNS", Kind::Integer { min: 0, max: 1_000_000 }, count(crate::exec::DEFAULT_DECORRELATE_AFTER)),
            DATABASE,
            "The runs of a correlated subquery, for as many sets of values, after which it is run once for all of them.",
        ),
    ]
}

/// How a spilled operator is partitioned.
fn spilling() -> [Definition; 2] {
    use crate::exec::{DEFAULT_PARTITION_DEPTH, DEFAULT_PARTITIONS};
    [
        defined(
            ("SPILL.PARTITIONS", Kind::Integer { min: 2, max: 4096 }, count(DEFAULT_PARTITIONS)),
            SESSION,
            "The most partitions a spilled operator (a join, grouping, DISTINCT, EXCEPT or INTERSECT) writes at once; it writes fewer if its MEMORY.WORK_BYTES holds fewer runs.",
        ),
        defined(
            ("SPILL.PARTITION_DEPTH", Kind::Integer { min: 0, max: 64 }, count(DEFAULT_PARTITION_DEPTH)),
            SESSION,
            "The most times a spilled operator partitions a partition again, before it holds the partition in a table, or, grouping and an outer join, makes it in passes.",
        ),
    ]
}

/// \[DESIGN\] How soon a commit that does not wait for the log is synced
/// to it all the same (RULES.md D25).
fn log_sync() -> Definition {
    defined(
        ("LOG.SYNC_AFTER_MS", at_least(0), count(crate::db::SYNC_AFTER_MS)),
        DATABASE,
        "The milliseconds after a commit of LOG.COMMIT_SYNC OFF within which the log is synced, by a job of its own if nothing else syncs it first. Zero means none, the commit then synced only by the log's next sync for another reason.",
    )
}

/// \[DESIGN\] How durable a sync of the log makes its records (RULES.md
/// D25). A change holds from the log's next sync, and each segment of the
/// file log begun after is made as it says.
fn log_durability() -> Definition {
    use crate::disk::io::Durability;
    defined(
        ("LOG.DURABILITY", Kind::Choice(&Durability::WORDS), text(crate::log::DEFAULT_DURABILITY.word())),
        DATABASE,
        "How durable a sync of the log makes what it holds. NONE never syncs it, so a failure of the system may lose any commit, and TRANSACTION.STRICT takes the log as not durable. DATA puts its data on the device with what reading it back needs, and FULL all of its files' metadata too. A change holds from the log's next sync, which after NONE makes every record before it durable too, and each segment of the log begun after is made as it says; a log plug-in takes it as far as it can.",
    )
}

/// When a database kept in a directory checkpoints and compacts.
fn durability() -> [Definition; 3] {
    use crate::db::{CHECKPOINT_AFTER, CHECKPOINT_BYTES, COMPACT_AFTER};
    [
        defined(
            ("CHECKPOINT.AFTER_CHANGES", at_least(1), count(CHECKPOINT_AFTER)),
            DATABASE,
            "The row changes logged after which the end of a transaction asks for a checkpoint, which the checkpoint job then takes on its own thread. Under STORAGE.MAX_BYTES one is asked for sooner, once the log and the side files are as much as the room the limit still leaves free.",
        ),
        defined(
            ("CHECKPOINT.AFTER_BYTES", at_least(1), count(CHECKPOINT_BYTES)),
            DATABASE,
            "The bytes written to the data file's side file, each page once however often it was written, or to the log since the last checkpoint, after which the end of a transaction asks for a checkpoint, which the checkpoint job then takes on its own thread. Under STORAGE.MAX_BYTES one is asked for sooner, once the log and the side files are as much as the room the limit still leaves free.",
        ),
        defined(
            ("CATALOG.COMPACT_AFTER_IMAGES", Kind::Integer { min: 1, max: 1_000_000 }, count(COMPACT_AFTER)),
            DATABASE,
            "The images the catalog file holds after which the next is written, alone, to the other file.",
        ),
    ]
}
