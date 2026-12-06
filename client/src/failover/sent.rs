//! \[EXTENSION\] A connection a node of a cluster sends on to the node that
//! writes its range (RULES.md D3610). The node refuses it with SQLSTATE
//! 08T03, the address of the writer the Error's detail, a host and a port
//! as CLUSTER.ADDRESS names it, an IPv6 address in brackets. A client
//! follows such refusals in a row as far as `SENDS` times (RULES.md
//! D4050).

use turborel::error::SqlState;
use turborel_protocol::Failure;

use crate::settings::Host;

/// \[EXTENSION\] The most times one connection is sent on in a row, as a
/// node sends a client to the writer its range's claim names (RULES.md
/// D4050). Each refusal names the writer of the claim in force as the node
/// asked, so a send past the first is needed only for a claim made while
/// the client went to the node named. One change of writer can make two
/// claims, as two standbys may both take a range and the later claim wins
/// (D3743), and the next change waits until the new writer has been silent
/// twice the view timeout, far longer than a connect's sends. So three
/// sends reach the writer through a change of two claims, and a fourth
/// would chase a writer that does not stay for one connect.
pub(crate) const SENDS: u32 = 3;

/// \[EXTENSION\] The address `failure` sends the connection on to, if it is
/// a refusal of SQLSTATE 08T03 naming one.
pub(crate) fn sent_on(failure: &Failure) -> Option<String> {
    if failure.sqlstate != SqlState::RANGE_ELSEWHERE.as_str() {
        return None;
    }
    failure.diagnostics.as_ref().and_then(|told| told.detail.clone()).filter(|address| !address.is_empty())
}

/// \[EXTENSION\] The host of `address`, a name or an address and a port,
/// an IPv6 address in brackets, if it is one.
pub(crate) fn host_of(address: &str) -> Option<Host> {
    let (name, port) = address.rsplit_once(':')?;
    let port = port.parse::<u16>().ok()?;
    let name = name.strip_prefix('[').and_then(|bare| bare.strip_suffix(']')).unwrap_or(name);
    (!name.is_empty()).then(|| Host::Tcp(name.to_owned(), port))
}

/// \[EXTENSION\] What a connection refused with `failure` comes to, sent
/// on as each refusal of SQLSTATE 08T03 names, as far as `SENDS` times in
/// a row (RULES.md D3610, D4050). `at` connects to an address, none if it
/// cannot be reached as one. The last refusal is given past the sends, or
/// a refusal that sends nowhere.
pub(crate) fn followed<T>(failure: Failure, mut at: impl FnMut(&str) -> Option<Result<T, Failure>>) -> Result<T, Failure> {
    let mut failure = failure;
    for _ in 0..SENDS {
        let Some(outcome) = sent_on(&failure).and_then(|address| at(&address)) else { return Err(failure) };
        match outcome {
            Ok(done) => return Ok(done),
            Err(next) => failure = next,
        }
    }
    Err(failure)
}

#[cfg(test)]
mod tests {
    use super::*;
    use turborel::error::{Code, SqlError};

    /// Verifies: [EXTENSION] RULES.md D3610. A refusal of SQLSTATE 08T03
    /// sends a connection on to the address its detail names, and no other
    /// refusal does. The address is a host and a port, an IPv6 address in
    /// brackets; one of no port is none.
    #[test]
    fn a_refusal_sends_a_connection_on_to_the_writer() {
        let told = |state: SqlState| Failure::from(&SqlError::new(Code::Connection, "x").with_state(state).with_detail("w1:7422"));
        assert_eq!(sent_on(&told(SqlState::RANGE_ELSEWHERE)).as_deref(), Some("w1:7422"));
        assert_eq!(sent_on(&told(SqlState::CONNECTION_REJECTED)), None);
        assert_eq!(sent_on(&told(SqlState::RANGE_ELSEWHERE).plain()), None, "no detail");
        assert_eq!(host_of("w1:7422"), Some(Host::Tcp("w1".into(), 7422)));
        assert_eq!(host_of("[::1]:7500"), Some(Host::Tcp("::1".into(), 7500)));
        assert_eq!(host_of("w1"), None);
        assert_eq!(host_of(":7422"), None);
    }

    /// A refusal sending a connection on to `to`, or one sending it nowhere
    /// if `to` is empty.
    fn sends_to(to: &str) -> Failure {
        let refused = SqlError::new(Code::Connection, "elsewhere").with_state(SqlState::RANGE_ELSEWHERE);
        Failure::from(&if to.is_empty() { refused } else { refused.with_detail(to) })
    }

    /// Verifies: [EXTENSION] RULES.md D3610, D4050. A range whose writer
    /// changes twice during one connect is reached. The first node names
    /// w1, which the first standby's claim replaced, so w1 names w2, which
    /// the later standby's claim replaced, so w2 names w3, the writer, in
    /// three sends. A fourth refusal is given as it is, its node not
    /// tried, and a refusal naming nothing, or no address, ends the sends.
    #[test]
    fn a_connection_is_sent_on_through_a_change_of_two_claims() {
        let chain = |last: &'static str| {
            move |address: &str| -> Option<Result<String, Failure>> {
                let next = match address {
                    "w1:7422" => "w2:7422",
                    "w2:7422" => "w3:7422",
                    "w3:7422" if last == "w3:7422" => return Some(Ok(address.to_owned())),
                    "w3:7422" => "w4:7422",
                    "w4:7422" => return Some(Ok(address.to_owned())),
                    _ => return None,
                };
                Some(Err(sends_to(next)))
            }
        };
        assert_eq!(followed(sends_to("w1:7422"), chain("w3:7422")).unwrap(), "w3:7422", "two claims in one connect");
        let past = followed(sends_to("w1:7422"), chain("w4:7422")).unwrap_err();
        assert_eq!(sent_on(&past).as_deref(), Some("w4:7422"), "a fourth send is not made");
        assert!(followed(sends_to(""), chain("w3:7422")).is_err(), "a refusal naming nothing");
        assert_eq!(sent_on(&followed(sends_to("lost:1"), chain("w3:7422")).unwrap_err()).as_deref(), Some("lost:1"));
    }
}
