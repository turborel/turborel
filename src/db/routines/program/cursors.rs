//! [ISO/IEC 9075-4:2006 draft §12.1 to §12.4, §14.1 GR4, GR5] The local
//! cursors of a program the session runs. Each is a session cursor under a
//! name no `<cursor name>` can be (`binder/psm.rs`, `cursor_key`). It is
//! declared as its compound statement or FOR statement begins, and
//! destroyed as that ends.

use super::super::super::dynamic::Name;
use super::super::super::prepared::Keeping;
use super::super::super::{DeclaredCursor, Session, StatementContext, rule};
use crate::ast::FetchOrientation;
use crate::error::Result;
use crate::logical::Cursor;
use crate::params::Params;
use crate::storage::Row;

impl Session {
    /// [§12.1] Declares the local cursor `cursor` as `key`.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if a cursor of the name is declared already. No other
    /// execution's cursor can have the name.
    pub(in crate::db) fn declare_local(&self, key: &str, cursor: &Cursor) -> Result<()> {
        let mut inner = self.inner.borrow_mut();
        let name = Name::plain(key);
        if inner.cursors.contains_key(&name) {
            return Err(rule(format!("[ISO/IEC 9075-4:2006 draft §14.1 SR15] cursor {} is already declared", cursor.name)));
        }
        let declared = DeclaredCursor {
            specification: cursor.text.clone(),
            insensitive: cursor.insensitive,
            scroll: cursor.scroll,
            updatable: None,
            open: None,
            statement: None,
        };
        inner.cursors.insert(name, declared);
        Ok(())
    }

    /// [§12.2] Opens the local cursor `key`, its specification's values
    /// those of `frame`. In a program kept it opens from the specification
    /// and plan `keeping` keeps, with its variables as slots (RULES.md
    /// D416). It is read only if it is a FOR statement's cursor that no
    /// statement can name and whose body writes nothing
    /// (`Cursor::read_only`, RULES.md D613).
    ///
    /// # Errors
    ///
    /// As OPEN's.
    pub(in crate::db) fn open_local(
        &self,
        cx: StatementContext<'_>,
        (key, cursor): (&str, &Cursor),
        frame: &Params,
        keeping: Option<&Keeping<'_>>,
    ) -> Result<()> {
        let flags = (cursor.insensitive, cursor.scroll);
        self.open_text(cx, &Name::plain(key), (&cursor.text, flags, keeping, cursor.read_only), frame).map(|_| ())
    }

    /// [§12.3] The row the local cursor `key` fetches in `orientation`.
    /// None past its rows.
    ///
    /// # Errors
    ///
    /// As FETCH's.
    pub(in crate::db) fn fetch_local(
        &self,
        cx: StatementContext<'_>,
        key: &str,
        orientation: &FetchOrientation,
        frame: &Params,
    ) -> Result<Option<Row>> {
        let ((), fetched) = self.fetch_row(cx, (&Name::plain(key), orientation), frame, |_, _| Ok(()))?;
        Ok(fetched.map(|(_, row)| row))
    }

    /// [§12.4] Closes the local cursor `key`.
    ///
    /// # Errors
    ///
    /// SQLSTATE 24000 if it is not open.
    pub(in crate::db) fn close_local(&self, key: &str) -> Result<()> {
        self.close(&Name::plain(key)).map(|_| ())
    }

    /// [§14.1 GR4, GR5] The local cursor `key` closed, if it is open, and
    /// destroyed.
    pub(in crate::db) fn destroy_local(&self, key: &str) {
        self.inner.borrow_mut().cursors.remove(&Name::plain(key));
    }
}
