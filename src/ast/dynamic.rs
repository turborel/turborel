//! Abstract syntax of dynamic SQL [ISO/IEC 9075:1992 §17]. It covers its
//! statements, the names of prepared statements, cursors and descriptor
//! areas they use [§5.4], their `<using clause>`s [§17.9] and the
//! `<descriptor item name>`s [§17.4].

use super::{FetchOrientation, ParameterSpecification, SetClause, TableName, ValueSpecification};

/// [ISO/IEC 9075:1992 §5.4] `<scope option>` ::= GLOBAL | LOCAL: of an
/// extended name, LOCAL if none is written \[SR17\].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scope {
    /// LOCAL, of the module, here the session that plays its part.
    Local,
    /// GLOBAL, of the SQL-session.
    Global,
    /// [ISO/IEC 9075-2:2023 §5.4] PTF, a `<PTF descriptor name>` or `<PTF
    /// cursor name>`, of the PTF data area of the polymorphic table
    /// function whose component procedure runs (Feature B209).
    Ptf,
}

/// [ISO/IEC 9075:1992 §5.4] An `<extended statement name>`, `<extended
/// cursor name>` or `<descriptor name>` ::= \[`<scope option>`\] `<simple
/// value specification>`.
#[derive(Debug, Clone)]
pub struct ExtendedName {
    /// Its scope.
    pub scope: Scope,
    /// The `<simple value specification>` whose value is the name.
    pub value: ValueSpecification,
    /// Where it begins in the statement.
    pub at: usize,
}

/// [ISO/IEC 9075:1992 §5.4] An `<SQL statement name>` ::= `<statement
/// name>` | `<extended statement name>`; or a `<dynamic cursor name>` ::=
/// `<cursor name>` | `<extended cursor name>`.
#[derive(Debug, Clone)]
pub enum DynamicName {
    /// A `<statement name>` or `<cursor name>`. It is an `<identifier>`,
    /// and where it is written.
    Named(String, usize),
    /// An extended name.
    Extended(ExtendedName),
}

/// [ISO/IEC 9075:1992 §17.9] `<using clause>` ::= `<using arguments>` |
/// `<using descriptor>`; USING or INTO as its Syntax Rule 1 allows where
/// it stands.
#[derive(Debug, Clone)]
pub enum UsingClause {
    /// `<using arguments>`. Each `<argument>` is a `<target specification>`.
    Arguments(Vec<ParameterSpecification>),
    /// `<using descriptor>` ::= {USING | INTO} SQL DESCRIPTOR `<descriptor
    /// name>`.
    Descriptor(ExtendedName),
}

