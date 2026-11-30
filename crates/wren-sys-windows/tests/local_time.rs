// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform tests of the clock and the local zone on Windows (design sections 4.1, 4.4 and 11.2).

#![cfg(target_os = "windows")]

use std::time::{SystemTime, UNIX_EPOCH};

use wren_core::clock::Clock;
use wren_core::ifaces::LocalTime;
use wren_sys_windows::{SystemClock, WindowsLocalTime};

#[test]
fn the_local_offset_now_is_a_whole_number_of_minutes_within_the_real_range() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("the clock is after 1970")
        .as_secs();
    let offset = WindowsLocalTime
        .offset_secs(i64::try_from(now).expect("a time fits"))
        .expect("the system converts the current time");
    assert!((-50_400..=50_400).contains(&offset), "{offset}");
    assert_eq!(offset % 60, 0);
}

#[test]
fn a_time_the_system_cannot_convert_has_no_offset() {
    assert_eq!(WindowsLocalTime.offset_secs(i64::MIN), None);
}

#[test]
fn the_wall_clock_agrees_with_the_system_clock_to_a_few_seconds() {
    let system = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("the clock is after 1970")
        .as_secs() as i64;
    let wall = SystemClock::new().wall().unix_secs();
    assert!((wall - system).abs() <= 5, "wall {wall} system {system}");
}

#[test]
fn the_steady_clock_starts_near_zero_and_does_not_go_back() {
    let clock = SystemClock::new();
    let first = clock.steady();
    assert!(first.as_secs() < 5);
    assert!(clock.steady() >= first);
}
