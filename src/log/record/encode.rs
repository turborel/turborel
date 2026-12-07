//! The bytes of a log record, every kind as `record.rs` lays it out.

use super::definitions::{self, put_altered, put_create_index, put_creator, put_defined, put_dropped, put_schema, put_sequence};
use super::fields::put_row_change;
use super::lobs::put_lob_change;
use super::{Change, RECORD_VERSION, Record, batch, groups, images, marks, ranged};
use crate::bytes::Put;

impl Record {
    /// Appends the record's bytes to `out`, as `encode` gives them.
    pub fn encode_into(&self, out: &mut Vec<u8>) {
        out.put_u8(RECORD_VERSION);
        out.put_u8(self.change.kind());
        out.put_u64(self.tx);
        match &self.change {
            Change::Insert { table, generation, row, after } => put_row_change(out, (table, *generation, *row), &[after]),
            Change::InsertRows { .. } => batch::put_change(out, &self.change),
            Change::GroupLoaded(loaded) => groups::put_change(out, loaded),
            Change::Update { table, generation, row, before, after } => {
                images::put_update(out, (table, *generation, *row), before, after);
            }
            Change::Delete { table, generation, row, before } => put_row_change(out, (table, *generation, *row), &[before]),
            Change::Commit { at, wall, floor, global } => marks::put_commit(out, (*at, *wall), *floor, *global),
            Change::Prepared { name, time, joined, ranges, fellows } => marks::put_prepared(out, (name, *time), joined, (ranges, fellows)),
            Change::Forgotten { name } => out.put_bytes(name),
            Change::RestorePoint { name, wall } => marks::put_point(out, name, *wall),
            Change::RangeRestored { branch, wall } => marks::put_restored(out, *branch, *wall),
            Change::Abort { at } => out.put_u64(*at),
            Change::Checkpoint => {}
            Change::StatementUndone { from } => out.put_u64(from.0),
            Change::Stale { through, index, row, key } => definitions::put_stale(out, *through, index, *row, key),
            Change::LobPut { .. } | Change::LobStale { .. } => put_lob_change(out, &self.change),
            Change::Schema { sql, owner, engines, now, epochs, typed, numbered } => {
                put_schema(out, (owner, sql, *now), (engines, epochs), (*typed, *numbered));
            }
            Change::Defined { auth, role, schema, now, sql, placed, epochs, typed, numbered } => {
                put_defined(out, ((auth, role.as_deref()), schema, sql, *now), placed.as_ref(), epochs, (*typed, *numbered));
            }
            Change::Sequence { name, epoch, resume } => put_sequence(out, name, *epoch, *resume),
            Change::CreateIndex { .. } => put_create_index(out, &self.change),
            Change::AlterIndex { name, options } => definitions::put_index_options(out, name, options),
            Change::DropIndex { name } | Change::Owner { name } | Change::Reconfiguration { members: name } => out.put_str(name),
            Change::Drop { object, cascade } => put_dropped(out, object, *cascade),
            Change::AlterTable { table, action, schema, zone, epochs, typed } => {
                put_altered(out, (table, action, schema, *zone), epochs, *typed);
            }
            Change::Setting { name, value } => definitions::put_setting(out, name, value.as_ref()),
            Change::User { name, verifier, made } => crate::db::put_user(out, name, verifier.as_deref(), made),
            Change::RoleCreator { name, allowed } | Change::UserProtected { name, protected: allowed } => put_creator(out, name, *allowed),
            Change::UserLimits { name, limits } => crate::db::put_limits(out, name, limits),
            Change::UserRole { name, role } => crate::db::put_default_role(out, name, role.as_deref()),
            Change::UserSignIn { name, sign_in } => crate::db::put_sign_in(out, name, *sign_in),
            Change::UserStatementLog { name, on } => crate::db::put_statement_log(out, name, *on),
            Change::StatementLogged(entry) => crate::db::put_logged(out, entry),
            Change::Spatial(change) => crate::catalog::codec::put_spatial_change(out, change),
            Change::Trained { index, state } => definitions::put_trained(out, index, state),
            Change::Linked { index, first, deltas } => definitions::put_linked(out, index, *first, deltas),
            Change::Ranged(change) => ranged::put_ranged(out, change),
        }
    }
}
