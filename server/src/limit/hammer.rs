//! Tests of the limit's count taken and given back with no lock (RULES.md
//! D4001): many threads at once, a give back as a waiter makes ready, and
//! a waiter dropped as it is woken, and those resuming let in first.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::task::{Context, Poll, Wake, Waker};

use super::Limit;

/// The threads that take and give back at once.
const THREADS: usize = 8;
/// The rounds each thread takes and gives back.
const ROUNDS: usize = 20_000;

/// Whether a waiter was woken.
#[derive(Default)]
struct Woken(AtomicBool);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl Woken {
    /// Whether it was woken since last asked.
    fn taken(&self) -> bool {
        self.0.swap(false, Ordering::SeqCst)
    }
}

/// A waker that notes its wake in `woken`.
fn waker(woken: &Arc<Woken>) -> Waker {
    Waker::from(Arc::clone(woken))
}

/// One thread's rounds of taking one of `limit` at `most`, resuming if
/// `resumes` else afresh, and giving it back, noting how many hold one at
/// once in `inside` and the most that did in `peak`.
fn rounds(limit: &Arc<Limit>, most: usize, resumes: bool, (inside, peak): (&AtomicUsize, &AtomicUsize)) {
    let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
    for _ in 0..ROUNDS {
        let held = if resumes {
            runtime.block_on(limit.resume(|| most))
        } else {
            limit.try_take(most).unwrap_or_else(|| runtime.block_on(limit.take(|| most)))
        };
        let now = inside.fetch_add(1, Ordering::SeqCst).saturating_add(1);
        peak.fetch_max(now, Ordering::SeqCst);
        inside.fetch_sub(1, Ordering::SeqCst);
        drop(held);
    }
}

/// Verifies: [DESIGN] RULES.md D4001. Threads taking and giving back at
/// once, afresh and resuming, each waiting when none is free, never hold
/// more than the limit, and every one finishes, so no wake is lost: a give back that finds no
/// waiter counted leaves the count for the waiter to read, and one that
/// finds a waiter wakes it. Once all are done none is held and none waits.
#[test]
fn many_threads_never_hold_more_than_the_limit_and_none_is_left_waiting() {
    for most in [1_usize, 3] {
        let limit = Arc::new(Limit::default());
        let inside = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        std::thread::scope(|scope| {
            for thread in 0..THREADS {
                let (limit, inside, peak) = (Arc::clone(&limit), Arc::clone(&inside), Arc::clone(&peak));
                // Half the threads take afresh, half resume.
                let resumes = thread % 2 == 1;
                scope.spawn(move || rounds(&limit, most, resumes, (&inside, &peak)));
            }
        });
        assert!(peak.load(Ordering::SeqCst) <= most, "never past the limit");
        assert_eq!(limit.held(), 0, "all given back");
        assert!(!limit.wanted(), "none waits");
    }
}

/// Verifies: [DESIGN] RULES.md D4001. A give back after a waiter has made
/// ready and found none free wakes it, and its next poll takes the one
/// given back. A give back before it first polls is read as it polls.
/// MC/DC of the wake on a give back is one waiting (woken) against none
/// (no wake, the count read).
#[test]
fn a_give_back_as_a_waiter_makes_ready_is_not_lost() {
    let limit = Arc::new(Limit::default());
    let woken = Arc::new(Woken::default());
    let waker = waker(&woken);
    let mut cx = Context::from_waker(&waker);
    let first = limit.try_take(1).unwrap();
    let mut waiter = pin!(limit.take(|| 1));
    assert!(waiter.as_mut().poll(&mut cx).is_pending(), "none free");
    assert!(limit.wanted());
    drop(first);
    assert!(woken.taken(), "the give back woke it");
    let Poll::Ready(held) = waiter.as_mut().poll(&mut cx) else { panic!("not taken") };
    assert!(!limit.wanted(), "counted waiting no more");
    // Given back with none waiting: no wake, and a waiter made later reads
    // the count.
    drop(held);
    assert!(!woken.taken(), "none to wake");
    let mut later = pin!(limit.take(|| 1));
    let Poll::Ready(_held) = later.as_mut().poll(&mut cx) else { panic!("the count not read") };
    assert_eq!(limit.held(), 1);
}

