//! \[DESIGN\] A compiled program's searched UPDATE or DELETE of one row by
//! its key, its plan kept a point read, written straight on its table
//! (RULES.md D841).
//!
//! It writes as `update_rows` and `delete_rows` write, by the same row
//! lock, conflict wait and recheck (`State::rewrite_row`). Its candidate
//! row is made as theirs is, with its casts and generated columns. What
//! they note of each row for the end of the statement is left out. No
//! trigger may read it. No delta table reads it but the one its caller
//! makes of the row it returns. The constraints its end checks are those of
//! the row it wrote alone (`integrity/straight.rs`).
//!
//! A change whose increments may be reserved (RULES.md D452) reserves them
//! where it is and writes nothing (D942). One whose reservation is not
//! taken, or whose plan is not a point read as this execution runs it, is
//! handed back to the general path. An INSERT of the rows of a query is
//! written as `insert_rows` writes them, a batch at a time where it may.
//! Its end checks the constraints of those rows alone, each as it is held
//! (RULES.md D901).

use super::{ObjectRows, Written};
use crate::catalog::{ColumnDefault, QualifiedName};
use crate::db::assignment::{candidate, candidate_of};
use crate::db::escrow::{deltas, reserving};
use crate::db::integrity::Straight;
use crate::db::prepared::Keeping;
use crate::db::routines::Hosted;
use crate::db::{Session, StatementContext};
use crate::error::Result;
use crate::exec::{PointRead, Slots};
use crate::logical::LogicalPlan;
use crate::params::Params;
use crate::storage::{COLUMN_BITS, Row, RowId};
use crate::txn::Again;
use crate::txn::writing::{Columns, Writing};

/// What a point change did.
pub(in crate::db) enum Pointed {
    /// It found no row [X3.135-1986 §7.3 GR3a iv].
    Unfound,
    /// It wrote the row it found, as it was before and as it is now, which
    /// is none for a row deleted. It is nothing if another transaction
    /// deleted the row first.
    Wrote(Option<(Row, Option<Row>)>),
}

/// \[DESIGN\] (RULES.md D917) What an UPDATE's write needs of its table,
/// found before its row is read, and the columns it reads of that row if
/// it is written as a patch.
struct Ahead<'s> {
    /// What its write needs of its table.
    writing: Writing<'s>,
    /// The columns it reads of its row if it is written as a patch. These
    /// are those its SET values read, those it sets, those its table's
    /// index keys read and those its caller reads of the row written.
    columns: Option<Columns>,
}

/// What the UPDATE `w`, whose constraints are `straight`'s, needs ahead of
/// its row. Its caller reads the columns `read` of the row it writes.
fn ahead<'s>(st: &'s crate::db::State, w: &Written, (straight, read): (&Straight, u64)) -> Result<Ahead<'s>> {
    let writing = st.writing(&w.bound.table)?;
    // An UPDATE tells its write the columns it sets (RULES.md D875).
    let Some(set) = straight.set() else { return Ok(Ahead { writing, columns: None }) };
    let writing = writing.setting(set);
    // Every column of the table has a bit, so each mask names all it means.
    let narrow = w.bound.desc.columns.len() <= COLUMN_BITS;
    let held = straight.inputs().zip(writing.patched()).filter(|_| narrow);
    let columns = held.map(|(inputs, keys)| Columns::of(inputs | keys | read));
    Ok(Ahead { writing, columns })
}

