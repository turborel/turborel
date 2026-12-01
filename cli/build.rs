//! The command-line client's build script. For a Windows target it links
//! the program's icon, `turborel.ico`, into `turborel.exe` as its
//! resources, and for any other it does nothing (RULES.md D1601).
//!
//! The lines this script writes to its standard output are cargo's
//! instructions, the one way a build script speaks to cargo.

use std::io;

fn main() -> Result<(), turborel_icon::Error> {
    turborel_icon::embed(&turborel_icon::TURBOREL, &mut io::stdout())
}
