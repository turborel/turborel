//! A regular expression read, compiled to a program every matcher runs.
//! Its instructions match a character, assert a position, fork, jump, save
//! where a group starts or ends, or match a back-reference. `^`, `$` and
//! `.` keep the line boundaries of UTS #18 RL1.6 [ISO/IEC 9075-2:2023
//! §9.28 GR9a i] that `regex/text.rs` finds.

pub(super) mod past;
pub(super) mod rest;
mod runs;
mod steps;

pub(super) use runs::LOOP_TAKES;
pub(super) use steps::{Table, holds};

use super::class::{CharSet, not_newline, spaces};
use super::flags::{Flag, Flags};
use super::onepass::OnePass;
use super::parse::{MAX_NESTING, Node, Parsed, Quantity};
use super::text::Lines;
use crate::error::Result;

/// [DESIGN] The most instructions a program has, so matching takes time at
/// most this many times the length of the string (CONFORMANCE.md).
pub(super) const MAX_INSTRUCTIONS: usize = 8192;
/// How deep the tree read is at most. Each group nests a branch, a piece
/// and an atom within it.
const MAX_TREE_DEPTH: usize = 4 * (MAX_NESTING + 1);
/// The slots of a group, where it starts and where it ends.
const SLOTS_PER_GROUP: usize = 2;

/// One instruction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Inst {
    /// The character.
    Char(char),
    /// A character of the set.
    Set(CharSet),
    /// [§9.28 GR9a i; UTS #18 RL1.6] Under the flag `s`, any character
    /// but a CR before an LF, which the CRLF beside it matches.
    AnyButCrlf,
    /// `^` [F&O 3.1 §5.6.1.1], of the lines given.
    LineStart(Lines),
    /// `$`, of the lines given.
    LineEnd(Lines),
    /// Go on at both, the first preferred.
    Split(usize, usize),
    /// Go on there.
    Jump(usize),
    /// Keep the position in the slot.
    Save(usize),
    /// What the group last captured, again [F&O 3.1 §5.6.1.4].
    BackRef(usize),
    /// Keep the position in the loop's slot, as an iteration begins.
    LoopEnter(usize),
    /// Fail unless the iteration moved past the position kept, so an
    /// iteration that matches nothing is not taken again and again.
    LoopCheck(usize),
    /// A match.
    Match,
}

/// A program, and what running it needs.
#[derive(Debug, Clone)]
pub(super) struct Program {
    /// Its instructions, the first first.
    pub(super) insts: Vec<Inst>,
    /// How many slots its groups have, the whole match's first.
    pub(super) slots: usize,
    /// How many loops keep a position.
    pub(super) loops: usize,
    /// What is known of its loops that a matcher that goes back passes
    /// without following their forks, kept apart so a program is no
    /// larger for it.
    pub(super) passed: Box<Passed>,
}

/// \[DESIGN\] (RULES.md D1188, D1190) The loops of a program a matcher
/// that goes back passes without following their forks.
#[derive(Debug, Clone)]
pub(super) struct Passed {
    /// The loop that takes the rest of a text, if the program has one
    /// (`compile/rest.rs`), as its first instruction and the one after
    /// it.
    pub(super) rest: Option<(usize, usize)>,
    /// \[DESIGN\] (RULES.md D3651) The characters that loop stops at,
    /// none if it takes every one.
    pub(super) stops: Option<rest::Stops>,
    /// Of each instruction, whether it is the fork of a loop the program
    /// runs through with no fork kept (`compile/runs.rs`).
    pub(super) runs: Vec<bool>,
    /// \[DESIGN\] (RULES.md D1311) Of each instruction, whether two ways
    /// can meet at it, so it is marked (`compile/steps.rs`).
    pub(super) meets: Vec<bool>,
    /// Of each instruction that matches a character by what it is alone,
    /// the characters of ASCII it matches.
    pub(super) ascii: Vec<Table>,
    /// Of each fork of a loop run through, the one octet of ASCII its
    /// instruction does not match, if it matches every other character.
    pub(super) ends: Vec<Option<u8>>,
    /// \[DESIGN\] (RULES.md D1312) Of each instruction, the character of
    /// ASCII it matches, as an octet, 0 of any other (`compile/steps.rs`).
    pub(super) octets: Vec<u8>,
    /// Of each instruction, how long the straight run of instructions
    /// that each match one character of ASCII is from it.
    pub(super) straight: Vec<u8>,
    /// Whether the program has few ways, so a matcher that goes back
    /// keeps no mark of it.
    pub(super) few_ways: bool,
    /// \[DESIGN\] (RULES.md D1345, D3650) The classes the program reads
    /// the characters past ASCII in, and of each instruction which of them
    /// it matches, if it reads them in few (`compile/past.rs`).
    pub(super) past: Option<past::Past>,
    /// \[DESIGN\] (RULES.md D1444) Its steps, if its pattern is matched
    /// so (`regex/onepass.rs`).
    pub(super) onepass: Option<OnePass>,
}

