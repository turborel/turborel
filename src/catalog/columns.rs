//! A column's description holds its name, data type, nullability,
//! default, domain and collation. Of an identity column [ISO/IEC
//! 9075-2:2023 §4.17.12], a generated column [§4.17.13] or a
//! system-generated or derived self-referencing column [§4.17.9], it also
//! holds how its values are given.

use super::{Horizon, Principal, QualifiedName, SequenceDesc};
use crate::ast::UserFunction;
use crate::value::DataType;
use crate::value::Value;
use crate::value::datetime::{Clocked, Moment};
use crate::value::types::datetime::{current, current_local};

/// [X3.135-1986 §4.3] a column's description is its name, data type, and nullability.
#[derive(Debug, Clone)]
pub struct ColumnDesc {
    /// The `<column name>`.
    pub name: String,
    /// The column's `<data type>`.
    pub data_type: DataType,
    /// Whether it is known not nullable. A NOT NULL constraint not
    /// deferrable is on it, or it is in a PRIMARY KEY not deferrable
    /// (`TableDesc::refresh_not_null`).
    pub not_null: bool,
    /// [ISO/IEC 9075:1992 §11.5 GR1] The default value it includes, if its
    /// definition has a `<default clause>`.
    pub default: Option<ColumnDefault>,
    /// [ISO/IEC 9075:1992 §11.4 GR5] The domain it is of, if its definition
    /// names one, with that domain's default, kept with it as the domain
    /// changes (`db/domains.rs`).
    pub domain: Option<ColumnDomain>,
    /// [ISO/IEC 9075-2:2023 §6.1 SR3] The declared type collation, if not
    /// that of the character set.
    pub collation: Option<QualifiedName>,
    /// [ISO/IEC 9075-2:2023 §11.4 GR5f, GR5j] Of an identity column, its
    /// generator; of a generated column, its generation expression. None
    /// of a base column that is no identity column, which is "NEVER"
    /// generated.
    pub generated: Option<Generated>,
}

/// [ISO/IEC 9075-2:2023 §11.4 GR5f, GR5j] How the values of an identity
/// column or a generated column are given.
#[derive(Debug, Clone, PartialEq)]
pub enum Generated {
    /// [§4.17.12] An identity column's.
    Identity(Identity),
    /// [§4.17.13] A generated column's.
    Expression(Generation),
    /// [§4.17.9, §11.3 GR4f iii] A system-generated self-referencing
    /// column's. It holds the sequence generator of its maximal supertable,
    /// which each table of the subtable family shares, so no two rows of it
    /// get one REF value. \[DESIGN\] Named as that table is, as an identity
    /// column's is (RULES.md D63), and never restarted.
    SystemReference(SequenceDesc),
    /// [§11.4 GR5g, GR5h, GR5i] A system-time period start column's, or
    /// end column's if `end`. Its values are transaction timestamps, always
    /// generated.
    SystemTime {
        /// The end column, rather than the start.
        end: bool,
    },
    /// [§4.17.9, §11.3 GR4f iv] A derived self-referencing column's. It
    /// holds the names of the derivational attributes its values are
    /// derived from [§14.11 GR7d ii].
    DerivedReference(Vec<String>),
    /// \[EXTENSION\] A pseudo-column of a node or edge table, hidden from
    /// `*` (RULES.md D143).
    Graph(super::GraphColumn),
}

/// [ISO/IEC 9075-2:2023 §4.17.12] What the descriptor of an identity
/// column holds. This is whether its values are always generated or by
/// default, and its sequence generator \[§11.4 GR4, GR5f\].
#[derive(Debug, Clone, PartialEq)]
pub struct Identity {
    /// GENERATED ALWAYS, rather than BY DEFAULT.
    pub always: bool,
    /// \[DESIGN\] Its sequence generator, the table's own and in no schema
    /// (RULES.md D62, D63). Its name is the table's, and its counter is
    /// keyed by that name and its epoch, as any generator's is.
    pub sequence: SequenceDesc,
}

/// [ISO/IEC 9075-2:2023 §4.17.13] A generated column's generation
/// expression, as written \[§11.4 GR5j\], bound over the columns of its
/// row as each statement that writes the table runs (RULES.md D63).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Generation {
    /// The `<value expression>`.
    pub text: String,
    /// The schema of the names in `text` written without one [§5.4 SR8]:
    /// its table's, in a `<schema definition>`; else the session's default
    /// schema as it was defined.
    pub names: String,
    /// [ISO/IEC 9075-2:2023 §4.35.2] The subject routines of its
    /// invocations, fixed as its column was defined (RULES.md D73); of no
    /// table's columns, as it sees its own row alone.
    pub horizon: Horizon,
    /// \[EXTENSION\] (vector design §12.4 R12.6) ASYNC. A row written is
    /// given the null value, and the queue gives its value after commit
    /// (`db/embedding/queue.rs`).
    pub asynchronous: bool,
}

/// [ISO/IEC 9075:1992 §11.4 GR5] The domain a column is of.
#[derive(Debug, Clone)]
pub struct ColumnDomain {
    /// The `<domain name>`.
    pub name: QualifiedName,
    /// The domain's default, which is the column's if it has none of its
    /// own [§11.5 GR2b].
    pub default: Option<ColumnDefault>,
}

