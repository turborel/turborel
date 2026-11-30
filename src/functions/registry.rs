//! The functions a database knows, by name (RULES.md D53, D74). They are
//! scalar functions, each alone of its name or one of overloads told apart
//! by the types of their parameters, and aggregate functions, the standard
//! set functions among them.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::builtin::{Procedure, TableFunction};
use super::{
    AggregateFunction, AggregateRef, Avg, Count, Extreme, ScalarFunction, ScalarRef, Sum, Truths, any_value, numeric, statistics, strings,
    trim,
};
use crate::error::{Code, Result, fail};
use crate::fulltext::matches::TextMatches;
use crate::value::DataType;
use crate::value::precedence::told_apart;

/// The functions a database knows, by name. Scalar and aggregate names never
/// overlap, and the scalar functions of a name are kept in the order they
/// were registered.
#[derive(Clone)]
pub struct Registry {
    scalars: HashMap<String, Vec<ScalarRef>>,
    aggregates: HashMap<String, AggregateRef>,
    /// The standard COUNT, MAX, MIN, SUM and AVG, in `Standard`'s order,
    /// which a plug-in of its name may replace.
    standard: [AggregateRef; 5],
    /// \[EXTENSION\] The table functions and procedures written in Rust,
    /// by name (`functions/builtin.rs`).
    tables: HashMap<String, Arc<dyn TableFunction>>,
    procedures: HashMap<String, Arc<dyn Procedure>>,
    /// \[DESIGN\] The kernels the set functions and filters over batches
    /// run on (`kernels.rs`, RULES.md D354). They are the portable ones
    /// unless the database is given others.
    kernels: Arc<dyn crate::kernels::Kernels>,
    /// \[DESIGN\] The seed groupings hash their keys by, drawn at random as
    /// the database opens (RULES.md D357).
    seed: crate::exec::Seed,
    /// \[DESIGN\] (RULES.md D1509) The names of the scalar functions
    /// plug-ins registered, which no part sent to another member calls.
    plugins: HashSet<String>,
}

/// A set function a `Registry` holds as the standard defines it, no
/// plug-in of its name [ISO/IEC 9075:1992 §6.5].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Standard {
    /// COUNT.
    Count,
    /// MAX.
    Max,
    /// MIN.
    Min,
    /// SUM.
    Sum,
    /// AVG.
    Avg,
}

/// The built-in functions beyond the string and numeric ones. They are
/// TEXT_MATCHES (`fulltext/matches.rs`), the routines of SQL/MM Full-Text
/// (`fulltext/types.rs`, RULES.md D87), and those the comments below name.
fn words() -> Vec<Arc<dyn ScalarFunction>> {
    let mut words: Vec<Arc<dyn ScalarFunction>> = vec![Arc::new(TextMatches)];
    words.extend(crate::fulltext::types::functions());
    // [EXTENSION] JSON_CONTAINS, which a json index answers too.
    words.push(Arc::new(super::JsonContains));
    // [EXTENSION] SCN_TO_TIMESTAMP and TIMESTAMP_TO_SCN, of AS OF SCN.
    words.extend(super::scn::functions());
    // [EXTENSION] UUID_V4 and UUID_V7 (RULES.md D182, D183).
    words.extend(crate::value::types::uuid::generate::functions());
    // [ISO/IEC 13249-3:2016 (DIS, SC32 N2593)] The routines of SQL/MM
    // Spatial (RULES.md D120).
    words.extend(crate::geometry::functions());
    // [§15] Those of linear referencing. A name both a geometry routine's
    // and one of these is one function, which takes the other's calls.
    crate::spatial::lr::sql::with_functions(words)
}

