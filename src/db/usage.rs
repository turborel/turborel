//! \[EXTENSION\] USAGE on a domain [ISO/IEC 9075:1992 §10.3, §11.36,
//! §11.37]. It is granted, and revoked with what its revoke abandons. USAGE
//! on a registered XML Schema is in `usage/xml_schemas.rs`, and on a
//! registered XQuery module in `usage/xquery_modules.rs`.

mod xml_schemas;
mod xquery_modules;

use std::sync::Arc;

use super::definitions::Defined;
use super::domains::{casts_check, casts_to};
use super::generated::{Column, Named};
use super::revoke::Abandoned;
use super::{Completion, State, rule};
use crate::ast::{Action, DropBehavior, PrivilegeDefinition, RevokeStatement};
use crate::binder::qualify;
use crate::catalog::{Catalog, ConstraintDesc, ConstraintKind, DomainDesc, QualifiedName, UsageDesc, Who, applicable, owner_of, sole};
use crate::error::{Code, Result, SqlError, SqlState};

/// [ISO/IEC 9075:1992 §11.36 SR1, §11.37 SR1] Checks that `actions`, of a
/// domain or collation, are USAGE or ALL PRIVILEGES.
pub(super) fn usage_alone(actions: Option<&[Action]>) -> Result<()> {
    if actions.is_some_and(|list| list.iter().any(|a| *a != Action::Usage)) {
        return Err(rule("[ISO/IEC 9075:1992 §11.36 SR1, §11.37 SR1] of a domain, USAGE alone is granted or revoked".to_owned()));
    }
    Ok(())
}

/// Whether the cell `who` holds USAGE in `usage`, its domain's owner being
/// `owner`, and whether grantably. A cell enabling the owner always holds
/// it, grantably if `owners` says so (`State::owner_grantable`). Else it
/// holds it as granted an identifier it enables, or PUBLIC [ISO/IEC
/// 9075-2:2023 §4.42.4].
pub(super) fn holds(usage: &[UsageDesc], who: Who<'_>, (owner, owners): (&str, bool)) -> (bool, bool) {
    if who.includes(owner) {
        return (true, owners);
    }
    usage.iter().filter(|u| who.holds(u.grantee.as_deref())).fold((false, false), |(_, g), u| (true, g || u.grantable))
}

/// A domain's USAGE as a REVOKE leaves it.
struct DomainRevoked {
    /// Its descriptor, without the grants revoked and those they took.
    domain: DomainDesc,
    /// Whether a grantee named held no grant of it from the revoker
    /// [ISO/IEC 9075:1992 §11.37 GR8, GR9].
    warned: bool,
    /// How many grants not named went with those that were [SR7].
    lost: usize,
    /// What it abandons [SR13 to SR16].
    abandoned: Abandoned,
}

/// The position of column `column` of table or view `table`.
fn position(catalog: &dyn Catalog, table: &QualifiedName, column: &str) -> Option<usize> {
    let columns = catalog.table(table).map(|t| &t.columns).or_else(|| catalog.view(table).map(|v| &v.columns))?;
    columns.iter().position(|c| c.name == column)
}

