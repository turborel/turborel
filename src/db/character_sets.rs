//! USAGE on the character set SQL_TEXT [ISO/IEC 9075-2:2023 §12.2, §12.3,
//! §12.7]: granted and revoked, neither with effect (RULES.md D1445).
//!
//! PUBLIC holds USAGE on it, of the grantor "_SYSTEM", not grantable
//! [§10.5 SR2]. No other identifier holds it grantably, so a GRANT
//! identifies no privilege its grantor may grant and grants nothing, with
//! a warning [§12.2 GR9, GR10]. A REVOKE finds no grant its grantor made,
//! so it revokes nothing, with a warning [§12.7 GR12ai]. The Access Rules
//! that need USAGE on it of a `<character set specification>` [§10.5 AR1],
//! a `<character set definition>` [§11.41 AR2] and a GRANT or REVOKE
//! [§12.2 AR1, §12.7 AR1a] hold by PUBLIC's privilege.

use super::definitions::Defined;
use super::usage::usage_alone;
use super::{Completion, State, rule};
use crate::ast::{PrivilegeDefinition, RevokeStatement};
use crate::error::{Result, SqlState};

impl State {
    /// [ISO/IEC 9075-2:2023 §12.2] GRANT USAGE ON CHARACTER SET SQL_TEXT
    /// `p`: nothing granted, with a warning, as no one holds it grantably
    /// [§10.5 SR2, §12.2 GR9, GR10].
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if it grants other than USAGE [§12.3 SR4a], WITH
    /// HIERARCHY OPTION among them (`parser/privileges.rs`).
    pub(in crate::db) fn grant_character_set_usage(p: &PrivilegeDefinition) -> Result<Defined> {
        usage_alone(p.actions.as_deref())?;
        Ok(Defined { completion: Completion::Warning(SqlState::PRIVILEGE_NOT_GRANTED), ..Defined::default() })
    }

    /// [ISO/IEC 9075-2:2023 §12.7] REVOKE USAGE ON CHARACTER SET SQL_TEXT
    /// `r`: nothing revoked, with a warning, as the only grant of it is
    /// "_SYSTEM"'s [§10.5 SR2, §12.7 GR12ai].
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if it revokes other than USAGE [§12.3 SR4a], or the
    /// HIERARCHY OPTION \[SR1b\].
    pub(in crate::db) fn revoke_character_set_usage(r: &RevokeStatement) -> Result<Defined> {
        usage_alone(r.actions.as_deref())?;
        if r.hierarchy_option_for {
            return Err(rule(
                "[ISO/IEC 9075-2:2023 §12.7 SR1b] HIERARCHY OPTION FOR is of SELECT on a table of a structured type".to_owned(),
            ));
        }
        Ok(Defined { completion: Completion::Warning(SqlState::PRIVILEGE_NOT_REVOKED), ..Defined::default() })
    }
}
