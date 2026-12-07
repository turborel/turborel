//! \[EXTENSION\] The users of a script (RULES.md D4178). Each user but the
//! owner, who runs the script, is made by CREATE USER WITH CERTIFICATE,
//! with its limits. No password and no verifier is written. A verifier is
//! kept so a password can be checked and not found sooner than by
//! guessing, and a script, a text read and copied as text, would put
//! every verifier within reach of guessing offline, which the guidance
//! on keeping verifiers asks be prevented (NIST SP 800-63B §5.1.1.2). So
//! a user made again signs in by a certificate alone until the owner or a
//! holder of USER_ADMIN gives it a password again, by ALTER USER ... SIGN
//! IN BY PASSWORD.
//!
//! What ALTER USER sets of a user follows its CREATE USER, and of the
//! owner too. That is its limits, the right to create roles, protection
//! from USER_ADMIN, the log of its statements, its certificate cutoff and
//! its default role, the last after the role is made. Each runs with no transaction
//! open, as CREATE USER and ALTER USER do.

use super::super::{Cx, Item, Phase, Script, Space, global, ident};
use crate::db::UserLimits;
use crate::value::datetime::{Moment, utc_of_unix};
use crate::value::{Datetime, Value};

/// \[EXTENSION\] The kind of a row that makes or alters a user.
const USER: &str = "USER";
/// The digits of a second's fraction a certificate cutoff is kept to.
const MICROSECONDS: u8 = 6;

/// Adds the statements that make each user and give it what it has.
pub(super) fn add(cx: &Cx<'_>, script: &mut Script) {
    let users = &cx.st.users;
    for (name, _) in users.entries() {
        let limits = users.limits_of(name);
        if name.as_str() != cx.owner {
            let sql = format!("CREATE USER {} WITH CERTIFICATE{}", ident(name), limited(&limits));
            script.push(Item::new(Phase::Before, USER, sql).defining(Space::User, &global(name)).outside());
        } else if limits != UserLimits::default() {
            script.push(altered(name, limited(&limits).trim_start()));
        }
        if users.creates_roles(name) && name.as_str() != cx.owner {
            script.push(allowed(name));
        }
        if users.protected(name) {
            script.push(altered(name, "PROTECTED"));
        }
        if users.logs_statements(name) {
            script.push(altered(name, "SET STATEMENT LOG ON"));
        }
        if let Some(micros) = users.cutoff_of(name) {
            script.push(altered(name, &format!("REFUSE CERTIFICATES ISSUED BEFORE {}", cutoff(micros))));
        }
        if let Some(role) = users.default_role(name) {
            let item = altered(name, &format!("DEFAULT ROLE {}", ident(role)));
            script.push(item.needing(Space::Role, &global(role)));
        }
    }
}

/// The name of the right of `user` to create roles, which a role it
/// creates needs.
pub(super) fn creator(user: &str) -> crate::catalog::QualifiedName {
    global(&format!("CREATE ROLE {user}"))
}

/// ALTER USER `name` CREATE ROLE, which a role `name` makes needs.
pub(super) fn allowed(name: &str) -> Item {
    let mut item = altered(name, "CREATE ROLE");
    item.defines.push((Space::Other, creator(name)));
    item
}

/// ALTER USER `name` `what`, after the user is made, with no transaction
/// open.
pub(super) fn altered(name: &str, what: &str) -> Item {
    let user = global(name);
    let sql = format!("ALTER USER {} {what}", ident(name));
    Item::new(Phase::Before, USER, sql).of(&user).needing(Space::User, &user).outside()
}

/// The `<user limit>`s of `limits`, each after a space, none of a resource
/// with no limit.
fn limited(limits: &UserLimits) -> String {
    let each = [("CONNECTION", limits.connections), ("STATEMENT", limits.statements), ("WORKER", limits.workers)];
    each.iter().filter_map(|(resource, most)| most.map(|n| format!(" {resource} LIMIT {n}"))).collect()
}

/// The `<cutoff time>` of the instant `micros` from the Unix epoch, a
/// TIMESTAMP literal in UTC.
fn cutoff(micros: i64) -> String {
    let instant = Datetime { moment: Moment::Timestamp, utc: utc_of_unix(micros), zone: 0, zoned: true, precision: MICROSECONDS };
    Value::Datetime(instant).to_literal()
}
