//! Tests of the node's stop, which keeps its reason and its tellers under
//! one lock (RULES.md D229).

use std::sync::{Arc, Mutex};

use super::{Stop, Told};

/// A teller, and the reasons it was told, in order.
fn teller() -> (Told, Arc<Mutex<Vec<String>>>) {
    let heard = Arc::new(Mutex::new(Vec::new()));
    let hearing = Arc::clone(&heard);
    (Arc::new(move |why: &str| hearing.lock().unwrap().push(why.to_owned())), heard)
}

/// Verifies: [DESIGN] RULES.md D229. A teller asked for after the stop is
/// told at once, with the stop's reason, and never again, not by a later
/// stop either.
#[test]
fn a_teller_after_the_stop_is_told_at_once() {
    let stop = Stop::new();
    stop.stop("HOSTED.TICK: ended");
    let (tell, heard) = teller();
    stop.on_stop(tell);
    assert_eq!(*heard.lock().unwrap(), ["HOSTED.TICK: ended"]);
    stop.stop("HOSTED.SYSTEM: ended");
    assert_eq!(*heard.lock().unwrap(), ["HOSTED.TICK: ended"]);
    assert_eq!(stop.stopped().as_deref(), Some("HOSTED.TICK: ended"));
}

/// Verifies: [DESIGN] RULES.md D229. A teller asked for before the stop is
/// not told until it trips, then told once, with the first reason alone.
#[test]
fn a_teller_before_the_stop_is_told_by_it_once() {
    let stop = Stop::new();
    let (tell, heard) = teller();
    stop.on_stop(tell);
    assert!(heard.lock().unwrap().is_empty());
    assert!(!stop.tripped());
    stop.stop("HOSTED.TICK: ended");
    stop.stop("HOSTED.SYSTEM: ended");
    assert_eq!(*heard.lock().unwrap(), ["HOSTED.TICK: ended"]);
    assert!(stop.tripped());
}

/// Verifies: [DESIGN] RULES.md D229. A teller may call back into the stop
/// as it is told, so none is told under the lock. One that reads the
/// reason, stops it again and asks for another teller is answered, and the
/// teller it asks for is told at once.
#[test]
fn a_teller_may_call_back_into_the_stop() {
    let stop = Stop::new();
    let (inner, heard) = teller();
    let calling = Arc::clone(&stop);
    let read = Arc::new(Mutex::new(None));
    let reading = Arc::clone(&read);
    stop.on_stop(Arc::new(move |_: &str| {
        *reading.lock().unwrap() = calling.stopped();
        calling.stop("again");
        calling.on_stop(Arc::clone(&inner));
    }));
    stop.stop("HOSTED.TICK: ended");
    assert_eq!(read.lock().unwrap().as_deref(), Some("HOSTED.TICK: ended"));
    assert_eq!(*heard.lock().unwrap(), ["HOSTED.TICK: ended"]);
    let (after, told) = teller();
    stop.on_stop(after);
    assert_eq!(*told.lock().unwrap(), ["HOSTED.TICK: ended"]);
}
