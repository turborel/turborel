//! \[EXTENSION\] `turboreld --dir PATH --discard-journal ID` (RULES.md
//! D3594). A database on STORAGE.STORE whose newest manifest names a
//! journal this machine has not is refused with SQLSTATE TBS02, rather
//! than opened without the commits the journal acknowledged. This gives
//! that journal up by its id. The database opens as the manifest holds
//! it, tells `journal_discarded`, and is closed. Nothing else gives a
//! journal up, and a journal of another id is not given up by it.

use std::io::Write;

use crate::{Config, Store, within_begun};

/// The word of the command.
pub const DISCARD_JOURNAL: &str = "--discard-journal";

/// The id of the journal the words `rest` after `--discard-journal` give
/// up.
///
/// # Errors
///
/// What is wrong with them, for the operator.
pub fn parse_discard(rest: &[String]) -> Result<String, String> {
    match rest {
        [id] if !id.trim().is_empty() => Ok(id.trim().to_owned()),
        [] => Err(format!("{DISCARD_JOURNAL} needs the id of the journal it gives up")),
        [_, extra, ..] => Err(format!("{DISCARD_JOURNAL} takes one id, not {extra}")),
        [_] => Err(format!("{DISCARD_JOURNAL} needs the id of the journal it gives up")),
    }
}

/// Gives up the journal `id` of `config`'s database as it opens, telling
/// `out` what was done.
///
/// # Errors
///
/// What failed, for the operator. The database may not be kept in a
/// directory, or be held by a server, or its store refuse it.
pub fn run_discard(config: &Config, id: &str, out: &mut dyn Write) -> Result<(), String> {
    if config.store == Store::Memory {
        return Err(format!("{DISCARD_JOURNAL} works on a database kept in a directory: name it with --dir"));
    }
    within_begun(config, (None, Some(id)), |_, _| Ok(()))?;
    writeln!(out, "the journal {id} is given up: the database opened as its newest manifest holds it")
        .map_err(|e| format!("cannot write: {e}"))
}
