//! Domains [ISO/IEC 9075:1992 §11.21-§11.27]. They are `<domain
//! definition>`, `<alter domain statement>`, and a `<data type>` or
//! `<domain name>` where either may be written. Here also is `<assertion
//! definition>` [§11.34].

use super::Parser;
use super::composite::within_nesting;
use crate::ast::ColumnSpecification;
use crate::ast::{
    AlterDomain, AlterDomainAction, AssertionDefinition, DomainDefinition, TableConstraint, TableConstraintKind, TypeName, TypeParam,
    ValueExpression,
};
use crate::error::Result;
use crate::lexer::{Tok, delim, kw};
use crate::value::DataType;
use crate::value::types::Field;
use crate::value::types::composite::nesting;

/// The column VALUE stands for in a domain constraint, as it is bound
/// [ISO/IEC 9075:1992 §6.2 SR5]. No regular identifier is VALUE, since
/// VALUE is a reserved word.
pub const VALUE_COLUMN: &str = "VALUE";

/// \[EXTENSION\] The most parameters a type beyond the standard is
/// written with. This is more than it keeps (`MAX_PARAMS`), since its kind
/// may fold some into others (`SqlType::pack_params`), as VECTOR does with
/// its layout.
const MOST_TYPE_PARAMS: usize = 4;

impl Parser {
    /// [ISO/IEC 9075:1992 §11.21] `<domain definition>` ::= CREATE DOMAIN
    /// `<domain name>` \[AS\] `<data type>` \[`<default clause>`\]
    /// \[`<domain constraint>`...\] \[`<collate clause>`\]. \[EXTENSION\]
    /// It may be of a type beyond the standard (RULES.md D53), and there a
    /// name alone is the type, never a domain, as the binder takes it.
    ///
    /// ```text
    /// <domain definition> ::=
    ///     CREATE DOMAIN <domain name> [ AS ] { <data type> | <extension type> }
    ///       [ <default clause> ] [ <domain constraint>... ] [ <collate clause> ]
    /// ```
    pub(super) fn domain_definition(&mut self) -> Result<DomainDefinition> {
        self.expect_kw(kw::CREATE)?;
        self.expect_kw(kw::DOMAIN)?;
        let name = self.table_name()?;
        self.accept_kw(kw::AS);
        let data_type = self.type_name()?;
        // [ISO/IEC 9075-2:2023 §6.1] The <collate clause> of its <predefined type>.
        let of_type = self.collate_clause()?;
        let default = if self.accept_kw(kw::DEFAULT) { Some(self.default_option()?) } else { None };
        let mut constraints = Vec::new();
        while self.is_kw(kw::CONSTRAINT) || self.is_kw(kw::CHECK) {
            constraints.push(self.domain_constraint()?);
        }
        // [<collate clause>]
        let collate = self.collate_after(of_type)?;
        Ok(DomainDefinition { name, data_type, default, constraints, collate })
    }

    /// [ISO/IEC 9075:1992 §11.21] `<domain constraint>` ::= \[`<constraint
    /// name definition>`\] `<check constraint definition>` \[`<constraint
    /// attributes>`\]. VALUE in it is the column VALUE.
    fn domain_constraint(&mut self) -> Result<TableConstraint> {
        let outer = std::mem::replace(&mut self.in_domain, true);
        let constraint = self.table_constraint();
        self.in_domain = outer;
        let constraint = constraint?;
        if !matches!(constraint.kind, TableConstraintKind::Check(_)) {
            return Err(self.syntax("[ISO/IEC 9075:1992 §11.21] a <domain constraint> is a <check constraint definition>"));
        }
        Ok(constraint)
    }

    /// [ISO/IEC 9075:1992 §11.22] `<alter domain statement>` ::= ALTER
    /// DOMAIN `<domain name>` {SET `<default clause>` | DROP DEFAULT | ADD
    /// `<domain constraint>` | DROP CONSTRAINT `<constraint name>`}
    pub(super) fn alter_domain(&mut self) -> Result<AlterDomain> {
        self.expect_kw(kw::ALTER)?;
        self.expect_kw(kw::DOMAIN)?;
        let name = self.table_name()?;
        let action = if self.accept_kw(kw::SET) {
            self.expect_kw(kw::DEFAULT)?;
            AlterDomainAction::SetDefault(self.default_option()?)
        } else if self.accept_kw(kw::ADD) {
            AlterDomainAction::AddConstraint(self.domain_constraint()?)
        } else {
            self.expect_kw(kw::DROP)?;
            if self.accept_kw(kw::DEFAULT) {
                AlterDomainAction::DropDefault
            } else {
                self.expect_kw(kw::CONSTRAINT)?;
                AlterDomainAction::DropConstraint(self.table_name()?)
            }
        };
        Ok(AlterDomain { name, action })
    }

    /// [ISO/IEC 9075:1992 §11.34] `<assertion definition>` ::= CREATE
    /// ASSERTION `<constraint name>` CHECK ( `<search condition>` )
    /// \[`<constraint attributes>`\]
    pub(super) fn assertion_definition(&mut self) -> Result<AssertionDefinition> {
        self.expect_kw(kw::CREATE)?;
        self.expect_kw(kw::ASSERTION)?;
        let name = self.table_name()?;
        let check = self.check()?;
        Ok(AssertionDefinition { name, check, attributes: self.constraint_attributes()? })
    }

