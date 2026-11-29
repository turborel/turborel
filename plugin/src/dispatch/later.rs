//! \[EXTENSION\] The calls of the kinds 10 to 19 and of a language
//! (RULES.md D220, D328). Each is a batch, answered by a call of the
//! object's trait for each of its members.

use turborel::bytes::{Put, Reader};
use turborel::plugin::manifest::ObjectKind;
use turborel::plugin::payload::{self as p, collation, language as lang, process, quantizer, ranking, system, types};
use turborel::plugin::values::put_values;
use turborel::plugin::wire::rows;
use turborel::value::Value;
use turborel::value::collation::Pad;

use super::super::registry::{Plugin, find};
use super::super::serve::Cx;
use super::super::{Answer, PluginError};
use super::{f64s_written, no_operation, read, written};

/// The codes of the kinds answered here, as the manifest gives them.
const RANKING: u8 = ObjectKind::Ranking.code();
const QUANTIZER: u8 = ObjectKind::Quantizer.code();
const COLLATION: u8 = ObjectKind::Collation.code();
const SYSTEM_TABLE: u8 = ObjectKind::SystemTable.code();
const XQUERY: u8 = ObjectKind::XQuery.code();
const TYPE: u8 = ObjectKind::Type.code();
const ENGINE: u8 = ObjectKind::Engine.code();
const INDEX_METHOD: u8 = ObjectKind::IndexMethod.code();
const CREDENTIALS: u8 = ObjectKind::Credentials.code();
const DIAGNOSTICS: u8 = ObjectKind::Diagnostics.code();

/// The answer of a kind from 10 to 19.
///
/// # Errors
///
/// As `dispatch::answer`.
pub(super) fn answer(plugin: &mut Plugin, cx: &mut Cx<'_>, (kind, op, object): (u8, u8, &str), r: &mut Reader<'_>) -> Answer<Vec<u8>> {
    match kind {
        RANKING => rank(plugin, object, op, r),
        QUANTIZER => {
            let t = read(r, quantizer::training)?;
            let trained = find(&mut plugin.quantizers, object)?.train(&t)?;
            let mut out = Vec::new();
            quantizer::put_trained(&mut out, &trained);
            Ok(out)
        }
        COLLATION => {
            let (pad, texts) = read(r, collation::keys)?;
            let c = find(&mut plugin.collations, object)?;
            let keys = texts.iter().map(|t| c.sort_key(t, matches!(pad, Pad::Space))).collect::<Answer<Vec<_>>>()?;
            let mut out = Vec::new();
            collation::put_answered(&mut out, &keys);
            Ok(out)
        }
        SYSTEM_TABLE => system_rows(plugin, object, r),
        XQUERY => {
            let all = read(r, rows)?;
            let f = find(&mut plugin.xquery, object)?;
            let made = all.iter().map(|row| f.call(row)).collect::<Answer<Vec<Value>>>()?;
            written(|o| put_values(o, &made))
        }
        TYPE => data_type(plugin, object, op, r),
        ENGINE => super::stores::engine(plugin, object, op, r),
        INDEX_METHOD => super::stores::index(plugin, cx, object, op, r),
        CREDENTIALS => {
            let (user, password) = read(r, process::verifier)?;
            let v = find(&mut plugin.credentials, object)?.verifier(&user, &password)?;
            let mut out = Vec::new();
            out.put_bytes(&v);
            Ok(out)
        }
        DIAGNOSTICS => {
            let (events, dropped) = read(r, process::events)?;
            find(&mut plugin.diagnostics, object)?.events(&events, dropped)?;
            Ok(Vec::new())
        }
        _ => Err(PluginError::external(&format!("the plug-in serves no kind {kind}"))),
    }
}

/// A language's words of documents, stems of words or stop words
/// (RULES.md D328).
pub(super) fn language(plugin: &mut Plugin, object: &str, op: u8, r: &mut Reader<'_>) -> Answer<Vec<u8>> {
    let l = find(&mut plugin.languages, object)?;
    let mut out = Vec::new();
    if op == p::LANGUAGE_STOP {
        p::put_strings(&mut out, &l.stop_words()?);
        return Ok(out);
    }
    let texts = read(r, p::strings)?;
    match op {
        p::LANGUAGE_STEM => p::put_strings(&mut out, &texts.iter().map(|w| l.stem(w)).collect::<Answer<Vec<_>>>()?),
        p::LANGUAGE_SEGMENT => lang::put_spans(&mut out, &texts.iter().map(|t| l.segment(t)).collect::<Answer<Vec<_>>>()?),
        _ => return Err(no_operation("a language", op)),
    }
    Ok(out)
}

/// A ranking's weights or bounds.
fn rank(plugin: &mut Plugin, object: &str, op: u8, r: &mut Reader<'_>) -> Answer<Vec<u8>> {
    let f = find(&mut plugin.rankings, object)?;
    if op == p::RANKING_BOUNDS {
        let (corpus, terms) = read(r, ranking::bounds)?;
        return Ok(f64s_written(&terms.iter().map(|t| f.bound(&corpus, t)).collect::<Vec<_>>()));
    }
    if op != p::RANKING_WEIGHTS {
        return Err(no_operation("a ranking", op));
    }
    let (corpus, asked) = read(r, ranking::weights)?;
    Ok(f64s_written(&asked.iter().map(|(t, d)| f.weight(&corpus, t, d)).collect::<Vec<_>>()))
}

/// A page of a system table's rows. All of them are asked of the table at
/// the first page and kept until the last is given.
fn system_rows(plugin: &mut Plugin, object: &str, r: &mut Reader<'_>) -> Answer<Vec<u8>> {
    let page = read(r, system::page)?;
    let key = (object.to_owned(), page.user.clone(), page.owner);
    if page.from == 0 || !plugin.held.pages.contains_key(&key) {
        let all = find(&mut plugin.system_tables, object)?.rows(&page.user, page.owner)?;
        plugin.held.pages.insert(key.clone(), all);
    }
    let all = plugin.held.pages.get(&key).map(Vec::as_slice).unwrap_or_default();
    let from = usize::try_from(page.from).unwrap_or(usize::MAX).min(all.len());
    let to = from.saturating_add(usize::try_from(page.max).unwrap_or(usize::MAX)).min(all.len());
    let more = to < all.len();
    let answered = written(|o| system::put_paged(o, all.get(from..to).unwrap_or_default(), more));
    if !more {
        plugin.held.pages.remove(&key);
    }
    answered
}

/// A type's values made of text or binary forms.
fn data_type(plugin: &mut Plugin, object: &str, op: u8, r: &mut Reader<'_>) -> Answer<Vec<u8>> {
    let t = find(&mut plugin.types, object)?;
    let made = match op {
        p::TYPE_RECEIVE => read(r, types::binaries)?.iter().map(|b| t.receive(b)).collect::<Answer<Vec<_>>>()?,
        p::TYPE_INPUT => read(r, types::texts)?.iter().map(|s| t.input(s)).collect::<Answer<Vec<_>>>()?,
        _ => return Err(no_operation("a data type", op)),
    };
    let mut out = Vec::new();
    types::put_answered(&mut out, &made);
    Ok(out)
}
