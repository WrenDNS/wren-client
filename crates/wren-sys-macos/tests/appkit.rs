// SPDX-License-Identifier: AGPL-3.0-or-later
//! The AppKit layer run for real (design 11.2): the status item, the menu, the main-thread
//! hand-over, the ping, the no-bundle notification answer and the stop. It runs on the main thread
//! (the test harness is off, so `main` is the main thread), and it shows the status item for a few
//! seconds only. It never asks for a permission: the test binary is not in an app bundle.
//!
//! Two attempts of design 10.6 run here too. Rows that no status file could give (very long, with
//! control, direction and format characters) go to the real menu, and the main thread must still
//! answer. And a default that tells AppKit to make the status item invisible (a person can store
//! one for their own programs, or give it on a command line) must not hide the item: where the
//! window server shows the item without that default, it must show it with it. The default is set
//! in this process's own argument domain only, so no stored setting is changed.
//!
//! The placement the window server gives is printed, not judged: a session with no screen reports
//! the item as hidden, and the test still passes, because the layer's job is to report what the
//! system says.
//!
//! The quit (design 5.3) is tested last, in child processes of the same program, because a quit
//! ends the process. Each child sends a real terminate request (`terminate:`, on the main thread),
//! which reaches the application's delegate as `applicationShouldTerminate:`. The test has no Apple
//! event, so the request is a quit request (no logout reason), and the log's session end is not
//! driven here. The main thread must answer a ping while the quit waits. Two children run it. In
//! the first, the stand-in driver deletes the presence file and acknowledges: the process must end
//! with 0, and the file must be gone. In the second, the stand-in driver never acknowledges: the
//! process must end by itself within [`QUIT_LIMIT`], without being killed. Each child leaves marks
//! in its test folder, which the parent checks, so a step that did not run is a failure. A posted
//! will-power-off note is tested too: it must neither delete the presence file nor end the run
//! (design 5.3: a logout can still be cancelled after that note). Outside macOS the file has only
//! an empty `main`.

#[cfg(target_os = "macos")]
mod on_macos {
    use std::fs::{self, File};
    use std::path::{Path, PathBuf};
    use std::process::{Command, ExitCode, Stdio};
    use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
    use std::thread;
    use std::time::{Duration, Instant};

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

    /// Waits for the next message of the main thread that is not a placement report. The timer
    /// sends placement reports at its own pace, so each one seen on the way is kept in `placed`.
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

    /// Posts the workspace's will-power-off note on the main thread, as the system does at a
    /// logout, a restart or a shut down. The note goes to this process's own notification centre
    /// only.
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

    /// This process's presence file, written as the tray writes it in a fresh test home. Returns
    /// the folder to remove at the end, the notice files, this process's identity and the file's
    /// path.
    fn write_test_presence(
        name: &str,
    ) -> Result<(PathBuf, MacosNoticeFiles, ProcessId, PathBuf), String> {
        let dir = test_folder(name)?;
        let (files, me, presence) = write_test_presence_in(&dir)?;
        Ok((dir, files, me, presence))
    }

    /// The presence file of the test home under `dir`, where the tray writes it.
    fn presence_path(dir: &Path) -> PathBuf {
        dir.join("home/Library/Application Support/Wren/xdr-presence.json")
    }

    /// Writes this process's presence file under the test folder `dir`, as `write_test_presence`
    /// does.
    fn write_test_presence_in(
        dir: &Path,
    ) -> Result<(MacosNoticeFiles, ProcessId, PathBuf), String> {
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
        let presence = presence_path(dir);
        if !presence.exists() {
            return Err("the test's presence file was not written".to_owned());
        }
        Ok((files, me, presence))
    }

