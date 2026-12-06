//! \[EXTENSION\] A replica of a new group whose log begins past a position
//! (RULES.md D3601). A range seeded from a backup holds the log through
//! the restored database's last record, so its group's first record must
//! take the position after, as a database's positions only rise. The
//! replica begins as one of a new group does, in epoch 0 and view 0, its
//! window beginning after `base` as though the records through it were let
//! go by retention, each committed, delivered and applied. Its journal says
//! so too (`Journal::retain`), so a replica opened again begins there.

use std::collections::BTreeMap;

use turborel::error::Result;

use super::Vr;
use super::window::Window;
use crate::{Member, ReplicaId, VrOptions};

impl Vr {
    /// \[EXTENSION\] A replica `me` of a new group of `configuration`, as
    /// `new` makes one, whose log begins after `base` (RULES.md D3601).
    ///
    /// # Errors
    ///
    /// As `new`.
    pub fn new_at(configuration: &[Member], me: ReplicaId, options: VrOptions, base: u64) -> Result<Vr> {
        let mut vr = Vr::new(configuration, me, options)?;
        vr.log = Window::new(base, Vec::new(), BTreeMap::new());
        vr.commit = base;
        vr.durable = base;
        vr.delivered = base;
        vr.applied = base;
        Ok(vr)
    }
}
