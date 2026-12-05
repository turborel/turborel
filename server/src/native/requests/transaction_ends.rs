//! A connection's cursors as their transaction ends (RULES.md D3680). A
//! transaction's end closes every cursor opened in it [X3.135-1986 §8.9
//! GR2], by COMMIT, ROLLBACK or any statement or request that ends it, an
//! autocommit's end and a cursor's under `fetch-ends` among them. The
//! protocol has no cursor held past a commit. So before each request the
//! cursors so closed leave the connection's table, and no request reaches
//! one. A Fetch of one fails as one closed with its transaction, until it
//! is opened again. A Close of one fails as of a cursor not open, and an
//! Execute opens it anew.

use turborel::error::{Result, SqlError};

use super::{At, Held, Open, cursor_state, not_open};

/// [X3.135-1986 §8.2 GR2, §8.9 GR2] A Fetch of a cursor its transaction's
/// end closed.
fn closed_with_transaction() -> SqlError {
    cursor_state("[X3.135-1986 §8.2 GR2, §8.9 GR2] the cursor was closed when its transaction ended")
}

impl Held {
    /// Takes every cursor whose transaction ended out of the table, each
    /// noted as closed so.
    pub(super) fn close_ended(&mut self) {
        let ended = &mut self.ended;
        self.cursors.retain(|at, open| {
            let gone = open.cursor.ended();
            if gone {
                ended.insert(*at);
            }
            !gone
        });
    }

    /// [ISO/IEC 9075:1992 §17.15 GR1, §13.3 GR1] The open cursor `at`, out
    /// of the table. It fails with SQLSTATE 24000 if it is not open, or
    /// was closed as its transaction ended.
    pub(super) fn taken(&mut self, at: At) -> Result<Open> {
        if self.ended.contains(&at) {
            return Err(closed_with_transaction());
        }
        self.cursors.remove(&at).ok_or_else(not_open)
    }

    /// [ISO/IEC 9075:1992 §17.16 GR1, §13.4 GR1] The cursor `at`, closed.
    /// One its transaction's end closed is not open, and fails so.
    pub(super) fn closed(&mut self, at: At) -> Result<Open> {
        self.ended.remove(&at);
        self.cursors.remove(&at).ok_or_else(not_open)
    }
}
