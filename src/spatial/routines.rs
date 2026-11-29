//! [ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §11.3, §12.3] What the
//! routines that change a topology and those that change a network share.
//! Each is a procedure written in Rust (RULES.md D125). Those the text
//! defines as procedures are invoked by CALL. Those it defines as
//! functions are invoked in a value expression that may invoke a function
//! that possibly modifies SQL-data. Each reads the views, makes its change
//! to what it read, checking in the order its Description gives, and
//! writes the rows that changed.

use std::fmt::Debug;
use std::sync::Arc;

use crate::error::Result;
use crate::functions::builtin::{Procedure, ProcedureContext};
use crate::geometry::data_type_of;
use crate::geometry::model::Kind;
use crate::value::{DataType, Decimal, Spelled, Value};

/// The type INTEGER.
pub(crate) const INTEGER: DataType = DataType::Exact { precision: 10, scale: 0, spelled: Spelled::Integer };

/// The value of integer `n`.
pub(crate) fn int_value(n: i32) -> Value {
    Value::Exact(Decimal::new(i128::from(n), 0))
}

/// A kind of parameter after the name of the topology or network.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Param {
    /// An INTEGER.
    Int,
    /// An ST_Point.
    Point,
    /// An ST_Curve.
    Curve,
    /// The name of a topology.
    Name,
    /// An ST_GeomCollection.
    Collection,
}

/// A routine of §11.3 or §12.3 that changes a topology or a network.
pub(crate) trait Routine: Copy + Send + Sync + Debug + 'static {
    /// Its name, as an identifier folds.
    fn sql_name(self) -> &'static str;

    /// Its parameters after the name of the topology or network.
    fn params(self) -> &'static [Param];

    /// Whether the text defines it as a function, of an INTEGER result.
    fn is_function(self) -> bool;

    /// The type of the name of a topology or network.
    fn name_type() -> DataType;

    /// Its run of `args` in `cx`. It gives the identifier it returns, if
    /// any.
    fn run(self, args: &[Value], cx: &mut dyn ProcedureContext) -> Result<Option<i32>>;
}

/// Each routine of `all`, built in.
pub(crate) fn procedures<R: Routine>(all: &[R]) -> Vec<Arc<dyn Procedure>> {
    all.iter().map(|r| -> Arc<dyn Procedure> { Arc::new(Builtin(*r)) }).collect()
}

/// How a topology or network of type `T` is read and written.
pub(crate) struct Store<T> {
    /// Reads it in a context by its name, for the routine whose
    /// Description is the third argument.
    pub(crate) load: fn(&mut dyn ProcedureContext, &str, &str) -> Result<T>,
    /// Writes in a context the rows that differ between the two given of
    /// the name.
    pub(crate) save: fn(&mut dyn ProcedureContext, &str, (&T, &T)) -> Result<()>,
}

/// The change `edit` makes to `name` in `cx`, read and written by
/// `store` for the routine whose Description is `rule`. It gives what
/// `edit` gives.
pub(crate) fn changed<T: Clone>(
    cx: &mut dyn ProcedureContext,
    store: &Store<T>,
    (name, rule): (&str, &str),
    edit: impl FnOnce(&mut T) -> Result<Option<i32>>,
) -> Result<Option<i32>> {
    let before = (store.load)(cx, name, rule)?;
    let mut after = before.clone();
    let made = edit(&mut after)?;
    (store.save)(cx, name, (&before, &after))?;
    Ok(made)
}

/// The type of parameter `p` of a routine `R`.
fn type_of<R: Routine>(p: Param) -> DataType {
    match p {
        Param::Int => INTEGER,
        Param::Point => data_type_of(Kind::Point),
        Param::Curve => data_type_of(Kind::Curve),
        Param::Name => R::name_type(),
        Param::Collection => data_type_of(Kind::GeomCollection),
    }
}

/// A routine as a procedure.
#[derive(Debug, Clone, Copy)]
struct Builtin<R>(R);

impl<R: Routine> Procedure for Builtin<R> {
    fn name(&self) -> &str {
        self.0.sql_name()
    }

    fn parameters(&self, count: usize) -> Option<Vec<DataType>> {
        let params = self.0.params();
        let types = || std::iter::once(R::name_type()).chain(params.iter().map(|p| type_of::<R>(*p))).collect();
        (count == params.len().saturating_add(1)).then(types)
    }

    fn returns(&self, count: usize) -> Option<DataType> {
        (self.0.is_function() && self.parameters(count).is_some()).then_some(INTEGER)
    }

    fn call(&self, args: &[Value], cx: &mut dyn ProcedureContext) -> Result<()> {
        self.0.run(args, cx).map(|_| ())
    }

    fn evaluate(&self, args: &[Value], cx: &mut dyn ProcedureContext) -> Result<Value> {
        Ok(self.0.run(args, cx)?.map_or(Value::Null, int_value))
    }
}
