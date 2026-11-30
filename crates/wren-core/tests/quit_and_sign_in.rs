// SPDX-License-Identifier: AGPL-3.0-or-later
//! The quit table of design section 3.2 (O12 A, O16), and the sign-in notification decision of
//! design sections 2.4 and 5.2 with its timers (4.4).

mod common;

use std::time::Duration;

use common::{at, now_plus};
use wren_core::ifaces::IconState;
use wren_core::parts::notice::notify::{
    Answer, BALLOON_WAIT, MacAuthorization, OfferFacts, RETRY_EVERY, SIGN_IN_DELAY, SignIn,
    answer_linux, answer_macos, answer_windows, offer_allowed, second_instance_offer,
};
use wren_core::parts::notice::quit::{LinkFacts, Stops, stops};
use wren_core::status::{Outcome, WhenHidden, check};

fn link(managed: bool, allowed: bool) -> Option<LinkFacts> {
    Some(LinkFacts {
        managed,
        user_may_stop_dns: allowed,
    })
}

#[test]
fn case_1_a_notice_and_no_managed_link_gives_no_quit_and_no_dns_stop() {
    let expected = Stops {
        quit_program: false,
        stop_dns_part: false,
    };
    assert_eq!(stops(true, None), expected);
    assert_eq!(stops(true, link(false, false)), expected);
    // An allowance without a managed link is not an allowance: the link must be managed.
    assert_eq!(stops(true, link(false, true)), expected);
}

#[test]
fn case_2_a_notice_and_a_managed_link_with_the_allowance_may_stop_only_the_dns_part() {
    assert_eq!(
        stops(true, link(true, true)),
        Stops {
            quit_program: false,
            stop_dns_part: true,
        }
    );
}

#[test]
fn case_3_no_notice_and_a_managed_link_gives_no_quit_and_the_dns_stop_only_with_the_allowance() {
    assert_eq!(
        stops(false, link(true, false)),
        Stops {
            quit_program: false,
            stop_dns_part: false,
        }
    );
    assert_eq!(
        stops(false, link(true, true)),
        Stops {
            quit_program: false,
            stop_dns_part: true,
        }
    );
}

#[test]
fn case_4_neither_a_notice_nor_a_managed_link_offers_quit() {
    assert_eq!(
        stops(false, None),
        Stops {
            quit_program: true,
            stop_dns_part: false,
        }
    );
    assert_eq!(
        stops(false, link(false, true)),
        Stops {
            quit_program: true,
            stop_dns_part: false,
        }
    );
}

#[test]
fn the_notice_never_allows_a_quit_whatever_the_link() {
    for link in [
        None,
        link(false, false),
        link(false, true),
        link(true, false),
        link(true, true),
    ] {
        assert!(!stops(true, link).quit_program, "{link:?}");
    }
}

#[test]
fn in_p0_with_no_link_the_answer_follows_the_notice_alone() {
    assert!(!stops(true, None).quit_program);
    assert!(stops(false, None).quit_program);
    assert!(!stops(true, None).stop_dns_part);
    assert!(!stops(false, None).stop_dns_part);
}

#[test]
fn the_offer_is_made_only_when_the_notice_is_on_not_yielded_not_icon_only_and_the_icon_not_shown() {
    let whens = [
        WhenHidden::NotifyAndReport,
        WhenHidden::NotifyOnly,
        WhenHidden::IconOnly,
    ];
    let icons = [IconState::Shown, IconState::Hidden, IconState::Unknown];
    for when in whens {
        for icon in icons {
            for notice_on in [false, true] {
                for yielded in [false, true] {
                    let facts = OfferFacts {
                        notice_on,
                        yielded,
                        when,
                        icon,
                    };
                    let want = notice_on
                        && !yielded
                        && when != WhenHidden::IconOnly
                        && icon != IconState::Shown;
                    assert_eq!(offer_allowed(&facts), want, "{facts:?}");
                }
            }
        }
    }
}

#[test]
fn a_second_instance_offers_by_the_running_tray_rule_without_the_icon_condition() {
    assert!(!second_instance_offer(&Outcome::NotFound));
    assert!(second_instance_offer(&Outcome::ReadError));
    assert!(second_instance_offer(&Outcome::Untrusted(
        wren_core::status::Reason::Json
    )));
    let good = |when: &str| {
        let bytes = common::status_bytes("running", "2026-11-30T09:00:00Z", when, "live");
        check(common::found(bytes), at(common::NOW_SECS))
    };
    assert!(second_instance_offer(&good("notify_and_report")));
    assert!(second_instance_offer(&good("notify_only")));
    assert!(second_instance_offer(&good("unknown-value")));
    assert!(!second_instance_offer(&good("icon_only")));
}

fn facts(icon: IconState) -> OfferFacts {
    OfferFacts {
        notice_on: true,
        yielded: false,
        when: WhenHidden::NotifyAndReport,
        icon,
    }
}

