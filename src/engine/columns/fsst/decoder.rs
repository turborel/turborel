//! \[DESIGN\] (RULES.md D1317) Texts coded by a table of symbols decoded
//! through a block. A code's word of 8 octets is stored whole at the
//! block's place and the place moves on by the symbol's length, so a
//! code is one store of a fixed width and no call, and the text is added
//! to its vector by one copy at its end, or a block at a time if it is
//! longer. Decoding straight onto the vector asked it for room a code
//! and cut it back a code.

use super::{ESCAPE, LONGEST, Symbols};

/// \[DESIGN\] (RULES.md D1317) The octets of a block texts are decoded
/// into before they are added to a vector: 256, thirty-two of the longest
/// symbol. A page of 8 KiB holds a hundred or more of the texts a table of
/// symbols codes, each far shorter than a block decoded, so nearly every
/// such text is decoded whole before it is copied out once, and a decoder
/// made for one value clears no more than this.
pub(super) const BLOCK: usize = 256;
/// The octets of a block past which the next symbol may not fit, so the
/// block is added to the vector first.
const FULL: usize = BLOCK - LONGEST;

/// \[DESIGN\] (RULES.md D1317) A decoder of one table's codes, its block
/// kept from text to text of a chunk.
pub(in crate::engine::columns) struct Decoder<'s> {
    symbols: &'s Symbols,
    block: [u8; BLOCK],
}

impl<'s> Decoder<'s> {
    /// A decoder of the codes of `symbols`.
    pub(in crate::engine::columns) fn of(symbols: &'s Symbols) -> Decoder<'s> {
        Decoder { symbols, block: [0; BLOCK] }
    }

    /// Appends the text `codes` encode to `out`; none if they end in an
    /// escape, or a code is of no symbol. What was appended of a text
    /// refused is of no use.
    pub(in crate::engine::columns) fn decode(&mut self, codes: &[u8], out: &mut Vec<u8>) -> Option<()> {
        let (mut at, mut rest) = (0_usize, codes.iter());
        while let Some(&c) = rest.next() {
            if at > FULL {
                out.extend_from_slice(self.block.get(..at)?);
                at = 0;
            }
            if c == ESCAPE {
                *self.block.get_mut(at)? = *rest.next()?;
                at = at.saturating_add(1);
                continue;
            }
            let code = usize::from(c);
            if code >= self.symbols.count {
                return None;
            }
            let (word, len) = (self.symbols.words.get(code)?, usize::from(*self.symbols.lens.get(code)?));
            self.block.get_mut(at..at.saturating_add(LONGEST))?.copy_from_slice(word);
            at = at.saturating_add(len);
        }
        out.extend_from_slice(self.block.get(..at)?);
        Some(())
    }
}
