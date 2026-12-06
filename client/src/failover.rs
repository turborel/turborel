//! \[DESIGN\] Connecting as `Settings` say, to one of several servers
//! (RULES.md D201). Each host is tried in the order given, or in an order
//! chosen at random for each connection under `LoadBalance::Random`. Each
//! address a host's name resolves to is tried in turn, every step within
//! the connect timeout. A server reached, logged in to and of the role the
//! settings ask (`role.rs`) is kept. Another is left and the next tried.
//! No server kept, the failure says why each was not. A refusal not to be
//! retried, SQLSTATE 08T01, ends the connecting at once (RULES.md D2486).
//! A round that kept none, a host refusing as its database is opened
//! again, SQLSTATE 08T02, is made again within the connect timeout
//! (`failover/again.rs`, RULES.md D2918). A node of a cluster that does
//! not write the range the settings name sends the connection on to the
//! node that does, SQLSTATE 08T03, which is tried next
//! (`failover/sent.rs`, RULES.md D3610).

pub(crate) mod again;
mod sent;

pub(crate) use sent::{host_of, sent_on};

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::net::{SocketAddr, ToSocketAddrs};
use std::time::{Duration, Instant};

use turborel::error::{Code, SqlError, SqlState};
use turborel_protocol::Failure;

use crate::agent::Connected;
#[cfg(not(feature = "scram"))]
use crate::connection::Password;
use crate::connection::{Mechanism, Result, Trust, in_the_clear};
use crate::mechanism::Certificate;
use crate::role::{Role, role};
use crate::settings::{ChannelBinding, Host, LoadBalance, Settings, TargetRole, TlsMode, invalid};
use crate::target::{Target, log_in};
use crate::timeouts::{Timeouts, io_failed};
use crate::told::{APPLICATION, Offer};

/// \[DESIGN\] The multiplier of the generator that orders hosts at random
/// (Knuth's MMIX linear congruential generator).
const MULTIPLIER: u64 = 6_364_136_223_846_793_005;
/// \[DESIGN\] Its increment (MMIX's).
const INCREMENT: u64 = 1_442_695_040_888_963_407;
/// \[DESIGN\] The high bits of its state taken for each draw, the low
/// bits of a linear congruential generator being the weakest.
const DRAW_SHIFT: u32 = 33;
/// \[DESIGN\] The most times one connection is sent on to another node,
/// as a node sends a client to the writer its range's claim names
/// (RULES.md D3924). The first send reaches the writer the claim named
/// as the node answered. A second is needed only if a new writer claimed
/// the range while the client connected, and no node claims twice within
/// one connect, as a claim follows the opening of the range from a
/// checkpoint, many round trips long. So two sends reach any writer
/// that stays for one connect, and a third would only chase one that
/// does not.
pub(crate) const SENDS: u32 = 2;

/// What gives the ways to reach a host, each with what it is called.
type Targets<'a> = dyn Fn(&Host) -> Vec<(String, Result<Target>)> + 'a;

/// A seed of the system's randomness, by the standard library alone. It
/// is a hasher of random keys, finished over nothing.
fn seed() -> u64 {
    RandomState::new().build_hasher().finish()
}

/// `items` in an order drawn from `seed` (Fisher and Yates, as Durstenfeld
/// gives it). Each order is as likely, for a seed drawn at random.
pub(crate) fn shuffle<T>(items: &mut [T], seed: u64) {
    let mut state = seed;
    for i in (1..items.len()).rev() {
        state = state.wrapping_mul(MULTIPLIER).wrapping_add(INCREMENT);
        let bound = u64::try_from(i).unwrap_or(u64::MAX).saturating_add(1);
        let drawn = (state >> DRAW_SHIFT).checked_rem(bound).unwrap_or(0);
        items.swap(i, usize::try_from(drawn).unwrap_or(0));
    }
}

/// What proves the user, as the settings say.
enum Proof {
    Trust(Trust),
    #[cfg(not(feature = "scram"))]
    Password(Password),
    Certificate(Certificate),
    #[cfg(feature = "scram")]
    Scram(Box<crate::scram::Scram>),
}