/// [ISO/IEC 9075:1992 §17.4] `<descriptor item name>`. These are the fields
/// of an item descriptor area [§17.1, Table 17].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DescriptorItem {
    /// TYPE.
    Type,
    /// LENGTH.
    Length,
    /// OCTET_LENGTH.
    OctetLength,
    /// RETURNED_LENGTH.
    ReturnedLength,
    /// RETURNED_OCTET_LENGTH.
    ReturnedOctetLength,
    /// PRECISION.
    Precision,
    /// SCALE.
    Scale,
    /// DATETIME_INTERVAL_CODE.
    DatetimeIntervalCode,
    /// DATETIME_INTERVAL_PRECISION.
    DatetimeIntervalPrecision,
    /// NULLABLE.
    Nullable,
    /// INDICATOR.
    Indicator,
    /// DATA.
    Data,
    /// NAME.
    Name,
    /// UNNAMED.
    Unnamed,
    /// COLLATION_CATALOG.
    CollationCatalog,
    /// COLLATION_SCHEMA.
    CollationSchema,
    /// COLLATION_NAME.
    CollationName,
    /// CHARACTER_SET_CATALOG.
    CharacterSetCatalog,
    /// CHARACTER_SET_SCHEMA.
    CharacterSetSchema,
    /// CHARACTER_SET_NAME.
    CharacterSetName,
    /// [ISO/IEC 9075-2:2023 §20.1, Table 29] LEVEL, how deep it is among
    /// the items that describe a row's fields and an array's element.
    Level,
    /// [ISO/IEC 9075-2:2023 §20.1, Table 29] DEGREE, of a row type.
    Degree,
    /// [ISO/IEC 9075-2:2023 §20.1, Table 29] CARDINALITY, an array type's
    /// maximum.
    Cardinality,
    /// [ISO/IEC 9075-2:2023 §20.1, Table 29] RETURNED_CARDINALITY, of an
    /// array put in DATA.
    ReturnedCardinality,
    /// [ISO/IEC 9075-2:2023 §20.1, Table 29] USER_DEFINED_TYPE_CATALOG, of
    /// a user-defined type's name.
    UserDefinedTypeCatalog,
    /// [ISO/IEC 9075-2:2023 §20.1, Table 29] USER_DEFINED_TYPE_SCHEMA.
    UserDefinedTypeSchema,
    /// [ISO/IEC 9075-2:2023 §20.1, Table 29] USER_DEFINED_TYPE_NAME.
    UserDefinedTypeName,
    /// [ISO/IEC 9075-2:2023 §20.1, Table 29] USER_DEFINED_TYPE_CODE, its
    /// category's code [Table 34].
    UserDefinedTypeCode,
    /// [ISO/IEC 9075-2:2023 §20.1, Table 29] SCOPE_CATALOG, of a reference
    /// type's scope's name.
    ScopeCatalog,
    /// [ISO/IEC 9075-2:2023 §20.1, Table 29] SCOPE_SCHEMA.
    ScopeSchema,
    /// [ISO/IEC 9075-2:2023 §20.1, Table 29] SCOPE_NAME.
    ScopeName,
    /// [ISO/IEC 9075-2:2023 §20.1, Table 29] KEY_MEMBER. It is 1 of a column of
    /// the key KEY_TYPE says [§20.10 GR7c i 3], else 0.
    KeyMember,
    /// [ISO/IEC 9075-2:2023 §9.24 GR2b iii 2 D III, Table 29]
    /// SORT_DIRECTION, of an ordering column of a table argument. It is 1
    /// of ASC and -1 of DESC (Feature B209).
    SortDirection,
    /// [ISO/IEC 9075-2:2023 §9.24 GR2b iii 2 D IV, Table 29]
    /// NULL_ORDERING. It is 1 of NULLS FIRST, -1 of NULLS LAST (Feature B209).
    NullOrdering,
    /// [ISO/IEC 9075-2:2023 §20.10 GR7e iv, Table 29] PARAMETER_MODE, of a
    /// `?` of a CALL, is its parameter's mode's code [Table 33].
    ParameterMode,
    /// [ISO/IEC 9075-2:2023 §20.10 GR7e v, Table 29]
    /// PARAMETER_ORDINAL_POSITION, of a `?` of a CALL, is its parameter's.
    ParameterOrdinalPosition,
    /// [ISO/IEC 9075-2:2023 §20.10 GR7e vi, Table 29]
    /// PARAMETER_SPECIFIC_CATALOG, of a `?` of a CALL, is that of the procedure's
    /// specific name.
    ParameterSpecificCatalog,
    /// [ISO/IEC 9075-2:2023 §20.10 GR7e vi, Table 29]
    /// PARAMETER_SPECIFIC_SCHEMA.
    ParameterSpecificSchema,
    /// [ISO/IEC 9075-2:2023 §20.10 GR7e vi, Table 29]
    /// PARAMETER_SPECIFIC_NAME.
    ParameterSpecificName,
}

