//! \[DESIGN\] The signals `turboreld` hears (RULES.md D42). SIGTERM, as
//! Ctrl-C everywhere, stops the server, and a second hurries it. SIGHUP
//! opens the log files again and takes TLS's files again, the server's and
//! those each replica presents to its group's other members (RULES.md
//! D1627). Each database served beside the default has a sink of its own
//! writing to the log, and each is asked to open its file again too
//! (RULES.md D1551). SIGHUP takes each database's hold again from its
//! configuration file too (RULES.md D2488), and each database served
//! counts the processors it may run on again, so a changed quota or
//! affinity is used without a restart (RULES.md D2520).

use std::collections::BTreeMap;
#[cfg(unix)]
use std::sync::PoisonError;
use std::sync::{Arc, Mutex};

use tokio::runtime::Runtime;
use turborel_server::databases::Databases;
use turborel_server::log::Reopener;
use turborel_server::replication::TcpTransport;
use turborel_server::tls::Tls;

#[cfg(unix)]
use crate::held::{self, Held, Holds};
use crate::served::Reopeners;

/// The transports of the replicas' nodes, by their databases' names, the
/// default's named by nothing, for SIGHUP to take their TLS again.
pub(crate) type Members = Arc<Mutex<BTreeMap<String, Arc<TcpTransport>>>>;

/// What SIGHUP takes again: the server's TLS and databases, once it
/// serves, the TLS of each replica's links, and the sinks of the databases
/// served beside the default.
#[derive(Clone, Default)]
pub(crate) struct Retaken {
    /// The server's TLS, once it serves.
    pub(crate) tls: Arc<Mutex<Option<Arc<Tls>>>>,
    /// The reopeners of the other databases' sinks, by name.
    pub(crate) reopeners: Reopeners,
    /// The transports of the replicas' nodes started.
    pub(crate) members: Members,
    /// The databases whose hold SIGHUP takes again from their files
    /// (RULES.md D2488).
    #[cfg(unix)]
    pub(crate) holds: Holds,
    /// The server's databases, while it serves (RULES.md D2766).
    pub(crate) databases: Arc<Mutex<Option<Databases>>>,
}

/// SIGHUP is heard on Unix alone, so off it nothing takes these again.
#[cfg(unix)]
impl Retaken {
    /// Asks every sink of the databases beside the default to open its
    /// file again.
    fn reopen(&self) {
        let reopeners: Vec<Reopener> = self.reopeners.lock().unwrap_or_else(PoisonError::into_inner).values().cloned().collect();
        reopeners.iter().for_each(Reopener::reopen);
    }

    /// Has SIGHUP take the hold of the database `name` again as `held`
    /// says, in place of any it had (RULES.md D2488).
    #[cfg(unix)]
    pub(crate) fn hold(&self, name: String, held: Held) {
        self.holds.lock().unwrap_or_else(PoisonError::into_inner).insert(name, held);
    }

    /// Asks the transport of each replica's node to take its TLS's files
    /// again, each told either way (RULES.md D1627).
    fn retake_members(&self) {
        let members: Vec<Arc<TcpTransport>> = self.members.lock().unwrap_or_else(PoisonError::into_inner).values().cloned().collect();
        for member in &members {
            // Told whether it took them, so nothing is left to say here.
            let _taken = member.reload_tls();
        }
    }

    /// Has each database the server serves count its processors again
    /// (RULES.md D2520).
    #[cfg(unix)]
    fn recount(&self) {
        let databases = self.databases.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(databases) = databases {
            databases.reread_processors();
        }
    }
}

/// \[DESIGN\] On Unix, hears SIGHUP on `runtime` from now on. Each asks
/// `reopener` to open the log file again, for a rotation, which moves the
/// file away and then signals, and so asks the sinks of the databases
/// `retaken` holds. Each also asks the TLS `retaken` holds, the server's
/// and its replicas' links', to take its files again, on a blocking
/// thread, for a certificate renewed in place, and then each database's
/// hold to be taken again from its file (RULES.md D2488), and the
/// databases it holds to count their processors again (RULES.md D2520).
/// SIGHUP is then no longer the end of the process it is by default.
///
/// # Errors
///
/// The signal cannot be heard.
#[cfg(unix)]
pub(crate) fn hangups(runtime: &Runtime, reopener: Reopener, retaken: Retaken) -> Result<(), String> {
    use tokio::signal::unix::{SignalKind, signal};
    let _entered = runtime.enter();
    let mut hangup = signal(SignalKind::hangup()).map_err(|e| format!("cannot hear SIGHUP: {e}"))?;
    runtime.spawn(async move {
        while hangup.recv().await.is_some() {
            reopener.reopen();
            retaken.reopen();
            let tls = retaken.tls.lock().unwrap_or_else(PoisonError::into_inner).clone();
            if let Some(tls) = tls {
                // Told either way (`Tls::reload`).
                drop(tokio::task::spawn_blocking(move || tls.reload()));
            }
            let members = retaken.clone();
            // TLS's files first, then the hold (RULES.md D2488).
            drop(tokio::task::spawn_blocking(move || {
                members.retake_members();
                held::retake_all(&members.holds);
                members.recount();
            }));
        }
    });
    Ok(())
}

/// Off Unix there is no SIGHUP. A log is rotated with the server stopped,
/// and TLS's files are taken again as their settings change.
#[cfg(not(unix))]
#[expect(clippy::unnecessary_wraps, reason = "fails as on Unix, where the signal may not be heard")]
pub(crate) fn hangups(_: &Runtime, reopener: Reopener, retaken: Retaken) -> Result<(), String> {
    drop((reopener, retaken));
    Ok(())
}

/// Done when the program is told to stop, or, polled once it has been, to
/// hurry, by Ctrl-C, or SIGTERM on Unix. If it cannot be told, it is done
/// at once, rather than serve with no way to stop cleanly. Each signal is
/// heard from its first poll on.
pub async fn signalled() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminate.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
