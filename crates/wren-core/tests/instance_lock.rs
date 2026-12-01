// SPDX-License-Identifier: AGPL-3.0-or-later
//! The single-instance decision and the lock file's content (design section 5.2).

use wren_core::ifaces::{ProcessId, ProcessInfo};
use wren_core::instance::{
    Holder, LockResult, Start, holder_of, lock_content, parse_lock, session_name_ok, start_for,
};

/// A fake process table: the processes that are live for this user, and the session of each.
struct Table {
    live: Vec<ProcessId>,
    same_session: Option<bool>,
}

impl ProcessInfo for Table {
    fn is_live_same_user(&self, id: ProcessId) -> bool {
        self.live.contains(&id)
    }

    fn same_session(&self, _pid: u32) -> Option<bool> {
        self.same_session
    }
}

const ME: u32 = 4312;

fn holder() -> ProcessId {
    ProcessId {
        pid: 100,
        start: 9_000_000_000_000_000_001,
    }
}

#[test]
fn only_a_live_holder_in_this_session_ends_a_new_process() {
    assert_eq!(
        start_for(LockResult::Held(Holder::LiveSameSession)),
        Start::SecondInstance
    );
    assert_eq!(start_for(LockResult::Held(Holder::Other)), Start::Tray);
    assert_eq!(start_for(LockResult::Taken), Start::Tray);
    assert_eq!(start_for(LockResult::NoLock), Start::Tray);
}

#[test]
fn a_holder_counts_only_when_it_is_live_with_its_start_in_this_session() {
    let content = lock_content(holder());
    let live_here = Table {
        live: vec![holder()],
        same_session: Some(true),
    };
    assert_eq!(
        holder_of(Some(&content), &live_here, ME),
        Holder::LiveSameSession
    );

    let other_session = Table {
        live: vec![holder()],
        same_session: Some(false),
    };
    assert_eq!(holder_of(Some(&content), &other_session, ME), Holder::Other);

    let session_unknown = Table {
        live: vec![holder()],
        same_session: None,
    };
    assert_eq!(
        holder_of(Some(&content), &session_unknown, ME),
        Holder::Other
    );
}

#[test]
fn a_dead_holder_or_a_reused_pid_with_another_start_does_not_count() {
    let content = lock_content(holder());
    let dead = Table {
        live: vec![],
        same_session: Some(true),
    };
    assert_eq!(holder_of(Some(&content), &dead, ME), Holder::Other);

    let reused = ProcessId {
        pid: 100,
        start: 9_000_000_000_000_000_002,
    };
    let table = Table {
        live: vec![reused],
        same_session: Some(true),
    };
    assert_eq!(holder_of(Some(&content), &table, ME), Holder::Other);
}

#[test]
fn a_missing_or_unreadable_lock_content_does_not_count() {
    let table = Table {
        live: vec![holder()],
        same_session: Some(true),
    };
    assert_eq!(holder_of(None, &table, ME), Holder::Other);
    for bad in [
        &b""[..],
        b"100 9000000000000000001",
        b"100 09000000000000000001\n",
        b"4294967296 1\n",
        b"100 18446744073709551616\n",
        b"100 1\n100 1\n",
        b"-1 1\n",
        b"100  1\n",
        b"\xff\xfe 1\n",
    ] {
        assert_eq!(holder_of(Some(bad), &table, ME), Holder::Other, "{bad:?}");
    }
}

#[test]
fn the_holder_is_never_this_process() {
    let me = ProcessId { pid: ME, start: 77 };
    let table = Table {
        live: vec![me],
        same_session: Some(true),
    };
    assert_eq!(
        holder_of(Some(&lock_content(me)), &table, ME),
        Holder::Other
    );
}

#[test]
fn the_lock_content_round_trips_and_has_no_leading_zero() {
    let me = ProcessId { pid: 0, start: 0 };
    assert_eq!(lock_content(me), b"0 0\n".to_vec());
    assert_eq!(parse_lock(&lock_content(me)), Some(me));
    let big = ProcessId {
        pid: u32::MAX,
        start: u64::MAX,
    };
    assert_eq!(parse_lock(&lock_content(big)), Some(big));
}

#[test]
fn the_lock_content_is_read_only_in_its_one_form() {
    assert_eq!(parse_lock(b"5 6"), None, "no line feed");
    assert_eq!(parse_lock(b"5 6\r\n"), None, "carriage return");
    assert_eq!(parse_lock(b"5\t6\n"), None, "tab");
    assert_eq!(parse_lock(b"+5 6\n"), None, "sign");
    assert_eq!(parse_lock(b"99 100\n").map(|p| p.pid), Some(99));
    let too_long = vec![b'1'; 65];
    assert_eq!(parse_lock(&too_long), None);
}

#[test]
fn a_session_name_is_one_to_thirty_two_letters_and_digits() {
    assert!(session_name_ok(Some("1")));
    assert!(session_name_ok(Some("c2")));
    assert!(session_name_ok(Some(&"a".repeat(32))));
    assert!(!session_name_ok(Some(&"a".repeat(33))));
    assert!(!session_name_ok(Some("")));
    assert!(!session_name_ok(Some("c-2")));
    assert!(!session_name_ok(Some("../x")));
    assert!(!session_name_ok(Some("c 2")));
    assert!(
        !session_name_ok(None),
        "a session that cannot be learned takes no lock"
    );
}
