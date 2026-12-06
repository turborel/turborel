//! \[EXTENSION\] Node certificates that name a role, checked at each
//! request (RULES.md D3761), and the setting that takes only certificates
//! naming what their holder may do (CLUSTER.CERTIFICATES, RULES.md D3760).
//!
//! A certificate whose subject alternative names hold a uniform resource
//! identifier `turborel:role:NAME` serves its holder as a node of that
//! role, NAME one of `log`, `pages`, `compute` and `follower`, of any case,
//! and one naming several serves as each. A log, page or compute node
//! takes a request only of a node whose certificate names a role that
//! asks it (`asked`, `Admission::span`), so a range's compute certificate
//! opens no member link of a log group and sends no FLOOR, and a page
//! node's claims a range only to seed it and opens no range link. The
//! table is the one the operator's chapter prints.
//!
//! | Request | Asked by |
//! |---|---|
//! | a member's link of a log group | log |
//! | STATUS, of any range | log, compute, follower, pages |
//! | READ | compute, follower, pages |
//! | CREATE, CREATEAT, DROP, FLOOR | pages |
//! | CLAIM, APPEND, SYNC | compute, and pages to seed a range no writer claimed |
//! | PIN, UNPIN, GET, LIST, SIZE | compute, follower |
//! | FOLLOW | follower |
//! | FOLLOWERS | compute |
//! | COPY, RESTORE | compute |
//! | ORDERED | pages, of a range its compute node ordered restored |
//! | a part's link of a writer's query | compute |
//! | a range link of a spanning database | compute |
//!
//! With CLUSTER.CERTIFICATES OPEN a certificate naming no role serves as
//! any, and one naming no range serves every range, as each did before.
//! CLOSED, the default, takes neither: the certificate of the node asking
//! must name a role, and if each role it asks by is a compute node's or a
//! follower's, which act for ranges they are given, it must name its
//! ranges too. A node so closed takes no plain link, so with
//! REPLICATION.TLS OFF it refuses to start, saying how to open it. Each
//! node checks its own certificate the same way as it starts.
//!
//! A request kind added later takes its row here and its arm in `asked`.
//! CREATEAT and DROP, which make a range at a position and drop one, are
//! asked by the pages role alone, as CREATE is (RULES.md D3601, D3603).
//! A follower tells the log nodes it takes parts with FOLLOW, and the
//! writer asks them which followers do with FOLLOWERS and sends each a
//! part's link (RULES.md D3740, D3741, D3742). A follower with
//! CLUSTER.STANDBY ON claims its range and writes it once its writer falls
//! silent (RULES.md D3743), so it asks as a compute node too, and its own
//! certificate must name both roles as it starts. A compute node asks a
//! page node with COPY to make one range a copy of another (RULES.md
//! D3730). OPEN, the asker's certificate must bind both ranges. CLOSED,
//! it must name the compute role and bind the range copied, and the new
//! range need only be one the page node's own certificate binds, as the
//! copy is what makes that range and gives the asker no right over it
//! (`Admission::derives`, RULES.md D4080). It asks one
//! with RESTORE to restore its range in place, and the page node then
//! claims the range by ORDERED, which the log node takes only by the order
//! the compute node gave it (`roles/ordered.rs`, RULES.md D3750). That is
//! the one claim of a range in use a page node's certificate is taken for.
//! A writer of a range of a spanning database opens a range link to the
//! writer of another range to run a branch of a transaction there, so that
//! link is asked by the compute role alone (RULES.md D3788).
//!
//! STATUS tells a range's claim, whose address is where its writer takes
//! clients, and any node of the cluster asks it to send a client on to
//! the writer of a range it does not write (RULES.md D3610). So STATUS is
//! asked of any range, whatever ranges the asker's certificate binds, and
//! by a log node too, which serves clients as any node does (RULES.md
//! D3880). The node's own certificate still binds it, as a node bound to
//! other ranges holds no group of the range.
//!
//! A page node seeding a range claims it, appends the restore's records
//! and syncs them (RULES.md D3600), which are a compute node's requests.
//! A page node's certificate binding the range is taken for them only as
//! a seed (`Admission::seeding`), which the hub takes only of a range no
//! writer has claimed and only under the claim the seed took through it
//! (`roles/seeds.rs`, RULES.md D3881).

use std::collections::BTreeSet;

use turborel::db::Database;
use turborel::error::{Code, Result, SqlError};
use turborel_replication::service::Request;

use super::bound::{Binding, Bindings, own_binds, unbound};
use crate::replication::own_certificate;
use crate::settings;
use crate::settings::cluster::{CERTIFICATES, OPEN};

