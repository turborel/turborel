//! [ISO/IEC 9075:1992 §16.5] SET TIME ZONE, which sets a session's time
//! zone displacement, the setting SESSION.TIME_ZONE (RULES.md D54).

use super::{Session, State};
use crate::ast::ValueExpression;
use crate::binder::{self, displacement_of, is_displacement};
use crate::error::{Code, Result, SqlState, fail, fail_with};
use crate::exec::{Heard, eval};
use crate::params::Params;
use crate::settings::SESSION_TIME_ZONE;
use crate::value::datetime::displacement_range;
use crate::value::{Datetime, Value};

impl Session {
    /// [ISO/IEC 9075:1992 §16.5] SET TIME ZONE `v`, an INTERVAL HOUR TO
    /// MINUTE [SR1], from `MIN_DISPLACEMENT` to `MAX_DISPLACEMENT`. Any
    /// other value raises SQLSTATE 22009 [ISO/IEC 9075-2:2023 §19.4 GR1b].
    /// With no `v`, for LOCAL, the session takes its original displacement
    /// again, the database's as its first statement began [GR1a, §4.45.2]
    /// (`db/clock.rs`, RULES.md D3861).
    pub(super) fn set_time_zone(&self, st: &State, v: Option<&ValueExpression>, params: &Params) -> Result<()> {
        let name = st.settings.definition(SESSION_TIME_ZONE).map(|d| d.name.clone()).unwrap_or_default();
        let Some(v) = v else { return self.own.borrow_mut().set(&st.settings, &name, None) };
        let (e, t) = self.bound(st, params, |cx| binder::bind_value(cx, v))?;
        if !is_displacement(&t) {
            return fail(
                Code::SyntaxRule,
                format!("[ISO/IEC 9075:1992 §16.5 SR1] SET TIME ZONE takes an INTERVAL HOUR TO MINUTE, not {t}"),
            );
        }
        let value = eval(&e, &Vec::new(), &Heard(self.stop.warnings()))?;
        let Some(zone) = displacement_of(&value) else {
            let msg =
                format!("[ISO/IEC 9075-2:2023 §19.4 GR1b ii] {} is no time zone displacement {}", value.to_literal(), displacement_range());
            return fail_with(Code::Data, SqlState::INVALID_TIME_ZONE_DISPLACEMENT, msg);
        };
        self.own.borrow_mut().set(&st.settings, &name, Some(&Value::Char(Datetime::displacement_text(zone).into())))
    }
}
