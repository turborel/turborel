//! \[EXTENSION\] `turborel range COMMAND` (RULES.md D3618) moves the keys
//! of a cluster's ranges from the command line. Each command is a call of
//! the ranges client, `bounds`, `bound`, `split` or `merge`, made over the
//! connection options' node, which sends each connection on to the node
//! that writes its range (RULES.md D3610). Every node is reached as the
//! connection options say of the one they name, over TLS of the mode
//! given, `verify-full` by default, each node verified for its own host,
//! and the user proved by the password or certificate given, as any
//! session of `turborel` is. After a move the bounds of the ranges it moved
//! keys between are written. `--batch-bytes N` sets the bytes of rows a
//! move copies in one statement (RULES.md D3925). A step held back waits
//! as long as the command waits to connect (RULES.md D3924).

use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use turborel_client::connection::{Certificate, Mechanism, Trust};
use turborel_client::ranges::{
    Bounds, Connect, DEFAULT_BATCH_BYTES, MOST_BATCH_BYTES, Proof, Ranges, Reach, Route, SCHEMA_DEFAULT, State, in_the_clear, secured,
    through,
};
use turborel_client::scram::Scram;
use turborel_client::settings::TlsMode;
use turborel_client::target::Target;
use turborel_client::timeouts::CONNECT_WITHIN;

use crate::args::{Credentials, Options, Server};

/// The usage text of `turborel range`.
pub const RANGE_USAGE: &str = "usage: turborel range [connection options] [--schema NAME] [--batch-bytes N] COMMAND

  bounds RANGE...        the bounds each range keeps: its state, its lowest
                         key, the key past its last, and the ranges next to it
  bound RANGE            give the range, keeping no bounds, every key
  split SOURCE KEY TARGET
                         move the keys SOURCE holds from KEY up to TARGET,
                         which holds nothing
  merge LEFT RIGHT       move every key RIGHT holds to LEFT, next below it

Each RANGE is a whole number from 1. The ranges' tables are in the schema
NAME, RANGES unless --schema names another. A split or merge copies rows
in batches of N bytes, 262144 unless --batch-bytes names from 1 to
4194304; a larger batch moves keys in fewer statements, and a smaller one
holds back steps on the keys moved for less time. A step held back by
another waits as long as --connect-timeout says, or 30 seconds. The
connection options are turborel's: turborel --help tells them. The node
they name may be any node of the cluster. Each range is reached at the
node that writes it, over TLS and proved as the options say, each node
verified for its own host. A split or merge cut off is finished by running
it again. The program exits with 0 if the command succeeded and 1 if it
failed.";

/// \[DESIGN\] How long the command's steps wait on others, and how long a
/// transaction's record it left pending is kept, its connect timeout,
/// or `CONNECT_WITHIN` if it has none (RULES.md D3924). The command begins
/// no transaction over ranges, so the wait is the deadline's only use. A
/// step of a move waits on a transaction that read the bounds it changes,
/// and the command's user waits for it as for a connection, as long as a
/// person waits for an answer.
pub fn wait_of(options: &Options) -> Duration {
    options.timeouts.connect.unwrap_or(CONNECT_WITHIN)
}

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
    /// The bytes of rows a move copies in one statement.
    pub batch_bytes: usize,
    /// The command.
    pub command: Move,
}

/// The options of `turborel range` its own, beside the connection's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Own {
    /// The schema of the ranges' tables, `--schema NAME`.
    pub schema: String,
    /// The bytes of rows a move copies in one statement, `--batch-bytes N`.
    pub batch_bytes: usize,
}

/// The range `text` names, a whole number from 1.
fn range(text: Option<&String>) -> Result<u64, String> {
    let text = text.ok_or("a range's number is needed: turborel range --help tells the commands")?;
    text.parse().ok().filter(|&n| n > 0).ok_or_else(|| format!("{text} is no range: a range is a whole number from 1"))
}

/// The bytes of a move's batch `text` names, from 1 to `MOST_BATCH_BYTES`.
fn batch_bytes(text: &str) -> Result<usize, String> {
    let wrong = || format!("--batch-bytes takes a whole number from 1 to {MOST_BATCH_BYTES}, not {text}");
    let bytes: usize = text.parse().map_err(|_| wrong())?;
    if (1..=MOST_BATCH_BYTES).contains(&bytes) { Ok(bytes) } else { Err(wrong()) }
}

/// The options `--schema NAME` and `--batch-bytes N` name among `args`,
/// wherever they are, or RANGES and `DEFAULT_BATCH_BYTES`, and the words
/// beside them.
///
/// # Errors
///
/// An option is given no value, or `--batch-bytes` one out of its range.
pub fn own(args: &[String]) -> Result<(Own, Vec<String>), String> {
    let mut own = Own { schema: SCHEMA_DEFAULT.to_owned(), batch_bytes: DEFAULT_BATCH_BYTES };
    let mut others = Vec::new();
    let mut rest = args.iter();
    while let Some(word) = rest.next() {
        match word.as_str() {
            "--schema" => rest.next().ok_or("--schema needs a value")?.clone_into(&mut own.schema),
            "--batch-bytes" => own.batch_bytes = batch_bytes(rest.next().ok_or("--batch-bytes needs a value")?)?,
            _ => others.push(word.clone()),
        }
    }
    Ok((own, others))
}

impl Invocation {
    /// The command `words` name, its ranges' tables in `own`'s schema and
    /// its batches of `own`'s bytes, in the connection `options` open.
    ///
    /// # Errors
    ///
    /// The words name no command, or not as it is written.
    pub fn new(options: Options, own: Own, words: &[String]) -> Result<Invocation, String> {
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
        Ok(Invocation { options, schema: own.schema, batch_bytes: own.batch_bytes, command })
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
/// each range by `connect`, its steps waiting `wait` on others, its moves
/// copying `batch_bytes` at a time. It routes no key, as moves name their
/// ranges.
///
/// # Errors
///
/// `batch_bytes` is 0 or past `MOST_BATCH_BYTES`.
pub fn client(connect: Connect, schema: &str, (wait, batch_bytes): (Duration, usize)) -> Result<Ranges, String> {
    let route: Route = Arc::new(|_: &str| 1);
    Ranges::new(connect, route, schema, (u64::from(std::process::id()), wait)).batched(batch_bytes).map_err(|e| e.to_string())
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
