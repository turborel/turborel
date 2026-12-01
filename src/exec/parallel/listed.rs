//! \[DESIGN\] (RULES.md D1605) A list of rows of constants split into
//! morsels by their places, as the input of a lateral step is, a batch of
//! query vectors among them. Each row's id is its place from 0, so a
//! member cut at the places another cut its list at (`Cuts::Rows`) reads
//! the rows that member's morsel of each number reads, of the list the
//! part's fragment carries.

use std::sync::Arc;

use crate::logical::Expr;
use crate::storage::{Cuts, Row, RowId, Rows, Split};

/// A list of rows split into morsels, each from its first place.
pub(super) struct Listed {
    rows: Arc<[Row]>,
    starts: Vec<usize>,
}

impl Listed {
    /// `exprs`, rows of constants, in morsels of `size` rows each, or cut
    /// at the places `cuts` if given. None if a row holds anything but a
    /// constant, or a cut is not a place among them.
    pub(super) fn of(exprs: &[Vec<Expr>], size: usize, cuts: Option<&[RowId]>) -> Option<Listed> {
        let rows = exprs
            .iter()
            .map(|row| row.iter().map(|e| if let Expr::Const(v) = e { Some(v.clone()) } else { None }).collect::<Option<Row>>())
            .collect::<Option<Vec<Row>>>()?;
        let starts = match cuts {
            None => (0..rows.len()).step_by(size.max(1)).collect(),
            Some(ids) => {
                let mut starts = vec![0];
                for id in ids {
                    starts.push(usize::try_from(*id).ok().filter(|at| *at <= rows.len())?);
                }
                starts
            }
        };
        Some(Listed { rows: rows.into(), starts })
    }
}

impl Split for Listed {
    fn morsels(&self) -> usize {
        self.starts.len()
    }

    fn morsel(&self, n: usize) -> Rows {
        let from = self.starts.get(n).copied().unwrap_or(self.rows.len());
        let to = self.starts.get(n.saturating_add(1)).copied().unwrap_or(self.rows.len()).max(from);
        let rows = Arc::clone(&self.rows);
        Box::new((from..to).filter_map(move |at| Some(Ok((RowId::try_from(at).ok()?, rows.get(at)?.clone())))))
    }

    fn cuts(&self) -> Option<Cuts> {
        let ids = self.starts.iter().skip(1).map(|&at| RowId::try_from(at).ok()).collect::<Option<Vec<RowId>>>()?;
        Some(Cuts::Rows(ids))
    }
}
