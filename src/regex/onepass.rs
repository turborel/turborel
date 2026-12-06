//! \[DESIGN\] (RULES.md D1444) A pattern anchored at the string's start,
//! of literals, optional literals, loops of a class that leave it at one
//! octet, and the rest of the string, of every character or of a class,
//! matched as a few steps over its octets.
//!
//! A program is run an instruction a step (`bounded.rs`, `pike.rs`), each
//! step dispatched on what the instruction is, and a fork pushes a way to
//! come back to. Of such a pattern most of that is known before the text
//! is. It is known where a literal must be, which octet ends a loop, and
//! that the rest of the string is taken whole. So it is compiled to steps
//! of its own, each read once of a text:
//!
//! - `Octets`: the octets of characters one after another, compared at
//!   once.
//! - `Maybe`: an optional group of characters, taken where they are next
//!   and the steps after it then match, else passed over with its group
//!   unset, as a matcher that goes back finds it, the way that takes it
//!   being preferred.
//! - `Run`: a greedy loop of a class that holds every character but some
//!   octets of ASCII, at most `STOPS` of them, crossed by a search for the
//!   first of those octets. What follows it must be a literal that begins
//!   with one of them, the string's end, or a rest that may take nothing,
//!   so the loop's longest way is its only one. A shorter one stops at a
//!   character of the class, which no literal such as that takes, and
//!   leaves such a rest more to take (`alone`). An octet that goes on a
//!   character past ASCII is none of ASCII's, so the search stops only
//!   where a character begins.
//! - `Rest`: the wildcard's greedy loop under the flag `s`, before the
//!   string's end, which takes every character to the end. \[DESIGN\]
//!   (RULES.md D4030) So does a greedy loop of any class before the
//!   string's `$`, the wildcard's without `s` among them, if no character
//!   from where it begins is one the class leaves out, found by the scan
//!   of D3651 (`compile/rest.rs`, `Stops`). Else no way through it
//!   matches, as each stops before that character, where `$` fails.
//! - `Save`: a group's bound, at the position.
//!
//! \[DESIGN\] (RULES.md D4033) The steps are walked in one loop, a step
//! and a position its state. An optional group taken keeps its step and
//! position as a way to come back to, at most `MAYBES` of them, and a
//! step that fails goes back to the last kept and passes over its group.
//! A literal's first eight octets are compared with a word of the text at
//! once (`Literal`).
//!
//! It is the one-pass matcher of RE2 (Cox, "Regular Expression Matching
//! in the Wild", 2010), whose next octet tells the one way on, and the
//! acceleration of a state that loops on all but a few octets by a
//! search for them (Wang et al., "Hyperscan", NSDI 2019). Which patterns
//! are so is decided once, of the tree read, as it is compiled. Any other
//! pattern is matched by the matchers of instructions. The flag `i`, `^`
//! and `$` of each line, and a text not read by its octets leave it to
//! those matchers too.

use super::class::{AFTER_SURROGATES, BEFORE_SURROGATES, CharSet, LAST, not_newline};
use super::compile::rest::Stops;
use super::flags::{Flag, Flags};
use super::parse::{Node, Quantity};
use super::text::Text;
use crate::error::Result;

/// \[DESIGN\] (RULES.md D1444, D3938) The most octets a loop's class may
/// leave out to be crossed by a search for them, the acceleration of
/// Hyperscan (Wang et al., NSDI 2019). One octet is found by the kernels'
/// search for bytes (`kernels/portable/find.rs`), and more by a compare of
/// each octet with each of them. Swept from one to six stops on a loop of
/// a few thousand octets, in runs ordered A B B A, the steps of one stop
/// ran as fast as the matchers, and those of two or more ran slower. So a
/// class leaving out more than one octet is the matchers'.
const STOPS: usize = 1;

