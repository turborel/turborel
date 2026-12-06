//! The lines of the events of the limits a server follows, its memory's
//! and its open files'.

use turborel::diagnostics::OpenFilesLimit;

use super::{Json, counts};

/// The logins refused for memory, the bytes charged and the budget (RULES.md D3910).
pub(super) fn over_memory(json: &mut Json, [refused, charged, budget]: [u64; 3]) {
    counts(json, "connections_over_memory", &[("refused", refused), ("charged", charged), ("budget", budget)]);
}

/// \[DESIGN\] The memory limit the budgets follow, `limit` and where it is
/// read from, null for none, the budget, pool, work area and system's
/// cache sized of it, and why it could not be read, if it could not
/// (RULES.md D2963, D3701).
pub(super) fn memory_limit(json: &mut Json, (limit, source): (Option<u64>, &str), sized: [u64; 4], refused: Option<&str>) {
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
pub(super) fn open_files(json: &mut Json, limit: &OpenFilesLimit) {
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
