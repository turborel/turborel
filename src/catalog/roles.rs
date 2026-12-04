//! [ISO/IEC 9075-2:2023 §4.42.3, §4.42.4] Roles and their authorizations,
//! and `Who`, the top cell of an SQL-session's authorization stack
//! [§4.42.1.2], whose enabled authorization identifiers every privilege
//! check reads.
//!
//! One cell serves every check the standard draws. A statement is checked
//! with the session's cell, a user and perhaps a role. Its privileges are
//! the current ones, those applicable for each enabled identifier
//! \[§4.42.4\]. A definition, an abandonment and a grantor are checked with
//! a cell of their one identifier alone (`Who::sole`). Its privileges are
//! those applicable for it, which take in its roles' only if it is a role
//! itself \[§4.42.4\].

use std::collections::BTreeSet;

use crate::ast::UserFunction;
use crate::catalog::SYSTEM_GRANTOR;

/// \[EXTENSION\] The predefined role whose holders manage the users other
/// than the owner and other holders (RULES.md D2740). Every database has
/// it, with no role descriptor stored, so no one creates or drops it.
pub const USER_ADMIN: &str = "USER_ADMIN";

/// \[EXTENSION\] The predefined role whose holders change the members of
/// the group of replicas keeping the database and move its primary
/// (RULES.md D2950). Every database has it, as it has USER_ADMIN.
pub const REPLICATION_ADMIN: &str = "REPLICATION_ADMIN";

/// \[EXTENSION\] The predefined role whose holders run a node's operations
/// for the owner, its operator's settings, a move of the primary and the
/// database's copies (RULES.md D3002). Every database has it, as it has
/// USER_ADMIN.
pub const OPERATOR: &str = "OPERATOR";

/// \[DESIGN\] The predefined role whose holders see what every session
/// runs, as the database's owner does (RULES.md D520, D3000).
pub const MONITOR: &str = "MONITOR";

/// \[DESIGN\] The predefined role whose holders take the database's
/// backups and read the views of them, as the database's owner does
/// (RULES.md D2481, D3000).
pub const BACKUP: &str = "BACKUP";

/// \[EXTENSION\] The predefined roles of every database, none stored, each
/// with whether a holder of USER_ADMIN grants and revokes it for the users
/// it manages as well as the owner (RULES.md D2740, D2951, D3000, D3001).
/// The owner alone grants the others.
const PREDEFINED: [(&str, bool); 5] = [(USER_ADMIN, false), (REPLICATION_ADMIN, false), (OPERATOR, false), (MONITOR, true), (BACKUP, true)];

/// \[EXTENSION\] Whether `name` is a predefined role, granted to users alone
/// and without the admin option (RULES.md D2741, D2951, D3001).
pub fn predefined(name: &str) -> bool {
    PREDEFINED.iter().any(|(role, _)| *role == name)
}

/// \[EXTENSION\] The names of the predefined roles, as the Definition
/// Schema lists them among the authorization identifiers (RULES.md D2740).
pub fn predefined_names() -> impl Iterator<Item = &'static str> {
    PREDEFINED.iter().map(|(role, _)| *role)
}

/// \[EXTENSION\] Whether the predefined role `name` is granted and revoked
/// by a holder of USER_ADMIN for the users it manages, MONITOR and BACKUP,
/// as well as by the owner (RULES.md D3001).
pub fn delegated(name: &str) -> bool {
    PREDEFINED.iter().any(|(role, by_admin)| *role == name && *by_admin)
}

/// [ISO/IEC 9075-2:2023 §4.42.3] A role authorization descriptor. It is
/// `role` granted to `grantee` by `grantor`, perhaps WITH ADMIN OPTION.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleAuthorization {
    /// The role's name.
    pub role: String,
    /// The authorization identifier that granted it, "_SYSTEM" of the one
    /// a `<role definition>` creates [§12.4 GR2].
    pub grantor: String,
    /// The grantee, an authorization identifier, or none for PUBLIC.
    pub grantee: Option<String>,
    /// Whether the grantee may grant it, revoke it and drop it \[§4.42.3\].
    pub grantable: bool,
}

