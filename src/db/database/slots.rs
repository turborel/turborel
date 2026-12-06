//! Where a database keeps the stores, the credentials and the server's
//! parts that its other modules reach through it.

use std::sync::{Arc, RwLock};

use super::Database;
use crate::db::served::{ServedConnections, ServedDatabases};
use crate::db::stores::Storages;
use crate::db::users::Credentials;

impl Database {
    /// Where it keeps its catalog and its log (`db/stores.rs`).
    pub(in crate::db) fn storages(&self) -> &Storages {
        &self.0.storages
    }

    /// Where what makes users' verifiers is kept (`db/users.rs`).
    pub(in crate::db) fn credentials_slot(&self) -> &RwLock<Option<Arc<dyn Credentials>>> {
        &self.0.credentials
    }

    /// Where what ends a serving server's connections is kept (`served.rs`).
    pub(in crate::db) fn served_slot(&self) -> &RwLock<Option<Arc<dyn ServedConnections>>> {
        &self.0.served
    }

    /// Where what opens and closes the databases served beside it is kept
    /// (`served/databases.rs`).
    pub(in crate::db) fn served_databases_slot(&self) -> &RwLock<Option<Arc<dyn ServedDatabases>>> {
        &self.0.served_databases
    }

    /// \[EXTENSION\] Where what restores its cluster range in place is
    /// kept (`backup/in_place.rs`, RULES.md D3750).
    pub(in crate::db) fn restorer_slot(&self) -> &RwLock<Option<Arc<dyn crate::db::backup::RangeRestorer>>> {
        &self.0.restorer
    }
}
