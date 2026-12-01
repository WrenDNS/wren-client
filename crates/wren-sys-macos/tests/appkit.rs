// SPDX-License-Identifier: AGPL-3.0-or-later
//! The AppKit layer run for real (design 11.2): the status item, the menu, the main-thread hand-over,
//! the ping, the no-bundle notification answer and the stop. It runs on the main thread (the test
//! harness is off, so `main` is the main thread), and it shows the status item for a few seconds only.
//! It never asks for a permission: the test binary is not in an app bundle.
//!
//! Two attempts of design 10.6 run here too. Rows that no status file could give (very long, with
//! control, direction and format characters) go to the real menu, and the main thread must still
//! answer. And a default that tells AppKit to make the status item invisible (a person can store one
//! for their own programs, or give it on a command line) must not hide the item: where the window
//! server shows the item without that default, it must show it with it. The default is set in this
//! process's own argument domain only, so no stored setting is changed.
//!
//! The placement the window server gives is printed, not judged: a session with no screen reports the
//! item as hidden, and the test still passes, because the layer's job is to report what the system
//! says. Last, the quit (design 5.3): the stand-in driver deletes this process's presence file when the
//! tray hands it the quit, and the run ends with 0. The terminate request (the application's delegate, `applicationShouldTerminate:`) is
//! tested in a child process of the same program, because the first quit ends the run: the main thread
//! must still answer a ping while the driver holds its acknowledgement. The test has no Apple event, so
//! the request is a quit request (no logout reason), and the log's session end is not driven here. A
//! posted will-power-off note is tested too: it must neither delete the presence file nor end the run
//! (design 5.3: a logout can still be cancelled after that note). Outside macOS the file has only an
//! empty `main`.

#[cfg(target_os = "macos")]
mod on_macos {
    use std::process::{Command, ExitCode, Stdio};
    use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
    use std::thread;
    use std::time::{Duration, Instant};

