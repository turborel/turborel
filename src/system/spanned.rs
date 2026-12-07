//! \[EXTENSION\] What a range's database shows of the transactions over
//! ranges it takes part in (RULES.md D4253, D4254). RANGES.TXNS shows the
//! records the range keeps for them, a row for each branch prepared here,
//! each decision kept here as their anchor and each branch refused here.
//! INFORMATION_SCHEMA.CLUSTER_TRANSACTIONS shows each transaction in
//! flight here and each recently decided, with its anchor, which
//! coordinates it, its ranges, how it stands, and when it prepared and
//! was decided (`txn/branches/shown.rs`).
//!
//! A database is given them as it is given its ranges
//! (`Database::set_ranger`), as a database of one range has none of these
//! transactions. They are shown as the cluster's views are (RULES.md
//! D3553), to the database's owner and a holder of REPLICATION_ADMIN, a
//! user granted MONITOR and a holder of OPERATOR, and to no one else, who
//! sees no row. Neither can be written, as no system table can.

use super::{Seen, SystemTable, count, counted, text, text_column};
use crate::catalog::ColumnDesc;
use crate::error::Result;
use crate::span::clock::{CLOCK_EPOCH, COUNT_MICROS, RANGE_BITS};
use crate::storage::Row;
use crate::txn::branches::shown::{TxnShown, TxnState};
use crate::value::datetime::{Moment, utc_of_unix};
use crate::value::{Binary, DataType, Datetime, Value};

/// \[EXTENSION\] The schema of the ranges' own tables.
pub const RANGES_SCHEMA: &str = "RANGES";
/// \[EXTENSION\] The length of a transaction's name, its anchor range and
/// the anchor's clock reading (RULES.md D3773).
const NAME_LENGTH: u32 = 16;
/// \[DESIGN\] The longest list of ranges shown, as CLUSTER_NODES shows one.
const RANGES_LENGTH: u32 = 4096;
/// \[DESIGN\] The longest state, `ROLLED BACK`.
const STATE_LENGTH: u32 = 11;
/// \[DESIGN\] The longest role, `ANCHOR` and `BRANCH`.
const ROLE_LENGTH: u32 = 6;
/// The digits of the seconds' fraction of a time shown.
const PRECISION: u8 = 6;

/// The tables, for a database given its ranges.
pub(crate) fn tables() -> [Box<dyn SystemTable>; 2] {
    [Box::new(RangesTxns), Box::new(ClusterTransactions)]
}

/// Whether the statement's user sees the rows, as the module says.
fn sees(seen: &Seen<'_>) -> bool {
    seen.administers_replication() || seen.may_monitor() || seen.operates()
}

/// The transactions the range shows, none to a user who does not see them.
fn shown(seen: &Seen<'_>) -> Vec<TxnShown> {
    if sees(seen) { seen.state.tx.branches.shown() } else { Vec::new() }
}

/// A column of `length` octets at most.
fn octets(name: &str, length: u32) -> ColumnDesc {
    ColumnDesc { data_type: DataType::VarBinary { length }, ..counted(name, true) }
}

/// A column of times, which may be null.
fn stamp(name: &str) -> ColumnDesc {
    ColumnDesc { data_type: DataType::Timestamp { precision: u32::from(PRECISION), zoned: true }, ..counted(name, false) }
}

/// `n` as a count, or null if none.
fn maybe(n: Option<u64>) -> Value {
    n.map_or(Value::Null, count)
}

/// `ranges` as text, each number apart by a comma.
fn listed(ranges: impl IntoIterator<Item = u64>) -> Value {
    text(&ranges.into_iter().map(|r| r.to_string()).collect::<Vec<_>>().join(","))
}

/// The anchor range a transaction's name begins with, 0 for a name too
/// short to hold one.
pub(crate) fn anchor_of(name: &[u8]) -> u64 {
    name.get(..8).and_then(|b| <[u8; 8]>::try_from(b).ok()).map_or(0, u64::from_be_bytes)
}

/// \[EXTENSION\] The wall clock time a hybrid clock reading `reading` was
/// taken at, in microseconds of the Unix epoch (RULES.md D3779).
pub(crate) fn wall_micros(reading: u64) -> i64 {
    let since = (reading >> RANGE_BITS).saturating_mul(COUNT_MICROS);
    let epoch = u64::try_from(CLOCK_EPOCH.as_micros()).unwrap_or(u64::MAX);
    i64::try_from(epoch.saturating_add(since)).unwrap_or(i64::MAX)
}

/// The time of the hybrid reading `reading`, or null if none.
fn when(reading: Option<u64>) -> Value {
    reading.map_or(Value::Null, |r| {
        Value::Datetime(Datetime {
            moment: Moment::Timestamp,
            utc: utc_of_unix(wall_micros(r)),
            zone: 0,
            zoned: true,
            precision: PRECISION,
        })
    })
}

/// \[EXTENSION\] RANGES.TXNS.
pub(crate) struct RangesTxns;

impl SystemTable for RangesTxns {
    fn schema(&self) -> &'static str {
        RANGES_SCHEMA
    }

    fn name(&self) -> &'static str {
        "TXNS"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        vec![
            octets("TX", NAME_LENGTH),
            text_column(("STATUS", 1), true),
            counted("G", false),
            text_column(("PARTICIPANTS", RANGES_LENGTH), true),
        ]
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        let row = |t: TxnShown| {
            let status = match t.state {
                TxnState::Prepared | TxnState::Committing => "P",
                TxnState::Kept => "C",
                TxnState::Refused => "R",
                TxnState::Active | TxnState::Committed | TxnState::RolledBack => return None,
            };
            let anchor = anchor_of(&t.name);
            Some(vec![Value::Binary(Binary::new(t.name)), text(status), maybe(t.global), listed(std::iter::once(anchor).chain(t.ranges))])
        };
        Ok(shown(seen).into_iter().filter_map(row).collect())
    }
}

/// \[EXTENSION\] INFORMATION_SCHEMA.CLUSTER_TRANSACTIONS.
pub(crate) struct ClusterTransactions;

impl SystemTable for ClusterTransactions {
    fn name(&self) -> &'static str {
        "CLUSTER_TRANSACTIONS"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        vec![
            octets("TRANSACTION_ID", NAME_LENGTH),
            counted("ANCHOR_RANGE", true),
            text_column(("ROLE", ROLE_LENGTH), true),
            text_column(("STATE", STATE_LENGTH), true),
            text_column(("PARTICIPANTS", RANGES_LENGTH), true),
            text_column(("AWAITING", RANGES_LENGTH), false),
            counted("PREPARE_TIME", false),
            stamp("PREPARED_AT"),
            counted("GLOBAL_TIMESTAMP", false),
            stamp("DECIDED_AT"),
            counted("AGE_MS", false),
        ]
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        let row = |t: TxnShown| {
            let anchor = anchor_of(&t.name);
            let awaiting = if t.state == TxnState::Kept { listed(t.awaiting) } else { Value::Null };
            vec![
                Value::Binary(Binary::new(t.name)),
                count(anchor),
                text(if t.anchor { "ANCHOR" } else { "BRANCH" }),
                text(t.state.word()),
                listed(std::iter::once(anchor).chain(t.ranges)),
                awaiting,
                maybe(t.prepared),
                when(t.prepared),
                maybe(t.global),
                when(t.global),
                maybe(t.age_ms),
            ]
        };
        Ok(shown(seen).into_iter().map(row).collect())
    }
}
