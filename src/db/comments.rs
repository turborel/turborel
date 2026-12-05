//! \[EXTENSION\] COMMENT ON, which sets or takes away the remark on a named
//! object (RULES.md D3580 to D3584). No standard has it.
//!
//! It is a schema statement of the session's transaction (RULES.md D33),
//! logged as its text and made again from it at commit, by recovery and by
//! each replica (`Change::Defined`), so a remark is kept as every other
//! definition is. The remarks are a part of the catalog (`catalog/comments.rs`),
//! which a checkpoint's image keeps last (RULES.md D3582).
//!
//! The object's right to it is the one its ALTER asks for (RULES.md D3584,
//! `Right`). The statement locks the object's name, as ALTER does, or the
//! name of the table or domain a column or constraint is of. A remark goes
//! with its object. Each change of the definitions that may drop one takes
//! away the remarks on what is no longer there (`State::prune_comments`), so
//! an object made again of the name has none. A table or a column renamed
//! takes its remarks to its new name (`Comments::renamed_table`,
//! `Comments::renamed_column`, RULES.md D3583).

mod resolved;

use std::sync::Arc;

use super::definitions::Defined;
use super::users::{Act, Asker};
use super::{Session, State, rule};
use crate::ast::CommentStatement;
use crate::catalog::{CommentKey, CommentKind, QualifiedName};
use crate::error::{At, Code, Result, SqlError};

/// \[EXTENSION\] RULES.md D3584 Who may set the remark on an object.
pub(super) enum Right {
    /// The owner of the schema named, as each ALTER of an object of a
    /// schema asks [ISO/IEC 9075:1992 §11.10 AR1, §11.22 AR1].
    Schema(String),
    /// A holder of the role named WITH ADMIN OPTION, as DROP ROLE asks
    /// [ISO/IEC 9075-2:2023 §12.6 AR1], since no statement alters a role.
    Role(String),
    /// The database's owner, or a holder of USER_ADMIN that manages the
    /// user named, as ALTER USER asks (RULES.md D2743).
    User(String),
    /// The database's owner, or anyone of a database with none, as ALTER
    /// DATABASE and CREATE EXTENSION ask (RULES.md D43, D168).
    Owner,
}

/// What a remark is on, who may set it, and the name its statement locks.
pub(super) struct Commented {
    /// What the remark is kept under.
    pub(super) key: CommentKey,
    /// Who may set it.
    pub(super) right: Right,
    /// The name the statement locks exclusive.
    pub(super) lock: QualifiedName,
}

impl Session {
    /// The name COMMENT ON `c`, its names in schema `schema`, locks, once
    /// its object is found and the session has the right to its remark.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if the object is not there; -104 if the session lacks
    /// the right (RULES.md D3584), with SQLSTATE 42T01 for a user a holder
    /// of USER_ADMIN does not manage.
    pub(super) fn comment_access(&self, st: &State, c: &CommentStatement, schema: &str) -> Result<QualifiedName> {
        let at = c.object.at();
        let auth = self.auth().clone();
        let found = st.commented((&auth, schema), &c.object).or_at(at)?;
        self.comment_right(st, &found.right).or_at(at)?;
        Ok(found.lock)
    }

    /// Checks that the session has the right `right`.
    fn comment_right(&self, st: &State, right: &Right) -> Result<()> {
        let me = self.auth().clone();
        match right {
            Right::Schema(schema) => {
                if self.owns_schema(st, schema) {
                    return Ok(());
                }
                let msg = format!("[EXTENSION] RULES.md D3584: {me} does not own schema {schema}, whose owner alone remarks on them");
                Err(SqlError::new(Code::Privilege, msg))
            }
            Right::Role(role) => {
                let authorization = self.authorization();
                let cell = authorization.of(st.catalog.roles()).cell;
                let held = |x: &crate::catalog::RoleAuthorization| x.grantee.as_deref().is_some_and(|g| cell.includes(g));
                let admin = st.catalog.roles().authorizations.iter().any(|x| x.role == *role && x.grantable && held(x));
                if admin {
                    return Ok(());
                }
                let msg = format!("[EXTENSION] RULES.md D3584: no enabled authorization identifier of {me} holds {role} WITH ADMIN OPTION");
                Err(SqlError::new(Code::Privilege, msg))
            }
            Right::User(user) => {
                if !st.users.exists(user) {
                    return Err(rule(format!("[EXTENSION] there is no user {user}")));
                }
                st.may_manage(Asker::Session(&me), user, Act::Change)
            }
            Right::Owner => {
                let Some(owner) = st.users.owner().filter(|o| *o != me.as_str()) else { return Ok(()) };
                let msg = format!("[EXTENSION] RULES.md D3584: only the database's owner {owner} remarks on it and its extensions");
                Err(SqlError::new(Code::Privilege, msg))
            }
        }
    }
}

