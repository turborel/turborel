//! \[DESIGN\] What each file of a database is (RULES.md D56, D57). A file
//! has a kind, known by its name and its directory's, as the database lays
//! its directory out (`db/files.rs`). It has a class of durability, which
//! says whether it holds state a crash keeps. And it has an owner. The
//! durable files are what an export of the database carries besides its
//! log and its catalog (`Database::export_manifest`). So a file of no kind
//! known here is refused there, rather than left behind.

use std::path::Path;

use super::plugins::PLUGINS;
use crate::disk::shadow::is_side_file;

/// \[DESIGN\] A file's class of durability (RULES.md D56).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileClass {
    /// Synced as its owner says, and kept across a crash. These are the
    /// catalog, the data file, the log, the segments loads write their
    /// groups to and a plug-in's own files.
    Durable,
    /// What is written to it reaches its file at a commit. These are the
    /// side files (`disk/shadow.rs`) of the data file and of plug-ins'
    /// shadowed directories' files. A crash throws away a batch not
    /// committed.
    DurableAtCommit,
    /// Never synced, and begun anew at each open. This is the log of older
    /// row versions.
    Unsynced,
    /// Removed when dropped, and cleared at each open. These are spill
    /// files.
    Scratch,
}

impl FileClass {
    /// Its name, as INFORMATION_SCHEMA.FILES shows it.
    pub fn name(self) -> &'static str {
        match self {
            FileClass::Durable => "DURABLE",
            FileClass::DurableAtCommit => "DURABLE AT COMMIT",
            FileClass::Unsynced => "UNSYNCED",
            FileClass::Scratch => "SCRATCH",
        }
    }
}

/// \[DESIGN\] Whose a file is (RULES.md D56).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileOwner {
    /// The database, for its catalog, its data file and its side files,
    /// and the log of older row versions of its built-in engines.
    Database,
    /// The database's log.
    Log,
    /// A spill area's.
    Spill,
    /// The plug-in, engine or index method, of this name, for its own
    /// files in a directory of its name (`files/plugins.rs`).
    Plugin(String),
    /// A server's own, noted (`Registry::note`).
    Server,
    /// None known. The file is in the database's directory, but the
    /// database does not lay it out.
    Unknown,
}

/// \[DESIGN\] A file's kind, by its name and its directory's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    /// The data file of the built-in engines and index methods.
    Data,
    /// A side file of the data file, or of a file of a plug-in's shadowed
    /// directory (`files/plugins.rs`).
    Shadow,
    /// One of the catalog's files.
    Catalog,
    /// A segment of the log.
    Log,
    /// A segment of the log of older row versions.
    Undo,
    /// A segment loads write their groups to (RULES.md D1146).
    Groups,
    /// A spill file.
    Spill,
    /// The mark of a database reopened clean and running (RULES.md
    /// D1164). An export's image records it as not clean and never copies
    /// it, because a copy is not the database running.
    Opened,
    /// \[EXTENSION\] The mark of a replica's directory whose state files
    /// were given up, so the database is made there again from nothing and
    /// takes its group's state (RULES.md D3620). An export never copies it,
    /// as it marks this directory alone.
    Remade,
    /// \[EXTENSION\] A file of a state transfer being fetched by a
    /// replica, staged in `transfer/` until it is installed (RULES.md
    /// D57).
    Transfer,
    /// A plug-in's own file.
    Plugin,
    /// A server's own file, noted.
    Server,
    /// Another.
    Other,
}

