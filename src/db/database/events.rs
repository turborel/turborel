//! \[DESIGN\] A database's events given to its sinks (RULES.md D40). The
//! database's own sink takes each event at or above DIAGNOSTICS.LEVEL, and
//! each extension's sink queues it (RULES.md D222).

use super::Database;
use crate::db::MethodMended;
use crate::diagnostics::{Diagnostics, Event, Extension, Level};
use crate::error::Result;
use crate::settings;
use crate::sync::{lock_builtin, read};

impl Database {
    /// \[DESIGN\] The entries its last open after a crash mended into each
    /// index method, and its workers' time on them, of the methods given
    /// any, none if it opened cleanly (RULES.md D1497).
    pub fn mended_on_open(&self) -> Vec<MethodMended> {
        lock_builtin(&self.0.mended).clone()
    }

    /// Keeps `methods` as what its open's mending did.
    pub(in crate::db) fn mended_now(&self, methods: Vec<MethodMended>) {
        *lock_builtin(&self.0.mended) = methods;
    }

    /// \[DESIGN\] Gives `event` to its sink, as a program serving it tells
    /// what it does itself (RULES.md D40, D42), as `emit` does.
    pub fn tell(&self, event: &Event) {
        self.emit(event);
    }

    /// Gives `event` to its sink unless it is below DIAGNOSTICS.LEVEL,
    /// holding no lock while the sink runs.
    pub(crate) fn emit(&self, event: &Event) {
        let (least, theirs) = read(&self.0.current)
            .map_or((Level::Info, Vec::new()), |st| (Level::of(st.settings.word(settings::DIAGNOSTICS_LEVEL)), st.extension_sinks()));
        if event.level() <= least {
            self.diagnostics().event(event);
            // [EXTENSION] Each extension's sink only queues it (RULES.md D222).
            for sink in theirs {
                sink.event(event);
            }
        }
    }

    /// \[DESIGN\] Returns once each extension's sink has handed its program
    /// every event queued, or `within` has passed for one: whether all
    /// did. For a test of a sink (RULES.md D222), whose thread would
    /// otherwise be waited on by what its program writes.
    #[cfg(feature = "test-hooks")]
    pub fn flush_events(&self, within: std::time::Duration) -> bool {
        let sinks = read(&self.0.current).map_or(Vec::new(), |st| st.extension_sinks());
        sinks.iter().all(|sink| sink.flush(within))
    }

    /// Tells `Event::IndexBuilt` of each fill this thread made since it last
    /// told, if `made`, or forgets them (RULES.md D1526).
    pub(crate) fn tell_built(&self, made: bool) {
        for built in super::super::fill::built().into_iter().filter(|_| made) {
            let wide = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
            let (workers, parts) = (wide(built.workers), wide(built.parts));
            self.emit(&Event::IndexBuilt { index: built.index, workers, parts, entries: built.entries });
        }
    }

    /// `result`, its failure given to the sink first if an operator must
    /// know of it (`Event::of`).
    pub(crate) fn noted<T>(&self, result: Result<T>) -> Result<T> {
        if let Some(event) = result.as_ref().err().and_then(Event::of) {
            self.emit(&event);
        }
        result
    }

    /// `result` of registering the plug-in `name` of `kind`, the event of
    /// it given to the sink if it was registered.
    pub(crate) fn registered(&self, (kind, name): (Extension, &str), result: Result<()>) -> Result<()> {
        if result.is_ok() {
            self.emit(&Event::Registered { kind, name: name.to_owned() });
        }
        result
    }
}
