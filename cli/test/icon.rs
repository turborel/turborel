//! The program's icon on Windows (RULES.md D1600 to D1602).

/// Verifies: [DESIGN] D1601 `turborel.exe` carries the icon its package
/// holds, `turborel.ico`, every image of it, as the program's first group
/// icon, the one Windows' shell shows.
#[test]
fn the_program_carries_its_icon() {
    let program = std::fs::read(env!("CARGO_BIN_EXE_turborel")).unwrap();
    let icon = turborel_icon::Icon::parse(include_bytes!("../turborel.ico")).unwrap();
    assert_eq!(turborel_icon::program_icon(&program).unwrap(), icon);
}
