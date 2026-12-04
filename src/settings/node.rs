//! \[DESIGN\] A node's values carried over a state made again (RULES.md
//! D57, D3321). A replica's database opened again in place, as it is
//! deposed, takes a state transfer or is made a group of one, begins from
//! the state it had before it was first opened from its files. Its
//! database's values come back from its image and its log, but a node's are
//! in neither, so they are taken from the state that ends.

use super::Settings;

impl Settings {
    /// Takes the value of each of the node's settings `from` has, its
    /// default where `from` has none set, for each it declares too. The
    /// others are left as they are.
    pub(crate) fn take_node_values(&mut self, from: &Settings) {
        for (definition, value) in from.definitions.iter().zip(&from.values).filter(|(d, _)| d.node) {
            let Some(&at) = self.places.get(&definition.name) else { continue };
            if self.definitions.get(at).is_some_and(|d| d.node)
                && let Some(slot) = self.values.get_mut(at)
            {
                slot.clone_from(value);
            }
        }
    }
}