impl Proof {
    /// Whether it binds its exchange to a TLS channel, as SCRAM alone does.
    fn binds(&self) -> bool {
        match self {
            Proof::Trust(_) | Proof::Certificate(_) => false,
            #[cfg(not(feature = "scram"))]
            Proof::Password(_) => false,
            #[cfg(feature = "scram")]
            Proof::Scram(_) => true,
        }
    }

    fn mechanism(&mut self) -> &mut dyn Mechanism {
        match self {
            Proof::Trust(m) => m,
            #[cfg(not(feature = "scram"))]
            Proof::Password(m) => m,
            Proof::Certificate(m) => m,
            #[cfg(feature = "scram")]
            Proof::Scram(m) => m.as_mut(),
        }
    }
}

/// Why the server at `at` was not kept, `failure`.
fn why(at: &str, failure: &Failure) -> String {
    format!("{at}: {}", failure.message)
}

impl Settings {
    /// A connection to the first server, of the hosts in the order the
    /// settings say, that can be reached, logs the user in and is of the
    /// role asked.
    ///
    /// # Errors
    ///
    /// A server's refusal not to be retried, SQLSTATE 08T01, as it told it,
    /// no host after it tried (RULES.md D2486). Else the one server's
    /// failure, if there was one, the round of the hosts made again while
    /// one refuses as its database is opened again and the connect timeout
    /// allows (RULES.md D2918). Else SQLSTATE 08001,
    /// saying why each was not kept, of the last one's SQLSTATE where
    /// that was a refusal of the user (class 28). SQLSTATE 28000 before
    /// any connection, for a channel binding required by a mechanism that
    /// binds none. SQLSTATE 08001 before any connection, for an
    /// `application_name` past a connection attribute's bounds (RULES.md
    /// D3532).
    pub fn connect(&self) -> Result<Connected> {
        self.offer().bounded()?;
        let began = Instant::now();
        let mut wait = Duration::ZERO;
        loop {
            let round = Instant::now();
            let tried = match self.round() {
                Ok(Ok(connection)) => return Ok(connection),
                Ok(Err(tried)) => tried,
                Err(failure) => return Err(failure),
            };
            wait = again::pause(wait, round.elapsed());
            if !again::again(&tried, (began.elapsed(), wait), self.connect_timeout) {
                return Err(none_kept(tried));
            }
            std::thread::sleep(wait);
        }
    }

    /// One round of the hosts, in the order the settings say: a connection
    /// kept, or each failure in turn, or a refusal not to be retried.
    ///
    /// # Errors
    ///
    /// A refusal not to be retried, SQLSTATE 08T01, or a failure of the
    /// settings' TLS.
    fn round(&self) -> Result<std::result::Result<Connected, Vec<(String, Failure)>>> {
        let mut hosts = self.hosts.clone();
        if self.load_balance == LoadBalance::Random {
            shuffle(&mut hosts, seed());
        }
        // A local socket uses no TLS, so settings of local hosts alone
        // need no authority trusted, whatever the mode (RULES.md D3210).
        let tls = if hosts.iter().any(|host| matches!(host, Host::Tcp(..))) || self.range.is_some() { self.tls_config()? } else { None };
        let targets = |host: &Host| Settings::targets(host, self.tls.server_name.as_ref(), tls.as_ref());
        let mut tried: Vec<(String, Failure)> = Vec::new();
        for host in &hosts {
            for (at, target) in targets(host) {
                match target.and_then(|t| self.attempt(host, &t)).or_else(|failure| self.sent(failure, &targets)) {
                    Ok(connection) => return Ok(Ok(connection)),
                    // [EXTENSION] Not to be retried, here or at the next host (RULES.md D2486).
                    Err(failure) if not_retried(&failure) => return Err(failure),
                    Err(failure) => tried.push((at, failure)),
                }
            }
        }
        Ok(Err(tried))
    }

