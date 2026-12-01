// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform tests of the stop event on Windows (design sections 5.3 and 11.2). Each test uses an
//! event of its own name, with a random suffix; the real `Local\Wren.Stop` is never created here.

#![cfg(target_os = "windows")]

mod common;

use common::{sid_text, unique_name};
use wren_sys_windows::{current_user_sid, stop};

/// The user of this run as the text of its SID, for a security text of a test.
fn me() -> String {
    sid_text(&current_user_sid().expect("the user's SID"))
}

#[test]
fn the_stop_event_is_not_set_until_a_second_process_signals_it() {
    let name = unique_name(r"Local\Wren.Test.Stop");
    let event = stop::create(&name).expect("the event is made");
    assert!(!event.is_set());
    stop::signal(&name).expect("the signal is sent");
    assert!(event.is_set());
}

#[test]
fn a_second_create_under_the_same_name_uses_the_event_when_this_user_owns_it() {
    let name = unique_name(r"Local\Wren.Test.Again");
    let _first = stop::create(&name).expect("the first event");
    let second = stop::create(&name);
    assert!(second.is_ok(), "same owner: {:?}", second.err());
}

#[test]
fn signalling_an_event_that_does_not_exist_is_an_error() {
    let name = unique_name(r"Local\Wren.Test.Missing");
    assert!(stop::signal(&name).is_err());
}

#[test]
fn the_live_event_has_the_designed_access_list_and_no_other_principal() {
    let name = unique_name(r"Local\Wren.Test.Acl");
    let event = stop::create(&name).expect("the event is made");
    let text = event.access_list_text().expect("the access list");
    // Three entries only, each an allow entry: SYSTEM, Administrators, and this user.
    assert_eq!(text.matches("(A;").count(), 3, "{text}");
    assert_eq!(text.matches('(').count(), 3, "{text}");
    assert!(text.contains(";SY)") && text.contains(";BA)"), "{text}");
    // The third entry is this user's, with the signal and wait rights only. The system writes the user
    // by its SID, or as `LA` when, and only when, the user is the built-in Administrator account (the
    // account of a domain's or a computer's own authority whose last part is 500).
    let me = me();
    let built_in_administrator = me.starts_with("S-1-5-21-") && me.ends_with("-500");
    let as_written = if built_in_administrator {
        "LA"
    } else {
        me.as_str()
    };
    assert!(
        text.contains(&format!(";0x100002;;;{as_written})")),
        "this user, and no one in its place, may only signal and wait: {text}"
    );
    for other in [";WD)", ";AU)", ";BU)", ";IU)", ";S-1-5-4)"] {
        assert!(!text.contains(other), "{other} in {text}");
    }
}

#[test]
fn a_mutex_under_the_name_is_not_used_as_a_stop_event() {
    let name = unique_name(r"Local\Wren.Test.StopOtherType");
    let (_, lock) = wren_sys_windows::take_instance_lock_named(&name);
    assert!(lock.is_some());
    assert!(stop::create(&name).is_err());
    assert!(stop::signal(&name).is_err());
}

#[test]
fn several_starts_at_once_each_get_the_event_and_none_fails() {
    for _ in 0..30 {
        let name = unique_name(r"Local\Wren.Test.StopRace");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(4));
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let name = name.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    stop::create(&name).map(|event| event.is_set())
                })
            })
            .collect();
        for thread in threads {
            assert_eq!(thread.join().expect("a start"), Ok(false));
        }
    }
}

#[test]
fn an_event_of_this_user_with_another_access_list_is_not_used() {
    // Another program of this user made the name first, with the security a program gets when it
    // names none. Its access list is not the designed one, so more than the designed principals may
    // signal it, and the tray must not wait on it.
    let name = unique_name(r"Local\Wren.Test.StopOtherList");
    let _planted = common::make_event(&name, None);
    assert_eq!(stop::create(&name).err(), Some("stop-name-not-ours"));
}