/// [ISO/IEC 9075-2:2023 §4.42.3] The roles of the SQL-environment, in the
/// order created, and every role authorization, in the order granted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Roles {
    /// Each role descriptor's role name.
    pub names: Vec<String>,
    /// Each role authorization descriptor.
    pub authorizations: Vec<RoleAuthorization>,
}

impl Roles {
    /// Whether `name` is a role's, the predefined roles among them
    /// (RULES.md D2740, D3000).
    pub fn is_role(&self, name: &str) -> bool {
        predefined(name) || self.names.iter().any(|n| n == name)
    }

    /// \[EXTENSION\] Whether USER_ADMIN is granted to `name` itself, as
    /// only the owner grants it and only to a user (RULES.md D2741, D2742).
    pub fn holds_user_admin(&self, name: &str) -> bool {
        self.holds_predefined(USER_ADMIN, name)
    }

    /// \[EXTENSION\] Whether the predefined role `role` is granted to `name`
    /// itself, as each is granted only to a user (RULES.md D2741, D3001).
    pub fn holds_predefined(&self, role: &str, name: &str) -> bool {
        self.authorizations.iter().any(|a| a.role == role && a.grantee.as_deref() == Some(name))
    }

    /// \[DESIGN\] Whether a role descriptor named `name` is stored, as one
    /// of MONITOR or BACKUP made by CREATE ROLE before they were predefined
    /// is (RULES.md D3000).
    pub fn stored(&self, name: &str) -> bool {
        self.names.iter().any(|n| n == name)
    }

    /// \[DESIGN\] Whether `role`, MONITOR or BACKUP, gives its power to
    /// `auth` in a database owned by `owner`, as the role is applicable to
    /// it [ISO/IEC 9075-2:2023 §4.42.4] (RULES.md D520, D2481, D3000). A
    /// descriptor of the name stored by CREATE ROLE before the role was
    /// predefined gives it only if the owner made it, holding it by the
    /// grant of the system [§12.4 GR2], so a role of the name another user
    /// created then gives nothing still.
    pub fn gives_well_known(&self, owner: &str, auth: &str, role: &str) -> bool {
        let owner_made = |a: &RoleAuthorization| a.role == role && a.grantor == SYSTEM_GRANTOR && a.grantee.as_deref() == Some(owner);
        (!self.stored(role) || self.authorizations.iter().any(owner_made)) && self.applicable(&[auth]).contains(role)
    }

    /// [ISO/IEC 9075-2:2023 §4.42.4] The roles applicable for each of
    /// `of`. These are each role granted to PUBLIC, to one of `of`, or to a
    /// role applicable for one, found to a fixed point. Cycles are prohibited
    /// [§4.42.3, §12.5 SR1], and a set that only grows ends anyway.
    pub fn applicable(&self, of: &[&str]) -> BTreeSet<&str> {
        let mut found: BTreeSet<&str> = BTreeSet::new();
        loop {
            let before = found.len();
            for a in &self.authorizations {
                let to = a.grantee.as_deref();
                if to.is_none_or(|g| of.contains(&g) || found.contains(g)) {
                    found.insert(a.role.as_str());
                }
            }
            if found.len() == before {
                return found;
            }
        }
    }

    /// [ISO/IEC 9075-2:2023 §12.1 GR2] Whether `who` has the WITH ADMIN
    /// OPTION on `role`. It has it by a grantable authorization of the role
    /// whose grantee is `who` or a role applicable for `who`. It has it too
    /// by one granted to PUBLIC, as PUBLIC denotes every authorization
    /// identifier \[GR1\].
    pub fn administers(&self, who: &str, role: &str) -> bool {
        let applicable = self.applicable(&[who]);
        self.authorizations
            .iter()
            .any(|a| a.role == role && a.grantable && a.grantee.as_deref().is_none_or(|g| g == who || applicable.contains(g)))
    }
}

