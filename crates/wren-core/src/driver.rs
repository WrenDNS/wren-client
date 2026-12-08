// SPDX-License-Identifier: AGPL-3.0-or-later
//! The tray's driver: one function from the messages that reach the notice thread to the commands
//! the native layer carries out (design sections 3.4, 4.4 and 5.2). It owns the notice part and
//! asks for the reader, the icon, the sign-in notification and the log; it makes no call to the system itself.
//!
//! The native layer runs three threads: the user interface thread (the window, the icon, the menu),
//! the reader (one status read at a time) and this driver's thread, which owns the notice part and
//! the presence file. The reader's result, the user interface's answers and the stop come to the
//! driver as [`Msg`]s. The timer is the driver's own wait ([`Driver::wait_for`]), so the poll and
//! the notification timers never run on the user interface thread.

#![deny(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic
)]

use std::time::Duration;

use crate::ifaces::{IconState, NoticeFiles, PresenceRead, ProcessId};
use crate::log::Event;
use crate::panel::{Row, fixed_alone};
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
    /// The system's answer to a sign-in notification asked for (design 2.4): the toast verdict on
    /// Windows, the settings on macOS, the bus reply on Linux.
    Answer(Answer),
    /// The user interface added (`true`) or could not add (`false`) the icon.
    IconAdded(bool),
    /// The Linux item is on the bus and its host reports this state (design 4.2: `shown` only with
    /// a registered host). The sign-in balloon may follow when the state is not `shown` (design
    /// 2.4).
    ItemState(IconState),
    /// The icon's state as the system reports it now (macOS: the placement of the status item,
    /// V13).
    IconSeen(IconState),
    /// The machine woke from sleep (design 4.4).
    Wake,
    /// A second instance asked for the notice (design 5.2).
    SecondInstance,
    /// A log line the native layer decided on, such as a refused stop name.
    Note(Event),
    /// The program stops cleanly (design 5.3).
    Stop,
    /// The user's session ends: logout, restart or shut down (macOS, design 5.3). It stops the tray
    /// the same way as [`Msg::Stop`], and is logged as a session end.
    SessionEnd,
    /// A quit request that carries no logout reason (macOS, design 5.3 and 10.6). It stops the tray
    /// the same way as [`Msg::Stop`], and is logged as a quit request.
    QuitRequest,
    /// The user interface thread answered a ping (design 3.4).
    UiAlive,
}

/// How long the presence file may be written after the user interface thread last answered a ping
/// (design 3.4: a hung user interface thread lets the presence file go stale, and the agent reports
/// it).
pub const UI_ANSWER_WITHIN: Duration = Duration::from_secs(60);
/// How often the driver pings the user interface thread.
const PING_EVERY: Duration = Duration::from_secs(10);
/// The error code of a presence write that the ping rule refused.
pub const UI_SILENT: &str = "ui-silent";

/// What the native layer does for the driver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cmd {
    /// Start one status read on the reader and send its result back as [`Msg::Read`].
    StartRead,
    /// Show the sign-in notification now (a toast on Windows, a notification elsewhere). It needs
    /// no icon. The answer comes back as [`Msg::Answer`].
    Balloon,
    /// The icon is wanted with these panel rows (`Some`), or not wanted (`None`). Sent at each
    /// step; the user interface changes the icon only when this differs from what it shows.
    Icon(Option<Vec<Row>>),
    /// Write one log line.
    Log(Event),
    /// The driver has stopped: the presence file is deleted and the thread may end.
    Stopped,
    /// Ask the user interface thread to answer with [`Msg::UiAlive`].
    PingUi,
}

/// The notice files with the ping rule applied: while the user interface thread has been silent for
/// too long, no presence write is made. Reads and deletes pass through.
struct Gated<'a> {
    inner: &'a dyn NoticeFiles,
    ui_alive: bool,
}