    use std::fs;
    use std::path::PathBuf;
    use std::sync::mpsc::Sender;

    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send, sel};
    use objc2_app_kit::{
        NSWorkspace, NSWorkspaceDidWakeNotification, NSWorkspaceWillPowerOffNotification,
    };
    use objc2_foundation::{NSDictionary, NSNotification, NSNumber, NSString};
    use wren_core::clock::UtcTime;
    use wren_core::driver::Msg;
    use wren_core::ifaces::{IconState, NoticeFiles, ProcessId};
    use wren_core::panel::Row;
    use wren_core::parts::notice::notify::Answer;
    use wren_core::parts::notice::presence::{Content, content};
    use wren_sys_macos::tray::{Opener, RunArgs, UiCmd, UiSender, command_channel, run};
    use wren_sys_macos::{MacosNoticeFiles, MacosProcessInfo};
    use wren_testwriter as tw;

    /// How long each step may wait for the main thread's answer.
    const WAIT: Duration = Duration::from_secs(8);

    /// Waits for the next message of the main thread that is not a placement report. The timer sends
    /// placement reports at its own pace, so each one seen on the way is kept in `placed`.
    fn expect(
        from_ui: &Receiver<Msg>,
        what: &str,
        placed: &mut Option<IconState>,
    ) -> Result<Msg, String> {
        loop {
            match from_ui.recv_timeout(WAIT) {
                Ok(Msg::IconSeen(state)) => *placed = Some(state),
                Ok(msg) => return Ok(msg),
                Err(RecvTimeoutError::Timeout) => return Err(format!("no message for: {what}")),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(format!("the main thread ended before: {what}"));
                }
            }
        }
    }

    /// Waits, if it has not come yet, for the timer's placement report.
    fn wait_placed(from_ui: &Receiver<Msg>, placed: &mut Option<IconState>) -> Result<(), String> {
        while placed.is_none() {
            match from_ui.recv_timeout(WAIT) {
                Ok(Msg::IconSeen(state)) => *placed = Some(state),
                Ok(other) => {
                    return Err(format!(
                        "a message other than the placement came: {other:?}"
                    ));
                }
                Err(_) => return Err("no placement report from the timer".to_owned()),
            }
        }
        Ok(())
    }

    /// Waits up to [`WAIT`] for the placement report that says the item is shown. `false` when the
    /// window server did not show it in that time.
    fn wait_shown(from_ui: &Receiver<Msg>, placed: &mut Option<IconState>) -> Result<bool, String> {
        let until = Instant::now() + WAIT;
        while *placed != Some(IconState::Shown) {
            let left = until.saturating_duration_since(Instant::now());
            match from_ui.recv_timeout(left) {
                Ok(Msg::IconSeen(state)) => *placed = Some(state),
                Ok(other) => {
                    return Err(format!(
                        "a message other than the placement came: {other:?}"
                    ));
                }
                Err(RecvTimeoutError::Timeout) => return Ok(false),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("the main thread ended while the placement was awaited".to_owned());
                }
            }
        }
        Ok(true)
    }

    /// Posts the workspace's will-power-off note on the main thread, as the system does at a logout, a
    /// restart or a shut down. The note goes to this process's own notification centre only.
    fn post_power_off_on_main() {
        // SAFETY: the name is AppKit's constant, and the note carries no object.
        let note = unsafe {
            NSNotification::notificationWithName_object(NSWorkspaceWillPowerOffNotification, None)
        };
        let centre = NSWorkspace::sharedWorkspace().notificationCenter();
        // SAFETY: `performSelectorOnMainThread:` may be sent from any thread; `postNotification:`
        // takes one notification, which is the object given, and the centre keeps it until it runs.
        let _: () = unsafe {
            msg_send![&*centre, performSelectorOnMainThread: sel!(postNotification:), withObject: &*note, waitUntilDone: false]
        };
    }

    /// A folder of this test run under the system's temporary folder, made fresh.
    fn test_folder(name: &str) -> Result<PathBuf, String> {
        let dir =
            std::env::temp_dir().join(format!("wren-test-appkit-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).map_err(|e| format!("a folder for the test: {e}"))?;
        Ok(dir)
    }

    /// This process's presence file, written as the tray writes it in a fresh test home. Returns the
    /// folder to remove at the end, the notice files, this process's identity and the file's path.
    fn write_test_presence(
        name: &str,
    ) -> Result<(PathBuf, MacosNoticeFiles, ProcessId, PathBuf), String> {
        let dir = test_folder(name)?;
        let home = dir.join("home");
        let support = home.join("Library/Application Support");
        fs::create_dir_all(&support).map_err(|e| format!("the support folder: {e}"))?;
        tw::set_mode(&home, 0o700).map_err(|e| format!("mode: {e}"))?;
        tw::set_mode(&support, 0o700).map_err(|e| format!("mode: {e}"))?;
        let files = MacosNoticeFiles::new(dir.join("status"), Some(home.clone()));
        let me: ProcessId = MacosProcessInfo
            .own_id()
            .ok_or_else(|| "no process identity".to_owned())?;
        let at = UtcTime::new(1_795_000_000, 0).ok_or_else(|| "time".to_owned())?;
        let bytes = content(&Content {
            me,
            written_at: at,
            app_version: "0.0.0",
            icon: IconState::Shown,
            notified_at: None,
        })
        .map_err(|_| "presence content".to_owned())?;
        files
            .write_presence(&bytes)
            .map_err(|e| format!("the presence write: {e}"))?;
        let presence = support.join("Wren/xdr-presence.json");
        if !presence.exists() {
            return Err("the test's presence file was not written".to_owned());
        }
        Ok((dir, files, me, presence))
    }

    /// Asks the application's delegate for `applicationShouldTerminate:` on the main thread, as AppKit
    /// does for a terminate request (a logout, or a quit from another program). The delegate is read
    /// from the application, so a missing delegate sends nothing, and the step then fails.
    fn ask_terminate_on_main() -> Result<(), String> {
        // SAFETY: `sharedApplication` is a class method without arguments that returns the application.
        let app: Retained<AnyObject> =
            unsafe { msg_send![class!(NSApplication), sharedApplication] };
        // SAFETY: `delegate` is a getter without arguments that returns the delegate or nil.
        let delegate: Option<Retained<AnyObject>> = unsafe { msg_send![&*app, delegate] };
        let delegate = delegate.ok_or_else(|| "the application has no delegate".to_owned())?;
        // SAFETY: `performSelectorOnMainThread:withObject:waitUntilDone:` takes a selector and one object;
        // the delegate implements `applicationShouldTerminate:` with the application as its one argument.
        let _: () = unsafe {
            msg_send![&*delegate, performSelectorOnMainThread: sel!(applicationShouldTerminate:), withObject: &*app, waitUntilDone: false]
        };
        Ok(())
    }

    /// The terminate step (design 5.3), run in a process of its own, because the first quit ends the run.
    /// The application's delegate gets the terminate request. The test has no Apple event, so there is
    /// no logout reason, and the tray must hand a quit request to the driver. The stand-in driver holds
    /// its acknowledgement, and meanwhile the main thread still answers a ping: a quit never blocks it.
    /// Then the driver deletes the file and acknowledges, and the run ends with 0.
    fn terminate_step(
        ui: &UiSender,
        from_ui: &Receiver<Msg>,
        acks: &Sender<()>,
    ) -> Result<String, String> {
        let (dir, files, me, presence) = write_test_presence("terminate")?;
        let mut placed = None;
        ask_terminate_on_main()?;
        match expect(from_ui, "the terminate request's quit", &mut placed)? {
            Msg::QuitRequest => {}
            other => return Err(format!("the terminate request gave {other:?}")),
        }
        ui.send(UiCmd::Ping);
        match expect(from_ui, "the ping answer during the quit", &mut placed)? {
            Msg::UiAlive => {}
            other => return Err(format!("the answer to the ping was {other:?}")),
        }
        // The stand-in driver: the same delete the driver makes at a stop.
        files
            .delete_own_presence(me)
            .map_err(|e| format!("the delete: {e}"))?;
        if presence.exists() {
            return Err("the presence file is still there after the quit".to_owned());
        }
        let _ = acks.send(());
        ui.wake();
        let _ = fs::remove_dir_all(&dir);
        Ok("the terminate request reached the driver as a quit request, the main thread answered a ping while the driver held its acknowledgement, and the presence file went".to_owned())
    }

    /// The will-power-off step (design 5.3): a posted will-power-off note must not end the tray. A logout
    /// can still be cancelled after that note, so the tray sends the driver nothing: the presence file
    /// stays, and the main thread goes on answering (a ping is answered, and no stop comes first). The
    /// file goes only at a quit request, which the terminate step checks.
    fn power_off_note_step(
        ui: &UiSender,
        from_ui: &Receiver<Msg>,
        placed: &mut Option<IconState>,
    ) -> Result<String, String> {
        let (dir, _files, _me, presence) = write_test_presence("power-off")?;
        post_power_off_on_main();
        // The note is taken by the main thread in its own time: a stop the note would send comes before
        // the ping's answer, and `expect` reports it.
        thread::sleep(Duration::from_millis(500));
        ui.send(UiCmd::Ping);
        match expect(
            from_ui,
            "the ping answer after the will-power-off note",
            placed,
        )? {
            Msg::UiAlive => {}
            other => return Err(format!("the will-power-off note gave {other:?}")),
        }
        if !presence.exists() {
            return Err("the will-power-off note deleted the presence file".to_owned());
        }
        let _ = fs::remove_dir_all(&dir);
        Ok("a posted will-power-off note sent the driver nothing, deleted nothing and ended nothing"
            .to_owned())
    }

    /// Posts the workspace's wake note on the main thread, as the system does after a sleep. The
    /// workspace's notification centre is this process's own, so no other program hears it.
    fn post_wake_on_main() {
        // SAFETY: the name is AppKit's constant, and the note carries no object.
        let note = unsafe {
            NSNotification::notificationWithName_object(NSWorkspaceDidWakeNotification, None)
        };
        let centre = NSWorkspace::sharedWorkspace().notificationCenter();
        // SAFETY: `performSelectorOnMainThread:` may be sent from any thread; `postNotification:`
        // takes one notification, which is the object given, and the centre keeps it until it runs.
        let _: () = unsafe {
            msg_send![&*centre, performSelectorOnMainThread: sel!(postNotification:), withObject: &*note, waitUntilDone: false]
        };
    }

    /// Tells AppKit, through this process's argument domain (what `-key value` on a command line
    /// gives), that the status items are not visible. Nothing is stored: the domain is volatile.
    fn hide_status_items_by_default() {
        let keys: Vec<Retained<NSString>> = (0..8)
            .map(|n| NSString::from_str(&format!("NSStatusItem Visible Item-{n}")))
            .collect();
        let key_refs: Vec<&NSString> = keys.iter().map(|key| &**key).collect();
        let values: Vec<Retained<NSNumber>> =
            keys.iter().map(|_| NSNumber::new_bool(false)).collect();
        let domain: Retained<NSDictionary<NSString, NSNumber>> =
            NSDictionary::from_retained_objects(&key_refs, &values);
        let name = NSString::from_str("NSArgumentDomain");
        // SAFETY: `standardUserDefaults` is a class method with no argument that returns an object.
        let defaults: Retained<AnyObject> =
            unsafe { msg_send![class!(NSUserDefaults), standardUserDefaults] };
        // SAFETY: the method takes one string and returns nothing; the defaults object may be used
        // from any thread.
        let _: () = unsafe { msg_send![&*defaults, removeVolatileDomainForName: &*name] };
        // SAFETY: the method takes a dictionary with string keys and property-list values (numbers
        // here) and a string, and returns nothing.
        let _: () = unsafe { msg_send![&*defaults, setVolatileDomain: &*domain, forName: &*name] };
    }

    /// Rows that no status file could give: `wren-core` cleans and cuts every string before it makes
    /// a row. The menu must take them all the same.
    fn hostile_rows() -> Vec<Row> {
        let mut rows: Vec<Row> = [
            "A".repeat(200_000),
            "\u{202E}reversed \u{2066}isolated\u{2069} \u{200F}\u{061C}".to_owned(),
            "a\0b\u{1}\u{7}\u{1B}[31m\u{7F}\u{85}".to_owned(),
            "line one\nline two\r\n\ttab".to_owned(),
            "%@ %s %n %d %1$@ &amp; _under & <b>bold</b>".to_owned(),
            "e\u{301}".repeat(5_000),
            "\u{FFFF}\u{FFFE}\u{FEFF}\u{10FFFF}\u{E0001}".to_owned(),
            "-".to_owned(),
            String::new(),
        ]
        .into_iter()
        .map(Row::Text)
        .collect();
        rows.push(Row::Link {
            label: "\u{202E}%@\0".to_owned(),
            url: "file:///etc/passwd; $(not a checked address)".to_owned(),
        });
        rows
    }

    /// The steps the worker takes, in order, and the first one that fails.
    fn steps(ui: &UiSender, from_ui: &Receiver<Msg>) -> Result<String, String> {
        let mut placed = None;
        let rows = vec![
            Row::Text(
                "This computer is monitored by WrenXDR for your household's security.".to_owned(),
            ),
            Row::Link {
                label: "Read more about this monitoring".to_owned(),
                url: "https://xdr.example.test/monitoring".to_owned(),
            },
        ];
        ui.send(UiCmd::Icon(Some(rows.clone())));
        // The first icon adds the status item and tells the driver so.
        match expect(from_ui, "the icon added", &mut placed)? {
            Msg::IconAdded(true) => {}
            other => return Err(format!("the first message was {other:?}")),
        }
        // The same rows again (the driver sends them at every step) are not told as a second add.
        ui.send(UiCmd::Icon(Some(rows)));
        // The ping is answered on the main thread, through the hand-over.
        ui.send(UiCmd::Ping);
        match expect(from_ui, "the ping answer", &mut placed)? {
            Msg::UiAlive => {}
            other => return Err(format!("the answer to the ping was {other:?}")),
        }
        // The wake note of the workspace reaches the driver as its wake message (design 3.4, 5.4).
        post_wake_on_main();
        match expect(from_ui, "the wake message", &mut placed)? {
            Msg::Wake => {}
            other => return Err(format!("the wake note gave {other:?}")),
        }
        // The placement comes from the timer: once seen, or waited for now. A window server may say hidden
        // where it has no screen, but it says.
        wait_placed(from_ui, &mut placed)?;
        let placed_word = placed.map_or("none", IconState::word);
        // Whether this window server shows the item at all, for the judgement of the second part.
        let shown_plain = wait_shown(from_ui, &mut placed)?;
        // Outside an app bundle the notification is not asked for, and the answer is "not shown".
        ui.send(UiCmd::Balloon);
        match expect(from_ui, "the balloon answer", &mut placed)? {
            Msg::Answer(Answer::Refused) => {}
            other => return Err(format!("the balloon answer was {other:?}")),
        }
        // Removing the icon; the acknowledgement that ends the run is sent by the caller.
        ui.send(UiCmd::Icon(None));
        // A removal is told as "not added", as the Windows tray tells it.
        match expect(from_ui, "the removal told", &mut placed)? {
            Msg::IconAdded(false) => {}
            other => return Err(format!("the answer to the removal was {other:?}")),
        }
        // The second part: a default says the item is not visible, and the rows are hostile.
        hide_status_items_by_default();
        placed = None;
        ui.send(UiCmd::Icon(Some(hostile_rows())));
        match expect(from_ui, "the icon added again", &mut placed)? {
            Msg::IconAdded(true) => {}
            other => return Err(format!("the second add gave {other:?}")),
        }
        ui.send(UiCmd::Ping);
        match expect(
            from_ui,
            "the ping answer with the hostile rows",
            &mut placed,
        )? {
            Msg::UiAlive => {}
            other => return Err(format!("the answer to the second ping was {other:?}")),
        }
        let shown_with_default = wait_shown(from_ui, &mut placed)?;
        ui.send(UiCmd::Icon(None));
        match expect(from_ui, "the second removal told", &mut placed)? {
            Msg::IconAdded(false) => {}
            other => return Err(format!("the answer to the second removal was {other:?}")),
        }
        let judged = match (shown_plain, shown_with_default) {
            (true, true) => "a default that hides the item did not hide it",
            (true, false) => {
                return Err(
                    "a default that says the status item is not visible hid the item".to_owned(),
                );
            }
            (false, _) => {
                "SKIPPED: this window server never showed the item, so the default that hides it was not judged"
            }
        };
        let power_off = power_off_note_step(ui, from_ui, &mut placed)?;
        Ok(format!(
            "first placement {placed_word}; the status item, the menu, the ping, the wake note, the no-bundle balloon answer, the hostile rows and the stop; {judged}; {power_off}"
        ))
    }

    /// Which steps a process runs: all of them, or only the terminate step (run in a child process).
    #[derive(Clone, Copy)]
    enum Part {
        Main,
        Terminate,
    }

    /// Set in the child process, which runs the terminate step only.
    const PART_VAR: &str = "WREN_APPKIT_PART";

    pub fn run_test() -> ExitCode {
        if std::env::var(PART_VAR).is_ok_and(|v| v == "terminate") {
            return if run_part(Part::Terminate) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            };
        }
        if !run_part(Part::Main) {
            return ExitCode::from(1);
        }
        // The first session end ends the run, so the terminate request runs in a process of its own.
        run_terminate_in_child()
    }

    /// Runs the terminate step in this program again, with its part set, and passes its output on.
    fn run_terminate_in_child() -> ExitCode {
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(e) => {
                println!("appkit: FAILED: the test program's path: {e}");
                return ExitCode::from(1);
            }
        };
        let output = Command::new(exe)
            .env(PART_VAR, "terminate")
            .stdin(Stdio::null())
            .output();
        match output {
            Ok(output) => {
                print!("{}", String::from_utf8_lossy(&output.stdout));
                if output.status.success() {
                    ExitCode::SUCCESS
                } else {
                    println!(
                        "appkit: FAILED: the terminate part ended with {}",
                        output.status
                    );
                    ExitCode::from(1)
                }
            }
            Err(e) => {
                println!("appkit: FAILED: the terminate part did not start: {e}");
                ExitCode::from(1)
            }
        }
    }

    /// Runs one part of the test on the main thread and prints its outcome. `true` when it passed.
    fn run_part(part: Part) -> bool {
        let (ui, commands) = command_channel();
        let (to_driver, from_ui) = channel::<Msg>();
        let (acks_tx, acks) = channel::<()>();
        let (report_tx, report_rx) = channel::<Result<String, String>>();
        let worker_ui = ui.clone();
        let args = RunArgs {
            to_driver,
            commands,
            acks,
            opener: Opener::Record(std::env::temp_dir().join("wren-test-appkit-unused")),
            stop_requested: || false,
            start: Box::new(move || {
                // A watchdog ends the run if nothing else does, so a failure never hangs the test.
                let watchdog_acks = acks_tx.clone();
                let watchdog_ui = ui.clone();
                thread::spawn(move || {
                    thread::sleep(Duration::from_secs(40));
                    let _ = watchdog_acks.send(());
                    watchdog_ui.wake();
                });
                // The worker starts on its own thread; the main thread goes on into the run loop. It always
                // ends the run, with the stop it sends after its last step, even when a step failed.
                thread::spawn(move || {
                    let outcome = match part {
                        Part::Main => steps(&worker_ui, &from_ui),
                        Part::Terminate => terminate_step(&worker_ui, &from_ui, &acks_tx),
                    };
                    let _ = acks_tx.send(());
                    worker_ui.wake();
                    let _ = report_tx.send(outcome);
                });
            }),
        };
        let code = run(args);
        let outcome = report_rx
            .recv_timeout(WAIT)
            .unwrap_or_else(|_| Err("no report".to_owned()));
        match outcome {
            Ok(words) => {
                println!("appkit: ok: {words}");
                if code == 0 {
                    true
                } else {
                    println!("appkit: run ended with {code}");
                    false
                }
            }
            Err(why) => {
                println!("appkit: FAILED: {why}");
                false
            }
        }
    }
}

/// The AppKit run on macOS; nothing to run elsewhere.
#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    on_macos::run_test()
}

/// Outside macOS the test has nothing to run.
#[cfg(not(target_os = "macos"))]
fn main() {}