/// [ISO/IEC 9075:1992 §17.4] Each `<descriptor item name>`, as written.
const ITEM_NAMES: [(&str, DescriptorItem); 39] = [
    ("TYPE", DescriptorItem::Type),
    ("LENGTH", DescriptorItem::Length),
    ("OCTET_LENGTH", DescriptorItem::OctetLength),
    ("RETURNED_LENGTH", DescriptorItem::ReturnedLength),
    ("RETURNED_OCTET_LENGTH", DescriptorItem::ReturnedOctetLength),
    ("PRECISION", DescriptorItem::Precision),
    ("SCALE", DescriptorItem::Scale),
    ("DATETIME_INTERVAL_CODE", DescriptorItem::DatetimeIntervalCode),
    ("DATETIME_INTERVAL_PRECISION", DescriptorItem::DatetimeIntervalPrecision),
    ("NULLABLE", DescriptorItem::Nullable),
    ("INDICATOR", DescriptorItem::Indicator),
    ("DATA", DescriptorItem::Data),
    ("NAME", DescriptorItem::Name),
    ("UNNAMED", DescriptorItem::Unnamed),
    ("COLLATION_CATALOG", DescriptorItem::CollationCatalog),
    ("COLLATION_SCHEMA", DescriptorItem::CollationSchema),
    ("COLLATION_NAME", DescriptorItem::CollationName),
    ("CHARACTER_SET_CATALOG", DescriptorItem::CharacterSetCatalog),
    ("CHARACTER_SET_SCHEMA", DescriptorItem::CharacterSetSchema),
    ("CHARACTER_SET_NAME", DescriptorItem::CharacterSetName),
    ("LEVEL", DescriptorItem::Level),
    ("DEGREE", DescriptorItem::Degree),
    ("CARDINALITY", DescriptorItem::Cardinality),
    ("RETURNED_CARDINALITY", DescriptorItem::ReturnedCardinality),
    ("USER_DEFINED_TYPE_CATALOG", DescriptorItem::UserDefinedTypeCatalog),
    ("USER_DEFINED_TYPE_SCHEMA", DescriptorItem::UserDefinedTypeSchema),
    ("USER_DEFINED_TYPE_NAME", DescriptorItem::UserDefinedTypeName),
    ("USER_DEFINED_TYPE_CODE", DescriptorItem::UserDefinedTypeCode),
    ("SCOPE_CATALOG", DescriptorItem::ScopeCatalog),
    ("SCOPE_SCHEMA", DescriptorItem::ScopeSchema),
    ("SCOPE_NAME", DescriptorItem::ScopeName),
    ("KEY_MEMBER", DescriptorItem::KeyMember),
    ("SORT_DIRECTION", DescriptorItem::SortDirection),
    ("NULL_ORDERING", DescriptorItem::NullOrdering),
    ("PARAMETER_MODE", DescriptorItem::ParameterMode),
    ("PARAMETER_ORDINAL_POSITION", DescriptorItem::ParameterOrdinalPosition),
    ("PARAMETER_SPECIFIC_CATALOG", DescriptorItem::ParameterSpecificCatalog),
    ("PARAMETER_SPECIFIC_SCHEMA", DescriptorItem::ParameterSpecificSchema),
    ("PARAMETER_SPECIFIC_NAME", DescriptorItem::ParameterSpecificName),
];

impl DescriptorItem {
    /// The item `word` names, if it names one.
    pub fn named(word: &str) -> Option<DescriptorItem> {
        ITEM_NAMES.iter().find(|(name, _)| *name == word).map(|(_, item)| *item)
    }

    /// Its name, as written.
    pub fn name(self) -> &'static str {
        ITEM_NAMES.iter().find(|(_, item)| *item == self).map_or("", |(name, _)| *name)
    }
}

/// [ISO/IEC 9075-2:2023 §20.4] A `<header item name>` of the header of an
/// SQL descriptor area [§20.1, Table 28].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderItem {
    /// COUNT, of every item descriptor area set.
    Count,
    /// TOP_LEVEL_COUNT, of those of LEVEL 0.
    TopLevelCount,
    /// KEY_TYPE, of the result DESCRIBE OUTPUT described, is 1 of its primary
    /// key, 2 of its preferred candidate key, else 0 [§20.10 GR6d].
    KeyType,
}

/// [ISO/IEC 9075:1992 §17.4] `<get descriptor information>`.
#[derive(Debug, Clone)]
pub enum GetDescriptor {
    /// [ISO/IEC 9075-2:2023 §20.4] `<get header information>` \[{,
    /// `<get header information>`}...\]. Each is `<simple target
    /// specification>` = `<header item name>`.
    Header(Vec<(ParameterSpecification, HeaderItem)>),
    /// VALUE `<item number>` `<get item information>` \[{, ...}...\].
    Value {
        /// The `<item number>`.
        number: ValueSpecification,
        /// Each `<simple target specification 2>` = `<descriptor item name>`.
        items: Vec<(ParameterSpecification, DescriptorItem)>,
    },
}

