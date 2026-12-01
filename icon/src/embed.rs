//! What a program's build script does with its icon (RULES.md D1601).
//! For a Windows target it writes the icon's object file in cargo's
//! `OUT_DIR` and tells cargo to link it into the package's programs, and
//! for any other target it does nothing. A Windows architecture with no
//! machine known here builds the program without its icon, and cargo
//! shows the build a warning that says so.

use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::coff::Machine;
use crate::error::{Error, Result};
use crate::ico::Icon;

/// A program and its icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Program {
    /// The program's name, its file's without `.exe`.
    pub name: &'static str,
    /// The directory of its package, relative to the workspace's root.
    pub package: &'static str,
    /// Its icon file, relative to its package.
    pub icon: &'static str,
}

/// The server program.
pub const TURBORELD: Program = Program { name: "turboreld", package: "turboreld", icon: "turboreld.ico" };
/// The command-line client.
pub const TURBOREL: Program = Program { name: "turborel", package: "cli", icon: "turborel.ico" };
/// Every program that carries an icon.
pub const PROGRAMS: [Program; 2] = [TURBORELD, TURBOREL];

/// cargo's instructions, and the variables it gives a build script.
const RERUN: &str = "cargo:rerun-if-changed=";
const BUILD_SCRIPT: &str = "build.rs";
const LINK_BINS: &str = "cargo:rustc-link-arg-bins=";
const WARNING: &str = "cargo:warning=";
const TARGET_OS: &str = "CARGO_CFG_TARGET_OS";
const TARGET_ARCH: &str = "CARGO_CFG_TARGET_ARCH";
const MANIFEST_DIR: &str = "CARGO_MANIFEST_DIR";
const OUT_DIR: &str = "OUT_DIR";
/// The target system whose programs carry an icon.
const WINDOWS: &str = "windows";
/// The object file's name after the program's. Every Windows linker reads
/// a file of a name it does not know as an object.
const OBJECT_SUFFIX: &str = "-icon.obj";

/// The target a build script builds for, from cargo's variables.
pub(crate) struct Target {
    /// `CARGO_CFG_TARGET_OS`.
    pub os: String,
    /// `CARGO_CFG_TARGET_ARCH`.
    pub arch: String,
    /// The package's directory.
    pub package: PathBuf,
    /// cargo's `OUT_DIR`.
    pub out: PathBuf,
}

/// What a build script tells cargo, and the object file to write first.
#[derive(Debug)]
pub(crate) struct Plan {
    /// The instructions, one a line.
    pub lines: Vec<String>,
    /// The object file's path and bytes, for a Windows target.
    pub object: Option<(PathBuf, Vec<u8>)>,
}

/// Does what `program`'s build script does, writing cargo's instructions
/// to `out`, the script's standard output.
///
/// # Errors
///
/// When cargo set no variable the script needs, the icon file cannot be
/// read or is no icon, or the object file cannot be written.
pub fn embed<W: Write>(program: &Program, out: &mut W) -> Result<()> {
    let target = Target {
        os: var(TARGET_OS)?,
        arch: var(TARGET_ARCH)?,
        package: PathBuf::from(var(MANIFEST_DIR)?),
        out: PathBuf::from(var(OUT_DIR)?),
    };
    let plan = plan(program, &target)?;
    if let Some((path, bytes)) = &plan.object {
        fs::write(path, bytes).map_err(|e| Error::new(format!("cannot write {}: {e}", path.display())))?;
    }
    for line in &plan.lines {
        writeln!(out, "{line}").map_err(|e| Error::new(format!("cannot write to cargo: {e}")))?;
    }
    Ok(())
}

/// What `program`'s build script does for `target`.
pub(crate) fn plan(program: &Program, target: &Target) -> Result<Plan> {
    let mut lines = vec![format!("{RERUN}{BUILD_SCRIPT}"), format!("{RERUN}{}", program.icon)];
    if target.os != WINDOWS {
        return Ok(Plan { lines, object: None });
    }
    let Some(machine) = Machine::of_arch(&target.arch) else {
        lines.push(format!("{WARNING}{} is built without its icon: no object file is known for Windows on {}", program.name, target.arch));
        return Ok(Plan { lines, object: None });
    };
    let object = Icon::parse(&read(&target.package.join(program.icon))?)?.object(machine)?;
    let path = target.out.join(format!("{}{OBJECT_SUFFIX}", program.name));
    lines.push(format!("{LINK_BINS}{}", path.display()));
    Ok(Plan { lines, object: Some((path, object)) })
}

/// The bytes of the file at `path`.
fn read(path: &Path) -> Result<Vec<u8>> {
    fs::read(path).map_err(|e| Error::new(format!("cannot read {}: {e}", path.display())))
}