    /// Asks AppKit for a real terminate request on the main thread (`[NSApp terminate:nil]`), as it
    /// gets one from a logout or from a quit by another program. AppKit then calls the
    /// application's delegate (`applicationShouldTerminate:`), and the request has no Apple event,
    /// so no logout reason.
    fn request_terminate_on_main() {
        // SAFETY: `sharedApplication` is a class method without arguments that returns the
        // application.
        let app: Retained<AnyObject> =
            unsafe { msg_send![class!(NSApplication), sharedApplication] };
        // SAFETY: `performSelectorOnMainThread:withObject:waitUntilDone:` takes a selector, one
        // object (nil here, the sender of `terminate:`) and a flag. `terminate:` is the
        // application's own action.
        let _: () = unsafe {
            msg_send![&*app, performSelectorOnMainThread: sel!(terminate:), withObject: None::<&AnyObject>, waitUntilDone: false]
        };
    }

    /// Writes one empty file in the test folder: a mark of the stand-in driver, which the parent
    /// looks for after the child has ended.
    fn mark(dir: &Path, name: &str) -> Result<(), String> {
        fs::write(dir.join(name), b"").map_err(|e| format!("the mark {name}: {e}"))
    }

    /// How the stand-in driver of a quit child answers the quit.
    #[derive(Clone, Copy)]
    enum Stand {
        /// It deletes the presence file and acknowledges, as the driver does at a quit.
        Acknowledges,
        /// It holds its acknowledgement, so only the tray's own wait can end the run.
        Stuck,
    }