impl State {
    /// Sets the remark COMMENT ON `c`, its names in schema `schema`, of the
    /// identifier `auth`, names, or takes it away for NULL or an empty text
    /// (RULES.md D3580). The right to it was checked as it ran
    /// (`Session::comment_access`).
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if its object is not there, as for each statement that
    /// names an object not there. SQLCODE -301 and SQLSTATE 22001 if the
    /// text is longer than a REMARKS column holds, as for a string stored
    /// in a column too short for it (RULES.md D3585).
    pub(super) fn comment(&mut self, (auth, schema): (&str, &str), c: &CommentStatement) -> Result<Defined> {
        let found = self.commented((auth, schema), &c.object).or_at(c.object.at())?;
        let longest = usize::try_from(crate::value::MAX_CHARACTER_LENGTH).unwrap_or(usize::MAX);
        if c.text.as_deref().is_some_and(|t| t.chars().count() > longest) {
            let msg = format!("[EXTENSION] RULES.md D3585: a remark is of at most {longest} characters");
            return Err(SqlError::new(Code::Data, msg).with_state(crate::error::SqlState::STRING_DATA_RIGHT_TRUNCATION));
        }
        let mut comments = self.catalog.comments().clone();
        comments.set(found.key, c.text.as_deref());
        let mut catalog = self.catalog.duplicate();
        catalog.set_comments(comments);
        self.catalog = Arc::from(catalog);
        Ok(Defined::default())
    }

    /// \[EXTENSION\] RULES.md D3583 Takes away each remark whose object is
    /// no longer there, as the change of the definitions just made dropped
    /// it. Every change that may drop an object calls it, as it runs, as it
    /// is made again at commit, and as recovery and each replica make it,
    /// so each makes the same remarks of the same definitions.
    pub(super) fn prune_comments(&mut self) {
        if self.catalog.comments().is_empty() {
            return;
        }
        let mut comments = self.catalog.comments().clone();
        if comments.retain(|k| self.comment_stands(k)) {
            let mut catalog = self.catalog.duplicate();
            catalog.set_comments(comments);
            self.catalog = Arc::from(catalog);
        }
    }

    /// Whether the object of the remark `k` is there.
    fn comment_stands(&self, k: &CommentKey) -> bool {
        let (c, n) = (&*self.catalog, &k.name);
        match k.kind {
            CommentKind::Schema => c.schema_exists(&n.auth),
            CommentKind::Table => c.table(n).is_some() || c.view(n).is_some(),
            CommentKind::Column => {
                let columns = c.table(n).map(|t| &t.columns).or_else(|| c.view(n).map(|v| &v.columns));
                columns.is_some_and(|all| all.iter().any(|col| col.name == k.part))
            }
            CommentKind::TableConstraint => c.table(n).is_some_and(|t| t.constraints.iter().any(|x| x.name.ident == k.part)),
            CommentKind::DomainConstraint => c.domain(n).is_some_and(|d| d.constraints.iter().any(|x| x.name.ident == k.part)),
            CommentKind::Index => c.index(&n.ident).is_some(),
            CommentKind::Extension => c.extensions().iter().any(|e| e.name == n.ident),
            CommentKind::Role => c.roles().is_role(&n.ident),
            CommentKind::User => self.users.exists(&n.ident),
            CommentKind::Database => true,
            CommentKind::Assertion
            | CommentKind::Domain
            | CommentKind::Collation
            | CommentKind::Sequence
            | CommentKind::Type
            | CommentKind::Routine
            | CommentKind::Trigger
            | CommentKind::Module
            | CommentKind::PropertyGraph
            | CommentKind::GraphType
            | CommentKind::GqlGraph
            | CommentKind::Model
            | CommentKind::Pipeline
            | CommentKind::XmlSchema
            | CommentKind::XQueryModule => resolved::schema_object_exists(c, k.kind, n),
        }
    }
}