/// [ISO/IEC 9075:1992 §17.5] `<set descriptor information>`.
#[derive(Debug, Clone)]
pub enum SetDescriptor {
    /// `<set count>` ::= COUNT = `<simple value specification 1>`.
    Count(ValueSpecification),
    /// VALUE `<item number>` `<set item information>` \[{, ...}...\].
    Value {
        /// The `<item number>`.
        number: ValueSpecification,
        /// Each `<descriptor item name>` = `<simple value specification 2>`.
        items: Vec<(DescriptorItem, ValueSpecification)>,
    },
}

/// [ISO/IEC 9075:1992 §17.10, §17.11] An `<execute statement>` or an
/// `<execute immediate statement>`, which runs a statement prepared as a
/// statement of its own.
#[derive(Debug, Clone)]
pub enum ExecuteStatement {
    /// [§17.10] EXECUTE `<SQL statement name>` \[`<result using clause>`\]
    /// \[`<parameter using clause>`\].
    Prepared {
        /// The `<SQL statement name>`.
        name: DynamicName,
        /// The `<result using clause>`, of INTO, if written.
        result: Option<Box<UsingClause>>,
        /// The `<parameter using clause>`, of USING, if written.
        parameters: Option<Box<UsingClause>>,
    },
    /// [§17.11] EXECUTE IMMEDIATE `<SQL statement variable>`.
    Immediate(ValueSpecification),
}

