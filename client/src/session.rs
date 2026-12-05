//! \[DESIGN\] What a connection asks of its session beyond statements, as
//! the server granted it (RULES.md D185). That is the session's settings as
//! the server last told them (D190), the notices it sent (D187), the log
//! position of the last commit (D194), a ping (D189), a reset or a change
//! of user (D189), the attributes each request carries (D191), and a
//! Query of several statements (D192).

use std::io::{Read, Write};

use turborel_protocol::capability::{CHANGE_USER, MULTI_STATEMENT, PING, QUERY_ATTRIBUTES, RESET, ROLE};
use turborel_protocol::{Attributes, Capabilities, Failure, Notice, Reply, Request};

use crate::connection::{Connection, Outcome, Result, failed};
use crate::mechanism::Mechanism;
use crate::told::NoticeHandler;

/// What a Query of several statements gave, each statement's outcome, in
/// order, and the failure of the one that stopped it, if one did.
#[derive(Debug, Clone)]
pub struct Ran {
    /// The outcomes of the statements that ran, in order.
    pub outcomes: Vec<Outcome>,
    /// The failure of the statement that stopped the rest, if one did.
    pub failure: Option<Failure>,
}

impl<S: Read + Write> Connection<S> {
    /// What the server granted of what the connection asked for.
    pub fn granted(&self) -> Capabilities {
        self.told.granted
    }

    /// A connection failure, unless `ok` or the server granted `name`.
    pub(crate) fn needs(&self, ok: bool, name: &str) -> Result<()> {
        if ok || self.told.granted.has(name) {
            return Ok(());
        }
        Err(failed(&format!("[DESIGN] the server did not grant {name}")))
    }

    /// \[DESIGN\] The value of the session's setting `name`, as the server
    /// last told it, with no round trip (RULES.md D190). The settings are
    /// SESSION.TIME_ZONE, TRANSACTION.ISOLATION and any a session may set,
    /// and AUTHORIZATION, SCHEMA, READ_ONLY, SERVER_READ_ONLY, CATALOG,
    /// OWNER and SERVER_VERSION. It is none if the server told none of that
    /// name, as a server not granting `status` tells none.
    pub fn setting(&self, name: &str) -> Option<&str> {
        self.told.settings.get(name).map(String::as_str)
    }

    /// Every setting the server told, by name.
    pub fn settings(&self) -> impl Iterator<Item = (&str, &str)> {
        self.told.settings.iter().map(|(name, value)| (name.as_str(), value.as_str()))
    }

    /// \[DESIGN\] `handler` takes each notice the server sends from now on,
    /// as it comes, before the reply of the statement that raised it
    /// (RULES.md D187). With none, they are kept (`take_notices`).
    pub fn set_notice_handler(&mut self, handler: Option<NoticeHandler>) {
        self.told.handler = handler;
    }

    /// Takes the notices kept, with no handler set.
    pub fn take_notices(&mut self) -> Vec<Notice> {
        std::mem::take(&mut self.told.notices)
    }

    /// \[DESIGN\] The log position of the last commit the server told of,
    /// once granted `commit-position` (RULES.md D194). Set it as
    /// REPLICATION.READ_AFTER on a replica's session, and that session's
    /// statements read what the commit made.
    pub fn commit_position(&self) -> Option<u64> {
        self.told.position
    }

    /// \[DESIGN\] The rows the last statement inserted, updated, deleted or
    /// merged, as GET DIAGNOSTICS ROW_COUNT gives them, or the rows the
    /// last query returned, once all were read (RULES.md D197). It is told
    /// once `row-counts` is granted.
    pub fn rows_affected(&self) -> Option<u64> {
        self.told.completed.as_ref()?.rows
    }

    /// \[DESIGN\] The server's time for the last statement, in
    /// microseconds, once granted `row-counts` (RULES.md D240). It runs from
    /// when a worker began its request until its completion was ready, so
    /// neither the network nor the client is in it. A cursor's is summed
    /// over its Execute and fetches. It comes with the time its request
    /// waited for a worker, before the whole, and the time it waited for
    /// locks, among it.
    pub fn server_time(&self) -> Option<turborel_protocol::Timing> {
        self.told.completed.as_ref()?.time
    }

