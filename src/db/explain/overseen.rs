//! \[DESIGN\] EXPLAIN by a monitor (RULES.md D2483). A user granted the role
//! MONITOR the owner created sees how any statement is planned, as a plan
//! shows no row. One that holds the privileges binding needs sees the plan
//! any user sees. One that does not sees it bound as if it held them, each
//! literal of it shown as `?`.
//!
//! Its binding goes through every privilege check as it is, against a copy
//! of the definitions in which the owner of each schema is a role granted
//! to PUBLIC, and the monitor's own identifier a role. Its enabled
//! authorization identifiers then take in each schema's owner [ISO/IEC
//! 9075-2:2023 §4.42.4], so it holds every privilege an owner holds. The
//! copy serves that one binding and is dropped with it.
//!
//! A literal is taken out because the plan shows what the monitor could
//! not read otherwise. That is a view's query, a column's default, a
//! generated column's expression and a constraint's condition, all of
//! which carry values. Names of tables, columns and indexes stay, as a
//! monitor reads every session's statement text anyway (D520). A number
//! that follows an equals sign with no space, as in `rows=12` or
//! `cost=3.5`, is the planner's estimate, not a literal, and stays.

use std::collections::BTreeSet;
use std::sync::Arc;

use super::analyzed;
use crate::catalog::{RoleAuthorization, owner_of};
use crate::db::{Session, State};
use crate::error::{Code, Result};
use crate::params::Params;
use crate::system::{SYSTEM_GRANTOR, may_monitor};

/// What a literal is shown as.
const HIDDEN: char = '?';
/// [ISO/IEC 9075:1992 §5.1] `<quote>`, which a character string literal is
/// delimited by.
const QUOTE: char = '\'';
/// [ISO/IEC 9075:1992 §5.1] `<double quote>`, which a delimited
/// identifier is delimited by.
const DOUBLE_QUOTE: char = '"';
/// What an estimate's number follows, as `rows=` does.
const ESTIMATE: char = '=';
/// What a digit goes on, beside a letter or digit, as part of no literal:
/// a name's underscore, a column's place, a name's period and an estimate.
const GOES_ON: [char; 4] = ['_', '#', '.', ESTIMATE];

impl Session {
    /// \[EXTENSION\] The text EXPLAIN gives of `sql`, a query or a data
    /// change, with `params` (RULES.md D980, D2483). Of a monitor that
    /// lacks a privilege binding needs, it is bound as if it held them, and
    /// each literal is hidden.
    ///
    /// # Errors
    ///
    /// Any error of parsing or binding it. A privilege's of a user that
    /// may not monitor.
    pub(super) fn explained_text(&self, st: &Arc<State>, sql: &str, params: &Params) -> Result<String> {
        let change = analyzed::changes(sql)?;
        let plan = |at: &Arc<State>| if change { self.unrun_change(at, sql, params) } else { self.planned(at, sql, params) };
        let shown = plan(st);
        let refused = shown.as_ref().is_err_and(|e| e.code == Code::Privilege);
        if !refused || !may_monitor(st, &self.auth()) {
            return shown;
        }
        let widened = widened(st, &self.auth());
        plan(&widened).map(|text| redacted(&text))
    }
}

/// \[DESIGN\] A copy of `st` in which `auth` holds every privilege the
/// owner of each schema holds, as the module says.
fn widened(st: &State, auth: &str) -> Arc<State> {
    let owners: BTreeSet<String> = st.catalog.schemas().into_iter().map(|s| owner_of(&*st.catalog, s).to_owned()).collect();
    let mut roles = st.catalog.roles().clone();
    if !roles.is_role(auth) {
        roles.names.push(auth.to_owned());
    }
    for owner in owners {
        let granted = RoleAuthorization { role: owner, grantor: SYSTEM_GRANTOR.to_owned(), grantee: None, grantable: false };
        roles.authorizations.push(granted);
    }
    let mut catalog = st.catalog.duplicate();
    catalog.set_roles(roles);
    Arc::new(State { catalog: Arc::from(catalog), ..st.clone() })
}

/// `text`, a plan, with each literal shown as `?`. A character string, a
/// binary string, a date or an interval is one by its quotes, and a
/// number by its digits where no name, a column's place (`#2`) or an
/// estimate is written. A delimited identifier is copied as it is.
fn redacted(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut last = None;
    while let Some(c) = chars.next() {
        if c == QUOTE {
            past_quoted(&mut chars, QUOTE, None);
            out.push(HIDDEN);
        } else if c == DOUBLE_QUOTE {
            out.push(c);
            past_quoted(&mut chars, DOUBLE_QUOTE, Some(&mut out));
        } else if c.is_ascii_digit() && begins_number(last) {
            while chars.next_if(|n| n.is_ascii_alphanumeric() || *n == '.').is_some() {}
            out.push(HIDDEN);
        } else {
            out.push(c);
        }
        last = Some(c);
    }
    out
}

/// Takes the characters of `chars` up to the `quote` that closes what it
/// opened, a doubled one going on, each copied to `copied` if given.
fn past_quoted(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, quote: char, mut copied: Option<&mut String>) {
    while let Some(c) = chars.next() {
        let doubled = if c == quote { chars.next_if_eq(&quote).is_some() } else { false };
        if let Some(out) = copied.as_deref_mut() {
            out.push(c);
            if doubled {
                out.push(quote);
            }
        }
        if c == quote && !doubled {
            return;
        }
    }
}

/// Whether a digit after `last` begins a number. It does unless it goes on
/// a name or a column's place, or follows an estimate's equals sign.
fn begins_number(last: Option<char>) -> bool {
    last.is_none_or(|l| !(l.is_alphanumeric() || GOES_ON.contains(&l)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D2483. Each literal of a plan is shown
    /// as `?`: a character string with a doubled quote, a typed date, a
    /// number with a fraction, an exponent and a sign. A name with digits,
    /// a column's place, a rule's count, an estimate and a delimited
    /// identifier holding a quote and digits stay as they are.
    #[test]
    fn each_literal_is_hidden_and_names_and_estimates_stay() {
        let plan = "Filter T1.NAME = 'it''s' AND T1.D < DATE '2020-01-02' AND T1.X > -1.5E3\n  \
                    IndexScan S.T1 using \"I'2\" [btree]: #2 = 7  (est. rows=12, cost=3.5)\n-- rules: merge_filters x2\n";
        let shown = "Filter T1.NAME = ? AND T1.D < DATE ? AND T1.X > -?\n  \
                     IndexScan S.T1 using \"I'2\" [btree]: #2 = ?  (est. rows=12, cost=3.5)\n-- rules: merge_filters x2\n";
        assert_eq!(redacted(plan), shown);
    }

    /// Verifies: [DESIGN] RULES.md D2483. A number at the start of the
    /// text, or right after a parenthesis or a comma, is a literal; one
    /// after a name's period is part of it.
    #[test]
    fn a_number_begins_where_no_name_goes_on() {
        assert_eq!(redacted("1, (2), A.3"), "?, (?), A.3");
        assert!(begins_number(None));
        assert!(!begins_number(Some(ESTIMATE)));
    }
}