    /// \[EXTENSION\] A connection to the node `failure` sends it on to, if
    /// it is a refusal of SQLSTATE 08T03 naming one, sent on again as far
    /// as `SENDS` times; else `failure` (RULES.md D3610). The node is
    /// reached over its `targets`, as a host of the settings is.
    fn sent(&self, failure: Failure, targets: &Targets<'_>) -> Result<Connected> {
        let mut failure = failure;
        for _ in 0..SENDS {
            let Some(host) = sent_on(&failure).and_then(|address| host_of(&address)) else { return Err(failure) };
            for (_, target) in targets(&host) {
                match target.and_then(|t| self.attempt(&host, &t)) {
                    Ok(connection) => return Ok(connection),
                    Err(next) => failure = next,
                }
            }
        }
        Err(failure)
    }

    /// The TLS the settings' mode makes, if any.
    #[cfg(feature = "tls")]
    fn tls_config(&self) -> Result<Option<std::sync::Arc<rustls::ClientConfig>>> {
        crate::tls::modes::config(self.tls_mode, &self.tls)
    }

    /// None, as without the feature `tls` only `disable` and `prefer` are
    /// taken. Another mode, as `verify-full`, the default, is refused,
    /// saying how to go on (RULES.md D3213).
    #[cfg(not(feature = "tls"))]
    fn tls_config(&self) -> Result<Option<()>> {
        match self.tls_mode {
            TlsMode::Disable | TlsMode::Prefer => Ok(None),
            TlsMode::Require | TlsMode::VerifyCa | TlsMode::VerifyFull => Err(invalid(&format!(
                "[DESIGN] tls_mode {} uses TLS, which a client built without the feature `tls` has not: build it with `tls`, or \
                 choose tls_mode disable knowingly",
                self.tls_mode.word()
            ))),
        }
    }

    /// The targets of `host`, each named. That is its local socket, or each
    /// address its name resolves to, over TLS as `tls` says, the server's
    /// certificate of the name `server_name`, else the host's.
    #[cfg(feature = "tls")]
    fn targets(
        host: &Host,
        server_name: Option<&String>,
        tls: Option<&std::sync::Arc<rustls::ClientConfig>>,
    ) -> Vec<(String, Result<Target>)> {
        let Host::Tcp(name, port) = host else { return Settings::local(host) };
        let server = server_name.unwrap_or(name).clone();
        let secured = |a: SocketAddr| tls.map_or(Target::Tcp(a), |config| Target::Tls(a, server.clone(), std::sync::Arc::clone(config)));
        addresses(name, *port).into_iter().map(|(at, a)| (at, a.map(secured))).collect()
    }

    /// The targets of `host`, each named, over plain TCP.
    #[cfg(not(feature = "tls"))]
    fn targets(host: &Host, _: Option<&String>, _: Option<&()>) -> Vec<(String, Result<Target>)> {
        let Host::Tcp(name, port) = host else { return Settings::local(host) };
        addresses(name, *port).into_iter().map(|(at, a)| (at, a.map(Target::Tcp))).collect()
    }

    /// The target of a local `host`.
    fn local(host: &Host) -> Vec<(String, Result<Target>)> {
        let Host::Local(path) = host else { return Vec::new() };
        vec![(path.display().to_string(), Target::local(path))]
    }

    /// What proves the user at `host` over `target`, its channel bound as
    /// `binding_for` says (RULES.md D3212).
    fn proof(&self, host: &Host, target: &Target) -> Result<Proof> {
        let password = self.password_for(host);
        let proof = match password {
            #[cfg(feature = "scram")]
            Some(p) => {
                let binding = self.binding_for((true, target.is_tls()));
                Proof::Scram(Box::new(crate::scram::Scram::new(&p).channel_binding(binding).with_cache(&self.key_cache)))
            }
            #[cfg(not(feature = "scram"))]
            Some(p) => Proof::Password(Password(p)),
            None => {
                if self.tls.presents() {
                    Proof::Certificate(Certificate)
                } else {
                    Proof::Trust(Trust)
                }
            }
        };
        let bound = self.binding_for((proof.binds(), target.is_tls())) == ChannelBinding::Require;
        if bound && !(proof.binds() && target.is_tls()) {
            let e = SqlError::new(Code::Connection, "[DESIGN] channel binding is required: SCRAM over TLS alone binds one")
                .with_state(SqlState::INVALID_AUTHORIZATION);
            return Err(Failure::from(&e));
        }
        Ok(proof)
    }

