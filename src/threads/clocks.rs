//! \[EXTENSION\] The CPU time a database's own threads spent (RULES.md
//! D3570), which a server's SERVER view shows as each database's
//! CPU_MICROS. A thread that serves one database alone, while it does,
//! is clocked by it. That is each of its executor's workers
//! (`threads/pool.rs`) and its jobs' threads (`threads/worker.rs`), each
//! for its life, a server's connection home, from its start to its end,
//! a thread running a request apart from a home, or checking a login,
//! while it does (`Database::cpu_clocked`), and a member's threads serving
//! a part spread to it, while the part runs (`parts/asked.rs`).
//!
//! A part spread to members also takes CPU on them. Each member tells,
//! with each morsel's done message, the CPU time the thread that ran the
//! morsel spent on it, and the asker adds it to its database's time as it
//! takes the morsel's rows (RULES.md D3579). So the asker's time holds
//! each morsel whose rows it took, and the member's own time holds the
//! same work again, as its own threads did it. A morsel the asker read
//! itself, or whose done message never came, is counted on the member
//! alone. A member of an older build tells none, and its morsels are
//! counted on it alone.
//!
//! A thread clocked opens its scheduler's file once, as it begins to serve,
//! and reads the CPU time it spent so far. No statement reads it. As the
//! thread ends, or stops serving the database, it reads the file again,
//! and what it spent between is added to the database's time of threads
//! ended. A reader of the database's time adds to that each live thread's
//! time spent since it began, read of its file then. So a thread costs two
//! reads in its service, and a reader one a live thread, each about 5
//! microseconds as RULES.md D2542 measured, and no statement pays any.
//!
//! A program may register a clock of its own (`ThreadClock`, RULES.md
//! D3709), as a server does through `turborel-os`. A thread clocked from
//! then asks it for its clock's id as it begins, and a reader reads its
//! time of it by one call of the system, with no file held for the thread.
//! It is the scheduler's count of the thread's time, as the file's is. A
//! thread the clock cannot name is read of its file, as it is with no clock
//! registered, so a thread that had a clock still has one.
//!
//! A live thread's time is kept as the most read, so a read that fails
//! never takes it back, and the time a reader sees never falls. Where the
//! system tells no thread's CPU time, or its file cannot be opened, there
//! is none, and the database's time is not known.

use std::sync::{Arc, Mutex};

use crate::sync::lock_builtin;

/// \[EXTENSION\] A clock of a thread's CPU time a program registers in
/// place of the scheduler's file (`Database::register_thread_clock`,
/// RULES.md D3709). A program registers one only where it reads, as each
/// thread it names then counts as told.
pub trait ThreadClock: Send + Sync + std::fmt::Debug {
    /// The id of the calling thread's clock, none if the clock gives none.
    fn this_thread(&self) -> Option<u64>;

    /// The nanoseconds of CPU the thread of clock `id` spent since it
    /// began, none if it is not read. It is asked only while that thread
    /// runs.
    fn nanos(&self, id: u64) -> Option<u64>;
}

/// \[EXTENSION\] A database's clock of its threads' CPU time, as the module
/// says.
#[derive(Debug, Default)]
pub struct Clocks(Mutex<Kept>);

/// The threads clocked now, by key, and the time of those ended.
#[derive(Debug, Default)]
struct Kept {
    live: Vec<(u64, Thread)>,
    /// The nanoseconds of the threads that ended.
    ended: u64,
    /// The key of the next thread clocked.
    next: u64,
    /// Whether a thread's clock could not be opened.
    absent: bool,
    /// The clock registered, if one is.
    given: Option<Arc<dyn ThreadClock>>,
}

/// A thread's clock, the one registered or the scheduler's file, the
/// nanoseconds it read as it began, and the most it spent since, as read.
#[derive(Debug)]
struct Thread {
    clock: Clock,
    from: u64,
    most: u64,
}

/// What a thread's time is read of.
#[derive(Debug)]
enum Clock {
    /// The clock registered, and the thread's id of it.
    Given(Arc<dyn ThreadClock>, u64),
    /// The scheduler's file.
    Read(cpu::Thread),
}

impl Clock {
    /// The nanoseconds the thread spent since it began, if read.
    fn nanos(&self) -> Option<u64> {
        match self {
            Clock::Given(clock, id) => clock.nanos(*id),
            Clock::Read(file) => file.nanos(),
        }
    }
}

