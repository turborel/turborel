//! \[EXTENSION\] Functions registered with the database, as plug-ins
//! (`functions.rs`). Each has its settings declared and their values told
//! it (`Configurable`, RULES.md D36).

use std::sync::Arc;

use super::Database;
use crate::diagnostics::Extension;
use crate::error::Result;
use crate::functions::builtin::{Procedure, TableFunction};
use crate::functions::{AggregateFunction, ScalarFunction};
use crate::xquery::XQueryFunction;

impl Database {
    /// \[EXTENSION\] Register a scalar function. Callable from sessions that
    /// take calls of registered functions (SQL.FUNCTION_CALLS ON, the default).
    /// Of a name already a scalar function's, it is one more, overloading
    /// it, only if each declares the types of its parameters and no call
    /// could invoke two of them alike (RULES.md D74); they share the
    /// settings under the name, each setting as the first to declare it
    /// declared it.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if an aggregate function has the same name, or a
    /// scalar function, a standard one too, and the two are not so told
    /// apart, as none is replaced (RULES.md D53); or if a setting it
    /// declares is refused (D36).
    pub fn register_scalar_function(&self, f: Box<dyn ScalarFunction>) -> Result<()> {
        let (name, f): (String, Arc<dyn ScalarFunction>) = (f.name().to_owned(), Arc::from(f));
        let done = self.change(|st| {
            st.declare_plugin(&name, f.configurable())?;
            st.functions.add_plugin_scalar(Arc::clone(&f))
        });
        self.registered((Extension::Function, &name), done.and_then(|()| self.tell_plugin(f.configurable())))
    }

    /// \[DESIGN\] Registers the scalar function `f` in place of every scalar
    /// function of its name. A server registers its own, QUERY_ATTRIBUTE
    /// (RULES.md D191), so again when it serves the database again.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if an aggregate function has its name, or a setting it
    /// declares is refused (D36).
    pub fn replace_scalar_function(&self, f: Box<dyn ScalarFunction>) -> Result<()> {
        let (name, f): (String, Arc<dyn ScalarFunction>) = (f.name().to_owned(), Arc::from(f));
        let done = self.change(|st| {
            st.declare_plugin(&name, f.configurable())?;
            st.functions.remove_scalars(&name);
            st.functions.add_plugin_scalar(Arc::clone(&f))
        });
        self.registered((Extension::Function, &name), done.and_then(|()| self.tell_plugin(f.configurable())))
    }

    /// \[EXTENSION\] Register an aggregate. Registering COUNT, SUM, AVG, MAX or
    /// MIN replaces that set function's implementation [X3.135-1986 §5.8];
    /// any other name is callable only through the function call syntax.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a scalar function has the same name, or a setting it
    /// declares is refused (RULES.md D36).
    pub fn register_aggregate_function(&self, f: Box<dyn AggregateFunction>) -> Result<()> {
        let (name, f): (String, Arc<dyn AggregateFunction>) = (f.name().to_owned(), Arc::from(f));
        let done = self.change(|st| {
            st.declare_plugin(&name, f.configurable())?;
            st.functions.add_aggregate(Arc::clone(&f))
        });
        self.registered((Extension::Function, &name), done.and_then(|()| self.tell_plugin(f.configurable())))
    }

    /// \[EXTENSION\] Register a function a query of XQuery calls by its
    /// expanded QName and arity, or declares `external` [XQuery §3.1.5,
    /// §4.15], in the library every query compiled from now on is analyzed
    /// with (`xquery::XQueryFunction`); its settings declared under its
    /// local name, as `Configurable` declares them (RULES.md D36).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it is in no namespace, or a function of its name
    /// takes an arity it takes, a built-in one too, as none is replaced so
    /// no query's calls change under it; or if a setting it declares is
    /// refused (D36).
    pub fn register_xquery_function(&self, f: Box<dyn XQueryFunction>) -> Result<()> {
        let f: Arc<dyn XQueryFunction> = Arc::from(f);
        let name = f.name().local.to_string();
        let done = self.change(|st| {
            st.declare_plugin(&name, f.configurable())?;
            st.xquery_functions.add(Arc::clone(&f))
        });
        self.registered((Extension::XQueryFunction, &name), done.and_then(|()| self.tell_plugin(f.configurable())))
    }

    /// \[EXTENSION\] Register a table function written in Rust, invoked
    /// as `TABLE(f(args))` in a FROM clause (`functions/builtin.rs`).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a table function of its name is registered.
    pub fn register_table_function(&self, f: Box<dyn TableFunction>) -> Result<()> {
        let (name, f): (String, Arc<dyn TableFunction>) = (f.name().to_owned(), Arc::from(f));
        let done = self.change(|st| st.functions.add_table(Arc::clone(&f)));
        self.registered((Extension::Function, &name), done)
    }

    /// \[EXTENSION\] Register a procedure written in Rust, invoked by
    /// CALL of its name, unqualified, in the caller's transaction
    /// (`functions/builtin.rs`).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a procedure of its name is registered.
    pub fn register_procedure(&self, p: Box<dyn Procedure>) -> Result<()> {
        let (name, p): (String, Arc<dyn Procedure>) = (p.name().to_owned(), Arc::from(p));
        let done = self.change(|st| st.functions.add_procedure(Arc::clone(&p)));
        self.registered((Extension::Function, &name), done)
    }
}
