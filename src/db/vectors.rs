//! \[EXTENSION\] VECTOR built in, and its plug-ins (RULES.md D93). Every
//! database is given the type and its functions as it is made. Distance
//! metrics (`VectorMetric`) and quantizers (`Quantizer`) are built in and
//! registered (`Database::register_metric`, `register_quantizer`).
//! VECTOR_DISTANCE names a metric (vector_standard §6.1 R6.2). A vector
//! index names a metric and a quantizer (§10.2), and names a distance
//! function of a schema as `DISTANCE schema.udf_name`.
//!
//! The registries are shared, as full text's rankings are, and not copied
//! with each change of the database's state. The functions of VECTOR and
//! the vector index methods are made as the database is. They see a metric
//! registered later at their next call.

use std::sync::{Arc, PoisonError, RwLock, Weak};

use super::{Database, State};
use crate::catalog::{ColumnDesc, SqlRoutineDesc};
use crate::diagnostics::Extension;
use crate::disk::buffer::{BufferPool, FileId};
use crate::error::{Code, Result, SqlError};
use crate::index::IndexMethod;
use crate::kernels::Kernels;
use crate::lexer::authorization_identifier;
use crate::plugin::retired::Retired;
use crate::value::CompOp;
use crate::vector::metric::{Metrics, VectorMetric, metric_named};
use crate::vector::quantizer::{Quantizer, Quantizers, built_in_quantizers, quantizer_named};

/// The metrics and quantizers registered, beside the built-in.
#[derive(Clone, Default)]
pub(crate) struct SharedVectors {
    /// The metrics registered by the host program.
    metrics: Arc<RwLock<Vec<Arc<dyn VectorMetric>>>>,
    /// The quantizers registered by the host program.
    quantizers: Arc<RwLock<Vec<Arc<dyn Quantizer>>>>,
    /// \[EXTENSION\] The metrics of extensions, held by the states that
    /// hold their extensions, newest last, and retired as a drop is
    /// published (RULES.md D169).
    extension: Arc<RwLock<Vec<Weak<dyn VectorMetric>>>>,
    /// \[EXTENSION\] The quantizers of extensions, held the same way
    /// (RULES.md D169).
    extension_quantizers: Arc<RwLock<Vec<Weak<dyn Quantizer>>>>,
    /// \[DESIGN\] The kernels registered, which the built-in metrics sum
    /// on (RULES.md D571). With none they sum on the portable ones.
    kernels: Arc<RwLock<Option<Arc<dyn Kernels>>>>,
}

impl SharedVectors {
    /// Every metric, the built-in first, as they are registered when it is
    /// called. VECTOR_DISTANCE and a vector index read this.
    pub(crate) fn metrics(&self) -> Metrics {
        let (shared, extension) = (Arc::clone(&self.metrics), Arc::clone(&self.extension));
        let kernels = Arc::clone(&self.kernels);
        Arc::new(move || {
            let held = kernels.read().unwrap_or_else(PoisonError::into_inner).clone();
            let mut all = crate::vector::metric::built_in_on(held.as_ref());
            all.extend(shared.read().unwrap_or_else(PoisonError::into_inner).iter().cloned());
            // The newest first, so an extension made again at commit is found as made.
            all.extend(extension.read().unwrap_or_else(PoisonError::into_inner).iter().rev().filter_map(Weak::upgrade));
            all
        })
    }

    /// \[DESIGN\] Sums the built-in metrics on `kernels`, the database's
    /// registered set, from their next call (RULES.md D571).
    pub(crate) fn use_kernels(&self, kernels: Arc<dyn Kernels>) {
        *self.kernels.write().unwrap_or_else(PoisonError::into_inner) = Some(kernels);
    }

    /// \[EXTENSION\] Adds `metric`, an extension's, held weakly. It is found
    /// by name while a state holds its extension, until its drop is
    /// published (RULES.md D169).
    pub(crate) fn add_extension_metric(&self, metric: &Arc<dyn VectorMetric>) {
        let mut all = self.extension.write().unwrap_or_else(PoisonError::into_inner);
        all.retain(|m| m.strong_count() > 0);
        all.push(Arc::downgrade(metric));
    }

    /// Whether a metric of `name` is built in or registered, not of an
    /// extension.
    pub(crate) fn registered_metric(&self, name: &str) -> bool {
        let builtin = crate::vector::metric::built_in_metrics()().into_iter().any(|m| m.name().eq_ignore_ascii_case(name));
        builtin || self.metrics.read().unwrap_or_else(PoisonError::into_inner).iter().any(|m| m.name().eq_ignore_ascii_case(name))
    }

