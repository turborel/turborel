//! Unit tests of the settings registry, its kinds and scopes, and the
//! built-in keys (RULES.md D36, R-TEST-1).

use super::builtin::{LOG_DURABILITY, text, whole};
use super::executor::COMPILED_PROCEDURES;
use super::*;
use crate::txn::LockWait;
use crate::value::Decimal;

/// Each built-in key and its setting's name, in the order of the keys.
const BUILTIN: [(Key, &str); 118] = [
    (TABLES_ENGINE, "TABLES.ENGINE"),
    (TABLES_UNIQUE_INDEX_METHOD, "TABLES.UNIQUE_INDEX_METHOD"),
    (TRANSACTION_STRICT, "TRANSACTION.STRICT"),
    (LOCKS_WAIT, "LOCKS.WAIT"),
    (SESSION_COMMIT_AT_END, "SESSION.COMMIT_AT_END"),
    (OPTIMIZER_MAX_PASSES, "OPTIMIZER.MAX_PASSES"),
    (INDEX_DESCENT_COST, "PLANNER.INDEX_DESCENT_COST"),
    (SORT_COMPARE_COST, "PLANNER.SORT_COMPARE_COST"),
    (CATALOG_NAME, "CATALOG.NAME"),
    (MEMORY_BUDGET_BYTES, "MEMORY.BUDGET_BYTES"),
    (MEMORY_WORK_BYTES, "MEMORY.WORK_BYTES"),
    (SPILL_BATCH_BYTES, "SPILL.BATCH_BYTES"),
    (EQUAL_SELECTIVITY, "PLANNER.EQUAL_SELECTIVITY"),
    (RANGE_SELECTIVITY, "PLANNER.RANGE_SELECTIVITY"),
    (NULL_FRACTION, "PLANNER.NULL_FRACTION"),
    (REORDER_GAIN, "PLANNER.REORDER_GAIN"),
    (DECORRELATE_AFTER_RUNS, "EXECUTOR.DECORRELATE_AFTER_RUNS"),
    (EXECUTOR_BATCHES, "EXECUTOR.BATCHES"),
    (SPILL_PARTITIONS, "SPILL.PARTITIONS"),
    (SPILL_PARTITION_DEPTH, "SPILL.PARTITION_DEPTH"),
    (CHECKPOINT_AFTER_CHANGES, "CHECKPOINT.AFTER_CHANGES"),
    (CHECKPOINT_AFTER_BYTES, "CHECKPOINT.AFTER_BYTES"),
    (CATALOG_COMPACT_AFTER_IMAGES, "CATALOG.COMPACT_AFTER_IMAGES"),
    (PAGE_BYTES, "STORAGE.PAGE_BYTES"),
    (CHECKSUM, "STORAGE.CHECKSUM"),
    (ENCODINGS, "STORAGE.ENCODINGS"),
    (LOG_SEGMENT_BYTES, "LOG.SEGMENT_BYTES"),
    (POOL_BYTES, "STORAGE.POOL_BYTES"),
    (STATEMENT_TIMEOUT_MS, "STATEMENT.TIMEOUT_MS"),
    (LOCKS_TIMEOUT_MS, "LOCKS.TIMEOUT_MS"),
    (SLOW_STATEMENT_MS, "DIAGNOSTICS.SLOW_STATEMENT_MS"),
    (SESSION_TIME_ZONE, "SESSION.TIME_ZONE"),
    (JOBS_POLICY, "JOBS.POLICY"),
    (FILES_MAX_OPEN, "FILES.MAX_OPEN"),
    (DIAGNOSTICS_LEVEL, "DIAGNOSTICS.LEVEL"),
    (SPILL_ENCODINGS, "SPILL.ENCODINGS"),
    (COMMIT_SYNC, "LOG.COMMIT_SYNC"),
    (FUNCTION_CALLS, "SQL.FUNCTION_CALLS"),
    (CHECKPOINT_OVERDUE_FACTOR, "CHECKPOINT.OVERDUE_FACTOR"),
    (LOG_SYNC_AFTER_MS, "LOG.SYNC_AFTER_MS"),
    (READ_AHEAD_PAGES, "STORAGE.READ_AHEAD_PAGES"),
    (LOG_DURABILITY, "LOG.DURABILITY"),
    (SYSTEM_CACHE_BYTES, "STORAGE.SYSTEM_CACHE_BYTES"),
    (CHECKSUM_KEY, "STORAGE.CHECKSUM_KEY"),
    (REKEY_BYTES_PER_SECOND, "STORAGE.REKEY_BYTES_PER_SECOND"),
    (TRANSACTION_ISOLATION, "TRANSACTION.ISOLATION"),
    (MAX_ITERATIONS, "EXECUTOR.MAX_ITERATIONS"),
    (VECTOR_SEARCH_LIST, "VECTOR.SEARCH_LIST"),
    (VECTOR_BEAM_WIDTH, "VECTOR.BEAM_WIDTH"),
    (VECTOR_BUILD_MEMORY_BYTES, "VECTOR.BUILD_MEMORY_BYTES"),
    (VECTOR_APPROX_FALLBACK, "VECTOR.APPROX_FALLBACK"),
    (VECTOR_APPROX_DEFAULT, "VECTOR.APPROX_DEFAULT"),
    (XQUERY_STATIC_TYPING, "XQUERY.STATIC_TYPING"),
    (GRAPH_THREADS, "EXECUTOR.GRAPH_THREADS"),
    (GRAPH_MAX_PATH_LENGTH, "GRAPH.MAX_PATH_LENGTH"),
    (GRAPH_MAX_PATHS_PER_PARTITION, "GRAPH.MAX_PATHS_PER_PARTITION"),
    (GRAPH_MAX_SEARCH_STATES, "GRAPH.MAX_SEARCH_STATES"),
    (GRAPH_ON_LIMIT, "GRAPH.ON_LIMIT"),
    (GRAPH_DETERMINISTIC_PATHS, "GRAPH.DETERMINISTIC_PATHS"),
    (SESSION_LANGUAGE, "SESSION.LANGUAGE"),
    (GQL_GRAPH, "GQL.GRAPH"),
    (GRAPH_PARALLEL_MIN_STATES, "GRAPH.PARALLEL_MIN_STATES"),
    (PLUGINS_DIRECTORIES, "PLUGINS.DIRECTORIES"),
    (PLUGINS_PROCESSES, "PLUGINS.PROCESSES"),
    (PLUGINS_CALL_TIMEOUT_MS, "PLUGINS.CALL_TIMEOUT_MS"),
    (PLUGINS_MAX_MESSAGE_BYTES, "PLUGINS.MAX_MESSAGE_BYTES"),
    (PLUGINS_CANCEL_GRACE_MS, "PLUGINS.CANCEL_GRACE_MS"),
    (PLUGINS_MAX_CALL_BYTES, "PLUGINS.MAX_CALL_BYTES"),
    (PLUGINS_MEMORY_BYTES, "PLUGINS.MEMORY_BYTES"),
    (PLUGINS_TRUSTED_KEYS, "PLUGINS.TRUSTED_KEYS"),
    (PLUGINS_REQUIRE_SIGNED, "PLUGINS.REQUIRE_SIGNED"),
    (ARCHIVE_MODE, "ARCHIVE.MODE"),
    (ARCHIVE_TARGET, "ARCHIVE.TARGET"),
    (ARCHIVE_RETENTION_SECONDS, "ARCHIVE.RETENTION_SECONDS"),
    (ARCHIVE_SEGMENT_BYTES, "ARCHIVE.SEGMENT_BYTES"),
    (ARCHIVE_TIMEOUT_MS, "ARCHIVE.TIMEOUT_MS"),
    (ARCHIVE_TIMELINE, "ARCHIVE.TIMELINE"),
    (BACKUP_COMPRESSION, "BACKUP.COMPRESSION"),
    (PLUGINS_HOST, "PLUGINS.HOST"),
    (JOIN_ENUMERATION, "PLANNER.JOIN_ENUMERATION"),
    (DP_BUDGET, "PLANNER.DP_BUDGET"),
    (LINEARIZED_RELATIONS, "PLANNER.LINEARIZED_RELATIONS"),
    (EXECUTOR_WORKERS, "EXECUTOR.WORKERS"),
    (EXECUTOR_DEGREE, "EXECUTOR.DEGREE"),
    (EXECUTOR_MORSEL_ROWS, "EXECUTOR.MORSEL_ROWS"),
    (EXECUTOR_PARALLEL_MIN_ROWS, "EXECUTOR.PARALLEL_MIN_ROWS"),
    (EXECUTOR_KERNELS, "EXECUTOR.KERNELS"),
    (EXECUTOR_RUNTIME_FILTERS, "EXECUTOR.RUNTIME_FILTERS"),
    (RANGE_JOINS, "PLANNER.RANGE_JOINS"),
    (KEEP_SUBQUERY_PLANS, "EXECUTOR.KEEP_SUBQUERY_PLANS"),
    (STREAMED_GROUPING, "PLANNER.STREAMED_GROUPING"),
    (ESTIMATE_MARGIN, "PLANNER.ESTIMATE_MARGIN"),
    (EXECUTOR_DENSE_JOINS, "EXECUTOR.DENSE_JOINS"),
    (escrow::TRANSACTION_ESCROW, "TRANSACTION.ESCROW"),
    (EXECUTOR_POINT_OPERATIONS, "EXECUTOR.POINT_OPERATIONS"),
    (PREDICATE_TRANSFER, "PLANNER.PREDICATE_TRANSFER"),
    (COMPILED_PROCEDURES, "EXECUTOR.COMPILED_PROCEDURES"),
    (DEBUGGER_PAUSE_TIMEOUT_MS, "DEBUGGER.PAUSE_TIMEOUT_MS"),
    (STORAGE_MAX_BYTES, "STORAGE.MAX_BYTES"),
    (DATABASE_READ_ONLY, "DATABASE.READ_ONLY"),
    (STORAGE_STORE, "STORAGE.STORE"),
    (STORAGE_CACHE_BYTES, "STORAGE.CACHE_BYTES"),
    (STORAGE_RETAIN_SECONDS, "STORAGE.RETAIN_SECONDS"),
    (EXECUTOR_SPREAD_MEMBERS, "EXECUTOR.SPREAD_MEMBERS"),
    (EXECUTOR_SPREAD_WORKERS, "EXECUTOR.SPREAD_WORKERS"),
    (EXECUTOR_SPREAD_MORSEL_COST, "EXECUTOR.SPREAD_MORSEL_COST"),
    (DATABASE_HOLD, "DATABASE.HOLD"),
    (DATABASE_HOLD_MESSAGE, "DATABASE.HOLD_MESSAGE"),
    (BACKUP_TARGETS, "BACKUP.TARGETS"),
    (MEMORY_LIMIT_BYTES, "MEMORY.LIMIT_BYTES"),
    (STATEMENT_LOG_RETAIN_DAYS, "STATEMENT_LOG.RETAIN_DAYS"),
    (STATEMENT_LOG_RETAIN_BYTES, "STATEMENT_LOG.RETAIN_BYTES"),
    (USERS_PINNED, "USERS.PINNED"),
    (STORAGE_FENCE_CHECK_MS, "STORAGE.FENCE_CHECK_MS"),
    (STORAGE_JOURNAL, "STORAGE.JOURNAL"),
    (STORAGE_JOURNAL_FLUSH_MS, "STORAGE.JOURNAL_FLUSH_MS"),
    (STORAGE_JOURNAL_BYTES, "STORAGE.JOURNAL_BYTES"),
    (CHECKPOINT_AFTER_MS, "CHECKPOINT.AFTER_MS"),
];

