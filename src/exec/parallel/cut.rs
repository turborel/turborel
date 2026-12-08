//! \[DESIGN\] (RULES.md D1508, D1509) A pipeline cut where another member
//! of a replica group cut its own, so its morsel n reads the rows that
//! member's morsel n reads. A table's split is cut at the row ids the
//! other's was (`TableStorage::split_at`), an index scan's at the keys
//! (`Index::ranges_at`), each branch by the cuts of its place among the
//! pipeline's branches. It gives way where a cut cannot be honoured. That
//! is where a branch has no cuts of its kind, where the branches and cuts
//! are not as many, and where a hash join is built in parts, whose passes
//! number morsels of its own. A member's part judges no runtime filter,
//! as each would drop only rows its probe drops.
//!
//! A pipeline may be copied with new counts of its counted steps
//! (`recounted`), sharing its splits and built tables, so a member reads
//! the counts of each morsel it runs alone.
//!
//! A member runs such a pipeline as a `CutPart`, a morsel at a time, and
//! the asking node its own pipeline of the part so too, the bytes it
//! sends made of it (`CutPart::sent`): its cuts, and the rows of the
//! operands it built (RULES.md D1510).

use std::sync::Arc;

use super::indexed::{self, Scanned};
use super::pipeline::{Branch, Pipeline, Step, copied};
use super::probe::Table;
use super::rows::morsel_rows;
use super::{Held, Limit};
use crate::db::State;
use crate::error::Result;
use crate::exec::{Db, RowIter, Runner};
use crate::physical::{NearestRead, NodeCount, Plan};
use crate::settings::EXECUTOR_MORSEL_ROWS;
use crate::storage::{Conjunction, Cuts, Row, Split, TableStorage};
use crate::txn::TxId;

/// How a pipeline's tables are split. They are split into morsels of
/// about `rows` rows, or cut at the cuts of each branch if given.
#[derive(Clone, Copy)]
pub(super) struct Cutting<'c> {
    rows: usize,
    cuts: Option<&'c [Cuts]>,
}

impl<'c> Cutting<'c> {
    /// Into morsels of about `rows` rows.
    pub(super) fn sized(rows: usize) -> Cutting<'c> {
        Cutting { rows, cuts: None }
    }

    /// The rows of a morsel it cuts by size, none if it cuts where told.
    pub(super) fn size(&self) -> Option<usize> {
        self.cuts.is_none().then_some(self.rows)
    }

    /// Whether it cuts where it is told.
    pub(super) fn cut(&self) -> bool {
        self.cuts.is_some()
    }

    /// The split of `storage`'s rows `tx` sees, `columns` read, those
    /// `conditions` may match if given, as branch `n`. None if it cannot
    /// be split so.
    pub(super) fn split(
        &self,
        storage: &Arc<dyn TableStorage>,
        (tx, columns, conditions): (TxId, &[usize], Option<&Conjunction>),
        n: usize,
    ) -> Option<Arc<dyn Split>> {
        let Some(cuts) = self.cuts else { return Arc::clone(storage).split(tx, columns, conditions, self.rows) };
        let Some(Cuts::Rows(ids)) = cuts.get(n) else { return None };
        Arc::clone(storage).split_at(tx, columns, conditions, ids)
    }

    /// The split of the index scan `scanned` for `tx` as branch `n`, of the
    /// `est` rows it is estimated to read if it is not cut where told.
    ///
    /// # Errors
    ///
    /// As finding the index, or recording the read, fails.
    pub(super) fn index(&self, db: &Db, tx: TxId, scanned: &Scanned<'_>, (est, n): (usize, usize)) -> Result<Option<Arc<dyn Split>>> {
        let Some(cuts) = self.cuts else { return indexed::split(db, tx, scanned, (est, self.rows)) };
        let Some(Cuts::Keys(keys)) = cuts.get(n) else { return Ok(None) };
        indexed::split_at(db, tx, scanned, keys.clone())
    }

    /// \[DESIGN\] (RULES.md D1605) The split of `rows`, rows of constants,
    /// as branch `n`, into morsels of `rows` rows of the cutting, or at the
    /// places it was told. None if a row holds anything but a constant.
    pub(super) fn values(&self, rows: &[Vec<crate::logical::Expr>], n: usize) -> Option<Arc<dyn Split>> {
        let cuts = match self.cuts.map(|cuts| cuts.get(n)) {
            None => None,
            Some(Some(Cuts::Rows(ids))) => Some(ids.as_slice()),
            Some(Some(Cuts::Keys(_)) | None) => return None,
        };
        let listed: Arc<dyn Split> = Arc::new(super::listed::Listed::of(rows, self.rows, cuts)?);
        Some(listed)
    }

    /// \[DESIGN\] (RULES.md D1579, D1584) The split of the nearest read
    /// `read` for `tx` as branch `n`, into parts of about `rows` rows of the
    /// rows its table held if it is not cut where told. Cut where told, it
    /// is none if this copy of its index is not the one that cut.
    ///
    /// # Errors
    ///
    /// As finding the index.
    pub(super) fn nearest(&self, db: &Db, tx: TxId, read: &NearestRead, n: usize) -> Result<Option<Arc<dyn Split>>> {
        let Some(cuts) = self.cuts else {
            let most = crate::physical::parallel_rows(read.rows).div_ceil(self.rows.max(1));
            return super::nearest::split(db, tx, read, most);
        };
        let Some(Cuts::Keys(keys)) = cuts.get(n) else { return Ok(None) };
        super::nearest::split_told(db, tx, read, keys.clone())
    }
}

