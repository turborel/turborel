//! Tests of reading a program's icon, on programs a small linker here
//! makes of the crate's object files, as a Windows linker would.

use super::*;
use crate::coff::Machine;
use crate::ico::Image;
use crate::tree::{self, Kind};

/// The server program's icon, as committed.
const TURBORELD: &[u8] = include_bytes!("../../../turboreld/turboreld.ico");
/// Where the linker puts the resource section, in the image and in the
/// file.
const ADDRESS: u32 = 0x1000;
const RAW: usize = 0x400;
/// Where the optional header starts, after the MS-DOS header of 64 bytes,
/// the signature and the file header.
const OPTIONAL: usize = 88;
/// Where a PE32+ optional header holds its count of data directories, and
/// the resource table's address.
const COUNT_AT: usize = OPTIONAL + PE32_PLUS_FIELDS;
const TABLE_AT: usize = COUNT_AT + 4 + 2 * 8;
/// The optional header's data directories, all a linker writes.
const DIRECTORIES: usize = 16;

/// The sum of `parts`.
fn sum(parts: &[usize]) -> usize {
    parts.iter().try_fold(0_usize, |a, b| a.checked_add(*b)).unwrap()
}

/// The 32-bit field at `at`.
fn field(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..][..4].try_into().unwrap())
}

/// The 32-bit field at `at`, as an offset.
fn offset(bytes: &[u8], at: usize) -> usize {
    usize::try_from(field(bytes, at)).unwrap()
}

/// Writes `value` at `at`.
fn put(bytes: &mut [u8], at: usize, value: &[u8]) {
    bytes[at..][..value.len()].copy_from_slice(value);
}

/// The program a linker makes of `object` alone: its one section placed
/// at `ADDRESS`, each relocation made an address relative to the image,
/// and the resource table pointing at it. A 64-bit machine's is PE32+,
/// another's PE32.
pub(crate) fn link(object: &[u8], machine: Machine) -> Vec<u8> {
    let (length, data, relocations) = (offset(object, 36), offset(object, 40), offset(object, 44));
    let count = usize::from(u16::from_le_bytes([object[52], object[53]]));
    let mut section = object[data..][..length].to_vec();
    for relocation in object[relocations..].chunks(10).take(count) {
        assert_eq!(u16::from_le_bytes([relocation[8], relocation[9]]), machine.image_relative());
        let fixup = offset(relocation, 0);
        let value = field(&section, fixup).checked_add(ADDRESS).unwrap();
        put(&mut section, fixup, &value.to_le_bytes());
    }
    let wide = matches!(machine, Machine::X64 | Machine::Arm64);
    let (magic, fields) = if wide { (PE32_PLUS, PE32_PLUS_FIELDS) } else { (PE32, PE32_FIELDS) };
    let optional = sum(&[fields, 4, DIRECTORIES * 8]);
    let mut file = vec![0; RAW];
    put(&mut file, 0, b"MZ");
    file[0x3C] = 64;
    put(&mut file, 64, b"PE\0\0");
    put(&mut file, 68, &machine.code().to_le_bytes());
    file[70] = 1;
    put(&mut file, 84, &u16::try_from(optional).unwrap().to_le_bytes());
    put(&mut file, OPTIONAL, &magic.to_le_bytes());
    file[sum(&[OPTIONAL, fields])] = 16;
    let table = sum(&[OPTIONAL, fields, 4, 2 * 8]);
    put(&mut file, table, &ADDRESS.to_le_bytes());
    put(&mut file, sum(&[table, 4]), &u32::try_from(length).unwrap().to_le_bytes());
    let header = sum(&[OPTIONAL, optional]);
    put(&mut file, header, b".rsrc\0\0\0");
    for (at, value) in [(8, length), (12, usize::try_from(ADDRESS).unwrap()), (16, length), (20, RAW)] {
        put(&mut file, sum(&[header, at]), &u32::try_from(value).unwrap().to_le_bytes());
    }
    file.extend_from_slice(&section);
    file
}

/// The server program's icon, linked for x86-64.
fn linked() -> Vec<u8> {
    link(&Icon::parse(TURBORELD).unwrap().object(Machine::X64).unwrap(), Machine::X64)
}

