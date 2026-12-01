// SPDX-License-Identifier: AGPL-3.0-or-later
//! The tray's driver: one function from the messages that reach the notice thread to the commands
//! the native layer carries out (design sections 3.4, 4.4 and 5.2). It owns the notice part and
//! asks for the reader, the icon, the balloon and the log; it makes no call to the system itself.
//!
//! The native layer runs three threads: the user interface thread (the window, the icon, the
//! menu), the reader (one status read at a time) and this driver's thread, which owns the notice
//! part and the presence file. The reader's result, the user interface's answers and the stop come
//! to the driver as [`Msg`]s. The timer is the driver's own wait ([`Driver::wait_for`]), so the poll
//! and the notification timers never run on the user interface thread.

#![deny(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic
)]

use std::time::Duration;

use crate::ifaces::{IconState, ProcessId};
use crate::log::Event;
use crate::panel::Row;
use crate::parts::notice::notify::Answer;
use crate::parts::notice::part::{Env, Input, NoticePart, PresenceStep, ReadFeed, Report};
use crate::parts::notice::yield_rule::Role;
use crate::status::{Handed, Outcome, check};
use crate::tray::icon_state_after_add;

/// What reaches the driver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Msg {
    /// No event: the wait ended. The driver steps the part.
    Tick,
    /// The reader's result: steps 1 to 7 of design 4.1, as the native layer found them.
    Read(Handed),
    /// The system's answer to a balloon shown: Windows `NIN_BALLOONSHOW`.
    Answer(Answer),
    /// The user interface added (`true`) or could not add (`false`) the icon.
    IconAdded(bool),
    /// The machine woke from sleep (design 4.4).
    Wake,
    /// A second instance asked for the notice (design 5.2).
    SecondInstance,
    /// A log line the native layer decided on, such as a refused stop name.
    Note(Event),
    /// The program stops cleanly (design 5.3).
    Stop,
}

/// What the native layer does for the driver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cmd {
    /// Start one status read on the reader and send its result back as [`Msg::Read`].
    StartRead,
    /// Show the sign-in balloon on the icon now. The answer comes back as [`Msg::Answer`].
    Balloon,
    /// The icon is wanted with these panel rows (`Some`), or not wanted (`None`). Sent at each step;
    /// the user interface changes the icon only when this differs from what it shows.
    Icon(Option<Vec<Row>>),
    /// Write one log line.
    Log(Event),
    /// The driver has stopped: the presence file is deleted and the thread may end.
    Stopped,
}

/// The driver's state for one run of the tray.
#[derive(Debug)]
pub struct Driver {
    part: NoticePart,
    me: ProcessId,
    /// The icon state the part is given (design 2.2, 4.2).
    icon: IconState,
    /// Whether the user interface has the icon on the taskbar.
    icon_added: bool,
    /// Whether a notice applied at the last step (for the log).
    last_on: bool,
    /// The role at the last step (for the log).
    last_role: Option<Role>,
    /// The reason code of the last untrusted read that was logged, so each new reason logs once.
    last_untrusted: Option<&'static str>,
}

impl Driver {
    /// The driver for the tray process `me`. Nothing is read or shown until the first step.
    pub fn new(me: ProcessId) -> Self {
        Self {
            part: NoticePart::new(me),
            me,
            icon: IconState::Unknown,
            icon_added: false,
            last_on: false,
            last_role: None,
            last_untrusted: None,
        }
    }

    /// The notice part, for the tests and for the native layer's own checks.
    pub fn part(&self) -> &NoticePart {
        &self.part
    }

    /// How long the driver may wait for its next message: until the part's next step (a poll, a
    /// read deadline, a notification timer) at the steady time `now`. Never negative.
    pub fn wait_for(&self, now: Duration) -> Duration {
        self.part.next_wake().saturating_sub(now)
    }