/// [ISO/IEC 9075-2:2023 §4.42.1.2] The top cell of an authorization stack.
/// It holds a user identifier, a role name, or both, and the roles of the
/// SQL-environment it is read against.
#[derive(Debug, Clone, Copy)]
pub struct Who<'a> {
    /// The cell's user identifier, or, of a cell holding only a role, that
    /// role's name.
    pub auth: &'a str,
    /// The current role name, of a cell holding a user identifier too.
    pub role: Option<&'a str>,
    /// The roles and role authorizations of the SQL-environment.
    pub roles: &'a Roles,
}

impl<'a> Who<'a> {
    /// The cell holding only `auth`. It is a role name if `roles` has the
    /// role, else a user identifier.
    pub const fn sole(roles: &'a Roles, auth: &'a str) -> Who<'a> {
        Who { auth, role: None, roles }
    }

    /// The current user identifier [ISO/IEC 9075-2:2023 §4.42.1.2], the
    /// value of CURRENT_USER \[§6.4 GR6\]. A cell holding only a role has
    /// none.
    pub fn user(self) -> Option<&'a str> {
        (self.role.is_some() || !self.roles.is_role(self.auth)).then_some(self.auth)
    }

    /// The current role name [ISO/IEC 9075-2:2023 §4.42.1.2], the value of
    /// CURRENT_ROLE \[§6.4 GR8\].
    pub fn current_role(self) -> Option<&'a str> {
        self.role.or_else(|| self.roles.is_role(self.auth).then_some(self.auth))
    }

    /// [ISO/IEC 9075-2:2023 §4.42.4] Whether `id` is an enabled
    /// authorization identifier. These are the current user identifier,
    /// the current role name, and each role applicable for that role. With
    /// no role authorization at all, only the cell's own are, and the
    /// closure is not built.
    pub fn includes(self, id: &str) -> bool {
        if id == self.auth || self.role == Some(id) {
            return true;
        }
        if self.roles.authorizations.is_empty() {
            return false;
        }
        let Some(role) = self.current_role() else { return false };
        self.roles.applicable(&[role]).contains(id)
    }

    /// [ISO/IEC 9075-2:2023 §4.42.4] Whether a privilege or role granted to
    /// `grantee`, none for PUBLIC, is current. One granted to PUBLIC or to
    /// an enabled identifier is.
    pub fn holds(self, grantee: Option<&str>) -> bool {
        grantee.is_none_or(|g| self.includes(g))
    }
}

/// [ISO/IEC 9075-2:2023 §6.4 GR6 to GR9] Whose a statement is. It holds
/// the top cell of its authorization stack and its SQL-session user
/// identifier, which CURRENT_USER, CURRENT_ROLE, SESSION_USER and
/// SYSTEM_USER give.
#[derive(Debug, Clone, Copy)]
pub struct Principal<'a> {
    /// The top cell, whose privileges it runs with.
    pub cell: Who<'a>,
    /// The SQL-session user identifier.
    pub session: &'a str,
}

impl<'a> Principal<'a> {
    /// The identity of a session whose cell and session user identifier are
    /// both `auth` alone. A definition's body is bound with its owner's.
    pub const fn sole(roles: &'a Roles, auth: &'a str) -> Principal<'a> {
        Principal { cell: Who::sole(roles, auth), session: auth }
    }

    /// [ISO/IEC 9075-2:2023 §6.4 GR6 to GR9] The value of `f`, none for the
    /// null value. SYSTEM_USER's implementation-defined string (IV079) is
    /// the SQL-session user identifier, because a library runs under no
    /// operating system user of its own.
    pub fn value(self, f: UserFunction) -> Option<&'a str> {
        match f {
            UserFunction::Current => self.cell.user(),
            UserFunction::Role => self.cell.current_role(),
            UserFunction::Session | UserFunction::System => Some(self.session),
        }
    }
}

/// A `Principal` owned, as a session keeps it between statements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Authorization {
    /// The top cell's identifier (`Who::auth`).
    pub auth: String,
    /// The top cell's role (`Who::role`).
    pub role: Option<String>,
    /// The SQL-session user identifier.
    pub session: String,
}