/// \[DESIGN\] (RULES.md D1444, D3938) The most optional groups of a
/// pattern, so a text is tried at most 2^2 ways. Swept on patterns of one
/// to nine optional groups of literals, in runs ordered A B B A, a text
/// that matches ran about as fast by the steps as by the matchers up to
/// three groups and faster past them. One that takes every group and then
/// fails, the worst, is tried twice as many ways for each group more, so
/// the steps fell behind the matchers from two groups on and further at
/// each group past. Two keep that worst within a few times the
/// matchers'.
const MAYBES: usize = 2;

/// One step (see the module).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    /// `^` of the string.
    Start,
    /// `$` of the string.
    End,
    /// These octets.
    Octets(Literal),
    /// These steps, `Octets` and `Save` alone, or none.
    Maybe(Vec<Step>),
    /// A loop of every character but these octets, at least one if
    /// `least`.
    Run { stops: Vec<u8>, least: bool },
    /// Every character to the string's end, at least one if `least`. Of a
    /// loop that stops at some (RULES.md D4030), `stops` holds them, and
    /// none may lie between.
    Rest { stops: Option<Stops>, least: bool },
    /// The position kept in this slot.
    Save(usize),
}

/// The octets of a literal, and its first eight or fewer as a word to
/// compare at once (`taken`), with a mask of the octets they fill.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Literal {
    /// Its octets.
    octets: Vec<u8>,
    /// Its first octets, up to `WORD`, as a word read in order of octets,
    /// the rest 0.
    head: u64,
    /// Each octet of `head` its literal fills all ones, the rest 0.
    mask: u64,
}

impl Literal {
    /// The literal of `octets`.
    fn of(octets: Vec<u8>) -> Literal {
        let (mut head, mut mask) = ([0_u8; WORD], [0_u8; WORD]);
        for ((h, m), &octet) in head.iter_mut().zip(mask.iter_mut()).zip(&octets) {
            (*h, *m) = (octet, u8::MAX);
        }
        Literal { head: u64::from_le_bytes(head), mask: u64::from_le_bytes(mask), octets }
    }
}

/// The octets of a word compared at once.
const WORD: usize = 8;

/// A pattern compiled to steps (see the module).
#[derive(Debug, Clone)]
pub(super) struct OnePass {
    steps: Vec<Step>,
}

impl OnePass {
    /// The steps of `node`, read under `flags`, if it is such a pattern.
    /// Its newline is a line feed alone if `line_feeds`, as XQuery 1.0's
    /// is.
    pub(super) fn of(node: &Node, flags: Flags, line_feeds: bool) -> Option<OnePass> {
        if flags.has(Flag::Caseless) || flags.has(Flag::MultiLine) {
            return None;
        }
        let wild = match (flags.has(Flag::DotAll), line_feeds) {
            (true, _) => Wild::Every,
            (false, true) => Wild::Of(CharSet::single('\n').complement()),
            (false, false) => Wild::Of(not_newline()),
        };
        let mut steps = vec![Step::Save(0)];
        put(node, &wild, &mut steps)?;
        steps.push(Step::Save(1));
        let start = steps.iter().position(|step| !matches!(step, Step::Save(_)));
        let anchored = start.and_then(|at| steps.get(at)) == Some(&Step::Start);
        let starts = steps.iter().filter(|step| **step == Step::Start).count();
        let maybes = steps.iter().filter(|step| matches!(step, Step::Maybe(_))).count();
        let ends = (0..steps.len()).all(|at| alone(&steps, at));
        (anchored && starts == 1 && maybes <= MAYBES && ends).then_some(OnePass { steps })
    }

    /// Of `text`, read by its octets `octets`, whether a match begins at
    /// `from`, the only place one may, its slots set in `slots`, those of
    /// groups it does not take none.
    ///
    /// # Errors
    ///
    /// As reading `text` fails.
    pub(super) fn search<T: Text + ?Sized>(&self, (text, octets): (&T, &[u8]), from: usize, slots: &mut [Option<usize>]) -> Result<bool> {
        slots.fill(None);
        Ok(from == 0 && self.walk(&Read { text, octets }, slots)?)
    }