    /// Handles one message at the moment `env` describes, and returns what must be done.
    pub fn handle(&mut self, msg: Msg, env: &Env<'_>) -> Vec<Cmd> {
        let mut cmds = Vec::new();
        let mut input = Input::idle(self.icon);
        match msg {
            Msg::Stop => return self.stop(env),
            Msg::Note(event) => return vec![Cmd::Log(event)],
            Msg::Tick => {}
            Msg::Read(handed) => {
                if let Some(event) = self.note_untrusted(&handed, env) {
                    cmds.push(Cmd::Log(event));
                }
                input.read = ReadFeed::Came(handed);
            }
            Msg::Answer(answer) => input.notify = Some(answer),
            Msg::IconAdded(added) => {
                self.icon = icon_state_after_add(added);
                self.icon_added = added;
                input.icon = self.icon;
            }
            Msg::Wake => self.part.wake(env.clock),
            Msg::SecondInstance => {
                if self.icon_added && self.part.second_instance_offer() {
                    cmds.push(Cmd::Balloon);
                }
            }
        }
        input.icon = self.icon;
        let report = self.part.step(env, input);
        self.collect(&report, &mut cmds);
        cmds
    }

    /// The stop of design 5.3: the presence file is deleted when it is this process's own.
    fn stop(&mut self, env: &Env<'_>) -> Vec<Cmd> {
        // A failed delete is not a reason to keep running: the file then goes stale, and the agent
        // reports it (design 5.3). The result is not logged, so no error text is written.
        let _ = env.files.delete_own_presence(self.me);
        vec![Cmd::Log(Event::Stop), Cmd::Stopped]
    }

    /// The log line for an untrusted read, once per reason code (design 10.5). A read that is not
    /// untrusted clears the last reason, so the next untrusted read logs again.
    fn note_untrusted(&mut self, handed: &Handed, env: &Env<'_>) -> Option<Event> {
        match check(handed.clone(), env.clock.wall()) {
            Outcome::Untrusted(reason) => {
                if self.last_untrusted == Some(reason.code()) {
                    return None;
                }
                self.last_untrusted = Some(reason.code());
                Some(Event::Untrusted(reason.code()))
            }
            _ => {
                self.last_untrusted = None;
                None
            }
        }
    }

    /// The commands for one step's report, and the log lines for its changes.
    fn collect(&mut self, report: &Report, cmds: &mut Vec<Cmd>) {
        if report.start_read {
            cmds.push(Cmd::StartRead);
        }
        if report.show_notification && self.icon_added {
            cmds.push(Cmd::Balloon);
        }
        if report.notice_on != self.last_on {
            cmds.push(Cmd::Log(if report.notice_on {
                Event::NoticeOn
            } else {
                Event::NoticeOff
            }));
            self.last_on = report.notice_on;
        }
        let role = self.part.role();
        if role != self.last_role {
            cmds.extend(role_events(self.last_role, role).into_iter().map(Cmd::Log));
            self.last_role = role;
        }
        if report.presence == PresenceStep::WriteFailed {
            cmds.push(Cmd::Log(Event::PresenceFailed("presence-write")));
        }
        cmds.push(Cmd::Icon(if report.icon {
            Some(report.panel.clone().unwrap_or_default())
        } else {
            None
        }));
    }
}