    /// Every quantizer, the built-in first, as they are registered when it
    /// is called.
    pub(crate) fn quantizers(&self) -> Quantizers {
        let (shared, extension) = (Arc::clone(&self.quantizers), Arc::clone(&self.extension_quantizers));
        let builtin = built_in_quantizers();
        Arc::new(move || {
            let mut all = builtin();
            all.extend(shared.read().unwrap_or_else(PoisonError::into_inner).iter().cloned());
            all.extend(extension.read().unwrap_or_else(PoisonError::into_inner).iter().rev().filter_map(Weak::upgrade));
            all
        })
    }

    /// \[EXTENSION\] Adds `quantizer`, an extension's, held weakly
    /// (RULES.md D169).
    pub(crate) fn add_extension_quantizer(&self, quantizer: &Arc<dyn Quantizer>) {
        let mut all = self.extension_quantizers.write().unwrap_or_else(PoisonError::into_inner);
        all.retain(|q| q.strong_count() > 0);
        all.push(Arc::downgrade(quantizer));
    }

    /// \[EXTENSION\] Drops the metrics and quantizers of extensions whose
    /// drop is published (`plugin/retired.rs`).
    pub(crate) fn retire(&self, retired: &Retired) {
        retired.sweep(&mut self.extension.write().unwrap_or_else(PoisonError::into_inner));
        retired.sweep(&mut self.extension_quantizers.write().unwrap_or_else(PoisonError::into_inner));
    }

    /// Whether a quantizer of `name` is built in or registered, not of an
    /// extension.
    pub(crate) fn registered_quantizer(&self, name: &str) -> bool {
        let builtin = built_in_quantizers()().into_iter().any(|q| q.name().eq_ignore_ascii_case(name));
        builtin || self.quantizers.read().unwrap_or_else(PoisonError::into_inner).iter().any(|q| q.name().eq_ignore_ascii_case(name))
    }

    /// Registers `metric`, unless a metric of its name is found already or
    /// it measures no format.
    fn add_metric(&self, metric: Arc<dyn VectorMetric>) -> Result<()> {
        if metric_named(&self.metrics(), metric.name()).is_some() {
            return Err(SqlError::new(Code::Api, format!("[EXTENSION] a metric {} is registered already", metric.name())));
        }
        if metric.formats().is_empty() {
            return Err(SqlError::new(Code::Api, format!("[EXTENSION] the metric {} measures no format", metric.name())));
        }
        self.metrics.write().unwrap_or_else(PoisonError::into_inner).push(metric);
        Ok(())
    }

    /// Registers `quantizer`, unless a quantizer of its name is found
    /// already.
    fn add_quantizer(&self, quantizer: Arc<dyn Quantizer>) -> Result<()> {
        if quantizer_named(&self.quantizers(), quantizer.name()).is_some() {
            return Err(SqlError::new(Code::Api, format!("[EXTENSION] a quantizer {} is registered already", quantizer.name())));
        }
        self.quantizers.write().unwrap_or_else(PoisonError::into_inner).push(quantizer);
        Ok(())
    }
}

/// Checks that the columns `keyed` of index `name` of method `m` are of
/// types it keys (`IndexMethod::check_columns`). By default these are
/// values grouped, as keys are [ISO/IEC 9075-2:2023 §9.12 SR3]. For an XML
/// method it is one XML column (RULES.md D106). \[EXTENSION\] They are no
/// vectors if `m` keys by value, by `=` or an order, because a vector has
/// neither (vector_standard §17, RULES.md D93). A method of its own
/// search, such as a vector index, keys them.
///
/// # Errors
///
/// SQLCODE -103 if one is not, or is a vector; -900 as the method says.
pub(super) fn keyed_by<'a>(m: &dyn IndexMethod, keyed: impl Iterator<Item = &'a ColumnDesc>, name: &str) -> Result<()> {
    let what = format!("index {name}");
    let types: Vec<_> = keyed.map(|column| column.data_type.clone()).collect();
    m.check_columns(&types, &what)?;
    if !m.supports(CompOp::Eq) {
        return Ok(());
    }
    types.iter().try_for_each(|t| crate::binder::orderless_operand(t, &what))
}