/// [ISO/IEC 9075:1992 §11.5 GR1] The default value of a column descriptor,
/// derived from a `<default option>`.
#[derive(Debug, Clone)]
pub enum ColumnDefault {
    /// That of a `<literal>`, or the null value \[GR1a, b\].
    Value(Value),
    /// CURRENT_USER, SESSION_USER, SYSTEM_USER or [ISO/IEC 9075-2:2023
    /// §11.5 GR3e] CURRENT_ROLE, whichever it is when the default is taken
    /// \[GR1c\], of the statement that takes it.
    User(UserFunction),
    /// [ISO/IEC 9075:1992 §6.8] CURRENT_DATE, CURRENT_TIME or
    /// CURRENT_TIMESTAMP, of `precision`, is the instant of the statement
    /// that takes the default \[GR1d\]. If local, it is LOCALTIME or
    /// LOCALTIMESTAMP [ISO/IEC 9075-2:2023 §6.43, §11.5 GR2c].
    Datetime(Moment, u32, bool),
}

impl ColumnDesc {
    /// [ISO/IEC 9075:1992 §11.5 GR2] Its default value, for a statement of
    /// `user` at `now`. Only a datetime default reads the instant. The
    /// value is as it is before store assignment pads a fixed-length
    /// string \[GR1b iii, GR1c ii\]. [ISO/IEC 9075-2:2023 §11.5 GR3a] Of an
    /// identity column or a generated column, it is the null value, its
    /// site unassigned until its value is given it.
    pub fn default_value(&self, user: Principal<'_>, now: Clocked<'_>) -> Value {
        if self.generated.is_some() {
            return Value::Null;
        }
        // [GR2a] its own; [GR2b] its domain's; [GR2c] null.
        let of_domain = self.domain.as_ref().and_then(|d| d.default.as_ref());
        match self.default.as_ref().or(of_domain) {
            Some(ColumnDefault::Value(v)) => v.clone(),
            Some(ColumnDefault::User(f)) => user.value(*f).map_or(Value::Null, |s| Value::Char(s.into())),
            Some(ColumnDefault::Datetime(moment, precision, false)) => current(*moment, *precision, now.instant()),
            Some(ColumnDefault::Datetime(moment, precision, true)) => current_local(*moment, *precision, now.instant()),
            None => Value::Null,
        }
    }

    /// Whether its default, its own or its domain's, reads the statement's
    /// instant. CURRENT_DATE, CURRENT_TIME, CURRENT_TIMESTAMP, LOCALTIME
    /// and LOCALTIMESTAMP do.
    pub fn default_reads_instant(&self) -> bool {
        let of_domain = self.domain.as_ref().and_then(|d| d.default.as_ref());
        self.generated.is_none() && matches!(self.default.as_ref().or(of_domain), Some(ColumnDefault::Datetime(..)))
    }

    /// Of an identity column, what its descriptor holds of it.
    pub fn identity(&self) -> Option<&Identity> {
        if let Some(Generated::Identity(identity)) = &self.generated { Some(identity) } else { None }
    }

    /// Whether it is a system-generated or a derived self-referencing
    /// column [ISO/IEC 9075-2:2023 §4.17.9], whose values an INSERT
    /// generates.
    pub fn generated_reference(&self) -> bool {
        matches!(self.generated, Some(Generated::SystemReference(_) | Generated::DerivedReference(_)))
    }

    /// The sequence generator its values are drawn from, of an identity
    /// column or a system-generated self-referencing column. Its counter is
    /// kept (RULES.md D62).
    pub fn sequence(&self) -> Option<&SequenceDesc> {
        match &self.generated {
            Some(Generated::Identity(identity)) => Some(&identity.sequence),
            Some(Generated::SystemReference(sequence)) => Some(sequence),
            Some(Generated::Graph(g)) => g.sequence(),
            Some(Generated::Expression(_) | Generated::DerivedReference(_) | Generated::SystemTime { .. }) | None => None,
        }
    }

    /// \[EXTENSION\] Of a pseudo-column of a node or edge table, which it
    /// is (RULES.md D143).
    pub fn graph_column(&self) -> Option<&super::GraphColumn> {
        if let Some(Generated::Graph(g)) = &self.generated { Some(g) } else { None }
    }

    /// \[EXTENSION\] Whether it is hidden, as a pseudo-column of a node or
    /// edge table is (RULES.md D143). No `*` gives it, and leaving out an
    /// `<insert column list>` does not name it.
    pub fn hidden(&self) -> bool {
        self.graph_column().is_some()
    }

    /// [ISO/IEC 9075-2:2023 §4.17.2.3] Of a system-time period start or end
    /// column, whether it is the end column.
    pub fn system_time(&self) -> Option<bool> {
        if let Some(Generated::SystemTime { end }) = &self.generated { Some(*end) } else { None }
    }

    /// Of a generated column, its generation expression.
    pub fn generation(&self) -> Option<&Generation> {
        if let Some(Generated::Expression(generation)) = &self.generated { Some(generation) } else { None }
    }

    /// [ISO/IEC 9075-2:2023 §14.11 SR13b, §14.15 SR5] Whether it is a
    /// generated column, or an identity column whose values are always
    /// generated. No statement gives it a value of its own without
    /// OVERRIDING SYSTEM VALUE.
    pub fn always_generated(&self) -> bool {
        match &self.generated {
            Some(Generated::Identity(identity)) => identity.always,
            Some(Generated::Expression(_)) => true,
            // [§14.15 SR3] No statement sets a self-referencing column at
            // all, which `db/typed.rs` refuses apart, or a system-time
            // period column, which `binder/statements.rs` does, as it does
            // an identity pseudo-column of a node or edge table.
            Some(Generated::SystemReference(_) | Generated::DerivedReference(_) | Generated::SystemTime { .. } | Generated::Graph(_))
            | None => false,
        }
    }
}