/// Verifies: [DESIGN] RULES.md D4001. A waiter dropped as it is woken
/// passes the wake to the next, which takes the one given back, and is
/// counted waiting no more. A take that leaves room wakes the next while
/// one waits, so a limit raised lets in as many as it allows. MC/DC of the
/// wake on a take is room left with another waiting (woken) against no
/// room (not woken).
#[test]
fn a_waiter_dropped_as_it_is_woken_passes_the_wake_on() {
    let limit = Arc::new(Limit::default());
    let (first_woken, second_woken) = (Arc::new(Woken::default()), Arc::new(Woken::default()));
    let (first_waker, second_waker) = (waker(&first_woken), waker(&second_woken));
    let held = limit.try_take(1).unwrap();
    let mut first = Box::pin(limit.take(|| 1));
    let mut second = Box::pin(limit.take(|| 1));
    assert!(first.as_mut().poll(&mut Context::from_waker(&first_waker)).is_pending());
    assert!(second.as_mut().poll(&mut Context::from_waker(&second_waker)).is_pending());
    drop(held);
    assert!(first_woken.taken(), "the first waiter woken");
    assert!(!second_woken.taken(), "one given back wakes one");
    drop(first);
    assert!(second_woken.taken(), "its wake passed on");
    let Poll::Ready(taken) = second.as_mut().poll(&mut Context::from_waker(&second_waker)) else { panic!("not taken") };
    assert!(!limit.wanted(), "the dropped waiter counted no more");
    drop(taken);

    // Room left: two wait at a limit of one, the limit is raised to three,
    // and the first one in wakes the second.
    let raised = Arc::new(AtomicUsize::new(1));
    let full = limit.try_take(1).unwrap();
    let most = || raised.load(Ordering::SeqCst);
    let mut raised_first = Box::pin(limit.take(most));
    let mut raised_second = Box::pin(limit.take(most));
    assert!(raised_first.as_mut().poll(&mut Context::from_waker(&first_waker)).is_pending());
    assert!(raised_second.as_mut().poll(&mut Context::from_waker(&second_waker)).is_pending());
    raised.store(3, Ordering::SeqCst);
    drop(full);
    let Poll::Ready(_one) = raised_first.as_mut().poll(&mut Context::from_waker(&first_waker)) else { panic!("not let in") };
    assert!(second_woken.taken(), "room left wakes the next");
    let Poll::Ready(_two) = raised_second.as_mut().poll(&mut Context::from_waker(&second_waker)) else { panic!("not let in") };
    // No room left: one more waits at a limit of two, and is not woken by
    // a take that fills it.
    let third_woken = Arc::new(Woken::default());
    let mut third = Box::pin(limit.take(|| 2));
    assert!(third.as_mut().poll(&mut Context::from_waker(&waker(&third_woken))).is_pending());
    assert!(limit.try_take(2).is_none(), "two held already");
    assert!(!third_woken.taken(), "no room, no wake");
}

