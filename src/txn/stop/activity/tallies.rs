//! \[DESIGN\] The tally of a session's statements (RULES.md D521, D2540).
//! For each normalized text and user it counts the calls, their time, the
//! most one took, the rows they gave or changed, read and spilled, and the
//! last run. It also counts their CPU time on the calls that read it, the
//! bytes they read and wrote, the pages the pool held and missed, their
//! waits by kind, the latency of each call in fixed buckets, and the plan
//! identifier of the last run that noted one. A statement's run is counted
//! as it ends (`Tallied::done`), into its own session's tallies. So no two
//! sessions ever take one lock as they run, and a statement takes its
//! session's lock once. At most as many tallies as STATEMENTS.KEPT said
//! when the run began are kept. A new one past them takes the place of the
//! one called least.
//!
//! The buckets of the latency are fixed, so two reads are differenced and
//! the reads of several servers summed, bucket by bucket (RULES.md D2544).
//! Bucket 0 holds calls under a microsecond. Bucket `b`, from 1 to
//! `BUCKETS` less 2, holds those of at least 2^(b-1) and under 2^b
//! microseconds. The last holds those of 2^(`BUCKETS` less 2) microseconds,
//! about 33.5 seconds, or more.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::Activity;
use crate::hash::xxhash::{Xxh3Map, xxh3_64};
use crate::sync::lock_builtin;
use crate::system::Text;

/// \[DESIGN\] The buckets of a statement's latency (RULES.md D2544). They
/// double from a microsecond, so a call's bucket is found by the place of
/// its highest bit, and the last but one ends at 2^25 microseconds, past
/// half a minute, beyond which a statement's latency is a fault to look
/// into and not a distribution to read.
pub const BUCKETS: usize = 27;

/// The bucket of a call of `micros` microseconds.
pub fn bucket_of(micros: u64) -> usize {
    let bits = u64::BITS.saturating_sub(micros.leading_zeros());
    usize::try_from(bits).unwrap_or(usize::MAX).min(BUCKETS.saturating_sub(1))
}

/// The microseconds bucket `b` holds calls under, none for the last, which
/// has no bound.
pub fn bucket_upper(b: usize) -> Option<u64> {
    (b.saturating_add(1) < BUCKETS).then(|| u32::try_from(b).ok().and_then(|b| 1_u64.checked_shl(b))).flatten()
}

/// The tally of one statement text, run by one user.
#[derive(Debug, Clone)]
pub struct Tally {
    /// Its text.
    pub text: Arc<Text>,
    /// The user who ran it.
    pub user: Arc<str>,
    /// Its calls.
    pub calls: u64,
    /// Their time, in microseconds.
    pub micros: u64,
    /// The most one took, in microseconds.
    pub most: u64,
    /// The rows they gave, a query's, or changed.
    pub rows: u64,
    /// The rows their scans read.
    pub read: u64,
    /// The bytes their work areas spilled.
    pub spilled: u64,
    /// When the last began, as a timestamp's instant.
    pub last: i64,
    /// What else they spent, summed.
    pub spent: Spent,
    /// The calls that read the CPU clock.
    pub cpu_calls: u64,
    /// The calls by the bucket of their latency.
    pub latency: [u64; BUCKETS],
}

/// \[DESIGN\] What a statement's run spent beside its time and rows, or
/// what many spent, summed (RULES.md D2540).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Spent {
    /// Its CPU time in nanoseconds, of a run that read the CPU clock. It
    /// leaves out what the reads cost, so a run's may be below 0 where the
    /// clock counted none of a part that took less than a tick, and a sum
    /// of many runs' is as near their own as it is to the scheduler's
    /// (RULES.md D4220).
    pub cpu: Option<i64>,
    /// The bytes it read from files, and wrote.
    pub bytes: (u64, u64),
    /// The pages a buffer pool held as it asked for them, and those it
    /// read in.
    pub pool: (u64, u64),
    /// The nanoseconds it waited for locks, for I/O and for a worker.
    pub waits: [u64; 3],
    /// The plan identifier it noted, 0 for none.
    pub plan: u64,
}

impl Spent {
    /// Its counts and `other`'s added. The plan is `other`'s if it noted
    /// one and `later`, else its own.
    fn plus(self, other: &Spent, later: bool) -> Spent {
        let add = |a: u64, b: u64| a.saturating_add(b);
        let cpu = match (self.cpu, other.cpu) {
            (Some(a), Some(b)) => Some(a.saturating_add(b)),
            (a, None) => a,
            (None, b) => b,
        };
        let [l, i, w] = self.waits;
        let [l2, i2, w2] = other.waits;
        Spent {
            cpu,
            bytes: (add(self.bytes.0, other.bytes.0), add(self.bytes.1, other.bytes.1)),
            pool: (add(self.pool.0, other.pool.0), add(self.pool.1, other.pool.1)),
            waits: [add(l, l2), add(i, i2), add(w, w2)],
            plan: if later && other.plan != 0 { other.plan } else { self.plan },
        }
    }
}

