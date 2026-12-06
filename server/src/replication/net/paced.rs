//! \[DESIGN\] How long the steps of making a link and its silence may run,
//! from the round trips measured to its member (RULES.md D4060), and
//! whether the link is slow for the ticks (RULES.md D4061).
//!
//! A step of making a link, its TCP connection, its TLS handshake or the
//! answer to its offer, had three ticks however far its member was, and a
//! link was dropped after `SILENT_TICKS` of silence. A group whose round
//! trips outlast those ticks never kept a link up, and took no transaction.
//! So each member's round trips are smoothed as TCP smooths its own, by
//! Jacobson and Karels' estimator (RFC 6298, section 2). A step is given
//! twice the retransmission timeout that gives, as a TLS 1.2 handshake
//! takes two round trips, and never less than the three ticks. A step that
//! runs out doubles the next attempt's time, as TCP backs its timer off
//! (RFC 6298, section 5.5), so a link whose first handshake outlasts the
//! ticks is still made. The silence a link may keep grows as a step's
//! does, since a frame TCP lost reaches the other end a retransmission
//! timeout late. Both stop at a view timeout, at least twice the lease, so
//! every round trip short enough for a quorum to confirm a lease is given
//! its time, and none longer serves anyway.
//!
//! None of these bounds feeds the lease, which stays in ticks
//! (RULES.md D1417). They decide only how long a link is waited for, and a
//! frame a link loses is one the consensus may lose.

use std::time::Duration;

use turborel_replication::SILENT_TICKS;
use turborel_replication::vr::VIEW_TIMEOUT_TICKS;

/// \[DESIGN\] A new round trip's weight in the smoothed one, as a shift,
/// 1/8 (RFC 6298, alpha).
const SMOOTHING_SHIFT: u32 = 3;
/// \[DESIGN\] A new difference's weight in the variation, as a shift, 1/4
/// (RFC 6298, beta).
const VARYING_SHIFT: u32 = 2;
/// \[DESIGN\] The variations a retransmission timeout allows past the
/// smoothed round trip (RFC 6298, K).
const VARIATIONS: u64 = 4;
/// \[DESIGN\] The round trips a step of making a link is given, as a TLS
/// 1.2 handshake's client finishes after two.
const STEP_ROUND_TRIPS: u64 = 2;
/// \[DESIGN\] The most doublings counted, past which the view timeout
/// holds the time anyway.
const MOST_DOUBLINGS: u32 = 16;

/// \[DESIGN\] What a link is slow by, for its ticks (RULES.md D4061).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::replication) enum Slow {
    /// Its offer was answered after this round trip.
    RoundTrip(Duration),
    /// It was made after a handshake this long.
    Handshake(Duration),
    /// An attempt to make it ran out after this long, unfinished.
    Unfinished(Duration),
}

impl Slow {
    /// What was measured, as an event names it.
    pub(in crate::replication) fn measured(self) -> &'static str {
        match self {
            Slow::RoundTrip(_) => "round trip",
            Slow::Handshake(_) => "handshake",
            Slow::Unfinished(_) => "unfinished handshake",
        }
    }

    /// The time measured.
    pub(in crate::replication) fn took(self) -> Duration {
        match self {
            Slow::RoundTrip(took) | Slow::Handshake(took) | Slow::Unfinished(took) => took,
        }
    }
}

/// What is measured of the links to one member.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::replication) struct Pace {
    /// The smoothed round trip and its variation, in microseconds, once a
    /// round trip was measured.
    smoothed: Option<(u64, u64)>,
    /// The last round trip measured.
    round_trip: Option<Duration>,
    /// The last handshake's time, of the last link made.
    handshake: Option<Duration>,
    /// The attempts in a row whose time ran out.
    ran_out: u32,
    /// How long the last attempt ran before it ran out, until one is made.
    unfinished: Option<Duration>,
    /// What the link was last told slow by, so each is told once.
    told: Option<&'static str>,
}

impl Pace {
    /// A link made after `handshake`, its offer answered after
    /// `round_trip` if it was. It gives what to tell, the link slow for
    /// `floor`, the time three ticks give a step, and not told so yet.
    pub(in crate::replication) fn made(&mut self, handshake: Duration, round_trip: Option<Duration>, floor: Duration) -> Option<Slow> {
        if let Some(sample) = round_trip {
            self.sampled(sample);
        }
        self.handshake = Some(handshake);
        self.ran_out = 0;
        self.unfinished = None;
        self.tell(floor)
    }

