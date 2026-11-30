// SPDX-License-Identifier: AGPL-3.0-or-later
//! Process facts from `/proc` (design sections 3.4, 4.2, 4.3 and 5.2): whether a process is a live
//! process of this user with a given start value, and which logind session it is in.

use std::fs;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;

use wren_core::ifaces::{ProcessId, ProcessInfo};

use crate::system::effective_uid;

/// Most bytes read from a `/proc` file. A stat line and a cgroup file are far shorter.
const PROC_READ_MAX: u64 = 16_384;

/// Reads a `/proc` file of this process or another, bounded. `None` on any error.
fn read_proc(path: PathBuf) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(PROC_READ_MAX).read_to_end(&mut buf).ok()?;
    String::from_utf8(buf).ok()
}

/// The state letter and the start value of a `/proc/<pid>/stat` line (proc(5), fields 3 and 22).
///
/// The name in field 2 is in parentheses and may hold spaces and brackets, so the fields are
/// counted after the last `)` of the line. Field 3 is the first field after it. `None` for any
/// line that does not have them.
pub fn parse_stat(line: &str) -> Option<(char, u64)> {
    let after = line.rsplit_once(')')?.1;
    let mut fields = after.split_ascii_whitespace();
    let state = fields.next()?.chars().next()?;
    // Field 4 is the next one, so field 22 is the eighteenth after the state.
    let start = fields.nth(18)?.parse::<u64>().ok()?;
    Some((state, start))
}

/// The logind session named in a `/proc/<pid>/cgroup` text: the id of a `session-<id>.scope`
/// component. `None` when there is no such component, when the components name two sessions, or
/// when an id is not 1 to 32 letters and digits (design section 5.2).
pub fn parse_session(cgroup: &str) -> Option<String> {
    let mut found: Option<&str> = None;
    for line in cgroup.lines() {
        // Each line is `hierarchy:controllers:path`. The path may hold colons, so split at most twice.
        let Some(path) = line.splitn(3, ':').nth(2) else {
            continue;
        };
        for part in path.split('/') {
            let Some(id) = part
                .strip_prefix("session-")
                .and_then(|rest| rest.strip_suffix(".scope"))
            else {
                continue;
            };
            let valid =
                (1..=32).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric());
            if !valid {
                return None;
            }
            match found {
                None => found = Some(id),
                Some(seen) if seen == id => {}
                Some(_) => return None,
            }
        }
    }
    found.map(str::to_owned)
}

/// Process facts of `/proc`. It holds no state; each call reads the files it needs.
#[derive(Debug, Clone, Copy, Default)]
pub struct LinuxProcessInfo;

impl LinuxProcessInfo {
    /// This process's own id and start value, read from `/proc`. `None` when they cannot be read.
    pub fn own_id(&self) -> Option<ProcessId> {
        let pid = std::process::id();
        let (_, start) = read_stat(pid)?;
        Some(ProcessId { pid, start })
    }

    /// The session of process `pid`, from its cgroup. `None` when it cannot be learned.
    fn session_of(&self, pid: u32) -> Option<String> {
        parse_session(&read_proc(PathBuf::from(format!("/proc/{pid}/cgroup")))?)
    }
}

/// The state letter and start value of process `pid`.
fn read_stat(pid: u32) -> Option<(char, u64)> {
    parse_stat(&read_proc(PathBuf::from(format!("/proc/{pid}/stat")))?)
}

impl ProcessInfo for LinuxProcessInfo {
    /// True for a process whose stat line gives the start value and whose `/proc` entry is owned by
    /// this user, and that is neither a zombie nor dead. Any error is `false`.
    fn is_live_same_user(&self, id: ProcessId) -> bool {
        let Some((state, start)) = read_stat(id.pid) else {
            return false;
        };
        if matches!(state, 'Z' | 'X') || start != id.start {
            return false;
        }
        match fs::metadata(format!("/proc/{}", id.pid)) {
            Ok(meta) => meta.uid() == effective_uid(),
            Err(_) => false,
        }
    }

    /// Whether process `pid` and this process are in the same logind session. `None` when either
    /// session cannot be learned.
    fn same_session(&self, pid: u32) -> Option<bool> {
        let theirs = self.session_of(pid)?;
        let mine = self.session_of(std::process::id())?;
        Some(theirs == mine)
    }
}