/// Compiles `parsed` under `flags`, `.` matching newlines under `s`, `^`
/// and `$` at each line under `m`.
///
/// # Errors
///
/// SQLCODE -900 past `MAX_INSTRUCTIONS`.
pub(super) fn compile(parsed: &Parsed, flags: Flags) -> Result<Program> {
    let dot_all = flags.has(Flag::DotAll);
    let lines = match (flags.has(Flag::MultiLine), parsed.line_feeds) {
        (false, _) => Lines::Whole,
        (true, false) => Lines::Each,
        (true, true) => Lines::EachLineFeed,
    };
    let mut c = Compiler { insts: Vec::new(), loops: 0, dot_all, lines, line_feeds: parsed.line_feeds };
    c.emit(Inst::Save(0))?;
    c.node(&parsed.node, 0)?;
    c.emit(Inst::Save(1))?;
    c.emit(Inst::Match)?;
    let slots = parsed.groups.saturating_add(1).saturating_mul(SLOTS_PER_GROUP);
    let (rest, stops) = rest::rest(&c.insts).map_or((None, None), |(rest, stops)| (Some(rest), stops));
    let runs = runs::runs(&c.insts);
    let (meets, ascii) = (steps::meets(&c.insts, rest), steps::tables(&c.insts));
    let ends = steps::ends(&c.insts, &runs, LOOP_TAKES);
    let ((octets, straight), few_ways) = (steps::straight(&c.insts, &meets), steps::few_ways(&c.insts, &runs, rest));
    let (past, onepass) = (past::past(&c.insts), OnePass::of(&parsed.node, flags, parsed.line_feeds));
    let known = Box::new(Passed { rest, stops, runs, meets, ascii, ends, octets, straight, few_ways, past, onepass });
    Ok(Program { passed: known, insts: c.insts, slots, loops: c.loops })
}

struct Compiler {
    insts: Vec<Inst>,
    loops: usize,
    dot_all: bool,
    lines: Lines,
    /// Whether the pattern is XQuery 1.0's, whose newline is a line feed
    /// alone [XQueryFO §7.6.1].
    line_feeds: bool,
}

impl Compiler {
    /// Adds `inst`, and gives where it is.
    fn emit(&mut self, inst: Inst) -> Result<usize> {
        if self.insts.len() >= MAX_INSTRUCTIONS {
            return Err(super::beyond(&format!("the pattern compiles to more than {MAX_INSTRUCTIONS} instructions")));
        }
        self.insts.push(inst);
        Ok(self.insts.len().saturating_sub(1))
    }

    /// Puts `inst` at `at`, which `emit` gave.
    fn patch(&mut self, at: usize, inst: Inst) {
        if let Some(slot) = self.insts.get_mut(at) {
            *slot = inst;
        }
    }

    /// Where the next instruction goes.
    fn here(&self) -> usize {
        self.insts.len()
    }

    fn node(&mut self, n: &Node, depth: usize) -> Result<()> {
        if depth > MAX_TREE_DEPTH {
            return Err(super::beyond(&format!("groups nest more than {MAX_NESTING} deep")));
        }
        let deeper = depth.saturating_add(1);
        match n {
            Node::Empty => {}
            Node::Set(set) => self.set(set)?,
            Node::Dot => self.dot()?,
            Node::Space => self.crlf_or(Inst::Set(spaces()))?,
            Node::Start => {
                self.emit(Inst::LineStart(self.lines))?;
            }
            Node::End => {
                self.emit(Inst::LineEnd(self.lines))?;
            }
            Node::Group(inner, number) => self.group(inner, *number, deeper)?,
            Node::Concat(pieces) => {
                for piece in pieces {
                    self.node(piece, deeper)?;
                }
            }
            Node::Alt(branches) => self.alternation(branches, deeper)?,
            Node::Repeat(inner, q) => self.repeat(inner, *q, deeper)?,
            Node::BackRef(group) => {
                self.emit(Inst::BackRef(*group))?;
            }
        }
        Ok(())
    }

