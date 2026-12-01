//! \[DESIGN\] RULES.md D36. The settings a plug-in of any kind declares and
//! is told, by one hook for every kind. A plug-in that has settings gives
//! itself as its `Configurable` (`StorageEngine::configurable`,
//! `IndexMethod::configurable`, and so for every kind the database
//! registers). One that gives none has none.

use super::{Definition, Settings, builtin::builtin, canonical, misuse};
use crate::error::Result;

/// \[DESIGN\] What a plug-in declares of the database's settings, and how it
/// is told their values (RULES.md D36), never by a configuration of its own.
///
/// Its contract (RULES.md R-SAFE-3) is that `configure` returns soon and
/// never calls back into the database (R-ERR-4). It keeps what it needs of
/// the values, which are a copy, never changed under it.
pub trait Configurable: Send + Sync {
    /// The database's settings it declares, each named under the
    /// plug-in's own name ("ROWSTORE.X"), with its kind, default and
    /// effect. They are declared as it is registered. A value the database
    /// was given before is kept, and a setting declared already is kept as
    /// it is. By default there are none.
    fn settings(&self) -> Vec<Definition> {
        Vec::new()
    }

    /// Takes the database's values of the settings, `settings`, as they are
    /// published. That is once it is registered, after each change of one,
    /// and once the database is opened and its values replayed. It reads
    /// its own (`Settings::key`, `get`) and takes a change as the effect it
    /// declared says. A setting of `Effect::Start` it keeps as it started,
    /// recording that value (`Settings::mark_started`), so a change shows
    /// as waiting for a restart. By default it does nothing.
    fn configure(&self, _settings: &Settings) {}
}

impl Settings {
    /// Declares the settings `hook`, of the plug-in `plugin`, declares
    /// (`Configurable::settings`). Those declared already are kept as they
    /// are, because a plug-in registered again under its name declares its
    /// own again. An engine opened from its files that replaces the one in
    /// memory does so.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if one is not under the plug-in's name, or is named as
    /// a built-in setting is (RULES.md D36), or if its default is not of its
    /// kind.
    pub(crate) fn declare_plugin(&mut self, plugin: &str, hook: &dyn Configurable) -> Result<()> {
        let group = format!("{}.", canonical(plugin));
        for definition in hook.settings() {
            let name = canonical(&definition.name);
            if !name.starts_with(&group) || builtin().iter().any(|b| b.name == name) {
                return Err(misuse(&format!("the setting {name} of the plug-in {plugin} is not under its name (RULES.md D36)")));
            }
            if self.key(&name).is_none() {
                self.declare(definition)?;
            }
        }
        Ok(())
    }
}

// Unit tests of the hook's defaults (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::{Configurable, Settings};

    /// A plug-in that gives a hook of none.
    struct Bare;

    impl Configurable for Bare {}

    /// Verifies: [DESIGN] RULES.md D36. A hook by default declares no
    /// setting, and being told the values changes nothing.
    #[test]
    fn a_hook_by_default_declares_nothing() {
        let mut settings = Settings::default();
        let before = settings.list(&super::super::Own::default()).len();
        settings.declare_plugin("bare", &Bare).unwrap();
        Bare.configure(&settings);
        assert_eq!(settings.list(&super::super::Own::default()).len(), before);
    }

    /// Verifies: [DESIGN] RULES.md D36. A log, a diagnostics sink and a
    /// clock that give no name of their own are named by default under no
    /// built-in setting's group. So a setting one declares there is never
    /// taken for the database's. They give no hook by default.
    #[test]
    fn a_log_a_sink_and_a_clock_are_named_apart_from_built_in_groups() {
        use crate::clock::{CLOCK_PLUGIN, Clock, SystemClock};
        use crate::diagnostics::{DIAGNOSTICS_PLUGIN, Diagnostics, NoDiagnostics};
        use crate::log::{LOG_PLUGIN, Log, MemoryLog};
        let (log, sink, clock) = (MemoryLog::new(), NoDiagnostics, SystemClock);
        assert_eq!([log.name(), sink.name(), clock.name()], [LOG_PLUGIN, DIAGNOSTICS_PLUGIN, CLOCK_PLUGIN]);
        assert!(log.configurable().is_none() && sink.configurable().is_none() && clock.configurable().is_none());
        for name in [LOG_PLUGIN, DIAGNOSTICS_PLUGIN, CLOCK_PLUGIN] {
            let group = format!("{}.", super::canonical(name));
            assert!(!super::builtin().iter().any(|b| b.name.starts_with(&group)), "{name}");
        }
    }
}
