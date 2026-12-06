//! \[EXTENSION\] [ISO/IEC 9075:1992 §21.1] INFORMATION_SCHEMA.STATEMENT_PLANS
//! (RULES.md D3573) gives the text of each plan a statement noted, by the
//! PLAN_ID STATEMENT_STATISTICS and STATEMENT_PROGRESS show. A row is a
//! plan, its text the physical plan EXPLAIN shows, each literal written
//! `?` as a monitor's EXPLAIN writes it, so it holds no value a statement
//! was run with. Each operator is described as EXPLAIN describes it, a kept
//! plan's too, as it is planned again to be listed
//! (`db/compiled/plans_listed.rs`, RULES.md D3578). It names the user whose statement
//! noted it first and when, by the database's clock.
//!
//! A plan is listed as a statement notes its identifier (RULES.md D2545).
//! A kept plan is listed by its first execution, and again by its first
//! after the plans are forgotten, as it keeps the listing it was listed in
//! (`Kept::unlisted`), so a later execution reads one count and lists
//! nothing. A plan not kept is listed by a statement that reads the CPU
//! clock, about one a second of each session, which alone hashes its plan.
//! Listing takes the database's one lock of plans, only for those. So no
//! statement of a busy session waits on it but about one a second.
//!
//! STATEMENTS.KEPT bounds the plans, as it bounds the tallies. Past it the
//! plans listed first that no tally holds are forgotten, and a kept plan
//! forgotten is listed again as it next runs (RULES.md D3578). A plan a
//! tally holds is never forgotten while it does, so every PLAN_ID
//! STATEMENT_STATISTICS shows has its row here. As a tally takes its plan
//! from a run that listed it, the row is here before the identifier shows. 0 keeps none, and setting it to 0 forgets them, as it forgets
//! the tallies. The plans are held in memory alone, as the tallies are.
//!
//! The database's owner, and a holder of MONITOR, see every plan's text.
//! Any other user sees every row, but the text of a plan another user's
//! statement noted first as the null value, as STATEMENT_STATISTICS shows
//! the text of another's statement.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::super::{Seen, SystemTable, cut_at, identifier, text, text_column};
use super::{KEY_DIGITS, hex_key, time};
use crate::catalog::ColumnDesc;
use crate::error::Result;
use crate::hash::xxhash::{Xxh3Map, Xxh3Set};
use crate::storage::Row;
use crate::sync::lock_builtin;
use crate::value::Value;

/// \[DESIGN\] (RULES.md D3940) The most characters of a plan's text kept,
/// and shown, the length of the column that shows it, so a bound of a
/// table's layout and no tuning value. A plan of a hundred operators, each
/// a line of its own, fits, and the plans kept under the default
/// STATEMENTS.KEPT hold at most this a thousand times.
pub const PLAN_LENGTH: u32 = 16_384;

/// A plan listed.
#[derive(Debug, Clone)]
pub struct Listed {
    /// The user whose statement noted it first, if the session had run one
    /// as a user.
    pub user: Option<Arc<str>>,
    /// Its text, each literal written `?`.
    pub text: String,
    /// When it was listed, as a timestamp's instant.
    pub at: i64,
}

/// The plans listed, by identifier, and the order they were listed in.
#[derive(Debug, Default)]
struct Kept {
    by_id: Xxh3Map<u64, Listed>,
    order: VecDeque<u64>,
}

/// \[EXTENSION\] The plans a database's statements noted (RULES.md D3573).
#[derive(Debug)]
pub struct Plans {
    kept: std::sync::Mutex<Kept>,
    /// The listing the plans are of. It moves on as they are forgotten, so a
    /// kept plan listed in an earlier one is listed again. It begins at 1,
    /// as 0 is a kept plan's listing before it is first listed.
    listing: AtomicU64,
}

impl Default for Plans {
    fn default() -> Self {
        Plans { kept: std::sync::Mutex::default(), listing: AtomicU64::new(1) }
    }
}

impl Plans {
    /// The listing the plans are of now.
    pub fn listing(&self) -> u64 {
        self.listing.load(Ordering::Relaxed)
    }

    /// Lists the plan `id`, unless it is listed, as `make` makes it, while
    /// `bound` plans are kept. Past them, those listed first that no tally
    /// holds, as `held` says, are forgotten, none if it says nothing, and the next listing begins,
    /// so a kept plan forgotten is listed again as it next runs. A plan a
    /// tally holds is not, so while the tallies hold more plans than the
    /// bound, as many are kept, each tally bounded itself (RULES.md D3578).
    pub(crate) fn list(&self, id: u64, (bound, held): (usize, Option<&Xxh3Set<u64>>), make: impl FnOnce() -> Listed) {
        if bound == 0 {
            return;
        }
        let mut kept = lock_builtin(&self.kept);
        if kept.by_id.contains_key(&id) {
            return;
        }
        let Kept { by_id, order } = &mut *kept;
        let (was, mut over) = (order.len(), order.len().saturating_add(1).saturating_sub(bound));
        if over > 0 {
            order.retain(|listed| {
                let forgotten = over > 0 && held.is_some_and(|h| !h.contains(listed));
                if forgotten {
                    by_id.remove(listed);
                    over = over.saturating_sub(1);
                }
                !forgotten
            });
        }
        if order.len() < was {
            self.listing.fetch_add(1, Ordering::Relaxed);
        }
        by_id.insert(id, make());
        order.push_back(id);
    }