    /// [§9.28 GR9a i] The wildcard. Under the flag `s` it is any character,
    /// CRLF one, and else any but a newline's. [XQueryFO §7.6.1.1] Of XQuery
    /// 1.0 it is any character under `s`, and else any but a line feed.
    fn dot(&mut self) -> Result<()> {
        if self.line_feeds {
            return self.set(&if self.dot_all { CharSet::every() } else { CharSet::single('\n').complement() });
        }
        if self.dot_all { self.crlf_or(Inst::AnyButCrlf) } else { self.set(&not_newline()) }
    }

    /// One character of `set`, a `Char` if it holds one alone.
    fn set(&mut self, set: &CharSet) -> Result<()> {
        let one = if let [(first, last)] = set.ranges() { char::from_u32(*first).filter(|_| first == last) } else { None };
        self.emit(one.map_or_else(|| Inst::Set(set.clone()), Inst::Char))?;
        Ok(())
    }

    /// CRLF, preferred, or else `single` [§9.28 GR9a ii; UTS #18 RL1.6].
    fn crlf_or(&mut self, single: Inst) -> Result<()> {
        let split = self.emit(Inst::Split(0, 0))?;
        self.emit(Inst::Char('\r'))?;
        self.emit(Inst::Char('\n'))?;
        let jump = self.emit(Inst::Jump(0))?;
        let other = self.emit(single)?;
        self.patch(split, Inst::Split(split.saturating_add(1), other));
        self.patch(jump, Inst::Jump(self.here()));
        Ok(())
    }

    fn group(&mut self, inner: &Node, number: Option<usize>, depth: usize) -> Result<()> {
        let slot = number.map(|g| g.saturating_mul(SLOTS_PER_GROUP));
        if let Some(s) = slot {
            self.emit(Inst::Save(s))?;
        }
        self.node(inner, depth)?;
        if let Some(s) = slot {
            self.emit(Inst::Save(s.saturating_add(1)))?;
        }
        Ok(())
    }

    /// Branches, each tried before those after it.
    fn alternation(&mut self, branches: &[Node], depth: usize) -> Result<()> {
        let mut jumps = Vec::new();
        let last = branches.len().saturating_sub(1);
        for (i, branch) in branches.iter().enumerate() {
            if i == last {
                self.node(branch, depth)?;
                break;
            }
            let split = self.emit(Inst::Split(0, 0))?;
            self.node(branch, depth)?;
            jumps.push(self.emit(Inst::Jump(0))?);
            self.patch(split, Inst::Split(split.saturating_add(1), self.here()));
        }
        let end = self.here();
        for jump in jumps {
            self.patch(jump, Inst::Jump(end));
        }
        Ok(())
    }

    /// `inner` repeated as `q` says. Its least copies come first. Then come
    /// copies each optional only if the one before was taken, or a loop.
    fn repeat(&mut self, inner: &Node, q: Quantity, depth: usize) -> Result<()> {
        for _ in 0..q.min {
            let before = self.here();
            self.node(inner, depth)?;
            // A copy that emits nothing, as of an empty group, adds nothing
            // again, so a vast least count would only spin.
            if self.here() == before {
                break;
            }
        }
        let Some(max) = q.max else { return self.star(inner, q.greedy, depth) };
        let mut splits = Vec::new();
        for _ in q.min..max {
            splits.push(self.emit(Inst::Split(0, 0))?);
            self.node(inner, depth)?;
        }
        let end = self.here();
        for split in splits {
            let body = split.saturating_add(1);
            self.patch(split, if q.greedy { Inst::Split(body, end) } else { Inst::Split(end, body) });
        }
        Ok(())
    }

    /// `inner` taken any number of times, as many as can be if `greedy`.
    fn star(&mut self, inner: &Node, greedy: bool, depth: usize) -> Result<()> {
        let loop_slot = self.loops;
        self.loops = self.loops.saturating_add(1);
        let split = self.emit(Inst::Split(0, 0))?;
        self.emit(Inst::LoopEnter(loop_slot))?;
        self.node(inner, depth)?;
        self.emit(Inst::LoopCheck(loop_slot))?;
        self.emit(Inst::Jump(split))?;
        let (body, end) = (split.saturating_add(1), self.here());
        self.patch(split, if greedy { Inst::Split(body, end) } else { Inst::Split(end, body) });
        Ok(())
    }
}
