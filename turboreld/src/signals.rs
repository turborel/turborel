//! \[DESIGN\] The signals `turboreld` hears (RULES.md D42). SIGTERM, as
//! Ctrl-C everywhere, stops the server, and a second hurries it. SIGHUP
//! opens the log files again and takes TLS's files again. Each database
//! served beside the default has a sink of its own writing to the log, and
//! each is asked to open its file again too (RULES.md D1551). Each
//! database served counts the processors it may run on again, so a
//! changed quota or affinity is used without a restart (RULES.md D2520).

use std::sync::{Arc, Mutex, PoisonError};

use tokio::runtime::Runtime;
use turborel_server::databases::Databases;
use turborel_server::log::Reopener;
use turborel_server::tls::Tls;

use crate::served::Reopeners;

/// What SIGHUP takes again: the server's TLS and databases, once it
/// serves, and the sinks of the databases served beside the default.
#[derive(Clone, Default)]
pub(crate) struct Retaken {
    /// The server's TLS, once it serves.
    pub(crate) tls: Arc<Mutex<Option<Arc<Tls>>>>,
    /// The reopeners of the other databases' sinks, by name.
    pub(crate) reopeners: Reopeners,
    /// The server's databases, once it serves.
    pub(crate) databases: Arc<Mutex<Option<Databases>>>,
}

impl Retaken {
    /// Asks every sink of the databases beside the default to open its
    /// file again.
    fn reopen(&self) {
        let reopeners: Vec<Reopener> = self.reopeners.lock().unwrap_or_else(PoisonError::into_inner).values().cloned().collect();
        reopeners.iter().for_each(Reopener::reopen);
    }
}

/// \[DESIGN\] On Unix, hears SIGHUP on `runtime` from now on. Each asks
/// `reopener` to open the log file again, for a rotation, which moves the
/// file away and then signals, and so asks the sinks of the databases
/// `retaken` holds. Each also asks the TLS `retaken` holds to take its
/// files again, on a blocking thread, for a certificate renewed in place,
/// and the databases it holds to count their processors again, on another.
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
            let databases = retaken.databases.lock().unwrap_or_else(PoisonError::into_inner).clone();
            if let Some(databases) = databases {
                drop(tokio::task::spawn_blocking(move || databases.reread_processors()));
            }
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
