//! \[EXTENSION\] Who sees a setting's value in INFORMATION_SCHEMA.SETTINGS
//! (RULES.md D3520, D3521). A setting that names an address, a path or a
//! target tells how the node is laid out or how it is reached. That stays
//! the owner's, and the role's that acts on what it names. Every
//! declaration says which it is, as `Definition::seen_by` has no default.

/// \[EXTENSION\] Who sees a setting's value, its default and the value it
/// started with in INFORMATION_SCHEMA.SETTINGS (RULES.md D3520). The owner
/// sees them of every setting, and any other user sees each as NULL of a
/// setting not its to see.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeenBy {
    /// Every user, as it names no address, path or target.
    Everyone,
    /// The owner alone.
    Owner,
    /// The owner and a holder of REPLICATION_ADMIN. It names the members
    /// of the group or the nodes of a cluster, or the files and targets
    /// they are secured and seeded by.
    Replication,
    /// The owner and a holder of OPERATOR. It is one of the operator's
    /// settings (RULES.md D3003) and names a file.
    Operator,
    /// The owner and a holder of BACKUP. It names where backups and the
    /// archive may go.
    Backup,
}