    /// \[DESIGN\] (RULES.md D1444, D4033) Whether the steps match `read`
    /// from its start. They are walked in one loop, each step once a way.
    /// An optional group is taken where its octets are next, and the step
    /// and position kept, so a later step that fails goes back to the last
    /// group taken and passes over it, its bounds unset. That is a way of
    /// the matcher that goes back, kept as state of the walk rather than
    /// as a call, and at most `MAYBES` are kept at once.
    fn walk<T: Text + ?Sized>(&self, read: &Read<'_, T>, slots: &mut [Option<usize>]) -> Result<bool> {
        let mut ways = Ways { kept: [(0, 0); MAYBES], count: 0 };
        let (mut n, mut at) = (0_usize, 0_usize);
        loop {
            let Some(step) = self.steps.get(n) else { return Ok(true) };
            if held(step, (read, &mut at), (n, &mut ways), slots)? {
                n = n.saturating_add(1);
                continue;
            }
            let Some((maybe, before)) = ways.back() else { return Ok(false) };
            if let Some(Step::Maybe(steps)) = self.steps.get(maybe) {
                unset(steps, slots);
            }
            (n, at) = (maybe.saturating_add(1), before);
        }
    }
}

/// Whether `step`, the `n`th, holds of `read` at `at`, which it moves past
/// what it takes. An optional group taken is kept in `ways`.
fn held<T: Text + ?Sized>(
    step: &Step,
    (read, at): (&Read<'_, T>, &mut usize),
    (n, ways): (usize, &mut Ways),
    slots: &mut [Option<usize>],
) -> Result<bool> {
    let text = read.octets;
    Ok(match step {
        Step::Start => *at == 0,
        Step::End => *at == text.len(),
        Step::Octets(literal) => taken(literal, text, *at).map(|after| *at = after).is_some(),
        Step::Maybe(steps) => {
            match took(steps, text, *at, slots) {
                Some(after) => {
                    ways.keep(n, *at);
                    *at = after;
                }
                None => unset(steps, slots),
            }
            true
        }
        Step::Run { stops, least } => {
            let end = run(stops, text.get(*at..).unwrap_or_default()).map_or(text.len(), |past| at.saturating_add(past));
            let fits = !(*least && end == *at);
            *at = end;
            fits
        }
        Step::Rest { stops, least } => {
            let fits = rests(read, *at, (stops.as_ref(), *least))?;
            *at = text.len();
            fits
        }
        Step::Save(slot) => {
            set(slots, *slot, Some(*at));
            true
        }
    })
}

/// \[DESIGN\] (RULES.md D4033) The ways a walk may come back to, each an
/// optional group taken, as its step and the position before it, the
/// last kept last. A pattern has at most `MAYBES` such groups.
struct Ways {
    kept: [(usize, usize); MAYBES],
    count: usize,
}

impl Ways {
    /// Keeps the way of the group at step `n`, taken at `at`.
    fn keep(&mut self, n: usize, at: usize) {
        if let Some(way) = self.kept.get_mut(self.count) {
            *way = (n, at);
            self.count = self.count.saturating_add(1);
        }
    }

    /// The last way kept, no longer kept, if one is.
    fn back(&mut self) -> Option<(usize, usize)> {
        self.count = self.count.checked_sub(1)?;
        self.kept.get(self.count).copied()
    }
}

/// Where the optional `steps` end in `text` if they are taken at `at`,
/// the bounds they keep set in `slots`.
fn took(steps: &[Step], text: &[u8], at: usize, slots: &mut [Option<usize>]) -> Option<usize> {
    let mut after = at;
    for step in steps {
        after = match step {
            Step::Octets(literal) => taken(literal, text, after)?,
            Step::Save(slot) => {
                set(slots, *slot, Some(after));
                after
            }
            Step::Start | Step::End | Step::Maybe(_) | Step::Run { .. } | Step::Rest { .. } => return None,
        };
    }
    Some(after)
}

/// Unsets the bounds the optional `steps` keep in `slots`.
fn unset(steps: &[Step], slots: &mut [Option<usize>]) {
    for step in steps {
        if let Step::Save(slot) = step {
            set(slots, *slot, None);
        }
    }
}

/// A text matched, and its octets.
struct Read<'a, T: Text + ?Sized> {
    text: &'a T,
    octets: &'a [u8],
}

