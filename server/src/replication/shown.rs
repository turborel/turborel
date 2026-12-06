//! \[EXTENSION\] What a replica shows of its group (RULES.md D57). It is
//! INFORMATION_SCHEMA.REPLICAS, a row a member, shown to the database's
//! owner, to a holder of REPLICATION_ADMIN as to the owner (RULES.md
//! D2955), and to a user granted the role MONITOR or a holder of OPERATOR
//! (RULES.md D3008). A monitor or an operator sees ADDRESS null, as a
//! member's address is the owner's to know (RULES.md D2482), while a
//! holder of REPLICATION_ADMIN, which names the addresses, sees them.
//! A row holds the member's number and address, whether it is this node,
//! its role in the view this node knows, and the view's number. It holds
//! whether this node's link to it is up, and how long ago a frame from it
//! arrived. The transport and the driver's watch keep what it shows
//! (`Links`). A primary that knows them shows each member's lag behind it,
//! in positions of the log and in milliseconds, as its driver measures them
//! (`Driver::lags`, RULES.md D1489), and its own as none. Any other node
//! shows them null.
//!
//! \[DESIGN\] A row shows too ROUND_TRIP_MS, the round trip this node's
//! links to the member take, smoothed over those measured as each link is
//! made (`net/paced.rs`, RULES.md D4060, D4061), and null of this node and
//! of a member never measured. A round trip near the ticks tells the
//! operator why the group takes no transaction before writes stop.
//!
//! \[EXTENSION\] This node's own row shows too the position of the log its
//! database applied, APPLIED_LSN, and the position it knows the log
//! committed through, COMMITTED_LSN, as its driver keeps them
//! (`Driver::positions`, RULES.md D3577). So each node shows where it is, a backup as a primary,
//! and a reader of every node's REPLICAS sees how far each has come. Other
//! members' rows show them null, as this node knows another's position
//! only as a lag, and only as a primary.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use turborel::catalog::ColumnDesc;
use turborel::error::Result;
use turborel::storage::Row;
use turborel::system::{Seen, SystemTable};
use turborel::value::Value;
use turborel_replication::{Driver, Lag, Member, ReplicaId};

use super::LinkSeen;
use super::net::{Pace, Slow};
use crate::shown::{count, counted, counted_or_null, text};

/// \[DESIGN\] The longest address shown.
const ADDRESS_LENGTH: u32 = 1024;

/// A member's link, as this node sees it.
#[derive(Default, Clone, Copy)]
struct Link {
    /// Whether this node's connection to it is up.
    up: bool,
    /// When a frame from it last arrived.
    heard: Option<Instant>,
    /// \[DESIGN\] What is measured of the links to it (RULES.md D4060).
    pace: Pace,
}

/// What a replica knows of its group, its members and links, the epoch
/// and the view.
pub struct Links {
    /// This node's number.
    me: ReplicaId,
    /// The members of the epoch, each at its address.
    members: Mutex<Vec<(ReplicaId, String)>>,
    /// Each member's link, as this node last saw it.
    known: Mutex<BTreeMap<ReplicaId, Link>>,
    /// The epoch this node is in.
    epoch: Mutex<u64>,
    /// The view this node knows, and its primary.
    view: Mutex<Option<(u64, ReplicaId)>>,
}

impl Links {
    /// The links of member `me` to `members`, each at its address.
    pub(super) fn new(me: ReplicaId, members: &BTreeMap<ReplicaId, String>) -> Links {
        let members = members.iter().map(|(&id, address)| (id, address.clone())).collect();
        Links { me, members: Mutex::new(members), known: Mutex::new(BTreeMap::new()), epoch: Mutex::new(0), view: Mutex::new(None) }
    }

    /// This node is in `epoch`, whose members are `configuration`.
    pub(crate) fn reconfigured(&self, epoch: u64, configuration: &[Member]) {
        *self.members.lock().unwrap_or_else(PoisonError::into_inner) = configuration.iter().map(|m| (m.id, m.address.clone())).collect();
        *self.epoch.lock().unwrap_or_else(PoisonError::into_inner) = epoch;
    }