#[test]
fn a_notification_is_shown_five_seconds_after_the_icon_was_added_when_the_icon_is_not_shown() {
    let mut sign_in = SignIn::Idle;
    sign_in.icon_added(Duration::from_secs(10));
    assert!(!sign_in.tick(Duration::from_secs(14), &facts(IconState::Hidden)));
    assert!(sign_in.tick(Duration::from_secs(15), &facts(IconState::Hidden)));
    assert_eq!(sign_in.next_wake(), Some(Duration::from_secs(25)));
}

#[test]
fn at_the_five_second_point_a_shown_icon_means_no_notification_for_the_run() {
    let mut sign_in = SignIn::Idle;
    sign_in.icon_added(Duration::ZERO);
    assert!(!sign_in.tick(SIGN_IN_DELAY, &facts(IconState::Shown)));
    assert_eq!(sign_in.notified_at(), None);
    // Decided: a later hidden icon does not start another notification in this run.
    sign_in.icon_added(Duration::from_secs(100));
    assert!(!sign_in.tick(Duration::from_secs(200), &facts(IconState::Hidden)));
}

#[test]
fn a_notification_is_shown_once_per_run_and_a_confirmed_one_writes_its_time() {
    let mut sign_in = SignIn::Idle;
    sign_in.icon_added(Duration::ZERO);
    assert!(sign_in.tick(SIGN_IN_DELAY, &facts(IconState::Unknown)));
    sign_in.answer(Answer::Shown, now_plus(5));
    assert_eq!(sign_in.notified_at(), Some(now_plus(5)));
    // Once confirmed, the icon being removed and added again does not show it again.
    sign_in.icon_removed();
    sign_in.icon_added(Duration::from_secs(60));
    assert!(!sign_in.tick(Duration::from_secs(70), &facts(IconState::Hidden)));
    assert_eq!(sign_in.notified_at(), Some(now_plus(5)));
}

#[test]
fn an_icon_removed_before_the_delay_ends_starts_the_delay_again_on_the_next_add() {
    let mut sign_in = SignIn::Idle;
    sign_in.icon_added(Duration::ZERO);
    sign_in.icon_removed();
    assert_eq!(sign_in, SignIn::Idle);
    sign_in.icon_added(Duration::from_secs(20));
    assert!(!sign_in.tick(Duration::from_secs(24), &facts(IconState::Hidden)));
    assert!(sign_in.tick(Duration::from_secs(25), &facts(IconState::Hidden)));
}

#[test]
fn an_unconfirmed_notification_is_tried_again_after_five_minutes_and_notified_at_stays_out() {
    let mut sign_in = SignIn::Idle;
    sign_in.icon_added(Duration::ZERO);
    assert!(sign_in.tick(SIGN_IN_DELAY, &facts(IconState::Hidden)));
    // No confirmation within the balloon wait: not shown as far as the tray knows.
    assert!(!sign_in.tick(SIGN_IN_DELAY + BALLOON_WAIT, &facts(IconState::Hidden)));
    assert_eq!(sign_in.notified_at(), None);
    let retry = SIGN_IN_DELAY + BALLOON_WAIT + RETRY_EVERY;
    assert_eq!(sign_in.next_wake(), Some(retry));
    assert!(!sign_in.tick(retry - Duration::from_secs(1), &facts(IconState::Hidden)));
    assert!(sign_in.tick(retry, &facts(IconState::Hidden)));
    // A confirmation then writes the time, and the run is decided.
    sign_in.answer(Answer::Shown, now_plus(400));
    assert_eq!(sign_in.notified_at(), Some(now_plus(400)));
}

#[test]
fn a_refused_notification_is_not_retried_and_writes_no_time() {
    let mut sign_in = SignIn::Idle;
    sign_in.icon_added(Duration::ZERO);
    assert!(sign_in.tick(SIGN_IN_DELAY, &facts(IconState::Hidden)));
    sign_in.answer(Answer::Refused, now_plus(5));
    assert_eq!(sign_in.notified_at(), None);
    assert_eq!(sign_in.next_wake(), None);
    assert!(!sign_in.tick(Duration::from_secs(3600), &facts(IconState::Hidden)));
}

#[test]
fn a_retry_that_finds_the_conditions_gone_is_tried_again_five_minutes_later() {
    let mut sign_in = SignIn::Idle;
    sign_in.icon_added(Duration::ZERO);
    assert!(sign_in.tick(SIGN_IN_DELAY, &facts(IconState::Hidden)));
    assert!(!sign_in.tick(SIGN_IN_DELAY + BALLOON_WAIT, &facts(IconState::Hidden)));
    let retry = SIGN_IN_DELAY + BALLOON_WAIT + RETRY_EVERY;
    let yielded = OfferFacts {
        yielded: true,
        ..facts(IconState::Hidden)
    };
    assert!(!sign_in.tick(retry, &yielded));
    assert_eq!(sign_in.next_wake(), Some(retry + RETRY_EVERY));
}

