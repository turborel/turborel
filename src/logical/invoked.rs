//! [ISO/IEC 9075-2:2023 §9.18, §10.4] A bound `<routine invocation>` of an
//! SQL-invoked function of an SQL routine body (Feature T321).
//!
//! \[DESIGN\] Its body is bound as a subquery of the row of its parameters
//! (RULES.md D73). Its `<return value>` is the one column of a plan of no
//! table, and each SQL parameter reference is an outer reference. So the
//! body is run as a correlated subquery is, for each invocation, with the
//! values of the arguments assigned to the parameters as its outer
//! references'. Its outer expressions are over that row, not the invoking
//! one's. So the body is never one of the subqueries of the plan it is in,
//! and an expression's walk reaches its arguments alone.

use std::sync::Arc;

use super::{Expr, Program, Subquery};
use crate::catalog::QualifiedName;
use crate::value::DataType;
use crate::value::types::UdtName;

/// \[DESIGN\] A bound invocation of an SQL-invoked function.
#[derive(Debug, Clone)]
pub struct Invocation {
    /// The function's `<schema qualified routine name>`.
    pub name: QualifiedName,
    /// Its `<specific name>`, which a condition its invocation raises
    /// carries [§23.1 GR4l].
    pub specific: QualifiedName,
    /// The arguments, over the invoking row, in order.
    pub args: Vec<Expr>,
    /// The name and declared type of each parameter, to whose type its
    /// argument's value is assigned [§9.18 GR4a].
    pub params: Vec<(String, DataType)>,
    /// The body, a subquery of one row and one column, the value of its
    /// `<return statement>`, over the row of the parameters' values. It is
    /// none of a body that is no `<return statement>`, which executes none
    /// [§9.18 GR8b ix].
    pub body: Option<Arc<Subquery>>,
    /// [ISO/IEC 9075-4:2006 draft §11.2] Of a body that is an SQL control
    /// statement, its program, over the parameters' values.
    pub(crate) program: Option<Arc<Program>>,
    /// Whether the function possibly modifies SQL-data. Such a function is
    /// run where an SQL-session runs its statements (`Subqueries::invoke_hosted`).
    pub modifies: bool,
    /// The result type [§9.18 SR10e].
    pub result: DataType,
    /// Whether it is a null-call function [§9.18 GR8a].
    pub null_call: bool,
    /// Whether it is deterministic [§4.35.1, §9.16 GR1].
    pub deterministic: bool,
    /// Of an instance SQL-invoked method, some. Its value is null if its
    /// first argument, SELF, is [ISO/IEC 9075-2:2023 §9.18 GR8a]. Invoked
    /// with dynamic dispatch, it holds the method that overrides it for each
    /// type of its subject's family whose values another method takes, by
    /// that type's name, each of no arguments, as it takes these [GR3b v]
    /// (RULES.md D81). Any other routine has none.
    pub overrides: Option<Vec<(UdtName, Arc<Invocation>)>>,
    /// \[EXTENSION\] Of a procedure written in Rust invoked as a
    /// function (`Procedure::returns`), it. It is run where an SQL-session
    /// runs its statements, because it possibly modifies SQL-data. An
    /// SQL-invoked function has none.
    pub rust: Option<Arc<dyn crate::functions::builtin::Procedure>>,
}

impl Invocation {
    /// [ISO/IEC 9075-2:2023 §9.18 GR3b v] The method invoked of a subject
    /// `self_value`. It is the one overriding it for the subject's most
    /// specific type, if one does, else it.
    pub fn dispatched(&self, self_value: Option<&crate::value::Value>) -> &Invocation {
        let Some(crate::value::Value::Structured(s)) = self_value else { return self };
        self.overrides.iter().flatten().find(|(t, _)| *t == *s.of).map_or(self, |(_, i)| i)
    }

    /// It, its arguments replaced by `f` of each.
    pub fn map_args(&self, f: &mut dyn FnMut(Expr) -> Expr) -> Arc<Invocation> {
        Arc::new(Invocation { args: self.args.iter().cloned().map(f).collect(), ..self.clone() })
    }
}

impl Expr {
    /// Whether it invokes, but in a subquery, a function that possibly
    /// modifies SQL-data. It walks a worklist, not by recursion, so no depth
    /// bounds it.
    pub fn invokes_modifying(&self) -> bool {
        let mut work = vec![self];
        while let Some(e) = work.pop() {
            if let Expr::Invoked(i) = e
                && i.modifies
            {
                return true;
            }
            e.for_each_child(&mut |child| work.push(child));
        }
        false
    }

    /// \[DESIGN\] Whether it is a value of its own operands alone. It has no
    /// subquery, no routine invoked and no sequence generator's next value,
    /// at any depth, so evaluating it reads no table, runs no statement and
    /// draws no value a row shares (RULES.md D419).
    pub fn reads_nothing(&self) -> bool {
        let mut work = vec![self];
        while let Some(e) = work.pop() {
            if matches!(e, Expr::Subquery(..) | Expr::Invoked(_) | Expr::NextValue(_)) {
                return false;
            }
            e.for_each_child(&mut |child| work.push(child));
        }
        true
    }
}
