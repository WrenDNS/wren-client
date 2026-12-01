// SPDX-License-Identifier: AGPL-3.0-or-later
//! The sign-in notification through `UNUserNotificationCenter` (design 2.4, V5).
//!
//! The code never names a bundle identifier or a Team ID: the running bundle is asked for its
//! identifier, and the notification centre is touched only when there is one. Outside an app bundle
//! the centre is never called (that call aborts the process there), and the answer is "not shown".
//!
//! The permission question (the first time, the system asks the person) is asked only from inside a
//! bundle, and never from a test: tests run outside one. The answer goes back to the driver as a
//! `Msg::Answer`, whatever thread the system's completion handler runs on.

use std::ptr::NonNull;
use std::sync::mpsc::Sender;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2_foundation::{NSBundle, NSError, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotificationRequest,
    UNNotificationSettings, UNUserNotificationCenter,
};
use wren_core::driver::Msg;
use wren_core::macos_tray::{NotifyPath, answer_outside_bundle, map_authorization, notify_path};
use wren_core::parts::notice::notify::{Answer, MacAuthorization, answer_macos};
use wren_core::tray::balloon;

/// The identifier of the request the tray adds. It names the request only, not the app.
const REQUEST_ID: &str = "wren-sign-in";

/// The identifier of the running bundle, or `None` when the program does not run from an app bundle.
/// It is read at run time from the bundle; the code holds no value of its own.
pub fn bundle_identifier() -> Option<String> {
    let bundle = NSBundle::mainBundle();
    bundle
        .bundleIdentifier()
        .map(|identifier| identifier.to_string())
}

/// Shows the sign-in notification (design 2.4), or reports that it is not shown. The answer comes back
/// to `to_driver` as `Msg::Answer`: at once outside a bundle, and later inside one.
pub fn sign_in_balloon(to_driver: Sender<Msg>) {
    match notify_path(bundle_identifier().as_deref()) {
        NotifyPath::NotInBundle => answer(&to_driver, answer_outside_bundle()),
        NotifyPath::InBundle => {
            let (title, body) = balloon();
            ask_notification_centre(to_driver, title, body);
        }
    }
}

/// Sends one answer to the driver. A closed channel means the driver has ended, and nothing waits.
fn answer(to_driver: &Sender<Msg>, answer: Answer) {
    let _ = to_driver.send(Msg::Answer(answer));
}

/// The bundle's notification steps: read the settings, ask the person the first time, then add the
/// request. Each step is a completion handler, so the chain goes on wherever the system calls back.
fn ask_notification_centre(to_driver: Sender<Msg>, title: String, body: String) {
    // The centre is asked for only inside a bundle, which `sign_in_balloon` checked before this
    // function is reached.
    let centre = UNUserNotificationCenter::currentNotificationCenter();
    let next_centre = centre.clone();
    let settings_block = RcBlock::new(move |settings: NonNull<UNNotificationSettings>| {
        // SAFETY: the system passes a valid settings object for the length of the callback.
        let status = unsafe { settings.as_ref() }.authorizationStatus().0;
        match map_authorization(status as i64) {
            MacAuthorization::Authorized => {
                add_request(&next_centre, to_driver.clone(), title.clone(), body.clone());
            }
            MacAuthorization::NotDetermined => {
                ask_permission(&next_centre, to_driver.clone(), title.clone(), body.clone());
            }
            other => answer(&to_driver, answer_macos(false, other)),
        }
    });
    centre.getNotificationSettingsWithCompletionHandler(&settings_block);
}

/// The first-time question: the person allows or refuses (the system's own prompt).
fn ask_permission(
    centre: &Retained<UNUserNotificationCenter>,
    to_driver: Sender<Msg>,
    title: String,
    body: String,
) {
    let next_centre = centre.clone();
    let granted_block = RcBlock::new(move |granted: Bool, _error: *mut NSError| {
        if granted.as_bool() {
            add_request(&next_centre, to_driver.clone(), title.clone(), body.clone());
        } else {
            answer(&to_driver, answer_macos(false, MacAuthorization::Denied));
        }
    });
    let options = UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound;
    centre.requestAuthorizationWithOptions_completionHandler(options, &granted_block);
}

/// Adds the request. The answer is shown only when the request was added with no error (design 2.4).
fn add_request(
    centre: &Retained<UNUserNotificationCenter>,
    to_driver: Sender<Msg>,
    title: String,
    body: String,
) {
    let content: Retained<UNMutableNotificationContent> = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(&title));
    content.setBody(&NSString::from_str(&body));
    let identifier = NSString::from_str(REQUEST_ID);
    // No trigger means "deliver now". The identifier and the content live for the call.
    let request =
        UNNotificationRequest::requestWithIdentifier_content_trigger(&identifier, &content, None);
    let added_block = RcBlock::new(move |error: *mut NSError| {
        let added = error.is_null();
        // This point is reached only after the settings said "authorized", or after the person
        // allowed the notifications at the system's question; only "authorized" counts (design 2.4).
        answer(
            &to_driver,
            answer_macos(added, MacAuthorization::Authorized),
        );
    });
    centre.addNotificationRequest_withCompletionHandler(&request, Some(&added_block));
}
