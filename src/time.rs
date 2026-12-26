//! ZIP stores local wall-clock time, so this needs the system's time zone.

use std::mem::MaybeUninit;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalTime {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl LocalTime {
    pub(crate) fn from_parts(parts: &libc::tm) -> Option<Self> {
        Some(Self {
            year: parts.tm_year.checked_add(1900)?,
            month: parts.tm_mon as u8 + 1,
            day: parts.tm_mday as u8,
            hour: parts.tm_hour as u8,
            minute: parts.tm_min as u8,
            // A leap second would not fit in the DOS format.
            second: (parts.tm_sec as u8).min(59),
        })
    }
}

/// Seconds since 1970 to local time. `None` if the system can't represent it.
pub fn local_time(unix: i64) -> Option<LocalTime> {
    crate::sys::local_time(unix)
}

/// Local time to seconds since 1970.
pub(crate) fn from_local(time: LocalTime) -> Option<i64> {
    // SAFETY: `tm` is plain data and all-zero is valid. `mktime` only reads and updates it.
    let seconds = unsafe {
        let mut parts: libc::tm = MaybeUninit::zeroed().assume_init();
        parts.tm_year = time.year - 1900;
        parts.tm_mon = i32::from(time.month) - 1;
        parts.tm_mday = time.day.into();
        parts.tm_hour = time.hour.into();
        parts.tm_min = time.minute.into();
        parts.tm_sec = time.second.into();
        parts.tm_isdst = -1;
        crate::sys::make_time(&mut parts)
    };
    (seconds != -1).then_some(seconds)
}

/// Date and time as ZIP headers store them: two-second steps, 1980 to 2107.
pub(crate) fn to_dos(unix: i64) -> (u16, u16) {
    const FIRST: (u16, u16) = (0x0021, 0);
    const LAST: (u16, u16) = (0xff9f, 0xbf7d);
    let Some(t) = local_time(unix) else {
        return if unix > 0 { LAST } else { FIRST };
    };
    match t.year {
        ..1980 => FIRST,
        1980..=2107 => (
            ((t.year - 1980) as u16) << 9 | u16::from(t.month) << 5 | u16::from(t.day),
            u16::from(t.hour) << 11 | u16::from(t.minute) << 5 | u16::from(t.second / 2),
        ),
        _ => LAST,
    }
}

/// The opposite of `to_dos`. `None` for what isn't a time.
pub(crate) fn from_dos(date: u16, time: u16) -> Option<i64> {
    let part = |all: u16, shift: u32, bits: u32| (all >> shift & ((1 << bits) - 1)) as u8;
    let local = LocalTime {
        year: 1980 + i32::from(date >> 9),
        month: part(date, 5, 4),
        day: part(date, 0, 5),
        hour: part(time, 11, 5),
        minute: part(time, 5, 6),
        second: part(time, 0, 5) * 2,
    };
    let is_time = (1..=12).contains(&local.month)
        && local.day > 0
        && local.hour < 24
        && local.minute < 60
        && local.second < 60;
    is_time.then(|| from_local(local)).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_time_round_trips() {
        for unix in [315_619_200, 1_000_000_000, 1_766_500_000, 4_000_000_000] {
            assert_eq!(from_local(local_time(unix).unwrap()), Some(unix));
        }
    }

    #[test]
    fn dos_time_is_clamped_to_its_range() {
        assert_eq!(to_dos(0), (0x0021, 0));
        assert_eq!(to_dos(-5_000_000_000), (0x0021, 0));
        assert_eq!(to_dos(5_000_000_000_000), (0xff9f, 0xbf7d));
        assert_eq!(to_dos(i64::MAX), (0xff9f, 0xbf7d));
    }

    #[test]
    fn dos_time_packs_the_fields() {
        let unix = from_local(LocalTime {
            year: 2026,
            month: 12,
            day: 23,
            hour: 14,
            minute: 35,
            second: 59,
        })
        .unwrap();
        let (date, time) = to_dos(unix);
        assert_eq!(
            (date >> 9, date >> 5 & 15, date & 31),
            (2026 - 1980, 12, 23)
        );
        assert_eq!((time >> 11, time >> 5 & 63, time & 31), (14, 35, 29));
        assert_eq!(from_dos(date, time), Some(unix - 1));
        assert_eq!(from_dos(0, 0), None);
        assert_eq!(from_dos(date, 0xffff), None);
    }
}