/// Runs `w`, an UPDATE, or DELETE if `delete`, of `session`, straight on
/// its table. Its statement ends with the checks of `straight`. Its delta
/// table's reader, if any, shows the columns of `shown`, and this execution
/// reads those of `read`. It returns what it did, or `w` again if it is to
/// run the general path.
///
/// # Errors
///
/// As `update_rows` and `delete_rows` fail, and the statement's end.
pub(in crate::db) fn point_change(
    (session, cx): (&Session, StatementContext<'_>),
    (mut w, straight, delete, (shown, read)): (Written, &Straight, bool, (u64, u64)),
) -> Result<std::result::Result<Pointed, Written>> {
    let StatementContext { st, tx } = cx;
    {
        let ObjectRows::Point(kept, reads, _) = &w.rows else { return Ok(Err(w)) };
        let Some(point) = kept.point(st) else { return Ok(Err(w)) };
        // [EXTENSION] The plan its statement finds its row by (RULES.md D2545, D3573).
        crate::db::compiled::plans_listed::noted_kept(st, tx.stop.activity(), kept);
        if !delete && let Some(guarded) = reserving(st, tx, &w, shown) {
            let reserved = escrowed((session, cx), (&w, straight), (point, reads), guarded)?;
            return Ok(reserved.ok_or(w));
        }
    }
    // Its probe is taken only now, so `w` keeps it for the general path.
    let placed = if let ObjectRows::Point(_, _, placed) = &mut w.rows { placed.take() } else { None };
    let ObjectRows::Point(kept, reads, _) = &w.rows else { return Ok(Err(w)) };
    let Some(point) = kept.point(st) else { return Ok(Err(w)) };
    // T is locked to be written. The tables its condition and SET values read are locked to be read.
    st.update_lock(tx, &w.bound.table)?;
    for t in reads.iter().chain(straight.set_tables()) {
        st.read_lock(tx, t)?;
    }
    // An UPDATE finds what its write needs first. Written as a patch, it
    // reads of its row only the columns the patch needs (RULES.md D917).
    let ahead = if delete { None } else { Some(ahead(st, &w, (straight, read))?) };
    let columns = ahead.as_ref().and_then(|ahead| ahead.columns.as_deref());
    // Its probe is as its plan placed it, if it did (RULES.md D911).
    let probe = placed.map_or_else(|| point.placed(w.slots.as_deref().unwrap_or_default()), |p| Ok(std::borrow::Cow::Owned(p)))?;
    let found = point.entry_reading(st, tx.id, probe, columns)?;
    let Some((id, seen)) = found else {
        // With a catalog with triggers, its statement ends with no row
        // changed, as `update_rows` ends it.
        if st.catalog.any_triggers() {
            st.end_straight(tx, (&w.bound.table, straight), &[], None)?;
        }
        return Ok(Ok(Pointed::Unfound));
    };
    let db = w.db(st);
    let hosted = Hosted::in_db(Some(session), cx, &db);
    // What its write needs of its table, found once (RULES.md D872).
    let patched = columns.is_some();
    let writing = match ahead {
        Some(ahead) => ahead.writing,
        None => st.writing(&w.bound.table)?,
    };
    let at = (&writing, id);
    let rows = if delete { deleted(cx, (&w, &hosted), at)? } else { updated(cx, (&w, &hosted), (at, seen), (straight.set(), patched))? };
    let wrote = rows.as_ref().map(|_| id);
    // The row an UPDATE wrote, as it holds it (RULES.md D880).
    let held = rows.as_ref().and_then(|(_, new)| new.as_ref());
    st.end_straight(tx, (&w.bound.table, straight), wrote.as_slice(), held)?;
    Ok(Ok(Pointed::Wrote(rows)))
}

/// \[DESIGN\] RULES.md D942. Runs `w`, an UPDATE of `session` whose
/// increments may be reserved guarding the columns of `guarded`. Its row is
/// found by `point` after the locks `update_rows` takes, of its table and
/// of the tables of `reads`. Its increments are reserved as `update_rows`
/// reserves them (D452, D849), and its statement ends with nothing written.
/// What it did is the row read and that row with the increments added,
/// which its transaction writes as it commits. It returns `None` if the
/// increments are not reserved, and `w` then runs the general path.
///
/// # Errors
///
/// As `update_rows` fails, and the statement's end.
fn escrowed(
    (session, cx): (&Session, StatementContext<'_>),
    (w, straight): (&Written, &Straight),
    (point, reads): (&PointRead, &[QualifiedName]),
    guarded: u64,
) -> Result<Option<Pointed>> {
    let StatementContext { st, tx } = cx;
    st.update_lock(tx, &w.bound.table)?;
    for t in reads.iter().chain(straight.set_tables()) {
        st.read_lock(tx, t)?;
    }
    let Some((id, seen)) = point.entry(st, tx.id, w.slots.as_deref().unwrap_or_default())? else {
        if st.catalog.any_triggers() {
            st.end_straight(tx, (&w.bound.table, straight), &[], None)?;
        }
        return Ok(Some(Pointed::Unfound));
    };
    let db = w.db(st);
    let hosted = Hosted::in_db(Some(session), cx, &db);
    let new = candidate(w, &seen, ("ISO/IEC 9075:1992 §13.10 GR8", &hosted))?;
    let Some(added) = deltas(w, (&seen, &new), &hosted)? else { return Ok(None) };
    if !st.reserve_row(tx, (&w.bound.table, id), (&seen, &added, guarded))? {
        return Ok(None);
    }
    st.end_straight(tx, (&w.bound.table, straight), &[], None)?;
    Ok(Some(Pointed::Wrote(Some((seen, Some(new))))))
}

/// Deletes the row of `at` by `w`, its condition read by `hosted`. It
/// returns the row it was, none if another transaction deleted it first.
fn deleted(
    cx: StatementContext<'_>,
    (w, hosted): (&Written, &Hosted<'_>),
    at: (&Writing<'_>, RowId),
) -> Result<Option<(Row, Option<Row>)>> {
    // A row another transaction changed is deleted in the version it
    // committed, if it is still one to delete.
    let mut recheck = |newest: &Row| Ok(if w.holds_of(newest, hosted.runner())? { Again::Delete } else { Again::Skip });
    Ok(cx.st.rewrite_row_in(cx.tx, at, None, &mut recheck)?.map(|gone| (gone, None)))
}

/// Updates the row of `at`, seen as `seen`, by `w`, its values computed by
/// `hosted`. It returns the row it was and the row it is, none if another
/// transaction deleted it first. Written as a patch, if `patched`, the row
/// it is holds the columns its statement read and set, and null in every
/// other (RULES.md D917).
fn updated(
    cx: StatementContext<'_>,
    (w, hosted): (&Written, &Hosted<'_>),
    (at, seen): ((&Writing<'_>, RowId), Row),
    (set, patched): (Option<u64>, bool),
) -> Result<Option<(Row, Option<Row>)>> {
    // The candidate row is made of the row seen itself (RULES.md D912).
    let new = candidate_of(w, seen, ("ISO/IEC 9075:1992 §13.10 GR8", hosted))?;
    // A row another transaction changed is written in the version it
    // committed, if it is still one to change, its values computed from it.
    let mut recomputed = None;
    let mut recheck = |newest: &Row| {
        if !w.holds_of(newest, hosted.runner())? {
            return Ok(Again::Skip);
        }
        let row = candidate(w, newest, ("ISO/IEC 9075:1992 §13.10 GR8", hosted))?;
        recomputed = Some(row.clone());
        Ok(Again::Update(row))
    };
    // [DESIGN] RULES.md D875. The one write is told the columns set, where
    // its statement reads nothing of the row before (`Straight::set`).
    // The row before it gives holds only the columns its write read.
    // D917. If `patched`, the row seen holds only the columns its statement
    // reads, and so does the candidate, written as the columns it sets.
    let written = match (set, patched) {
        (Some(_), true) => cx.st.rewrite_row_patch(cx.tx, at, &new, &mut recheck)?,
        (Some(_), false) => cx.st.rewrite_row_set(cx.tx, at, &new, &mut recheck)?,
        (None, _) => cx.st.rewrite_row_in(cx.tx, at, Some(&new), &mut recheck)?,
    };
    Ok(written.map(|before| (before, Some(recomputed.unwrap_or(new)))))
}

impl super::Target {
    /// Whether each column's default is the same for every user at every
    /// instant, as a value or none is. Its defaults as it was kept are then
    /// those of any statement (`Target::refreshed`). An execution then
    /// takes it as it is, with no copy.
    pub(in crate::db) fn fixed_defaults(&self) -> bool {
        self.desc.columns.iter().all(|c| {
            let of_domain = c.domain.as_ref().and_then(|d| d.default.as_ref());
            match c.default.as_ref().or(of_domain).filter(|_| c.generated.is_none()) {
                Some(ColumnDefault::Value(_)) | None => true,
                Some(ColumnDefault::User(_) | ColumnDefault::Datetime(..)) => false,
            }
        })
    }

    /// For an INSERT into it, the constraints its statement checks of each
    /// row it inserts, if it may write them straight. There are none
    /// through a view WITH CHECK OPTION. There are none for a table with a
    /// system-time period, whose rows the general path stamps before they
    /// go in [ISO/IEC 9075-2:2023 §15.11 GR3b, GR3c]. There are none if its
    /// end would check more.
    pub(in crate::db) fn straight(&self, st: &crate::db::State) -> Option<Straight> {
        if !self.checks.is_empty() || super::system_time::system_time(&self.desc).is_some() {
            return None;
        }
        st.straight_insert(&self.name)
    }
}

impl Session {
    /// Inserts the rows of `query`, every one found before any is inserted
    /// [X3.135-1986 §8.7 GR1], into `target` straight as `insert_rows`
    /// inserts them. It skips the notes `insert_rows` keeps of each for its
    /// statement's end. That end checks the constraints of `straight` of
    /// each alone (RULES.md D901). It returns the number of rows inserted.
    ///
    /// # Errors
    ///
    /// As `insert_rows` fails.
    pub(in crate::db) fn insert_straight(
        &self,
        cx: StatementContext<'_>,
        (target, straight): (&super::Target, &Straight),
        (query, slots, kept): (&LogicalPlan, Option<Slots>, Option<(&Keeping<'_>, &Params)>),
    ) -> Result<usize> {
        let StatementContext { st, tx } = cx;
        let mut rows = super::inserted::query_rows((self, cx), target, (query, slots, kept))?;
        // [X3.135-1986 §8.7 GR4] If R is empty, no row is inserted.
        if rows.is_empty() && !st.catalog.any_triggers() {
            return Ok(0);
        }
        // Rows enough to be a load of their own are one (RULES.md D532),
        // which the general path begins and ends.
        if super::bulk::loads_alone(rows.len()) {
            return self.insert_found(cx, target, rows, None);
        }
        self.settle_cursors(st, &target.name);
        let gone = super::bulk::insert_straight((st, tx), &target.name, &mut rows)?;
        st.end_straight_rows(tx, (&target.name, straight), &gone, &mut rows)?;
        self.note_drawn(target.generating.drawn_identity(), &mut rows)?;
        self.note_generated(target.generating.identity_column(), &mut rows)?;
        Ok(rows.len())
    }
}
