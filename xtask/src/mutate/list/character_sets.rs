//! The mutations of USAGE on the character set SQL_TEXT (RULES.md
//! R-TEST-9, D1445): a grant not recorded, a revoked grant kept, and the
//! grants left out of the checkpoint's image.

use super::{Mutation, Package};

/// The file of GRANT and REVOKE on SQL_TEXT.
const GRANTS: &str = "src/db/character_sets.rs";

/// Mechanisms whose removal must fail the requirements of USAGE on SQL_TEXT.
pub const CHARACTER_SETS: [Mutation; 3] = [
    Mutation {
        name: "charset-grant-unrecorded",
        package: Package::Core,
        breaks: "GRANT USAGE ON CHARACTER SET completes but records no new grant",
        file: GRANTS,
        original: concat!(
            "                None => usage.push(UsageDesc ",
            "{ grantor: auth.to_owned(), grantee: grantee.clone(), grantable: p.grant_option }),"
        ),
        replacement: "                None => {}",
        integration: &[
            "character_set_usage::usage_on_sql_text_is_granted_and_shown_12_2",
            "character_set_usage::grants_on_sql_text_survive_reopening",
        ],
        unit: &[],
    },
    Mutation {
        name: "charset-revoke-kept",
        package: Package::Core,
        breaks: "REVOKE USAGE ON CHARACTER SET leaves the grants it names",
        file: GRANTS,
        original: "            usage.retain(|u| !named(u));",
        replacement: "            usage.retain(|u| named(u) || !named(u));",
        integration: &["character_set_usage::usage_on_sql_text_is_revoked_12_7"],
        unit: &[],
    },
    Mutation {
        name: "charset-grants-not-imaged",
        package: Package::Core,
        breaks: "a database opened from a checkpoint's image loses the grants of USAGE on SQL_TEXT",
        file: "src/db/snapshot.rs",
        original: "        catalog.set_character_set_usage(snapshot.character_set_usage.clone());\n",
        replacement: "",
        integration: &["character_set_usage::grants_on_sql_text_survive_reopening"],
        unit: &[],
    },
];
