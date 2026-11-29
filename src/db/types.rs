//! \[EXTENSION\] Data types beyond the standard, as plug-ins (RULES.md D53).
//! They are registered with the database before it is opened from its
//! files, as a storage engine is, since its catalog and log may hold values
//! of them. This module also finds the data type a type name written names.
//! It is a domain's, a user-defined type [ISO/IEC 9075-2:2023 §6.1]
//! (RULES.md D69), or a plug-in's.

use super::{Database, State, api, rule};
use crate::ast::{TableName, TypeName, TypeParam};
use crate::binder::qualify;
use crate::catalog::{DomainDesc, Who, owner_of, sole};
use crate::diagnostics::Extension;
use crate::error::{At, Code, Result, fail};
use crate::lexer::authorization_identifier;
use crate::value::types::composite::nesting;
use crate::value::types::{ExtensionType, Field, MAX_PARAMS, MAX_TYPE_NESTING, TypeParams, TypeRegistry};
use crate::value::{DataType, SqlType};

impl Database {
    /// \[EXTENSION\] Registers a data type beyond the standard, under its
    /// kind's name, which a `<data type>` writes, and its values' bytes in
    /// the catalog, the log and on the wire carry (RULES.md D53). It is
    /// registered before the database is opened from its files, if they hold
    /// values of it. A type registered lives as long as the program, as its
    /// code does, because every value of it refers to it.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if its name is not a regular identifier written as SQL
    /// text takes it (in upper case, no key word), or a type of its name is
    /// registered already; or a setting it declares is refused
    /// (`Configurable`, RULES.md D36).
    pub fn register_type(&self, kind: Box<dyn SqlType>) -> Result<()> {
        let name = kind.name().to_owned();
        if authorization_identifier(&name).ok().as_deref() != Some(name.as_str()) {
            return Err(api(format!("[DESIGN] a type is named by a regular identifier in upper case, no key word, not {name}")));
        }
        if self.snapshot()?.types.get(&name).is_some() {
            return Err(api(format!("[DESIGN] a type {name} is registered already")));
        }
        // It is leaked only once nothing can refuse it, so a refused type is
        // dropped.
        let done = self.change(|st| -> Result<&'static dyn SqlType> {
            if st.types.get(&name).is_some() {
                return Err(api(format!("[DESIGN] a type {name} is registered already")));
            }
            st.declare_plugin(&name, kind.configurable())?;
            let kind: &'static dyn SqlType = Box::leak(kind);
            st.types.add(kind)?;
            Ok(kind)
        });
        self.registered((Extension::DataType, &name), done.and_then(|leaked| self.tell_plugin(leaked.configurable())))
    }

    /// \[EXTENSION\] The data types beyond the standard registered (RULES.md
    /// D53), for reading values of them as a server reads a client's.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed, or a lock is poisoned.
    pub fn types(&self) -> Result<TypeRegistry> {
        Ok(self.snapshot()?.types.clone())
    }
}

/// [ISO/IEC 9075:1992 §11.4 SR4] The message for a name that is no type's.
const MISSING: &str = "[ISO/IEC 9075:1992 §11.4 SR4] there is no domain or type";

