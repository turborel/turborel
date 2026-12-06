//! The bytes the values of the settings that size memory say.

use crate::value::Value;

/// The bytes a value of MEMORY.BUDGET_BYTES says.
pub fn budget_bytes(value: &Value) -> usize {
    bytes(value, crate::memory::DEFAULT_BUDGET)
}

/// The bytes a value of STORAGE.POOL_BYTES says.
pub fn pool_bytes(value: &Value) -> usize {
    bytes(value, crate::db::POOL_BYTES)
}

/// The bytes a value of MEMORY.WORK_BYTES says.
pub fn work_bytes(value: &Value) -> usize {
    bytes(value, crate::spill::DEFAULT_WORK_MEMORY)
}

/// \[DESIGN\] (RULES.md D298) The bytes held in memory by what holds rows
/// apart from a query's operators, of a value of MEMORY.WORK_BYTES. A
/// cursor's read ahead and a change's chosen rows are such holders. They
/// hold at most `WORK_FLOOR`, because they take no grant.
pub fn held_bytes(value: &Value) -> usize {
    work_bytes(value).min(crate::spill::WORK_FLOOR)
}

/// The bytes a value of SPILL.BATCH_BYTES says.
pub fn batch_bytes(value: &Value) -> usize {
    bytes(value, crate::spill::DEFAULT_SPILL_BATCH)
}

/// The bytes a whole number `value` says, or `default` if it is not one.
fn bytes(value: &Value, default: usize) -> usize {
    match value {
        Value::Exact(d) => usize::try_from(d.units).unwrap_or(usize::MAX),
        Value::Approx(_)
        | Value::DecFloat(_)
        | Value::Char(_)
        | Value::Null
        | Value::Binary(_)
        | Value::Lob(_)
        | Value::Bool(_)
        | Value::Datetime(_)
        | Value::Interval(_)
        | Value::Array(_)
        | Value::Multiset(_)
        | Value::Structured(_)
        | Value::Reference(_)
        | Value::Row(_)
        | Value::Json(_)
        | Value::Extension(_)
        | Value::Xml(_) => default,
    }
}