/// The counts of a recounted pipeline's steps, of each branch and each
/// step, a count where the step counts and none where it does not.
pub type Recounts = Vec<Vec<Option<Arc<NodeCount>>>>;

/// \[DESIGN\] (RULES.md D1508) A part a member of a replica group runs
/// for another, its pipeline cut where the other cut its own, its built
/// operands held in a work grant of the member's.
pub struct CutPart {
    pipeline: Arc<Pipeline>,
    db: Db,
    tx: TxId,
    /// The grant its built operands are charged to, held as long as it.
    limit: Limit,
}

impl CutPart {
    /// The part `plan`, a part's pipeline, of a statement of `tx` in `db`,
    /// cut at `cuts`. None if it gives way, as `Pipeline::of_cut` does.
    ///
    /// # Errors
    ///
    /// As building an operand fails.
    pub fn of(plan: &Plan, (db, tx): (&Db, TxId), cuts: &[Cuts]) -> Result<Option<CutPart>> {
        let limit = Limit::of(db);
        let Held::Kept(pipeline) = Pipeline::of_cut(plan, (db, tx), &limit, cuts)? else { return Ok(None) };
        Ok(Some(CutPart { pipeline: Arc::new(pipeline), db: db.clone(), tx, limit }))
    }

    /// \[DESIGN\] (RULES.md D1507, D1510) The part `plan`, a part's
    /// pipeline, of a statement of `tx` in `db`, built here as it runs
    /// here, and the bytes of its fragment, which a member runs a morsel of
    /// as this does (`CutPart::of`). Its filters' quiet subqueries are
    /// settled first, and its built operands are sent as the rows it built
    /// of them. The bytes are none if a member cannot run it alone
    /// (`fragment::encode`), or its pipeline cannot say its cuts or its
    /// built rows. It is none if its pipeline gives way.
    ///
    /// # Errors
    ///
    /// As settling a subquery or building an operand fails.
    pub fn sent(plan: &Plan, (db, tx): (&Db, TxId)) -> Result<Option<(CutPart, Option<Vec<u8>>)>> {
        let settled = crate::spread::fragment::settled(plan, (db, tx))?;
        let limit = Limit::of(db);
        let Held::Kept(pipeline) = Pipeline::of(&settled, (db, tx), &limit)? else { return Ok(None) };
        let bytes = pipeline.cuts().and_then(|cuts| {
            let sent = crate::spread::fragment::broadcast(&settled, pipeline.built_rows()?)?;
            crate::spread::fragment::encode(&sent, db, &cuts)
        });
        Ok(Some((CutPart { pipeline: Arc::new(pipeline), db: db.clone(), tx, limit }, bytes)))
    }

    /// \[DESIGN\] (RULES.md D1580) The tally of its morsel `n`, once read,
    /// which its member tells beside the morsel's rows.
    pub fn tally(&self, n: usize) -> Option<crate::storage::Tally> {
        self.pipeline.tally(n)
    }

    /// \[DESIGN\] (RULES.md D1508) Where each branch of its pipeline is
    /// cut, in order. None if a branch's cuts mean nothing elsewhere.
    pub fn cuts(&self) -> Option<Vec<Cuts>> {
        self.pipeline.cuts()
    }

    /// \[DESIGN\] (RULES.md D1510) The rows of each operand its pipeline
    /// built, in the order `fragment::built` lists them. None of a hash
    /// join built in parts.
    pub fn built_rows(&self) -> Option<Vec<Vec<Row>>> {
        self.pipeline.built_rows()
    }

    /// How many morsels it has.
    pub fn morsels(&self) -> usize {
        self.pipeline.count()
    }

    /// The rows of morsel `n`, in the order the morsel of that number gives
    /// them wherever it is run.
    ///
    /// # Errors
    ///
    /// As opening the morsel fails, and SQLCODE -910 of a morsel past its
    /// last. A row's failure is its item.
    pub fn morsel(&self, n: usize) -> Result<RowIter> {
        morsel_rows(&self.pipeline, n, Runner::new(&self.db, self.tx))
    }