impl FileKind {
    /// The kind of the file at `path`, by its name and its directory's. It
    /// is the data file or one of its side files, the catalog, a segment of
    /// the log or of older row versions, a spill file, or another. A file
    /// in a directory of `plugins/` is a plug-in's own file whatever its
    /// name, unless it is a side file, and that test comes first.
    pub fn of(path: &Path) -> FileKind {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        let dir = path.parent().and_then(Path::file_name).and_then(|n| n.to_str()).unwrap_or_default();
        let plugins = path.ancestors().skip(2).any(|a| a.file_name().is_some_and(|n| n == PLUGINS));
        if plugins && is_side_file(path) {
            FileKind::Shadow
        } else if plugins {
            FileKind::Plugin
        } else if name == "data" {
            FileKind::Data
        } else if name.starts_with("data.shadow") {
            FileKind::Shadow
        } else if name == OPENED {
            FileKind::Opened
        } else if name == REMADE {
            FileKind::Remade
        } else if name.starts_with("catalog.") {
            FileKind::Catalog
        } else if dir == "log" {
            FileKind::Log
        } else if dir == "undo" {
            FileKind::Undo
        } else if dir == "groups" {
            FileKind::Groups
        } else if dir == TRANSFER {
            FileKind::Transfer
        } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("spill")) {
            FileKind::Spill
        } else {
            FileKind::Other
        }
    }

    /// Its name, as INFORMATION_SCHEMA.FILES shows it.
    pub fn name(self) -> &'static str {
        match self {
            FileKind::Data => "DATA",
            FileKind::Shadow => "SHADOW",
            FileKind::Catalog => "CATALOG",
            FileKind::Log => "LOG",
            FileKind::Undo => "UNDO",
            FileKind::Groups => "GROUPS",
            FileKind::Spill => "SPILL",
            FileKind::Opened => "OPENED",
            FileKind::Remade => "REMADE",
            FileKind::Transfer => "TRANSFER",
            FileKind::Plugin => "PLUGIN",
            FileKind::Server => "SERVER",
            FileKind::Other => "OTHER",
        }
    }

    /// The class of durability of a file of its kind. It is none for a
    /// file not the database's, such as a server's, or one the database
    /// does not lay out.
    pub fn class(self) -> Option<FileClass> {
        match self {
            FileKind::Data
            | FileKind::Catalog
            | FileKind::Log
            | FileKind::Plugin
            | FileKind::Opened
            | FileKind::Remade
            | FileKind::Groups => Some(FileClass::Durable),
            FileKind::Shadow => Some(FileClass::DurableAtCommit),
            FileKind::Undo => Some(FileClass::Unsynced),
            FileKind::Spill | FileKind::Transfer => Some(FileClass::Scratch),
            FileKind::Server | FileKind::Other => None,
        }
    }

    /// The owner of the file at `path`, of this kind. A plug-in's file is
    /// owned by the plug-in its directory is named for.
    pub fn owner(self, path: &Path) -> FileOwner {
        match self {
            FileKind::Data
            | FileKind::Catalog
            | FileKind::Undo
            | FileKind::Transfer
            | FileKind::Opened
            | FileKind::Remade
            | FileKind::Groups => FileOwner::Database,
            FileKind::Shadow => plugin_of(path).map_or(FileOwner::Database, FileOwner::Plugin),
            FileKind::Log => FileOwner::Log,
            FileKind::Spill => FileOwner::Spill,
            FileKind::Plugin => plugin_of(path).map_or(FileOwner::Unknown, FileOwner::Plugin),
            FileKind::Server => FileOwner::Server,
            FileKind::Other => FileOwner::Unknown,
        }
    }
}

/// \[DESIGN\] The file a database reopened clean keeps in its directory
/// while it runs (RULES.md D1164, `db/files/running.rs`).
pub const OPENED: &str = "opened";

/// \[EXTENSION\] The file a replica's directory holds from the moment its
/// state files are given up until a catalog is written there again
/// (RULES.md D3620, `db/files/remade.rs`).
pub const REMADE: &str = "remade";

/// \[EXTENSION\] The directory, in a database's, where a replica stages a
/// state transfer it fetches (RULES.md D57); cleared as the database opens.
pub const TRANSFER: &str = "transfer";

/// The plug-in whose directory, in `plugins/`, holds `path`.
fn plugin_of(path: &Path) -> Option<String> {
    let mut below: Option<&Path> = None;
    for at in path.ancestors().skip(1) {
        if at.file_name().is_some_and(|n| n == PLUGINS) {
            return below.and_then(Path::file_name).and_then(|n| n.to_str()).map(str::to_owned);
        }
        below = Some(at);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D56. Each file's kind, by its name and
    /// its directory's; its class of durability; and its owner, a
    /// plug-in's the one its directory is named for.
    #[test]
    fn files_are_of_their_kinds_classes_and_owners() {
        let durable = Some(FileClass::Durable);
        let mine = || FileOwner::Plugin("mine".into());
        for (path, kind, class, owner) in [
            ("db/data", FileKind::Data, durable, FileOwner::Database),
            ("db/data.shadow1", FileKind::Shadow, Some(FileClass::DurableAtCommit), FileOwner::Database),
            ("db/catalog.0", FileKind::Catalog, durable, FileOwner::Database),
            ("db/opened", FileKind::Opened, durable, FileOwner::Database),
            ("db/log/segment-0000000001.log", FileKind::Log, durable, FileOwner::Log),
            ("db/undo/segment-0000000001.log", FileKind::Undo, Some(FileClass::Unsynced), FileOwner::Database),
            ("db/tmp/turborel-1-2-3.spill", FileKind::Spill, Some(FileClass::Scratch), FileOwner::Spill),
            ("db/transfer/3", FileKind::Transfer, Some(FileClass::Scratch), FileOwner::Database),
            ("db/lock", FileKind::Other, None, FileOwner::Unknown),
            ("db/plugins/mine/data", FileKind::Plugin, durable, mine()),
            ("db/plugins/mine/parts/0", FileKind::Plugin, durable, mine()),
            ("db/plugins/mine/parts/0.shadow1", FileKind::Shadow, Some(FileClass::DurableAtCommit), mine()),
        ] {
            let found = FileKind::of(Path::new(path));
            assert_eq!((found, found.class(), found.owner(Path::new(path))), (kind, class, owner), "{path}");
        }
        assert_eq!(FileKind::Server.class(), None);
        assert_eq!(FileKind::Server.owner(Path::new("/server.log")), FileOwner::Server);
        assert_eq!(FileKind::Plugin.owner(Path::new("loose")), FileOwner::Unknown, "in no plug-in's directory");
        let names: Vec<&str> =
            [FileClass::Durable, FileClass::DurableAtCommit, FileClass::Unsynced, FileClass::Scratch].map(FileClass::name).to_vec();
        assert_eq!(names, ["DURABLE", "DURABLE AT COMMIT", "UNSYNCED", "SCRATCH"]);
    }
}
