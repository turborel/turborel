//! What a query is bound for, to be run or as a constraint.

/// What a query is bound for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// To be run.
    Query,
    /// [ISO/IEC 9075:1992 §11.9] The `<search condition>` of a CHECK,
    /// kept and evaluated whenever what it reads changes. It holds no
    /// datetime value function and no user value \[SR5\], it is not
    /// possibly non-deterministic [SR6, §4.10], and its owner holds
    /// REFERENCES on its tables \[AR1\].
    Constraint,
    /// A view such a `<search condition>` reads, which "generally
    /// contains" what the view's query does \[SR5, SR6\]. It is bound as
    /// its owner's, as a view always is.
    UnderConstraint,
    /// [ISO/IEC 9075-2:2023 §11.4 SR10] A generation expression, bound
    /// over the columns of its row. It is not possibly non-deterministic
    /// \[SR10d\], as a constraint's condition is not, and it needs no
    /// privilege, as it reads no table but its own.
    Generation,
    /// \[EXTENSION\] A key part of an index (RULES.md D92), bound
    /// as a generation expression is, but for the JSON operators. Each is
    /// admitted only where it can raise nothing and reads no time zone
    /// (`JsonCall::key_safe`), so it is deterministic there.
    Key,
    /// \[EXTENSION\] A table XMLMAP of a schema or the catalog reads, the
    /// views it reads and the routines they invoke (RULES.md D106). These
    /// map no schema nor the catalog, as such a mapping could hold itself.
    Mapped,
}

impl Purpose {
    /// Whether the query is held to the rules of a constraint's condition
    /// [§11.9 SR5, SR6].
    pub(super) fn constrains(self) -> bool {
        matches!(self, Purpose::Constraint | Purpose::UnderConstraint | Purpose::Generation | Purpose::Key)
    }

    /// The purpose of a view the query reads.
    pub(super) fn of_view(self) -> Purpose {
        if self.constrains() {
            Purpose::UnderConstraint
        } else if self == Purpose::Mapped {
            Purpose::Mapped
        } else {
            Purpose::Query
        }
    }
}