impl Thread {
    /// The clock of this thread, from now, of `given` if it names it, else
    /// of the scheduler's file if it opens and reads.
    fn this(given: Option<Arc<dyn ThreadClock>>) -> Option<Thread> {
        let named = given.and_then(|clock| {
            let id = clock.this_thread()?;
            let from = clock.nanos(id)?;
            // The thread's statements read it too, with no file of their own.
            super::meter::clock_given(Arc::clone(&clock), id);
            Some((Clock::Given(clock, id), from))
        });
        let (clock, from) = match named {
            Some(named) => named,
            None => {
                let file = cpu::Thread::this()?;
                let from = file.nanos()?;
                (Clock::Read(file), from)
            }
        };
        Some(Thread { clock, from, most: 0 })
    }

    /// The nanoseconds it spent since it began, the most read.
    fn spent(&mut self) -> u64 {
        if let Some(now) = self.clock.nanos() {
            self.most = self.most.max(now.saturating_sub(self.from));
        }
        self.most
    }
}

/// \[EXTENSION\] A thread clocked, while it is held. Dropped on its thread,
/// it adds what the thread spent to the database's time of threads ended.
#[derive(Debug)]
pub struct Clocked {
    clocks: Arc<Clocks>,
    key: u64,
}

impl Clocks {
    /// Clocks this thread, from now while the value returned is held. None
    /// where the system tells no thread's CPU time.
    pub fn clocked(self: &Arc<Self>) -> Option<Clocked> {
        let given = lock_builtin(&self.0).given.clone();
        let thread = Thread::this(given);
        let mut kept = lock_builtin(&self.0);
        let Some(thread) = thread else {
            kept.absent = true;
            return None;
        };
        let key = kept.next;
        kept.next = key.wrapping_add(1);
        kept.live.push((key, thread));
        Some(Clocked { clocks: Arc::clone(self), key })
    }

    /// \[EXTENSION\] Reads the threads clocked from now by `clock`
    /// (RULES.md D3709). Those clocked already keep theirs.
    pub fn use_clock(&self, clock: Arc<dyn ThreadClock>) {
        lock_builtin(&self.0).given = Some(clock);
    }

    /// \[EXTENSION\] Adds `nanos` the database's work took on another
    /// node, a morsel of a part spread to a member, as that member told it
    /// (RULES.md D3579). It is counted as the time of a thread ended.
    pub(crate) fn told(&self, nanos: u64) {
        let mut kept = lock_builtin(&self.0);
        kept.ended = kept.ended.saturating_add(nanos);
    }

    /// The nanoseconds of CPU the database's threads spent, those ended and
    /// those live, none where it is not known.
    pub fn nanos(&self) -> Option<u64> {
        let mut kept = lock_builtin(&self.0);
        if kept.absent || !(cpu::TOLD || kept.given.is_some()) {
            return None;
        }
        let ended = kept.ended;
        Some(kept.live.iter_mut().fold(ended, |sum, (_, t)| sum.saturating_add(t.spent())))
    }
}

impl Drop for Clocked {
    fn drop(&mut self) {
        let mut kept = lock_builtin(&self.clocks.0);
        if let Some(at) = kept.live.iter().position(|(k, _)| *k == self.key) {
            let (_, mut thread) = kept.live.swap_remove(at);
            kept.ended = kept.ended.saturating_add(thread.spent());
        }
    }
}

#[cfg(target_os = "linux")]
mod cpu {
    use std::fs::File;
    use std::os::unix::fs::FileExt;

    /// Whether the system tells a thread's CPU time.
    pub(super) const TOLD: bool = true;
    /// The file of this thread's scheduling counts.
    const SCHEDSTAT: &str = "/proc/thread-self/schedstat";
    /// The bytes read of it, more than its three numbers take.
    const LINE_BYTES: usize = 64;

    /// A thread's file of its scheduling counts.
    #[derive(Debug)]
    pub(super) struct Thread(File);

    impl Thread {
        /// The file of this thread, if it opens.
        pub(super) fn this() -> Option<Thread> {
            File::open(SCHEDSTAT).ok().map(Thread)
        }

