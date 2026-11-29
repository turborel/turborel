//! The mutations of USAGE on the character set SQL_TEXT (RULES.md
//! R-TEST-9, D1445): PUBLIC's privilege shown grantable, a grant of it
//! completed with no warning, and every grant looked up as a table's
//! while a declared table is held.

use super::{Mutation, Package};

/// Mechanisms whose removal must fail the requirements of USAGE on SQL_TEXT.
pub const CHARACTER_SETS: [Mutation; 3] = [
    Mutation {
        name: "charset-public-grantable",
        package: Package::Core,
        breaks: "USAGE_PRIVILEGES shows PUBLIC's USAGE on SQL_TEXT grantable",
        file: "src/system/definition/characters.rs",
        original: "    [(\"CHARACTER SET\", false), (\"COLLATION\", false)]",
        replacement: "    [(\"CHARACTER SET\", true), (\"COLLATION\", false)]",
        integration: &[
            "character_set_usage::usage_on_sql_text_is_not_granted_12_2",
            "information_schema::privileges_are_described_21_2_10",
        ],
        unit: &[],
    },
    Mutation {
        name: "charset-grant-unwarned",
        package: Package::Core,
        breaks: "GRANT USAGE ON CHARACTER SET SQL_TEXT completes with no warning though it grants nothing",
        file: "src/db/character_sets.rs",
        original: "        Ok(Defined { completion: Completion::Warning(SqlState::PRIVILEGE_NOT_GRANTED), ..Defined::default() })",
        replacement: "        Ok(Defined::default())",
        integration: &[
            "character_set_usage::usage_on_sql_text_is_not_granted_12_2",
            "character_set_usage::a_declared_table_leaves_other_grants_alone",
        ],
        unit: &[],
    },
    Mutation {
        name: "declared-grant-any-object",
        package: Package::Core,
        breaks: "a session holding a declared table refuses a GRANT of a sequence generator, looked up as a table",
        file: "src/db/declared.rs",
        original: "            SchemaStatement::Grant(PrivilegeDefinition { table, object: PrivilegeObject::Table, .. })",
        replacement: "            SchemaStatement::Grant(PrivilegeDefinition { table, .. })",
        integration: &["character_set_usage::a_declared_table_leaves_other_grants_alone"],
        unit: &[],
    },
];
