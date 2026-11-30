//! \[EXTENSION\] A plug-in served (RULES.md D167). HELLO is answered by
//! WELCOME, and each CALL by RESULT or ERROR, until SHUTDOWN or the end of
//! its input. A call is given a `Cx`, through which it hears a CANCEL,
//! runs SQL in the call's transaction, and reads the settings its
//! manifest declares and reads, as the last SETTINGS before it gave them
//! (RULES.md D282).

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::sync::mpsc::Receiver;

use turborel::plugin::errors::TOO_LONG;
use turborel::plugin::payload::reader;
use turborel::plugin::payload::statistics::{self, Asked};
use turborel::plugin::wire::{BATCH, CANCEL_CAPABILITY, Call, Hello, Message, SETTINGS_CAPABILITY, SQL_CAPABILITY, Welcome, write_message};
use turborel::value::Value;

use super::input::Input;
use super::registry::Plugin;
use super::{Answer, IndexAnswer, PluginError, TableAnswer, dispatch};

/// \[DESIGN\] The most bytes a RESULT's frame body holds beyond its
/// payload. Its type and call number take 9, and the rest is margin.
const RESULT_OVERHEAD: u64 = 16;

/// The limits HELLO gave (RULES.md D170).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Limits {
    /// The most bytes of one frame either side sends.
    pub max_message_bytes: u64,
    /// The most bytes a call's answer is, all frames together.
    pub max_call_bytes: u64,
    /// The memory the program is to stay within.
    pub memory_bytes: u64,
}

/// What a call reaches the database by.
pub(super) trait Link {
    /// Whether the database asked to cancel call `call`.
    fn cancelled(&mut self, call: u64) -> bool;
    /// The rows of `text` run in call `call`'s transaction with `args`.
    ///
    /// # Errors
    ///
    /// The database's.
    fn sql(&mut self, call: u64, rows: bool, text: &str, args: &[Value]) -> Answer<Vec<Vec<Value>>>;
    /// The statistics `asked`, as STATISTICS_DONE carries them.
    ///
    /// # Errors
    ///
    /// The database's.
    fn statistics(&mut self, call: u64, asked: &Asked) -> Answer<Vec<u8>>;
}

/// What a call is given.
pub struct Cx<'a> {
    pub(super) call: u64,
    pub(super) link: &'a mut dyn Link,
    pub(super) limits: Limits,
    pub(super) settings: &'a [(String, Value)],
}

impl Cx<'_> {
    /// Whether the database asked to cancel this call. A call that runs
    /// long asks, and stops if so.
    pub fn cancelled(&mut self) -> bool {
        self.link.cancelled(self.call)
    }

    /// That the call is not canceled.
    ///
    /// # Errors
    ///
    /// SQLSTATE 57014 if it is.
    pub fn check(&mut self) -> Answer<()> {
        if self.cancelled() { Err(PluginError::new("57014", "the call was canceled")) } else { Ok(()) }
    }

    /// The rows of the query `text`, with `args` for its `?`s, in the
    /// call's transaction, by its user's privileges.
    ///
    /// # Errors
    ///
    /// The database's.
    pub fn query(&mut self, text: &str, args: &[Value]) -> Answer<Vec<Vec<Value>>> {
        self.link.sql(self.call, true, text, args)
    }

    /// Runs the statement `text`, with `args` for its `?`s, as `query`.
    ///
    /// # Errors
    ///
    /// The database's.
    pub fn run(&mut self, text: &str, args: &[Value]) -> Answer<()> {
        self.link.sql(self.call, false, text, args).map(drop)
    }

    /// What the database keeps of the table `table`, written
    /// "SCHEMA.TABLE", and each of its columns, or none if it keeps nothing
    /// (RULES.md D279). It is one round trip to the database. A procedure
    /// or table function asks by its user's privileges, another by the
    /// server's.
    ///
    /// # Errors
    ///
    /// The database's, of a table there is not or a privilege lacking.
    pub fn table_statistics(&mut self, table: &str) -> Answer<Option<TableAnswer>> {
        let got = self.link.statistics(self.call, &Asked::Table(table.to_owned()))?;
        Ok(statistics::table(&mut reader(&got))?)
    }

    /// What the database keeps of the column `column` of `table`, as
    /// `table_statistics`, the answer's columns that one.
    ///
    /// # Errors
    ///
    /// As `table_statistics`.
    pub fn column_statistics(&mut self, table: &str, column: &str) -> Answer<Option<TableAnswer>> {
        let got = self.link.statistics(self.call, &Asked::Column(table.to_owned(), column.to_owned()))?;
        Ok(statistics::table(&mut reader(&got))?)
    }

    /// What the database keeps of the index `index`, as
    /// `table_statistics`, by the privileges of its table.
    ///
    /// # Errors
    ///
    /// As `table_statistics`.
    pub fn index_statistics(&mut self, index: &str) -> Answer<Option<IndexAnswer>> {
        let got = self.link.statistics(self.call, &Asked::Index(index.to_owned()))?;
        Ok(statistics::index(&mut reader(&got))?)
    }

    /// The limits HELLO gave.
    pub fn limits(&self) -> Limits {
        self.limits
    }

    /// The value the call runs with of the setting `name`. The setting is
    /// one its manifest declares, named under its extension's name
    /// (`EXAMPLE.DEPTH`), or a built-in one its READS SETTINGS names. A
    /// session's call has the session's own value if it set one. It is
    /// none of a setting the plug-in neither declares nor reads (RULES.md
    /// D282).
    pub fn setting(&self, name: &str) -> Option<&Value> {
        self.settings.iter().find(|(n, _)| n.eq_ignore_ascii_case(name.trim())).map(|(_, v)| v)
    }

    /// The whole number of the setting `name`, if it is one.
    pub fn integer(&self, name: &str) -> Option<i128> {
        let Value::Exact(d) = self.setting(name)? else { return None };
        (d.scale == 0).then_some(d.units)
    }

    /// The word or text of the setting `name`, if it is one.
    pub fn text(&self, name: &str) -> Option<&str> {
        let Value::Char(s) = self.setting(name)? else { return None };
        Some(s)
    }

    /// Every setting the call runs with, each with its name.
    pub fn settings(&self) -> &[(String, Value)] {
        self.settings
    }
}

