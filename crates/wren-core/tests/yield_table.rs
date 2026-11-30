// SPDX-License-Identifier: AGPL-3.0-or-later
//! The yield table of design section 4.3, row by row, with the O14 B session test.

mod common;

use common::{Procs, at, me, now_plus, other_presence, presence_bytes};
use wren_core::ifaces::{PresenceRead, ProcessId};
use wren_core::parts::notice::yield_rule::{Role, decide};

/// A process of this user, started `before` the tray (a smaller start value).
fn earlier() -> ProcessId {
    ProcessId {
        pid: 100,
        start: me().start - 1,
    }
}

/// A fake process table that knows the earlier process as live, in `same` session or not.
fn procs_with(same: Option<bool>) -> Procs {
    Procs {
        live: vec![earlier()],
        sessions: vec![(earlier().pid, same)],
    }
}

fn bytes(file: Vec<u8>) -> PresenceRead {
    PresenceRead::Bytes(file)
}

fn role(read: &PresenceRead, procs: &Procs) -> Role {
    decide(read, me(), now_plus(0), procs)
}

#[test]
fn no_file_and_an_unusable_file_show_and_write() {
    let procs = procs_with(Some(true));
    assert_eq!(role(&PresenceRead::NoFile, &procs), Role::Writer);
    assert_eq!(role(&PresenceRead::Unusable("owner"), &procs), Role::Writer);
}

#[test]
fn a_file_that_is_not_json_or_is_too_large_shows_and_writes() {
    let procs = procs_with(Some(true));
    assert_eq!(role(&bytes(b"{".to_vec()), &procs), Role::Writer);
    assert_eq!(role(&bytes(vec![b' '; 1025]), &procs), Role::Writer);
    assert_eq!(role(&bytes(Vec::new()), &procs), Role::Writer);
}

#[test]
fn a_file_fresh_within_three_minutes_either_way_is_judged_and_one_outside_is_not() {
    let procs = procs_with(Some(true));
    let fresh_behind = presence_bytes(
        &common::utc(at(common::NOW_SECS - 180)),
        "100",
        &earlier().start.to_string(),
    );
    assert_eq!(role(&bytes(fresh_behind), &procs), Role::Yield);
    let fresh_ahead = presence_bytes(
        &common::utc(at(common::NOW_SECS + 180)),
        "100",
        &earlier().start.to_string(),
    );
    assert_eq!(role(&bytes(fresh_ahead), &procs), Role::Yield);
    let stale = presence_bytes(
        &common::utc(at(common::NOW_SECS - 181)),
        "100",
        &earlier().start.to_string(),
    );
    assert_eq!(role(&bytes(stale), &procs), Role::Writer);
    let future = presence_bytes(
        &common::utc(at(common::NOW_SECS + 181)),
        "100",
        &earlier().start.to_string(),
    );
    assert_eq!(role(&bytes(future), &procs), Role::Writer);
}

#[test]
fn a_file_without_a_valid_pid_start_shows_and_writes_even_with_a_live_process() {
    let procs = procs_with(Some(true));
    for pid_start in [
        "",
        "01",
        "+5",
        "x",
        "18446744073709551616",
        "123456789012345678901",
    ] {
        let file = presence_bytes("2026-11-30T09:00:00Z", "100", pid_start);
        assert_eq!(
            role(&bytes(file), &procs),
            Role::Writer,
            "pid_start {pid_start:?}"
        );
    }
    let missing = b"{\"schema\":1,\"written_at\":\"2026-11-30T09:00:00Z\",\"pid\":100}".to_vec();
    assert_eq!(role(&bytes(missing), &procs), Role::Writer);
}

#[test]
fn our_own_file_shows_and_writes() {
    let procs = procs_with(Some(true));
    let ours = other_presence(me());
    assert_eq!(role(&bytes(ours), &procs), Role::Writer);
}

#[test]
fn a_reused_pid_that_is_not_live_with_that_start_shows_and_writes() {
    // The same pid as the earlier process, with another start: not live with that start.
    let procs = Procs {
        live: vec![],
        sessions: vec![(100, Some(true))],
    };
    let file = other_presence(earlier());
    assert_eq!(role(&bytes(file), &procs), Role::Writer);
}

