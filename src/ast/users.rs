//! Abstract syntax of the statements of users (RULES.md D43).

/// \[EXTENSION\] A statement of users or of the database's owner (RULES.md D43), run outside a
/// transaction by the database's owner. ISO/IEC 9075:1992 has none. Which
/// identifiers are authorization identifiers is implementation-defined
/// [§5.4; Annex B, item 41].
#[derive(Debug, Clone)]
pub enum UserStatement {
    /// `<user definition>` ::= CREATE USER `<authorization identifier>`
    /// \[WITH\] { PASSWORD `<character string literal>` \[OR
    /// CERTIFICATE\] | CERTIFICATE } \[`<user property>`...\] (RULES.md
    /// D2734)
    Create {
        /// The `<authorization identifier>`, and where it begins.
        name: (String, usize),
        /// The password, the literal's value, none of CERTIFICATE alone.
        password: Option<String>,
        /// Whether CERTIFICATE is written.
        certificate: bool,
        /// The `<user limit>`s, in the order written (RULES.md D1485).
        limits: Vec<UserLimit>,
        /// The `<default role>`, if written (RULES.md D2600).
        role: Option<DefaultRole>,
    },
    /// `<alter user statement>` ::= ALTER USER `<authorization identifier>`
    /// \[WITH\] PASSWORD `<character string literal>`
    Alter {
        /// The `<authorization identifier>`, and where it begins.
        name: (String, usize),
        /// The new password.
        password: String,
    },
    /// `<alter user statement>` ::= ALTER USER `<authorization identifier>`
    /// SIGN IN BY `<sign-in mechanisms>`. The user signs in by the
    /// mechanisms written from then on (RULES.md D2735).
    SignIn {
        /// The `<authorization identifier>`, and where it begins.
        name: (String, usize),
        /// The mechanisms written.
        by: SignInBy,
    },
    /// `<alter user statement>` ::= ALTER USER `<authorization identifier>`
    /// \[NO\] CREATE ROLE. The user is allowed, or no more, to create roles
    /// [ISO/IEC 9075-2:2023 §12.4, IW141].
    RoleCreator {
        /// The `<authorization identifier>`, and where it begins.
        name: (String, usize),
        /// Whether it may. It is false of NO.
        allowed: bool,
    },
    /// `<alter user statement>` ::= ALTER USER `<authorization identifier>`
    /// \[NOT\] PROTECTED. The owner protects the user from every holder of
    /// USER_ADMIN, or protects it no more (RULES.md D3062).
    Protected {
        /// The `<authorization identifier>`, and where it begins.
        name: (String, usize),
        /// Whether it is protected. It is false of NOT.
        protected: bool,
    },
    /// `<alter user statement>` ::= ALTER USER `<authorization identifier>`
    /// `<user property>`... The limits named are set, or taken away, and the
    /// others stay (RULES.md D1485). So is the default role, if written
    /// (RULES.md D2600).
    Properties {
        /// The `<authorization identifier>`, and where it begins.
        name: (String, usize),
        /// The `<user limit>`s, in the order written, each named once.
        limits: Vec<UserLimit>,
        /// The `<default role>`, if written.
        role: Option<DefaultRole>,
    },
    /// `<alter user statement>` ::= ALTER USER `<authorization identifier>`
    /// `<certificate cutoff>`. The user's certificates issued before the
    /// cutoff sign it in no more, or with none any of its certificates does
    /// again (RULES.md D3020).
    Cutoff {
        /// The `<authorization identifier>`, and where it begins.
        name: (String, usize),
        /// The cutoff, none of REFUSE NO CERTIFICATES.
        cutoff: Option<CutoffTime>,
    },
    /// SET STATEMENT LOG { ON | OFF }. The log of the user's statements is
    /// turned on or off (RULES.md D2980).
    StatementLog {
        /// The `<authorization identifier>`, and where it begins.
        name: (String, usize),
        /// Whether ON is written.
        on: bool,
    },
    /// `<drop user statement>` ::= DROP USER `<authorization identifier>`
    Drop {
        /// The `<authorization identifier>`, and where it begins.
        name: (String, usize),
    },
    /// `<alter database statement>` ::= ALTER DATABASE OWNER TO
    /// `<authorization identifier>`. The database is handed on to the user.
    Owner {
        /// The `<authorization identifier>`, and where it begins.
        name: (String, usize),
    },
    /// `<alter database statement>` ::= ALTER DATABASE REPLICATION MEMBERS
    /// `<character string literal>`. The group of replicas is reconfigured
    /// to the members the literal names (RULES.md D57).
    Members {
        /// The literal's value, and where it begins.
        members: (String, usize),
    },
    /// `<alter database statement>` ::= ALTER DATABASE REPLICATION PRIMARY
    /// TO `<unsigned integer>`. The group's primacy is handed to the member
    /// of that number (RULES.md D1490).
    Primary {
        /// The member's number, and where it begins.
        member: (u32, usize),
    },
    /// \[EXTENSION\] `<backup statement>` ::= BACKUP DATABASE TO
    /// `<character string literal>` \[INCREMENTAL \[FROM `<character string
    /// literal>`\]\] \[LABEL `<character string literal>`\] (RULES.md D160).
    Backup {
        /// The target's location.
        location: String,
        /// INCREMENTAL, the id of the backup it follows, or empty for the
        /// newest.
        incremental: Option<String>,
        /// The label, or empty.
        label: String,
    },
    /// \[EXTENSION\] `<restore point statement>` ::= CREATE RESTORE POINT
    /// `<identifier>` (RULES.md D164).
    RestorePoint {
        /// The point's name, and where it begins.
        name: (String, usize),
    },
    /// \[EXTENSION\] `<rescan statement>` ::= RESCAN BACKUP TARGET
    /// `<character string literal>` (RULES.md D166).
    Rescan {
        /// The target's location.
        location: String,
    },
    /// \[EXTENSION\] `<create copy statement>` ::= CREATE DATABASE COPY
    /// `<character string literal>` \[AS OF `<copy point>`\] (RULES.md D1543).
    CreateCopy {
        /// The copy's directory, and where it begins.
        location: (String, usize),
        /// The point it is a copy as of.
        point: CopyPoint,
    },
    /// \[EXTENSION\] `<drop copy statement>` ::= DROP DATABASE COPY
    /// `<character string literal>` (RULES.md D1543).
    DropCopy {
        /// The copy's directory, and where it begins.
        location: (String, usize),
    },
    /// \[EXTENSION\] `<restore range statement>` ::= ALTER RANGE `<unsigned
    /// integer>` RESTORE AS OF `<copy point>` (RULES.md D3750).
    RestoreRange {
        /// The range, and where its number begins.
        range: (u64, usize),
        /// The point it is restored as of, never the end.
        point: CopyPoint,
    },
    /// \[EXTENSION\] `<alter range statement>` ::= ALTER RANGE `<unsigned
    /// integer>` `<range hand-off>` (RULES.md D3793).
    HandRange {
        /// The range, and where its number begins.
        range: (u64, usize),
        /// What it does.
        action: RangeAction,
    },
}