    /// \[DESIGN\] The identity values the last INSERT generated, in the
    /// order of its rows, as SQL writes them, once granted
    /// `generated-values` (RULES.md D198). There are none of another
    /// statement, of an INSERT that gave the column its values, or of one
    /// whose table has no identity column. A trigger's statements' own are
    /// never among them.
    pub fn last_generated(&self) -> &[String] {
        self.told.completed.as_ref().map_or(&[], |c| c.generated.as_slice())
    }

    /// \[DESIGN\] Each condition the last statement raised and completed
    /// with, once granted `conditions` (RULES.md D187). They are the
    /// warnings of class 01 and the conditions of class 02 its routines
    /// signalled, and the one it completed with.
    pub fn conditions(&self) -> &[Failure] {
        self.told.completed.as_ref().map_or(&[], |c| c.conditions.as_slice())
    }

    /// The conditions of `conditions`, taken, so a program that tells
    /// them after each statement tells each once.
    pub fn take_conditions(&mut self) -> Vec<Failure> {
        self.told.completed.as_mut().map(|c| std::mem::take(&mut c.conditions)).unwrap_or_default()
    }

    /// \[DESIGN\] `attributes` carried by each Query and Execute from now
    /// on, read in SQL by QUERY_ATTRIBUTE(name) (RULES.md D191).
    /// `traceparent` is the request's trace context, which the server's
    /// record of a slow statement carries. None, for none.
    ///
    /// # Errors
    ///
    /// A connection failure if `query-attributes` was not granted, for
    /// attributes not none, or if they are past their bounds, nothing sent
    /// and the connection kept (RULES.md D3532).
    pub fn set_query_attributes(&mut self, attributes: Attributes) -> Result<()> {
        self.needs(attributes.is_empty(), QUERY_ATTRIBUTES)?;
        if !turborel_protocol::attributes_bounded(&attributes) {
            return Err(failed(&crate::told::unbounded("query")));
        }
        self.told.attributes = attributes;
        Ok(())
    }

    /// \[DESIGN\] Whether the server answers, with no worker of its taken
    /// (RULES.md D189).
    ///
    /// # Errors
    ///
    /// A connection failure, if `ping` is not granted or the server is gone.
    pub fn ping(&mut self) -> Result<()> {
        self.needs(false, PING)?;
        self.send(&Request::Ping)?;
        match self.receive()? {
            Reply::Pong => Ok(()),
            Reply::Error(failure) => Err(self.failed(failure)),
            Reply::Lob(_)
            | Reply::Challenge(_)
            | Reply::Ready { .. }
            | Reply::Prepared { .. }
            | Reply::Description(_)
            | Reply::Rows(_)
            | Reply::Suspended
            | Reply::Complete(_)
            | Reply::Notice(_)
            | Reply::Status { .. }
            | Reply::Debug(_)
            | Reply::Event(_) => Err(self.lose("[DESIGN] the server sent no Pong")),
        }
    }

    /// \[DESIGN\] Puts the session back to its state at login (RULES.md
    /// D189). Its transaction is rolled back. Its prepared statements,
    /// cursors, temporary tables and settings are gone. Its user and cancel
    /// key are kept. Statements prepared before are of no use after.
    ///
    /// # Errors
    ///
    /// A connection failure, if `reset` is not granted or the server is
    /// gone.
    pub fn reset(&mut self) -> Result<()> {
        self.needs(false, RESET)?;
        self.completed(&Request::Reset).map(drop)
    }

    /// \[DESIGN\] The connection authenticated again as `user` by
    /// `mechanism` (RULES.md D189). Its session is renewed as that user's,
    /// as `reset` renews it, under a new cancel key. It begins with the
    /// user's default role (RULES.md D2603).
    ///
    /// # Errors
    ///
    /// The server's refusal, which closes the connection. A connection
    /// failure, if `change-user` is not granted or the server is gone.
    pub fn change_user(&mut self, user: &str, mechanism: &mut dyn Mechanism) -> Result<()> {
        self.change_user_as(user, mechanism, None)
    }

