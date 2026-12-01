//! An object file of one resource section (RULES.md D1601), in the COFF
//! format of the PE format's specification. Every Windows linker takes
//! such an object, the system's, GNU's and LLVM's alike, and makes its
//! `.rsrc` section the program's resources. So one file serves the MSVC
//! and the GNU targets, with no resource compiler.
//!
//! ```text
//! file header      machine (16) | sections, 1 (16) | time, 0 (32)
//!                  | symbol table (32) | symbols (32) | 0 (16) | 0 (16)
//! section header   ".rsrc" (8 bytes) | 0 (32) | 0 (32) | length (32)
//!                  | data (32) | relocations (32) | 0 (32)
//!                  | relocation count (16) | 0 (16) | characteristics (32)
//! data             the section
//! relocations      offset (32) | symbol 0 (32) | type (16), one per data entry
//! symbols          ".rsrc", the section's symbol, with its auxiliary record,
//!                  and on x86 "@feat.00"
//! string table     its length, 4 (32)
//! ```
//!
//! Each relocation makes a data entry's offset in the section an address
//! relative to the image, the type the machine names `ADDR32NB`.

use crate::bytes::{self, put16, put32};
use crate::error::Result;
use crate::tree::Section;

/// Bytes of the file header.
const FILE_HEADER: usize = 20;
/// Bytes of a section header.
const SECTION_HEADER: usize = 40;
/// Bytes of a relocation.
const RELOCATION: usize = 10;
/// The section's name, padded with zeros to 8 bytes.
pub(crate) const RSRC: [u8; 8] = *b".rsrc\0\0\0";
/// IMAGE_SCN_CNT_INITIALIZED_DATA with IMAGE_SCN_MEM_READ, as a resource
/// compiler marks the section.
const CHARACTERISTICS: u32 = 0x4000_0040;
/// IMAGE_SYM_CLASS_STATIC, the storage class of the section's symbol and
/// of `@feat.00`.
const STATIC: u8 = 3;
/// The section number of an absolute symbol, IMAGE_SYM_ABSOLUTE (-1).
const ABSOLUTE: u16 = 0xFFFF;
/// The symbol whose value tells an x86 linker what the object is fit
/// for. rustc links its x86 programs with `/SAFESEH`, which takes only an
/// object that says it has no exception handlers unregistered.
const FEATURES: [u8; 8] = *b"@feat.00";
/// `@feat.00`'s bit saying the object is fit for `/SAFESEH`.
const SAFESEH: u32 = 1;
/// The string table's length, which counts its own 4 bytes. It holds no
/// string, as every name fits its 8 bytes.
const STRING_TABLE: u32 = 4;
/// Bytes of the auxiliary record after the section's symbol that its
/// length, relocations, line numbers, checksum, number and selection
/// leave unused.
const AUX_PADDING: [u8; 3] = [0; 3];

/// The machines' numbers in a file header.
const I386: u16 = 0x014C;
const AMD64: u16 = 0x8664;
const ARMNT: u16 = 0x01C4;
const ARM64: u16 = 0xAA64;
/// The relocations to an address relative to the image, of each machine.
const I386_DIR32NB: u16 = 0x0007;
const AMD64_ADDR32NB: u16 = 0x0003;
/// ARM's and ARM64's, which share their number.
const ARM_ADDR32NB: u16 = 0x0002;
/// The symbols of an object, the section's symbol and its auxiliary
/// record, and of an x86 object, `@feat.00` too.
const SYMBOLS: u32 = 2;
const X86_SYMBOLS: u32 = 3;

/// cargo's names of the architectures a Windows target may have.
const X86: &str = "x86";
const X86_64: &str = "x86_64";
const ARM: &str = "arm";
const AARCH64: &str = "aarch64";

/// A machine an object file is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Machine {
    /// 32-bit x86, IMAGE_FILE_MACHINE_I386.
    X86,
    /// x86-64, IMAGE_FILE_MACHINE_AMD64.
    X64,
    /// 32-bit ARM in Thumb-2, IMAGE_FILE_MACHINE_ARMNT.
    Arm,
    /// 64-bit ARM, IMAGE_FILE_MACHINE_ARM64.
    Arm64,
}

impl Machine {
    /// The machine of cargo's `CARGO_CFG_TARGET_ARCH`, if Windows runs on
    /// it.
    pub fn of_arch(arch: &str) -> Option<Machine> {
        match arch {
            X86 => Some(Machine::X86),
            X86_64 => Some(Machine::X64),
            ARM => Some(Machine::Arm),
            AARCH64 => Some(Machine::Arm64),
            _ => None,
        }
    }

    /// Its number in a file header.
    pub fn code(self) -> u16 {
        match self {
            Machine::X86 => I386,
            Machine::X64 => AMD64,
            Machine::Arm => ARMNT,
            Machine::Arm64 => ARM64,
        }
    }

    /// Its relocation to an address relative to the image:
    /// IMAGE_REL_I386_DIR32NB, IMAGE_REL_AMD64_ADDR32NB,
    /// IMAGE_REL_ARM_ADDR32NB or IMAGE_REL_ARM64_ADDR32NB.
    pub fn image_relative(self) -> u16 {
        match self {
            Machine::X86 => I386_DIR32NB,
            Machine::X64 => AMD64_ADDR32NB,
            Machine::Arm | Machine::Arm64 => ARM_ADDR32NB,
        }
    }
}