/// What the wildcard matches, of the flags a pattern is read under.
enum Wild {
    /// Every character, under the flag `s`.
    Every,
    /// A character of the set, without it.
    Of(CharSet),
}

/// \[DESIGN\] (RULES.md D4030) Whether the loop of a `Rest` step, which
/// stops at `stops` if it stops at some and takes at least one character
/// if `least`, takes the rest of `read` from `at` to its end. It does if
/// there is a character from `at` and none of them is one it stops at.
fn rests<T: Text + ?Sized>(read: &Read<'_, T>, at: usize, (stops, least): (Option<&Stops>, bool)) -> Result<bool> {
    let end = read.octets.len();
    if least && at >= end {
        return Ok(false);
    }
    let Some(stops) = stops else { return Ok(true) };
    Ok(!stops.met(read.text, at, end)?)
}

/// Sets slot `slot` of `slots` to `at`.
fn set(slots: &mut [Option<usize>], slot: usize, at: Option<usize>) {
    if let Some(kept) = slots.get_mut(slot) {
        *kept = at;
    }
}

/// \[DESIGN\] (RULES.md D4033) Where `literal` ends in `text` if it is
/// there at `at`. Its first octets, up to a word of eight, are compared at
/// once with a word of the text where the text holds one, and any past
/// them then one by one, so a short literal costs no call.
fn taken(literal: &Literal, text: &[u8], at: usize) -> Option<usize> {
    let end = at.checked_add(literal.octets.len())?;
    if let Some(word) = text.get(at..).and_then(<[u8]>::first_chunk::<WORD>) {
        if u64::from_le_bytes(*word) & literal.mask != literal.head {
            return None;
        }
        if literal.octets.len() <= WORD {
            return Some(end);
        }
    }
    (text.get(at..end)? == literal.octets.as_slice()).then_some(end)
}

/// Where in `text` the first of `stops` is.
fn run(stops: &[u8], text: &[u8]) -> Option<usize> {
    match stops {
        [one] => crate::kernels::portable::find::find_bytes(text, std::slice::from_ref(one)),
        _ => text.iter().position(|octet| stops.contains(octet)),
    }
}

/// Puts the steps of `node` after `steps`, `wild` what the wildcard
/// matches. None if it is not of such a pattern.
fn put(node: &Node, wild: &Wild, steps: &mut Vec<Step>) -> Option<()> {
    match node {
        Node::Empty => {}
        Node::Set(set) => octets(literal(set)?, steps),
        Node::Start => steps.push(Step::Start),
        Node::End => steps.push(Step::End),
        Node::Group(inner, group) => {
            let slot = group.map(|g| g.saturating_mul(2));
            slot.inspect(|&slot| steps.push(Step::Save(slot)));
            put(inner, wild, steps)?;
            slot.inspect(|&slot| steps.push(Step::Save(slot.saturating_add(1))));
        }
        Node::Concat(nodes) => nodes.iter().try_for_each(|piece| put(piece, wild, steps))?,
        Node::Repeat(atom, quantity) => steps.push(repeat(atom, *quantity, wild)?),
        Node::Dot | Node::Space | Node::Alt(_) | Node::BackRef(_) => return None,
    }
    Some(())
}

