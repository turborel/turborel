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