/// Verifies: [DESIGN] RULES.md D36. Each built-in key is its setting's
/// place, and each default is of its kind.
#[test]
fn builtin_keys_are_their_settings() {
    let s = Settings::default();
    assert_eq!(s.list(&Own::default()).len(), BUILTIN.len());
    for (key, name) in BUILTIN {
        assert_eq!(s.key(name), Some(key), "{name}");
        let d = s.definition(key).unwrap();
        assert_eq!(accepted(&d.name, &d.kind, &d.default).ok().map(|v| v.to_literal()), Some(d.default.to_literal()), "{name}");
    }
}

/// Verifies: [DESIGN] RULES.md D36, D42. A text setting takes text up to
/// its length, its ends trimmed, an empty one too. It takes no longer text
/// and no number.
#[test]
fn text_is_taken_up_to_its_length() {
    let shown = |r: Result<Value>| r.ok().map(|v| v.to_literal());
    let path = Kind::Text { max: 4 };
    assert_eq!(shown(accepted("X", &path, &text(" a/b "))), Some("'a/b'".to_owned()));
    assert_eq!(shown(accepted("X", &path, &text(""))), Some("''".to_owned()), "empty");
    assert!(accepted("X", &path, &text("a/b/c")).is_err(), "too long");
    assert!(accepted("X", &path, &whole(1)).is_err(), "not text");
}

