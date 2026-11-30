// SPDX-License-Identifier: AGPL-3.0-or-later
//! The system clock, the local zone, and the user's home folder (design sections 4.2, 4.4 and 3.3).

use std::ffi::{CStr, OsStr};
use std::mem;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::ptr;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use wren_core::clock::{Clock, UtcTime};
use wren_core::ifaces::LocalTime;

/// The effective user id of this process. A call that cannot fail.
pub fn effective_uid() -> u32 {
    // SAFETY: geteuid takes no arguments and has no failure mode.
    unsafe { libc::geteuid() }
}

/// The buffer the user database writes its strings into. A home folder path is far shorter.
const PASSWD_BUF: usize = 16_384;

/// The home folder of this user, from the user database (`getpwuid_r`), never from `$HOME`
/// (design section 4.2). `None` when the database has no entry, or the folder is not absolute.
pub fn home_dir() -> Option<PathBuf> {
    let mut entry: libc::passwd = zeroed_passwd();
    let mut buf = vec![0_u8; PASSWD_BUF];
    let mut found: *mut libc::passwd = ptr::null_mut();
    // SAFETY: `entry`, `buf` and `found` are valid for the call, and `buf.len()` is its size. The
    // call writes only inside them. The strings it returns point into `buf`, which lives until
    // the end of this function.
    let rc = unsafe {
        libc::getpwuid_r(
            effective_uid(),
            &mut entry,
            buf.as_mut_ptr().cast(),
            buf.len(),
            &mut found,
        )
    };
    if rc != 0 || found.is_null() || entry.pw_dir.is_null() {
        return None;
    }
    // SAFETY: `entry.pw_dir` is a C string that the call above wrote into `buf`, which is alive.
    let dir = unsafe { CStr::from_ptr(entry.pw_dir) };
    let path = PathBuf::from(OsStr::from_bytes(dir.to_bytes()));
    path.is_absolute().then_some(path)
}

/// An all-zero `passwd`, which the user database then fills.
fn zeroed_passwd() -> libc::passwd {
    // SAFETY: an all-zero `passwd` is a valid value of the C struct (integers and null pointers).
    unsafe { mem::zeroed() }
}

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

/// The folders of zone files that belong to the system. Only root can write them.
const SYSTEM_ZONE_DIRS: [&[u8]; 2] = [b"/usr/share/zoneinfo", b"/var/db/timezone/zoneinfo"];
/// The system's own zone files.
const SYSTEM_ZONE_FILES: [&[u8]; 2] = [b"/etc/localtime", b"/var/db/timezone/localtime"];

/// Whether the C library, given these values of `TZ` and `TZDIR`, reads the zone only from a place
/// of the system (design section 10.3: no path that is read comes from a variable a user can set,
/// and no open blocks). The rule is the one of the Linux layer.
///
/// The C library opens the file that `TZ` names, with a blocking open: an absolute path as it is,
/// any other name inside the zone folder, which `TZDIR` can move, and `..` leaves that folder. One
/// leading `:` is not part of the name. So the zone is the system's when `TZDIR` is unset or names
/// a system zone folder, and `TZ` is unset, or has no `..` part and is a system zone file, a path
/// inside a system zone folder, or not absolute (a zone name, or a rule such as `CET-1CEST`).
fn zone_is_the_systems(tz: Option<&OsStr>, tzdir: Option<&OsStr>) -> bool {
    if let Some(dir) = tzdir
        && !SYSTEM_ZONE_DIRS.contains(&dir.as_bytes())
    {
        return false;
    }
    let Some(tz) = tz else {
        return true;
    };
    let bytes = tz.as_bytes();
    let name = bytes.strip_prefix(b":").unwrap_or(bytes);
    if name.split(|byte| *byte == b'/').any(|part| part == b"..") {
        return false;
    }
    if name.first() != Some(&b'/') {
        return true;
    }
    SYSTEM_ZONE_FILES.contains(&name)
        || SYSTEM_ZONE_DIRS.iter().any(|dir| {
            name.strip_prefix(*dir)
                .is_some_and(|rest| rest.first() == Some(&b'/'))
        })
}

/// The local zone's offset from UTC, from the C library (design section 4.1, "Local time").
#[derive(Debug, Clone, Copy, Default)]
pub struct MacosLocalTime;