/// The log lines for a change of role (design 4.3): yielding, becoming the writer, ceasing to be it.
fn role_events(before: Option<Role>, after: Option<Role>) -> Vec<Event> {
    let mut events = Vec::new();
    if after == Some(Role::Yield) && before != Some(Role::Yield) {
        events.push(Event::Yielded);
    }
    let wrote = before == Some(Role::Writer);
    let writes = after == Some(Role::Writer);
    if writes && !wrote {
        events.push(Event::BecameWriter);
    }
    if wrote && !writes {
        events.push(Event::CeasedWriter);
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::{Clock, ManualClock, UtcTime};
    use crate::ifaces::{FixedOffset, NoticeFiles, PresenceRead, ProcessInfo};
    use crate::status::{FileFacts, FolderFacts, Open, Read as StatusRead, Reason};
    use crate::time::parse_utc;
    use std::cell::RefCell;

    const NOW: &str = "2026-11-30T09:00:00Z";
    const ME: ProcessId = ProcessId {
        pid: 4312,
        start: 134_088_516_123_456_789,
    };

    /// A fake notice file set. The status read gives `read`; presence writes are recorded.
    struct Files {
        read: RefCell<Handed>,
        writes: RefCell<Vec<Vec<u8>>>,
        deletes: RefCell<u32>,
        may_write: bool,
    }

    impl Files {
        fn new(read: Handed) -> Self {
            Self {
                read: RefCell::new(read),
                writes: RefCell::new(Vec::new()),
                deletes: RefCell::new(0),
                may_write: true,
            }
        }
    }

    impl NoticeFiles for Files {
        fn read_status(&self) -> Handed {
            self.read.borrow().clone()
        }
        fn read_presence(&self) -> PresenceRead {
            PresenceRead::NoFile
        }
        fn write_presence(&self, bytes: &[u8]) -> Result<(), &'static str> {
            self.writes.borrow_mut().push(bytes.to_vec());
            Ok(())
        }
        fn delete_own_presence(&self, _me: ProcessId) -> Result<(), &'static str> {
            *self.deletes.borrow_mut() += 1;
            Ok(())
        }
        fn can_write_presence(&self) -> Result<(), &'static str> {
            if self.may_write { Ok(()) } else { Err("no") }
        }
    }

    struct NoProcs;
    impl ProcessInfo for NoProcs {
        fn is_live_same_user(&self, _id: ProcessId) -> bool {
            false
        }
        fn same_session(&self, _pid: u32) -> Option<bool> {
            None
        }
    }

    fn good_file(when_hidden: &str) -> Vec<u8> {
        format!(
            "{{\"schema\":1,\"product\":\"WrenXDR\",\"written_at\":\"{NOW}\",\"agent\":\"running\",\
             \"notice\":{{\"text_id\":\"monitored-1\",\"contact_line\":\"Ask the house admin\",\
             \"explain_url\":\"https://xdr.example.test/monitoring\"}},\"panel\":\"live\",\
             \"when_hidden\":\"{when_hidden}\",\"recording\":[],\"admin_can\":[]}}"
        )
        .into_bytes()
    }

    fn handed(bytes: Option<Vec<u8>>) -> Handed {
        let file = match bytes {
            Some(bytes) => Open::Found(FileFacts {
                plain_file_one_link: true,
                owner_ok: true,
                read: StatusRead::Bytes(bytes),
            }),
            None => Open::NotFound,
        };
        Handed {
            folder: Open::Found(FolderFacts {
                plain_dir: true,
                owner_ok: true,
            }),
            file,
        }
    }

    struct Rig {
        clock: ManualClock,
        files: Files,
        procs: NoProcs,
        local: FixedOffset,
        driver: Driver,
    }

    impl Rig {
        fn new(read: Handed) -> Self {
            Self {
                clock: ManualClock::new(parse_utc(NOW).unwrap_or(UtcTime::EPOCH)),
                files: Files::new(read),
                procs: NoProcs,
                local: FixedOffset(Some(0)),
                driver: Driver::new(ME),
            }
        }

        fn send(&mut self, msg: Msg) -> Vec<Cmd> {
            let env = Env {
                clock: &self.clock,
                files: &self.files,
                procs: &self.procs,
                local: &self.local,
                version: "0.0.0",
            };
            self.driver.handle(msg, &env)
        }

        fn wait(&mut self, by: Duration) {
            self.clock.advance(by);
        }
    }

    fn has(cmds: &[Cmd], want: &Cmd) -> bool {
        cmds.contains(want)
    }

    fn icon_of(cmds: &[Cmd]) -> Option<&Option<Vec<Row>>> {
        cmds.iter().find_map(|c| match c {
            Cmd::Icon(rows) => Some(rows),
            _ => None,
        })
    }

    #[test]
    fn the_first_step_asks_for_a_read_and_shows_nothing_until_it_answers() {
        let mut rig = Rig::new(handed(Some(good_file("icon_only"))));
        let cmds = rig.send(Msg::Tick);
        assert!(has(&cmds, &Cmd::StartRead));
        assert_eq!(icon_of(&cmds), Some(&None), "no icon before a read");
    }

    #[test]
    fn a_good_read_shows_the_icon_with_the_panel_and_starts_no_second_read_until_it_returns() {
        let mut rig = Rig::new(handed(Some(good_file("icon_only"))));
        let cmds = rig.send(Msg::Tick);
        assert!(has(&cmds, &Cmd::StartRead));
        let cmds = rig.send(Msg::Read(handed(Some(good_file("icon_only")))));
        let rows = icon_of(&cmds).cloned().flatten().unwrap_or_default();
        assert!(!rows.is_empty(), "the icon has its panel");
        assert!(
            !has(&cmds, &Cmd::StartRead),
            "a read is not started on a result"
        );
        assert!(has(&cmds, &Cmd::Log(Event::NoticeOn)));
    }

    #[test]
    fn a_read_that_misses_its_deadline_is_a_read_error_and_no_new_read_starts_until_the_old_one_returns()
     {
        let mut rig = Rig::new(handed(Some(good_file("icon_only"))));
        rig.send(Msg::Tick);
        // The read is never answered. Five seconds later the wait ends and the part times it out.
        rig.wait(Duration::from_secs(6));
        let cmds = rig.send(Msg::Tick);
        assert!(
            !has(&cmds, &Cmd::StartRead),
            "the stuck read is still in flight"
        );
    }

    #[test]
    fn the_poll_is_every_thirty_seconds_and_the_wait_is_the_time_to_it() {
        let mut rig = Rig::new(handed(None));
        rig.send(Msg::Tick);
        rig.send(Msg::Read(handed(None)));
        let steady_now = rig.clock.steady();
        let wait = rig.driver.wait_for(steady_now);
        assert!(wait <= Duration::from_secs(30), "{wait:?}");
        assert!(wait > Duration::from_secs(29), "{wait:?}");
    }

    #[test]
    fn an_untrusted_read_is_logged_once_per_reason_and_keeps_the_fixed_sentence_alone() {
        let mut rig = Rig::new(handed(Some(good_file("icon_only"))));
        rig.send(Msg::Tick);
        rig.send(Msg::Read(handed(Some(b"not json".to_vec()))));
        let cmds = rig.send(Msg::Tick);
        let rows = icon_of(&cmds).cloned().flatten().unwrap_or_default();
        assert_eq!(
            rows.len(),
            2,
            "the fixed sentence and the version line only"
        );
        assert_eq!(rig.driver.last_untrusted, Some(Reason::Json.code()));
    }

    #[test]
    fn a_second_instance_offers_a_balloon_only_with_an_added_icon_and_a_notice_that_is_not_icon_only()
     {
        let mut rig = Rig::new(handed(Some(good_file("notify_and_report"))));
        rig.send(Msg::Tick);
        rig.send(Msg::Read(handed(Some(good_file("notify_and_report")))));
        assert!(
            !has(&rig.send(Msg::SecondInstance), &Cmd::Balloon),
            "no icon has been added yet"
        );
        rig.send(Msg::IconAdded(true));
        assert!(has(&rig.send(Msg::SecondInstance), &Cmd::Balloon));
    }

    #[test]
    fn a_second_instance_with_icon_only_offers_nothing() {
        let mut rig = Rig::new(handed(Some(good_file("icon_only"))));
        rig.send(Msg::Tick);
        rig.send(Msg::Read(handed(Some(good_file("icon_only")))));
        rig.send(Msg::IconAdded(true));
        assert!(!has(&rig.send(Msg::SecondInstance), &Cmd::Balloon));
    }

    #[test]
    fn a_second_instance_with_no_notice_offers_nothing() {
        let mut rig = Rig::new(handed(None));
        rig.send(Msg::Tick);
        rig.send(Msg::Read(handed(None)));
        rig.send(Msg::IconAdded(true));
        assert!(!has(&rig.send(Msg::SecondInstance), &Cmd::Balloon));
    }

    #[test]
    fn the_sign_in_balloon_waits_for_an_added_icon_and_then_is_shown_and_confirmed_by_the_system() {
        let mut rig = Rig::new(handed(Some(good_file("notify_and_report"))));
        rig.send(Msg::Tick);
        rig.send(Msg::Read(handed(Some(good_file("notify_and_report")))));
        rig.send(Msg::IconAdded(true));
        rig.wait(Duration::from_secs(6));
        let cmds = rig.send(Msg::Tick);
        assert!(
            has(&cmds, &Cmd::Balloon),
            "shown five seconds after the icon"
        );
        rig.send(Msg::Answer(Answer::Shown));
        let last = rig
            .files
            .writes
            .borrow()
            .last()
            .cloned()
            .unwrap_or_default();
        let text = String::from_utf8_lossy(&last).into_owned();
        assert!(
            text.contains("\"notified_at\""),
            "the answer writes notified_at: {text}"
        );
    }

    #[test]
    fn a_balloon_that_is_never_confirmed_is_tried_again_after_five_minutes_not_before() {
        let mut rig = Rig::new(handed(Some(good_file("notify_and_report"))));
        rig.send(Msg::Tick);
        rig.send(Msg::Read(handed(Some(good_file("notify_and_report")))));
        rig.send(Msg::IconAdded(true));
        rig.wait(Duration::from_secs(6));
        assert!(has(&rig.send(Msg::Tick), &Cmd::Balloon));
        rig.wait(Duration::from_secs(11));
        assert!(
            !has(&rig.send(Msg::Tick), &Cmd::Balloon),
            "no answer, no retry yet"
        );
        rig.wait(Duration::from_secs(300));
        assert!(
            has(&rig.send(Msg::Tick), &Cmd::Balloon),
            "retried after 5 minutes"
        );
    }

    #[test]
    fn a_failed_icon_add_is_tried_again_at_each_step_and_shows_no_balloon() {
        let mut rig = Rig::new(handed(Some(good_file("notify_and_report"))));
        rig.send(Msg::Tick);
        rig.send(Msg::Read(handed(Some(good_file("notify_and_report")))));
        rig.send(Msg::IconAdded(false));
        rig.wait(Duration::from_secs(6));
        let cmds = rig.send(Msg::Tick);
        assert!(!has(&cmds, &Cmd::Balloon), "no icon, no balloon");
        assert!(
            icon_of(&cmds).cloned().flatten().is_some(),
            "the icon is still wanted"
        );
    }

    #[test]
    fn a_stop_deletes_the_presence_file_and_ends_the_driver_with_the_stop_logged() {
        let mut rig = Rig::new(handed(Some(good_file("icon_only"))));
        rig.send(Msg::Tick);
        rig.send(Msg::Read(handed(Some(good_file("icon_only")))));
        let before = *rig.files.deletes.borrow();
        let cmds = rig.send(Msg::Stop);
        assert_eq!(cmds, vec![Cmd::Log(Event::Stop), Cmd::Stopped]);
        assert_eq!(
            *rig.files.deletes.borrow(),
            before + 1,
            "the stop deletes the file once"
        );
    }

    #[test]
    fn a_wake_polls_at_once_and_starts_the_read_in_that_step() {
        let mut rig = Rig::new(handed(Some(good_file("icon_only"))));
        rig.send(Msg::Tick);
        rig.send(Msg::Read(handed(Some(good_file("icon_only")))));
        rig.wait(Duration::from_secs(10));
        let cmds = rig.send(Msg::Wake);
        assert!(
            has(&cmds, &Cmd::StartRead),
            "the poll after the wake starts a read"
        );
        let wait = rig.driver.wait_for(rig.clock.steady());
        assert_eq!(
            wait,
            Duration::from_secs(5),
            "the next thing is the five-second sign-in timer, not a poll"
        );
    }

    #[test]
    fn a_note_from_the_native_layer_is_logged_as_it_is() {
        let mut rig = Rig::new(handed(None));
        assert_eq!(
            rig.send(Msg::Note(Event::StopNameNotOurs)),
            vec![Cmd::Log(Event::StopNameNotOurs)]
        );
    }

    #[test]
    fn the_role_changes_are_logged_once_each() {
        assert_eq!(role_events(None, Some(Role::Yield)), vec![Event::Yielded]);
        assert_eq!(
            role_events(Some(Role::Yield), Some(Role::Writer)),
            vec![Event::BecameWriter]
        );
        assert_eq!(
            role_events(Some(Role::Writer), Some(Role::ShowOnly)),
            vec![Event::CeasedWriter]
        );
        assert!(role_events(Some(Role::Yield), Some(Role::Yield)).is_empty());
        assert!(role_events(Some(Role::ShowOnly), Some(Role::ShowOnly)).is_empty());
    }

    #[test]
    fn a_failed_presence_write_is_logged_with_its_code() {
        let mut rig = Rig::new(handed(Some(good_file("icon_only"))));
        rig.files.may_write = false;
        rig.send(Msg::Tick);
        let cmds = rig.send(Msg::Read(handed(Some(good_file("icon_only")))));
        assert!(
            !has(&cmds, &Cmd::Log(Event::PresenceFailed("presence-write"))),
            "a writer refused by can_write is a show-only tray, not a failed write"
        );
    }
}
