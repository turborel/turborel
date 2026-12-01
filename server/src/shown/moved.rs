//! \[EXTENSION\] A connection's row moved to the database its Hello names,
//! and the rows of a database being closed ended (RULES.md D1551). Each
//! database a server serves shows its own connections, numbered by its own
//! IDs. So a connection is shown by the server's default while it logs in,
//! and by the database it names from its Hello on.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use tokio::sync::watch;

use super::{Entry, Listed, Present, Shown};

impl Present {
    /// Its row taken out of what shows it now, and put in `to`, with an ID
    /// of `to`'s. It keeps where it came from and whether it is secure, and
    /// is logging in still. The row goes as the `Listed` is dropped.
    pub(crate) fn moved(&self, to: &Arc<Shown>) -> (Present, Listed) {
        let taken = self.shown.locked().remove(&self.id);
        // Its bytes go with it, and none is added to those of the
        // connections closed where it was (RULES.md D1488).
        let (peer, secure, carried) = taken.map_or((String::new(), false, Arc::default()), |e| (e.peer, e.secure, e.traffic));
        let id = to.next.fetch_add(1, Ordering::Relaxed).saturating_add(1);
        let (end, ended) = watch::channel(false);
        let entry = Entry {
            user: None,
            peer,
            secure,
            state: Arc::default(),
            end: Arc::new(end),
            stop: None,
            attributes: Arc::default(),
            queued: Arc::default(),
            traffic: carried,
        };
        let (queued, state, traffic) = (Arc::clone(&entry.queued), Arc::clone(&entry.state), Arc::clone(&entry.traffic));
        to.locked().insert(id, entry);
        (Present { shown: Arc::clone(to), id, ended, queued, state, traffic }, Listed { shown: Arc::clone(to), id })
    }
}

impl Shown {
    /// Ends every connection it shows, and cancels what each runs, as an
    /// operator's END CONNECTION does (`Shown::end`).
    pub(crate) fn end_every(&self) {
        let ids: Vec<u64> = self.locked().keys().copied().collect();
        for id in ids {
            self.end(id);
        }
    }

    /// How many connections it shows.
    pub(crate) fn connections(&self) -> usize {
        self.locked().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::Peer;

    /// Verifies: [EXTENSION] RULES.md D1551. A connection's row moved to
    /// another database's is gone from the first and shown by the second,
    /// numbered by it, logging in still; it goes as its new `Listed` does.
    /// Ending every connection a database shows ends the moved one, and
    /// none of the first's.
    #[test]
    fn a_row_moves_to_the_database_named() {
        let (home, named) = (Arc::new(Shown::default()), Arc::new(Shown::default()));
        let (stays, _stays_row) = home.connected(&Peer::local());
        let (present, _home_row) = home.connected(&Peer::local());
        let (_ahead, _ahead_row) = named.connected(&Peer::local());
        let (moved, row) = present.moved(&named);
        assert_eq!((home.connections(), named.connections()), (1, 2));
        assert_eq!(moved.id(), 2, "numbered by the database named");
        assert_eq!(named.locked().get(&2).map(|e| (e.peer.clone(), e.secure, e.user.clone())), Some(("local".into(), true, None)));
        named.end_every();
        assert!(moved.is_ended(), "ended with the database named");
        assert!(!stays.is_ended(), "the first's go on");
        drop(row);
        assert_eq!(named.connections(), 1);
    }
}
