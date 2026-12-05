//! Unit tests of the limit a fetch refused room tells (RULES.md D3661).

use turborel::files::Space;

use super::needs;

/// Verifies: [DESIGN] RULES.md D3423, D3661. The limit a refused fetch
/// tells counts the database's files with their reserve, and the export
/// twice, staged and copied into place, as each staged write is admitted.
/// Its database's limit plays no part. With no room known it is the
/// export twice. Regression test (R-TEST-7). A refusal told only of a
/// staged file, not how far to raise the limit.
#[test]
fn a_refused_fetch_needs_its_files_and_the_export_twice() {
    let own = Space { used: 1000, reserve: 300, max: 1500 };
    assert_eq!(needs(Some(own), 400), 2100);
    assert_eq!(needs(None, 400), 800);
    assert_eq!(needs(Some(Space { used: u64::MAX, reserve: 1, max: 0 }), 1), u64::MAX, "saturating");
}
