//! \[DESIGN\] What the file manager tells the database's sink (RULES.md
//! D56). It tells a failure no caller is left to tell, such as a file
//! nothing needs that could not be removed (`FileSystem::discard`). It
//! also tells when FILES.MAX_OPEN is too low for the work, that is, when
//! more files are opened again in a minute than it lets be open. That is
//! told at most once a minute, and so is a write of a scratch file refused
//! at STORAGE.MAX_BYTES (`room/scratch.rs`).

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use super::Registry;
use crate::diagnostics::{Diagnostics, Event, NoDiagnostics};
use crate::error::SqlError;

/// \[DESIGN\] The span reopens are counted over, and the least between two
/// warnings. It is fixed, not a setting (RULES.md D36), because it is how
/// often the diagnostics hear of one trouble, not a pace of work, the
/// database's one such time (`diagnostics::TOLD_EVERY`). FILES.MAX_OPEN
/// is what an operator tunes.
const WINDOW: Duration = crate::diagnostics::TOLD_EVERY;

/// Where the registry tells, and its count of reopens.
pub(super) struct Teller {
    events: RwLock<Arc<dyn Diagnostics>>,
    window: Mutex<Window>,
    /// When a scratch write refused was last told.
    bound: Mutex<Option<Instant>>,
}

impl Default for Teller {
    fn default() -> Teller {
        Teller { events: RwLock::new(Arc::new(NoDiagnostics)), window: Mutex::default(), bound: Mutex::default() }
    }
}

/// The reopens of the span begun at `began`, and when one was last warned.
#[derive(Default)]
struct Window {
    began: Option<Instant>,
    reopened: u64,
    warned: Option<Instant>,
}

impl Registry {
    /// Tells `events` what it tells from now on.
    pub fn telling(&self, events: Arc<dyn Diagnostics>) {
        *self.teller.events.write().unwrap_or_else(PoisonError::into_inner) = events;
    }

    /// Tells `event`, no lock held.
    pub(super) fn tell(&self, event: &Event) {
        let events = Arc::clone(&self.teller.events.read().unwrap_or_else(PoisonError::into_inner));
        events.event(event);
    }

    /// Tells failure `e`, which no caller is left to tell.
    pub(super) fn tell_failed(&self, e: &SqlError) {
        self.tell(&Event::Failed(e.clone()));
    }

    /// Whether a scratch write refused at `now` is told, as none was in the
    /// last span. If so, it is noted as told.
    pub(super) fn bound_due(&self, now: Instant) -> bool {
        let mut told = self.teller.bound.lock().unwrap_or_else(PoisonError::into_inner);
        if told.is_some_and(|at| now.saturating_duration_since(at) < WINDOW) {
            return false;
        }
        *told = Some(now);
        true
    }

    /// Counts a file opened again, at `now`. Past the limit in the span, it
    /// warns once a span.
    pub(super) fn reopened(&self, now: Instant) {
        let limit = u64::try_from(self.limit.load(Ordering::Acquire)).unwrap_or(u64::MAX);
        let mut window = self.teller.window.lock().unwrap_or_else(PoisonError::into_inner);
        if window.began.is_none_or(|began| now.duration_since(began) >= WINDOW) {
            *window = Window { began: Some(now), reopened: 0, warned: window.warned };
        }
        window.reopened = window.reopened.saturating_add(1);
        let due = limit > 0 && window.reopened > limit && window.warned.is_none_or(|w| now.duration_since(w) >= WINDOW);
        if !due {
            return;
        }
        window.warned = Some(now);
        let reopened = window.reopened;
        drop(window);
        self.tell(&Event::FilesReopened { reopened, limit });
    }
}