        /// The nanoseconds the thread ran, the first of its counts.
        pub(super) fn nanos(&self) -> Option<u64> {
            let mut line = [0_u8; LINE_BYTES];
            let n = self.0.read_at(&mut line, 0).ok()?;
            super::super::meter::first_number(line.get(..n)?)
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod cpu {
    /// Whether the system tells a thread's CPU time. It is not read here.
    pub(super) const TOLD: bool = false;

    /// A thread's file, of which there is none here, so none is made and
    /// its time is never read.
    #[derive(Debug)]
    pub(super) struct Thread {
        /// What it read, always none here.
        read: Option<u64>,
    }

    impl Thread {
        /// None, as no file is read here.
        pub(super) fn this() -> Option<Thread> {
            None
        }

        /// What it read, which is none.
        pub(super) fn nanos(&self) -> Option<u64> {
            self.read
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D3570. The time of a database's
    /// threads takes in a thread's time while it is clocked and after it
    /// ends, and never falls, read as threads begin and end. Where the
    /// system tells none, it is not known.
    #[test]
    fn the_time_of_threads_clocked_never_falls() {
        let clocks = Arc::new(Clocks::default());
        let before = clocks.nanos();
        let spin = |c: &Arc<Clocks>| {
            let clocked = c.clocked();
            let began = std::time::Instant::now();
            let mut n = 0_u64;
            while began.elapsed() < std::time::Duration::from_millis(30) {
                n = std::hint::black_box(n.wrapping_add(1));
            }
            drop(clocked);
        };
        let other = Arc::clone(&clocks);
        std::thread::spawn(move || spin(&other)).join().unwrap();
        let after = clocks.nanos();
        if !cpu::TOLD {
            assert_eq!((before, after), (None, None), "not known");
            return;
        }
        let held = clocks.clocked();
        let live = clocks.nanos();
        drop(held);
        let ended = clocks.nanos();
        assert!(before == Some(0) && after.unwrap() > 0, "{before:?} {after:?}");
        assert!(after <= live && live <= ended, "{after:?} {live:?} {ended:?}");
    }

    /// A clock a test registers. It names each thread that asks by the
    /// next id, if it names any, and reads the time the test gives each.
    #[derive(Debug, Default)]
    struct Given {
        names: bool,
        times: Mutex<Vec<u64>>,
    }

    impl ThreadClock for Given {
        fn this_thread(&self) -> Option<u64> {
            let mut times = self.times.lock().unwrap();
            times.push(100);
            self.names.then(|| u64::try_from(times.len().saturating_sub(1)).unwrap())
        }

        fn nanos(&self, id: u64) -> Option<u64> {
            self.times.lock().unwrap().get(usize::try_from(id).unwrap()).copied()
        }
    }

    /// Verifies: [EXTENSION] RULES.md D3709, D3570. A thread clocked once a
    /// clock is registered is read of it, from what it read as the thread
    /// began, while it runs and as it ends, and the database's time is told
    /// on any system. A thread clocked before keeps the file it read, and
    /// a clock that names no thread leaves each to its file, as with none
    /// registered.
    #[test]
    fn a_clock_registered_reads_the_threads_clocked_after() {
        let clocks = Arc::new(Clocks::default());
        let before = if cpu::TOLD { clocks.clocked() } else { None };
        let given = Arc::new(Given { names: true, ..Given::default() });
        let registered: Arc<dyn ThreadClock> = Arc::clone(&given);
        clocks.use_clock(registered);
        let first = clocks.clocked();
        assert!(first.is_some(), "named by the clock registered");
        given.times.lock().unwrap()[0] = 350;
        let live = clocks.nanos().unwrap();
        assert!(live >= 250, "{live}: 250 of the clock, and the file's if one");
        given.times.lock().unwrap()[0] = 400;
        drop(first);
        let ended = clocks.nanos().unwrap();
        assert!(ended >= 300 && ended >= live, "{ended} after {live}");
        drop(before);
        assert_eq!(before_kept(&clocks), 0, "the thread clocked before ended too");
        let unnamed = Arc::new(Clocks::default());
        unnamed.use_clock(Arc::new(Given::default()));
        let fallen = unnamed.clocked();
        assert_eq!(fallen.is_some(), cpu::TOLD, "its file, where the system tells one");
        drop(fallen);
        assert_eq!(unnamed.nanos().is_some(), cpu::TOLD);
    }

    /// The threads `clocks` keeps live.
    fn before_kept(clocks: &Clocks) -> usize {
        lock_builtin(&clocks.0).live.len()
    }
}
