//! Unit tests of the fields of stored formats (RULES.md R-TEST-1).

use super::*;

/// Verifies: [DESIGN] RULES.md D30, stored fields. A field's count is a
/// `u32`. `put_counted` writes the count, then the bytes. A field longer
/// than a `u32` counts is refused with SQLCODE -900 and not cut short. This
/// is a regression test. The count was cut to `u32::MAX`, so a longer field
/// would read back short.
#[test]
fn a_field_too_long_for_its_count_is_refused() {
    let mut out = Vec::new();
    out.put_counted(b"abc").unwrap();
    assert_eq!(out, [3, 0, 0, 0, b'a', b'b', b'c']);
    assert_eq!(counted(usize::try_from(u32::MAX).unwrap()).unwrap(), u32::MAX);
    if let Some(past) = usize::try_from(u32::MAX).unwrap().checked_add(1) {
        assert_eq!(counted(past).err().map(|e| e.code), Some(Code::Unsupported));
    }
}

/// Verifies: [DESIGN] RULES.md D30. A field longer than a length holds is
/// refused (SQLCODE -900), with nothing written. A regression test. Its
/// length was clamped to `u32::MAX`, so its last bytes read as the fields
/// after it.
#[test]
#[cfg(all(unix, target_pointer_width = "64"))]
fn a_field_too_long_writes_nothing() {
    let mut out = vec![7_u8];
    // Zeroed memory is mapped untouched, so the field costs none.
    let long = vec![0_u8; usize::try_from(u64::from(u32::MAX).checked_add(1).unwrap()).unwrap()];
    assert_eq!(out.put_counted(&long).unwrap_err().code, Code::Unsupported);
    assert_eq!(out, [7], "nothing written");
}

/// The names of the builders of a malformed form's error, each a `fn`
/// that gives a `SqlError`.
const BUILDERS: [&str; 2] = ["fn corrupt(", "fn wrong("];

/// Whether the item after `above`, the lines before it, is `#[cold]`. Its
/// attributes and doc comment are the lines just above it.
fn cold(above: &[&str]) -> bool {
    above.iter().rev().copied().map(str::trim).take_while(|l| l.starts_with("#[") || l.starts_with("///")).any(|l| l == "#[cold]")
}

/// The Rust files under `dir`.
fn rust_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Verifies: [DESIGN] RULES.md D2880. `SqlError::new` and `SqlError::at`,
/// and every builder of a malformed form's error, each `corrupt` or
/// `wrong` that gives a `SqlError`, are cold. So the branch that fails is
/// cold in each read that may fail, and the read stays small enough to
/// inline into the loop that calls it. This is a regression test. Once the
/// error grew smaller, `Reader::corrupt` was inlined into `Reader::take`,
/// which was then too large to inline into the reads of a field, so every
/// field read of an XML value's stored form, and every number of a
/// geometry's, was a call.
#[test]
fn every_builder_of_an_error_is_cold() {
    let error = include_str!("../error.rs").lines().collect::<Vec<_>>();
    for signature in ["pub fn new(code: Code,", "pub fn at(code: Code,"] {
        let n = error.iter().position(|l| l.trim().starts_with(signature)).unwrap();
        assert!(cold(&error[..n]), "SqlError's {signature} is not cold");
    }
    let mut files = Vec::new();
    rust_files(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
    let mut builders = 0_usize;
    for file in &files {
        let text = std::fs::read_to_string(file).unwrap();
        let lines = text.lines().collect::<Vec<_>>();
        for (n, line) in lines.iter().enumerate() {
            if line.contains("-> SqlError {") && BUILDERS.iter().any(|b| line.contains(b)) {
                builders += 1;
                assert!(cold(&lines[..n]), "{}:{} builds an error and is not cold", file.display(), n + 1);
            }
        }
    }
    assert!(builders >= 30, "{builders} builders found");
}