/// The step of `atom` repeated as `quantity` says, if it is one. A loop
/// of a class that leaves out more than `STOPS` octets of ASCII, or any
/// character past it, is a `Rest`, which only the string's end may follow
/// (`alone`).
fn repeat(atom: &Node, quantity: Quantity, wild: &Wild) -> Option<Step> {
    let Quantity { min, max, greedy } = quantity;
    if !greedy {
        return None;
    }
    let least = min == 1;
    match (atom, min, max) {
        (Node::Dot, 0 | 1, None) => Some(match wild {
            Wild::Every => Step::Rest { stops: None, least },
            Wild::Of(set) => Step::Rest { stops: Some(Stops::of(set)), least },
        }),
        (Node::Set(set), 0 | 1, None) => Some(match stops(set) {
            Some(stops) => Step::Run { stops, least },
            None => Step::Rest { stops: Some(Stops::of(set)), least },
        }),
        (_, 0, Some(1)) => {
            let mut steps = Vec::new();
            put(atom, wild, &mut steps)?;
            let literal = steps.iter().all(|step| matches!(step, Step::Octets(_) | Step::Save(_)));
            let some = steps.iter().any(|step| matches!(step, Step::Octets(_)));
            (literal && some).then_some(Step::Maybe(steps))
        }
        _ => None,
    }
}

/// Adds the octets of `c` to `steps`, to their last octets if those are
/// last.
fn octets(c: char, steps: &mut Vec<Step>) {
    let mut utf8 = [0_u8; 4];
    let encoded = c.encode_utf8(&mut utf8).as_bytes();
    if let Some(Step::Octets(last)) = steps.last_mut() {
        let mut octets = std::mem::take(&mut last.octets);
        octets.extend_from_slice(encoded);
        *last = Literal::of(octets);
    } else {
        steps.push(Step::Octets(Literal::of(encoded.to_vec())));
    }
}

/// The one character of `set`, if it holds one.
fn literal(set: &CharSet) -> Option<char> {
    let [(first, last)] = set.ranges() else { return None };
    char::from_u32(*first).filter(|_| first == last)
}

/// The octets of ASCII `set` leaves out, if it holds every other
/// character and leaves out no more than `STOPS`, and at least one.
fn stops(set: &CharSet) -> Option<Vec<u8>> {
    let left = CharSet::of(vec![(0, BEFORE_SURROGATES), (AFTER_SURROGATES, LAST)]).minus(set);
    let count = left.ranges().iter().map(|&(first, last)| last.saturating_sub(first).saturating_add(1)).sum::<u32>();
    if count == 0 || count > u32::try_from(STOPS).ok()? {
        return None;
    }
    let octets = left.ranges().iter().flat_map(|&(first, last)| first..=last).map(|c| u8::try_from(c).ok().filter(u8::is_ascii));
    octets.collect()
}

/// Whether the step at `at` of `steps` is matched alone. A loop's longest
/// way is its only one if it is followed, past bounds kept, by a literal
/// that begins with an octet it stops at, the string's end, the match, or
/// the rest of a loop that may take nothing. A shorter way leaves that
/// rest more characters to take, among them every one the longest left
/// it, so it matches only where the longest does. Of a rest that must
/// take a character, the longest way may leave it none where a shorter
/// leaves one. The rest of every character is matched alone if the
/// string's end or the match follows it. The rest of a loop that stops is
/// matched alone only if the string's end follows it, as a shorter way
/// then fails (RULES.md D4030); before the match its longest way would
/// end at the first character it stops at, which no scan for the end
/// finds.
fn alone(steps: &[Step], at: usize) -> bool {
    let next = steps.iter().skip(at.saturating_add(1)).find(|step| !matches!(step, Step::Save(_)));
    match steps.get(at) {
        Some(Step::Run { stops, .. }) => match next {
            Some(Step::Octets(literal)) => literal.octets.first().is_some_and(|first| stops.contains(first)),
            Some(Step::End) | None => true,
            Some(Step::Rest { least, .. }) => !*least,
            Some(Step::Start | Step::Maybe(_) | Step::Run { .. } | Step::Save(_)) => false,
        },
        Some(Step::Rest { stops: None, .. }) => matches!(next, Some(Step::End) | None),
        Some(Step::Rest { stops: Some(_), .. }) => matches!(next, Some(Step::End)),
        Some(Step::Start | Step::End | Step::Octets(_) | Step::Maybe(_) | Step::Save(_)) | None => true,
    }
}

// Unit tests of which patterns are compiled to steps, and of what the
// steps find against the matcher of threads (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