    /// \[EXTENSION\] The connection authenticated again as `change_user`
    /// does, its new session setting the role `role`, if given, as SET ROLE
    /// of it would (RULES.md D2606).
    ///
    /// # Errors
    ///
    /// As `change_user`'s; SQLSTATE 0P000 if no role `role` is granted to
    /// the user or to PUBLIC, which closes the connection. A connection
    /// failure, if `role` is given and the capability `role` is not granted.
    pub fn change_user_as(&mut self, user: &str, mechanism: &mut dyn Mechanism, role: Option<&str>) -> Result<()> {
        self.needs(false, CHANGE_USER)?;
        self.needs(role.is_none(), ROLE)?;
        let (name, initial) = (mechanism.name().to_owned(), mechanism.initial());
        self.send(&Request::ChangeUser { user: user.to_owned(), mechanism: name, initial, role: role.map(str::to_owned) })?;
        loop {
            match self.receive()? {
                Reply::Challenge(challenge) => {
                    let answer = mechanism.answer(&challenge)?;
                    self.send(&Request::Answer(answer))?;
                }
                Reply::Ready { authorization, key, capabilities: _, server } => {
                    mechanism.ready()?;
                    (self.authorization, self.server, self.key) = (authorization, server, Some(key));
                    return Ok(());
                }
                Reply::Error(failure) => return Err(self.failed(failure)),
                Reply::Prepared { .. }
                | Reply::Description(_)
                | Reply::Rows(_)
                | Reply::Suspended
                | Reply::Complete(_)
                | Reply::Lob(_)
                | Reply::Notice(_)
                | Reply::Status { .. }
                | Reply::Pong
                | Reply::Debug(_)
                | Reply::Event(_) => return Err(self.lose("[DESIGN] the server sent no Ready")),
            }
        }
    }

    /// \[DESIGN\] Runs `sql`, several statements, in one request (RULES.md
    /// D192). The server splits it as `Splitter` does and runs each in
    /// order. Under `set_autocommit` each ends its transaction. The first
    /// that fails stops the rest.
    ///
    /// # Errors
    ///
    /// A connection failure, if `multi-statement` is not granted or the
    /// server is gone.
    pub fn query_many(&mut self, sql: &str) -> Result<Ran> {
        self.needs(false, MULTI_STATEMENT)?;
        let attributes = self.told.attributes();
        self.send(&Request::Query { sql: sql.to_owned(), ends: self.autocommit, attributes, multi: true })?;
        let mut ran = Ran { outcomes: Vec::new(), failure: None };
        loop {
            match self.outcome() {
                Ok((outcome, more)) => {
                    ran.outcomes.push(outcome);
                    if !more {
                        return Ok(ran);
                    }
                }
                Err(failure) => {
                    if self.is_lost() {
                        return Err(failure);
                    }
                    ran.failure = Some(failure);
                    return Ok(ran);
                }
            }
        }
    }

    /// One statement's outcome of a Query of several, and whether another
    /// statement's replies follow.
    fn outcome(&mut self) -> Result<(Outcome, bool)> {
        let columns = match self.receive()? {
            Reply::Complete(completed) => {
                let more = completed.more;
                return Ok((Outcome::Done(completed), more));
            }
            Reply::Description(columns) => columns,
            Reply::Error(failure) => return Err(self.failed(failure)),
            Reply::Lob(_)
            | Reply::Challenge(_)
            | Reply::Ready { .. }
            | Reply::Prepared { .. }
            | Reply::Rows(_)
            | Reply::Suspended
            | Reply::Notice(_)
            | Reply::Status { .. }
            | Reply::Pong
            | Reply::Debug(_)
            | Reply::Event(_) => return Err(self.lose("[DESIGN] the server sent no result")),
        };
        let mut rows = Vec::new();
        loop {
            match self.receive()? {
                Reply::Rows(batch) => rows.extend(batch),
                Reply::Complete(completed) => return Ok((Outcome::Rows { columns, rows }, completed.more)),
                Reply::Error(failure) => return Err(self.failed(failure)),
                Reply::Lob(_)
                | Reply::Challenge(_)
                | Reply::Ready { .. }
                | Reply::Prepared { .. }
                | Reply::Description(_)
                | Reply::Suspended
                | Reply::Notice(_)
                | Reply::Status { .. }
                | Reply::Pong
                | Reply::Debug(_)
                | Reply::Event(_) => return Err(self.lose("[DESIGN] the server broke off its rows")),
            }
        }
    }
}
