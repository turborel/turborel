//! \[EXTENSION\] `turborel range COMMAND` (RULES.md D3618, D3793) hands
//! the keys of a spanning database's ranges off from the command line.
//! Each command runs the statement ALTER RANGE of its kind in a session
//! the connection options open, at any node of the database, which sends
//! it on to the writer of the range giving keys. The session is reached
//! and its user proved as any session of `turborel` is, and its user must
//! be the database's owner or hold OPERATOR. A hand-off refused while a
//! range's bounds lock is held past its wait fails with SQLCODE -911, and
//! is run again by running the command again.

use std::io::Write;

use crate::args::Options;
use crate::run::{Kept, Statements};

/// The usage text of `turborel range`.
pub const RANGE_USAGE: &str = "usage: turborel range [connection options] COMMAND

  bound RANGE            give RANGE, never given bounds, every key
  split RANGE TARGET TABLE VALUE...
                         give the keys of RANGE from the key of TABLE's row
                         whose primary key holds the VALUEs up to TARGET, a
                         range made new
  merge RANGE TARGET     give every key of RANGE to TARGET, the range next
                         to it or one made new
  move RANGE TABLE VALUE...
                         move the boundary of RANGE nearer that key to it

Each RANGE and TARGET is a whole number from 1. TABLE names a table, and
each VALUE is an SQL literal of its primary key's columns in order, as
100 or 'm'. The command runs the statement ALTER RANGE of its kind, which
the Statement Reference tells, on the node the connection options name,
which may be any node of the database. The connection options are
turborel's: turborel --help tells them. The program exits with 0 if the
command succeeded and 1 if it failed.";

/// The key of a table's row, as `TABLE VALUE...` names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    /// The table's name.
    pub table: String,
    /// SQL literals of its primary key's columns, in order.
    pub values: Vec<String>,
}

/// A command of `turborel range`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Move {
    /// `bound RANGE`.
    Bound(u64),
    /// `split RANGE TARGET TABLE VALUE...`.
    Split(u64, u64, Key),
    /// `merge RANGE TARGET`.
    Merge(u64, u64),
    /// `move RANGE TABLE VALUE...`.
    Boundary(u64, Key),
}

/// A command of `turborel range`, with the connection that runs it.
#[derive(Debug, Clone)]
pub struct Invocation {
    /// The connection's options.
    pub options: Options,
    /// The command.
    pub command: Move,
}

/// The range `text` names, a whole number from 1.
fn range(text: Option<&String>) -> Result<u64, String> {
    let text = text.ok_or("a range's number is needed: turborel range --help tells the commands")?;
    text.parse().ok().filter(|&n| n > 0).ok_or_else(|| format!("{text} is no range: a range is a whole number from 1"))
}

/// The key `words` name after the command `name`, a table and at least
/// one value.
fn key(name: &str, words: &[String]) -> Result<Key, String> {
    let (table, values) = words.split_first().ok_or_else(|| format!("{name} needs a table and its key's values"))?;
    if values.is_empty() {
        return Err(format!("{name} needs a value of {table}'s primary key"));
    }
    Ok(Key { table: table.clone(), values: values.to_vec() })
}

impl Invocation {
    /// The command `words` name, in the connection `options` open.
    ///
    /// # Errors
    ///
    /// The words name no command, or not as it is written.
    pub fn new(options: Options, words: &[String]) -> Result<Invocation, String> {
        let (name, args) = words.split_first().map_or(("", &[][..]), |(name, args)| (name.as_str(), args));
        let at = |n: usize| args.get(n);
        let fixed = |wanted: usize| {
            if args.len() == wanted { Ok(()) } else { Err(format!("{name} takes {wanted} words after it, not {}", args.len())) }
        };
        let command = match name {
            "bound" => fixed(1).and_then(|()| range(at(0)).map(Move::Bound))?,
            "merge" => fixed(2).and_then(|()| Ok(Move::Merge(range(at(0))?, range(at(1))?)))?,
            "split" => Move::Split(range(at(0))?, range(at(1))?, key(name, args.get(2..).unwrap_or_default())?),
            "move" => Move::Boundary(range(at(0))?, key(name, args.get(1..).unwrap_or_default())?),
            other => return Err(format!("{other} is no command of turborel range: turborel range --help tells them")),
        };
        Ok(Invocation { options, command })
    }
}

impl Key {
    /// The key as a `<range key>` writes it.
    fn written(&self) -> String {
        format!("{} ({})", self.table, self.values.join(", "))
    }
}

impl Move {
    /// The statement the command runs.
    pub fn statement(&self) -> String {
        match self {
            Move::Bound(range) => format!("ALTER RANGE {range} BOUND"),
            Move::Split(range, target, key) => format!("ALTER RANGE {range} SPLIT AT {} INTO RANGE {target}", key.written()),
            Move::Merge(range, target) => format!("ALTER RANGE {range} MERGE INTO RANGE {target}"),
            Move::Boundary(range, key) => format!("ALTER RANGE {range} MOVE BOUNDARY TO {}", key.written()),
        }
    }

    /// What the command did, said once it succeeded.
    pub fn said(&self) -> String {
        match self {
            Move::Bound(range) => format!("Range {range} holds every key."),
            Move::Split(range, target, key) => format!("Range {range} gave its keys from {} to range {target}.", key.written()),
            Move::Merge(range, target) => format!("Range {range} gave every key to range {target}."),
            Move::Boundary(range, key) => format!("The boundary of range {range} is at {}.", key.written()),
        }
    }
}

/// \[EXTENSION\] Runs `command` over `connection`, writing to `out` what
/// it did.
///
/// # Errors
///
/// The statement's failure, as the server tells it, or `out`'s.
pub fn run<S: Statements + ?Sized>(connection: &mut S, command: &Move, out: &mut dyn Write) -> Result<(), String> {
    connection.set_autocommit(true);
    connection.query_into(&command.statement(), &mut Kept::default()).map_err(|f| f.to_string())?;
    writeln!(out, "{}", command.said()).map_err(|e| e.to_string())
}
