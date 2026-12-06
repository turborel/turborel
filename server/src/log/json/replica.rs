//! \[DESIGN\] A replica's event as the fields of a JSON line (RULES.md
//! D40, D57).

use turborel::diagnostics::ReplicaChange;
use turborel::error::SqlState;

use super::{Json, numbered, numbered_why};

/// A replica's event (RULES.md D57), what changed, written to `json`.
pub(super) fn replica(json: &mut Json, change: &ReplicaChange) {
    json.text("event", "replica");
    match change {
        ReplicaChange::ViewChanged { view, primary } => {
            json.text("change", "view_changed");
            json.number("view", *view);
            json.number("primary", u64::from(*primary));
        }
        ReplicaChange::Serving { view } => numbered(json, "serving", ("view", *view)),
        ReplicaChange::Stopped => json.text("change", "stopped"),
        ReplicaChange::FrameRefused { from, why } => numbered_why(json, "frame_refused", ("from", u64::from(*from)), why),
        ReplicaChange::StateRefused { member, why } => numbered_why(json, "state_refused", ("member", u64::from(*member)), why),
        ReplicaChange::AppendRefused => json.text("change", "append_refused"),
        ReplicaChange::Recovering => json.text("change", "recovering"),
        ReplicaChange::Recovered { view, from } => {
            json.text("change", "recovered");
            json.number("view", *view);
            json.number("from", u64::from(*from));
        }
        ReplicaChange::EpochEntered { epoch, members } => {
            json.text("change", "epoch_entered");
            json.number("epoch", *epoch);
            json.text("members", members);
        }
        ReplicaChange::Removed => json.text("change", "removed"),
        ReplicaChange::Connected { member } => numbered(json, "connected", ("member", u64::from(*member))),
        ReplicaChange::Disconnected { member, why } => numbered_why(json, "disconnected", ("member", u64::from(*member)), why),
        ReplicaChange::SendsDropped { member, bound, dropped } => {
            numbered(json, "sends_dropped", ("member", u64::from(*member)));
            json.number("bound", *bound);
            json.number("dropped", *dropped);
        }
        ReplicaChange::SlowLink { member, measured, millis, tick_ms } => slow_link(json, (*member, measured), (*millis, *tick_ms)),
        ReplicaChange::ConnectionRefused { peer, why } => json.texts(&[("change", "connection_refused"), ("peer", peer), ("why", why)]),
        ReplicaChange::StateInstalled { position } => positioned(json, "state_installed", *position),
        ReplicaChange::ServeWaits { view, holds, op } => serve_waits(json, *view, (*holds, *op)),
        ReplicaChange::LogLost { ends, needs } => log_lost(json, *ends, *needs),
        ReplicaChange::TransferRefused { from, bytes, needs } => transfer_refused(json, *from, (*bytes, *needs)),
        ReplicaChange::Seeded { backup, position } => {
            json.texts(&[("change", "seeded"), ("backup", backup)]);
            json.number("position", *position);
        }
        ReplicaChange::Foreign { position } => positioned(json, "foreign", *position),
        ReplicaChange::OwnerRecovered => json.text("change", "owner_recovered"),
        ReplicaChange::OwnerRecoverySuperseded => json.text("change", "owner_recovery_superseded"),
        ReplicaChange::TakenOut { epoch } => numbered(json, "taken_out", ("epoch", *epoch)),
    }
}

/// \[DESIGN\] The fields of a primary waiting to serve `view`, holding
/// the log through `holds` of the `op` it took over (RULES.md D3804).
fn serve_waits(json: &mut Json, view: u64, (holds, op): (u64, u64)) {
    numbered(json, "serve_waits", ("view", view));
    json.number("holds", holds);
    json.number("op", op);
}

/// \[DESIGN\] The fields of a link to `member` slow for the ticks, by
/// what was `measured`, taking `millis` at a REPLICATION.TICK_MS of
/// `tick_ms` (RULES.md D4061).
fn slow_link(json: &mut Json, (member, measured): (u32, &str), (millis, tick_ms): (u64, u64)) {
    numbered(json, "slow_link", ("member", u64::from(member)));
    json.text("measured", measured);
    json.number("ms", millis);
    json.number("tick_ms", tick_ms);
}

/// \[DESIGN\] The fields of a replica's log found lost, ending at `ends`
/// before `needs` (RULES.md D3806).
fn log_lost(json: &mut Json, ends: u64, needs: u64) {
    numbered(json, "log_lost", ("ends", ends));
    json.number("needs", needs);
}

/// \[DESIGN\] The fields of a state transfer refused room by
/// STORAGE.MAX_BYTES, fetched `from` a member, of an export of `bytes`
/// that a limit of `needs` admits (RULES.md D3661).
fn transfer_refused(json: &mut Json, from: u32, (bytes, needs): (u64, u64)) {
    numbered(json, "transfer_refused", ("from", u64::from(from)));
    json.number("bytes", bytes);
    json.number("needs", needs);
    json.text("sqlstate", SqlState::DISK_FULL.as_str());
}

/// The fields of a replica's change `change` that names a log position.
fn positioned(json: &mut Json, change: &str, position: u64) {
    numbered(json, change, ("position", position));
}