#[test]
fn a_late_shown_answer_in_the_retry_state_still_confirms_it() {
    let mut sign_in = SignIn::Idle;
    sign_in.icon_added(Duration::ZERO);
    assert!(sign_in.tick(SIGN_IN_DELAY, &facts(IconState::Hidden)));
    assert!(!sign_in.tick(SIGN_IN_DELAY + BALLOON_WAIT, &facts(IconState::Hidden)));
    sign_in.answer(Answer::Shown, now_plus(20));
    assert_eq!(sign_in.notified_at(), Some(now_plus(20)));
}

#[test]
fn a_sleep_restarts_the_five_second_delay_from_the_wake() {
    let mut sign_in = SignIn::Idle;
    sign_in.icon_added(Duration::ZERO);
    sign_in.wake(Duration::from_secs(3));
    assert!(!sign_in.tick(Duration::from_secs(5), &facts(IconState::Hidden)));
    assert!(!sign_in.tick(Duration::from_secs(7), &facts(IconState::Hidden)));
    assert!(sign_in.tick(Duration::from_secs(8), &facts(IconState::Hidden)));
}

#[test]
fn a_sleep_restarts_the_balloon_wait_and_the_retry_from_the_wake() {
    let mut sign_in = SignIn::Idle;
    sign_in.icon_added(Duration::ZERO);
    assert!(sign_in.tick(SIGN_IN_DELAY, &facts(IconState::Hidden)));
    sign_in.wake(Duration::from_secs(7));
    assert_eq!(sign_in.next_wake(), Some(Duration::from_secs(17)));
    assert!(!sign_in.tick(Duration::from_secs(16), &facts(IconState::Hidden)));
    assert!(!sign_in.tick(Duration::from_secs(17), &facts(IconState::Hidden)));
    // The retry starts again from the wake of the retry's own time, not from the old one.
    sign_in.wake(Duration::from_secs(1000));
    assert_eq!(
        sign_in.next_wake(),
        Some(Duration::from_secs(1000) + RETRY_EVERY)
    );
    assert!(!sign_in.tick(
        Duration::from_secs(1000) + RETRY_EVERY - Duration::from_secs(1),
        &facts(IconState::Hidden)
    ));
    assert!(sign_in.tick(
        Duration::from_secs(1000) + RETRY_EVERY,
        &facts(IconState::Hidden)
    ));
}

#[test]
fn an_icon_only_setting_never_notifies() {
    let mut sign_in = SignIn::Idle;
    sign_in.icon_added(Duration::ZERO);
    let icon_only = OfferFacts {
        when: WhenHidden::IconOnly,
        ..facts(IconState::Hidden)
    };
    assert!(!sign_in.tick(SIGN_IN_DELAY, &icon_only));
    assert_eq!(sign_in.notified_at(), None);
}

#[test]
fn windows_counts_a_notification_as_shown_only_on_the_balloon_shown_message() {
    assert_eq!(answer_windows(true), Some(Answer::Shown));
    assert_eq!(answer_windows(false), None);
}

#[test]
fn macos_counts_a_notification_as_shown_only_for_an_added_request_and_authorized_settings() {
    assert_eq!(
        answer_macos(true, MacAuthorization::Authorized),
        Answer::Shown
    );
    for settings in [
        MacAuthorization::Denied,
        MacAuthorization::NotDetermined,
        MacAuthorization::Provisional,
        MacAuthorization::Other,
    ] {
        assert_eq!(
            answer_macos(true, settings),
            Answer::Refused,
            "{settings:?}"
        );
    }
    assert_eq!(
        answer_macos(false, MacAuthorization::Authorized),
        Answer::Refused
    );
}

#[test]
fn linux_counts_a_notification_as_shown_when_notify_returned_an_id() {
    assert_eq!(answer_linux(Some(7)), Answer::Shown);
    assert_eq!(answer_linux(Some(0)), Answer::Shown);
    assert_eq!(answer_linux(None), Answer::Refused);
}

#[test]
fn a_refused_answer_from_the_system_ends_the_run_with_no_time_and_a_shown_one_writes_it() {
    let mut refused = SignIn::Idle;
    refused.icon_added(Duration::ZERO);
    assert!(refused.tick(SIGN_IN_DELAY, &facts(IconState::Hidden)));
    refused.answer(answer_macos(true, MacAuthorization::Denied), now_plus(5));
    assert_eq!(refused.notified_at(), None);
    let mut shown = SignIn::Idle;
    shown.icon_added(Duration::ZERO);
    assert!(shown.tick(SIGN_IN_DELAY, &facts(IconState::Hidden)));
    shown.answer(answer_linux(Some(3)), now_plus(5));
    assert_eq!(shown.notified_at(), Some(now_plus(5)));
}
