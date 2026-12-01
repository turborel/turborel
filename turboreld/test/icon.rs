//! The program's icon on Windows (RULES.md D1600 to D1602).

/// Verifies: [DESIGN] D1601 `turboreld.exe` carries the icon its package
/// holds, `turboreld.ico`, every image of it, as the program's first group
/// icon, the one Windows' shell shows.
#[test]
fn the_program_carries_its_icon() {
    let program = std::fs::read(env!("CARGO_BIN_EXE_turboreld")).unwrap();
    let icon = turborel_icon::Icon::parse(include_bytes!("../turboreld.ico")).unwrap();
    assert_eq!(turborel_icon::program_icon(&program).unwrap(), icon);
}
