//! Unit tests of the roles a certificate names and of what a link takes
//! by them (RULES.md R-TEST-1, D3760, D3761).

use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use turborel_replication::Lsn;
use turborel_replication::service::CopyPoint;
use turborel_test_support::tls::{Pki, node_certificate, pki};

use super::*;

/// What a certificate `authority` issued, naming `uris`, names.
fn roles_of(authority: &Pki, name: &str, uris: &[&str]) -> Roles {
    let uris: Vec<String> = uris.iter().map(|u| (*u).to_owned()).collect();
    let identity = node_certificate(authority, name, &uris);
    Roles::of(&CertificateDer::from_pem_file(&identity.chain).unwrap())
}

/// The roles `named`.
fn named(roles: &[CertifiedRole]) -> Roles {
    Roles::Named(roles.iter().copied().collect())
}

/// A link's admission of an asker naming `roles` and binding `peer`, of a
/// node bound to every range, CLOSED if `closed`.
fn admitting(roles: Roles, peer: Binding, closed: bool) -> Admission {
    Admission { bindings: Bindings { own: Binding::Every, peer }, roles, closed }
}

/// Range 1 alone.
fn one() -> Binding {
    Binding::Ranges(BTreeSet::from([1]))
}

/// One request of each kind, of group 1.
fn every_request() -> Vec<Request> {
    vec![
        Request::Status { group: 1 },
        Request::Create { group: 1 },
        Request::Claim { group: 1, nonce: 7, address: "c1:7400".into(), link: String::new() },
        Request::Append { group: 1, epoch: 1, nonce: 7, records: Vec::new() },
        Request::Sync { group: 1, through: Lsn(1), view: 1 },
        Request::Read { group: 1, from: Lsn(1), most: 1 },
        Request::Floor { group: 1, through: Lsn(1) },
        Request::Pin { group: 1, holder: 7 },
        Request::Unpin { group: 1, holder: 7 },
        Request::Get { group: 1, name: "n".into(), offset: 0, most: 1 },
        Request::List { group: 1, prefix: String::new() },
        Request::Size { group: 1, name: "n".into() },
        Request::CreateAt { group: 1, base: Lsn(5) },
        Request::Drop { group: 1 },
        Request::Follow { group: 1, holder: 7, address: "f1:7432".into() },
        Request::Followers { group: 1, nonce: 7 },
        Request::Copy { group: 1, to: 1, point: CopyPoint::End },
        Request::Restore { group: 1, point: CopyPoint::Position(Lsn(4)), order: vec![1; 32] },
        Request::Ordered { group: 1, order: vec![1; 32] },
    ]
}

/// Verifies: [EXTENSION] RULES.md D3761. A certificate naming no role
/// serves as any. One naming roles serves as those alone, its scheme and
/// names of any case, other URIs and range names passed over. A name of
/// the scheme that is no role serves as nothing more, and DER that is no
/// certificate serves as nothing.
#[test]
fn a_certificate_serves_as_the_roles_it_names() {
    let authority = pki("roles-of");
    assert_eq!(roles_of(&authority, "none", &["turborel:range:1"]), Roles::Every);
    let two = roles_of(&authority, "two", &["turborel:role:compute", "TURBOREL:ROLE:Follower", "turborel:range:1"]);
    assert_eq!(two, named(&[CertifiedRole::Compute, CertifiedRole::Follower]));
    assert!(two.grants(CertifiedRole::Follower) && !two.grants(CertifiedRole::Log));
    let wrong = roles_of(&authority, "wrong", &["turborel:role:writer", "turborel:role:"]);
    assert_eq!(wrong, named(&[]));
    assert!(!wrong.grants(CertifiedRole::Pages));
    assert_eq!(Roles::of(&[0x30, 0x03, 0x02, 0x01]), named(&[]), "no certificate");
    for role in CertifiedRole::ALL {
        assert_eq!(role_named(&role.name().to_uppercase()), Some(role));
    }
}