/// The object file of `section` for `machine`.
pub(crate) fn object(section: &Section, machine: Machine) -> Result<Vec<u8>> {
    let data = bytes::add(FILE_HEADER, SECTION_HEADER)?;
    let relocations = bytes::add(data, section.bytes.len())?;
    let symbols = bytes::add(relocations, bytes::mul(section.fixups.len(), RELOCATION)?)?;
    let features = machine == Machine::X86;
    let count = if features { X86_SYMBOLS } else { SYMBOLS };
    let fixups = bytes::narrow16(section.fixups.len())?;
    let mut out = Vec::new();
    put16(&mut out, machine.code());
    put16(&mut out, 1);
    put32(&mut out, 0);
    put32(&mut out, bytes::narrow(symbols)?);
    put32(&mut out, count);
    put16(&mut out, 0);
    put16(&mut out, 0);
    out.extend_from_slice(&RSRC);
    put32(&mut out, 0);
    put32(&mut out, 0);
    put32(&mut out, bytes::narrow(section.bytes.len())?);
    put32(&mut out, bytes::narrow(data)?);
    put32(&mut out, bytes::narrow(relocations)?);
    put32(&mut out, 0);
    put16(&mut out, fixups);
    put16(&mut out, 0);
    put32(&mut out, CHARACTERISTICS);
    out.extend_from_slice(&section.bytes);
    for fixup in &section.fixups {
        put32(&mut out, bytes::narrow(*fixup)?);
        put32(&mut out, 0);
        put16(&mut out, machine.image_relative());
    }
    symbol(&mut out, RSRC, 0, 1, 1);
    put32(&mut out, bytes::narrow(section.bytes.len())?);
    put16(&mut out, fixups);
    put16(&mut out, 0);
    put32(&mut out, 0);
    put16(&mut out, 0);
    out.push(0);
    out.extend_from_slice(&AUX_PADDING);
    if features {
        symbol(&mut out, FEATURES, SAFESEH, ABSOLUTE, 0);
    }
    put32(&mut out, STRING_TABLE);
    Ok(out)
}

/// Writes a static symbol of `name` and `value` in section `section`,
/// followed by `aux` auxiliary records.
fn symbol(out: &mut Vec<u8>, name: [u8; 8], value: u32, section: u16, aux: u8) {
    out.extend_from_slice(&name);
    put32(out, value);
    put16(out, section);
    put16(out, 0);
    out.push(STATIC);
    out.push(aux);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bytes::Reader;

    /// A section of 12 bytes with two fixups.
    fn section() -> Section {
        Section { bytes: (0..12).collect(), fixups: vec![0, 8] }
    }

    /// Verifies: [DESIGN] D1601 the object holds one section named
    /// `.rsrc` with the section's bytes, a relocation to an address
    /// relative to the image at each fixup, of the machine's type, and the
    /// section's symbol that each relocation names.
    #[test]
    fn the_object_relocates_each_data_entry() {
        for machine in [Machine::X64, Machine::Arm, Machine::Arm64] {
            let object = object(&section(), machine).unwrap();
            let mut header = Reader::new(&object, 0);
            assert_eq!(header.u16().unwrap(), machine.code());
            assert_eq!(header.u16().unwrap(), 1);
            assert_eq!(header.u32().unwrap(), 0);
            assert_eq!(header.offset().unwrap(), 92);
            assert_eq!(header.u32().unwrap(), 2);
            assert_eq!(&object[20..28], b".rsrc\0\0\0");
            let mut sec = Reader::new(&object, 36);
            assert_eq!(sec.offset().unwrap(), 12);
            assert_eq!(sec.offset().unwrap(), 60);
            assert_eq!(sec.offset().unwrap(), 72);
            assert_eq!(&object[60..72], &section().bytes[..]);
            relocations_and_symbols(&object, machine);
        }
    }

    /// Checks the relocations and the symbols of `object`, of the section
    /// of `section()`, for `machine`.
    fn relocations_and_symbols(object: &[u8], machine: Machine) {
        let mut relocations = Reader::new(object, 72);
        for fixup in [0, 8] {
            assert_eq!(relocations.u32().unwrap(), fixup);
            assert_eq!(relocations.u32().unwrap(), 0);
            assert_eq!(relocations.u16().unwrap(), machine.image_relative());
        }
        assert_eq!(&object[92..100], b".rsrc\0\0\0");
        assert_eq!((object[104], object[108], object[109]), (1, STATIC, 1));
        assert_eq!(object.len(), 92 + 2 * 18 + 4);
        assert!(object.ends_with(&[4, 0, 0, 0]));
    }

    /// Verifies: [DESIGN] D1601 an object for x86 says by `@feat.00` that
    /// it is fit for `/SAFESEH`, which rustc links x86 programs with.
    #[test]
    fn an_x86_object_is_fit_for_safeseh() {
        const AT: usize = 92 + 2 * 18;
        let object = object(&section(), Machine::X86).unwrap();
        assert_eq!(&object[0..2], &0x014C_u16.to_le_bytes());
        assert_eq!(&object[12..16], &3_u32.to_le_bytes());
        assert_eq!(&object[AT..AT + 8], b"@feat.00");
        assert_eq!(&object[AT + 8..AT + 12], &1_u32.to_le_bytes());
        assert_eq!(&object[AT + 12..AT + 14], &[0xFF, 0xFF]);
    }

    /// Verifies: [DESIGN] D1601 each architecture Windows runs on has its
    /// machine and relocation, and another has none.
    #[test]
    fn each_windows_architecture_has_a_machine() {
        assert_eq!(Machine::of_arch("x86_64"), Some(Machine::X64));
        assert_eq!(Machine::of_arch("x86"), Some(Machine::X86));
        assert_eq!(Machine::of_arch("aarch64"), Some(Machine::Arm64));
        assert_eq!(Machine::of_arch("arm"), Some(Machine::Arm));
        assert_eq!(Machine::of_arch("riscv64"), None);
        assert_eq!(Machine::Arm64.code(), 0xAA64);
        assert_eq!(Machine::X86.image_relative(), 7);
    }
}