impl Registry {
    /// A registry holding the functions built in. They are the five SQL-86
    /// set functions, EVERY, ANY, SOME and ANY_VALUE [ISO/IEC 9075-2:2023
    /// §10.9], the string functions of SQL-92 [ISO/IEC 9075:1992 §6.6,
    /// §6.7, §6.13], and Feature T621's numeric value functions [ISO/IEC
    /// 9075-2:2023 §6.31] and statistical set functions [§10.9]. Beside
    /// them are TEXT_MATCHES \[EXTENSION\], which a full-text index answers
    /// (RULES.md D86), the functions `words` gathers, the XML name
    /// functions, and the table functions and procedures of SQL/MM Spatial.
    pub fn with_set_functions() -> Registry {
        let standard = [
            AggregateRef(Arc::new(Count)),
            AggregateRef(Arc::new(Extreme { max: true })),
            AggregateRef(Arc::new(Extreme { max: false })),
            AggregateRef(Arc::new(Sum)),
            AggregateRef(Arc::new(Avg)),
        ];
        // Of a name, each function that declares its parameter types is
        // kept, as SQL/MM Spatial's of several types do. Else the last is.
        let mut scalars: HashMap<String, Vec<ScalarRef>> = HashMap::new();
        let all = strings::functions().into_iter().chain(trim::functions()).chain(numeric::functions()).chain(words());
        for f in all.chain(super::xml::name_functions()) {
            let of_name = scalars.entry(f.name().to_string()).or_default();
            if f.parameter_types().is_none() || of_name.iter().any(|g| g.0.parameter_types().is_none()) {
                of_name.clear();
            }
            of_name.push(ScalarRef(f));
        }
        let truths = [Truths::EVERY, Truths::ANY, Truths::SOME].map(|t| AggregateRef(Arc::new(t)));
        let any_value = [AggregateRef(Arc::new(any_value::AnyValue))];
        let statistics = statistics::functions().into_iter().map(AggregateRef).collect::<Vec<_>>();
        let aggregates =
            standard.iter().chain(&truths).chain(&any_value).chain(&statistics).map(|f| (f.0.name().to_string(), f.clone())).collect();
        let procedures = crate::geometry::procedures()
            .into_iter()
            .chain(crate::spatial::topology::sql::procedures())
            .chain(crate::spatial::lr::sql::procedures())
            .chain(crate::spatial::network::sql::procedures())
            .map(|p| (p.name().to_owned(), p))
            .collect();
        let tables = crate::geometry::table_functions()
            .into_iter()
            .chain(crate::spatial::topology::sql::tables())
            .chain(crate::spatial::network::sql::tables())
            .chain(crate::spatial::paths::sql::tables())
            .map(|f| (f.name().to_owned(), f))
            .collect();
        let kernels: Arc<dyn crate::kernels::Kernels> = Arc::new(crate::kernels::Portable);
        Registry { scalars, aggregates, standard, tables, procedures, kernels, seed: crate::exec::Seed::default(), plugins: HashSet::new() }
    }

    /// The kernels batches run on.
    pub(crate) fn kernels(&self) -> &dyn crate::kernels::Kernels {
        &*self.kernels
    }

    /// The kernels batches run on, shared, for what holds them past a call.
    pub(crate) fn kernels_shared(&self) -> Arc<dyn crate::kernels::Kernels> {
        Arc::clone(&self.kernels)
    }

    /// The seed groupings hash their keys by (RULES.md D357).
    pub(crate) fn seed(&self) -> &crate::exec::Seed {
        &self.seed
    }

    /// Hashes by `seed` from now on, in place of the one drawn at random.
    #[cfg(test)]
    pub(crate) fn set_seed(&mut self, seed: crate::exec::Seed) {
        self.seed = seed;
    }

    /// Runs batches on `kernels` from now on.
    pub(crate) fn set_kernels(&mut self, kernels: Arc<dyn crate::kernels::Kernels>) {
        self.kernels = kernels;
    }

    /// Adds a scalar function. Of a name already a scalar function's, a
    /// standard one's too, it adds one more only if each declares the types
    /// of its parameters and no call could invoke two of them alike [ISO/IEC
    /// 9075-2:2023 §11.60 SR20b] (RULES.md D53, D74).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the name is an aggregate function's (a call could not
    /// tell which is meant), or a scalar function's and not so told apart.
    pub fn add_scalar(&mut self, f: Arc<dyn ScalarFunction>) -> Result<()> {
        let name = f.name().to_string();
        if self.aggregates.contains_key(&name) {
            return fail(Code::Api, format!("[EXTENSION] {name} is already an aggregate function; a name cannot be both"));
        }
        if let Some(others) = self.scalars.get(&name) {
            let theirs: Option<Vec<Vec<DataType>>> = others.iter().map(|o| o.0.parameter_types()).collect();
            let (Some(mine), Some(theirs)) = (f.parameter_types(), theirs) else {
                return fail(
                    Code::Api,
                    format!(
                        "[EXTENSION] {name} is already a scalar function, and is not replaced, as one of them declares no parameter types"
                    ),
                );
            };
            if !told_apart(&mine, &theirs.iter().map(Vec::as_slice).collect::<Vec<_>>()) {
                return fail(
                    Code::Api,
                    format!("[EXTENSION] [ISO/IEC 9075-2:2023 §11.60 SR20b] {name} has a function no call could tell from this one"),
                );
            }
        }
        self.scalars.entry(name).or_default().push(ScalarRef(f));
        Ok(())
    }

    /// Adds or replaces an aggregate function, including the five set functions.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the name is a scalar function's.
    pub fn add_aggregate(&mut self, f: Arc<dyn AggregateFunction>) -> Result<()> {
        let name = f.name().to_string();
        if self.scalars.contains_key(&name) {
            return fail(Code::Api, format!("[EXTENSION] {name} is already a scalar function; a name cannot be both"));
        }
        self.aggregates.insert(name, AggregateRef(f));
        Ok(())
    }

    /// \[EXTENSION\] Adds a table function.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if one of its name is there.
    pub fn add_table(&mut self, f: Arc<dyn TableFunction>) -> Result<()> {
        let name = f.name().to_owned();
        if self.tables.contains_key(&name) {
            return fail(Code::Api, format!("[EXTENSION] {name} is already a table function"));
        }
        self.tables.insert(name, f);
        Ok(())
    }

