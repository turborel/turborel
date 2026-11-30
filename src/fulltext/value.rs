//! A document as Contains, Rank and a full-text index read it. It is the
//! text of a FullText value [ISO/IEC 13249-2:2002 (CD, SC32 N0640) §5.1.1]
//! with its language, or the text of a character string or character
//! large object with none (RULES.md D87).
//!
//! A FullText value's payload is a version byte, the length of its
//! language's name in one byte, the name, then the text in UTF-8.

use crate::bytes::Reader;
use crate::error::{Code, Result, SqlError};
use crate::fulltext::Language;
use crate::index::fulltext::{DocChars, chars_of};
use crate::value::Value;

/// The name of the FullText type.
pub const FULLTEXT: &str = "FULLTEXT";

/// The payload's version.
const VERSION: u8 = 1;

/// A document's characters, read as they are taken, and its language if
/// it names one.
pub(crate) struct Document<'v> {
    /// The language of a FullText value; none of a character string.
    pub language: Option<Language>,
    /// Its characters.
    pub chars: DocChars<'v>,
}

/// The document `value` holds. Of a FullText value it is its text and
/// language. Of a character string or character large object it is its
/// characters. It is none if `value` is null.
///
/// # Errors
///
/// SQLCODE -910 if it is not a character string, -900 if it is a value
/// of an extension type other than FullText, -916 if a FullText payload
/// is malformed.
pub(crate) fn document(value: &Value) -> Result<Option<Document<'_>>> {
    let Value::Extension(e) = value else {
        return Ok(chars_of(value)?.map(|chars| Document { language: None, chars }));
    };
    if e.kind.name() != FULLTEXT {
        return Err(SqlError::new(Code::Unsupported, format!("[DESIGN] a {} value is no document", e.kind.name())));
    }
    let (language, text) = decode(&e.bytes)?;
    Ok(Some(Document { language: Some(language), chars: DocChars::Text(text.chars()) }))
}

/// The payload of a FullText value of `text` in `language`.
///
/// # Errors
///
/// SQLCODE -910 if the language's name is longer than its byte of length
/// counts. A name is at most FT_MaxLanguageLength characters, so none is.
pub fn encode(language: Language, text: &str) -> Result<Vec<u8>> {
    let name = language.name().as_bytes();
    let length = u8::try_from(name.len()).map_err(|_| {
        SqlError::new(Code::Api, format!("[DESIGN] the language name {} is too long for a FullText value", language.name()))
    })?;
    let mut bytes = Vec::with_capacity(text.len().saturating_add(name.len()).saturating_add(2));
    bytes.push(VERSION);
    bytes.push(length);
    bytes.extend_from_slice(name);
    bytes.extend_from_slice(text.as_bytes());
    Ok(bytes)
}

/// The language and text of a FullText payload.
///
/// # Errors
///
/// SQLCODE -916 if it is malformed; SQLSTATE 2FF02 if it names a
/// language no extension serves now (RULES.md D328).
pub fn decode(bytes: &[u8]) -> Result<(Language, &str)> {
    let mut r = Reader::new(bytes, "FullText value");
    if r.u8()? != VERSION {
        return Err(r.corrupt("unknown FullText version"));
    }
    let length = usize::from(r.u8()?);
    let name = std::str::from_utf8(r.take(length)?).map_err(|_| r.corrupt("a language name not in UTF-8"))?;
    let language = Language::named(name)?;
    let text = std::str::from_utf8(r.rest()).map_err(|_| r.corrupt("text not in UTF-8"))?;
    Ok((language, text))
}
