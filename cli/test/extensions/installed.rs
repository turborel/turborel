//! Tests of what `turborel extension` reads of the packages installed
//! (RULES.md D171, D262). What it cannot read is refused, never taken for
//! nothing.

use super::Fixture;

/// Verifies: [EXTENSION] RULES.md D262. A package installed whose manifest
/// requires a range that does not parse is refused by `why` and `remove`,
/// naming it. Regression test (R-TEST-7). The requirement was dropped, so
/// `why` said nothing of it and `remove` took away a package it requires.
#[test]
fn a_requirement_of_no_range_is_refused() {
    let f = Fixture::new("no-range");
    f.pack("BASE", "1.0.0", "");
    f.pack("DEMO", "1.0.0", "REQUIRES BASE '^1.0.0';");
    f.on(&["install", &f.files.display().to_string()]).unwrap();
    let manifest = f.plugins.join("DEMO").join("1.0.0").join("turborel-plugin.manifest");
    let text = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(&manifest, text.replace("'^1.0.0'", "'one or two'")).unwrap();
    let why = f.on(&["why", "base"]).unwrap_err();
    assert!(why.contains("DEMO 1.0.0 requires BASE one or two, which is no range"), "{why}");
    assert!(f.on(&["remove", "base"]).unwrap_err().contains("which is no range"));
    assert!(f.plugins.join("BASE").join("1.0.0").exists(), "BASE is kept");
}
