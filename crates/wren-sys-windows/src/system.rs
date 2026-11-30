// SPDX-License-Identifier: AGPL-3.0-or-later
//! The system clock, the local zone, and the known folders of the notice files (design sections 4.1,
//! 4.2, 4.4 and 3.3).

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::ptr::null_mut;
use std::slice;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows_sys::Win32::UI::Shell::SHGetKnownFolderPath;
use windows_sys::core::GUID;
use wren_core::clock::{Clock, UtcTime};
use wren_core::ifaces::LocalTime;

/// The seconds from 1601-01-01 to 1970-01-01, the offset of the Windows file-time epoch.
const UNIX_EPOCH_IN_FILETIME_SECS: i64 = 11_644_473_600;

/// The 100-nanosecond intervals of a second.
const FILETIME_TICKS_PER_SEC: i64 = 10_000_000;

/// The wall clock of the system and a steady clock from the moment it was made.
#[derive(Debug)]
pub struct SystemClock {
    origin: Instant,
}

impl SystemClock {
    /// A clock whose steady time starts at zero now.
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn wall(&self) -> UtcTime {
        let since = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or(Duration::ZERO);
        let secs = i64::try_from(since.as_secs()).unwrap_or(i64::MAX);
        // `subsec_nanos` is always below one billion, so the constructor gives `Some`.
        UtcTime::new(secs, since.subsec_nanos()).unwrap_or(UtcTime::EPOCH)
    }

    fn steady(&self) -> Duration {
        self.origin.elapsed()
    }
}

/// The days from 1970-01-01 to the given civil date (proleptic Gregorian; Howard Hinnant's algorithm).
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = (if year >= 0 { year } else { year - 399 }) / 400;
    let year_of_era = year - era * 400;
    let shifted_month = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The seconds from 1970-01-01T00:00:00 to the time of a `SYSTEMTIME` read as a civil time.
pub fn civil_secs(time: &SYSTEMTIME) -> i64 {
    let days = days_from_civil(
        i64::from(time.wYear),
        i64::from(time.wMonth),
        i64::from(time.wDay),
    );
    days * 86_400
        + i64::from(time.wHour) * 3_600
        + i64::from(time.wMinute) * 60
        + i64::from(time.wSecond)
}

/// The local zone's offset from UTC, from the system's own conversion (design section 4.1, "Local time").
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowsLocalTime;

impl LocalTime for WindowsLocalTime {
    /// The offset in seconds east of UTC at `unix_secs`, read as the difference of the local and the UTC
    /// civil time that the system gives for that moment. `None` when the system does not convert it.
    fn offset_secs(&self, unix_secs: i64) -> Option<i32> {
        let ticks = unix_secs
            .checked_add(UNIX_EPOCH_IN_FILETIME_SECS)?
            .checked_mul(FILETIME_TICKS_PER_SEC)?;
        let ticks = u64::try_from(ticks).ok()?;
        let filetime = FILETIME {
            dwLowDateTime: ticks as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        };
        // SAFETY: `SYSTEMTIME` is a plain C struct, and the zero value is valid for it.
        let mut utc: SYSTEMTIME = unsafe { std::mem::zeroed() };
        // SAFETY: `filetime` and `utc` are valid for the call, and the call writes only `utc`.
        if unsafe { FileTimeToSystemTime(&filetime, &mut utc) } == 0 {
            return None;
        }
        // SAFETY: `SYSTEMTIME` is a plain C struct, and the zero value is valid for it.
        let mut local: SYSTEMTIME = unsafe { std::mem::zeroed() };
        // SAFETY: a null zone asks for the zone of this computer; `utc` and `local` are valid for the call,
        // and the call writes only `local`.
        if unsafe { SystemTimeToTzSpecificLocalTime(null_mut(), &utc, &mut local) } == 0 {
            return None;
        }
        i32::try_from(civil_secs(&local) - civil_secs(&utc)).ok()
    }
}

