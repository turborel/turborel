//! \[EXTENSION\] `turborel range COMMAND` (RULES.md D3618) moves the keys
//! of a cluster's ranges from the command line. Each command is a call of
//! the ranges client, `bounds`, `bound`, `split` or `merge`, made over the
//! connection options' node, which sends each connection on to the node
//! that writes its range (RULES.md D3610). Every node is reached as the
//! connection options say of the one they name, over TLS of the mode
//! given, `verify-full` by default, each node verified for its own host,
//! and the user proved by the password or certificate given, as any
//! session of `turborel` is. After a move the bounds of the ranges it moved
//! keys between are written.

use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use turborel_client::connection::{Certificate, Mechanism, Trust};
use turborel_client::ranges::{Bounds, Connect, Proof, Ranges, Reach, Route, SCHEMA_DEFAULT, State, in_the_clear, secured, through};
use turborel_client::scram::Scram;
use turborel_client::settings::TlsMode;
use turborel_client::target::Target;

use crate::args::{Credentials, Options, Server};

/// The usage text of `turborel range`.
pub const RANGE_USAGE: &str = "usage: turborel range [connection options] [--schema NAME] COMMAND

  bounds RANGE...        the bounds each range keeps: its state, its lowest
                         key, the key past its last, and the ranges next to it
  bound RANGE            give the range, keeping no bounds, every key
  split SOURCE KEY TARGET
                         move the keys SOURCE holds from KEY up to TARGET,
                         which holds nothing
  merge LEFT RIGHT       move every key RIGHT holds to LEFT, next below it

Each RANGE is a whole number from 1. The ranges' tables are in the schema
NAME, RANGES unless --schema names another. The connection options are
turborel's: turborel --help tells them. The node they name may be any node
of the cluster. Each range is reached at the node that writes it, over TLS
and proved as the options say, each node verified for its own host. A split
or merge cut off is finished by running it again. The program exits with 0
if the command succeeded and 1 if it failed.";

/// How long a transaction's record left pending by the command is kept
/// before another client may end it.
const DEADLINE: Duration = Duration::from_secs(30);

/// A command of `turborel range`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Move {
    /// `bounds RANGE...`.
    Bounds(Vec<u64>),
    /// `bound RANGE`.
    Bound(u64),
    /// `split SOURCE KEY TARGET`.
    Split(u64, String, u64),
    /// `merge LEFT RIGHT`.
    Merge(u64, u64),
}

/// A command of `turborel range`, with the connection that runs it.
#[derive(Debug, Clone)]
pub struct Invocation {
    /// The connection's options.
    pub options: Options,
    /// The schema of the ranges' tables.
    pub schema: String,
    /// The command.
    pub command: Move,
}

/// The range `text` names, a whole number from 1.
fn range(text: Option<&String>) -> Result<u64, String> {
    let text = text.ok_or("a range's number is needed: turborel range --help tells the commands")?;
    text.parse().ok().filter(|&n| n > 0).ok_or_else(|| format!("{text} is no range: a range is a whole number from 1"))
}

/// The schema `--schema NAME` names among `args`, wherever it is, or
/// RANGES, and the words beside it.
///
/// # Errors
///
/// `--schema` is given no value.
pub fn schema(args: &[String]) -> Result<(String, Vec<String>), String> {
    let mut schema = SCHEMA_DEFAULT.to_owned();
    let mut others = Vec::new();
    let mut rest = args.iter();
    while let Some(word) = rest.next() {
        if word == "--schema" {
            rest.next().ok_or("--schema needs a value")?.clone_into(&mut schema);
        } else {
            others.push(word.clone());
        }
    }
    Ok((schema, others))
}

impl Invocation {
    /// The command `words` name, its ranges' tables in `schema`, in the
    /// connection `options` open.
    ///
    /// # Errors
    ///
    /// The words name no command, or not as it is written.
    pub fn new(options: Options, schema: String, words: &[String]) -> Result<Invocation, String> {
        let (name, args) = words.split_first().map_or(("", &[][..]), |(name, args)| (name.as_str(), args));
        let at = |n: usize| args.get(n);
        let command = match name {
            "bounds" if !args.is_empty() => Move::Bounds(args.iter().map(|a| range(Some(a))).collect::<Result<_, _>>()?),
            "bounds" => return Err("bounds needs a range: turborel range bounds RANGE...".to_owned()),
            "bound" => Move::Bound(range(at(0))?),
            "split" => {
                Move::Split(range(at(0))?, at(1).ok_or("split needs a key: turborel range split SOURCE KEY TARGET")?.clone(), range(at(2))?)
            }
            "merge" => Move::Merge(range(at(0))?, range(at(1))?),
            other => return Err(format!("{other} is no command of turborel range: turborel range --help tells them")),
        };
        let wanted = match &command {
            Move::Bounds(ranges) => ranges.len(),
            Move::Bound(_) => 1,
            Move::Split(..) => 3,
            Move::Merge(..) => 2,
        };
        if args.len() != wanted {
            return Err(format!("{name} takes {wanted} words after it, not {}", args.len()));
        }
        Ok(Invocation { options, schema, command })
    }
}