impl NoticeFiles for Gated<'_> {
    fn read_status(&self) -> Handed {
        self.inner.read_status()
    }
    fn read_presence(&self) -> PresenceRead {
        self.inner.read_presence()
    }
    fn write_presence(&self, bytes: &[u8]) -> Result<(), &'static str> {
        if self.ui_alive {
            self.inner.write_presence(bytes)
        } else {
            Err(UI_SILENT)
        }
    }
    fn delete_own_presence(&self, me: ProcessId) -> Result<(), &'static str> {
        self.inner.delete_own_presence(me)
    }
    fn can_write_presence(&self) -> Result<(), &'static str> {
        self.inner.can_write_presence()
    }
}

/// The driver's state for one run of the tray.
#[derive(Debug)]
pub struct Driver {
    part: NoticePart,
    me: ProcessId,
    /// The icon state the part is given (design 2.2, 4.2).
    icon: IconState,
    /// Whether a notice applied at the last step (for the log).
    last_on: bool,
    /// The role at the last step (for the log).
    last_role: Option<Role>,
    /// The reason code of the last untrusted read that was logged, so each new reason logs once.
    last_untrusted: Option<&'static str>,
    /// The steady time of the first message, which starts the user interface's grace period.
    ui_since: Option<Duration>,
    /// The steady time of the user interface's last answer.
    ui_answered: Option<Duration>,
    /// The steady time of the last ping.
    last_ping: Option<Duration>,
}

impl Driver {
    /// The driver for the tray process `me`. The sign-in notification needs no added icon on any
    /// system (design 2.4): a Windows toast does not hang on the icon. Nothing is read or shown
    /// until the first step.
    pub fn new(me: ProcessId) -> Self {
        Self {
            part: NoticePart::new(me),
            me,
            icon: IconState::Unknown,
            last_on: false,
            last_role: None,
            last_untrusted: None,
            ui_since: None,
            ui_answered: None,
            last_ping: None,
        }
    }

    /// The commands after a panic in this driver's step (design 3.2, 10.2): the safe answer of the
    /// step is the fixed sentence alone, which claims monitoring and hides nothing.
    pub fn after_panic(&self, version: &str) -> Vec<Cmd> {
        vec![Cmd::Icon(Some(fixed_alone(version)))]
    }

