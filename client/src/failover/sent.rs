//! \[EXTENSION\] A connection a node of a cluster sends on to the node that
//! writes its range (RULES.md D3610). The node refuses it with SQLSTATE
//! 08T03, the address of the writer the Error's detail, a host and a port
//! as CLUSTER.ADDRESS names it, an IPv6 address in brackets.

use turborel::error::SqlState;
use turborel_protocol::Failure;

use crate::settings::Host;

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
}