/// \[EXTENSION\] Checks that the routine `desc`, if a distance function of
/// SQL (vector_standard §8), is one. Its body binds over its two vectors to
/// a number. Its name is no metric's built in or registered, which
/// VECTOR_DISTANCE would otherwise name in its place.
///
/// # Errors
///
/// SQLCODE -103 if its body is no number of them or it is named as a
/// metric is.
pub(super) fn distance_defined(st: &State, desc: &SqlRoutineDesc) -> Result<()> {
    if desc.distance.is_none() {
        return Ok(());
    }
    crate::binder::sql_metric(st, desc)?;
    let metrics = st.vectors.metrics();
    let qualified = format!("{}.{}", desc.name.auth, desc.name.ident);
    if let Some(m) = [desc.name.ident.as_str(), &qualified].into_iter().find(|n| metric_named(&metrics, n).is_some()) {
        let message = format!("[EXTENSION] a distance function is named as no metric is, and {m} is one");
        return Err(SqlError::new(Code::SyntaxRule, message));
    }
    Ok(())
}

/// Whether `name` is a regular identifier in upper case, as a plug-in's
/// name a statement writes as a key word must be.
fn upper_identifier(name: &str) -> bool {
    authorization_identifier(name).ok().as_deref() == Some(name)
}

/// Whether `name` may name a metric. It is a regular identifier in upper
/// case, or two joined by a period. The two are a distance function's
/// schema and its own name, as `DISTANCE schema.udf_name` writes it
/// (vector_standard §10.2).
fn metric_name(name: &str) -> bool {
    match name.split_once('.') {
        Some((schema, own)) => upper_identifier(schema) && upper_identifier(own),
        None => upper_identifier(name),
    }
}

impl State {
    /// \[EXTENSION\] The functions of VECTOR, built in as full text's are
    /// (RULES.md D93). VECTOR_DISTANCE names every metric registered when
    /// it is called.
    pub(super) fn vector_functions(&mut self) {
        let metrics = self.vectors.metrics();
        // No function has the name of another built-in function, so none
        // is refused. The unit test `every_vector_function_is_registered`
        // shows it, as a database being built has no error to give.
        for f in crate::vector::functions_with(&metrics) {
            let _ = self.functions.add_scalar(f);
        }
        for f in crate::vector::aggregates() {
            let _ = self.functions.add_aggregate(f);
        }
    }
}

impl Database {
    /// \[EXTENSION\] Registers a distance metric, which VECTOR_DISTANCE
    /// and a vector index then name (vector_standard §6.1 R6.2, §10.2,
    /// RULES.md D93). Its name is a regular identifier in upper case, or a
    /// distance function's, a schema's name and its own joined by a
    /// period, which an index names by `DISTANCE schema.udf_name`. Its
    /// contract is `VectorMetric`'s. VECTOR_DISTANCE refuses a result that
    /// breaks it with SQLCODE -910.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if its name is not so written, it measures no format,
    /// or a metric of its name is built in or registered already.
    pub fn register_metric(&self, metric: Box<dyn VectorMetric>) -> Result<()> {
        let metric: Arc<dyn VectorMetric> = Arc::from(metric);
        let name = metric.name().to_owned();
        if !metric_name(&name) {
            let message = format!("[EXTENSION] a metric is named by a regular identifier in upper case, or schema.name, not {name}");
            return self.registered((Extension::Metric, &name), Err(SqlError::new(Code::Api, message)));
        }
        let done = self.snapshot().and_then(|st| st.vectors.add_metric(metric));
        self.registered((Extension::Metric, &name), done)
    }

    /// \[EXTENSION\] Registers a quantizer, which a vector index then names
    /// to compress its vectors (vector_standard §7.2, RULES.md D93). Its
    /// contract is `Quantizer`'s.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if its name is no regular identifier in upper case, or
    /// a quantizer of its name is built in or registered already.
    pub fn register_quantizer(&self, quantizer: Box<dyn Quantizer>) -> Result<()> {
        let quantizer: Arc<dyn Quantizer> = Arc::from(quantizer);
        let name = quantizer.name().to_owned();
        if !upper_identifier(&name) {
            let message = format!("[EXTENSION] a quantizer is named by a regular identifier in upper case, not {name}");
            return self.registered((Extension::Quantizer, &name), Err(SqlError::new(Code::Api, message)));
        }
        let done = self.snapshot().and_then(|st| st.vectors.add_quantizer(quantizer));
        self.registered((Extension::Quantizer, &name), done)
    }

    /// Registers the vector index methods over the file `file` of `pool`,
    /// of the database's metrics and quantizers.
    pub(super) fn register_vector_methods(&self, pool: &Arc<BufferPool>, file: FileId) -> Result<()> {
        let st = self.snapshot()?;
        let (plugins, rankings) = ((st.vectors.metrics(), st.vectors.quantizers()), st.rankings.closure());
        drop(st);
        crate::index::vector::vector_methods(pool, file, &plugins, &rankings).into_iter().try_for_each(|m| self.register_index_method(m))
    }
}

#[cfg(test)]
mod tests;
