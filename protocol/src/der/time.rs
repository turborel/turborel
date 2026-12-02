//! \[DESIGN\] The times of a certificate's validity [RFC 5280 §4.1.2.5],
//! read from their DER. Each is a UTCTime or a GeneralizedTime. RFC 5280
//! has a certificate authority write a year through 2049 as UTCTime and a
//! later one as GeneralizedTime, and has an application read either. So
//! both are read whatever the year. Each is read only in the form the
//! profile allows, in Greenwich Mean Time and to the second, as
//! `YYMMDDHHMMSSZ` [RFC 5280 §4.1.2.5.1] or `YYYYMMDDHHMMSSZ` [RFC 5280
//! §4.1.2.5.2]. A UTCTime's two digits of year are 19YY from 50 and 20YY
//! below. A time is kept as written, for showing, and as seconds from the
//! Unix epoch on the proleptic Gregorian calendar, for comparing.

use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::element;

/// \[DESIGN\] DER's tag of a UTCTime, universal 23 [ITU-T X.680].
pub const UTC_TIME: u8 = 0x17;
/// \[DESIGN\] DER's tag of a GeneralizedTime, universal 24 [ITU-T X.680].
pub const GENERALIZED_TIME: u8 = 0x18;

/// \[DESIGN\] The length of a UTCTime as RFC 5280 §4.1.2.5.1 has it,
/// `YYMMDDHHMMSSZ`.
const UTC_LENGTH: usize = 13;
/// \[DESIGN\] The length of a GeneralizedTime as RFC 5280 §4.1.2.5.2 has
/// it, `YYYYMMDDHHMMSSZ`.
const GENERALIZED_LENGTH: usize = 15;
/// \[DESIGN\] The digits of a UTCTime's year.
const UTC_YEAR_DIGITS: usize = 2;
/// \[DESIGN\] The digits of a GeneralizedTime's year.
const GENERALIZED_YEAR_DIGITS: usize = 4;
/// \[DESIGN\] The letter both end with, Zulu, Greenwich Mean Time.
const ZULU: u8 = b'Z';
/// \[DESIGN\] RFC 5280 §4.1.2.5.1. A UTCTime's YY at or above it is 19YY,
/// and below it 20YY.
const UTC_PIVOT: u32 = 50;
/// \[DESIGN\] The century of a UTCTime's YY at or above `UTC_PIVOT`.
const UTC_EARLY_CENTURY: u32 = 1900;
/// \[DESIGN\] The century of a UTCTime's YY below `UTC_PIVOT`.
const UTC_LATE_CENTURY: u32 = 2000;
/// The digits of each field after the year.
const FIELD_DIGITS: usize = 2;
/// The base the digits are written in.
const DECIMAL: u32 = 10;
/// The days of each month of a common year, January first.
const MONTH_DAYS: [u32; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
/// February, the month a leap year lengthens.
const FEBRUARY: u32 = 2;
/// The hours of a day, the minutes of an hour and the seconds of a
/// minute, each counted from 0. A leap second is not written in a
/// certificate.
const HOURS: u32 = 24;
/// See `HOURS`.
const MINUTES: u32 = 60;
/// See `HOURS`.
const SECONDS: u32 = 60;
/// The Gregorian calendar's leap years. Every fourth is one, but not every
/// hundredth, but every four hundredth.
const LEAP_EVERY: u32 = 4;
/// See `LEAP_EVERY`.
const LEAP_SKIPPED: u32 = 100;
/// See `LEAP_EVERY`.
const LEAP_KEPT: u32 = 400;
/// The year of the Unix epoch, which began at its first second.
const EPOCH_YEAR: i64 = 1970;
/// The days of a common year.
const YEAR_DAYS: i64 = 365;
/// The seconds of a day, an hour and a minute.
const DAY_SECONDS: i64 = 86_400;
/// See `DAY_SECONDS`.
const HOUR_SECONDS: i64 = 3_600;
/// See `DAY_SECONDS`.
const MINUTE_SECONDS: i64 = 60;

/// A time of a certificate, in Greenwich Mean Time and to the second. It
/// orders as time does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Time {
    /// Seconds from the Unix epoch, before it negative.
    unix: i64,
    /// The year, month, day, hour, minute and second, as written.
    civil: [u32; 6],
}

impl Time {
    /// The seconds from the Unix epoch, 1970-01-01 00:00:00 UTC, to the
    /// time, negative before it.
    pub fn unix_seconds(&self) -> i64 {
        self.unix
    }

    /// The time as the platform's, if the platform can hold it.
    pub fn system_time(&self) -> Option<SystemTime> {
        let span = Duration::from_secs(self.unix.unsigned_abs());
        if self.unix < 0 { UNIX_EPOCH.checked_sub(span) } else { UNIX_EPOCH.checked_add(span) }
    }
}