/// \[EXTENSION\] What begins the uniform resource identifier by which a
/// node's certificate names a role it serves as, as `turborel:role:compute`.
/// Its scheme is matched as RFC 3986 §3.1 says, whatever its case.
pub const ROLE_URI: &str = "turborel:role:";

/// \[EXTENSION\] A role a node's certificate may name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CertifiedRole {
    /// A log node, a member of every range's group.
    Log,
    /// A page node, keeping ranges in a store.
    Pages,
    /// A compute node, writing a range.
    Compute,
    /// A follower, reading a range without writing it.
    Follower,
}

impl CertifiedRole {
    /// \[EXTENSION\] Every role, in order.
    pub const ALL: [CertifiedRole; 4] = [CertifiedRole::Log, CertifiedRole::Pages, CertifiedRole::Compute, CertifiedRole::Follower];

    /// \[EXTENSION\] What a certificate calls it after `ROLE_URI`.
    pub fn name(self) -> &'static str {
        match self {
            CertifiedRole::Log => "log",
            CertifiedRole::Pages => "pages",
            CertifiedRole::Compute => "compute",
            CertifiedRole::Follower => "follower",
        }
    }

    /// Whether it acts for the ranges it is given alone, so a certificate
    /// of it must name them while CLUSTER.CERTIFICATES is CLOSED.
    fn acts_for_ranges(self) -> bool {
        match self {
            CertifiedRole::Compute | CertifiedRole::Follower => true,
            CertifiedRole::Log | CertifiedRole::Pages => false,
        }
    }
}

/// The role `name` names, of any case.
fn role_named(name: &str) -> Option<CertifiedRole> {
    CertifiedRole::ALL.into_iter().find(|r| r.name().eq_ignore_ascii_case(name))
}

/// What follows `ROLE_URI` in `uri`, if it begins so.
fn named(uri: &str) -> Option<&str> {
    let scheme = uri.get(..ROLE_URI.len()).filter(|s| s.eq_ignore_ascii_case(ROLE_URI))?;
    uri.get(scheme.len()..)
}

/// \[EXTENSION\] The roles a certificate serves its holder as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Roles {
    /// It names none, so its holder serves as any while the cluster is
    /// OPEN, and as none while it is CLOSED.
    Every,
    /// The roles it names. A name that is no role serves as none, so a
    /// certificate whose names cannot be read serves as nothing.
    Named(BTreeSet<CertifiedRole>),
}

impl Roles {
    /// \[EXTENSION\] The roles the certificate `der` names.
    pub fn of(der: &[u8]) -> Roles {
        let Some(uris) = crate::tls::uri_names(der) else { return Roles::Named(BTreeSet::new()) };
        let names: Vec<&str> = uris.iter().filter_map(|u| named(u)).collect();
        if names.is_empty() {
            return Roles::Every;
        }
        Roles::Named(names.into_iter().filter_map(role_named).collect())
    }

    /// \[EXTENSION\] Whether its holder serves as `role`.
    pub fn grants(&self, role: CertifiedRole) -> bool {
        match self {
            Roles::Every => true,
            Roles::Named(roles) => roles.contains(&role),
        }
    }
}

/// \[EXTENSION\] What `request` is called and the roles that ask it, the
/// table of the module's doc.
pub fn asked(request: &Request) -> (&'static str, &'static [CertifiedRole]) {
    use CertifiedRole::{Compute, Follower, Log, Pages};
    match request {
        Request::Status { .. } => ("STATUS", &[Log, Compute, Follower, Pages]),
        Request::Read { .. } => ("READ", &[Compute, Follower, Pages]),
        Request::Create { .. } => ("CREATE", &[Pages]),
        Request::CreateAt { .. } => ("CREATEAT", &[Pages]),
        Request::Drop { .. } => ("DROP", &[Pages]),
        Request::Floor { .. } => ("FLOOR", &[Pages]),
        Request::Claim { .. } => ("CLAIM", &[Compute]),
        Request::Append { .. } => ("APPEND", &[Compute]),
        Request::Sync { .. } => ("SYNC", &[Compute]),
        Request::Pin { .. } => ("PIN", &[Compute, Follower]),
        Request::Unpin { .. } => ("UNPIN", &[Compute, Follower]),
        Request::Get { .. } => ("GET", &[Compute, Follower]),
        Request::List { .. } => ("LIST", &[Compute, Follower]),
        Request::Size { .. } => ("SIZE", &[Compute, Follower]),
        Request::Follow { .. } => ("FOLLOW", &[Follower]),
        Request::Followers { .. } => ("FOLLOWERS", &[Compute]),
        Request::Copy { .. } => ("COPY", &[Compute]),
        Request::Restore { .. } => ("RESTORE", &[Compute]),
        Request::Ordered { .. } => ("ORDERED", &[Pages]),
    }
}