/// The path of a known folder, from the system (`SHGetKnownFolderPath`). Nothing here reads an
/// environment variable (design 10.3). `None` when the system does not give an absolute path.
pub fn known_folder(id: &GUID) -> Option<PathBuf> {
    let mut path = null_mut();
    // SAFETY: `id` is valid for the call, and `path` is written by it, with memory the system allocates.
    // The token argument is null: the current user.
    let status = unsafe { SHGetKnownFolderPath(id, 0, null_mut(), &mut path) };
    if path.is_null() {
        return None;
    }
    // The system's own rule: the string is freed with `CoTaskMemFree` whether the call succeeded or not.
    // SAFETY: `path` came from `SHGetKnownFolderPath`, is read only up to its NUL terminator, and is
    // freed once, here, after its units are copied.
    let text = unsafe {
        let text = if status == 0 {
            let mut len = 0_usize;
            while *path.add(len) != 0 {
                len += 1;
            }
            Some(OsString::from_wide(slice::from_raw_parts(path, len)))
        } else {
            None
        };
        CoTaskMemFree(path.cast_const().cast());
        text
    };
    let path = PathBuf::from(text?);
    path.is_absolute().then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_civil_day_count_is_zero_at_the_unix_epoch_and_counts_leap_days() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(1969, 12, 31), -1);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        assert_eq!(days_from_civil(2000, 2, 29), 11_016);
        assert_eq!(days_from_civil(2026, 1, 1), 20_454);
        assert_eq!(days_from_civil(2026, 11, 30), 20_787);
        assert_eq!(
            days_from_civil(1600, 3, 1) - days_from_civil(1600, 2, 28),
            2,
            "1600 was a leap year"
        );
        assert_eq!(
            days_from_civil(1900, 3, 1) - days_from_civil(1900, 2, 28),
            1,
            "1900 was not"
        );
    }

    #[test]
    fn a_systemtime_gives_its_seconds_from_the_epoch_as_a_civil_time() {
        let time = SYSTEMTIME {
            wYear: 2026,
            wMonth: 11,
            wDayOfWeek: 0,
            wDay: 30,
            wHour: 9,
            wMinute: 0,
            wSecond: 0,
            wMilliseconds: 0,
        };
        assert_eq!(civil_secs(&time), 20_787 * 86_400 + 9 * 3_600);
    }

    #[test]
    fn the_local_offset_is_a_whole_number_of_quarter_hours_within_the_real_range() {
        let offset = WindowsLocalTime
            .offset_secs(1_795_000_000)
            .expect("the system converts a current time");
        assert!((-50_400..=50_400).contains(&offset), "{offset}");
        assert_eq!(offset % 60, 0, "the system's offsets are whole minutes");
    }

    #[test]
    fn a_time_before_the_file_time_epoch_has_no_offset_and_does_not_panic() {
        assert_eq!(WindowsLocalTime.offset_secs(-11_644_473_601), None);
        assert!(WindowsLocalTime.offset_secs(i64::MAX).is_none());
    }

    #[test]
    fn a_folder_id_the_system_does_not_know_has_no_path() {
        let nothing = GUID {
            data1: 0,
            data2: 0,
            data3: 0,
            data4: [0; 8],
        };
        assert_eq!(known_folder(&nothing), None);
    }

    #[test]
    fn the_program_data_and_local_application_data_folders_are_absolute_and_exist() {
        use windows_sys::Win32::UI::Shell::{FOLDERID_LocalAppData, FOLDERID_ProgramData};
        let local =
            known_folder(&FOLDERID_LocalAppData).expect("the local application data folder");
        assert!(local.is_absolute());
        let data = known_folder(&FOLDERID_ProgramData).expect("the program data folder");
        assert!(data.is_absolute());
        assert!(
            local.is_dir(),
            "the folder is read only, never written by these tests"
        );
    }

    #[test]
    fn the_system_clock_is_after_2020_and_its_steady_time_does_not_go_back() {
        let clock = SystemClock::new();
        assert!(clock.wall().unix_secs() > 1_577_836_800);
        let first = clock.steady();
        assert!(clock.steady() >= first);
    }
}
