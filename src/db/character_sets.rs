//! USAGE on the character set SQL_TEXT [ISO/IEC 9075-2:2023 §12.2, §12.3,
//! §12.7]: granted, and revoked (RULES.md D1445).
//!
//! PUBLIC holds USAGE on it WITH GRANT OPTION, of the grantor "_SYSTEM"
//! [ISO/IEC 9075:1992 §10.4 SR2]. No statement revokes that grant, as
//! none has "_SYSTEM" its grantor [ISO/IEC 9075-2:2023 §12.8], so every
//! identifier holds the privilege grantably whatever else is granted. A
//! grant is recorded, shown in USAGE_PRIVILEGES and revoked as made, and a
//! revoke abandons nothing, as no grant's grantor and no schema's owner is
//! left without USAGE on it [§12.7 GR9a, GR12]. For the same reason the
//! Access Rules that need USAGE on it of a `<character set
//! specification>` [§10.5 AR1], a `<character set definition>` [§11.41
//! AR2] and a GRANT or REVOKE [§12.2 AR1, §12.7 AR1a] always hold.

use std::sync::Arc;

use super::definitions::Defined;
use super::usage::usage_alone;
use super::{Completion, State, rule};
use crate::ast::{PrivilegeDefinition, RevokeStatement};
use crate::catalog::UsageDesc;
use crate::error::{Result, SqlState};

impl State {
    /// [ISO/IEC 9075-2:2023 §12.2] GRANT USAGE ON CHARACTER SET SQL_TEXT
    /// `p` by `auth`: a grant to each grantee, or its grant option added to
    /// one `auth` made before. `auth` holds the privilege grantably by
    /// PUBLIC's grant \[AR1, GR2\], so none is refused or warned of.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if it grants other than USAGE [§12.3 SR4a], WITH
    /// HIERARCHY OPTION among them (`parser/privileges.rs`).
    pub(in crate::db) fn grant_character_set_usage(&mut self, auth: &str, p: &PrivilegeDefinition) -> Result<Defined> {
        usage_alone(p.actions.as_deref())?;
        let mut usage = self.catalog.character_set_usage().to_vec();
        for grantee in &p.grantees {
            match usage.iter_mut().find(|u| u.grantor == auth && u.grantee == *grantee) {
                Some(u) => u.grantable |= p.grant_option,
                None => usage.push(UsageDesc { grantor: auth.to_owned(), grantee: grantee.clone(), grantable: p.grant_option }),
            }
        }
        self.put_character_set_usage(usage);
        Ok(Defined::default())
    }

    /// [ISO/IEC 9075-2:2023 §12.7] REVOKE USAGE ON CHARACTER SET SQL_TEXT
    /// `r` by `auth`: the grants `auth` made those it names, or their grant
    /// option alone, gone; a warning if `auth` granted it to one it names
    /// not [GR12ai]. RESTRICT and CASCADE are alike, as nothing is
    /// abandoned [GR9a, GR12q].
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if it revokes other than USAGE [§12.3 SR4a], or the
    /// HIERARCHY OPTION \[SR1b\].
    pub(in crate::db) fn revoke_character_set_usage(&mut self, auth: &str, r: &RevokeStatement) -> Result<Defined> {
        usage_alone(r.actions.as_deref())?;
        if r.hierarchy_option_for {
            return Err(rule(
                "[ISO/IEC 9075-2:2023 §12.7 SR1b] HIERARCHY OPTION FOR is of SELECT on a table of a structured type".to_owned(),
            ));
        }
        let mut usage = self.catalog.character_set_usage().to_vec();
        let named = |u: &UsageDesc| u.grantor == auth && r.grantees.contains(&u.grantee);
        let granted = |grantee: &Option<String>| usage.iter().any(|u| u.grantor == auth && u.grantee == *grantee);
        let warned = !r.grantees.iter().all(granted);
        if r.grant_option_for {
            usage.iter_mut().filter(|u| named(u)).for_each(|u| u.grantable = false);
        } else {
            usage.retain(|u| !named(u));
        }
        self.put_character_set_usage(usage);
        let completion = if warned { Completion::Warning(SqlState::PRIVILEGE_NOT_REVOKED) } else { Completion::Success };
        Ok(Defined { completion, ..Defined::default() })
    }

    /// `usage`, recorded as the grants on SQL_TEXT.
    fn put_character_set_usage(&mut self, usage: Vec<UsageDesc>) {
        let mut catalog = self.catalog.duplicate();
        catalog.set_character_set_usage(usage);
        self.catalog = Arc::from(catalog);
    }
}