/// Whether `request` is asked of any range, whatever ranges the asker's
/// certificate binds: STATUS, by which any node finds a range's writer to
/// send a client on to it (RULES.md D3880).
fn of_any_range(request: &Request) -> bool {
    match request {
        Request::Status { .. } => true,
        Request::Create { .. }
        | Request::CreateAt { .. }
        | Request::Drop { .. }
        | Request::Floor { .. }
        | Request::Claim { .. }
        | Request::Append { .. }
        | Request::Sync { .. }
        | Request::Read { .. }
        | Request::Pin { .. }
        | Request::Unpin { .. }
        | Request::Get { .. }
        | Request::List { .. }
        | Request::Size { .. }
        | Request::Follow { .. }
        | Request::Followers { .. }
        | Request::Copy { .. }
        | Request::Restore { .. }
        | Request::Ordered { .. } => false,
    }
}

/// \[EXTENSION\] Whether `request` is one a page node's seed asks of the
/// log nodes, a compute node's otherwise: the seed's claim, its appends
/// and its syncs (RULES.md D3881).
pub fn asked_by_seed(request: &Request) -> bool {
    match request {
        Request::Claim { .. } | Request::Append { .. } | Request::Sync { .. } => true,
        Request::Status { .. }
        | Request::Create { .. }
        | Request::CreateAt { .. }
        | Request::Drop { .. }
        | Request::Floor { .. }
        | Request::Read { .. }
        | Request::Pin { .. }
        | Request::Unpin { .. }
        | Request::Get { .. }
        | Request::List { .. }
        | Request::Size { .. }
        | Request::Follow { .. }
        | Request::Followers { .. }
        | Request::Copy { .. }
        | Request::Restore { .. }
        | Request::Ordered { .. } => false,
    }
}

/// \[EXTENSION\] The roles that open a member's link of a log group.
pub const MEMBER_ASKERS: (&str, &[CertifiedRole]) = ("a member's link", &[CertifiedRole::Log]);

/// \[EXTENSION\] The roles that open a part's link to a follower, its
/// range's writer's.
pub const PART_ASKERS: (&str, &[CertifiedRole]) = ("a part's link", &[CertifiedRole::Compute]);

/// \[EXTENSION\] The roles that open a range link to a range's writer,
/// another writer's of its spanning database (RULES.md D3788).
pub const SPAN_ASKERS: (&str, &[CertifiedRole]) = ("a range link", &[CertifiedRole::Compute]);

/// \[EXTENSION\] What a link secured by TLS is taken for: the ranges its
/// two ends' certificates bind, the roles the asker's names, and whether
/// the node is CLOSED.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Admission {
    /// The ranges both ends' certificates bind.
    pub bindings: Bindings,
    /// The roles the certificate of the node asking names.
    pub roles: Roles,
    /// Whether CLUSTER.CERTIFICATES is CLOSED.
    pub closed: bool,
}

impl Admission {
    /// \[EXTENSION\] That of a plain link of an OPEN node, which takes
    /// every request.
    pub const OPEN: Admission = Admission { bindings: Bindings::OPEN, roles: Roles::Every, closed: false };

    /// \[EXTENSION\] Why `request` is refused over the link, if it is,
    /// of each group it acts on, a copy's range among them (RULES.md
    /// D3730). A request of any range is refused for a range the node's
    /// own certificate does not bind alone, not the asker's (RULES.md
    /// D3880).
    pub fn request(&self, request: &Request) -> Option<String> {
        let (what, askers) = asked(request);
        let group = request.group();
        if of_any_range(request) {
            return self.role_refused(what, askers).or_else(|| self.bindings.own_refused(group));
        }
        if let Some((source, made)) = self.derives(request) {
            return self.refused((what, askers), source).or_else(|| self.bindings.own_refused(made));
        }
        request.groups().into_iter().find_map(|each| self.refused((what, askers), each))
    }

    /// \[EXTENSION\] The range `request` is asked of and the new range it
    /// makes from it, if it is a COPY asked of a CLOSED node (RULES.md
    /// D4080). The right to a range carries the right to derive a new range
    /// from it, so the asker's certificate is checked for the range copied
    /// alone, its role and both ends' bindings, and the new range by the
    /// node's own certificate. The page node makes the copy only as a
    /// range no node keeps, makes or drops (`pages/copied.rs`), and the
    /// asker gains no right to the new range, whose every later request is
    /// checked as any range's. OPEN, both ranges are checked as before.
    fn derives(&self, request: &Request) -> Option<(u64, u64)> {
        let Request::Copy { group, to, .. } = request else { return None };
        self.closed.then_some((*group, *to))
    }