    /// \[EXTENSION\] Adds a procedure.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if one of its name is there.
    pub fn add_procedure(&mut self, p: Arc<dyn Procedure>) -> Result<()> {
        let name = p.name().to_owned();
        if self.procedures.contains_key(&name) {
            return fail(Code::Api, format!("[EXTENSION] {name} is already a procedure"));
        }
        self.procedures.insert(name, p);
        Ok(())
    }

    /// \[EXTENSION\] Takes away the scalar function `f`, the very one
    /// added, as an extension dropped takes its own (RULES.md D169).
    pub fn remove_scalar(&mut self, f: &Arc<dyn ScalarFunction>) {
        let name = f.name().to_owned();
        if let Some(all) = self.scalars.get_mut(&name) {
            all.retain(|g| !std::ptr::addr_eq(Arc::as_ptr(&g.0), Arc::as_ptr(f)));
            if all.is_empty() {
                self.scalars.remove(&name);
            }
        }
    }

    /// \[DESIGN\] Takes away every scalar function named `name`, as one
    /// registered in their place replaces them (RULES.md D191).
    pub fn remove_scalars(&mut self, name: &str) {
        self.scalars.remove(name);
    }

    /// \[EXTENSION\] Takes away the aggregate function `f`, the very one
    /// added (RULES.md D169).
    pub fn remove_aggregate(&mut self, f: &Arc<dyn AggregateFunction>) {
        if self.aggregates.get(f.name()).is_some_and(|g| std::ptr::addr_eq(Arc::as_ptr(&g.0), Arc::as_ptr(f))) {
            self.aggregates.remove(f.name());
        }
    }

    /// \[EXTENSION\] Takes away the table function `f`, the very one added
    /// (RULES.md D169).
    pub fn remove_table(&mut self, f: &Arc<dyn TableFunction>) {
        if self.tables.get(f.name()).is_some_and(|g| std::ptr::addr_eq(Arc::as_ptr(g), Arc::as_ptr(f))) {
            self.tables.remove(f.name());
        }
    }

    /// \[EXTENSION\] Takes away the procedure `p`, the very one added
    /// (RULES.md D169).
    pub fn remove_procedure(&mut self, p: &Arc<dyn Procedure>) {
        if self.procedures.get(p.name()).is_some_and(|g| std::ptr::addr_eq(Arc::as_ptr(g), Arc::as_ptr(p))) {
            self.procedures.remove(p.name());
        }
    }

    /// The table function named `name`, if there is one.
    pub fn table(&self, name: &str) -> Option<Arc<dyn TableFunction>> {
        self.tables.get(name).cloned()
    }

    /// The procedure named `name`, if there is one.
    pub fn procedure(&self, name: &str) -> Option<Arc<dyn Procedure>> {
        self.procedures.get(name).cloned()
    }

    /// Each function registered that declares settings (RULES.md D36).
    pub(crate) fn configurables(&self) -> impl Iterator<Item = &dyn crate::settings::Configurable> {
        let scalars = self.scalars.values().flatten().filter_map(|f| f.0.configurable());
        scalars.chain(self.aggregates.values().filter_map(|f| f.0.configurable()))
    }

    /// \[DESIGN\] (RULES.md D1509) As `add_scalar`, of a plug-in's
    /// function, its name noted as a plug-in's.
    ///
    /// # Errors
    ///
    /// As `add_scalar`.
    pub(crate) fn add_plugin_scalar(&mut self, f: Arc<dyn ScalarFunction>) -> Result<()> {
        let name = f.name().to_owned();
        self.add_scalar(f)?;
        self.plugins.insert(name);
        Ok(())
    }

    /// \[DESIGN\] (RULES.md D1509) Whether a plug-in registered a scalar
    /// function named `name`.
    pub(crate) fn is_plugin(&self, name: &str) -> bool {
        self.plugins.contains(name)
    }

    /// The scalar function named `name` registered first, if one is.
    pub fn scalar(&self, name: &str) -> Option<ScalarRef> {
        self.scalars.get(name).and_then(|fs| fs.first()).cloned()
    }

    /// The scalar functions named `name`, in the order registered. There is
    /// more than one if overloaded (RULES.md D74).
    pub fn scalars(&self, name: &str) -> Vec<ScalarRef> {
        self.scalars.get(name).cloned().unwrap_or_default()
    }

    /// The aggregate function named `name`, if one is registered.
    pub fn aggregate(&self, name: &str) -> Option<AggregateRef> {
        self.aggregates.get(name).cloned()
    }

    /// Which of the standard COUNT, MAX, MIN, SUM and AVG [X3.135-1986
    /// §5.8] `f` is, if it is one, no plug-in of its name.
    pub(crate) fn standard(&self, f: &AggregateRef) -> Option<Standard> {
        let held = |at: usize| self.standard.get(at).is_some_and(|s| std::ptr::addr_eq(Arc::as_ptr(&f.0), Arc::as_ptr(&s.0)));
        [Standard::Count, Standard::Max, Standard::Min, Standard::Sum, Standard::Avg]
            .into_iter()
            .enumerate()
            .find_map(|(at, s)| held(at).then_some(s))
    }
}
