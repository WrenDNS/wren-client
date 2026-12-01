// SPDX-License-Identifier: AGPL-3.0-or-later
//! The AppKit layer run for real (design 11.2): the status item, the menu, the main-thread hand-over,
//! the ping, the no-bundle notification answer and the stop. It runs on the main thread (the test
//! harness is off, so `main` is the main thread), and it shows the status item for a few seconds only.
//! It never asks for a permission: the test binary is not in an app bundle.
//!
//! The placement the window server gives is printed, not judged: a session with no screen reports the
//! item as hidden, and the test still passes, because the layer's job is to report what the system
//! says. Outside macOS the file has only an empty `main`.

#[cfg(target_os = "macos")]
mod on_macos {
    use std::process::ExitCode;
    use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
    use std::thread;
    use std::time::Duration;

    use wren_core::driver::Msg;
    use wren_core::ifaces::IconState;
    use wren_core::panel::Row;
    use wren_core::parts::notice::notify::Answer;
    use wren_sys_macos::tray::{Opener, RunArgs, UiCmd, UiSender, command_channel, run};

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
        // The placement comes from the timer: once seen, or waited for now. A window server may say hidden
        // where it has no screen, but it says.
        wait_placed(from_ui, &mut placed)?;
        let placed_word = placed.map_or("none", IconState::word);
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
        Ok(format!(
            "placement {placed_word}; the status item, the menu, the ping, the no-bundle balloon answer and the stop"
        ))
    }

    pub fn run_test() -> ExitCode {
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
                    let outcome = steps(&worker_ui, &from_ui);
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
                    ExitCode::SUCCESS
                } else {
                    println!("appkit: run ended with {code}");
                    ExitCode::from(1)
                }
            }
            Err(why) => {
                println!("appkit: FAILED: {why}");
                ExitCode::from(1)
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