/// Verifies: [EXTENSION] RULES.md D3761. Each request is asked by the
/// roles of the table and no other: a compute node's claims, appends and
/// syncs, a page node's makes groups, at a base too, drops them and tells
/// floors, and the reads of a range's state, log and objects are a
/// compute node's, a follower's and, of the log, a page node's. Verifies:
/// [EXTENSION] RULES.md D3880. STATUS is a log node's too. A
/// member's link is a log node's alone. Verifies: [EXTENSION] RULES.md
/// D3601, D3603. CREATEAT and DROP are a page node's alone. Verifies:
/// [EXTENSION] RULES.md D3740, D3741, D3742. FOLLOW is a follower's
/// alone, and FOLLOWERS and a part's link a compute node's, the writer's.
/// Verifies: [EXTENSION] RULES.md D3730. COPY is a compute node's alone,
/// and refused unless the asker binds both the range and its copy.
/// Verifies: [EXTENSION] RULES.md D3750. RESTORE is a compute node's
/// alone, and ORDERED, a claim by a restore's order, a page node's.
#[test]
fn each_request_is_asked_by_the_roles_of_its_table() {
    use CertifiedRole::{Compute, Follower, Log, Pages};
    let expected: [(&str, &[CertifiedRole]); 19] = [
        ("STATUS", &[Log, Compute, Follower, Pages]),
        ("CREATE", &[Pages]),
        ("CLAIM", &[Compute]),
        ("APPEND", &[Compute]),
        ("SYNC", &[Compute]),
        ("READ", &[Compute, Follower, Pages]),
        ("FLOOR", &[Pages]),
        ("PIN", &[Compute, Follower]),
        ("UNPIN", &[Compute, Follower]),
        ("GET", &[Compute, Follower]),
        ("LIST", &[Compute, Follower]),
        ("SIZE", &[Compute, Follower]),
        ("CREATEAT", &[Pages]),
        ("DROP", &[Pages]),
        ("FOLLOW", &[Follower]),
        ("FOLLOWERS", &[Compute]),
        ("COPY", &[Compute]),
        ("RESTORE", &[Compute]),
        ("ORDERED", &[Pages]),
    ];
    assert_eq!(every_request().len(), expected.len(), "one request of each kind");
    for (request, (name, askers)) in every_request().iter().zip(expected) {
        assert_eq!(asked(request), (name, askers), "{request:?}");
        for role in CertifiedRole::ALL {
            let refused = admitting(named(&[role]), one(), true).request(request);
            assert_eq!(refused.is_none(), askers.contains(&role), "{name} of {role:?}: {refused:?}");
        }
    }
    assert_eq!(MEMBER_ASKERS.1, &[Log]);
    assert!(admitting(named(&[Log]), Binding::Every, true).member(1).is_none());
    let compute = admitting(named(&[Compute]), one(), true).member(1).unwrap();
    assert!(compute.contains("role log alone"), "{compute}");
    assert_eq!(PART_ASKERS.1, &[Compute]);
    for role in CertifiedRole::ALL {
        let refused = admitting(named(&[role]), one(), true).part(1);
        assert_eq!(refused.is_none(), role == Compute, "a part's link of {role:?}: {refused:?}");
    }
    let other = admitting(named(&[Compute]), one(), true).part(2).unwrap();
    assert!(other.contains("other ranges than range 2"), "{other}");
    let copy = admitting(named(&[Compute]), one(), false).request(&Request::Copy { group: 1, to: 2, point: CopyPoint::End }).unwrap();
    assert!(copy.contains("other ranges than range 2"), "OPEN, a copy's range is bound too: {copy}");
}

/// Verifies: [EXTENSION] RULES.md D4080, D3730. CLOSED, a COPY is taken of
/// a compute node's certificate binding the range copied alone, as the
/// copy makes the new range, and by the MC/DC pairs of its conditions it
/// is refused if the certificate does not bind the range copied (against
/// one that does), if it names another role than compute, if the node's
/// own certificate does not bind the new range, or if the node is OPEN,
/// where both ranges are bound as before. A copy of a range as itself is
/// checked as the range copied. The asker gains no other request of the
/// new range.
#[test]
fn closed_a_copy_is_taken_of_a_certificate_binding_the_range_copied() {
    use CertifiedRole::{Compute, Follower, Pages};
    let copy = |group: u64| Request::Copy { group, to: 2, point: CopyPoint::End };
    assert_eq!(admitting(named(&[Compute]), one(), true).request(&copy(1)), None, "the range copied bound");
    let source = admitting(named(&[Compute]), one(), true).request(&copy(3)).unwrap();
    assert!(source.contains("the node asking binds it to other ranges than range 3"), "{source}");
    for role in [Follower, Pages] {
        let other = admitting(named(&[role]), one(), true).request(&copy(1)).unwrap();
        assert!(other.contains("COPY is asked by a node of role compute alone"), "{role:?}: {other}");
    }
    let own = Admission { bindings: Bindings { own: one(), peer: one() }, roles: named(&[Compute]), closed: true };
    let refused = own.request(&copy(1)).unwrap();
    assert!(refused.contains("this node's certificate binds it to other ranges than range 2"), "{refused}");
    let open = admitting(named(&[Compute]), one(), false).request(&copy(1)).unwrap();
    assert!(open.contains("the node asking binds it to other ranges than range 2"), "OPEN: {open}");
    let itself = Request::Copy { group: 3, to: 3, point: CopyPoint::End };
    assert!(admitting(named(&[Compute]), one(), true).request(&itself).is_some(), "a range not bound copied as itself");
    let read = admitting(named(&[Compute]), one(), true).request(&Request::Read { group: 2, from: Lsn(1), most: 1 }).unwrap();
    assert!(read.contains("other ranges than range 2"), "no right to the new range: {read}");
}