    /// An attempt ran out after `after`, unfinished. It gives what to tell,
    /// as `made` does.
    pub(in crate::replication) fn ran_out(&mut self, after: Duration, floor: Duration) -> Option<Slow> {
        self.ran_out = self.ran_out.saturating_add(1);
        self.unfinished = Some(after);
        self.tell(floor)
    }

    /// The smoothed round trip, once one was measured.
    pub(in crate::replication) fn round_trip(&self) -> Option<Duration> {
        self.smoothed.map(|(smoothed, _)| Duration::from_micros(smoothed))
    }

    /// \[DESIGN\] The time a step of the next attempt has, of ticks of
    /// `tick` that give a step `floor` (RULES.md D4060). It is twice the
    /// retransmission timeout, doubled for each attempt in a row that ran
    /// out, at least `floor` and at most a view timeout, or `floor` if
    /// that is longer.
    pub(in crate::replication) fn step(&self, floor: Duration, tick: Duration) -> Duration {
        let timeout = Duration::from_micros(self.timeout().saturating_mul(STEP_ROUND_TRIPS));
        let doubled = timeout.max(floor).saturating_mul(1_u32.checked_shl(self.ran_out.min(MOST_DOUBLINGS)).unwrap_or(u32::MAX));
        doubled.min(view_timeout(tick)).max(floor)
    }

    /// \[DESIGN\] The ticks of `tick` a link may hear nothing for (RULES.md
    /// D1621, D4060). It is `SILENT_TICKS`, or a tick more than twice the
    /// retransmission timeout if that is longer, at most a view timeout.
    pub(in crate::replication) fn silence(&self, tick: Duration) -> u64 {
        let tick_micros = u64::try_from(tick.as_micros()).unwrap_or(u64::MAX).max(1);
        let late = self.timeout().saturating_mul(STEP_ROUND_TRIPS).div_ceil(tick_micros).saturating_add(1);
        late.min(VIEW_TIMEOUT_TICKS).max(SILENT_TICKS)
    }

    /// \[DESIGN\] What the link is slow by now, if it is, for `floor`
    /// (RULES.md D4061). A link is slow once an attempt ran out unfinished,
    /// or once its round trip or handshake took past half of `floor`.
    pub(in crate::replication) fn slow(&self, floor: Duration) -> Option<Slow> {
        let near = |took: &Duration| *took > floor.checked_div(2).unwrap_or_default();
        if let Some(after) = self.unfinished {
            return Some(Slow::Unfinished(after));
        }
        if let Some(round_trip) = self.round_trip.filter(near) {
            return Some(Slow::RoundTrip(round_trip));
        }
        self.handshake.filter(near).map(Slow::Handshake)
    }

    /// What the link is slow by for `floor`, if not told so already. Once
    /// it is no longer slow it is told again the next time it is.
    fn tell(&mut self, floor: Duration) -> Option<Slow> {
        let slow = self.slow(floor);
        let measured = slow.map(Slow::measured);
        if measured == self.told {
            return None;
        }
        self.told = measured;
        slow
    }

    /// \[DESIGN\] A round trip of `sample` taken into the smoothed one and
    /// its variation (RFC 6298, section 2.2 and 2.3).
    fn sampled(&mut self, sample: Duration) {
        self.round_trip = Some(sample);
        let r = u64::try_from(sample.as_micros()).unwrap_or(u64::MAX);
        self.smoothed = Some(match self.smoothed {
            None => (r, r.checked_div(2).unwrap_or_default()),
            Some((smoothed, variation)) => {
                let differs = smoothed.abs_diff(r);
                let variation = variation.saturating_sub(variation >> VARYING_SHIFT).saturating_add(differs >> VARYING_SHIFT);
                let smoothed = smoothed.saturating_sub(smoothed >> SMOOTHING_SHIFT).saturating_add(r >> SMOOTHING_SHIFT);
                (smoothed, variation)
            }
        });
    }

    /// The retransmission timeout, in microseconds, the smoothed round
    /// trip and `VARIATIONS` of its variation, or none before a round trip
    /// was measured (RFC 6298, section 2).
    fn timeout(&self) -> u64 {
        self.smoothed.map_or(0, |(smoothed, variation)| smoothed.saturating_add(variation.saturating_mul(VARIATIONS)))
    }
}

/// A view timeout of ticks of `tick`.
fn view_timeout(tick: Duration) -> Duration {
    tick.saturating_mul(u32::try_from(VIEW_TIMEOUT_TICKS).unwrap_or(u32::MAX))
}

#[cfg(test)]
mod tests;
