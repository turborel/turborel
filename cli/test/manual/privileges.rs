//! The manual's examples of USAGE on the character set
//! (`doc/sql/statements/grant.md`, `doc/sql/statements/revoke.md`), run as
//! printed.

use turborel::db::Database;

use super::Client;
use crate::common::Scratch;

/// The heading of the sections of both pages run.
const SECTION: &str = "### USAGE on the character set";

/// Verifies: [ISO/IEC 9075-2:2023 §12.2, §12.7] RULES.md R-DOC-8, D1445:
/// GRANT's and REVOKE's sections of USAGE on SQL_TEXT run as printed, as
/// ANN: each grant and revoke warned of (SQLSTATE 01007, 01006), a
/// character set but SQL_TEXT refused (SQLCODE -900), and PUBLIC's
/// privilege, not grantable, the only one shown.
#[test]
fn the_character_set_grants_run_as_printed() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION ANN").unwrap();
    let mut ann = Client::of(&db, "ANN");
    let scratch = Scratch::new("manual-character-set-usage");
    for page in ["sql/statements/grant.md", "sql/statements/revoke.md"] {
        assert!(ann.section(page, SECTION, &scratch) > 0, "{page} shows the section's examples");
    }
}