    /// \[EXTENSION\] Whether `request`, which `request` refuses, is taken
    /// as a page node's seed: a CLAIM, APPEND or SYNC asked by a
    /// certificate serving as a page node, of a range both ends' bind. The
    /// hub then takes it only as `roles/seeds.rs` says (RULES.md D3881).
    pub fn seeding(&self, request: &Request) -> bool {
        asked_by_seed(request) && self.refused((asked(request).0, &[CertifiedRole::Pages]), request.group()).is_none()
    }

    /// \[EXTENSION\] Why a member's link of `group` is refused, if it is.
    pub fn member(&self, group: u64) -> Option<String> {
        self.refused(MEMBER_ASKERS, group)
    }

    /// \[EXTENSION\] Why a part's link of `group` is refused, if it is.
    pub fn part(&self, group: u64) -> Option<String> {
        self.refused(PART_ASKERS, group)
    }

    /// \[EXTENSION\] Why a range link asking range `group` is refused, if
    /// it is (RULES.md D3788).
    pub fn span(&self, group: u64) -> Option<String> {
        self.refused(SPAN_ASKERS, group)
    }

    /// Why a request of `group` that `askers` ask, called `what`, is
    /// refused: its role first, then its range.
    fn refused(&self, (what, askers): (&str, &[CertifiedRole]), group: u64) -> Option<String> {
        self.role_refused(what, askers).or_else(|| self.bindings.refused(group))
    }

    /// Why the asker's roles do not let it ask what `askers` ask, if they
    /// do not: none of them named, or, CLOSED, no role named at all, or
    /// only roles that act for ranges and no range named.
    fn role_refused(&self, what: &str, askers: &[CertifiedRole]) -> Option<String> {
        let by: Vec<CertifiedRole> = askers.iter().copied().filter(|r| self.roles.grants(*r)).collect();
        if by.is_empty() {
            let names: Vec<&str> = askers.iter().map(|r| r.name()).collect();
            return Some(format!(
                "{what} is asked by a node of role {} alone, which the certificate of the node asking does not name",
                names.join(" or ")
            ));
        }
        if !self.closed {
            return None;
        }
        if self.roles == Roles::Every {
            return Some("the certificate of the node asking names no role, and CLUSTER.CERTIFICATES is CLOSED".to_owned());
        }
        if self.bindings.peer == Binding::Every && by.iter().all(|r| r.acts_for_ranges()) {
            return Some(format!(
                "the certificate of the node asking, of role {}, binds no range, and CLUSTER.CERTIFICATES is CLOSED",
                by.iter().map(|r| r.name()).collect::<Vec<_>>().join(" or ")
            ));
        }
        None
    }
}

/// \[EXTENSION\] Whether `db`'s settings close its node to certificates
/// naming no role or range (CLUSTER.CERTIFICATES). Any value but OPEN is
/// CLOSED, so a value not read refuses rather than opens.
pub fn closed(db: &Database) -> bool {
    settings::text(db, CERTIFICATES) != OPEN
}

/// \[EXTENSION\] The error of a CLOSED node whose links are plain
/// (SQLCODE -910).
pub fn plain() -> SqlError {
    SqlError::new(
        Code::Api,
        "[EXTENSION] RULES.md D3760: CLUSTER.CERTIFICATES is CLOSED, and with REPLICATION.TLS OFF no link presents a certificate, so none would be taken; secure the links, or set CLUSTER.CERTIFICATES OPEN for a cluster on one machine",
    )
}

/// \[EXTENSION\] Refuses a node of `db`'s settings, of role `role`, whose
/// own certificate does not serve as it would be asked to: one naming
/// other roles, or CLOSED one naming none, or a compute node's or
/// follower's naming no range, or one not binding each of `ranges`.
///
/// # Errors
///
/// SQLCODE -910 if the node is CLOSED and its links plain; SQLCODE -104,
/// SQLSTATE 28T02, if its certificate does not serve; as the member TLS's
/// files are taken.
pub fn own_fits(db: &Database, role: CertifiedRole, ranges: &[u64]) -> Result<()> {
    let is_closed = closed(db);
    let Some(own) = own_certificate(db)? else { return if is_closed { Err(plain()) } else { Ok(()) } };
    let roles = Roles::of(&own);
    if !roles.grants(role) {
        return Err(unbound(&format!("the node's certificate names other roles than {}, its own", role.name())));
    }
    if is_closed && roles == Roles::Every {
        return Err(unbound("the node's certificate names no role, and CLUSTER.CERTIFICATES is CLOSED"));
    }
    if is_closed && role.acts_for_ranges() && Binding::of(&own) == Binding::Every {
        return Err(unbound(&format!(
            "the node's certificate, of role {}, binds no range, and CLUSTER.CERTIFICATES is CLOSED",
            role.name()
        )));
    }
    own_binds(db, ranges)
}

pub mod ordered;
pub mod seeds;

#[cfg(test)]
mod tests;