    /// A connection to `host` over `target`, logged in and of the role
    /// asked. Under `TlsMode::Prefer` it is over plain TCP if TLS cannot be
    /// begun.
    fn attempt(&self, host: &Host, target: &Target) -> Result<Connected> {
        let timeouts = Timeouts { connect: self.connect_timeout, read: None };
        let (target, opened) = match self.tls_mode {
            TlsMode::Prefer => target.opened_preferring(timeouts.connect)?,
            TlsMode::Disable | TlsMode::Require | TlsMode::VerifyCa | TlsMode::VerifyFull => {
                (target.clone(), target.opened(timeouts.connect)?)
            }
        };
        let mut proof = self.proof(host, &target)?;
        if target.is_plain_tcp() {
            in_the_clear(proof.mechanism())?;
        }
        let mut connection = log_in(&target, opened, (&self.user, proof.mechanism()), (timeouts, self.offer()))?;
        self.of_role(&mut connection)?;
        Ok(connection)
    }

    /// What a connection of the settings asks for as it opens. That is every
    /// capability but compression, and the program's name, if given, as
    /// the connection attribute APPLICATION (RULES.md D191, D202). It names
    /// the database, if the settings name one (RULES.md D1550), the role,
    /// if they name one (RULES.md D2605), and the range of a cluster, if
    /// they name one (RULES.md D3610).
    fn offer(&self) -> Offer {
        let mut offer = Offer { database: self.database.clone(), role: self.role.clone(), ..Offer::default() };
        // [EXTENSION] A range named, a node that does not write it sends
        // the connection on (RULES.md D3610).
        if let Some(range) = self.range {
            offer = offer.range(range);
        }
        match &self.application_name {
            Some(name) => offer.attribute(APPLICATION, name),
            None => offer,
        }
    }

    /// Refuses `connection`, ended, if its server is not of the role the
    /// settings ask (SQLSTATE 08001).
    fn of_role(&self, connection: &mut Connected) -> Result<()> {
        let wanted = match self.target {
            TargetRole::Any => return Ok(()),
            TargetRole::ReadWrite => Role::ReadWrite,
            TargetRole::ReadOnly => Role::ReadOnly,
        };
        let found = role(connection)?;
        if found == wanted {
            return Ok(());
        }
        Err(invalid(&format!("[DESIGN] the server is {}, and {} is asked", found.describe(), wanted.describe())))
    }
}

/// Each address `name` resolves to at `port`, named, or why none.
fn addresses(name: &str, port: u16) -> Vec<(String, Result<SocketAddr>)> {
    match (name, port).to_socket_addrs() {
        Ok(found) => found.map(|a| (format!("{name} ({a})"), Ok(a))).collect(),
        Err(e) => vec![(format!("{name}:{port}"), Err(io_failed("resolve the name", &e)))],
    }
}

/// \[EXTENSION\] Whether `failure` refuses the connection not to be
/// retried, SQLSTATE 08T01, so no other host is tried and it is given as
/// the server told it (RULES.md D2486).
pub(crate) fn not_retried(failure: &Failure) -> bool {
    failure.sqlstate == SqlState::REFUSED_NOT_RETRIED.as_str()
}