/// \[EXTENSION\] `<range hand-off>` ::= BOUND | SPLIT AT `<range key>`
/// INTO RANGE `<unsigned integer>` | MERGE INTO RANGE `<unsigned integer>`
/// | MOVE BOUNDARY TO `<range key>` (RULES.md D3793).
#[derive(Debug, Clone)]
pub enum RangeAction {
    /// BOUND: the range holds every key.
    Bound,
    /// SPLIT: the range's keys from the key up go to the range named.
    Split(RangeKey, u64),
    /// MERGE: every key of the range goes to the range named.
    Merge(u64),
    /// MOVE BOUNDARY: the boundary of the range nearer the key moves to it.
    Move(RangeKey),
}

/// \[EXTENSION\] `<range key>` ::= `<table name>` `<left paren>`
/// `<literal>` \[ { `<comma>` `<literal>` }... \] `<right paren>`: the key
/// of the table's row whose primary key's first columns hold the
/// literals, the rest least (RULES.md D3793).
#[derive(Debug, Clone)]
pub struct RangeKey {
    /// The table.
    pub table: crate::ast::TableName,
    /// The literals, in the order written.
    pub values: Vec<crate::ast::Literal>,
}

/// \[EXTENSION\] `<copy point>` ::= POSITION `<unsigned integer>` |
/// TIMESTAMP `<character string literal>` | RESTORE POINT `<identifier>`,
/// or none written, the end of the log (RULES.md D1543).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyPoint {
    /// None written.
    End,
    /// POSITION, the record's.
    Position(u64),
    /// TIMESTAMP, its `<timestamp string>` and where it begins.
    Timestamp(String, usize),
    /// RESTORE POINT, its name.
    Point(String),
}

/// \[EXTENSION\] `<limited resource>` ::= CONNECTION | STATEMENT | WORKER,
/// what a `<user limit>` bounds of a user's (RULES.md D1485).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitedResource {
    /// CONNECTION, the connections its clients hold at once.
    Connection,
    /// STATEMENT, the statements its sessions run at once.
    Statement,
    /// WORKER, the executor's workers its statements hold at once.
    Worker,
}

/// \[EXTENSION\] `<user limit>` ::= `<limited resource>` LIMIT `<unsigned
/// integer>` | NO `<limited resource>` LIMIT. It is the resource and its
/// limit, none of NO (RULES.md D1485).
pub type UserLimit = (LimitedResource, Option<u32>);

/// \[EXTENSION\] `<sign-in mechanisms>` ::= PASSWORD \[`<character string
/// literal>`\] \[OR CERTIFICATE\] | CERTIFICATE, how a user signs in
/// (RULES.md D2735).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInBy {
    /// PASSWORD, with its literal's value if one is written; none of
    /// CERTIFICATE alone.
    pub password: Option<Option<String>>,
    /// Whether CERTIFICATE is written.
    pub certificate: bool,
}

/// \[EXTENSION\] `<cutoff time>` ::= TIMESTAMP `<timestamp string>` |
/// CURRENT_TIMESTAMP, the instant before which a user's certificates were
/// issued that sign it in no more (RULES.md D3020, D3021).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CutoffTime {
    /// TIMESTAMP, its `<timestamp string>` and where it begins.
    Timestamp(String, usize),
    /// CURRENT_TIMESTAMP, the database clock's instant as it runs.
    Now,
}

/// \[EXTENSION\] `<default role>` ::= DEFAULT ROLE `<role name>` | NO DEFAULT
/// ROLE. It is the role its user's sessions start with, none of NO, and
/// where the role's name begins, or NO (RULES.md D2600).
pub type DefaultRole = (Option<String>, usize);
