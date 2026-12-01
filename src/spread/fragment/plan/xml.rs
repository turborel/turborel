//! \[DESIGN\] (RULES.md D1575) An XML index scan's probe in a part's bytes,
//! so a part reading one spreads. Its queries and lookups are written
//! whole, each name by its prefix, namespace and local name and each
//! literal by its kind, as the member's planner would have made them. No
//! path id or token of an index's dictionary is written, as each member's
//! dictionary gives its own. A count past a probe's bounds, a pattern of
//! no step, and an unknown tag are refused as malformed.
//!
//! ```text
//! xml:        answered u8, any u8, queries (count u32, each a query),
//!             lookups (count u32, each a lookup)
//! query:      lookup, filters (count u32, each: step u32, pattern,
//!             comparisons), related (0, or 1, relation u8, name)
//! lookup:     pattern, comparisons, row (0, or 1 and u64)
//! pattern:    target u8 (1 element, 2 attribute), steps (count u32,
//!             each: axis u8 (0 child, 1 descendant), name)
//! name:       0 any, or 1, prefix (0, or 1 and str), namespace (0, or
//!             1 and str), local str
//! comparisons: count u32, each an operator u8 and a literal (0 string
//!             str, 1 untyped str, 2 number u64 bits)
//! relation:   0 ancestor, 1 ancestor-or-self, 2 following, 3
//!             following-sibling, 4 preceding, 5 preceding-sibling
//! ```

use super::flag;
use super::probe::{op, op_tag};
use crate::bytes::{Put, Reader};
use crate::error::Result;
use crate::index::xml::{
    Axis, Comparison, Literal, MAX_FILTERS, MAX_LOOKUPS, MAX_STEPS, PathPattern, Relation, Step, Target, XmlFilter, XmlLookup, XmlProbe,
    XmlQuery, XmlRelated,
};
use crate::xml::QName;

/// The relations in the order of their tags.
const RELATIONS: [Relation; 6] = [
    Relation::Ancestor,
    Relation::AncestorOrSelf,
    Relation::Following,
    Relation::FollowingSibling,
    Relation::Preceding,
    Relation::PrecedingSibling,
];

/// Writes `probe` to `out`. None of a count past a u32 or past a probe's
/// bounds, which no planner makes.
pub(super) fn put_xml(out: &mut Vec<u8>, probe: &XmlProbe) -> Option<()> {
    out.put_u8(u8::from(probe.answered));
    out.put_u8(u8::from(probe.any));
    put_count(out, probe.queries.len())?;
    for query in &probe.queries {
        put_lookup(out, &query.lookup)?;
        put_bounded(out, query.filters.len(), MAX_FILTERS)?;
        for filter in &query.filters {
            put_bounded(out, filter.at, MAX_STEPS)?;
            put_pattern(out, &filter.pattern)?;
            put_comparisons(out, &filter.comparisons)?;
        }
        out.put_u8(u8::from(query.related.is_some()));
        if let Some(related) = &query.related {
            out.put_u8(relation_tag(related.relation));
            put_name(out, related.name.as_ref());
        }
    }
    put_bounded(out, probe.lookups.len(), MAX_LOOKUPS)?;
    probe.lookups.iter().try_for_each(|lookup| put_lookup(out, lookup))
}

/// Writes a count or a step, as u32.
fn put_count(out: &mut Vec<u8>, n: usize) -> Option<()> {
    out.put_u32(u32::try_from(n).ok()?);
    Some(())
}

/// Writes a count or a step at most `most`, as the reader takes it.
fn put_bounded(out: &mut Vec<u8>, n: usize, most: usize) -> Option<()> {
    if n > most {
        return None;
    }
    put_count(out, n)
}

/// Writes `lookup`.
fn put_lookup(out: &mut Vec<u8>, lookup: &XmlLookup) -> Option<()> {
    put_pattern(out, &lookup.pattern)?;
    put_comparisons(out, &lookup.comparisons)?;
    out.put_u8(u8::from(lookup.row.is_some()));
    if let Some(row) = lookup.row {
        out.put_u64(row);
    }
    Some(())
}

/// Writes `pattern`.
fn put_pattern(out: &mut Vec<u8>, pattern: &PathPattern) -> Option<()> {
    out.put_u8(match pattern.target {
        Target::Element => 1,
        Target::Attribute => 2,
    });
    put_bounded(out, pattern.steps.len(), MAX_STEPS)?;
    for step in &pattern.steps {
        out.put_u8(match step.axis {
            Axis::Child => 0,
            Axis::Descendant => 1,
        });
        put_name(out, step.name.as_ref());
    }
    Some(())
}

/// Writes a name test, none for any name.
fn put_name(out: &mut Vec<u8>, name: Option<&QName>) {
    out.put_u8(u8::from(name.is_some()));
    if let Some(name) = name {
        for part in [&name.prefix, &name.uri] {
            out.put_u8(u8::from(part.is_some()));
            if let Some(text) = part {
                out.put_str(text);
            }
        }
        out.put_str(&name.local);
    }
}

