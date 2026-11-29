//! \[DESIGN\] Graph type and GQL graph descriptors (RULES.md D144) in the
//! catalog's bytes.
//!
//! ```text
//! graph type: name, definition (str)
//! GQL graph:  name, graph type (0 open, or 1 and its name)
//! ```

use super::super::{GqlGraphDesc, GraphTypeDesc};
use super::{put_name, put_some_name, qualified, some_name};
use crate::bytes::{Put, Reader};
use crate::error::Result;

/// `t` in bytes.
pub(crate) fn put_graph_type(out: &mut Vec<u8>, t: &GraphTypeDesc) {
    put_name(out, &t.name);
    out.put_str(&t.definition);
}

/// The graph type `put_graph_type` wrote.
///
/// # Errors
///
/// SQLCODE -916 if the bytes are not one.
pub(crate) fn graph_type(r: &mut Reader<'_>) -> Result<GraphTypeDesc> {
    Ok(GraphTypeDesc { name: qualified(r)?, definition: r.str()? })
}

/// `g` in bytes.
pub(crate) fn put_gql_graph(out: &mut Vec<u8>, g: &GqlGraphDesc) {
    put_name(out, &g.name);
    put_some_name(out, g.graph_type.as_ref());
}

/// The GQL graph `put_gql_graph` wrote.
///
/// # Errors
///
/// SQLCODE -916 if the bytes are not one.
pub(crate) fn gql_graph(r: &mut Reader<'_>) -> Result<GqlGraphDesc> {
    let name = qualified(r)?;
    let graph_type = some_name(r)?;
    Ok(GqlGraphDesc { name, graph_type })
}
