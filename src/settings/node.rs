//! \[DESIGN\] A node's values carried over a state made again (RULES.md
//! D57, D3321). A replica's database opened again in place, as it is
//! deposed, takes a state transfer or is made a group of one, begins from
//! the state it had before it was first opened from its files. Its
//! database's values come back from its image and its log, but a node's are
//! in neither, so they are taken from the state that ends. Nor does a
//! node take one from a log or an image that holds it, as one written by a
//! build that took the setting for the database's would (D4104).

use super::Settings;
use crate::error::Result;
use crate::value::Value;

impl Settings {
    /// Takes the value of each of the node's settings `from` has, its
    /// default where `from` has none set, for each it declares too. The
    /// others are left as they are.
    pub(crate) fn take_node_values(&mut self, from: &Settings) {
        for (definition, value) in from.definitions.iter().zip(&from.values).filter(|(d, _)| d.node) {
            if let Some(slot) = self.places.get(&definition.name).and_then(|&at| self.values.get_mut(at)) {
                slot.clone_from(value);
            }
        }
    }

    /// Sets the value of the setting `name` replayed from the log or taken
    /// from an image, as `set` does, unless it is the node's. A node's
    /// value is never logged, so one met there was written by a build that
    /// took the setting for the database's, and it is left as the node
    /// gives it (RULES.md D4104).
    ///
    /// # Errors
    ///
    /// As `set`.
    pub(crate) fn replayed(&mut self, name: &str, value: Option<&Value>) -> Result<()> {
        if self.key(name).and_then(|key| self.definition(key)).is_some_and(|d| d.node) {
            return Ok(());
        }
        self.set(name, value)
    }
}