/// The variable `name` of cargo's environment.
fn var(name: &str) -> Result<String> {
    env::var(name).map_err(|e| Error::new(format!("cargo set no {name}: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pe::program_icon;

    /// A target of `os` and `arch`, its package the server program's.
    fn target(os: &str, arch: &str) -> Target {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        Target { os: os.into(), arch: arch.into(), package: workspace.join(TURBORELD.package), out: PathBuf::from("out") }
    }

    /// Verifies: [DESIGN] D1601 for a Windows target the build script
    /// links the icon's object into the package's programs alone, and
    /// builds it again when the icon or the script changes.
    #[test]
    fn a_windows_build_links_the_icon() {
        let plan = plan(&TURBORELD, &target("windows", "x86_64")).unwrap();
        let path = Path::new("out").join("turboreld-icon.obj");
        assert_eq!(
            plan.lines,
            [
                "cargo:rerun-if-changed=build.rs",
                "cargo:rerun-if-changed=turboreld.ico",
                &format!("cargo:rustc-link-arg-bins={}", path.display())
            ]
        );
        let (written, object) = plan.object.unwrap();
        assert_eq!(written, path);
        assert_eq!(&object[0..2], &0x8664_u16.to_le_bytes());
    }

    /// Verifies: [DESIGN] D1601 for any other system the build script
    /// links nothing, and for a Windows architecture with no machine known
    /// it warns that the program has no icon.
    #[test]
    fn other_builds_link_nothing() {
        for os in ["linux", "macos", "freebsd"] {
            let plan = plan(&TURBOREL, &target(os, "x86_64")).unwrap();
            assert_eq!(plan.lines, ["cargo:rerun-if-changed=build.rs", "cargo:rerun-if-changed=turborel.ico"]);
            assert!(plan.object.is_none());
        }
        let plan = plan(&TURBORELD, &target("windows", "riscv64")).unwrap();
        assert!(plan.object.is_none());
        assert_eq!(plan.lines[2], "cargo:warning=turboreld is built without its icon: no object file is known for Windows on riscv64");
    }

    /// Verifies: [DESIGN] D1601 a missing icon file fails the build, which
    /// never makes a program without the icon it names.
    #[test]
    fn a_missing_icon_fails_the_build() {
        let missing = Program { icon: "none.ico", ..TURBORELD };
        assert!(plan(&missing, &target("windows", "aarch64")).unwrap_err().message().contains("cannot read"));
    }

    /// Verifies: [DESIGN] D1600 each program's icon is committed in its
    /// package and parses, and its object for each machine is an object
    /// whose section reads back as the same icon once linked.
    #[test]
    fn every_program_has_its_icon() {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        for program in PROGRAMS {
            let icon = Icon::parse(&read(&workspace.join(program.package).join(program.icon)).unwrap()).unwrap();
            assert_eq!(icon.sizes(), [16, 24, 32, 48, 64, 128, 256]);
            for machine in [Machine::X86, Machine::X64, Machine::Arm, Machine::Arm64] {
                let linked = crate::pe::tests::link(&icon.object(machine).unwrap(), machine);
                assert_eq!(program_icon(&linked).unwrap(), icon);
            }
        }
    }

    /// Verifies: [DESIGN] D1604 the installers' icon file of each program
    /// in `artwork/` is the one its build script links into it, byte for
    /// byte, and its macOS icon is there beside it.
    #[test]
    fn the_installers_show_the_programs_icons() {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let artwork = workspace.join("artwork");
        for program in PROGRAMS {
            let own = read(&workspace.join(program.package).join(program.icon)).unwrap();
            assert_eq!(read(&artwork.join(format!("{}.ico", program.name))).unwrap(), own);
            assert!(read(&artwork.join(format!("{}.icns", program.name))).unwrap().starts_with(b"icns"));
        }
    }

    /// Verifies: [DESIGN] D1600 the manual's copy of each program's vector
    /// icon is the artwork's, drawn at the manual's size, so the two never
    /// show different pictures.
    #[test]
    fn the_manual_shows_the_artwork() {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        for program in PROGRAMS {
            let file = format!("{}-icon.svg", program.name);
            let artwork = fs::read_to_string(workspace.join("artwork").join(&file)).unwrap();
            let manual = fs::read_to_string(workspace.join("doc").join("images").join(&file)).unwrap();
            let size = r#"width="1024" height="1024""#;
            assert_eq!(artwork.matches(size).count(), 1);
            assert_eq!(manual, artwork.replacen(size, r#"width="32" height="32""#, 1));
        }
    }
}