    /// [ISO/IEC 9075:1992 §11.4, §6.10] A `<data type>`, or else a `<domain
    /// name>`; \[EXTENSION\] or a type beyond the standard, its name and
    /// its parameters in parentheses (RULES.md D53).
    ///
    /// ```text
    /// <extension type> ::= <identifier>
    ///     [ <left paren> <unsigned integer> [ <comma> <unsigned integer> ] <right paren> ]
    /// ```
    ///
    /// [ISO/IEC 9075-2:2023 §6.1] A collection's element type and a row's
    /// field type may name a type too, nested no deeper than
    /// `MAX_TYPE_NESTING`.
    pub(super) fn type_name(&mut self) -> Result<TypeName> {
        let at = self.here();
        let base = self.named_or_row()?;
        let t = self.collection_suffix()?.into_iter().fold(base, |t, kind| match t {
            TypeName::Data(element) => TypeName::Data(kind.of(element)),
            TypeName::Domain(_)
            | TypeName::Extension { .. }
            | TypeName::Collection(..)
            | TypeName::Row(_)
            | TypeName::Reference(..)
            | TypeName::XmlSchema(..) => TypeName::Collection(Box::new(t), kind),
        });
        within_nesting(type_nesting(&t), at)?;
        Ok(t)
    }

    /// A `<predefined type>`, a `<row type>`, or a name, of a type beyond
    /// the standard with its parameters.
    fn named_or_row(&mut self) -> Result<TypeName> {
        if self.at_row_type() {
            let fields = self.row_fields(Parser::type_name)?;
            if !fields.iter().all(|(_, t)| matches!(t, TypeName::Data(_))) {
                return Ok(TypeName::Row(fields));
            }
            let data = |(name, t): (String, TypeName)| match t {
                TypeName::Data(data_type) => Some(Field { name, data_type, unnamed: false }),
                TypeName::Domain(_)
                | TypeName::Extension { .. }
                | TypeName::Collection(..)
                | TypeName::Row(_)
                | TypeName::Reference(..)
                | TypeName::XmlSchema(..) => None,
            };
            return Ok(TypeName::Data(DataType::row(fields.into_iter().filter_map(data).collect())));
        }
        // [ISO/IEC 9075-2:2023 §6.1] a <reference type>.
        if self.at_reference_type() {
            return self.reference_type();
        }
        // [ISO/IEC 9075-14:2006 draft §6.1] an <XML type>, which names a
        // registered XML Schema if of XMLSCHEMA.
        if self.at_xml_type() {
            return self.xml_type_name();
        }
        if !matches!(self.peek(), Tok::Identifier(_))
            || self.at_boolean_type()
            || self.at_json_type()
            || self.at_binary_type()
            || self.at_lob_type()
            || self.at_decfloat_type()
            || self.at_bigint_type()
        {
            return Ok(TypeName::Data(self.predefined_type()?));
        }
        let name = self.table_name()?;
        if !self.accept_delim(delim::LEFT_PAREN) {
            return Ok(TypeName::Domain(name));
        }
        let mut params = vec![self.type_param()?];
        while params.len() < MOST_TYPE_PARAMS && self.accept_delim(delim::COMMA) {
            params.push(self.type_param()?);
        }
        self.expect_delim(delim::RIGHT_PAREN)?;
        Ok(TypeName::Extension { name, params })
    }

    /// \[EXTENSION\] A parameter of a type beyond the standard. It is an
    /// unsigned integer, `*`, or an identifier or key word, which its kind
    /// gives a number as the type is resolved (RULES.md D53).
    fn type_param(&mut self) -> Result<TypeParam> {
        let word = match self.peek() {
            Tok::Identifier(word) => word.clone(),
            Tok::KeyWord(word) => (*word).to_owned(),
            Tok::Delimiter(delim::ASTERISK) => delim::ASTERISK.to_owned(),
            Tok::Delimiter(_)
            | Tok::ExactNumeric(_)
            | Tok::ApproximateNumeric(_)
            | Tok::CharacterString(_)
            | Tok::BinaryString(_)
            | Tok::Introducer(_)
            | Tok::LargeObjectLength(_)
            | Tok::End => return self.unsigned_integer().map(TypeParam::Number),
        };
        self.advance();
        Ok(TypeParam::Word(word))
    }

    /// [ISO/IEC 9075:1992 §6.2 SR5] VALUE, written in a domain constraint
    /// alone, as the column VALUE.
    pub(super) fn value_reference(&mut self) -> Result<ValueExpression> {
        let at = self.here();
        if !self.in_domain {
            return Err(self.rule("[ISO/IEC 9075:1992 §6.2 SR5] VALUE is of a domain constraint alone"));
        }
        self.expect_kw(kw::VALUE)?;
        Ok(ValueExpression::Column(ColumnSpecification { qualifier: None, column: VALUE_COLUMN.to_owned(), catalog: None, at }))
    }
}

/// How deep collections and rows nest in `t`, as written. A type it names
/// counts as none, and its own nesting is checked as it is resolved.
fn type_nesting(t: &TypeName) -> usize {
    match t {
        TypeName::Data(d) => nesting(d),
        TypeName::Domain(_) | TypeName::Extension { .. } | TypeName::Reference(..) | TypeName::XmlSchema(..) => 0,
        TypeName::Collection(element, _) => type_nesting(element).saturating_add(1),
        TypeName::Row(fields) => fields.iter().map(|(_, f)| type_nesting(f)).max().unwrap_or(0).saturating_add(1),
    }
}
