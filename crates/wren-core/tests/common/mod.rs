// SPDX-License-Identifier: AGPL-3.0-or-later
//! Shared test support for the notice part: fake files, fake process facts and byte builders.
//! Every test here drives `wren-core` through the clock seam and the interfaces of design 3.3.

#![allow(dead_code)]

use std::cell::{Cell, RefCell};

use wren_core::clock::UtcTime;
use wren_core::ifaces::{LocalTime, NoticeFiles, PresenceRead, ProcessId, ProcessInfo};
use wren_core::status::{FileFacts, FolderFacts, Handed, Open, Read};

/// 2026-11-30T09:00:00Z, the wall clock of the tests.
pub const NOW_SECS: i64 = 1_796_029_200;

/// The tray's own process in the tests.
pub fn me() -> ProcessId {
    ProcessId {
        pid: 4312,
        start: 134_088_516_123_456_789,
    }
}

/// A wall time from Unix seconds.
pub fn at(secs: i64) -> UtcTime {
    UtcTime::new(secs, 0).expect("whole seconds")
}

/// A time in the presence file's form.
pub fn utc(time: UtcTime) -> String {
    wren_core::time::utc_text(time).expect("a year in range")
}

/// The wall time of `NOW_SECS` plus `secs`.
pub fn now_plus(secs: i64) -> UtcTime {
    at(NOW_SECS + secs)
}

/// A local zone with a fixed offset that the test can change between polls.
#[derive(Debug, Default)]
pub struct Zone {
    pub offset: Cell<Option<i32>>,
}

impl LocalTime for Zone {
    fn offset_secs(&self, _unix_secs: i64) -> Option<i32> {
        self.offset.get()
    }
}

/// A presence file's bytes in the contract's form, with the given `written_at`, `pid` and
/// `pid_start` text. The `pid_start` text is written as given, so tests can break it.
pub fn presence_bytes(written_at: &str, pid: &str, pid_start: &str) -> Vec<u8> {
    format!(
        "{{\"schema\":1,\"written_at\":\"{written_at}\",\"pid\":{pid},\"pid_start\":\"{pid_start}\",\"app_version\":\"0.1.0\",\"icon\":\"shown\"}}"
    )
    .into_bytes()
}

/// A presence file of another process, fresh at `NOW_SECS`, with the given identity.
pub fn other_presence(process: ProcessId) -> Vec<u8> {
    presence_bytes(
        "2026-11-30T09:00:00Z",
        &process.pid.to_string(),
        &process.start.to_string(),
    )
}

/// A status file's bytes: a valid one with the given agent state, `written_at` and `when_hidden`.
pub fn status_bytes(agent: &str, written_at: &str, when_hidden: &str, panel: &str) -> Vec<u8> {
    format!(
        "{{\"schema\":1,\"product\":\"WrenXDR\",\"written_at\":\"{written_at}\",\"agent\":\"{agent}\",\"notice\":{{\"text_id\":\"monitored-1\",\"contact_line\":\"Questions? Ask the administrator.\",\"explain_url\":\"https://xdr.example.test/notice\"}},\"panel\":\"{panel}\",\"when_hidden\":\"{when_hidden}\",\"recording\":[{{\"id\":\"process\",\"text\":\"Programs that are started\",\"state\":\"running\"}}],\"admin_can\":[],\"last_contact\":\"2026-11-30T08:59:00Z\"}}"
    )
    .into_bytes()
}

/// A good, running, fresh status file that keeps the notice: `notify_and_report`, live panel.
pub fn good_bytes() -> Vec<u8> {
    status_bytes(
        "running",
        "2026-11-30T09:00:00Z",
        "notify_and_report",
        "live",
    )
}

/// The handed facts of a file that passed every check of steps 1 to 7.
pub fn found(bytes: Vec<u8>) -> Handed {
    Handed {
        folder: Open::Found(FolderFacts {
            plain_dir: true,
            owner_ok: true,
        }),
        file: Open::Found(FileFacts {
            plain_file_one_link: true,
            owner_ok: true,
            read: Read::Bytes(bytes),
        }),
    }
}

/// A status file that is not found: the folder is absent.
pub fn not_found() -> Handed {
    Handed {
        folder: Open::NotFound,
        file: Open::NotFound,
    }
}

/// A read that failed: the open failed with an error that is not a not-found answer.
pub fn read_error() -> Handed {
    Handed {
        folder: Open::Error,
        file: Open::Error,
    }
}

/// Fake files: a status answer, a presence file, and the writes and deletes made.
#[derive(Debug)]
pub struct Files {
    pub status: RefCell<Handed>,
    pub presence: RefCell<PresenceRead>,
    pub writes: RefCell<Vec<Vec<u8>>>,
    pub write_fails: Cell<bool>,
    pub deletes: Cell<u32>,
    pub can_write: Cell<bool>,
}

impl Default for Files {
    fn default() -> Self {
        Self {
            status: RefCell::new(not_found()),
            presence: RefCell::new(PresenceRead::NoFile),
            writes: RefCell::new(Vec::new()),
            write_fails: Cell::new(false),
            deletes: Cell::new(0),
            can_write: Cell::new(true),
        }
    }
}

impl NoticeFiles for Files {
    fn read_status(&self) -> Handed {
        self.status.borrow().clone()
    }

    fn read_presence(&self) -> PresenceRead {
        self.presence.borrow().clone()
    }

    fn write_presence(&self, bytes: &[u8]) -> Result<(), &'static str> {
        if self.write_fails.get() {
            return Err("write failed");
        }
        self.writes.borrow_mut().push(bytes.to_vec());
        Ok(())
    }

    fn delete_own_presence(&self, _me: ProcessId) -> Result<(), &'static str> {
        self.deletes.set(self.deletes.get().saturating_add(1));
        Ok(())
    }

    fn can_write_presence(&self) -> Result<(), &'static str> {
        if self.can_write.get() {
            Ok(())
        } else {
            Err("may not write")
        }
    }
}

/// Fake process facts: the live processes of this user, and the session of each pid.
#[derive(Debug, Default)]
pub struct Procs {
    pub live: Vec<ProcessId>,
    pub sessions: Vec<(u32, Option<bool>)>,
}

impl ProcessInfo for Procs {
    fn is_live_same_user(&self, id: ProcessId) -> bool {
        self.live.contains(&id)
    }

    fn same_session(&self, pid: u32) -> Option<bool> {
        self.sessions
            .iter()
            .find(|(seen, _)| *seen == pid)
            .and_then(|(_, same)| *same)
    }
}