/// One run of a statement.
#[derive(Debug, Clone, Copy)]
pub struct Run {
    /// Its time, in microseconds.
    pub micros: u64,
    /// The rows it gave or changed.
    pub rows: u64,
    /// The rows its scans read.
    pub read: u64,
    /// The bytes its work areas spilled.
    pub spilled: u64,
    /// When it began, as a timestamp's instant.
    pub last: i64,
    /// What else it spent.
    pub spent: Spent,
}

impl Tally {
    /// A tally of no calls of `text` by `user`, last run at `last`.
    pub fn new(text: Arc<Text>, user: Arc<str>, last: i64) -> Tally {
        Tally {
            text,
            user,
            calls: 0,
            micros: 0,
            most: 0,
            rows: 0,
            read: 0,
            spilled: 0,
            last,
            spent: Spent::default(),
            cpu_calls: 0,
            latency: [0; BUCKETS],
        }
    }

    /// `run` counted as one more call.
    fn ran(&mut self, run: &Run) {
        self.calls = self.calls.saturating_add(1);
        self.micros = self.micros.saturating_add(run.micros);
        self.most = self.most.max(run.micros);
        self.rows = self.rows.saturating_add(run.rows);
        self.read = self.read.saturating_add(run.read);
        self.spilled = self.spilled.saturating_add(run.spilled);
        self.spent = self.spent.plus(&run.spent, run.last >= self.last);
        self.last = self.last.max(run.last);
        self.cpu_calls = self.cpu_calls.saturating_add(u64::from(run.spent.cpu.is_some()));
        if let Some(n) = self.latency.get_mut(bucket_of(run.micros)) {
            *n = n.saturating_add(1);
        }
    }

    /// `other`'s counts added to its own.
    fn merge(&mut self, other: &Tally) {
        self.calls = self.calls.saturating_add(other.calls);
        self.micros = self.micros.saturating_add(other.micros);
        self.most = self.most.max(other.most);
        self.rows = self.rows.saturating_add(other.rows);
        self.read = self.read.saturating_add(other.read);
        self.spilled = self.spilled.saturating_add(other.spilled);
        self.spent = self.spent.plus(&other.spent, other.last >= self.last);
        self.last = self.last.max(other.last);
        self.cpu_calls = self.cpu_calls.saturating_add(other.cpu_calls);
        for (n, more) in self.latency.iter_mut().zip(other.latency) {
            *n = n.saturating_add(more);
        }
    }
}

/// The tallies of statements, and the user a session's statements last ran
/// as.
#[derive(Debug, Default)]
pub struct Tallies {
    /// The tallies, by the hashes of their normalized text and of their
    /// user.
    by: Xxh3Map<(u64, u64), Tally>,
    /// The user the session's statements last ran as, with the hash of
    /// their name, so a run copies neither.
    user: Option<(Arc<str>, u64)>,
}

impl Tallies {
    /// Adds `tally` under `key`, as one more of the same, or as a new one
    /// if there is room among `kept`, or in place of the one called least.
    pub fn add(&mut self, key: (u64, u64), tally: &Tally, kept: usize) {
        if let Some(had) = self.by.get_mut(&key) {
            had.merge(tally);
            return;
        }
        if self.room(kept) {
            self.by.insert(key, tally.clone());
        }
    }

    /// Adds `run` under `key`, as `add` does. Its text, given by `named`,
    /// and its user, the one kept, are taken only for a new tally. So a run
    /// of a statement tallied before copies nothing shared.
    pub fn ran(&mut self, key: (u64, u64), run: &Run, kept: usize, named: impl FnOnce() -> Option<Arc<Text>>) {
        if let Some(had) = self.by.get_mut(&key) {
            had.ran(run);
            return;
        }
        let Some(user) = self.user.as_ref().filter(|(_, hash)| *hash == key.1).map(|(name, _)| Arc::clone(name)) else { return };
        let Some(text) = named() else { return };
        if self.room(kept) {
            let mut tally = Tally::new(text, user, run.last);
            tally.ran(run);
            self.by.insert(key, tally);
        }
    }

    /// Whether a new tally may be added within `kept`, the one called
    /// least taken out to make room if there is none.
    fn room(&mut self, kept: usize) -> bool {
        if kept == 0 {
            return false;
        }
        if self.by.len() >= kept {
            let least = self.by.iter().min_by_key(|(_, t)| (t.calls, t.last)).map(|(k, _)| *k);
            if let Some(least) = least {
                self.by.remove(&least);
            }
        }
        true
    }