/// Verifies: [EXTENSION] RULES.md D41 [ISO/IEC 9075:1992 §5.2 SR10, SR13,
/// SR14]. A list of columns takes names by commas. A regular one is upper
/// case, and a delimited one as written with its doubled quotes made one.
/// Each is written back delimited only if it must be, and none is empty.
/// It takes no more than its most, no empty name, no quote not closed.
#[test]
fn columns_are_taken_as_identifiers() {
    let shown = |r: Result<Value>| r.ok().map(|v| v.to_literal());
    let two = Kind::Columns { most: 2 };
    assert_eq!(shown(accepted("X", &two, &text(" a ,  \"b\"\"c\" "))), Some("'A, \"b\"\"c\"'".to_owned()));
    assert_eq!(shown(accepted("X", &two, &text("\"B_1\", x"))), Some("'B_1, X'".to_owned()), "delimited only if it must be");
    assert_eq!(shown(accepted("X", &two, &text("  "))), Some("''".to_owned()), "none");
    for refused in ["a, b, c", "a,", ",a", "a,,b", "\"a", "\"a\" b", "\"\""] {
        assert!(accepted("X", &two, &text(refused)).is_err(), "{refused}");
    }
    assert!(accepted("X", &two, &whole(1)).is_err(), "not text");
}

