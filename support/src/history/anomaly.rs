//! \[TOOL\] The anomalies a history can show, and how one is reported
//! (RULES.md D1885). The classes are the phenomena of Adya's thesis §3.2,
//! and those that show a store lost or made up data. A cycle is reported
//! edge by edge, each edge naming its key and the versions that make it,
//! so a reader can follow it without the history.

use std::fmt;

use super::{Key, Level, Value};

/// A class of anomaly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    /// A cycle of write-write edges alone, a dirty write (Adya §3.2.1).
    G0,
    /// A committed transaction read a version an aborted one wrote
    /// (Adya §3.2.2).
    G1a,
    /// A committed transaction read a version its writer wrote over in
    /// the same transaction (Adya §3.2.2).
    G1b,
    /// A cycle of write-write and write-read edges, one write-read at
    /// least (Adya §3.2.2).
    G1c,
    /// A cycle with exactly one read-write edge (Adya §4.1.3).
    GSingle,
    /// A cycle with read-write edges, two at least (Adya §3.2.3).
    G2,
    /// A read saw a value no transaction wrote there, or an amount not the
    /// one written with it.
    Garbage,
    /// A list held an element twice.
    Duplicate,
    /// Two reads of a list neither of which is a prefix of the other, so
    /// no order of its versions explains both.
    Incompatible,
    /// An audit of a bank read a total other than the bank's.
    Total,
}

impl Class {
    /// The name the class is reported by.
    pub fn name(self) -> &'static str {
        match self {
            Class::G0 => "G0",
            Class::G1a => "G1a",
            Class::G1b => "G1b",
            Class::G1c => "G1c",
            Class::GSingle => "G-single",
            Class::G2 => "G2",
            Class::Garbage => "garbage read",
            Class::Duplicate => "duplicate element",
            Class::Incompatible => "incompatible orders",
            Class::Total => "bank total",
        }
    }

    /// Whether the class is a cycle of the graph.
    pub fn cyclic(self) -> bool {
        match self {
            Class::G0 | Class::G1c | Class::GSingle | Class::G2 => true,
            Class::G1a | Class::G1b | Class::Garbage | Class::Duplicate | Class::Incompatible | Class::Total => false,
        }
    }
}

/// The kind of a dependency (Adya §3.1.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// The later wrote the version after the earlier's.
    WriteWrite,
    /// The later read the earlier's version.
    WriteRead,
    /// The later wrote a version after the one the earlier read, an
    /// anti-dependency.
    ReadWrite,
}

impl Kind {
    /// The kind's short name.
    pub fn short(self) -> &'static str {
        match self {
            Kind::WriteWrite => "ww",
            Kind::WriteRead => "wr",
            Kind::ReadWrite => "rw",
        }
    }
}

/// One edge of a cycle, or the read of a non-cyclic anomaly, between two
/// transactions named by their numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edge {
    /// The transaction it leaves.
    pub from: u64,
    /// The transaction it reaches.
    pub to: u64,
    /// Its kind.
    pub kind: Kind,
    /// The key it is of.
    pub key: Key,
    /// The version `from` wrote or read, none for the key's first.
    pub before: Option<Value>,
    /// The version `to` wrote or read.
    pub after: Option<Value>,
}

/// One anomaly found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anomaly {
    /// Its class.
    pub class: Class,
    /// The level whose guarantee it breaks, of the transaction that read,
    /// for a class not a cycle. A cycle's levels are its edges' readers'.
    pub level: Level,
    /// The cycle in order, its last edge reaching its first's start; or
    /// the one read of a non-cyclic anomaly, if it has one.
    pub edges: Vec<Edge>,
    /// The transactions named, each with its session and level.
    pub txns: Vec<(u64, u64, Level)>,
    /// What it is, in words, beyond its edges.
    pub note: String,
}

/// A version in words.
fn version(v: Option<Value>) -> String {
    v.map_or_else(|| "its first version".to_owned(), |v| v.to_string())
}

impl fmt::Display for Edge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (from, to, key) = (self.from, self.to, self.key);
        let (before, after) = (version(self.before), version(self.after));
        match self.kind {
            Kind::WriteWrite => {
                write!(f, "T{from} -ww-> T{to}: T{from} wrote key {key} as {before}, and T{to} wrote a later version {after}")
            }
            Kind::WriteRead => write!(f, "T{from} -wr-> T{to}: T{from} wrote key {key} as {after}, which T{to} read"),
            Kind::ReadWrite => {
                write!(f, "T{from} -rw-> T{to}: T{from} read key {key} at {before}, and T{to} wrote a later version {after}")
            }
        }
    }
}

impl fmt::Display for Anomaly {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let shape = if self.class.cyclic() { format!(", a cycle of {} edges", self.edges.len()) } else { String::new() };
        writeln!(f, "{}{shape}: {}", self.class.name(), self.note)?;
        for (id, session, level) in &self.txns {
            writeln!(f, "  T{id}: session {session}, {}", level.sql())?;
        }
        for edge in &self.edges {
            writeln!(f, "  {edge}")?;
        }
        Ok(())
    }
}
