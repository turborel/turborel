//! \[EXTENSION\] The embedding models and vector pipelines of a script
//! (RULES.md D4177). A model is written as the CREATE EMBEDDING MODEL of
//! its plug-in, as TYPE, and the options it was given, each as written.
//! FROM FILE names its file again. FROM BLOB writes the octets the catalog
//! keeps of it as a binary string literal, so the script makes the same
//! model with no file beside it. A pipeline is written as the CREATE
//! VECTOR PIPELINE of its source, chunking, model, target and mode. It is
//! made after the rows, so it fills its target of the rows loaded, and
//! makes its triggers again. A pipeline a hybrid index keeps is left to
//! the index.

use std::fmt::Write;

use super::super::indexes::embedding;
use super::super::{Cx, Item, Phase, Script, Space, ident, literal, qualified, schema_object};
use crate::catalog::{ModelDesc, ModelOption, PipelineDesc};
use crate::index::vector::hybrid::PIPELINE_SUFFIX;

/// The value of the model option `o`, as it was written. A string is a
/// literal, a number its digits, and a word an identifier.
fn option_value(o: &ModelOption) -> String {
    let number = o.value.chars().next().is_some_and(|c| c.is_ascii_digit() || c == '-' || c == '+' || c == '.');
    if o.quoted {
        literal(&o.value)
    } else if number {
        o.value.clone()
    } else {
        ident(&o.value)
    }
}

/// The CREATE EMBEDDING MODEL of `m`.
fn model(m: &ModelDesc) -> String {
    let from = match (&m.file, &m.blob) {
        (Some(file), _) => format!(" FROM FILE {}", literal(file)),
        (None, Some(octets)) => {
            let digits = octets.iter().fold(String::with_capacity(octets.len().saturating_mul(2)), |mut out, o| {
                // Writing to a `String` cannot fail.
                let _ = write!(out, "{o:02X}");
                out
            });
            format!(" FROM BLOB X'{digits}'")
        }
        (None, None) => String::new(),
    };
    let mut options = vec![format!("TYPE = {}", literal(&m.plugin))];
    options.extend(m.options.iter().map(|o| format!("{} = {}", o.name, option_value(o))));
    format!("CREATE EMBEDDING MODEL {}{from} WITH ({})", qualified(&m.name), options.join(", "))
}

/// The CREATE VECTOR PIPELINE of `p`.
fn pipeline(p: &PipelineDesc) -> String {
    let read: Vec<String> = p.keys.iter().chain(std::iter::once(&p.text)).map(|c| ident(c)).collect();
    let written: Vec<String> = p.columns.iter().map(|c| ident(c)).collect();
    format!(
        "CREATE VECTOR PIPELINE {} SOURCE {} ({}) CHUNK {} EMBED USING {} TARGET {} ({}) MODE {}",
        qualified(&p.name),
        qualified(&p.source),
        read.join(", "),
        p.chunk,
        qualified(&p.model),
        qualified(&p.target),
        written.join(", "),
        if p.asynchronous { "ASYNC" } else { "SYNC" }
    )
}

/// Adds the models and pipelines of the schemas scripted to `script`.
pub(super) fn add(cx: &Cx<'_>, script: &mut Script) {
    let embeddings = cx.st.catalog.embeddings();
    for m in embeddings.models.iter().filter(|m| cx.holds(&m.name.auth)) {
        script.push(
            Item::new(Phase::Before, "EMBEDDING MODEL", model(m))
                .defining(Space::Model, &m.name)
                .needing(Space::Schema, &schema_object(&m.name.auth))
                .acted_by(cx.acting(&m.name.auth)),
        );
    }
    let kept: Vec<(String, String)> =
        embedding(cx).into_iter().map(|(name, schema)| (schema, format!("{name}{PIPELINE_SUFFIX}"))).collect();
    for p in embeddings.pipelines.iter().filter(|p| cx.holds(&p.name.auth)) {
        if kept.iter().any(|(schema, name)| *schema == p.name.auth && *name == p.name.ident) {
            continue;
        }
        script.push(
            Item::new(Phase::After, "VECTOR PIPELINE", pipeline(p))
                .defining(Space::Other, &p.name)
                .needing(Space::Relation, &p.source)
                .needing(Space::Relation, &p.target)
                .needing(Space::Model, &p.model)
                .acted_by(cx.acting(&p.name.auth)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::QualifiedName;
    use crate::vector::{Element, Layout};

    /// The name `S.n`.
    fn named(n: &str) -> QualifiedName {
        QualifiedName { auth: "S".to_owned(), ident: n.to_owned() }
    }

    /// Verifies: [EXTENSION] RULES.md D4177. A model is written with its
    /// plug-in as TYPE, its octets as FROM BLOB, and each option as it
    /// was written; a pipeline with each of its clauses.
    #[test]
    fn models_and_pipelines_are_written_as_made() {
        let option = |name: &str, value: &str, quoted: bool| ModelOption { name: name.to_owned(), value: value.to_owned(), quoted };
        let m = ModelDesc {
            name: named("M"),
            plugin: "HASH_DENSE".to_owned(),
            file: None,
            blob: Some(vec![0, 0xAB]),
            options: vec![option("DIMENSIONS", "8", false), option("ON_ERROR", "it's", true), option("SPEED", "QUICKLY", false)],
            version: None,
            dims: 8,
            element: Element::Float32,
            layout: Layout::Dense,
            execute: Vec::new(),
        };
        assert_eq!(
            model(&m),
            "CREATE EMBEDDING MODEL S.M FROM BLOB X'00AB' WITH (TYPE = 'HASH_DENSE', DIMENSIONS = 8, ON_ERROR = 'it''s', SPEED = QUICKLY)"
        );
        let p = PipelineDesc {
            name: named("P"),
            source: named("DOCS"),
            keys: vec!["ID".to_owned()],
            text: "BODY".to_owned(),
            chunk: "BY WORDS MAX 3 OVERLAP 1".to_owned(),
            model: named("M"),
            target: named("CHUNKS"),
            columns: ["ID", "N", "T", "E"].map(str::to_owned).to_vec(),
            asynchronous: true,
        };
        assert_eq!(
            pipeline(&p),
            "CREATE VECTOR PIPELINE S.P SOURCE S.DOCS (ID, BODY) CHUNK BY WORDS MAX 3 OVERLAP 1 EMBED USING S.M TARGET S.CHUNKS (ID, N, T, E) MODE ASYNC"
        );
    }
}