#[test]
fn an_event_of_this_user_with_the_designed_list_and_a_lower_integrity_label_is_not_used() {
    // The designed access list, read from a live event of the tray, with a low integrity label added:
    // a sandboxed program of this user may then signal the event, which the designed event refuses.
    let model_name = unique_name(r"Local\Wren.Test.StopModel");
    let model = stop::create(&model_name).expect("the tray's own event");
    let list = model.access_list_text().expect("the access list");
    let name = unique_name(r"Local\Wren.Test.StopLowLabel");
    // The planted event names this user as its owner, as the tray's own does, so on an elevated run too
    // (where an event with no owner named is the Administrators group's) the label is the only difference.
    let me = me();
    let _planted = common::make_event(&name, Some(&format!("O:{me}{list}S:(ML;;NW;;;LW)")));
    assert_eq!(stop::create(&name).err(), Some("stop-name-not-ours"));
    // The same event without the label is the tray's own in every part, and it is used: so the label
    // alone is what refused the one above.
    let same = unique_name(r"Local\Wren.Test.StopSameSecurity");
    let _same = common::make_event(&same, Some(&format!("O:{me}{list}")));
    let used = stop::create(&same);
    assert!(used.is_ok(), "{:?}", used.err());
}

#[test]
fn an_event_this_user_owns_with_a_wider_access_list_is_not_used() {
    // The owner is this user and there is no label, as for the tray's own event; the list gives the user
    // every right in place of the two designed ones, and one more principal the right to signal.
    let me = me();
    for list in [
        format!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{me})"),
        format!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100002;;;{me})(A;;0x00100002;;;IU)"),
    ] {
        let name = unique_name(r"Local\Wren.Test.StopWiderList");
        let _planted = common::make_event(&name, Some(&format!("O:{me}{list}")));
        assert_eq!(
            stop::create(&name).err(),
            Some("stop-name-not-ours"),
            "{list}"
        );
        assert!(!stop::is_signalled(&name));
    }
}

#[test]
fn an_elevated_run_owns_its_stop_event_as_the_user_and_refuses_one_of_the_administrators_group() {
    if !common::runs_elevated(
        "an_elevated_run_owns_its_stop_event_as_the_user_and_refuses_one_of_the_administrators_group",
    ) {
        return;
    }
    // Design 5.3: the event's owner is the user, also for an elevated tray, whose objects are the
    // Administrators group's when no owner is named. The designed list under that group as the owner is
    // what an elevated program other than the tray would make, and it is not the tray's.
    let model_name = unique_name(r"Local\Wren.Test.StopElevatedModel");
    let model = stop::create(&model_name).expect("the tray's own event");
    let list = model.access_list_text().expect("the access list");
    assert!(
        stop::create(&model_name).is_ok(),
        "a second start uses the first one's event"
    );
    assert!(!stop::is_signalled(&model_name));
    stop::signal(&model_name).expect("the signal is sent");
    assert!(
        stop::is_signalled(&model_name),
        "the watcher takes the elevated tray's own event as a stop"
    );

    let name = unique_name(r"Local\Wren.Test.StopOfAdministrators");
    let planted = common::make_event(&name, Some(&format!("O:BA{list}")));
    assert_eq!(stop::create(&name).err(), Some("stop-name-not-ours"));
    stop::signal(&name).expect("the planted event is signalled");
    assert!(
        !stop::is_signalled(&name),
        "an event of the Administrators group is not a stop for the watcher"
    );
    drop(planted);
}

#[test]
fn an_event_made_by_another_start_of_the_tray_is_used_and_its_signal_is_seen() {
    let name = unique_name(r"Local\Wren.Test.StopShared");
    let first = stop::create(&name).expect("the first event");
    let second = stop::create(&name).expect("the same event");
    stop::signal(&name).expect("the signal is sent");
    assert!(first.is_set() && second.is_set());
}
