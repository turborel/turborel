//! \[EXTENSION\] A session of a cluster's range sent to the node that
//! writes it (RULES.md D3610). A Hello that asks for `range` and names a
//! range in its attribute `range` is served here only if this node writes
//! that range, by the database of the range it serves beside its own, as
//! a node of several ranges does (RULES.md D4122), or by its own database,
//! as a program serving a range's database as its default does. Another
//! node of the cluster refuses it with SQLSTATE 08T03, the writer's
//! address its detail, and a server of no cluster with 08004
//! (`cluster/routing.rs`). The range is looked at before the user is
//! proved, as the database a Hello names is, since only the range's own
//! database holds its users. A Hello naming a range and a database both is
//! refused with 08004, as each names the database it enters. A Hello that
//! names no range enters the database it names, or the default, as ever
//! (RULES.md D1550), unless the program tells another. A compute node or
//! follower tells its default range's database for a Hello naming none,
//! and its own database for one naming NODE (RULES.md D4260, D4261). Such
//! a Hello is refused by a range that keeps bounds if it does not ask for
//! `range`, with SQLSTATE 08T04 (RULES.md D3619).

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

/// The database the connection over `wire` enters, by its Hello, of
/// `capabilities`, `attributes` and the database it names. That is the
/// one it names or the program tells, none for the default, or the range's
/// it names, as the module's documentation tells. It is refused if it names a range the node of
/// `services` does not write, or does not ask for `range` of a range that
/// keeps bounds. The writer is looked for on a blocking thread, as a
/// login's checks are, since the log nodes are asked.
///
/// # Errors
///
/// SQLCODE -919: SQLSTATE 08T03 naming the writer; 08T04 if the client
/// does not read the bounds its range keeps; 08004 if the range is not
/// served now, the attribute is no range, or a database is named beside
/// it; 08T05 if it names nothing on a node of several ranges and no
/// default; as the log nodes fail to answer.
pub(super) async fn routed(
    wire: &mut Wire,
    services: &Services,
    (capabilities, attributes, database): (&[String], &Attributes, Option<&str>),
) -> Result<Option<String>> {
    let Some(range) = named(capabilities, attributes)? else {
        // [EXTENSION] RULES.md D4260. The program says what a Hello naming
        // no range enters, so a node's default range is checked as entered.
        let entered = services.entering(database)?;
        unread(services, capabilities, entered.as_deref()).await?;
        return Ok(entered);
    };
    if database.is_some() {
        let msg =
            format!("[EXTENSION] RULES.md D4122: the Hello names range {range} and a database both, and each names the database it enters");
        return Err(SqlError::new(Code::Connection, msg).with_state(SqlState::CONNECTION_REJECTED));
    }
    // [EXTENSION] RULES.md D4122. The database of the range served beside
    // the node's own serves it while it writes the range.
    let beside = routing::range_database(range);
    if services.named(&beside).is_some_and(|served| served.database().written_range() == Some(range)) {
        return Ok(Some(beside));
    }
    let db = services.database().clone();
    let asked = db.clone();
    let Some(address) = services.logins().check(&db, move || routing::writer_of(&asked, range)).await?? else { return Ok(None) };
    // The address is the refusal's detail, which a client asking for
    // `range` reads, so this one reply carries its diagnostics.
    wire.grant(None, true);
    Err(routing::elsewhere(range, &address))
}

/// Refuses a client of `capabilities` that does not ask for `range` if the
/// database it enters, `database` of `services`' server or the default,
/// is a range that keeps bounds (RULES.md D3619). One naming a database not
/// served is refused as it enters.
///
/// # Errors
///
/// SQLCODE -919, SQLSTATE 08T04, if the range keeps bounds.
async fn unread(services: &Services, capabilities: &[String], database: Option<&str>) -> Result<()> {
    if capabilities.iter().any(|asked| asked == RANGE) {
        return Ok(());
    }
    let entered = match database {
        Some(name) => crate::databases::folded_name(name).ok().and_then(|name| services.named(&name)),
        None => Some(services.clone()),
    };
    let Some(entered) = entered else { return Ok(()) };
    let db = entered.database().clone();
    if !routing::holds_a_range(&db) {
        return Ok(());
    }
    let looked = db.clone();
    entered.logins().check(&db, move || routing::unread_refused(&looked)).await?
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