    /// A copy of it whose counted steps count anew, and their counts, of
    /// each branch and step (`Pipeline::recounted`). One is made for each
    /// morsel whose counts are read alone.
    pub fn recounted(&self) -> (CutPart, Recounts) {
        let (pipeline, counts) = self.pipeline.recounted(&self.db);
        let part = CutPart { pipeline: Arc::new(pipeline), db: self.db.clone(), tx: self.tx, limit: self.limit.clone() };
        (part, counts)
    }
}

impl Pipeline {
    /// \[DESIGN\] (RULES.md D1508) The stream `plan` split for `tx`'s
    /// statement at `cuts`, each branch's of its place among them, its
    /// hash joins' built operands built within `limit`. It gives way if a
    /// branch cannot be cut so, the branches are not as many as the cuts, or
    /// an operand outgrows `limit` or is built in parts.
    ///
    /// # Errors
    ///
    /// As building an operand fails.
    pub(super) fn of_cut(plan: &Plan, (db, tx): (&Db, TxId), limit: &Limit, cuts: &[Cuts]) -> Result<Held<Pipeline>> {
        let rows = db.settings.count(EXECUTOR_MORSEL_ROWS).max(1);
        let Held::Kept(pipeline) = Pipeline::made(plan, (db, tx), (limit, &[]), Cutting { rows, cuts: Some(cuts) })? else {
            return Ok(Held::GaveWay);
        };
        if pipeline.passes.is_some() || pipeline.branches.len() != cuts.len() {
            return Ok(Held::GaveWay);
        }
        Ok(Held::Kept(pipeline))
    }

    /// \[DESIGN\] (RULES.md D1509) A copy of it whose counted steps, of
    /// rows and of batches, count anew, and their counts, of each branch
    /// and step. Its splits, built tables and passes are its own, shared.
    pub(super) fn recounted(&self, db: &State) -> (Pipeline, Recounts) {
        let mut counts = Vec::with_capacity(self.branches.len());
        let branches = self.branches.iter().map(|b| recounted(b, &mut counts)).collect::<Vec<_>>();
        let batched = self.batched.as_ref().and_then(|was| super::batched::by_batch(&branches, db).map(|b| b.late_of_first(was)));
        (Pipeline { branches, batched, passes: self.passes.clone(), remote: None }, counts)
    }
}

impl Pipeline {
    /// \[DESIGN\] (RULES.md D1508) Where each of its branches is cut, in
    /// order, as a member cuts its own. None if a branch's cuts mean
    /// nothing elsewhere.
    pub(super) fn cuts(&self) -> Option<Vec<Cuts>> {
        self.branches.iter().map(|b| b.split.cuts()).collect()
    }

    /// \[DESIGN\] (RULES.md D1510) The rows of each operand it built, in
    /// the order `fragment::built` lists them, each operand's in the order
    /// of its built rows' numbers, so a member that builds of them numbers
    /// them alike. A branch's steps are applied first to last, so its
    /// joins are listed from its last step back, each table once. None of
    /// a pipeline over a hash join built in parts, whose table holds one
    /// pass's rows alone.
    pub(super) fn built_rows(&self) -> Option<Vec<Vec<Row>>> {
        if self.passes.is_some() {
            return None;
        }
        let mut tables: Vec<&Arc<Table>> = Vec::new();
        for branch in &self.branches {
            for step in branch.steps.iter().rev() {
                let (Step::Probe(t) | Step::Outer(t) | Step::Semi(t, _)) = step else { continue };
                if tables.iter().all(|seen| !Arc::ptr_eq(seen, t)) {
                    tables.push(t);
                }
            }
        }
        Some(tables.into_iter().map(|t| (0..t.shared.rows()).map(|p| t.shared.row_of(p)).collect()).collect())
    }
}

/// A copy of `branch` whose counted steps count anew, their counts, or
/// none of each other step, added to `counts`.
fn recounted(branch: &Branch, counts: &mut Recounts) -> Branch {
    let mut these = Vec::with_capacity(branch.steps.len());
    let steps = branch
        .steps
        .iter()
        .map(|step| {
            let Step::Count(_) = step else {
                these.push(None);
                return copied(step);
            };
            let count = Arc::new(NodeCount::default());
            count.opened();
            these.push(Some(Arc::clone(&count)));
            Step::Count(count)
        })
        .collect();
    counts.push(these);
    Branch { split: Arc::clone(&branch.split), steps, scanned: branch.scanned.clone(), vets: branch.vets, read: branch.read.clone() }
}

// Unit tests of pipelines cut where told, morsel by morsel the rows of the
// pipeline cut alone, and of their counts made anew (RULES.md R-TEST-1,
// R-TEST-2).
#[cfg(test)]
mod tests;