/// [ISO/IEC 9075:1992 §17] An `<SQL dynamic statement>` [§12.5] but
/// EXECUTE and EXECUTE IMMEDIATE, and the `<dynamic declare cursor>`'s
/// statements. Each is as its Subclause gives it.
#[derive(Debug, Clone)]
pub enum DynamicStatement {
    /// [§17.2] ALLOCATE DESCRIPTOR `<descriptor name>` \[WITH MAX
    /// `<occurrences>`\].
    AllocateDescriptor {
        /// The `<descriptor name>`.
        name: ExtendedName,
        /// The `<occurrences>`, if written.
        max: Option<ValueSpecification>,
    },
    /// [§17.3] DEALLOCATE DESCRIPTOR `<descriptor name>`.
    DeallocateDescriptor(ExtendedName),
    /// [§17.4] GET DESCRIPTOR `<descriptor name>` `<get descriptor
    /// information>`.
    GetDescriptor {
        /// The `<descriptor name>`.
        name: ExtendedName,
        /// What it gets.
        info: GetDescriptor,
    },
    /// [§17.5] SET DESCRIPTOR `<descriptor name>` `<set descriptor
    /// information>`.
    SetDescriptor {
        /// The `<descriptor name>`.
        name: ExtendedName,
        /// What it sets.
        info: SetDescriptor,
    },
    /// [§17.6] PREPARE `<SQL statement name>` FROM `<SQL statement
    /// variable>`.
    Prepare {
        /// The `<SQL statement name>`.
        name: DynamicName,
        /// The `<SQL statement variable>`.
        source: ValueSpecification,
    },
    /// [§17.7] DEALLOCATE PREPARE `<SQL statement name>`.
    DeallocatePrepare(DynamicName),
    /// [§17.8] DESCRIBE \[INPUT | OUTPUT\] `<SQL statement name>` `<using
    /// descriptor>` [ISO/IEC 9075-2:2023 §20.10] \[`<nesting option>`\].
    Describe {
        /// INPUT, rather than OUTPUT, written or implicit.
        input: bool,
        /// WITH NESTING, rather than WITHOUT NESTING, written or implicit
        /// \[SR2\]. The items of a row's fields and an array's element are
        /// described too.
        nesting: bool,
        /// The `<SQL statement name>`.
        name: DynamicName,
        /// The `<descriptor name>` of its `<using descriptor>`.
        descriptor: ExtendedName,
    },
    /// [§17.13] ALLOCATE `<extended cursor name>` \[INSENSITIVE\] \[SCROLL\]
    /// CURSOR FOR `<extended statement name>`.
    AllocateCursor {
        /// The `<extended cursor name>`.
        cursor: ExtendedName,
        /// INSENSITIVE was written.
        insensitive: bool,
        /// SCROLL was written.
        scroll: bool,
        /// The `<extended statement name>`.
        statement: ExtendedName,
    },
    /// [§17.14] OPEN `<dynamic cursor name>` \[`<using clause>`\]. It is
    /// of an extended name, or with a `<using clause>`.
    Open {
        /// The `<dynamic cursor name>`.
        cursor: DynamicName,
        /// The `<using clause>`, of USING, if written.
        using: Option<UsingClause>,
    },
    /// [§17.15] FETCH \[\[`<fetch orientation>`\] FROM\] `<dynamic cursor
    /// name>` `<using clause>`, of INTO. It is of an extended name, or into
    /// a descriptor.
    Fetch {
        /// The `<dynamic cursor name>`.
        cursor: DynamicName,
        /// The `<fetch orientation>`. It is NEXT if none is written \[SR1\].
        orientation: FetchOrientation,
        /// The `<using clause>`.
        using: UsingClause,
    },
    /// [§17.16] CLOSE `<extended cursor name>`.
    Close(ExtendedName),
    /// [§17.17] DELETE FROM `<table name>` WHERE CURRENT OF `<extended
    /// cursor name>`.
    DeletePositioned {
        /// The `<table name>`.
        table: TableName,
        /// [ISO/IEC 9075-2:2023 §14.8] ONLY ( `<table name>` ) was written.
        only: bool,
        /// The `<extended cursor name>`.
        cursor: ExtendedName,
    },
    /// [§17.18] UPDATE `<table name>` SET `<set clause>` \[{, `<set
    /// clause>`}...\] WHERE CURRENT OF `<extended cursor name>`.
    UpdatePositioned {
        /// The `<table name>`.
        table: TableName,
        /// [ISO/IEC 9075-2:2023 §14.13] ONLY ( `<table name>` ) was written.
        only: bool,
        /// The `<set clause>`s, in order.
        set: Vec<SetClause>,
        /// The `<extended cursor name>`.
        cursor: ExtendedName,
    },
    /// [ISO/IEC 9075-2:2023 §20.6] `<copy descriptor statement>`. It is
    /// COPY `<source descriptor name>` TO `<target descriptor name>`, whole
    /// or one item (Feature B209).
    CopyDescriptor {
        /// The `<source descriptor name>`.
        source: ExtendedName,
        /// The `<target descriptor name>`, a `<PTF descriptor name>`.
        target: ExtendedName,
        /// Of a `<copy item descriptor statement>`, its item numbers and
        /// what it copies.
        item: Option<Box<CopiedItem>>,
    },
    /// [ISO/IEC 9075-2:2023 §20.28] `<pipe row statement>` ::= PIPE ROW
    /// `<PTF descriptor name>` (Feature B209).
    PipeRow(ExtendedName),
}

/// [ISO/IEC 9075-2:2023 §20.6] What a `<copy item descriptor statement>`
/// copies. It copies VALUE `<item number 1>` ( `<copy descriptor options>`
/// ) of the source, to VALUE `<item number 2>` of the target.
#[derive(Debug, Clone)]
pub struct CopiedItem {
    /// `<item number 1>`.
    pub from: ValueSpecification,
    /// `<item number 2>`.
    pub to: ValueSpecification,
    /// `<copy descriptor options>`.
    pub options: CopyOptions,
}

/// [ISO/IEC 9075-2:2023 §20.6] `<copy descriptor options>` ::= NAME | TYPE
/// | NAME , TYPE | DATA.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyOptions {
    /// NAME.
    Name,
    /// TYPE.
    Type,
    /// NAME , TYPE.
    NameType,
    /// DATA.
    Data,
}