/// Verifies: [EXTENSION] RULES.md D3788, D3761. A range link is a
/// compute node's alone, of a range both certificates bind.
#[test]
fn a_range_link_is_a_compute_nodes_of_a_range_bound() {
    use CertifiedRole::Compute;
    assert_eq!(SPAN_ASKERS.1, &[Compute]);
    for role in CertifiedRole::ALL {
        let refused = admitting(named(&[role]), one(), true).span(1);
        assert_eq!(refused.is_none(), role == Compute, "a range link of {role:?}: {refused:?}");
    }
    let unbound = admitting(named(&[Compute]), one(), true).span(2).unwrap();
    assert!(unbound.contains("other ranges than range 2"), "{unbound}");
}

/// Verifies: [EXTENSION] RULES.md D3760, D3761. What a link takes, by the
/// MC/DC pairs of its conditions. A role the request is asked by, named,
/// passes OPEN (pair one, against a role not named, refused OPEN or
/// CLOSED). CLOSED, a certificate naming no role is refused, which OPEN
/// takes (pair two). CLOSED, an asker whose every role that asks acts for
/// ranges and that binds no range is refused (pair three), passing if it
/// binds a range, or if a role that asks does not act for ranges, a page
/// node's. A range neither end binds is refused after the role passes.
#[test]
fn a_link_takes_a_request_of_a_named_role_and_closed_a_bound_range() {
    use CertifiedRole::{Compute, Follower, Pages};
    let status = Request::Status { group: 1 };
    let claim = Request::Claim { group: 1, nonce: 7, address: "c1:7400".into(), link: String::new() };
    assert_eq!(admitting(named(&[Compute]), Binding::Every, false).request(&claim), None, "pair one, named, OPEN");
    for closed in [false, true] {
        let refused = admitting(named(&[Pages]), Binding::Every, closed).request(&claim).unwrap();
        assert!(refused.contains("CLAIM is asked by a node of role compute alone"), "{refused}");
    }
    assert_eq!(admitting(Roles::Every, Binding::Every, false).request(&claim), None, "pair two, OPEN");
    let unnamed = admitting(Roles::Every, one(), true).request(&claim).unwrap();
    assert!(unnamed.contains("names no role"), "{unnamed}");
    let unbound = admitting(named(&[Compute, Follower]), Binding::Every, true).request(&status).unwrap();
    assert!(unbound.contains("of role compute or follower, binds no range"), "{unbound}");
    assert_eq!(admitting(named(&[Compute]), one(), true).request(&status), None, "pair three, bound");
    assert_eq!(admitting(named(&[Compute, Pages]), Binding::Every, true).request(&status), None, "a page node's role asks");
    assert_eq!(admitting(named(&[Pages]), Binding::Every, true).request(&Request::Floor { group: 9, through: Lsn(1) }), None);
    let other = admitting(named(&[Compute]), one(), true).request(&Request::Read { group: 2, from: Lsn(1), most: 1 }).unwrap();
    assert!(other.contains("other ranges than range 2"), "{other}");
    assert_eq!(Admission::OPEN.request(&claim), None);
    assert_eq!(Admission::OPEN.member(4), None);
}

/// The certificate the operator's chapter makes for compute node 1 with
/// a standard authority's tools, its subject alternative names
/// `DNS:compute1, URI:turborel:role:compute, URI:turborel:range:1`.
const ISSUED_ELSEWHERE: &str = "-----BEGIN CERTIFICATE-----
MIIB6DCCAY+gAwIBAgIUOuWRKBkEcl0dcTgEG6FNGKIKc1EwCgYIKoZIzj0EAwIw
FTETMBEGA1UEAwwKY2x1c3Rlci1jYTAeFw0yNjEyMDYwMDQ5NTNaFw0yNzEyMDYw
MDQ5NTNaMBMxETAPBgNVBAMMCGNvbXB1dGUxMFkwEwYHKoZIzj0CAQYIKoZIzj0D
AQcDQgAERZ6XU2k2pvZwtky7ruhR7N+ZtlFvMkva8Jjf1Dk34Q7toP1n19vF47Ww
/WjoslSs2Z3RiJ1WvbbBg/de1BsoBaOBvjCBuzAMBgNVHRMBAf8EAjAAMA4GA1Ud
DwEB/wQEAwIHgDAdBgNVHSUEFjAUBggrBgEFBQcDAQYIKwYBBQUHAwIwPAYDVR0R
BDUwM4IIY29tcHV0ZTGGFXR1cmJvcmVsOnJvbGU6Y29tcHV0ZYYQdHVyYm9yZWw6
cmFuZ2U6MTAdBgNVHQ4EFgQUb/g5nGjqADF3WlHiH7lbHLccQx8wHwYDVR0jBBgw
FoAUIIfGV2yYVtty4udqfhwGArLFlTkwCgYIKoZIzj0EAwIDRwAwRAIgGu9yfL0I
/xx2yt79b/yvRdWNZR4eS01qbr5nR7Glm/kCICsfaV2hao+4UMyNrebQ8U6IrD8C
+MFYdLHiqtVTnrFJ
-----END CERTIFICATE-----
";