/// Verifies: [DESIGN] RULES.md D36, D2757. A value of words is some of its
/// words, by commas, in the order given, each upper case whatever case it
/// is given in, and joined without spaces. One that names none, a word not
/// of its own, a word twice or an empty word is refused, as is one that
/// is not text. It is told as its words.
#[test]
fn a_value_of_words_is_some_of_them_in_order() {
    let three = Kind::Words(&["A1", "B2", "C3"]);
    let taken = |given: &str| accepted("X", &three, &text(given)).ok().map(|v| v.to_literal());
    assert_eq!(taken(" c3 , A1"), Some("'C3,A1'".to_owned()));
    assert_eq!(taken("b2"), Some("'B2'".to_owned()));
    for refused in ["", " ", "A1,A1", "A1,,B2", "A1,", "D4", "A1 B2"] {
        assert!(accepted("X", &three, &text(refused)).is_err(), "{refused:?}");
    }
    assert!(accepted("X", &three, &whole(1)).is_err(), "not text");
    assert_eq!(three.described(), "SOME OF A1, B2, C3, BY COMMAS");
}

/// Verifies: [DESIGN] RULES.md D36, D3708. A value of a word or a whole
/// number is one of its words, upper case whatever case it is given in,
/// or a number in its range, given as a number or as decimal digits, and
/// kept as a number. A word not its own, a number past its range, a
/// fraction or other text is refused. It is told as both.
#[test]
fn a_value_of_a_word_or_a_number_is_either() {
    let limit = Kind::WordOrInteger { words: &["HARD", "KEEP"], min: 10, max: 100 };
    let taken = |v: Value| accepted("X", &limit, &v).ok().map(|v| v.to_literal());
    assert_eq!(taken(text(" keep ")), Some("'KEEP'".to_owned()));
    assert_eq!(taken(whole(10)), Some("10".to_owned()));
    assert_eq!(taken(text(" 100 ")), Some("100".to_owned()), "digits kept as a number");
    for refused in [text("SOFT"), text("9"), whole(101), Value::Exact(Decimal::new(155, 1)), text("1e2"), text("")] {
        assert!(accepted("X", &limit, &refused).is_err(), "{refused}");
    }
    assert_eq!(limit.described(), "ONE OF HARD, KEEP, OR AN INTEGER FROM 10 TO 100");
}