impl fmt::Display for Time {
    /// As `2049-12-31 23:59:59 UTC`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [year, month, day, hour, minute, second] = self.civil;
        write!(f, "{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} UTC")
    }
}

/// The time the DER element `der` begins with, a UTCTime or a
/// GeneralizedTime as RFC 5280 §4.1.2.5 profiles them, and the rest after
/// it. It is none if the element is neither, is not of the profile's form,
/// or names no day or time there is.
pub fn time(der: &[u8]) -> Option<(Time, &[u8])> {
    let (tag, body, rest) = element(der)?;
    let (digits, length) = match tag {
        UTC_TIME => (UTC_YEAR_DIGITS, UTC_LENGTH),
        GENERALIZED_TIME => (GENERALIZED_YEAR_DIGITS, GENERALIZED_LENGTH),
        _ => return None,
    };
    let (zulu, text) = body.split_last()?;
    if body.len() != length || *zulu != ZULU {
        return None;
    }
    let (year, after) = text.split_at_checked(digits)?;
    let year = number(year)?;
    let year = if tag != UTC_TIME {
        year
    } else if year >= UTC_PIVOT {
        year.checked_add(UTC_EARLY_CENTURY)?
    } else {
        year.checked_add(UTC_LATE_CENTURY)?
    };
    Some((civil(year, after)?, rest))
}

/// The number the ASCII digits `text` write, none if one is no digit.
fn number(text: &[u8]) -> Option<u32> {
    text.iter().try_fold(0_u32, |n, b| n.checked_mul(DECIMAL)?.checked_add(char::from(*b).to_digit(DECIMAL)?))
}

/// The time of the year `year` that `text` writes as `MMDDHHMMSS`, if it
/// is one.
fn civil(year: u32, text: &[u8]) -> Option<Time> {
    let mut parts = text.as_chunks::<FIELD_DIGITS>().0.iter().map(|field| number(field));
    let mut next = || parts.next().flatten();
    let (month, day, hour, minute, second) = (next()?, next()?, next()?, next()?, next()?);
    let in_month = month_days(year, month)?;
    let valid = (1..=in_month).contains(&day) && hour < HOURS && minute < MINUTES && second < SECONDS;
    if !valid {
        return None;
    }
    let days = days_from_epoch(year, month, day)?;
    let clock = i64::from(hour)
        .checked_mul(HOUR_SECONDS)?
        .checked_add(i64::from(minute).checked_mul(MINUTE_SECONDS)?)?
        .checked_add(i64::from(second))?;
    let unix = days.checked_mul(DAY_SECONDS)?.checked_add(clock)?;
    Some(Time { unix, civil: [year, month, day, hour, minute, second] })
}

/// Whether `year` is a leap year of the Gregorian calendar.
fn leap(year: u32) -> bool {
    year.is_multiple_of(LEAP_EVERY) && (!year.is_multiple_of(LEAP_SKIPPED) || year.is_multiple_of(LEAP_KEPT))
}

/// The days of the month `month` of `year`, none if there is no such month.
fn month_days(year: u32, month: u32) -> Option<u32> {
    let days = *MONTH_DAYS.get(usize::try_from(month.checked_sub(1)?).ok()?)?;
    Some(if month == FEBRUARY && leap(year) { days.checked_add(1)? } else { days })
}

/// The leap years from year 1 through `year`, as the Gregorian calendar
/// counts them back before it began, negative for a year before 1.
fn leaps_through(year: i64) -> Option<i64> {
    let every = year.checked_div_euclid(i64::from(LEAP_EVERY))?;
    let skipped = year.checked_div_euclid(i64::from(LEAP_SKIPPED))?;
    let kept = year.checked_div_euclid(i64::from(LEAP_KEPT))?;
    every.checked_sub(skipped)?.checked_add(kept)
}