    /// The members of the epoch, each at its address.
    pub fn members(&self) -> Vec<(ReplicaId, String)> {
        self.members.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The link to `member` is up, or down.
    pub(super) fn up(&self, member: ReplicaId, up: bool) {
        self.known.lock().unwrap_or_else(PoisonError::into_inner).entry(member).or_default().up = up;
    }

    /// \[EXTENSION\] The members of the epoch whose link from this node is
    /// up now, in the order of their numbers (RULES.md D1515).
    pub(super) fn up_members(&self) -> Vec<ReplicaId> {
        let known = self.known.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let mut up: Vec<ReplicaId> = self.members().into_iter().map(|(m, _)| m).filter(|m| known.get(m).is_some_and(|l| l.up)).collect();
        up.sort_unstable();
        up
    }

    /// A frame from `member` arrived.
    pub(super) fn heard(&self, member: ReplicaId) {
        self.known.lock().unwrap_or_else(PoisonError::into_inner).entry(member).or_default().heard = Some(Instant::now());
    }

    /// \[DESIGN\] What `paced` gives of what is measured of the links to
    /// `member`, changed as it changes it (RULES.md D4060).
    pub(super) fn paced<T>(&self, member: ReplicaId, paced: impl FnOnce(&mut Pace) -> T) -> T {
        paced(&mut self.known.lock().unwrap_or_else(PoisonError::into_inner).entry(member).or_default().pace)
    }

    /// \[DESIGN\] The members of the epoch whose links are slow for
    /// `floor`, the time three ticks give a step of making one, each with
    /// what it is slow by, in the order of their numbers (RULES.md D4061).
    pub(super) fn slow(&self, floor: Duration) -> Vec<(ReplicaId, Slow)> {
        let known = self.known.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let mut slow: Vec<(ReplicaId, Slow)> =
            self.members().into_iter().filter_map(|(m, _)| known.get(&m).and_then(|l| l.pace.slow(floor)).map(|s| (m, s))).collect();
        slow.sort_unstable_by_key(|(m, _)| *m);
        slow
    }

    /// This node entered `view`, whose primary is `primary`.
    pub(crate) fn entered(&self, view: u64, primary: ReplicaId) {
        *self.view.lock().unwrap_or_else(PoisonError::into_inner) = Some((view, primary));
    }

    /// The view this node knows, if any, and its primary.
    pub fn view(&self) -> Option<(u64, ReplicaId)> {
        *self.view.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// This node's number.
    pub(crate) fn me(&self) -> ReplicaId {
        self.me
    }

    /// The epoch this node is in.
    pub(crate) fn epoch(&self) -> u64 {
        *self.epoch.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// \[EXTENSION\] What this node's link to `member` shows, as
    /// INFORMATION_SCHEMA.CLUSTER_NODES tells it of a log node (RULES.md
    /// D3551).
    pub(crate) fn seen(&self, member: ReplicaId) -> LinkSeen {
        let link = self.known.lock().unwrap_or_else(PoisonError::into_inner).get(&member).copied().unwrap_or_default();
        LinkSeen { up: link.up, heard: link.heard }
    }
}

/// \[EXTENSION\] INFORMATION_SCHEMA.REPLICAS, of the node's links and
/// driver. This node is shown PRIMARY only while it serves as the primary
/// with its reads confirmed (RULES.md D1417), and otherwise UNKNOWN,
/// whatever view it knows.
pub struct Replicas(pub(super) Arc<Links>, pub(super) Arc<Driver>);

impl SystemTable for Replicas {
    fn name(&self) -> &'static str {
        "REPLICAS"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        vec![
            counted("MEMBER"),
            text("ADDRESS", ADDRESS_LENGTH, false),
            text("IS_SELF", 3, true),
            text("ROLE", 7, true),
            counted("EPOCH"),
            counted_or_null("VIEW_NUMBER"),
            text("IS_CONNECTED", 3, true),
            counted_or_null("LAST_HEARD_MS"),
            counted_or_null("LAG_LSN"),
            counted_or_null("LAG_MS"),
            counted_or_null("APPLIED_LSN"),
            counted_or_null("COMMITTED_LSN"),
            counted_or_null("ROUND_TRIP_MS"),
        ]
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        // [EXTENSION] A holder of OPERATOR sees the members it moves the
        // primary among, as a monitor does (RULES.md D3008).
        let owner = seen.administers_replication();
        if !owner && !seen.may_monitor() && !seen.operates() {
            return Ok(Vec::new());
        }
        let yes = |is: bool| Value::Char(if is { "YES" } else { "NO" }.into());
        let shown = |s: &str| Value::Char(s.into());
        let links = self.0.known.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let view = self.0.view();
        let epoch = *self.0.epoch.lock().unwrap_or_else(PoisonError::into_inner);
        let members = self.0.members();
        let lags = self.1.lags();
        let (applied, committed) = self.1.positions();
        let (applied, committed) = (applied.0, committed.0);
        let own = |me: bool, at: u64| if me { count(at) } else { Value::Null };
        // This node, a primary that knows the others' lags, lags itself by none.
        let lag = |member: &ReplicaId, me: bool, of: fn(&Lag) -> u64| match (&lags, me) {
            (Some(_), true) => count(0),
            (Some(lags), false) => lags.get(member).map_or(Value::Null, |l| count(of(l))),
            (None, _) => Value::Null,
        };
        let rows = members.iter().map(|(member, address)| {
            let link = links.get(member).copied().unwrap_or_default();
            let me = *member == self.0.me;
            let role = role_of(view.map(|(_, primary)| primary == *member), !me || self.1.confirmed_view().is_some());
            vec![
                count(u64::from(member.0)),
                if owner { shown(address) } else { Value::Null },
                yes(me),
                shown(role),
                count(epoch),
                view.map_or(Value::Null, |(v, _)| count(v)),
                yes(me || link.up),
                link.heard.map_or(Value::Null, |at| count(u64::try_from(at.elapsed().as_millis()).unwrap_or(u64::MAX))),
                lag(member, me, |l| l.positions),
                lag(member, me, |l| l.millis),
                own(me, applied),
                own(me, committed),
                link.pace.round_trip().filter(|_| !me).map_or(Value::Null, |r| count(u64::try_from(r.as_millis()).unwrap_or(u64::MAX))),
            ]
        });
        Ok(rows.collect())
    }
}

/// A member's role, as the view this node knows names it. It is UNKNOWN
/// if no view is known, and otherwise PRIMARY or BACKUP. This node, as the
/// primary, is UNKNOWN too unless it serves with its reads `confirmed`
/// (RULES.md D1417).
pub(crate) fn role_of(primary: Option<bool>, confirmed: bool) -> &'static str {
    match (primary, confirmed) {
        (Some(true), true) => "PRIMARY",
        (Some(false), _) => "BACKUP",
        (Some(true), false) | (None, _) => "UNKNOWN",
    }
}