#[test]
fn a_process_that_is_not_live_shows_and_writes_including_a_failed_query() {
    let procs = Procs {
        live: vec![],
        sessions: vec![(100, Some(true))],
    };
    assert_eq!(
        role(&bytes(other_presence(earlier())), &procs),
        Role::Writer
    );
}

#[test]
fn a_live_earlier_process_in_the_same_session_makes_the_tray_yield() {
    let procs = procs_with(Some(true));
    assert_eq!(role(&bytes(other_presence(earlier())), &procs), Role::Yield);
}

#[test]
fn a_live_earlier_process_in_another_session_shows_and_does_not_write() {
    let procs = procs_with(Some(false));
    assert_eq!(
        role(&bytes(other_presence(earlier())), &procs),
        Role::ShowOnly
    );
}

#[test]
fn a_live_earlier_process_whose_session_cannot_be_learned_shows_and_does_not_write() {
    let procs = procs_with(None);
    assert_eq!(
        role(&bytes(other_presence(earlier())), &procs),
        Role::ShowOnly
    );
}

#[test]
fn a_live_process_that_started_after_this_one_shows_and_writes() {
    let later = ProcessId {
        pid: 100,
        start: me().start + 1,
    };
    let procs = Procs {
        live: vec![later],
        sessions: vec![(100, Some(true))],
    };
    assert_eq!(role(&bytes(other_presence(later)), &procs), Role::Writer);
}

#[test]
fn on_an_equal_start_the_lower_pid_started_first() {
    let mine = me();
    let lower = ProcessId {
        pid: mine.pid - 1,
        start: mine.start,
    };
    let higher = ProcessId {
        pid: mine.pid + 1,
        start: mine.start,
    };
    let procs = Procs {
        live: vec![lower, higher],
        sessions: vec![(lower.pid, Some(true)), (higher.pid, Some(true))],
    };
    assert_eq!(role(&bytes(other_presence(lower)), &procs), Role::Yield);
    assert_eq!(role(&bytes(other_presence(higher)), &procs), Role::Writer);
}

#[test]
fn start_values_order_as_integers_not_as_text() {
    // "99" is before "100" as integers, although "99" sorts after "100" as text.
    let before = ProcessId {
        pid: 100,
        start: 99,
    };
    let mine = ProcessId {
        pid: 4312,
        start: 100,
    };
    let procs = Procs {
        live: vec![before],
        sessions: vec![(100, Some(true))],
    };
    let read = bytes(other_presence(before));
    assert_eq!(decide(&read, mine, now_plus(0), &procs), Role::Yield);
    // And the other way round: the tray started at 99 is not after a process started at 100.
    let procs_later = Procs {
        live: vec![ProcessId {
            pid: 100,
            start: 100,
        }],
        sessions: vec![(100, Some(true))],
    };
    let mine_earlier = ProcessId {
        pid: 4312,
        start: 99,
    };
    let read_later = bytes(other_presence(ProcessId {
        pid: 100,
        start: 100,
    }));
    assert_eq!(
        decide(&read_later, mine_earlier, now_plus(0), &procs_later),
        Role::Writer
    );
}

#[test]
fn the_largest_64_bit_value_orders_last() {
    let mine = ProcessId {
        pid: 4312,
        start: u64::MAX,
    };
    let other = ProcessId {
        pid: 100,
        start: u64::MAX - 1,
    };
    let procs = Procs {
        live: vec![other],
        sessions: vec![(100, Some(true))],
    };
    let read = bytes(other_presence(other));
    assert_eq!(decide(&read, mine, now_plus(0), &procs), Role::Yield);
    let mine_first = ProcessId {
        pid: 4312,
        start: u64::MAX - 1,
    };
    let other_last = ProcessId {
        pid: 100,
        start: u64::MAX,
    };
    let procs_last = Procs {
        live: vec![other_last],
        sessions: vec![(100, Some(true))],
    };
    let read_last = bytes(other_presence(other_last));
    assert_eq!(
        decide(&read_last, mine_first, now_plus(0), &procs_last),
        Role::Writer
    );
}

