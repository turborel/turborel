//! \[EXTENSION\] (RULES.md D1511, D1518) A part of a node of one thread.
//! Such a node makes no part of its own threads, as one thread gains
//! nothing from morsels. Its replica group's members may still take a
//! part's morsels, its own thread taking its share of them, so a part is
//! made of it if the members are worth their links by the count of
//! `spread.rs` with that one thread here. A part that does not pay its
//! links stays serial, and with no member asked every part does, so
//! EXECUTOR.DEGREE of 1 reads serially unless EXECUTOR.SPREAD_MEMBERS asks
//! members.

use super::{Asked, Plan, Spread, spread};

impl Asked<'_> {
    /// How far the part `plan` reading `rows` rows spreads from a node of
    /// one thread, as `single` counts it, none if a serial scan
    /// by batch serves it better (`Asked::batch_serves`).
    pub(super) fn single_part(self, plan: &Plan, rows: usize) -> Spread {
        if self.batch_serves(plan) {
            return Spread::NONE;
        }
        self.single(plan, rows)
    }

    /// How far the part `plan` reading `rows` rows spreads from a node of
    /// one thread. Over none if the node has more threads, whose own
    /// degree decides, if the part reads fewer rows than a part reads
    /// (EXECUTOR.PARALLEL_MIN_ROWS), or if no member is worth its links
    /// with one thread here.
    pub(super) fn single(self, plan: &Plan, rows: usize) -> Spread {
        if self.most > 1 || rows < self.least {
            return Spread::NONE;
        }
        spread::members(self.db, plan, (rows, 1))
    }
}

// Unit tests of a part of a node of one thread (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::super::super::Seen;
    use super::{Asked, Plan};
    use crate::catalog::{MemoryCatalog, QualifiedName};
    use crate::db::State;
    use crate::error::{Code, Result, SqlError};
    use crate::parts::{Member, PartLink, Spreader};
    use crate::value::{Decimal, Value};

    /// A spreader of no members, which a part only asks is there.
    struct Nobody;

    impl Spreader for Nobody {
        fn members(&self) -> Vec<Member> {
            Vec::new()
        }

        fn open(&self, _: Member) -> Result<Box<dyn PartLink>> {
            Err(SqlError::new(Code::Api, "[DESIGN] no member"))
        }
    }

    /// `name` set to `n` in `st`.
    fn set(st: &mut State, name: &str, n: i128) {
        st.settings.set(name, Some(&Value::Exact(Decimal::new(n, 0)))).unwrap();
    }

    /// Two scans of 8,000 rows each priced 20,000, giving back 100 rows.
    fn both() -> Plan {
        let scan = || {
            let table = QualifiedName { auth: "A".into(), ident: "T".into() };
            let cost = 20_000.0_f64;
            Box::new(Plan::SeqScan {
                watch: crate::physical::Watch::default(),
                table,
                columns: vec![0],
                rows: 8_000,
                cost,
                order: vec![],
                backward: false,
                most: None,
                located: false,
            })
        };
        Plan::Append { left: scan(), right: scan(), est: 100.0_f64 }
    }

    /// Verifies: [EXTENSION] RULES.md D1511, D1518 (MC/DC). A part of
    /// 16,000 rows in 80 morsels on a node of one thread, two members
    /// asked and its links costing nothing, spreads to the two. Each
    /// condition made false alone keeps it serial. The node has two
    /// threads, whose own degree then decides. The part reads fewer rows
    /// than EXECUTOR.PARALLEL_MIN_ROWS. No member is asked. Its links cost
    /// 700 rows a morsel, more than its members would save it.
    #[test]
    fn a_node_of_one_thread_spreads_a_part_only_its_members_pay_for() {
        let mut st = State::with_builtins(Box::new(MemoryCatalog::default()));
        st.jobs.spreading().set(Some(Arc::new(Nobody)));
        set(&mut st, "EXECUTOR.SPREAD_MEMBERS", 2);
        set(&mut st, "EXECUTOR.MORSEL_ROWS", 200);
        set(&mut st, "EXECUTOR.SPREAD_MORSEL_COST", 0);
        let seen = Seen::default();
        let single = |db: &State, (most, least): (usize, usize)| {
            Asked { db, seen: &seen, most, morsel: 200, least, first: false }.single(&both(), 16_000).members
        };
        assert_eq!(single(&st, (1, 0)), 2, "every condition holds");
        assert_eq!(single(&st, (2, 0)), 0, "a node of two threads");
        assert_eq!(single(&st, (1, 20_000)), 0, "too few rows for a part");
        set(&mut st, "EXECUTOR.SPREAD_MEMBERS", 0);
        assert_eq!(single(&st, (1, 0)), 0, "no member asked");
        set(&mut st, "EXECUTOR.SPREAD_MEMBERS", 2);
        set(&mut st, "EXECUTOR.SPREAD_MORSEL_COST", 700);
        assert_eq!(single(&st, (1, 0)), 0, "links costing more than the members save");
    }
}