/// The database's side of a served plug-in, its messages, and what was
/// read while a call ran that is not for it.
struct Pipes<W: Write> {
    from: Receiver<Input>,
    to: W,
    backlog: VecDeque<Message>,
    cancelled: Vec<u64>,
    /// Why the input was refused, once it was.
    failed: Option<String>,
}

impl<W: Write> Pipes<W> {
    /// The next message, none at the end.
    fn next(&mut self) -> Option<Message> {
        self.backlog.pop_front().or_else(|| self.read())
    }

    /// The next message read, none at the end or once the input is refused.
    fn read(&mut self) -> Option<Message> {
        match self.from.recv() {
            Ok(Ok(m)) => Some(m),
            Ok(Err(why)) => {
                self.failed = Some(why);
                None
            }
            Err(_) => None,
        }
    }

    /// Writes `m`.
    fn send(&mut self, m: &Message) -> std::io::Result<()> {
        write_message(&mut self.to, m).map_err(|e| std::io::Error::other(e.msg))
    }
}

impl<W: Write> Link for Pipes<W> {
    fn cancelled(&mut self, call: u64) -> bool {
        while let Ok(got) = self.from.try_recv() {
            match got {
                Ok(Message::Cancel { call: asked }) => self.cancelled.push(asked),
                Ok(m) => self.backlog.push_back(m),
                Err(why) => self.failed = Some(why),
            }
        }
        self.cancelled.contains(&call)
    }
    fn sql(&mut self, call: u64, rows: bool, text: &str, args: &[Value]) -> Answer<Vec<Vec<Value>>> {
        let asked = Message::Sql { call, rows, text: text.to_owned(), args: args.to_vec() };
        let got = self.asked(&asked)?;
        if let Message::SqlDone { rows: given, .. } = got {
            Ok(given)
        } else {
            Err(PluginError::external("the database answered SQL with statistics"))
        }
    }
    fn statistics(&mut self, call: u64, asked: &Asked) -> Answer<Vec<u8>> {
        let got = self.asked(&Message::Statistics { call, asked: asked.clone() })?;
        if let Message::StatisticsDone { payload, .. } = got {
            Ok(payload)
        } else {
            Err(PluginError::external("the database answered statistics with rows"))
        }
    }
}

impl<W: Write> Pipes<W> {
    /// `asked` sent, and its answer, SQL_DONE or STATISTICS_DONE, waited for.
    /// An answer already read, as a look for a cancel reads ahead and keeps
    /// what it finds in the backlog, is taken from there first.
    fn asked(&mut self, asked: &Message) -> Answer<Message> {
        self.send(asked).map_err(|e| PluginError::external(&e.to_string()))?;
        let ahead = self.backlog.iter().position(is_answer).and_then(|at| self.backlog.remove(at));
        if let Some(answer) = ahead {
            return answered(answer);
        }
        loop {
            let Some(m) = self.read() else {
                return Err(PluginError::external("the database closed the pipe"));
            };
            if is_answer(&m) {
                return answered(m);
            }
            if let Message::Cancel { call: other } = m {
                self.cancelled.push(other);
            } else {
                self.backlog.push_back(m);
            }
        }
    }
}

/// Whether `m` answers what a call asked: SQL_DONE, STATISTICS_DONE or ERROR.
fn is_answer(m: &Message) -> bool {
    matches!(m, Message::SqlDone { .. } | Message::StatisticsDone { .. } | Message::Error { .. })
}