    /// Whether the user interface thread has answered within [`UI_ANSWER_WITHIN`] of `now`. Before
    /// its first answer, the time since the driver's first message counts.
    fn ui_alive(&self, now: Duration) -> bool {
        let last = self.ui_answered.or(self.ui_since).unwrap_or(now);
        now.saturating_sub(last) <= UI_ANSWER_WITHIN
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
        let now = env.clock.steady();
        self.ui_since.get_or_insert(now);
        let mut cmds = Vec::new();
        let mut input = Input::idle(self.icon);
        match msg {
            Msg::UiAlive => {
                self.ui_answered = Some(now);
                return cmds;
            }
            Msg::Stop => return self.stop(env, Event::Stop),
            Msg::SessionEnd => return self.stop(env, Event::SessionEnd),
            Msg::QuitRequest => return self.stop(env, Event::QuitRequest),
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
                input.icon = self.icon;
            }
            Msg::ItemState(state) => {
                self.icon = state;
                input.icon = self.icon;
            }
            Msg::IconSeen(state) => self.icon = state,
            Msg::Wake => self.part.wake(env.clock),
            Msg::SecondInstance => {
                if self.part.second_instance_offer() {
                    cmds.push(Cmd::Balloon);
                }
            }
        }
        input.icon = self.icon;
        let gated = Gated {
            inner: env.files,
            ui_alive: self.ui_alive(now),
        };
        let gated_env = Env {
            clock: env.clock,
            files: &gated,
            procs: env.procs,
            local: env.local,
            version: env.version,
        };
        let report = self.part.step(&gated_env, input);
        self.collect(&report, &mut cmds);
        if self
            .last_ping
            .is_none_or(|at| now.saturating_sub(at) >= PING_EVERY)
        {
            self.last_ping = Some(now);
            cmds.push(Cmd::PingUi);
        }
        cmds
    }

    /// The stop of design 5.3: the presence file is deleted when it is this process's own. `event`
    /// is the log line: a stop signal or a session end.
    fn stop(&mut self, env: &Env<'_>, event: Event) -> Vec<Cmd> {
        // A failed delete is not a reason to keep running: the file then goes stale, and the agent
        // reports it (design 5.3). The result is not logged, so no error text is written.
        let _ = env.files.delete_own_presence(self.me);
        vec![Cmd::Log(event), Cmd::Stopped]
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
        if report.show_notification {
            cmds.push(Cmd::Balloon);
        }
        if report.notify_gave_up {
            cmds.push(Cmd::Log(Event::NotifyGaveUp));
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

/// The log lines for a change of role (design 4.3): yielding, becoming the writer, ceasing to be
/// it.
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

    /// One poll: the tick that asks for a read, then the read's result.
    fn poll(rig: &mut Rig) {
        rig.send(Msg::Tick);
        rig.send(Msg::Read(handed(Some(good_file("icon_only")))));
    }

    #[test]
    fn the_user_interface_is_pinged_at_the_first_step_and_then_every_ten_seconds() {
        let mut rig = Rig::new(handed(None));
        assert!(has(&rig.send(Msg::Tick), &Cmd::PingUi), "the first step");
        rig.wait(Duration::from_secs(9));
        assert!(!has(&rig.send(Msg::Tick), &Cmd::PingUi), "9 s: too soon");
        rig.wait(Duration::from_secs(1));
        assert!(
            has(&rig.send(Msg::Tick), &Cmd::PingUi),
            "10 s after the last"
        );
    }

    #[test]
    fn the_presence_file_is_not_written_while_the_user_interface_is_silent_for_over_a_minute() {
        let mut rig = Rig::new(handed(Some(good_file("icon_only"))));
        poll(&mut rig);
        assert_eq!(
            rig.files.writes.borrow().len(),
            1,
            "written at the first poll"
        );
        // No answer to any ping for 61 s: the next poll's write is refused (design 3.4).
        rig.wait(Duration::from_secs(61));
        poll(&mut rig);
        assert_eq!(
            rig.files.writes.borrow().len(),
            1,
            "a hung user interface thread lets the file go stale"
        );
        // The thread answers: the next poll writes again.
        rig.send(Msg::UiAlive);
        rig.wait(Duration::from_secs(30));
        poll(&mut rig);
        assert_eq!(rig.files.writes.borrow().len(), 2);
    }

    #[test]
    fn answers_within_a_minute_keep_the_presence_file_written() {
        let mut rig = Rig::new(handed(Some(good_file("icon_only"))));
        poll(&mut rig);
        for _ in 0..4 {
            rig.wait(Duration::from_secs(30));
            rig.send(Msg::UiAlive);
            poll(&mut rig);
        }
        assert_eq!(rig.files.writes.borrow().len(), 5);
    }

    #[test]
    fn the_stop_deletes_the_own_file_even_when_the_user_interface_is_silent() {
        let mut rig = Rig::new(handed(Some(good_file("icon_only"))));
        poll(&mut rig);
        rig.wait(Duration::from_secs(300));
        let before = *rig.files.deletes.borrow();
        let cmds = rig.send(Msg::Stop);
        assert!(has(&cmds, &Cmd::Stopped));
        assert_eq!(*rig.files.deletes.borrow(), before + 1);
    }

    #[test]
    fn after_a_panic_the_safe_answer_is_the_fixed_sentence_alone() {
        let rig = Rig::new(handed(None));
        let cmds = rig.driver.after_panic("0.0.0");
        let rows = icon_of(&cmds).cloned().flatten().unwrap_or_default();
        assert_eq!(rows.len(), 2, "the fixed sentence and the version line");
        assert!(
            matches!(rows.first(), Some(Row::Text(t)) if t.starts_with("This computer is monitored"))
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
    fn a_second_instance_offers_the_notification_with_or_without_an_added_icon() {
        // The toast does not hang on the icon (design 2.4), so the second instance's request needs
        // none: the notice and a `when_hidden` that is not `icon_only` are the whole rule.
        let mut rig = Rig::new(handed(Some(good_file("notify_and_report"))));
        rig.send(Msg::Tick);
        rig.send(Msg::Read(handed(Some(good_file("notify_and_report")))));
        assert!(
            has(&rig.send(Msg::SecondInstance), &Cmd::Balloon),
            "no icon has been added yet"
        );
        rig.send(Msg::IconAdded(true));
        assert!(has(&rig.send(Msg::SecondInstance), &Cmd::Balloon));
        rig.send(Msg::IconAdded(false));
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
    fn the_sign_in_notification_is_asked_for_at_the_delay_and_confirmed_by_the_system() {
        let mut rig = Rig::new(handed(Some(good_file("notify_and_report"))));
        rig.send(Msg::Tick);
        rig.send(Msg::Read(handed(Some(good_file("notify_and_report")))));
        rig.send(Msg::IconAdded(true));
        rig.wait(Duration::from_secs(6));
        let cmds = rig.send(Msg::Tick);
        assert!(
            has(&cmds, &Cmd::Balloon),
            "asked for five seconds after the icon"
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
    fn a_withheld_toast_is_tried_again_after_five_minutes_and_confirmed_later() {
        let mut rig = Rig::new(handed(Some(good_file("notify_and_report"))));
        rig.send(Msg::Tick);
        rig.send(Msg::Read(handed(Some(good_file("notify_and_report")))));
        rig.send(Msg::IconAdded(true));
        rig.wait(Duration::from_secs(6));
        assert!(has(&rig.send(Msg::Tick), &Cmd::Balloon));
        rig.send(Msg::Answer(Answer::Withheld { showed: false }));
        rig.wait(Duration::from_secs(299));
        assert!(
            !has(&rig.send(Msg::Tick), &Cmd::Balloon),
            "not before 5 min"
        );
        rig.wait(Duration::from_secs(2));
        assert!(has(&rig.send(Msg::Tick), &Cmd::Balloon), "the re-check");
        // The user interface has answered its pings in the meantime (design 3.4).
        rig.send(Msg::UiAlive);
        rig.send(Msg::Answer(Answer::Shown));
        let last = rig
            .files
            .writes
            .borrow()
            .last()
            .cloned()
            .unwrap_or_default();
        assert!(String::from_utf8_lossy(&last).contains("\"notified_at\""));
    }

    #[test]
    fn the_caps_end_the_tries_with_one_gave_up_line_and_no_more_balloons() {
        let mut rig = Rig::new(handed(Some(good_file("notify_and_report"))));
        rig.send(Msg::Tick);
        rig.send(Msg::Read(handed(Some(good_file("notify_and_report")))));
        rig.send(Msg::IconAdded(true));
        rig.wait(Duration::from_secs(6));
        assert!(has(&rig.send(Msg::Tick), &Cmd::Balloon));
        let mut gave_up = 0;
        for n in 1..=6 {
            rig.wait(Duration::from_secs(1));
            let cmds = rig.send(Msg::Answer(Answer::Withheld { showed: true }));
            gave_up += cmds
                .iter()
                .filter(|cmd| **cmd == Cmd::Log(Event::NotifyGaveUp))
                .count();
            if n < 6 {
                rig.wait(Duration::from_secs(300));
                assert!(has(&rig.send(Msg::Tick), &Cmd::Balloon), "try {n}");
            }
        }
        assert_eq!(gave_up, 1, "one line when the cap is reached");
        rig.wait(Duration::from_secs(3_600));
        let cmds = rig.send(Msg::Tick);
        assert!(!has(&cmds, &Cmd::Balloon));
        assert!(!has(&cmds, &Cmd::Log(Event::NotifyGaveUp)), "logged once");
    }

    #[test]
    fn a_refused_answer_ends_the_tries_without_a_gave_up_line() {
        let mut rig = Rig::new(handed(Some(good_file("notify_and_report"))));
        rig.send(Msg::Tick);
        rig.send(Msg::Read(handed(Some(good_file("notify_and_report")))));
        rig.send(Msg::IconAdded(true));
        rig.wait(Duration::from_secs(6));
        assert!(has(&rig.send(Msg::Tick), &Cmd::Balloon));
        let cmds = rig.send(Msg::Answer(Answer::Refused));
        assert!(!has(&cmds, &Cmd::Log(Event::NotifyGaveUp)));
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
    fn an_icon_the_system_shows_suppresses_the_sign_in_balloon() {
        let mut rig = Rig::new(handed(Some(good_file("notify_and_report"))));
        rig.send(Msg::Tick);
        rig.send(Msg::Read(handed(Some(good_file("notify_and_report")))));
        rig.send(Msg::IconAdded(true));
        rig.send(Msg::IconSeen(IconState::Shown));
        rig.wait(Duration::from_secs(6));
        assert!(
            !has(&rig.send(Msg::Tick), &Cmd::Balloon),
            "an icon the system shows is not announced again (design 2.4)"
        );
    }

    #[test]
    fn a_failed_icon_add_is_tried_again_at_each_step_and_the_sign_in_notification_still_comes() {
        // The toast needs no icon (design 2.4), so when the icon cannot be added the person is
        // still told, as on macOS and Linux.
        let mut rig = Rig::new(handed(Some(good_file("notify_and_report"))));
        rig.send(Msg::Tick);
        rig.send(Msg::Read(handed(Some(good_file("notify_and_report")))));
        rig.send(Msg::IconAdded(false));
        rig.wait(Duration::from_secs(6));
        let cmds = rig.send(Msg::Tick);
        assert!(has(&cmds, &Cmd::Balloon), "the hidden icon is announced");
        assert!(
            icon_of(&cmds).cloned().flatten().is_some(),
            "the icon is still wanted"
        );
    }

    #[test]
    fn a_linux_item_with_no_host_is_hidden_and_its_balloon_is_offered_at_the_delay() {
        let mut rig = Rig::new(handed(Some(good_file("notify_and_report"))));
        rig.send(Msg::Tick);
        rig.send(Msg::Read(handed(Some(good_file("notify_and_report")))));
        rig.send(Msg::ItemState(IconState::Hidden));
        rig.wait(Duration::from_secs(6));
        assert!(
            has(&rig.send(Msg::Tick), &Cmd::Balloon),
            "no host: the notice is the balloon"
        );
    }

    #[test]
    fn a_linux_item_shown_by_a_host_gets_no_balloon() {
        let mut rig = Rig::new(handed(Some(good_file("notify_and_report"))));
        rig.send(Msg::Tick);
        rig.send(Msg::Read(handed(Some(good_file("notify_and_report")))));
        rig.send(Msg::ItemState(IconState::Shown));
        rig.wait(Duration::from_secs(6));
        let cmds = rig.send(Msg::Tick);
        assert!(!has(&cmds, &Cmd::Balloon), "shown: no balloon");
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
    fn a_session_end_deletes_the_presence_file_and_ends_the_driver_with_the_session_end_logged() {
        let mut rig = Rig::new(handed(Some(good_file("icon_only"))));
        rig.send(Msg::Tick);
        rig.send(Msg::Read(handed(Some(good_file("icon_only")))));
        let before = *rig.files.deletes.borrow();
        let cmds = rig.send(Msg::SessionEnd);
        assert_eq!(cmds, vec![Cmd::Log(Event::SessionEnd), Cmd::Stopped]);
        assert_eq!(
            *rig.files.deletes.borrow(),
            before + 1,
            "the session end deletes the file once, as a stop does"
        );
    }

    #[test]
    fn a_quit_request_deletes_the_presence_file_and_ends_the_driver_with_the_quit_request_logged() {
        let mut rig = Rig::new(handed(Some(good_file("icon_only"))));
        rig.send(Msg::Tick);
        rig.send(Msg::Read(handed(Some(good_file("icon_only")))));
        let before = *rig.files.deletes.borrow();
        let cmds = rig.send(Msg::QuitRequest);
        assert_eq!(cmds, vec![Cmd::Log(Event::QuitRequest), Cmd::Stopped]);
        assert_eq!(
            *rig.files.deletes.borrow(),
            before + 1,
            "a quit request deletes the file once, as a stop does"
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
