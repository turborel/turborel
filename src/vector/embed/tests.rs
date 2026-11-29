//! Unit tests of embedding. They cover chunking (`vector/chunk.rs`), the
//! built-in models, the routines, and models of the catalog bound to
//! their plug-ins.

mod bind;
mod chunk;
mod hashed;
mod routines;

use std::sync::Arc;

use super::*;
use crate::db::{Database, Session};

/// The rows `sql` gives in `session`, each its values' text joined by
/// commas.
pub(super) fn rows(session: &Session, sql: &str) -> Result<Vec<String>> {
    let mut cursor = session.open_cursor(sql)?;
    let mut out = Vec::new();
    while let Some(row) = cursor.fetch()? {
        out.push(row.iter().map(ToString::to_string).collect::<Vec<_>>().join(","));
    }
    Ok(out)
}

/// A database, VECTOR and the routines of its models built in, with a
/// schema U.
pub(super) fn database() -> Database {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION U").unwrap();
    db.set_setting("SQL.FUNCTION_CALLS", &crate::value::Value::Char("ON".into())).unwrap();
    db
}

/// Verifies: [EXTENSION] (§12.1) The registry holds the built-in models,
/// finds a model by its name in any case, and refuses a second model of
/// a name and a name not in upper case.
#[test]
fn the_registry_names_its_models() {
    let models = Embedders::built_in();
    assert_eq!(models.names().unwrap(), [HASH_DENSE, HASH_SPARSE]);
    assert!(models.named("hash_dense").unwrap().is_some());
    assert!(models.named("NONE").unwrap().is_none());
    let again = models.register(Arc::new(HashedEmbedder::dense())).unwrap_err();
    assert_eq!(again.code, Code::Data);
    let lower = HashedEmbedder::new("x", 8, Layout::Dense, 1);
    assert_eq!(lower.name(), "X", "a hashed model's name is made upper case");
    models.register(Arc::new(lower)).unwrap();
    assert!(models.deterministic());
    let shape = models.named(HASH_DENSE).unwrap().unwrap().shape();
    assert_eq!(shape, ModelShape { dims: HASH_DENSE_DIMS, element: Element::Float32, layout: Layout::Dense });
    assert!(shape.data_type().is_ok());
}

/// A model whose answers may vary, as a remote one's may.
struct Varying;

impl Embedder for Varying {
    fn name(&self) -> &'static str {
        "VARYING"
    }
    fn shape(&self) -> ModelShape {
        ModelShape { dims: 2, element: Element::Float32, layout: Layout::Dense }
    }
    fn deterministic(&self) -> bool {
        false
    }
    fn embed(&self, texts: &[&str]) -> Result<Vec<Vector>> {
        texts.iter().map(|_| Vector::dense(Element::Float32, vec![1.0_f64, 0.0_f64])).collect()
    }
}

/// Verifies: [EXTENSION] (§12.1, RULES.md D169) the registry is
/// deterministic only while every model it can find is, an extension's
/// model held by a state among them. Regression test: only the models
/// registered were asked, so EMBED of a varying model of an extension was
/// taken as deterministic.
#[test]
fn an_extension_model_that_varies_is_not_deterministic() {
    let models = Embedders::built_in();
    assert!(models.deterministic());
    let held: Arc<dyn Embedder> = Arc::new(Varying);
    models.add_extension(&held);
    assert!(models.named("varying").unwrap().is_some());
    assert!(!models.deterministic());
    drop(held);
    assert!(models.deterministic(), "a model no state holds is gone");
}