    /// Adds each of `other`'s, as `add` does.
    pub fn merge(&mut self, other: &Tallies, kept: usize) {
        for (key, tally) in &other.by {
            self.add(*key, tally, kept);
        }
    }

    /// Forgets them all.
    pub fn clear(&mut self) {
        self.by.clear();
    }

    /// Each, in no order.
    pub fn iter(&self) -> impl Iterator<Item = &Tally> {
        self.by.values()
    }

    /// \[EXTENSION\] The plan each holds, of those that noted one (RULES.md
    /// D3578).
    pub fn plans(&self) -> impl Iterator<Item = u64> + '_ {
        self.by.values().map(|t| t.spent.plan).filter(|p| *p != 0)
    }

    /// How many there are.
    pub fn len(&self) -> usize {
        self.by.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.by.is_empty()
    }
}

/// The hash of the name of the user a session's tallies keep, 0 for none.
/// Only its session writes it, so a statement run by the same user as the
/// last takes no lock to find its user's key.
#[derive(Debug, Default)]
pub(super) struct User(AtomicU64);

impl User {
    /// The hash of the user `name`, kept in `tallies` as the user
    /// statements run as if it is not already.
    fn of(&self, tallies: &Mutex<Tallies>, name: &str) -> u64 {
        let hash = xxh3_64(name.as_bytes());
        if self.0.load(Ordering::Relaxed) != hash {
            lock_builtin(tallies).user = Some((Arc::from(name), hash));
            self.0.store(hash, Ordering::Relaxed);
        }
        hash
    }
}

/// The user `tallies`' statements last ran as, if any.
pub(super) fn user_of(tallies: &Mutex<Tallies>) -> Option<Arc<str>> {
    lock_builtin(tallies).user.as_ref().map(|(name, _)| Arc::clone(name))
}

/// A statement's run, to be tallied as it ends. It holds nothing shared, so
/// a run of a statement tallied before takes no count of a text other
/// sessions share.
#[derive(Debug)]
pub struct Tallied {
    /// The keys of its text and user.
    key: (u64, u64),
    /// The session's rows read and bytes spilled as it began.
    counts: (u64, u64),
    /// The session's waits for locks and for I/O as it began.
    waited: (u64, u64),
    /// How many tallies are kept, as it began.
    kept: usize,
    /// When it began, as a timestamp's instant.
    began: i64,
}

impl Tallied {
    /// The run of `text` by `user`, of `activity`'s session, begun at
    /// `began` while `kept` tallies are kept. No plan is noted of it yet.
    /// \[EXTENSION\] One its session tallies for the first time notes its
    /// plan, so its tally shows its plan from its first call, and the plan
    /// is listed as it is noted (RULES.md D3578). That looks in the
    /// session's own tallies, under their lock, which no other session
    /// takes but a reader of STATEMENT_STATISTICS, unless it is the
    /// statement last found counted, which a load tells.
    pub fn of(activity: &Activity, text: &Text, (user, kept): (&str, usize), began: i64) -> Tallied {
        activity.take_plan();
        let key = (text.key(), activity.user.of(&activity.tallies, user));
        let mixed = key.0 ^ key.1.rotate_left(32);
        let first = kept > 0 && activity.tallied.load(Ordering::Relaxed) != mixed && {
            let counted = lock_builtin(&activity.tallies).by.contains_key(&key);
            if counted {
                activity.tallied.store(mixed, Ordering::Relaxed);
            }
            !counted
        };
        activity.noting.store(first, Ordering::Relaxed);
        Tallied { key, counts: activity.counts(), waited: activity.waited(), kept, began }
    }

    /// The run ended, after `micros` of work, having given or changed
    /// `rows` rows and spent `spent` on its threads. It is tallied in
    /// `activity`'s session's tallies, under their one lock, with what its
    /// session's counts and waits grew by and the plan it noted. A new
    /// tally's text is the statement the session notes running.
    pub fn done(self, activity: &Activity, (micros, rows): (u64, u64), spent: Spent) {
        let (read, spilled) = activity.counts();
        let (read, spilled) = (read.saturating_sub(self.counts.0), spilled.saturating_sub(self.counts.1));
        let (lock, io) = activity.waited();
        let [_, _, worker] = spent.waits;
        let waits = [lock.saturating_sub(self.waited.0), io.saturating_sub(self.waited.1), worker];
        let spent = Spent { waits, plan: activity.take_plan(), ..spent };
        activity.noting.store(false, Ordering::Relaxed);
        let run = Run { micros, rows, read, spilled, last: self.began, spent };
        let named = || lock_builtin(&activity.statement).as_ref().map(|(t, _)| Arc::clone(t)).filter(|t| t.key() == self.key.0);
        lock_builtin(&activity.tallies).ran(self.key, &run, self.kept, named);
    }
}

#[cfg(test)]
mod tests;
