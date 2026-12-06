//! \[EXTENSION\] The seed a page node's settings give a range made new
//! (RULES.md D3600, D3608). CLUSTER.SEED_BACKUP names the backup and
//! CLUSTER.SEED_ARCHIVE the archive, and a seed recovers to the archive's
//! end, or stops where CLUSTER.SEED_UNTIL_TIME, CLUSTER.SEED_UNTIL_LSN or
//! CLUSTER.SEED_UNTIL_POINT says, as `turboreld --restore` stops at
//! `--until-time`, `--until-lsn` or `--until-point`. At most one of them
//! is set, and a time or a point is reached through the archive alone.
//! The page node empties the settings once their seed is done
//! (`pages/emptied.rs`, RULES.md D3980).

use turborel::backup::seed::RecoveryTarget;
use turborel::db::Database;
use turborel::error::{Code, Result, SqlError};
use turborel::log::Lsn;
use turborel::value::datetime::{Moment, parse, utc_of_unix};

use super::pages::RangeSeed;
use crate::settings;
use crate::settings::cluster::{SEED_ARCHIVE, SEED_BACKUP, SEED_UNTIL_LSN, SEED_UNTIL_POINT, SEED_UNTIL_TIME};

/// \[DESIGN\] The microseconds of a minute, a zone's unit.
const MICROS_PER_MINUTE: i64 = 60_000_000;

/// An error of the seed's settings.
fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D3608: {why}"))
}

/// \[EXTENSION\] The seed `db`'s settings give a range made new, if a
/// backup is named, as the module says.
///
/// # Errors
///
/// SQLCODE -910 if more than one of the CLUSTER.SEED_UNTIL settings is
/// set, the time written is no timestamp, or a time or a point is named
/// with no archive.
pub fn seed_of(db: &Database) -> Result<Option<RangeSeed>> {
    let until = until(db)?;
    let Some(backup) = Some(settings::text(db, SEED_BACKUP)).filter(|b| !b.is_empty()) else { return Ok(None) };
    let archive = Some(settings::text(db, SEED_ARCHIVE)).filter(|a| !a.is_empty());
    if archive.is_none() && matches!(until, RecoveryTarget::Point(_) | RecoveryTarget::Time(_)) {
        return Err(refused("a time or a point is reached through the archive, so CLUSTER.SEED_ARCHIVE names one"));
    }
    Ok(Some(RangeSeed { backup, archive, until }))
}

/// Where `db`'s settings stop a seed, as the module says.
fn until(db: &Database) -> Result<RecoveryTarget> {
    let time = settings::text(db, SEED_UNTIL_TIME);
    let position = u64::try_from(settings::count(db, SEED_UNTIL_LSN)).unwrap_or(u64::MAX);
    let point = settings::text(db, SEED_UNTIL_POINT);
    let mut targets = Vec::new();
    if !time.trim().is_empty() {
        targets.push(RecoveryTarget::Time(instant(time.trim())?));
    }
    if position > 0 {
        targets.push(RecoveryTarget::Position(Lsn(position)));
    }
    if !point.trim().is_empty() {
        targets.push(RecoveryTarget::Point(point.trim().to_uppercase()));
    }
    let last = targets.pop();
    if !targets.is_empty() {
        return Err(refused("a seed stops at one place, so one CLUSTER.SEED_UNTIL setting alone is set"));
    }
    Ok(last.unwrap_or(RecoveryTarget::End))
}

/// The instant `text` writes, a timestamp of UTC unless it writes its
/// zone, as microseconds from 1970-01-01 00:00:00 UTC, as `turboreld`
/// reads `--until-time`.
fn instant(text: &str) -> Result<i64> {
    let written = parse(Moment::Timestamp, text)
        .ok_or_else(|| refused(&format!("CLUSTER.SEED_UNTIL_TIME takes a timestamp, YYYY-MM-DD HH:MM:SS, not {text}")))?;
    let zone = i64::from(written.zone.unwrap_or(0)).saturating_mul(MICROS_PER_MINUTE);
    Ok(written.local.saturating_sub(zone).saturating_sub(utc_of_unix(0)))
}
