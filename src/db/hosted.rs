//! \[EXTENSION\] A database's host plug-ins (RULES.md D229). They are
//! those PLUGINS.HOST declares, started before it opens. Each object of
//! them is registered as the host would register its own. The node stops
//! when one fails.

use std::sync::Arc;

mod register;

use super::Database;
use super::state::State;
use crate::disk::buffer::MakeEviction;
use crate::disk::io::{FileSystem, OsFileSystem};
use crate::error::Result;
use crate::files::Staging;
use crate::plugin::bridge::hosted::files::PluginFiles;
use crate::plugin::bridge::hosted::trust::PluginKeys;
use crate::plugin::errors::{host_failed, invalid_manifest};
use crate::plugin::hosted::{HostLink, HostPlugin, HostSpec};
use crate::plugin::manifest::{HostDeclared, HostKind};
use crate::settings::PLUGINS_HOST;

impl Database {
    /// \[EXTENSION\] Starts the host plug-ins PLUGINS.HOST declares and
    /// registers their objects, before the database is opened from its
    /// files (RULES.md D229). Those started before are not started again.
    ///
    /// # Errors
    ///
    /// SQLSTATE 38T05 to 38T07 if one cannot be started, as
    /// `HostPlugin::start` says; an object's own registration's error.
    pub fn start_host_plugins(&self) -> Result<()> {
        let st = self.snapshot()?;
        let host = Arc::clone(&st.extension_host);
        let started: Vec<String> = host.hosted().iter().map(|p| p.manifest.name.clone()).collect();
        for spec in HostSpec::parse_all(&st.settings.get(PLUGINS_HOST).to_string())? {
            if started.contains(&spec.name) {
                continue;
            }
            let plugin = HostPlugin::start(&spec, &host, &host.stop)?;
            self.change(|state| state.declare_manifest_settings(&plugin.manifest, &plugin.pool, true))?;
            host.add_hosted(Arc::clone(&plugin));
            for d in &plugin.manifest.hosted {
                self.register_hosted(d, plugin.link(d))?;
            }
        }
        Ok(())
    }

    /// \[EXTENSION\] The objects of `kind` the host plug-ins started serve,
    /// each with the way to it, for the kinds a layer beneath takes itself
    /// (replication's, a backup's).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn host_objects(&self, kind: HostKind) -> Result<Vec<(HostDeclared, HostLink)>> {
        let host = Arc::clone(&self.snapshot()?.extension_host);
        Ok(host.hosted().iter().flat_map(|p| p.declared(kind).map(|d| (d.clone(), p.link(d))).collect::<Vec<_>>()).collect())
    }

    /// \[EXTENSION\] The file system the database's files are opened
    /// from (RULES.md D251). It is a host plug-in's, if one is started, and
    /// else the operating system's.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed; SQLSTATE 38T06 if more
    /// than one host plug-in serves a file system.
    pub fn file_system(&self) -> Result<Arc<dyn FileSystem>> {
        let mut served = self.host_objects(HostKind::FileSystem)?;
        if served.len() > 1 {
            return Err(invalid_manifest("PLUGINS.HOST may start one HOST FILE SYSTEM, the one the files are opened from"));
        }
        let local: Arc<dyn FileSystem> = match served.pop() {
            Some((_, link)) => Arc::new(PluginFiles::new(link)),
            None => Arc::new(OsFileSystem),
        };
        // Or a store's, if STORAGE.STORE names one (RULES.md D1530).
        self.stored(local)
    }

    /// \[DESIGN\] The file system a replica's state transfer stages
    /// through, `inner` wrapped so the staged files count against
    /// STORAGE.MAX_BYTES as they are written, and grow only as it admits
    /// (RULES.md D3423, `files/room/staged.rs`). It may be made before the
    /// database opens, and counts once it has.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn staging_file_system(&self, inner: Arc<dyn FileSystem>) -> Result<Arc<dyn FileSystem>> {
        let registry = Arc::clone(&self.snapshot()?.files);
        Ok(Arc::new(Staging::over(inner, registry)))
    }

    /// \[DESIGN\] The file system a cluster log node's groups keep their
    /// files through, `inner` wrapped so they count against STORAGE.MAX_BYTES
    /// as they are written, never refused (RULES.md D3425). The node admits
    /// what its groups take before they take it.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn counted_file_system(&self, inner: Arc<dyn FileSystem>) -> Result<Arc<dyn FileSystem>> {
        let registry = Arc::clone(&self.snapshot()?.files);
        Ok(Arc::new(Staging::counting(inner, registry)))
    }

    /// \[DESIGN\] Admits `bytes` more of the files at `path`, which a
    /// cluster log node's group is to take, against STORAGE.MAX_BYTES with
    /// the reserve, as a spill file's growth is admitted, and tells a
    /// refusal at most once a minute (RULES.md D3425).
    ///
    /// # Errors
    ///
    /// SQLCODE -918, SQLSTATE 53100, if the limit leaves no room; -910 if
    /// the database is closed.
    pub fn admit_outside(&self, path: &std::path::Path, bytes: u64) -> Result<()> {
        let registry = Arc::clone(&self.snapshot()?.files);
        if !registry.capped() {
            return Ok(());
        }
        registry.admit_scratch(path, bytes)
    }

    /// \[EXTENSION\] The keyrings host plug-ins serve (RULES.md D252),
    /// for the encryption that reads its keys from them.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn host_keyrings(&self) -> Result<Vec<PluginKeys>> {
        Ok(self.host_objects(HostKind::Keyring)?.into_iter().map(|(d, link)| PluginKeys::new(&d, link)).collect())
    }

    /// \[EXTENSION\] Why the node stopped, if a host plug-in's failure
    /// stopped it (RULES.md D229).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn host_stopped(&self) -> Result<Option<String>> {
        Ok(self.snapshot_unstopped()?.extension_host.stop.stopped())
    }

    /// \[EXTENSION\] Stops the node for `why`, as a host plug-in's failure
    /// does (RULES.md D229). Every later statement fails with SQLSTATE
    /// 38T11, those asked are told, and the database is recovered as it
    /// next opens. A layer beneath the database whose own plug-in died,
    /// such as replication's driver, calls it.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn stop_node(&self, why: &str) -> Result<()> {
        self.snapshot_unstopped()?.extension_host.stop.stop(why);
        Ok(())
    }

    /// Asks that `tell` be called, with the reason, when a host plug-in's
    /// failure stops the node, as a server ends its process then.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn on_host_stop(&self, tell: crate::plugin::hosted::Told) -> Result<()> {
        self.snapshot_unstopped()?.extension_host.stop.on_stop(tell);
        Ok(())
    }

    /// \[EXTENSION\] The pool of the data file made after this evicts by
    /// what `make` makes for its frames, in place of CLOCK. It is set
    /// before the database is opened from its files, as a host plug-in's
    /// BUFFER EVICTION is (RULES.md D283). A pool made already keeps its
    /// own.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn set_eviction(&self, make: MakeEviction) -> Result<()> {
        self.snapshot()?.extension_host.eviction.set(make);
        Ok(())
    }
}

/// `st`, or SQLSTATE 38T11 if a host plug-in's failure stopped the node.
pub(super) fn running(st: Arc<State>) -> Result<Arc<State>> {
    if !st.extension_host.stop.tripped() {
        return Ok(st);
    }
    let why = st.extension_host.stop.stopped().unwrap_or_default();
    Err(host_failed("of PLUGINS.HOST", &why))
}