    impl Stand {
        /// The child's name, which the parent passes in the environment.
        fn name(self) -> &'static str {
            match self {
                Self::Acknowledges => "quit-ack",
                Self::Stuck => "quit-stuck",
            }
        }
    }

    /// The marks a quit child leaves in its folder: the stand-in driver got the quit request, and
    /// the main thread answered a ping while the quit waited.
    const MARK_QUIT_REQUEST: &str = "quit-request-seen";
    const MARK_MAIN_ALIVE: &str = "main-answered-in-quit";
    /// Left by the acknowledging stand-in once the presence file is gone.
    const MARK_PRESENCE_GONE: &str = "presence-gone";

    /// The quit step (design 5.3), run in a process of its own. A real terminate request must reach
    /// the tray as a quit request, the main thread must answer a ping while the quit waits, and
    /// then the stand-in driver either deletes the presence file and acknowledges, or holds its
    /// acknowledgement.
    fn quit_step(
        ui: &UiSender,
        from_ui: &Receiver<Msg>,
        acks: &Sender<()>,
        dir: &Path,
        stand: Stand,
    ) -> Result<String, String> {
        let (files, me, presence) = write_test_presence_in(dir)?;
        let mut placed = None;
        request_terminate_on_main();
        match expect(from_ui, "the terminate request's quit", &mut placed)? {
            Msg::QuitRequest => {}
            other => return Err(format!("the terminate request gave {other:?}")),
        }
        mark(dir, MARK_QUIT_REQUEST)?;
        ui.send(UiCmd::Ping);
        match expect(from_ui, "the ping answer during the quit", &mut placed)? {
            Msg::UiAlive => {}
            other => return Err(format!("the answer to the ping was {other:?}")),
        }
        mark(dir, MARK_MAIN_ALIVE)?;
        match stand {
            Stand::Acknowledges => {
                // The stand-in driver: the same delete the driver makes at a stop.
                files
                    .delete_own_presence(me)
                    .map_err(|e| format!("the delete: {e}"))?;
                if presence.exists() {
                    return Err("the presence file is still there after the quit".to_owned());
                }
                mark(dir, MARK_PRESENCE_GONE)?;
                let _ = acks.send(());
                ui.wake();
                Ok("the quit request reached the driver, the main thread answered a ping during the quit, and the presence file went".to_owned())
            }
            Stand::Stuck => {
                // The process must end by itself before this sleep ends (the parent kills it
                // otherwise).
                thread::sleep(STUCK_HOLD);
                Err("the stuck driver's hold ended before the process did".to_owned())
            }
        }
    }

    /// The will-power-off step (design 5.3): a posted will-power-off note must not end the tray. A
    /// logout can still be cancelled after that note, so the tray sends the driver nothing: the
    /// presence file stays, and the main thread goes on answering (a ping is answered, and no stop
    /// comes first). The file goes only at a quit request, which the terminate step checks.
    fn power_off_note_step(
        ui: &UiSender,
        from_ui: &Receiver<Msg>,
        placed: &mut Option<IconState>,
    ) -> Result<String, String> {
        if is_root() {
            return Ok(
                "SKIPPED: the will-power-off step writes a presence file, which needs a normal user"
                    .to_owned(),
            );
        }
        let (dir, _files, _me, presence) = write_test_presence("power-off")?;
        post_power_off_on_main();
        // The note is taken by the main thread in its own time: a stop the note would send comes
        // before the ping's answer, and `expect` reports it.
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

    /// Rows that no status file could give: `wren-core` cleans and cuts every string before it
    /// makes a row. The menu must take them all the same.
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
        // The placement comes from the timer: once seen, or waited for now. A window server may say
        // hidden where it has no screen, but it says.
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

    /// Which steps a process runs: all of them, or one quit step (run in a child process, which the
    /// quit ends).
    enum Part {
        Main,
        Quit(Stand, PathBuf),
    }

    /// Set in a quit child, with the child's name (`quit-ack` or `quit-stuck`).
    const PART_VAR: &str = "WREN_APPKIT_PART";
    /// Set in a quit child, with the test folder the parent made for it.
    const DIR_VAR: &str = "WREN_APPKIT_DIR";
    /// How long a quit child may take to end by itself. The tray's own wait is 3 s (`QUIT_WAIT`),
    /// so the margin is about 2 s.
    const QUIT_LIMIT: Duration = Duration::from_secs(5);
    /// How long the child whose stand-in acknowledges may take. It is well under the tray's own wait,
    /// so an end that came from the deadline and not from the acknowledgement fails the check.
    const ACK_LIMIT: Duration = Duration::from_secs(2);
    /// How often the parent looks at a child that has not ended.
    const POLL: Duration = Duration::from_millis(50);
    /// How long a stuck stand-in holds its acknowledgement: longer than `QUIT_LIMIT`.
    const STUCK_HOLD: Duration = Duration::from_secs(30);

    /// Whether this test process runs as root, read from the owner of a file it makes. The tray
    /// writes no presence file for root, so the steps that need one are for a normal user.
    fn is_root() -> bool {
        use std::os::unix::fs::MetadataExt;
        let path =
            std::env::temp_dir().join(format!("wren-test-appkit-uid-{}", std::process::id()));
        let uid = File::create(&path)
            .and_then(|file| file.metadata())
            .map(|meta| meta.uid());
        let _ = fs::remove_file(&path);
        matches!(uid, Ok(0))
    }

    pub fn run_test() -> ExitCode {
        if let Ok(name) = std::env::var(PART_VAR) {
            return run_child(&name);
        }
        if !run_part(Part::Main) {
            return ExitCode::from(1);
        }
        if is_root() {
            println!(
                "appkit: skipped: the quit steps write a presence file, which needs a normal user"
            );
            return ExitCode::SUCCESS;
        }
        // A quit ends the process, so each quit runs in a child of its own.
        let acknowledged = run_quit_child(Stand::Acknowledges);
        let stuck = run_quit_child(Stand::Stuck);
        if acknowledged && stuck {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(1)
        }
    }

    /// The quit child: the program with its part and folder set by the parent.
    fn run_child(name: &str) -> ExitCode {
        let stand = match name {
            "quit-ack" => Stand::Acknowledges,
            "quit-stuck" => Stand::Stuck,
            other => {
                println!("appkit: FAILED: no quit child named {other}");
                return ExitCode::from(1);
            }
        };
        let Some(dir) = std::env::var_os(DIR_VAR).map(PathBuf::from) else {
            println!("appkit: FAILED: the quit child has no folder");
            return ExitCode::from(1);
        };
        if run_part(Part::Quit(stand, dir)) {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(1)
        }
    }

    /// Runs one quit child of this program and checks what it left. The child's output goes to a
    /// file in its folder, and the child is killed when it has not ended within `QUIT_LIMIT`, which
    /// is a failure. Each mark must be there, so a step that did not run fails the check. `true`
    /// when all checks pass.
    fn run_quit_child(stand: Stand) -> bool {
        let name = stand.name();
        let dir =
            std::env::temp_dir().join(format!("wren-test-appkit-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        if let Err(e) = fs::create_dir_all(&dir) {
            println!("appkit: FAILED: {name}: a folder for the child: {e}");
            return false;
        }
        let out_path = dir.join("child-output.txt");
        let stdout = match File::create(&out_path) {
            Ok(file) => file,
            Err(e) => {
                println!("appkit: FAILED: {name}: the child's output file: {e}");
                return false;
            }
        };
        let stderr = match stdout.try_clone() {
            Ok(file) => file,
            Err(e) => {
                println!("appkit: FAILED: {name}: the child's output file: {e}");
                return false;
            }
        };
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(e) => {
                println!("appkit: FAILED: the test program's path: {e}");
                return false;
            }
        };
        let started = Instant::now();
        let spawned = Command::new(exe)
            .env(PART_VAR, name)
            .env(DIR_VAR, &dir)
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr))
            .spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(e) => {
                println!("appkit: FAILED: {name}: the child did not start: {e}");
                return false;
            }
        };
        // `None` when the child had to be killed.
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if started.elapsed() < QUIT_LIMIT => thread::sleep(POLL),
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                Err(e) => {
                    println!("appkit: FAILED: {name}: waiting for the child: {e}");
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
            }
        };
        let elapsed = started.elapsed();
        print!("{}", fs::read_to_string(&out_path).unwrap_or_default());
        let mut problems = Vec::new();
        match status {
            None => problems.push(format!(
                "the process did not end within {QUIT_LIMIT:?} and was killed"
            )),
            Some(status) if !status.success() => {
                problems.push(format!("the process ended with {status}"));
            }
            Some(_) => {}
        }
        let mut marks = vec![MARK_QUIT_REQUEST, MARK_MAIN_ALIVE];
        if matches!(stand, Stand::Acknowledges) {
            marks.push(MARK_PRESENCE_GONE);
            if elapsed > ACK_LIMIT {
                problems.push(format!(
                    "the process took {:.2} s, longer than {ACK_LIMIT:?}: the acknowledgement did not end it",
                    elapsed.as_secs_f64()
                ));
            }
            if presence_path(&dir).exists() {
                problems.push("the presence file is still there".to_owned());
            }
        }
        for mark in marks {
            if !dir.join(mark).exists() {
                problems.push(format!("the mark {mark} is missing"));
            }
        }
        if problems.is_empty() {
            println!(
                "appkit: ok: {name}: the process ended by itself with 0 after {:.2} s (limit {QUIT_LIMIT:?}), with every mark",
                elapsed.as_secs_f64()
            );
            // A failed run keeps its folder, for a look at the child's output and marks.
            let _ = fs::remove_dir_all(&dir);
            true
        } else {
            for problem in problems {
                println!("appkit: FAILED: {name}: {problem}");
            }
            false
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
                // The worker starts on its own thread; the main thread goes on into the run loop.
                // It always ends the run, with the stop it sends after its last step, even when a
                // step failed.
                thread::spawn(move || {
                    let outcome = match part {
                        Part::Main => steps(&worker_ui, &from_ui),
                        // A quit child ends in AppKit's exit, so a failure is printed here, before
                        // it.
                        Part::Quit(stand, dir) => {
                            quit_step(&worker_ui, &from_ui, &acks_tx, &dir, stand)
                                .inspect_err(|why| println!("appkit: FAILED: {why}"))
                        }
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