impl LocalTime for MacosLocalTime {
    /// `None` when the conversion fails, and when `TZ` or `TZDIR` would make the C library open a
    /// file of the user's choice. That file is never opened, and the time then shows in UTC.
    fn offset_secs(&self, unix_secs: i64) -> Option<i32> {
        let tz = std::env::var_os("TZ");
        let tzdir = std::env::var_os("TZDIR");
        if !zone_is_the_systems(tz.as_deref(), tzdir.as_deref()) {
            return None;
        }
        let time = libc::time_t::try_from(unix_secs).ok()?;
        let mut tm: libc::tm = zeroed_tm();
        // SAFETY: `time` and `tm` are valid for the call, and localtime_r writes only into `tm`.
        // It returns null on failure, which is checked before `tm` is read.
        let out = unsafe { libc::localtime_r(&time, &mut tm) };
        if out.is_null() {
            return None;
        }
        i32::try_from(tm.tm_gmtoff).ok()
    }
}

/// An all-zero `tm`, which the C library then fills.
fn zeroed_tm() -> libc::tm {
    // SAFETY: an all-zero `tm` is a valid value of the C struct (integers and null pointers).
    unsafe { mem::zeroed() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn systems(tz: Option<&str>, tzdir: Option<&str>) -> bool {
        zone_is_the_systems(tz.map(OsStr::new), tzdir.map(OsStr::new))
    }

    #[test]
    fn a_zone_of_the_system_is_used() {
        for tz in [
            None,
            Some(""),
            Some("Europe/Paris"),
            Some(":Europe/Paris"),
            Some("CET-1CEST,M3.5.0,M10.5.0/3"),
            Some("<+0330>-3:30"),
            Some("/etc/localtime"),
            Some(":/etc/localtime"),
            Some("/usr/share/zoneinfo/Etc/UTC"),
            Some("/var/db/timezone/zoneinfo/Etc/UTC"),
            // Only one colon is taken off: the rest is a name inside the zone folder.
            Some("::/tmp/zone"),
        ] {
            assert!(systems(tz, None), "{tz:?}");
        }
        assert!(systems(Some("Europe/Paris"), Some("/usr/share/zoneinfo")));
        assert!(systems(None, Some("/var/db/timezone/zoneinfo")));
    }

    #[test]
    fn a_zone_from_a_path_the_user_chose_is_not_used() {
        for tz in [
            "/tmp/zone",
            ":/tmp/zone",
            "/",
            "/etc/localtime/../../tmp/zone",
            "../../../tmp/zone",
            ":../zone",
            "Europe/../../../../tmp/zone",
            "/usr/share/zoneinfo/../../../tmp/zone",
            "/usr/share/zoneinfo-of-mine/zone",
            "/usr/share/zoneinfo",
            "/etc/localtime2",
        ] {
            assert!(!systems(Some(tz), None), "{tz:?}");
        }
        for tzdir in ["/tmp", "", "/usr/share/zoneinfo/", "/usr/share/zoneinfo/.."] {
            assert!(!systems(None, Some(tzdir)), "{tzdir:?}");
            assert!(!systems(Some("Europe/Paris"), Some(tzdir)), "{tzdir:?}");
        }
    }

    /// Run by the test below in a child process whose `HOME` is not the user's home folder.
    #[test]
    #[ignore = "a helper of the test below, which runs it in a child process"]
    fn child_prints_the_home_folder() {
        println!("HOME-FOLDER:{:?}", home_dir());
    }

    #[test]
    fn the_home_folder_comes_from_the_user_database_and_not_from_the_home_variable() {
        let exe = std::env::current_exe().expect("the test program's path");
        let out = std::process::Command::new(exe)
            .args([
                "--ignored",
                "--exact",
                "system::tests::child_prints_the_home_folder",
                "--nocapture",
            ])
            .env("HOME", "/wren-test-not-the-home-folder")
            .output()
            .expect("the child runs");
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let line = text
            .lines()
            .find(|line| line.starts_with("HOME-FOLDER:"))
            .expect("the child printed its home folder");
        // The values are compared and not shown, so a failure does not print a home folder.
        assert!(line == format!("HOME-FOLDER:{:?}", home_dir()));
        assert!(!line.contains("wren-test-not-the-home-folder"));
    }

    #[test]
    fn the_home_folder_is_an_absolute_path_from_the_user_database() {
        let home = home_dir().expect("the user database gives a home folder");
        assert!(home.is_absolute());
    }
}