/// Verifies: [DESIGN] RULES.md D36. A value is taken only of its setting's
/// kind and range, a whole number as one, a number of either kind, a word
/// in any case. A value set before its setting is declared is its value
/// once it is. A session sets only a setting of its own.
#[test]
fn values_are_taken_of_their_kind() {
    let range = Kind::Integer { min: 1, max: 10 };
    let shown = |r: Result<Value>| r.ok().map(|v| v.to_literal());
    assert_eq!(shown(accepted("X", &range, &Value::Exact(Decimal::new(500, 2)))), Some("5".to_owned()));
    for refused in [Value::Exact(Decimal::new(55, 1)), whole(11), whole(0), text("5")] {
        assert!(accepted("X", &range, &refused).is_err(), "{refused}");
    }
    let number = Kind::Number { min: 0.0_f64, max: 1.0_f64 };
    assert_eq!(shown(accepted("X", &number, &Value::Exact(Decimal::new(5_i128, 1_u32)))), Some(Value::Approx(0.5).to_literal()));
    assert!(accepted("X", &number, &Value::Approx(f64::NAN)).is_err());
    assert_eq!(shown(accepted("X", &Kind::Choice(SWITCHES), &text(" on "))), Some("'ON'".to_owned()));
    assert!(accepted("X", &Kind::Choice(SWITCHES), &text("SOMETIMES")).is_err());

    let mut s = Settings::default();
    s.set("plugin.depth", Some(&whole(3))).unwrap();
    let declared = Definition {
        name: "Plugin.Depth".into(),
        kind: range,
        default: whole(1),
        per_session: false,
        node: false,
        effect: Effect::Statement,
        doc: String::new(),
        seen_by: SeenBy::Everyone,
    };
    let key = s.declare(declared.clone()).unwrap();
    assert_eq!((s.integer(key), s.effective(key, &Own::default()).1), (3, Source::Database));
    assert!(s.declare(declared).is_err(), "twice");
    s.set("PLUGIN.DEPTH", None).unwrap();
    assert_eq!((s.integer(key), s.effective(key, &Own::default()).1), (1, Source::Default));

    let mut own = Own::default();
    own.set(&s, "locks.wait", Some(&text("on"))).unwrap();
    assert_eq!(lock_wait(s.effective(LOCKS_WAIT, &own).0), LockWait::Wait);
    assert!(own.set(&s, "PLUGIN.DEPTH", Some(&whole(2))).is_err(), "the database's");
    assert!(own.set(&s, "NO.SUCH", None).is_err());
    own.set(&s, "LOCKS.WAIT", None).unwrap();
    assert_eq!(s.effective(LOCKS_WAIT, &own).1, Source::Default);
}