/// The days from the Unix epoch to the day `day` of the month `month` of
/// `year`, negative before it.
fn days_from_epoch(year: u32, month: u32, day: u32) -> Option<i64> {
    let whole = i64::from(year);
    let years = whole.checked_sub(EPOCH_YEAR)?.checked_mul(YEAR_DAYS)?;
    let leaps = leaps_through(whole.checked_sub(1)?)?.checked_sub(leaps_through(EPOCH_YEAR.checked_sub(1)?)?)?;
    let mut before = 0_u32;
    for earlier in 1..month {
        before = before.checked_add(month_days(year, earlier)?)?;
    }
    years.checked_add(leaps)?.checked_add(i64::from(before))?.checked_add(i64::from(day))?.checked_sub(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The DER of a time of the tag `tag` written `text`.
    fn der(tag: u8, text: &str) -> Vec<u8> {
        [&[tag, u8::try_from(text.len()).unwrap()][..], text.as_bytes()].concat()
    }

    /// The time `text` writes in the tag `tag`, shown, and its seconds.
    fn read(tag: u8, text: &str) -> Option<(String, i64)> {
        time(&der(tag, text)).map(|(t, rest)| {
            assert_eq!(rest, []);
            (t.to_string(), t.unix_seconds())
        })
    }

    /// Verifies: [DESIGN] RFC 5280 §4.1.2.5.1. A UTCTime's YY of 50 or more
    /// is 19YY and one below 50 is 20YY, so 491231235959Z is the last
    /// second of 2049 and 500101000000Z the first of 1950. The seconds are
    /// the Unix epoch's, 0 at 1970-01-01.
    #[test]
    fn a_utc_time_pivots_at_fifty() {
        assert_eq!(read(UTC_TIME, "491231235959Z"), Some(("2049-12-31 23:59:59 UTC".into(), 2_524_607_999)));
        assert_eq!(read(UTC_TIME, "500101000000Z"), Some(("1950-01-01 00:00:00 UTC".into(), -631_152_000)));
        assert_eq!(read(UTC_TIME, "700101000000Z"), Some(("1970-01-01 00:00:00 UTC".into(), 0)));
        assert_eq!(read(UTC_TIME, "000229120000Z").map(|t| t.1), Some(951_825_600), "2000 is a leap year");
    }

    /// Verifies: [DESIGN] RFC 5280 §4.1.2.5. A GeneralizedTime is read in
    /// any year, 2050 on as the profile writes it and before 2050 too, as
    /// an application must read either. 99991231235959Z, the profile's time
    /// of no expiry, is read. Times order as time does.
    #[test]
    fn a_generalized_time_is_read_in_any_year() {
        assert_eq!(read(GENERALIZED_TIME, "20500101000000Z"), Some(("2050-01-01 00:00:00 UTC".into(), 2_524_608_000)));
        assert_eq!(read(GENERALIZED_TIME, "20491231235959Z").map(|t| t.1), read(UTC_TIME, "491231235959Z").map(|t| t.1));
        assert_eq!(read(GENERALIZED_TIME, "99991231235959Z").map(|t| t.1), Some(253_402_300_799));
        assert_eq!(read(GENERALIZED_TIME, "00010101000000Z").map(|t| t.1), Some(-62_135_596_800));
        let early = time(&der(UTC_TIME, "491231235959Z")).unwrap().0;
        let late = time(&der(GENERALIZED_TIME, "20500101000000Z")).unwrap().0;
        assert!(early < late);
        assert_eq!(late.system_time().unwrap().duration_since(UNIX_EPOCH).unwrap().as_secs(), 2_524_608_000);
        assert_eq!(time(&der(UTC_TIME, "500101000000Z")).unwrap().0.system_time().map(|s| s < UNIX_EPOCH), Some(true));
    }

    /// Verifies: [DESIGN] RFC 5280 §4.1.2.5.1, §4.1.2.5.2, R-ERR-1. A time
    /// not of the profile's form is none, and never a panic. The cases are
    /// another tag, no seconds, a time differential, fractional seconds, a
    /// letter for a digit, no Z, month 13, February 29 of a common year,
    /// 1900 among them, day 31 of April, hour 24, minute 60, second 60, and
    /// each length cut short.
    #[test]
    fn a_time_not_of_the_profile_is_none() {
        assert!(read(UTC_TIME, "000229000000Z").is_some(), "2000 is a leap year");
        assert!(read(GENERALIZED_TIME, "20240229000000Z").is_some());
        for (tag, text) in [
            (0x0c, "491231235959Z"),
            (UTC_TIME, "4912312359Z"),
            (UTC_TIME, "491231235959+0100"),
            (GENERALIZED_TIME, "20491231235959.5Z"),
            (UTC_TIME, "4912312359a9Z"),
            (UTC_TIME, "4912312359590"),
            (UTC_TIME, "491301000000Z"),
            (UTC_TIME, "490229000000Z"),
            (GENERALIZED_TIME, "19000229000000Z"),
            (UTC_TIME, "490431000000Z"),
            (UTC_TIME, "490101240000Z"),
            (UTC_TIME, "490101006000Z"),
            (UTC_TIME, "490101000060Z"),
            (UTC_TIME, "490100000000Z"),
            (GENERALIZED_TIME, "491231235959Z"),
            (UTC_TIME, "20491231235959Z"),
        ] {
            assert_eq!(read(tag, text), None, "{text}");
        }
        let whole = der(UTC_TIME, "491231235959Z");
        for cut in 0..whole.len() {
            assert!(time(&whole[..cut]).is_none(), "cut at {cut}");
        }
    }
}