#[test]
fn a_21_digit_start_is_not_a_64_bit_value_and_shows_and_writes() {
    let procs = procs_with(Some(true));
    let file = presence_bytes("2026-11-30T09:00:00Z", "100", "100000000000000000000");
    assert_eq!(role(&bytes(file), &procs), Role::Writer);
}

#[test]
fn two_stale_files_after_a_wake_both_write_and_the_later_one_yields_in_the_same_session() {
    // After a sleep both files are stale for a moment: both trays write.
    let stale = presence_bytes(
        &common::utc(at(common::NOW_SECS - 600)),
        "100",
        &earlier().start.to_string(),
    );
    let procs = procs_with(Some(true));
    assert_eq!(role(&bytes(stale), &procs), Role::Writer);
    // Once the earlier one writes again, the later one yields in the same session.
    assert_eq!(role(&bytes(other_presence(earlier())), &procs), Role::Yield);
}

#[test]
fn a_file_naming_our_own_pid_never_makes_the_tray_yield_to_itself() {
    // The same pid with an earlier start cannot be another live process. If the process table
    // says it is live, in this session, the tray still must not yield to its own pid: a yield
    // here would show no notice at all, from a file that no other app wrote.
    let same_pid_earlier_start = ProcessId {
        pid: me().pid,
        start: me().start - 1,
    };
    let procs = Procs {
        live: vec![same_pid_earlier_start],
        sessions: vec![(me().pid, Some(true))],
    };
    let read = bytes(other_presence(same_pid_earlier_start));
    assert_eq!(role(&read, &procs), Role::Writer);
}

#[test]
fn a_reused_pid_whose_live_process_has_another_start_shows_and_writes() {
    // The file names pid 100 with the earlier start; pid 100 is live now, but it started later
    // (the pid was reused). The file does not name a live process.
    let reused_now = ProcessId {
        pid: 100,
        start: me().start + 5,
    };
    let procs = Procs {
        live: vec![reused_now],
        sessions: vec![(100, Some(true))],
    };
    assert_eq!(
        role(&bytes(other_presence(earlier())), &procs),
        Role::Writer
    );
}

#[test]
fn a_stale_file_decides_nothing_whatever_the_session() {
    for same in [Some(true), Some(false), None] {
        let procs = procs_with(same);
        let stale = presence_bytes(
            &common::utc(at(common::NOW_SECS - 181)),
            "100",
            &earlier().start.to_string(),
        );
        assert_eq!(role(&bytes(stale), &procs), Role::Writer, "{same:?}");
    }
}

#[test]
fn a_start_of_zero_is_earlier_than_any_other_start_and_ties_by_pid() {
    let zero = ProcessId { pid: 100, start: 0 };
    let procs = Procs {
        live: vec![zero],
        sessions: vec![(100, Some(true))],
    };
    assert_eq!(role(&bytes(other_presence(zero)), &procs), Role::Yield);
    let tie_mine = ProcessId { pid: 200, start: 0 };
    assert_eq!(
        decide(&bytes(other_presence(zero)), tie_mine, now_plus(0), &procs),
        Role::Yield
    );
    let tie_lower = ProcessId { pid: 50, start: 0 };
    assert_eq!(
        decide(&bytes(other_presence(zero)), tie_lower, now_plus(0), &procs),
        Role::Writer
    );
}

#[test]
fn members_the_reader_does_not_know_are_ignored_and_a_leading_zero_start_is_not_fresh() {
    let procs = procs_with(Some(true));
    let with_extra = String::from_utf8(other_presence(earlier()))
        .expect("utf-8")
        .replace(
            '}',
            ",\"notified_at\":\"2026-11-30T08:00:00Z\",\"extra\":{\"a\":[1]}}",
        );
    assert_eq!(role(&bytes(with_extra.into_bytes()), &procs), Role::Yield);
    let padded = presence_bytes(
        "2026-11-30T09:00:00Z",
        "100",
        &format!("0{}", earlier().start),
    );
    assert_eq!(role(&bytes(padded), &procs), Role::Writer);
}

#[test]
fn the_roles_show_and_write_as_the_table_says() {
    assert!(Role::Writer.shows() && Role::Writer.writes());
    assert!(Role::ShowOnly.shows() && !Role::ShowOnly.writes());
    assert!(!Role::Yield.shows() && !Role::Yield.writes());
}