    /// Whether `bound` plans or more are listed, so the next one listed
    /// forgets one.
    pub(crate) fn full(&self, bound: usize) -> bool {
        lock_builtin(&self.kept).order.len() >= bound
    }

    /// Whether the plan `id` is listed.
    pub(crate) fn holds(&self, id: u64) -> bool {
        lock_builtin(&self.kept).by_id.contains_key(&id)
    }

    /// Each plan listed, with its identifier, in the order they were listed.
    pub fn all(&self) -> Vec<(u64, Listed)> {
        let kept = lock_builtin(&self.kept);
        kept.order.iter().filter_map(|id| kept.by_id.get(id).map(|l| (*id, l.clone()))).collect()
    }

    /// Forgets every plan, and begins the next listing.
    pub(crate) fn clear(&self) {
        let mut kept = lock_builtin(&self.kept);
        kept.by_id.clear();
        kept.order.clear();
        self.listing.fetch_add(1, Ordering::Relaxed);
    }
}

/// \[EXTENSION\] INFORMATION_SCHEMA.STATEMENT_PLANS.
pub(in crate::system) struct StatementPlans;

impl SystemTable for StatementPlans {
    fn name(&self) -> &'static str {
        "STATEMENT_PLANS"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        vec![
            text_column(("PLAN_ID", KEY_DIGITS), true),
            identifier("USER_NAME", false),
            text_column(("PLAN_TEXT", PLAN_LENGTH), false),
            super::time_column("FIRST_NOTED"),
        ]
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        let every = seen.may_monitor();
        let mut all = seen.state.ran.statements.plans().all();
        all.sort_by_key(|(id, _)| *id);
        Ok(all
            .into_iter()
            .map(|(id, l)| {
                let shown = every || l.user.as_deref() == Some(seen.auth);
                vec![
                    hex_key(id),
                    l.user.as_deref().map_or(Value::Null, text),
                    if shown { cut_at(&l.text, PLAN_LENGTH) } else { Value::Null },
                    time(l.at),
                ]
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plan of text `text`, listed at `at`.
    fn listed(text: &str, at: i64) -> Listed {
        Listed { user: Some(Arc::from("U")), text: text.to_owned(), at }
    }

    /// Verifies: [EXTENSION] RULES.md D3573, D3578. A plan is listed once,
    /// the text it was first listed with kept. Past the bound, the plan
    /// listed first that no tally holds is forgotten, and the next listing
    /// begins, so a kept plan forgotten is listed again. One a tally holds
    /// is kept, past the bound if every one is held, and none is forgotten
    /// with nothing told of what is held. A bound of 0 lists none.
    /// Forgetting them all begins the next listing too. MC/DC of a plan
    /// listed is a bound of none (not listed) against a plan listed already
    /// (not listed again) against neither (listed), and of a plan forgotten
    /// is one past the bound and not held (forgotten) against one held, and
    /// one within the bound (both kept).
    #[test]
    fn a_plan_is_listed_once_within_its_bound_and_kept_while_held() {
        let plans = Plans::default();
        let none = Xxh3Set::default();
        plans.list(1, (2, Some(&none)), || listed("A", 10));
        plans.list(1, (2, Some(&none)), || listed("B", 20));
        plans.list(2, (2, None), || listed("C", 30));
        plans.list(3, (0, Some(&none)), || listed("D", 40));
        let texts = |p: &Plans| p.all().into_iter().map(|(id, l)| (id, l.text)).collect::<Vec<_>>();
        assert_eq!(texts(&plans), [(1, "A".to_owned()), (2, "C".to_owned())], "listed once, none of a bound of 0");
        assert!(plans.full(2) && !plans.full(3));
        let held: Xxh3Set<u64> = [1].into_iter().collect();
        let before = plans.listing();
        plans.list(3, (2, Some(&held)), || listed("E", 50));
        assert_eq!(texts(&plans), [(1, "A".to_owned()), (3, "E".to_owned())], "the first not held forgotten");
        assert_eq!(plans.listing(), before.saturating_add(1), "listed again as it next runs");
        let all: Xxh3Set<u64> = [1, 3].into_iter().collect();
        plans.list(4, (2, Some(&all)), || listed("F", 60));
        plans.list(5, (3, None), || listed("G", 70));
        assert_eq!(plans.all().len(), 4, "each held kept past the bound");
        assert_eq!(plans.listing(), before.saturating_add(1), "none forgotten");
        plans.clear();
        assert!(plans.all().is_empty());
        assert_eq!(plans.listing(), before.saturating_add(2), "the next listing");
    }
}
