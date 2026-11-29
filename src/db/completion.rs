//! How a statement that executed successfully completed.

use crate::error::SqlState;

/// [X3.135-1986 §7.3 GR3a] The SQLCODE of a statement that found no data.
pub const SQLCODE_NO_DATA: i32 = 100;

/// How a statement that executed successfully completed. It is SQLCODE 0,
/// or 100 when there was no data [X3.135-1986 §7.3 GR3a], or, as SQL-92
/// adds, a warning.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Completion {
    /// SQLCODE 0.
    #[default]
    Success,
    /// SQLCODE 100. No row was found to fetch, select, insert, update or
    /// delete.
    NoData,
    /// \[EXTENSION\] [ISO/IEC 9075:1992 §22.1, §22.2] A completion
    /// condition with this SQLSTATE. One of class 01, warning, has SQLCODE
    /// 0, as Table 24 gives no other to a completion that is not "no data".
    /// One of class 02 other than 02000, which only SIGNAL raises [ISO/IEC
    /// 9075-4:2006 draft §17.3 GR6a iii], has SQLCODE 100, as no data has.
    Warning(SqlState),
}

impl Completion {
    /// The SQLCODE value [X3.135-1986 §7.3 GR3a].
    pub fn sqlcode(self) -> i32 {
        match self {
            Completion::Warning(state) => {
                if state.class() == SqlState::NO_DATA.class() {
                    SQLCODE_NO_DATA
                } else {
                    0
                }
            }
            Completion::Success => 0,
            Completion::NoData => SQLCODE_NO_DATA,
        }
    }

    /// [ISO/IEC 9075:1992 §3.3.4.1] This completion with `warning`, if one
    /// was raised, where it would be successful. A statement that found no
    /// data, or warned already, is left so, because it is
    /// implementation-dependent whether more than one condition is made
    /// available.
    #[must_use]
    pub fn warned(self, warning: Option<SqlState>) -> Completion {
        match self {
            Completion::Success => warning.map_or(Completion::Success, Completion::Warning),
            Completion::NoData | Completion::Warning(_) => self,
        }
    }

    /// \[EXTENSION\] The SQLSTATE value [ISO/IEC 9075:1992 §22.1].
    pub fn sqlstate(self) -> SqlState {
        match self {
            Completion::Success => SqlState::SUCCESSFUL_COMPLETION,
            Completion::NoData => SqlState::NO_DATA,
            Completion::Warning(state) => state,
        }
    }
}
