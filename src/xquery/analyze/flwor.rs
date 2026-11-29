//! The expressions that bind variables, compiled [XQuery §3.8, §3.11,
//! §3.12.2]. Each variable is a slot of the frame. It is in scope in what
//! follows its binding and not in the expression it is bound to [XQuery
//! §3.8.1].

use super::super::ast::{
    CaseClause, Direction, EmptyOrder, Flwor, FlworClause, ForBinding, OrderSpec, QName as Lexical, Quantified, Quantifier, Typeswitch,
};
use super::super::collation::Collator;
use super::super::error::{ErrorCode, error};
use super::super::plan::{Clause, FlworOp, Op, OrderKey, QuantifiedOp, TypeswitchOp};
use super::Analysis;
use super::scope::{Unprefixed, Var, display};
use crate::error::Result;
use crate::xml::QName;

impl Analysis<'_> {
    /// `name` bound to a new slot of the frame for what follows. Gives the
    /// slot.
    fn bind_new(&mut self, name: &Lexical) -> Result<usize> {
        let expanded = self.scope.name(name, Unprefixed::None)?;
        Ok(self.bind_slot(expanded))
    }

    /// The expanded QName `name` bound to a new slot of the frame for what
    /// follows. Gives the slot.
    fn bind_slot(&mut self, name: QName) -> usize {
        let slot = self.scope.slot();
        self.scope.bind(name, Var::Local(slot));
        slot
    }

    /// The expanded QNames of the variable and the positional variable of
    /// `b`, which differ \[err:XQST0089\] [XQuery §3.8.1].
    fn for_names(&self, b: &ForBinding) -> Result<(QName, Option<QName>)> {
        let var = self.scope.name(&b.var, Unprefixed::None)?;
        let position = b.position.as_ref().map(|p| self.scope.name(p, Unprefixed::None)).transpose()?;
        if position.as_ref().is_some_and(|p| p.same(&var)) {
            let why = format!("a for clause names its variable and its positional variable ${} [XQuery §3.8.1]", display(&var));
            return Err(error(ErrorCode::XQST0089, &why));
        }
        Ok((var, position))
    }

    /// A FLWOR expression [XQuery §3.8]. Its variables are in scope within
    /// it alone.
    pub(super) fn flwor(&mut self, f: &Flwor) -> Result<Op> {
        let mark = self.scope.bound();
        let compiled = self.flwor_op(f);
        self.scope.unbind_to(mark);
        compiled.map(|op| Op::Flwor(Box::new(op)))
    }

    /// The clauses of a FLWOR expression, each binding its variables for
    /// what follows, then its where, order by and return clauses.
    fn flwor_op(&mut self, f: &Flwor) -> Result<FlworOp> {
        let mut clauses = Vec::new();
        for clause in &f.clauses {
            self.clause(clause, &mut clauses)?;
        }
        let condition = f.condition.as_ref().map(|c| self.expr(c)).transpose()?;
        let order = match &f.order_by {
            Some(order_by) => order_by.specs.iter().map(|s| self.order_spec(s)).collect::<Result<Vec<_>>>()?,
            None => Vec::new(),
        };
        let result = self.expr(&f.result)?;
        Ok(FlworOp { clauses, condition, order, result })
    }

    /// The variables of `clause` compiled into `out`, each bound after its
    /// expression [XQuery §3.8.1].
    fn clause(&mut self, clause: &FlworClause, out: &mut Vec<Clause>) -> Result<()> {
        match clause {
            FlworClause::For(bindings) => {
                for b in bindings {
                    let input = self.expr(&b.input)?;
                    let declared = b.declared.as_ref().map(|t| self.sequence_type(t)).transpose()?;
                    let (var, position) = self.for_names(b)?;
                    let slot = self.bind_slot(var);
                    let position = position.map(|p| self.bind_slot(p));
                    out.push(Clause::For(slot, position, declared, input));
                }
            }
            FlworClause::Let(bindings) => {
                for b in bindings {
                    let value = self.expr(&b.value)?;
                    let declared = b.declared.as_ref().map(|t| self.sequence_type(t)).transpose()?;
                    let slot = self.bind_new(&b.var)?;
                    out.push(Clause::Let(slot, declared, value));
                }
            }
        }
        Ok(())
    }

    /// An order spec [XQuery §3.8.3]. Its collation is one statically known
    /// \[err:XQST0076\], else the default. The empty sequence orders where
    /// it is written to, else by the default order for empty sequences.
    fn order_spec(&mut self, spec: &OrderSpec) -> Result<OrderKey> {
        let key = self.expr(&spec.key)?;
        let collation = match &spec.collation {
            Some(uri) => {
                let Some(found) = Collator::named(uri, self.env.collations) else {
                    return Err(error(ErrorCode::XQST0076, &format!("no statically known collation is '{uri}' [XQuery §3.8.3]")));
                };
                (found, true)
            }
            None => (self.settings.collation.clone(), false),
        };
        let empty_greatest = spec.empty.map_or(self.empty_greatest, |e| e == EmptyOrder::Greatest);
        Ok(OrderKey { key, descending: spec.direction == Some(Direction::Descending), empty_greatest, collation })
    }

    /// A quantified expression [XQuery §3.11]. Its variables are in scope
    /// within it alone.
    pub(super) fn quantified(&mut self, q: &Quantified) -> Result<Op> {
        let mark = self.scope.bound();
        let compiled = self.quantified_op(q);
        self.scope.unbind_to(mark);
        compiled.map(|op| Op::Quantified(Box::new(op)))
    }

    /// The variables of a quantified expression, each bound for what
    /// follows, then its test.
    fn quantified_op(&mut self, q: &Quantified) -> Result<QuantifiedOp> {
        let mut bindings = Vec::new();
        for b in &q.bindings {
            let input = self.expr(&b.input)?;
            let declared = b.declared.as_ref().map(|t| self.sequence_type(t)).transpose()?;
            let slot = self.bind_new(&b.var)?;
            bindings.push((slot, declared, input));
        }
        let test = self.expr(&q.test)?;
        Ok(QuantifiedOp { every: q.quantifier == Quantifier::Every, bindings, test })
    }

    /// A typeswitch expression [XQuery §3.12.2]. Each clause's variable is
    /// in scope in its clause alone.
    pub(super) fn typeswitch(&mut self, t: &Typeswitch) -> Result<Op> {
        let operand = self.expr(&t.operand)?;
        let cases = t.cases.iter().map(|c| self.case(c)).collect::<Result<Vec<_>>>()?;
        let default = self.scoped(t.default_var.as_ref(), |a| a.expr(&t.default))?;
        Ok(Op::Typeswitch(Box::new(TypeswitchOp { operand, cases, default })))
    }

    /// A case clause of a typeswitch.
    fn case(&mut self, c: &CaseClause) -> Result<(Option<usize>, super::super::types::SeqType, Op)> {
        let matches = self.sequence_type(&c.matches)?;
        let (slot, result) = self.scoped(c.var.as_ref(), |a| a.expr(&c.result))?;
        Ok((slot, matches, result))
    }

    /// `compile` with `var`, if any, bound to a new slot within it.
    fn scoped(&mut self, var: Option<&Lexical>, compile: impl FnOnce(&mut Self) -> Result<Op>) -> Result<(Option<usize>, Op)> {
        let mark = self.scope.bound();
        let slot = var.map(|v| self.bind_new(v)).transpose();
        let compiled = slot.and_then(|slot| compile(self).map(|op| (slot, op)));
        self.scope.unbind_to(mark);
        compiled
    }
}
