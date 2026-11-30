//! The Gregorian types [Schema2 §3.2.10 to §3.2.14], `xs:gYearMonth`,
//! `xs:gYear`, `xs:gMonthDay`, `xs:gDay` and `xs:gMonth`. Each is a period
//! held as its starting instant, the date its fields and a template give
//! the fields it has not [XQueryFO §10.4.17 to §10.4.21].
//!
//! \[DESIGN\] The template year of a recurring value is 1972, a leap year,
//! so --02-29 is a value (RULES.md D106). Its template month is December,
//! of 31 days, so ---31 is a value too. XQueryFO's templates for equality
//! name them.

use super::moment::{Moment, Shape};
use crate::value::datetime::{civil_from_days, days_from_civil};

/// [XQueryFO §10.4.19 to §10.4.21] The year of the template of the
/// recurring types.
const TEMPLATE_YEAR: i64 = 1972;
/// [XQueryFO §10.4.21] The month of the template of `xs:gDay`.
const TEMPLATE_MONTH: i64 = 12;
/// The first day of a month, and the first month of a year, as a field
/// writes it.
const FIRST: &str = "01";
/// The digits of a month's or a day's field.
const FIELD: usize = 2;

/// The date, yyyy-mm-dd, of the starting instant of `body`, a literal of
/// the Gregorian type of `shape` without its time zone [Schema2
/// §3.2.10.1 to §3.2.14.1]: CCYY-MM, CCYY, --MM-DD, ---DD or --MM--; none
/// if it is of none of their forms. The date is read as a date's is, so
/// its year, month and day are checked as a date's are.
pub(super) fn as_date(body: &str, shape: Shape) -> Option<String> {
    let two = |s: &str| (s.len() == FIELD && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.to_owned());
    Some(match shape {
        Shape::GYearMonth => {
            let (year, month) = body.rsplit_once('-')?;
            format!("{year}-{}-{FIRST}", two(month)?)
        }
        Shape::GYear => format!("{body}-{FIRST}-{FIRST}"),
        Shape::GMonthDay => {
            let (month, day) = body.strip_prefix("--")?.split_once('-')?;
            format!("{TEMPLATE_YEAR}-{}-{}", two(month)?, two(day)?)
        }
        Shape::GDay => format!("{TEMPLATE_YEAR}-{TEMPLATE_MONTH}-{}", two(body.strip_prefix("---")?)?),
        Shape::GMonth => format!("{TEMPLATE_YEAR}-{}-{FIRST}", two(body.strip_prefix("--")?.strip_suffix("--")?)?),
        Shape::Date | Shape::Time | Shape::DateTime => return None,
    })
}

impl Moment {
    /// The fields of its Gregorian type, as its literals write them
    /// [Schema2 §3.2.10.1 to §3.2.14.1], without its time zone.
    pub(super) fn gregorian_text(&self) -> String {
        let (year, month, day) = civil_from_days(self.days);
        match self.shape {
            Shape::GYearMonth => format!("{year:04}-{month:02}"),
            Shape::GYear => format!("{year:04}"),
            Shape::GMonthDay => format!("--{month:02}-{day:02}"),
            Shape::GDay => format!("---{day:02}"),
            Shape::GMonth => format!("--{month:02}--"),
            Shape::Date | Shape::Time | Shape::DateTime => String::new(),
        }
    }

    /// The value of the Gregorian type of `shape` of its date's fields and
    /// its time zone [XQueryFO §17.1.5]. Its date's fields are of a date
    /// within the limits, and a template's year is a leap year and its
    /// month of 31 days, so they make a date as they are.
    pub(super) fn to_gregorian(self, shape: Shape) -> Moment {
        let (year, month, day) = civil_from_days(self.days);
        let (year, month, day) = match shape {
            Shape::GYearMonth => (year, month, 1),
            Shape::GYear => (year, 1, 1),
            Shape::GMonthDay => (TEMPLATE_YEAR, month, day),
            Shape::GDay => (TEMPLATE_YEAR, TEMPLATE_MONTH, day),
            Shape::GMonth => (TEMPLATE_YEAR, month, 1),
            Shape::Date | Shape::Time | Shape::DateTime => return self,
        };
        Moment { shape, days: days_from_civil(year, month, day), micros: 0, zone: self.zone }
    }
}
