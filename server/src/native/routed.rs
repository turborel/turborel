//! \[EXTENSION\] A session of a cluster's range sent to the node that
//! writes it (RULES.md D3610). A Hello that asks for `range` and names a
//! range in its attribute `range` is served here only if this node writes
//! that range. Another node of the cluster refuses it with SQLSTATE 08T03,
//! the writer's address its detail, and a server of no cluster with 08004
//! (`cluster/routing.rs`). The range is looked at before the user is
//! proved, as the database a Hello names is, since only the range's own
//! database holds its users. A Hello that names no range is served as
//! ever, except by a range that keeps bounds, which refuses a client that
//! does not ask for `range` with SQLSTATE 08T04 (RULES.md D3619).

use turborel::error::{Code, Result, SqlError, SqlState};
use turborel_protocol::Attributes;
use turborel_protocol::capability::{RANGE, RANGE_ATTRIBUTE};

use super::wire::Wire;
use crate::cluster::routing;
use crate::server::Services;

/// The range a Hello of `capabilities` and `attributes` names, if it asks
/// for `range` and names one.
///
/// # Errors
///
/// SQLCODE -919, SQLSTATE 08004, if the attribute is not a whole number
/// from 1.
fn named(capabilities: &[String], attributes: &Attributes) -> Result<Option<u64>> {
    if !capabilities.iter().any(|asked| asked == RANGE) {
        return Ok(None);
    }
    let Some((_, text)) = attributes.iter().find(|(name, _)| name == RANGE_ATTRIBUTE) else { return Ok(None) };
    let range = text.trim().parse::<u64>().ok().filter(|range| *range > 0);
    range.map(Some).ok_or_else(|| {
        SqlError::new(Code::Connection, format!("[EXTENSION] RULES.md D3610: the attribute {RANGE_ATTRIBUTE} is {text}, not a range"))
            .with_state(SqlState::CONNECTION_REJECTED)
    })
}

/// Refuses the connection over `wire` if its Hello, of `capabilities` and
/// `attributes`, names a range the node of `services` does not write, or
/// does not ask for `range` of a range that keeps bounds, as the module's
/// documentation tells. The writer is looked for on a
/// blocking thread, as a login's checks are, since the log nodes are
/// asked.
///
/// # Errors
///
/// SQLCODE -919: SQLSTATE 08T03 naming the writer; 08T04 if the client
/// does not read the bounds its range keeps; 08004 if the range is not
/// served now or the attribute is no range; as the log nodes fail to
/// answer.
pub(super) async fn routed(wire: &mut Wire, services: &Services, (capabilities, attributes): (&[String], &Attributes)) -> Result<()> {
    let db = services.database().clone();
    let reads_bounds = capabilities.iter().any(|asked| asked == RANGE);
    if !reads_bounds && routing::holds_a_range(&db) {
        let looked = db.clone();
        return services.logins().check(&db, move || routing::unread_refused(&looked)).await?;
    }
    let Some(range) = named(capabilities, attributes)? else { return Ok(()) };
    let asked = db.clone();
    let Some(address) = services.logins().check(&db, move || routing::writer_of(&asked, range)).await?? else { return Ok(()) };
    // The address is the refusal's detail, which a client asking for
    // `range` reads, so this one reply carries its diagnostics.
    wire.grant(None, true);
    Err(routing::elsewhere(range, &address))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D3610. A Hello names a range only if
    /// it asks for `range` and gives the attribute `range`, a whole number
    /// from 1; one of no such number is refused with SQLSTATE 08004.
    #[test]
    fn a_hello_names_a_range_only_asking_for_range() {
        let asked = [RANGE.to_owned()];
        let of = |text: &str| vec![(RANGE_ATTRIBUTE.to_owned(), text.to_owned())];
        assert_eq!(named(&asked, &of(" 3 ")).unwrap(), Some(3));
        assert_eq!(named(&[], &of("3")).unwrap(), None, "not asked");
        assert_eq!(named(&asked, &vec![("other".to_owned(), "3".to_owned())]).unwrap(), None, "not named");
        for wrong in ["0", "x", ""] {
            assert_eq!(named(&asked, &of(wrong)).unwrap_err().sqlstate(), SqlState::CONNECTION_REJECTED, "{wrong}");
        }
    }
}