/// Writes `comparisons`, their count first.
fn put_comparisons(out: &mut Vec<u8>, comparisons: &[Comparison]) -> Option<()> {
    put_count(out, comparisons.len())?;
    for c in comparisons {
        out.put_u8(op_tag(c.op));
        match &c.literal {
            Literal::String(text) => {
                out.put_u8(0);
                out.put_str(text);
            }
            Literal::Untyped(text) => {
                out.put_u8(1);
                out.put_str(text);
            }
            Literal::Number(n) => {
                out.put_u8(2);
                out.put_u64(n.to_bits());
            }
        }
    }
    Some(())
}

/// The tag of `relation`.
fn relation_tag(relation: Relation) -> u8 {
    match relation {
        Relation::Ancestor => 0,
        Relation::AncestorOrSelf => 1,
        Relation::Following => 2,
        Relation::FollowingSibling => 3,
        Relation::Preceding => 4,
        Relation::PrecedingSibling => 5,
    }
}

/// The probe `r` holds next, as `put_xml` wrote it.
///
/// # Errors
///
/// SQLCODE -916 of malformed bytes.
pub(super) fn xml(r: &mut Reader<'_>) -> Result<XmlProbe> {
    let (answered, any) = (flag(r)?, flag(r)?);
    let mut queries = Vec::new();
    for _ in 0..bounded(r, usize::MAX, "queries")? {
        let lookup = lookup(r)?;
        let mut filters = Vec::new();
        for _ in 0..bounded(r, MAX_FILTERS, "filters")? {
            let at = bounded(r, MAX_STEPS, "a filter's step")?;
            filters.push(XmlFilter { at, pattern: pattern(r)?, comparisons: comparisons(r)? });
        }
        let related = if flag(r)? { Some(related(r)?) } else { None };
        queries.push(XmlQuery { lookup, filters, related });
    }
    let mut lookups = Vec::new();
    for _ in 0..bounded(r, MAX_LOOKUPS, "lookups")? {
        lookups.push(lookup(r)?);
    }
    Ok(XmlProbe { queries, answered, lookups, any })
}

/// A count or a step at most `most`.
fn bounded(r: &mut Reader<'_>, most: usize, what: &str) -> Result<usize> {
    let n = r.u32()?;
    usize::try_from(n).ok().filter(|&n| n <= most).ok_or_else(|| r.corrupt(&format!("an XML probe has {n} {what}, past {most}")))
}

/// A relation and its element's name.
fn related(r: &mut Reader<'_>) -> Result<XmlRelated> {
    let tag = r.u8()?;
    let relation = RELATIONS.get(usize::from(tag)).copied().ok_or_else(|| r.corrupt(&format!("no relation has tag {tag}")))?;
    Ok(XmlRelated { relation, name: name(r)? })
}

/// A lookup.
fn lookup(r: &mut Reader<'_>) -> Result<XmlLookup> {
    let pattern = pattern(r)?;
    let comparisons = comparisons(r)?;
    let row = if flag(r)? { Some(r.u64()?) } else { None };
    Ok(XmlLookup { pattern, comparisons, row })
}

/// A pattern of at least one step.
fn pattern(r: &mut Reader<'_>) -> Result<PathPattern> {
    let target = match r.u8()? {
        1 => Target::Element,
        2 => Target::Attribute,
        tag => return Err(r.corrupt(&format!("no target has tag {tag}"))),
    };
    let count = bounded(r, MAX_STEPS, "steps")?;
    if count == 0 {
        return Err(r.corrupt("an XML pattern has no step"));
    }
    let mut steps = Vec::new();
    for _ in 0..count {
        let axis = match r.u8()? {
            0 => Axis::Child,
            1 => Axis::Descendant,
            tag => return Err(r.corrupt(&format!("no axis has tag {tag}"))),
        };
        steps.push(Step { axis, name: name(r)? });
    }
    Ok(PathPattern { steps, target })
}

/// A name test, none for any name.
fn name(r: &mut Reader<'_>) -> Result<Option<QName>> {
    if !flag(r)? {
        return Ok(None);
    }
    let prefix = if flag(r)? { Some(r.str()?.into()) } else { None };
    let uri = if flag(r)? { Some(r.str()?.into()) } else { None };
    Ok(Some(QName { prefix, uri, local: r.str()?.into() }))
}

/// Comparisons, their count first.
fn comparisons(r: &mut Reader<'_>) -> Result<Vec<Comparison>> {
    let mut out = Vec::new();
    for _ in 0..bounded(r, usize::MAX, "comparisons")? {
        let op = op(r)?;
        let literal = match r.u8()? {
            0 => Literal::String(r.str()?),
            1 => Literal::Untyped(r.str()?),
            2 => Literal::Number(f64::from_bits(r.u64()?)),
            tag => return Err(r.corrupt(&format!("no literal has tag {tag}"))),
        };
        out.push(Comparison { op, literal });
    }
    Ok(out)
}

// Unit tests of an XML probe written and read back, and malformed bytes
// refused (RULES.md R-TEST-1, R-TEST-2).
#[cfg(test)]
mod tests;