/// Verifies: [DESIGN] RULES.md D4001. One given back goes to one resuming
/// before a fresh taker that waited longer, and a fresh take is refused
/// while one resumes, even with room. The last resuming to leave, here
/// dropped as it waits, wakes a fresh taker, which takes. MC/DC of a fresh
/// take is one resuming (refused) against none (taken), and of the wake on
/// a give back one resuming (it woken) against none (the fresh woken).
#[test]
fn one_resuming_is_let_in_ahead_of_fresh_takers() {
    let limit = Arc::new(Limit::default());
    let (fresh_woken, resumed_woken) = (Arc::new(Woken::default()), Arc::new(Woken::default()));
    let (fresh_waker, resumed_waker) = (waker(&fresh_woken), waker(&resumed_woken));
    let held = limit.try_take(1).unwrap();
    let mut fresh = Box::pin(limit.take(|| 1));
    assert!(fresh.as_mut().poll(&mut Context::from_waker(&fresh_waker)).is_pending(), "the fresh one waits first");
    let mut resumed = Box::pin(limit.resume(|| 1));
    assert!(resumed.as_mut().poll(&mut Context::from_waker(&resumed_waker)).is_pending());
    assert!(limit.try_take(2).is_none(), "room, but one resumes");
    drop(held);
    assert!(resumed_woken.taken(), "the one resuming woken");
    assert!(!fresh_woken.taken(), "the fresh one not");
    let Poll::Ready(first) = resumed.as_mut().poll(&mut Context::from_waker(&resumed_waker)) else { panic!("not let in") };
    drop(first);
    assert!(fresh_woken.taken(), "none resumes: the fresh one woken");
    let Poll::Ready(second) = fresh.as_mut().poll(&mut Context::from_waker(&fresh_waker)) else { panic!("not let in") };

    // Room for a fresh taker, refused only while one resumes, which then
    // gives its wait up.
    let mut resumed_again = Box::pin(limit.resume(|| 1));
    assert!(resumed_again.as_mut().poll(&mut Context::from_waker(&resumed_waker)).is_pending(), "one held of one");
    let mut fresh_again = Box::pin(limit.take(|| 3));
    assert!(fresh_again.as_mut().poll(&mut Context::from_waker(&fresh_waker)).is_pending(), "refused while one resumes");
    drop(resumed_again);
    assert!(fresh_woken.taken(), "the last resuming to leave woke it");
    let Poll::Ready(_third) = fresh_again.as_mut().poll(&mut Context::from_waker(&fresh_waker)) else { panic!("not let in") };
    assert_eq!(limit.held(), 2);
    assert!(!limit.wanted());
    drop(second);
}

/// The requests under way that resume in the test of the bound on a fresh
/// taker's wait.
const UNDER_WAY: usize = 3;

/// Verifies: [DESIGN] RULES.md D4001. Those resuming never starve a fresh
/// taker. Each is a request under way, admitted fresh before, so while a
/// fresh taker waits no new one comes, and it is let in once those under
/// way are let in, within as many give backs as there are of them.
#[test]
fn a_fresh_taker_is_let_in_once_those_under_way_have_resumed() {
    let limit = Arc::new(Limit::default());
    let fresh_woken = Arc::new(Woken::default());
    let fresh_waker = waker(&fresh_woken);
    let mut held = limit.try_take(1).unwrap();
    let mut fresh = Box::pin(limit.take(|| 1));
    assert!(fresh.as_mut().poll(&mut Context::from_waker(&fresh_waker)).is_pending());
    let woken: Vec<Arc<Woken>> = (0..UNDER_WAY).map(|_| Arc::new(Woken::default())).collect();
    let mut resuming: Vec<_> = woken
        .iter()
        .map(|w| {
            let mut one = Box::pin(limit.resume(|| 1));
            assert!(one.as_mut().poll(&mut Context::from_waker(&waker(w))).is_pending());
            one
        })
        .collect();
    for (one, w) in resuming.iter_mut().zip(&woken) {
        drop(held);
        assert!(!fresh_woken.taken(), "one resuming goes first");
        assert!(w.taken());
        let Poll::Ready(next) = one.as_mut().poll(&mut Context::from_waker(&waker(w))) else { panic!("not let in") };
        held = next;
    }
    drop(held);
    assert!(fresh_woken.taken(), "let in after as many give backs as were under way");
    assert!(fresh.as_mut().poll(&mut Context::from_waker(&fresh_waker)).is_ready());
}
