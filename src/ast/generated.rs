//! Identity columns and generated columns [ISO/IEC 9075-2:2023 §11.4,
//! §11.20 to §11.22, §14.11]. It covers how a `<column definition>` gives a
//! column's values, how ALTER COLUMN changes what it gives, and an INSERT's
//! `<override clause>`.

use super::{DefaultOption, DropBehavior, SequenceOptions, TableName, TypeName, ValueExpression};

/// [ISO/IEC 9075-2:2023 §11.4] An `<identity column specification>` or a
/// `<generation clause>`, in place of a `<default clause>`.
#[derive(Debug, Clone)]
pub enum ColumnGeneration {
    /// `<identity column specification>` ::= GENERATED { ALWAYS | BY
    /// DEFAULT } AS IDENTITY \[ ( `<common sequence generator options>` )
    /// \]
    Identity {
        /// ALWAYS, rather than BY DEFAULT.
        always: bool,
        /// The `<common sequence generator options>`. They hold no RESTART.
        options: SequenceOptions,
        /// Where GENERATED begins in the statement.
        at: usize,
    },
    /// [§11.4] `<system time period start column specification>` ::=
    /// GENERATED ALWAYS AS ROW START, or `<system time period end column
    /// specification>` ::= GENERATED ALWAYS AS ROW END.
    SystemTime {
        /// ROW END, rather than ROW START.
        end: bool,
        /// Where GENERATED begins in the statement.
        at: usize,
    },
    /// `<generation clause>` ::= GENERATED ALWAYS AS ( `<generation
    /// expression>` )
    Expression {
        /// The `<value expression>`.
        value: ValueExpression,
        /// It as written, as the column descriptor keeps it.
        text: String,
        /// Where GENERATED begins in the statement.
        at: usize,
        /// \[EXTENSION\] ASYNC was written (vector design §12.4).
        asynchronous: bool,
    },
}

impl ColumnGeneration {
    /// Where it begins in the statement.
    pub fn at(&self) -> usize {
        match self {
            ColumnGeneration::Identity { at, .. } | ColumnGeneration::SystemTime { at, .. } | ColumnGeneration::Expression { at, .. } => {
                *at
            }
        }
    }
}

/// [ISO/IEC 9075-2:2023 §11.12] The `<alter column action>`s implemented.
#[derive(Debug, Clone)]
pub enum AlterColumnAction {
    /// [§11.13] `<set column default clause>` ::= SET `<default clause>`
    SetDefault(DefaultOption),
    /// [§11.14] `<drop column default clause>` ::= DROP DEFAULT
    DropDefault,
    /// [§11.20] `<alter identity column specification>`. It holds SET
    /// GENERATED { ALWAYS | BY DEFAULT }, if written, and the options.
    Identity {
        /// `<set identity column generation clause>`, if written. It is
        /// true for ALWAYS.
        always: Option<bool>,
        /// The `<alter identity column option>`s. They are RESTART, and the
        /// `<basic sequence generator option>`s each SET writes.
        options: Box<SequenceOptions>,
    },
    /// [§11.21] `<drop identity property clause>` ::= DROP IDENTITY
    DropIdentity,
    /// [§11.22] `<drop column generation expression clause>` ::= DROP
    /// EXPRESSION
    DropExpression,
    /// [§11.17] `<add column scope clause>` ::= ADD SCOPE `<table name>`
    AddScope(TableName),
    /// [§11.18] `<drop column scope clause>` ::= DROP SCOPE `<drop
    /// behavior>`
    DropScope(DropBehavior),
    /// \[EXTENSION\] RENAME \[COLUMN\] `<column name>` TO `<column
    /// name>`. It holds the new name (`db/alter/rename.rs`).
    Rename(String),
    /// [§11.15] `<set column not null clause>` ::= SET NOT NULL
    /// (`db/alter/nullability.rs`).
    SetNotNull,
    /// [§11.16] `<drop column not null clause>` ::= DROP NOT NULL
    /// (`db/alter/nullability.rs`).
    DropNotNull,
    /// [§11.19] `<alter column data type clause>` ::= SET DATA TYPE
    /// `<data type>` (`db/alter/retype.rs`).
    SetDataType(TypeName),
}

/// [ISO/IEC 9075-2:2023 §14.11] `<override clause>` ::= OVERRIDING USER
/// VALUE | OVERRIDING SYSTEM VALUE
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overriding {
    /// OVERRIDING USER VALUE. An identity column's values given are
    /// ignored, and its generator's taken \[GR7e\].
    User,
    /// OVERRIDING SYSTEM VALUE. The values given an identity column whose
    /// values are always generated are taken \[GR7e iii\].
    System,
}
