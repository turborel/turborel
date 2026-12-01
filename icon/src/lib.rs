//! \[DESIGN\] The icons of Turborel's programs, `turboreld` and
//! `turborel`, on Windows (RULES.md D1600 to D1602). Each program's build
//! script reads its icon file, writes it as an object file of one
//! resource section, and has cargo link that object into the program. So
//! the program's file carries its icon, as Windows' shell shows it, with
//! no resource compiler and no crate beyond the standard library.
//!
//! ```text
//! turboreld.ico --Icon::parse--> Icon --Icon::object--> turboreld.obj --linker--> turboreld.exe
//! turboreld.exe --program_icon--> Icon, the same, or the build is wrong
//! ```
//!
//! The object holds the icon's images as RT_ICON resources numbered 1 to
//! n and one RT_GROUP_ICON resource, numbered 1, that lists them, each in
//! the neutral language. That is what a resource compiler makes of an
//! icon, and the first group icon is the one Windows shows for a program.
//! On every other system a build script does nothing, as a program there
//! carries no icon.

mod bytes;
mod coff;
mod embed;
mod error;
mod ico;
mod pe;
mod tree;

pub use coff::Machine;
pub use embed::{PROGRAMS, Program, TURBOREL, TURBORELD, embed};
pub use error::{Error, Result};
pub use ico::{Icon, Image};
pub use pe::program_icon;

use pe::{RT_GROUP_ICON, RT_ICON};
use tree::Kind;

/// The number of the group icon, the only one.
const GROUP_ID: u16 = 1;

impl Icon {
    /// The object file that gives a program linked with it this icon,
    /// for `machine`.
    ///
    /// # Errors
    ///
    /// When the icon has more images or bytes than a resource section can
    /// hold.
    pub fn object(&self, machine: Machine) -> Result<Vec<u8>> {
        let group = self.group()?;
        let mut images = Vec::with_capacity(self.images.len());
        for (n, image) in self.images.iter().enumerate() {
            images.push((ico::image_id(n)?, image.data.as_slice()));
        }
        let kinds = [Kind { id: RT_ICON, resources: images }, Kind { id: RT_GROUP_ICON, resources: vec![(GROUP_ID, &group)] }];
        coff::object(&tree::section(&kinds)?, machine)
    }
}
