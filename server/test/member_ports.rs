//! The ports the tests give the members of replica groups
//! (`turborel_test_support::ports`, RULES.md D3230).

use std::net::{Ipv4Addr, Ipv6Addr, TcpListener};

use turborel_test_support::ports::{FIRST_PORT, claims_place_of, ports, release};

/// The first port the system gives a listener or a connection of port 0
/// from on Linux, the lowest of the three platforms'.
const SYSTEM_RANGE: u16 = 32_768;

/// Verifies: [DESIGN] RULES.md D3230, D3231. The ports given are distinct,
/// below the system's range, and held on both loopback addresses until
/// released, so no other socket binds them meanwhile, whichever address
/// `localhost` names. Released, each is free to listen on, and no port is
/// given twice in a process. Each lies in a place the process claims, and
/// stays so once released, so no other test process gives it.
/// Regression test (R-TEST-7): a process gave ports from a place its
/// number chose, which another process's number could choose too, and a
/// member stopped and started again on its port found it taken by that
/// process, "Address already in use".
#[test]
fn member_ports_are_held_on_both_addresses_until_released() {
    let given = ports(3);
    let mut seen = given.clone();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen.len(), 3, "distinct");
    assert!(given.iter().all(|p| (FIRST_PORT..SYSTEM_RANGE).contains(p)), "{given:?}");
    for port in &given {
        assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, *port)).is_err(), "{port} held on 127.0.0.1");
        assert!(TcpListener::bind((Ipv6Addr::LOCALHOST, *port)).is_err(), "{port} held on ::1, or no ::1 here");
        assert!(claims_place_of(*port), "{port} of a place the process claims");
        release(*port);
        assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, *port)).is_ok(), "{port} free once released");
        assert!(claims_place_of(*port), "{port} of a place the process claims still");
    }
    assert!(ports(2).iter().all(|p| !given.contains(p)), "never given twice");
    assert!(!claims_place_of(FIRST_PORT.wrapping_sub(1)), "below the range, no place");
}