impl State {
    /// [ISO/IEC 9075:1992 §11.4 SR5, AR1; §6.10 SR1, AR1] The data type
    /// `of` names, in schema `schema`, for the cell `who`, and its domain if
    /// it is of one. A domain is taken as `who` holds USAGE on it. Else a
    /// name not qualified and no domain's is a type beyond the standard,
    /// registered (RULES.md D53), which takes no privilege.
    ///
    /// [ISO/IEC 9075-2:2023 §6.1 AR1] A name that is no domain's names a
    /// user-defined type, as `who` holds USAGE on it, before a plug-in's.
    /// So does each type an array or row type written names.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if it names neither, or a type beyond the standard with
    /// parameters it does not take; -104 if `who` holds no USAGE on the
    /// domain.
    pub(crate) fn resolve_type(&self, of: &TypeName, (schema, who): (&str, Who<'_>)) -> Result<(DataType, Option<&DomainDesc>)> {
        if let TypeName::Domain(name) = of {
            let qn = qualify(name, schema);
            if self.catalog.domain(&qn).is_some() {
                let domain = self.usable_domain(&qn, who).or_at(name.at)?;
                return Ok((domain.data_type.clone(), Some(domain)));
            }
        }
        Ok((self.data_type_of(of, (schema, who))?, None))
    }

    /// [ISO/IEC 9075-2:2023 §6.1] The `<data type>` `of`, in schema
    /// `schema`, for the cell `who`. Each name in it is a user-defined type
    /// `who` holds USAGE on, else a plug-in's type, and never a domain. It
    /// nests no deeper than `MAX_TYPE_NESTING`, a distinct type's source
    /// counted.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if a name is a domain's or no type's; -104 if `who`
    /// holds no USAGE on a user-defined type [AR1]; -900 if it nests too
    /// deep.
    pub(super) fn data_type_of(&self, of: &TypeName, (schema, who): (&str, Who<'_>)) -> Result<DataType> {
        let t = match of {
            TypeName::Data(t) => t.clone(),
            TypeName::Domain(name) => {
                if self.catalog.domain(&qualify(name, schema)).is_some() {
                    let msg = format!(
                        "[ISO/IEC 9075-2:2023 §6.1] a collection's element type or a row's field type is no domain, as {} is",
                        name.ident
                    );
                    return Err(rule(msg).or_at(name.at));
                }
                self.named_type(name, (schema, who))?
            }
            TypeName::Extension { name, params } => self.extension_type((name, params), MISSING)?,
            // [ISO/IEC 9075-14:2006 draft §6.1 SR4] The type is of the
            // registered XML Schema it indicates [§11.6].
            TypeName::XmlSchema(syntax, according) => DataType::Xml(self.xml_schema_type(*syntax, according, (schema, who))?),
            TypeName::Reference(referenced, scope) => self.reference_type((referenced, scope.as_ref()), (schema, who))?,
            TypeName::Collection(element, kind) => kind.of(self.data_type_of(element, (schema, who))?),
            TypeName::Row(fields) => {
                let field = |(name, t): &(String, TypeName)| -> Result<Field> {
                    Ok(Field { name: name.clone(), data_type: self.data_type_of(t, (schema, who))?, unnamed: false })
                };
                DataType::row(fields.iter().map(field).collect::<Result<Vec<_>>>()?)
            }
        };
        if nesting(&t) > MAX_TYPE_NESTING {
            return fail(
                Code::Unsupported,
                format!("[DESIGN] the type nests arrays and rows deeper than this implementation's limit of {MAX_TYPE_NESTING}"),
            );
        }
        Ok(t)
    }

    /// [ISO/IEC 9075-2:2023 §6.1, §5.4] The type `name` names, no domain's,
    /// in schema `schema` if it names none (the SQL-path, RULES.md D69). It
    /// is a user-defined type, if `who` holds USAGE on it [AR1]. Else a name
    /// not qualified is a type beyond the standard (RULES.md D53).
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if it names neither; -104 if `who` holds no USAGE.
    pub(crate) fn named_type(&self, name: &TableName, (schema, who): (&str, Who<'_>)) -> Result<DataType> {
        let qn = qualify(name, schema);
        // [ISO/IEC 9075-2:2023 §6.1 AR1] A structured type is taken as `who`
        // holds USAGE on it (RULES.md D81).
        if let Some(structured) = self.catalog.structured_type(&qn) {
            if !structured.usage_of(who, owner_of(&*self.catalog, &qn.auth)).0 {
                let msg = format!("[ISO/IEC 9075-2:2023 §6.1 AR1] {} holds no USAGE on type {qn}", who.auth);
                return fail(Code::Privilege, msg).or_at(name.at);
            }
            return Ok(structured.data_type());
        }
        let Some(user_type) = self.catalog.user_type(&qn) else { return self.extension_type((name, &[]), MISSING) };
        if !user_type.usage_of(who, owner_of(&*self.catalog, &qn.auth)).0 {
            let msg = format!("[ISO/IEC 9075-2:2023 §6.1 AR1] {} holds no USAGE on type {qn}", who.auth);
            return fail(Code::Privilege, msg).or_at(name.at);
        }
        Ok(user_type.data_type())
    }

    /// [ISO/IEC 9075:1992 §11.21] The data type of a `<domain definition>`
    /// in schema `schema`. It is its `<data type>`, or \[EXTENSION\] a type
    /// beyond the standard, registered (RULES.md D53). A name alone is the
    /// type and never a domain, because §11.21 takes no domain of a domain.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if it names a domain, a user-defined type [ISO/IEC
    /// 9075-2:2023 §11.34], or no type registered, or one with parameters
    /// it does not take; or names any type as an element or a field.
    pub(crate) fn domain_type(&self, of: &TypeName, schema: &str) -> Result<DataType> {
        let missing = "[ISO/IEC 9075:1992 §11.21] there is no type";
        match of {
            TypeName::Data(t) => Ok(t.clone()),
            TypeName::Domain(name) => {
                let qn = qualify(name, schema);
                if self.catalog.domain(&qn).is_some() {
                    let msg = format!("[ISO/IEC 9075:1992 §11.21] a domain's <data type> is no domain, as {} is", name.ident);
                    return Err(rule(msg).or_at(name.at));
                }
                if self.catalog.user_type(&qn).is_some() || self.catalog.structured_type(&qn).is_some() {
                    let msg = format!("[ISO/IEC 9075-2:2023 §11.34] a domain's data type is a <predefined type>, not type {qn}");
                    return Err(rule(msg).or_at(name.at));
                }
                self.extension_type((name, &[]), missing)
            }
            TypeName::Extension { name, params } => self.extension_type((name, params), missing),
            // [ISO/IEC 9075-14:2006 draft §11.6 AR1a] The registered XML
            // Schema indicated is taken as the schema's owner may use it.
            TypeName::XmlSchema(syntax, according) => {
                let owner = sole(&*self.catalog, owner_of(&*self.catalog, schema));
                Ok(DataType::Xml(self.xml_schema_type(*syntax, according, (schema, owner))?))
            }
            TypeName::Collection(..) | TypeName::Row(_) | TypeName::Reference(..) => Err(rule(
                "[ISO/IEC 9075-2:2023 §11.34] a domain's data type is a <predefined type>, and names no type as an element or a field"
                    .to_owned(),
            )),
        }
    }

    /// \[EXTENSION\] The type beyond the standard `name` with `params`,
    /// registered (RULES.md D53). Else it is refused with the message
    /// `missing`.
    fn extension_type(&self, (name, written): (&TableName, &[TypeParam]), missing: &str) -> Result<DataType> {
        let kind = self
            .types
            .kind(&name.ident)
            .filter(|_| name.auth.is_none())
            .ok_or_else(|| rule(format!("{missing} {}", name.ident)).or_at(name.at))?;
        let mut numbers = Vec::with_capacity(written.len());
        for (at, param) in written.iter().enumerate() {
            numbers.push(match param {
                TypeParam::Number(n) => *n,
                TypeParam::Word(word) => kind
                    .param_word(at, word)
                    .ok_or_else(|| rule(format!("[DESIGN] the type {} takes no parameter {word} there", name.ident)).or_at(name.at))?,
            });
        }
        let packed =
            kind.pack_params(&numbers).ok_or_else(|| rule(format!("[DESIGN] the type {} takes no such parameters", name.ident)))?;
        kind.check_params(&packed).or_at(name.at)?;
        let params = TypeParams::of(&packed)
            .ok_or_else(|| rule(format!("[DESIGN] the type {} takes at most {MAX_PARAMS} parameters", name.ident)))?;
        Ok(DataType::Extension(ExtensionType { kind, params }))
    }
}
