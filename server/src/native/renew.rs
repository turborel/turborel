//! \[DESIGN\] A session renewed on the same connection (RULES.md D189).
//! Reset puts it back to its state at login. It makes a new session of the
//! same user, with the role its Hello named set again (RULES.md D2605), and
//! rolls back the old one's transaction. A role no more granted refuses the
//! Reset and ends the connection, as it would refuse the login. Its prepared
//! statements, cursors, temporary tables and settings go. Its cancel key is
//! kept, and its authentication is not asked again. Its reply is a
//! Complete.
//!
//! ChangeUser authenticates the connection again, as another user or the
//! same, as Hello does. It then renews the session so, with a new cancel
//! key, and its reply is Ready. The new session begins with its user's
//! default role, then sets the role the ChangeUser names, if any, as a
//! Hello's is set (RULES.md D2606). The role the Hello named is not set
//! again, as it was named for the user the connection began as. A Reset
//! after sets the ChangeUser's again.
//!
//! A user's default role passed over, as granted no more, is told by a
//! Notice of SQLSTATE 01T03 before the reply, with `notices` (RULES.md
//! D2604). A ChangeUser refused closes the connection,
//! as a Hello refused does.
//!
//! Before either reply, a client granted `notices` is told that the
//! transaction active was rolled back. A client granted `status` is told
//! the new session's status.

use std::time::Instant;

use turborel::db::{Completion, Session};
use turborel::error::Result;
use turborel_protocol::capability::{NOTICES, STATUS};
use turborel_protocol::{Completed, Reply, VERSION};

use super::lent::Lent;
use super::{Login, notices};
use crate::auth::Peer;
use crate::server::Services;
use crate::shown::Present;
use crate::told;

/// Puts `session` in place of `lent`'s and rolls the old one back on a
/// worker. It gives the replies that come before the renewal's own. They
/// are the notice that the transaction was rolled back by `what` and the
/// new status, as granted.
async fn renewed(lent: &mut Lent, services: &Services, session: Session, what: &str) -> Result<Vec<Reply>> {
    let active = lent.held.session.transaction().is_some();
    let old = lent.held.renew(session);
    services
        .run(move || {
            // A failed rollback has marked its tables damaged (RULES.md
            // D19), and the new session is the client's either way.
            let _ = old.rollback();
        })
        .await?;
    let mut replies = Vec::new();
    if active && lent.held.granted.has(NOTICES) {
        replies.push(notices::rolled_back(what));
    }
    if lent.held.granted.has(STATUS) {
        let Lent { held, .. } = lent;
        replies.extend(held.status.begun(&held.session));
    }
    Ok(replies)
}

/// Resets `lent`'s session, of `login`, to a new one of its user under the
/// same cancel key, the role its Hello named set again.
///
/// # Errors
///
/// SQLSTATE 0P000 if that role is granted no more. The worker failed, or
/// the reply could not be sent, so the connection is gone.
pub(super) async fn reset(lent: &mut Lent, (services, present): (&Services, &Present), login: &Login) -> Result<()> {
    let session = services.database().session(&login.authorization);
    super::named_role(&session, login.role.as_deref())?;
    login.key.rebind(session.canceller());
    present.stoppable(session.canceller());
    let mut replies = renewed(lent, services, session, "Reset").await?;
    replies.extend(notices::passed_over(services.database(), &login.authorization, lent.held.granted)?);
    replies.push(Reply::Complete(Completed { active: false, ..Completion::Success.into() }));
    services.idle(lent.wire.send_all(&replies)).await
}

/// Authenticates `lent`'s connection again, as `asked`, a user, a
/// mechanism, its first bytes and the role to set. It then renews its
/// session as that user, under a new cancel key, the role set, and `login`
/// becomes its.
///
/// # Errors
///
/// The authentication was refused, or not done within
/// SERVER.LOGIN_TIMEOUT_MS. Or the worker failed, or a reply could not be
/// sent. The connection ends.
pub(super) async fn change_user(
    lent: &mut Lent,
    (services, present, peer): (&Services, &Present, &Peer),
    login: &mut Login,
    asked: (String, String, Vec<u8>, Option<String>),
) -> Result<()> {
    let (given, mechanism, initial, role) = asked;
    let (logins, db) = (services.logins(), services.database());
    // As for a Hello, no login is taken while the database is opened again
    // (RULES.md D1413, D1427).
    let opened = db.login_service()?;
    logins.wait_turn(db, peer).await;
    let (user, authenticator) = super::admitted(services, VERSION, &given, &mechanism).inspect_err(|e| {
        logins.failed(db, peer);
        told::hello_refused(db, (&given, peer, &mechanism), e);
    })?;
    let exchange = authenticator.begin(&user, peer);
    let exchanging = super::exchanged(&mut lent.wire, (peer, present), services, (exchange, initial, opened));
    let authorization = services.login(Instant::now(), exchanging).await?;
    super::not_a_role(services, &authorization)?;
    let session = db.session(&authorization);
    // As for a Hello, a database being opened again does not hold its
    // users yet, so the session is refused before its user is looked up
    // (RULES.md D1413).
    super::service_of_login(db, &session, opened)?;
    super::named_role(&session, role.as_deref())?;
    // A user's session lasts while the user does (RULES.md D43).
    let member = db.is_user(&authorization)?.then(|| authorization.clone());
    let key = services.register_cancel(session.canceller())?;
    present.stoppable(session.canceller());
    // [EXTENSION] Refused past its user's CONNECTION LIMIT, its own
    // connection not counted (RULES.md D1486).
    present.authenticated(&authorization, db.user_limits(&authorization)?.connections)?;
    let mut replies = renewed(lent, services, session, "ChangeUser").await?;
    replies.extend(notices::passed_over(db, &authorization, lent.held.granted)?);
    let capabilities = lent.held.granted.names();
    replies.push(Reply::Ready { authorization: authorization.clone(), key: key.key, capabilities, server: turborel::product() });
    *login = Login { key, user: member, authorization, role };
    services.idle(lent.wire.send_all(&replies)).await
}