/// Verifies: [EXTENSION] RULES.md D3761. A certificate a standard
/// authority issued from the extension lines the operator's chapter
/// gives serves as a compute node bound to range 1 alone, so the lines
/// are ones the node reads as the chapter says.
#[test]
fn a_certificate_issued_from_the_chapters_lines_serves_as_they_say() {
    let der = CertificateDer::from_pem_slice(ISSUED_ELSEWHERE.as_bytes()).unwrap();
    assert_eq!(Roles::of(&der), named(&[CertifiedRole::Compute]));
    assert_eq!(Binding::of(&der), one());
}

/// Verifies: [EXTENSION] RULES.md D3880. The writer of any range is asked
/// of a log node by a compute node's or a follower's certificate bound to
/// another range, CLOSED, and by a page node's or a log node's, so any
/// node sends a client on to the writer. A READ of that range is refused
/// still, by the asker's binding, and a STATUS of a range the node's own
/// certificate does not bind is refused by the node's own (the MC/DC pair
/// of `own_refused` under a request of any range). A compute node's
/// naming no range is refused STATUS still, CLOSED.
///
/// Regression test (R-TEST-7). STATUS was bound to the asker's ranges, so
/// a compute node asked for another range's connection was refused the
/// writer's address and the client was refused rather than sent on.
#[test]
fn the_writer_of_any_range_is_asked_by_any_node() {
    use CertifiedRole::{Compute, Follower, Log, Pages};
    let status = Request::Status { group: 2 };
    for role in [Compute, Follower, Pages, Log] {
        assert_eq!(admitting(named(&[role]), one(), true).request(&status), None, "STATUS of range 2 by {role:?}");
    }
    let read = Request::Read { group: 2, from: Lsn(1), most: 1 };
    assert!(admitting(named(&[Compute]), one(), true).request(&read).unwrap().contains("the node asking"));
    let own = Admission { bindings: Bindings { own: one(), peer: Binding::Every }, roles: named(&[Log]), closed: true };
    assert!(own.request(&status).unwrap().contains("this node's certificate"), "the node's own binding");
    assert_eq!(own.request(&Request::Status { group: 1 }), None, "a range its own binds");
    let unnamed = admitting(named(&[Compute]), Binding::Every, true).request(&status).unwrap();
    assert!(unnamed.contains("binds no range"), "{unnamed}");
}

/// Verifies: [EXTENSION] RULES.md D3881. A CLAIM, APPEND or SYNC refused
/// a page node's certificate is taken as its seed, by the MC/DC pairs of
/// the conditions: a seed's request of a page node of a range both ends
/// bind is a seed (against a request no seed asks, a CREATE or a READ,
/// pair one), against an asker serving as no page node, a follower's
/// (pair two), and against a range the asker's certificate does not bind
/// (pair three). A compute node's claim is no seed, as it is taken.
#[test]
fn a_page_nodes_claim_append_and_sync_are_taken_only_as_a_seed() {
    use CertifiedRole::{Compute, Follower, Pages};
    let claim = Request::Claim { group: 1, nonce: 7, address: String::new(), link: String::new() };
    let append = Request::Append { group: 1, epoch: 1, nonce: 7, records: Vec::new() };
    let sync = Request::Sync { group: 1, through: Lsn(1), view: 1 };
    let pages = admitting(named(&[Pages]), one(), true);
    for request in [&claim, &append, &sync] {
        assert!(pages.request(request).is_some() && pages.seeding(request), "{request:?}");
    }
    assert!(!pages.seeding(&Request::Read { group: 1, from: Lsn(1), most: 1 }), "pair one");
    assert!(!pages.seeding(&Request::Create { group: 1 }), "pair one");
    assert!(!admitting(named(&[Follower]), one(), true).seeding(&claim), "pair two");
    assert!(!pages.seeding(&Request::Claim { group: 2, nonce: 7, address: String::new(), link: String::new() }), "pair three");
    assert!(admitting(named(&[Pages]), Binding::Every, true).seeding(&claim), "a page node's naming no range binds every one");
    assert!(admitting(named(&[Compute]), one(), true).request(&claim).is_none());
    let seeding = every_request().iter().filter(|r| asked_by_seed(r)).count();
    assert_eq!(seeding, 3, "CLAIM, APPEND and SYNC alone");
}