/// The failure of a connection none of `tried` gave.
fn none_kept(mut tried: Vec<(String, Failure)>) -> Failure {
    if tried.len() == 1
        && let Some((_, failure)) = tried.pop()
    {
        return failure;
    }
    let refused = tried.last().is_some_and(|(_, f)| f.sqlstate.starts_with("28"));
    let state = if refused { SqlState::INVALID_AUTHORIZATION } else { SqlState::UNABLE_TO_CONNECT };
    let reasons: Vec<String> = tried.iter().map(|(at, f)| why(at, f)).collect();
    let msg = if reasons.is_empty() {
        "[DESIGN] no server is named".to_owned()
    } else {
        format!("[DESIGN] no server was kept: {}", reasons.join("; "))
    };
    Failure::from(&SqlError::new(Code::Connection, msg).with_state(state))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::failed;

    /// Verifies: [DESIGN] RULES.md D201. Hosts ordered at random are each
    /// host once, in an order the seed decides, the same for the same
    /// seed. Different seeds give different orders. One host or none
    /// stays as it is.
    #[test]
    fn hosts_are_shuffled_by_their_seed() {
        let hosts: Vec<u32> = (0..8).collect();
        let order = |seed: u64| {
            let mut h = hosts.clone();
            shuffle(&mut h, seed);
            h
        };
        let mut sorted = order(7);
        sorted.sort_unstable();
        assert_eq!(sorted, hosts);
        assert_eq!(order(7), order(7));
        let orders: std::collections::BTreeSet<Vec<u32>> = (0..16).map(order).collect();
        assert!(orders.len() > 8, "{orders:?}");
        let mut one = [1_u8];
        shuffle(&mut one, 3);
        shuffle(&mut [0_u8; 0], 3);
        assert_eq!(one, [1_u8]);
        assert_ne!(seed(), seed(), "each seed the system's own");
    }

    /// Verifies: [DESIGN] RULES.md D3212. A password's SCRAM over TLS the
    /// mode verifies is made to require its binding, and over TLS the mode
    /// does not verify to prefer one. A binding named is taken over either.
    #[cfg(all(feature = "tls", feature = "scram"))]
    #[test]
    fn a_password_over_verified_tls_requires_its_binding() {
        use crate::settings::Options;
        let config = crate::tls::config(rustls::RootCertStore::empty()).unwrap();
        let target = Target::Tls(SocketAddr::from(([127, 0, 0, 1], 1)), "localhost".to_owned(), config);
        let binding = |query: &str| {
            let settings = Settings::resolve_in(&Options::from_uri(&format!("turborel://ann:pw@h/?{query}")).unwrap(), |_| None).unwrap();
            let Ok(Proof::Scram(scram)) = settings.proof(&settings.hosts[0], &target) else { panic!("SCRAM, as a password is given") };
            scram.binding()
        };
        assert_eq!(binding("tls_mode=verify-full"), ChannelBinding::Require);
        assert_eq!(binding("tls_mode=require"), ChannelBinding::Prefer);
        assert_eq!(binding("tls_mode=require&channel_binding=require"), ChannelBinding::Require);
        assert_eq!(binding("channel_binding=disable"), ChannelBinding::Disable);
    }

    /// Verifies: [DESIGN] RULES.md D201. Of one server tried, its own
    /// failure is given. Of several, SQLSTATE 08001 names each and why,
    /// or 28000 where the last refused the user. Of none, 08001.
    #[test]
    fn no_server_kept_says_why_each_was_not() {
        let lost = failed("[DESIGN] cannot connect");
        let refused = Failure::from(&SqlError::new(Code::Connection, "no").with_state(SqlState::INVALID_AUTHORIZATION));
        assert_eq!(none_kept(vec![("a".to_owned(), refused.clone())]).sqlstate, "28000");
        let both = none_kept(vec![("a".to_owned(), refused.clone()), ("b".to_owned(), lost.clone())]);
        assert_eq!(both.sqlstate, "08001");
        assert!(both.message.contains("a: no") && both.message.contains("b: cannot connect"), "{}", both.message);
        assert_eq!(none_kept(vec![("b".to_owned(), lost), ("a".to_owned(), refused)]).sqlstate, "28000");
        assert_eq!(none_kept(Vec::new()).sqlstate, "08001");
    }
}