/// The file offset of the target of entry `n` of the directory at
/// `offset` in the section.
fn target(at: usize, n: usize) -> usize {
    sum(&[RAW, at, 16, n.checked_mul(8).unwrap(), 4])
}

/// The section offset that the entry `n` of the directory at `at` leads
/// to, without its flag.
fn follow(file: &[u8], at: usize, n: usize) -> usize {
    usize::try_from(field(file, target(at, n)) & !SUBDIRECTORY).unwrap()
}

/// Verifies: [DESIGN] D1602 a program linked with an icon's object, 32-bit
/// or 64-bit, shows that icon, read from its first group icon and the
/// images that group names.
#[test]
fn a_linked_program_shows_its_icon() {
    let icon = Icon::parse(TURBORELD).unwrap();
    for machine in [Machine::X86, Machine::X64] {
        assert_eq!(program_icon(&link(&icon.object(machine).unwrap(), machine)).unwrap(), icon);
    }
}

/// Verifies: [DESIGN] D1602 a file that is no Windows program, or whose
/// headers give no resources, is refused with what it lacks.
#[test]
fn a_program_without_resources_is_refused() {
    assert!(program_icon(b"\x7fELF").unwrap_err().message().contains("no MS-DOS header"));
    let mut dos = vec![0; 64];
    put(&mut dos, 0, b"MZ");
    assert!(program_icon(&dos).unwrap_err().message().contains("no PE header"));
    let mut magic = linked();
    magic[OPTIONAL] = 7;
    assert!(program_icon(&magic).unwrap_err().message().contains("neither PE32's"));
    let mut few = linked();
    few[COUNT_AT] = 2;
    assert!(program_icon(&few).unwrap_err().message().contains("no resource table"));
    let mut none = linked();
    put(&mut none, TABLE_AT, &[0; 4]);
    assert!(program_icon(&none).unwrap_err().message().contains("holds no resources"));
    let mut elsewhere = linked();
    elsewhere[TABLE_AT + 2] = 1;
    assert!(program_icon(&elsewhere).unwrap_err().message().contains("in no section"));
}

/// Verifies: [DESIGN] D1602 a program with no group icon, or whose group
/// names an image it does not hold, is refused.
#[test]
fn a_program_must_hold_its_group_and_every_image() {
    let image = Image { width: 16, height: 16, colors: 0, planes: 1, bit_count: 32, data: vec![40, 0, 0, 0] };
    let icon = Icon { images: vec![image.clone(), image] };
    let only = |kinds: &[Kind<'_>]| {
        let section = tree::section(kinds).unwrap();
        link(&crate::coff::object(&section, Machine::X64).unwrap(), Machine::X64)
    };
    let group = icon.group().unwrap();
    let images = only(&[Kind { id: RT_ICON, resources: vec![(1, &icon.images[0].data)] }]);
    assert!(program_icon(&images).unwrap_err().message().contains("numbered 14"));
    let partial = only(&[
        Kind { id: RT_ICON, resources: vec![(1, &icon.images[0].data)] },
        Kind { id: RT_GROUP_ICON, resources: vec![(1, &group)] },
    ]);
    assert!(program_icon(&partial).unwrap_err().message().contains("numbered 2"));
    let empty = only(&[Kind { id: RT_ICON, resources: vec![] }, Kind { id: RT_GROUP_ICON, resources: vec![] }]);
    assert!(program_icon(&empty).unwrap_err().message().contains("is empty"));
}

/// Verifies: [DESIGN] D1602 a tree that stops before a resource's language
/// or goes on past it, or a resource whose bytes run past its section,
/// is refused.
#[test]
fn a_tree_out_of_shape_is_refused() {
    let file = linked();
    let groups = follow(&file, 0, 1);
    let mut short = file.clone();
    short[sum(&[target(0, 1), 3])] &= 0x7F;
    assert!(program_icon(&short).unwrap_err().message().contains("ends before its language"));
    let languages = follow(&file, groups, 0);
    let mut long = file.clone();
    long[sum(&[target(languages, 0), 3])] |= 0x80;
    assert!(program_icon(&long).unwrap_err().message().contains("goes on past its language"));
    let entry = sum(&[RAW, follow(&file, languages, 0), 4]);
    let mut past = file;
    put(&mut past, entry, &u32::MAX.to_le_bytes());
    assert!(program_icon(&past).unwrap_err().message().contains("past their section"));
}