impl State {
    /// [ISO/IEC 9075:1992 §11.21 GR4] Whether the owner of `domain` holds
    /// USAGE on it grantably. It does while it holds grantable REFERENCES
    /// on each column the domain's constraints reference, and grantable
    /// USAGE on each other domain they CAST to. This is found when asked, as
    /// a view's owner's privileges are (`catalog::applicable`), so a
    /// privilege revoked since the domain was defined counts.
    ///
    /// # Errors
    ///
    /// A constraint's condition does not bind.
    pub(crate) fn owner_grantable(&self, domain: &DomainDesc) -> Result<bool> {
        let owner = owner_of(&*self.catalog, &domain.name.auth);
        for c in &domain.constraints {
            let ConstraintKind::Check { text, names, horizon, .. } = &c.kind else { continue };
            for (table, column) in self.domain_constraint_uses(domain, (text, names, horizon))? {
                let grantable = applicable(&*self.catalog, sole(&*self.catalog, owner), &table).1;
                if !position(&*self.catalog, &table, &column).is_some_and(|at| grantable.references.contains(&at)) {
                    return Ok(false);
                }
            }
            for other in self.catalog.domains().into_iter().filter(|d| d.name != domain.name && casts_to(text, names, &d.name)) {
                let others = owner_of(&*self.catalog, &other.name.auth);
                // No domain is in usage by its own constraints [SR4], so this ends.
                let owners = sole(&*self.catalog, owner).includes(others) && self.owner_grantable(other)?;
                if !holds(&other.usage, sole(&*self.catalog, owner), (others, owners)).1 {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// The domain `qn`, and its schema's owner.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if there is no such domain.
    fn domain_named(&self, qn: &QualifiedName) -> Result<(DomainDesc, String)> {
        let domain =
            self.catalog.domain(qn).cloned().ok_or_else(|| rule(format!("[ISO/IEC 9075:1992 §11.36 SR2] there is no domain {qn}")))?;
        Ok((domain, owner_of(&*self.catalog, &qn.auth).to_owned()))
    }

    /// [ISO/IEC 9075:1992 §11.36] GRANT USAGE ON DOMAIN `p` by `auth`, its
    /// names in schema `schema`. It is granted if `auth` holds it with grant
    /// option, else the statement raises a warning [GR14, GR15].
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if it grants other than USAGE [SR1], or there is no
    /// such domain; -104 if `auth` holds no USAGE on it [AR1].
    pub(super) fn grant_usage(&mut self, auth: &str, schema: &str, p: &PrivilegeDefinition) -> Result<Defined> {
        usage_alone(p.actions.as_deref())?;
        let (mut domain, owner) = self.domain_named(&qualify(&p.table, schema))?;
        let owners = self.owner_grantable(&domain)?;
        let (held, grantable) = holds(&domain.usage, sole(&*self.catalog, auth), (&owner, owners));
        if !held {
            return Err(SqlError::new(
                Code::Privilege,
                format!("[ISO/IEC 9075:1992 §11.36 AR1] {auth} holds no USAGE on domain {}", domain.name),
            ));
        }
        if !grantable {
            return Ok(Defined { completion: Completion::Warning(SqlState::PRIVILEGE_NOT_GRANTED), ..Defined::default() });
        }
        for grantee in &p.grantees {
            match domain.usage.iter_mut().find(|u| u.grantor == auth && u.grantee == *grantee) {
                Some(u) => u.grantable |= p.grant_option,
                None => domain.usage.push(UsageDesc { grantor: auth.to_owned(), grantee: grantee.clone(), grantable: p.grant_option }),
            }
        }
        let mut catalog = self.catalog.duplicate();
        catalog.put_domain(domain);
        self.catalog = Arc::from(catalog);
        Ok(Defined::default())
    }

    /// [ISO/IEC 9075:1992 §11.37] REVOKE USAGE ON DOMAIN `r` by `auth`, its
    /// names in schema `schema`. The grants `auth` made the grantees go, or
    /// only their grant option. With CASCADE what that abandons goes too
    /// [SR7 to SR17]. That is the grants of those left with no grant
    /// option, and the views, CHECKs, domain constraints and assertions of
    /// those left with no USAGE that CAST to it. Their generated columns
    /// that do are gone already (`db/generated/named.rs`). The statement
    /// raises a warning if a grantee it names holds no grant of it from
    /// `auth` [GR8, GR9].
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if it revokes other than USAGE [SR1], there is no such
    /// domain, or, with RESTRICT, SQLCODE -103 and SQLSTATE 2B000 if it
    /// abandons any [SR18; ISO/IEC 9075-2:2023 §12.7 GR12q].
    pub(super) fn revoke_usage(&mut self, (auth, schema): (&str, &str), r: &RevokeStatement) -> Result<Defined> {
        let revoked = self.domain_revoked((auth, schema), r)?;
        if r.behavior == DropBehavior::Restrict && (revoked.lost > 0 || !revoked.abandoned.is_empty()) {
            let what = if revoked.abandoned.is_empty() { "a grant of it".to_owned() } else { revoked.abandoned.first() };
            let msg = format!(
                "[ISO/IEC 9075-2:2023 §12.7 GR12q; ISO/IEC 9075:1992 §11.37 SR18] revoking USAGE on {} abandons {what}: revoke it with CASCADE",
                revoked.domain.name
            );
            return Err(rule(msg).with_state(SqlState::DEPENDENT_PRIVILEGES));
        }
        let mut catalog = self.catalog.duplicate();
        catalog.put_domain(revoked.domain);
        self.catalog = Arc::from(catalog);
        let (dropped, locks) = self.destroy(Arc::clone(&self.catalog), &revoked.abandoned)?;
        let mut defined = Defined { dropped, locks, ..Defined::default() };
        if revoked.warned {
            defined.completion = Completion::Warning(SqlState::PRIVILEGE_NOT_REVOKED);
        }
        Ok(defined)
    }

    /// The generated columns REVOKE USAGE ON DOMAIN `r` by `auth`, its
    /// names in schema `schema`, loses. These are those that CAST to it, of
    /// the tables of each schema whose owner it leaves with no USAGE.
    ///
    /// # Errors
    ///
    /// As `revoke_usage` fails, but for the refusal of RESTRICT.
    pub(super) fn domain_generations_revoked(&self, (auth, schema): (&str, &str), r: &RevokeStatement) -> Result<Vec<Column>> {
        Ok(self.domain_revoked((auth, schema), r)?.abandoned.columns)
    }

    /// The domain `r` names as REVOKE `r` by `auth` leaves it, its names in
    /// schema `schema`, and what that abandons.
    fn domain_revoked(&self, (auth, schema): (&str, &str), r: &RevokeStatement) -> Result<DomainRevoked> {
        usage_alone(r.actions.as_deref())?;
        let (mut domain, owner) = self.domain_named(&qualify(&r.table, schema))?;
        let named = |u: &UsageDesc| u.grantor == auth && r.grantees.contains(&u.grantee);
        let granted = |grantee: &_| domain.usage.iter().any(|u| u.grantor == auth && u.grantee == *grantee);
        let warned = !r.grantees.iter().all(granted);
        let before = domain.usage.clone();
        if r.grant_option_for {
            domain.usage.iter_mut().filter(|u| named(u)).for_each(|u| u.grantable = false);
        } else {
            domain.usage.retain(|u| !named(u));
        }
        // [SR7] A grant whose grantor holds no grant option is abandoned.
        let owners = self.owner_grantable(&domain)?;
        loop {
            let held = domain.usage.clone();
            domain.usage.retain(|u| holds(&held, sole(&*self.catalog, &u.grantor), (&owner, owners)).1);
            if domain.usage.len() == held.len() {
                break;
            }
        }
        let abandoned = self.casting_without_usage(&domain, &owner);
        let lost = before.iter().filter(|u| !named(u) && !domain.usage.contains(u)).count();
        Ok(DomainRevoked { domain, warned, lost, abandoned })
    }

    /// What CASTs to `domain` in a schema whose owner holds no USAGE on it,
    /// which is abandoned [ISO/IEC 9075:1992 §11.37 SR13 to SR16]. That is
    /// its views, and its tables' CHECKs, other domains' constraints and
    /// assertions. A copy of a domain constraint on a column goes with the
    /// domain's. Its tables' generated columns that CAST to it are lost.
    fn casting_without_usage(&self, domain: &DomainDesc, owner: &str) -> Abandoned {
        let unheld = |schema: &str| !holds(&domain.usage, sole(&*self.catalog, owner_of(&*self.catalog, schema)), (owner, true)).0;
        let casts = |c: &ConstraintDesc| casts_check(c, &domain.name);
        let views = self
            .catalog
            .views()
            .into_iter()
            .filter(|v| unheld(&v.name.auth) && casts_to(&v.query, &v.names, &domain.name))
            .map(|v| v.name.clone())
            .collect();
        let mut abandoned = Abandoned { views, ..Abandoned::default() };
        for t in self.catalog.tables().into_iter().filter(|t| unheld(&t.name.auth)) {
            let own = t.constraints.iter().filter(|c| c.domain.is_none() && casts(c));
            abandoned.constraints.extend(own.map(|c| (t.name.clone(), c.clone())));
        }
        for d in self.catalog.domains().into_iter().filter(|d| d.name != domain.name && unheld(&d.name.auth)) {
            abandoned.domain_constraints.extend(d.constraints.iter().filter(|c| casts(c)).map(|c| (d.name.clone(), c.name.clone())));
        }
        abandoned.assertions =
            self.catalog.assertions().into_iter().filter(|a| unheld(&a.name.auth) && casts(a)).map(|a| a.name.clone()).collect();
        abandoned.columns = self.generations_naming(Named::Domain(&domain.name), &unheld);
        abandoned
    }
}
