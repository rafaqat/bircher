//! The calendar day of a time, in the time zone of this Mac.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalDay {
    pub year: i32,
    /// 1 is January.
    pub month: u32,
    pub day: u32,
    /// 0 is Sunday.
    pub weekday: u32,
}

/// The day of a time in milliseconds since 1970, or `None` when the system cannot give it.
pub fn local_day(at_ms: i64) -> Option<LocalDay> {
    let seconds = at_ms.div_euclid(1000) as libc::time_t;
    // SAFETY: `tm` is plain data, and zero is a valid value of each field.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: the two pointers are valid for the call, and `localtime_r` keeps none of them.
    if unsafe { libc::localtime_r(&seconds, &mut tm) }.is_null() {
        return None;
    }
    Some(LocalDay {
        year: tm.tm_year + 1900,
        month: tm.tm_mon.rem_euclid(12) as u32 + 1,
        day: tm.tm_mday as u32,
        weekday: tm.tm_wday.rem_euclid(7) as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_has_its_day() {
        // 3 March 2026, 12:00 UTC. It is the same day in each time zone from UTC-11 to UTC+11.
        assert_eq!(
            local_day(1_772_539_200_000),
            Some(LocalDay {
                year: 2026,
                month: 3,
                day: 3,
                weekday: 2,
            })
        );
    }
}
