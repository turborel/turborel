//! \[EXTENSION\] A hand-off ended after its cutover was cut short, as by a
//! crash (RULES.md D3789). The source's bounds still name the keys it
//! handed and its peer. If the peer's bounds hold them, it took them, and
//! the source forgets them, naming its peer next to it. A range next to
//! them not yet told names its old neighbour, which answers away toward
//! the new. Else the source's rows of them tell whether the hand-off's
//! transaction committed. Rows left mean it rolled back, so the source
//! takes the keys back as they were. None left mean it committed, so the
//! peer is given the keys as the plan says, and the ranges next to them
//! are told.

use super::control::Control;
use super::{ends, plan, refused, relink};
use crate::db::Database;
use crate::error::Result;
use crate::span::bounds::State as RangeState;
use crate::span::{Bounds, Interval, Ranger};

impl Database {
    /// The range's bounds once the hand-off they still name, if any, is
    /// ended, so a statement or another range reads them as they stand. A
    /// hand-off running here is none cut short, so its bounds are read as
    /// they are.
    ///
    /// # Errors
    ///
    /// As `resume_handing`.
    pub(super) fn resumed_bounds(&self) -> Result<Option<Bounds>> {
        let st = self.snapshot()?;
        let ranging = st.jobs.ranging();
        if let (Some(ranger), Ok(_idle)) = (ranging.get(), ranging.handing().try_lock()) {
            self.resume_handing(&*ranger)?;
        }
        Ok(self.span_bounds())
    }

    /// Ends the hand-off this range's bounds still name, if they name one.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if the peer's writer cannot be reached; a read's; the
    /// log's, as the bounds are logged.
    pub(super) fn resume_handing(&self, ranger: &dyn Ranger) -> Result<()> {
        let Some(own) = self.span_bounds() else { return Ok(()) };
        let Some(keys) = own.handing.clone() else { return Ok(()) };
        let st = self.snapshot()?;
        let was = before(&own, &keys)?;
        let control = Control::open(ranger, own.peer, st.types.clone())?;
        let theirs = control.bounds()?;
        if theirs.as_ref().is_some_and(|t| t.state == RangeState::Serving && t.keys.contains(&keys)) {
            return self.set_span_bounds(after(&own, &keys));
        }
        let at = ends(&was, &keys, own.peer)?;
        let made = theirs.as_ref().is_none_or(|t| t.state == RangeState::Incoming && t.peer == own.range);
        let planned = plan(&was, &keys, (own.peer, theirs.as_ref().filter(|_| !made)), at)?;
        if self.mover(&st)?.holds_handed(&keys)? {
            return self.set_span_bounds(was);
        }
        control.set(planned.target)?;
        self.set_span_bounds(planned.after)?;
        relink(ranger, &st.types, &planned.relinks)
    }
}

/// The bounds of `own`'s range before it began to hand `keys` off: its
/// keys and the keys handed as one, served, still naming its peer, so a
/// definition still reaches a range made new for them (RULES.md D4242).
fn before(own: &Bounds, keys: &Interval) -> Result<Bounds> {
    let whole = if own.state == RangeState::Merging {
        keys.clone()
    } else if own.keys.high.as_deref() == Some(keys.low.as_slice()) {
        Interval { low: own.keys.low.clone(), high: keys.high.clone() }
    } else if keys.high.as_deref() == Some(own.keys.low.as_slice()) {
        Interval { low: keys.low.clone(), high: own.keys.high.clone() }
    } else {
        return Err(refused("the keys a range hands off lie next to those it keeps"));
    };
    Ok(Bounds { peer: own.peer, ..Bounds::serving(own.range, whole, (own.below, own.above)) })
}

/// The bounds of `own`'s range once its peer took `keys`, which it
/// handed: forwarded to its peer if they were all it held, else serving
/// with no peer, naming its peer next to the end they were at.
fn after(own: &Bounds, keys: &Interval) -> Bounds {
    let done = Bounds { handing: None, ..own.clone() };
    if own.state == RangeState::Merging {
        Bounds { state: RangeState::Forwarded, ..done }
    } else if own.keys.high.as_deref() == Some(keys.low.as_slice()) {
        Bounds { above: own.peer, peer: 0, ..done }
    } else {
        Bounds { below: own.peer, peer: 0, ..done }
    }
}