/// `m`, an answer, as what the call that asked is given.
fn answered(m: Message) -> Answer<Message> {
    if let Message::Error { state, message, .. } = m { Err(PluginError { state, message }) } else { Ok(m) }
}

/// Serves `plugin` on the process's standard input and output, until the
/// database shuts it down.
///
/// # Errors
///
/// If a pipe fails, or the thread reading the input cannot be started.
/// Also if the database sends a frame longer than the limit HELLO gave,
/// or one that is no message.
pub fn serve(plugin: Plugin) -> std::io::Result<()> {
    serve_on(plugin, std::io::stdin(), std::io::stdout())
}

/// Serves `plugin`, reading `input` and writing `output`.
///
/// # Errors
///
/// As `serve`.
pub fn serve_on(mut plugin: Plugin, input: impl Read + Send + 'static, output: impl Write) -> std::io::Result<()> {
    let from = super::input::messages(input)?;
    let mut pipes = Pipes { from, to: output, backlog: VecDeque::new(), cancelled: Vec::new(), failed: None };
    let mut limits = Limits::default();
    while let Some(m) = pipes.next() {
        match m {
            Message::Hello(h) => {
                limits = Limits { max_message_bytes: h.max_message_bytes, max_call_bytes: h.max_call_bytes, memory_bytes: h.memory_bytes };
                pipes.send(&welcome(&plugin, &h))?;
            }
            Message::Call(c) => {
                pipes.cancelled.clear();
                let answer = called(&mut plugin, &mut pipes, limits, &c);
                pipes.send(&answer)?;
            }
            Message::Settings(told) => plugin.settings = told,
            Message::Shutdown => return Ok(()),
            Message::Welcome(_)
            | Message::Result { .. }
            | Message::Error { .. }
            | Message::Cancel { .. }
            | Message::Sql { .. }
            | Message::SqlDone { .. }
            | Message::Statistics { .. }
            | Message::StatisticsDone { .. } => {}
        }
    }
    pipes.failed.map_or(Ok(()), |why| Err(std::io::Error::other(why)))
}

/// WELCOME of `hello`. It gives protocol 1, what it takes of what the host
/// offers, and the kinds `plugin` serves.
pub(super) fn welcome(plugin: &Plugin, hello: &Hello) -> Message {
    let taken = [BATCH, SQL_CAPABILITY, CANCEL_CAPABILITY, SETTINGS_CAPABILITY];
    let capabilities = hello.capabilities.iter().filter(|c| taken.contains(&c.as_str())).cloned().collect();
    Message::Welcome(Welcome {
        protocol: 1,
        name: hello.extension.clone(),
        version: plugin.version.clone(),
        capabilities,
        kinds: plugin.kinds(),
    })
}

/// The answer of `c`, RESULT or ERROR. An answer longer than the limits
/// allow is an ERROR of SQLSTATE 38T04, as the database would refuse it.
pub(super) fn called(plugin: &mut Plugin, link: &mut dyn Link, limits: Limits, c: &Call) -> Message {
    let told = std::mem::take(&mut plugin.settings);
    let mut cx = Cx { call: c.call, link, limits, settings: &told };
    let got = dispatch::answer(plugin, &mut cx, (c.kind, c.op, &c.object), &c.payload);
    plugin.settings = told;
    let most = [limits.max_message_bytes, limits.max_call_bytes].into_iter().filter(|m| *m > 0).min();
    let too_long = |p: &Vec<u8>| most.is_some_and(|m| u64::try_from(p.len()).unwrap_or(u64::MAX).saturating_add(RESULT_OVERHEAD) > m);
    let refused = |state: String, message: String| Message::Error { call: c.call, state, message };
    match got {
        Ok(payload) => {
            if too_long(&payload) {
                refused(TOO_LONG.to_string(), "the answer is longer than the database takes".to_owned())
            } else {
                Message::Result { call: c.call, payload }
            }
        }
        Err(e) => refused(e.state, e.message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D279. An answer a look for a cancel
    /// read ahead, and kept in the backlog behind another message, is the
    /// answer the call that asks next is given, not lost while the call
    /// waits on a pipe that has nothing more.
    #[test]
    fn an_answer_read_ahead_is_taken_from_the_backlog() {
        let (send, from) = std::sync::mpsc::channel();
        send.send(Ok(Message::StatisticsDone { call: 1, payload: vec![7] })).unwrap();
        send.send(Ok(Message::Shutdown)).unwrap();
        drop(send);
        let mut pipes = Pipes { from, to: Vec::new(), backlog: VecDeque::new(), cancelled: Vec::new(), failed: None };
        assert!(!pipes.cancelled(1), "no cancel was read");
        assert_eq!(pipes.backlog.len(), 2, "both read ahead");
        assert_eq!(pipes.statistics(1, &Asked::Index("S.I".into())).unwrap(), vec![7]);
        assert!(matches!(pipes.next(), Some(Message::Shutdown)), "the rest of the backlog stays in order");
    }
}