impl Authorization {
    /// Its identity, read against `roles`.
    pub fn of<'a>(&'a self, roles: &'a Roles) -> Principal<'a> {
        Principal { cell: Who { auth: &self.auth, role: self.role.as_deref(), roles }, session: &self.session }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn granted(role: &str, grantee: Option<&str>) -> RoleAuthorization {
        RoleAuthorization { role: role.to_owned(), grantor: "_SYSTEM".to_owned(), grantee: grantee.map(str::to_owned), grantable: false }
    }

    fn roles(names: &[&str], authorizations: Vec<RoleAuthorization>) -> Roles {
        Roles { names: names.iter().map(|n| (*n).to_owned()).collect(), authorizations }
    }

    /// Verifies: [DESIGN] RULES.md D75, ISO/IEC 9075-2:2023 §4.42.4: the
    /// roles applicable for an identifier are those granted to it, to
    /// PUBLIC, and to a role applicable for it, through a chain.
    #[test]
    fn applicable_roles_follow_chains_and_public() {
        let r = roles(
            &["A", "B", "C", "P"],
            vec![granted("A", Some("ANN")), granted("B", Some("A")), granted("C", Some("BOB")), granted("P", None)],
        );
        let of_ann: Vec<&str> = r.applicable(&["ANN"]).into_iter().collect();
        assert_eq!(of_ann, ["A", "B", "P"]);
        assert_eq!(r.applicable(&["B"]).into_iter().collect::<Vec<_>>(), ["P"]);
    }

    /// Verifies: [DESIGN] RULES.md D75, ISO/IEC 9075-2:2023 §4.42.4: a cell
    /// of a user and a role enables the role and the roles applicable for
    /// it; a cell of a user alone enables no role granted it, and one of a
    /// role alone enables that role's roles.
    #[test]
    fn enabled_identifiers_of_each_cell() {
        let r = roles(&["A", "B"], vec![granted("A", Some("ANN")), granted("B", Some("A"))]);
        let user = Who::sole(&r, "ANN");
        assert!(user.includes("ANN") && !user.includes("A"), "a user's roles are not enabled until SET ROLE");
        let with_role = Who { auth: "ANN", role: Some("A"), roles: &r };
        assert!(with_role.includes("A") && with_role.includes("B") && !with_role.includes("BOB"));
        let role = Who::sole(&r, "A");
        assert!(role.includes("B"), "a role's applicable roles are its own");
        assert_eq!((role.user(), role.current_role()), (None, Some("A")));
        assert_eq!((with_role.user(), with_role.current_role()), (Some("ANN"), Some("A")));
        assert!(user.holds(None) && !user.holds(Some("B")));
    }

    /// Verifies: [EXTENSION] RULES.md D2740, D2742. USER_ADMIN is a role of
    /// every set of roles, none created, and a name holds it only by an
    /// authorization of it to that name itself, not through another role,
    /// nor another role's to it.
    #[test]
    fn user_admin_is_a_role_held_only_by_its_own_grant() {
        let r = roles(&["R"], vec![granted(USER_ADMIN, Some("ADM")), granted("R", Some("BOB")), granted("R", Some("ADM"))]);
        assert!(r.is_role(USER_ADMIN) && r.is_role("R") && !r.is_role("ADM"));
        assert!(Roles::default().is_role(USER_ADMIN), "of every set of roles");
        assert!(r.holds_user_admin("ADM") && !r.holds_user_admin("BOB") && !r.holds_user_admin("R"));
    }

    /// Verifies: [EXTENSION] RULES.md D3000, D3001, D3002. OPERATOR,
    /// MONITOR and BACKUP are roles of every set of roles, as USER_ADMIN
    /// is, none stored. The owner alone grants USER_ADMIN and OPERATOR, and
    /// a holder of USER_ADMIN MONITOR and BACKUP too. A name holds each only
    /// by its own grant, and a holder of one holds not another.
    #[test]
    fn the_predefined_roles_and_who_grants_them() {
        let r = roles(&["MONITOR"], vec![granted(OPERATOR, Some("OPS")), granted(USER_ADMIN, Some("ADM"))]);
        for role in [USER_ADMIN, OPERATOR, MONITOR, BACKUP] {
            assert!(Roles::default().is_role(role) && predefined(role), "{role}");
        }
        assert!(!predefined("OPS") && !Roles::default().is_role("OPS"));
        assert!(delegated(MONITOR) && delegated(BACKUP), "a holder of USER_ADMIN grants these");
        assert!(!delegated(USER_ADMIN) && !delegated(OPERATOR) && !delegated("R"), "the owner alone grants these");
        assert!(r.holds_predefined(OPERATOR, "OPS") && !r.holds_predefined(OPERATOR, "ADM") && !r.holds_user_admin("OPS"));
        assert!(r.stored(MONITOR) && !r.stored(BACKUP) && !Roles::default().stored(MONITOR));
    }

    /// Verifies: [DESIGN] RULES.md D520, D2481, D3000. MONITOR and BACKUP
    /// give their power to a user granted them, none created. A descriptor
    /// of the name stored before they were predefined gives it only if the
    /// owner made it, so one another user made then gives nothing. MC/DC of
    /// (stored, the owner's, granted): (no, -, yes) gives, (no, -, no) not,
    /// (yes, yes, yes) gives, (yes, no, yes) not.
    #[test]
    fn a_stored_monitor_gives_its_power_only_if_the_owner_made_it() {
        let made_by = |owner: &str| RoleAuthorization { grantable: true, ..granted(MONITOR, Some(owner)) };
        let fresh = roles(&[], vec![granted(MONITOR, Some("M"))]);
        assert!(fresh.gives_well_known("OWN", "M", MONITOR) && !fresh.gives_well_known("OWN", "X", MONITOR));
        assert!(!fresh.gives_well_known("OWN", "M", BACKUP), "a role not granted");
        let owners = roles(&["MONITOR"], vec![made_by("OWN"), granted(MONITOR, Some("M"))]);
        assert!(owners.gives_well_known("OWN", "M", MONITOR), "the owner's");
        let others = roles(&["MONITOR"], vec![made_by("Z"), granted(MONITOR, Some("M"))]);
        assert!(!others.gives_well_known("OWN", "M", MONITOR) && !others.gives_well_known("OWN", "Z", MONITOR), "another's");
    }

    /// Verifies: [EXTENSION] RULES.md D2950, D2952. REPLICATION_ADMIN is a
    /// predefined role of every set of roles, as USER_ADMIN is, and a name
    /// holds it only by an authorization of it to that name itself. A
    /// holder of one predefined role holds not the other.
    #[test]
    fn replication_admin_is_a_role_held_only_by_its_own_grant() {
        let r = roles(&[], vec![granted(REPLICATION_ADMIN, Some("OPS")), granted(USER_ADMIN, Some("ADM"))]);
        assert!(Roles::default().is_role(REPLICATION_ADMIN) && predefined(REPLICATION_ADMIN) && predefined(USER_ADMIN));
        assert!(!predefined("OPS") && !Roles::default().is_role("OPS"));
        assert!(r.holds_predefined(REPLICATION_ADMIN, "OPS") && !r.holds_predefined(REPLICATION_ADMIN, "ADM"));
        assert!(!r.holds_user_admin("OPS") && r.holds_user_admin("ADM"));
    }

    /// Verifies: [DESIGN] RULES.md D75, ISO/IEC 9075-2:2023 §12.1 GR2: the
    /// WITH ADMIN OPTION is held through a grantable authorization to the
    /// identifier or to a role applicable for it, not through one that is
    /// not grantable.
    #[test]
    fn admin_option_through_applicable_roles() {
        let mut admin = granted("R", Some("B"));
        admin.grantable = true;
        let r = roles(&["R", "B"], vec![admin, granted("B", Some("ANN")), granted("R", Some("BOB"))]);
        assert!(r.administers("ANN", "R") && r.administers("B", "R"));
        assert!(!r.administers("BOB", "R"), "granted R without the admin option");
    }
}