/// How every node is reached, as `options` say of the node at `node`:
/// over TLS of the configuration its target holds, each node verified for
/// its own host, the server name given for `node` alone, and tried again
/// in the clear if `--tls-mode prefer` asks; or over plain TCP.
fn reach(options: &Options, node: &str) -> Result<Reach, String> {
    let tls = options.server.tls();
    let preferring = tls.is_some_and(|tls| tls.mode == TlsMode::Prefer);
    let named = tls.and_then(|tls| tls.name.clone()).map(|name| (node.to_owned(), name));
    let config = crate::targets(&options.server)?.into_iter().find_map(|target| match target {
        Target::Tls(_, _, config) => Some(config),
        Target::Tcp(_) => None,
        #[cfg(any(unix, windows))]
        Target::Local(_) => None,
    });
    let Some(config) = config else { return Ok(in_the_clear()) };
    let inner = secured(config, named);
    Ok(Arc::new(move |address: &str| inner(address).map(|(targets, _)| (targets, preferring))))
}

/// What makes the mechanism of each connection, of `options`' credentials,
/// a password typed read by `typed` once.
fn proof(options: &Options, typed: impl FnOnce() -> std::io::Result<String>) -> Result<Proof, String> {
    let binding = options.server.channel_binding();
    let password = match &options.credentials {
        Credentials::Trust => return Ok(Arc::new(|| -> Box<dyn Mechanism> { Box::new(Trust) })),
        Credentials::Certificate => return Ok(Arc::new(|| -> Box<dyn Mechanism> { Box::new(Certificate) })),
        Credentials::Ask => typed().map_err(|e| format!("cannot read the password: {e}"))?,
        Credentials::Given(password) => password.0.clone(),
    };
    Ok(Arc::new(move || -> Box<dyn Mechanism> { Box::new(Scram::new(&password).channel_binding(binding)) }))
}

/// \[EXTENSION\] The `Connect` that reaches each range through the node
/// `options` name, as the module's documentation tells, a password asked
/// for read by `typed`.
///
/// # Errors
///
/// The options name a socket, which reaches one node; a password to be
/// proved in the clear, or channel binding required with none; a file of
/// TLS cannot be read, or TLS that verifies trusts no authority; the
/// password cannot be read.
pub fn connect(options: &Options, typed: impl FnOnce() -> std::io::Result<String>) -> Result<Connect, String> {
    let Server::Tcp { host, port, .. } = &options.server else {
        return Err("a socket reaches one node, and the ranges are reached at each node that writes one: give -h and -p".to_owned());
    };
    crate::in_the_clear(options)?;
    crate::unbindable(options)?;
    let node = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
    let reach = reach(options, &node)?;
    Ok(through(vec![node], &options.user, (reach, proof(options, typed)?)))
}

/// \[EXTENSION\] The ranges client whose tables are in `schema`, reaching
/// each range by `connect`. It routes no key, as moves name their ranges.
pub fn client(connect: Connect, schema: &str) -> Ranges {
    let route: Route = Arc::new(|_: &str| 1);
    Ranges::new(connect, route, schema, (u64::from(std::process::id()), DEADLINE))
}

/// The word of `state`.
fn state(state: State) -> &'static str {
    match state {
        State::Serving => "serving",
        State::Incoming => "incoming",
        State::Merging => "merging",
        State::Forwarded => "forwarded",
    }
}

/// The line that tells range `range`'s bounds, `kept`.
pub fn told(range: u64, kept: Option<&Bounds>) -> String {
    let Some(b) = kept else { return format!("range {range} keeps no bounds") };
    let high = b.high.as_ref().map_or_else(|| "none".to_owned(), |high| format!("{high:?}"));
    let (low, peer) = (&b.low, b.peer);
    format!("range {range} {} low {low:?} high {high} below {} above {} peer {peer}", state(b.state), b.below, b.above)
}

/// The ranges `command` names, and the result of making its call by
/// `ranges`. A range given bounds, and a split's target, has the ranges
/// client's tables made first if it has none, as one its page node just
/// made does not.
fn called(ranges: &Ranges, command: &Move) -> turborel_client::ranges::Result<Vec<u64>> {
    match command {
        Move::Bounds(named) => Ok(named.clone()),
        Move::Bound(range) => {
            ranges.prepare_ranges(&[*range])?;
            ranges.bound(*range).map(|()| vec![*range])
        }
        Move::Split(source, at, target) => {
            ranges.prepare_ranges(&[*target])?;
            ranges.split(*source, at, *target).map(|()| vec![*source, *target])
        }
        Move::Merge(left, right) => ranges.merge(*left, *right).map(|()| vec![*left, *right]),
    }
}

/// \[EXTENSION\] Runs `command` by `ranges`, writing to `out` the bounds
/// of each range it names, one line each.
///
/// # Errors
///
/// The call's failure, as the ranges client tells it, or `out`'s.
pub fn run(ranges: &Ranges, command: &Move, out: &mut dyn Write) -> Result<(), String> {
    for range in called(ranges, command).map_err(|e| e.to_string())? {
        let kept = ranges.bounds(range).map_err(|e| e.to_string())?;
        writeln!(out, "{}", told(range, kept.as_ref())).map_err(|e| e.to_string())?;
    }
    Ok(())
}
