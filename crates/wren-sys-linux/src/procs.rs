// SPDX-License-Identifier: AGPL-3.0-or-later
//! Process facts from `/proc` (design sections 3.4, 4.2, 4.3 and 5.2): whether a process is a live
//! process of this user with a given start value, and which logind session it is in.

use std::fs::File;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use wren_core::ifaces::{ProcessId, ProcessInfo};

use crate::fsx::{name, open_at, open_dir};
use crate::system::effective_uid;

/// Most bytes read from a `/proc` file. A stat line and a cgroup file are far shorter.
const PROC_READ_MAX: u64 = 16_384;

/// Opens the folder `/proc/<pid>`. The handle stays with the process that had this id at the open:
/// when that process ends, every read through the handle fails, even if the id is given to a new
/// process. So the facts read through one handle are the facts of one process.
fn open_process(pid: u32) -> Option<File> {
    open_dir(Path::new(&format!("/proc/{pid}"))).ok()
}

/// Reads the file `file_name` of a process folder, bounded. `None` on any error. The bytes are not
/// required to be UTF-8: a process name can hold any byte but NUL.
fn read_in(process: &File, file_name: &str) -> Option<Vec<u8>> {
    let flags = libc::O_RDONLY | libc::O_NOFOLLOW;
    let file = open_at(process, &name(file_name).ok()?, flags, 0).ok()?;
    let mut buf = Vec::new();
    file.take(PROC_READ_MAX).read_to_end(&mut buf).ok()?;
    Some(buf)
}

/// The state letter and the start value of a `/proc/<pid>/stat` line (proc(5), fields 3 and 22).
///
/// The name in field 2 is in parentheses and may hold spaces, brackets, a `)` and bytes that are
/// not UTF-8, so the line is read as bytes and the fields are counted after the last `)`. Field 3
/// is the first field after it. The start value is decimal digits only, with no sign and no
/// leading zero (contract section 5). `None` for any line that does not have them.
pub fn parse_stat(line: &[u8]) -> Option<(char, u64)> {
    let close = line.iter().rposition(|byte| *byte == b')')?;
    let mut fields = line[close + 1..]
        .split(u8::is_ascii_whitespace)
        .filter(|field| !field.is_empty());
    let state = char::from(*fields.next()?.first()?);
    // Field 4 is the next one, so field 22 is the eighteenth after the state.
    let start = fields.nth(18)?;
    let canonical = start.iter().all(u8::is_ascii_digit) && (start[0] != b'0' || start.len() == 1);
    if !canonical {
        return None;
    }
    let start = std::str::from_utf8(start).ok()?.parse::<u64>().ok()?;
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
        let (_, start) = read_stat(&open_process(pid)?)?;
        Some(ProcessId { pid, start })
    }

    /// The logind session of this process, from its own cgroup. `None` when it cannot be learned:
    /// the tray then takes no lock (design 5.2).
    pub fn own_session(&self) -> Option<String> {
        self.session_of(std::process::id())
    }

    /// The session of process `pid`, from its cgroup. `None` when it cannot be learned.
    fn session_of(&self, pid: u32) -> Option<String> {
        let cgroup = read_in(&open_process(pid)?, "cgroup")?;
        parse_session(&String::from_utf8_lossy(&cgroup))
    }
}

/// The state letter and start value of the process behind an open process folder.
fn read_stat(process: &File) -> Option<(char, u64)> {
    parse_stat(&read_in(process, "stat")?)
}

impl ProcessInfo for LinuxProcessInfo {
    /// True for a process whose stat line gives the start value and whose `/proc` entry is owned by
    /// this user, and that is neither a zombie nor dead. Any error is `false`.
    fn is_live_same_user(&self, id: ProcessId) -> bool {
        // One handle for both facts, so the start value and the owner are of the same process even
        // when the id is given to a new process between the two.
        let Some(process) = open_process(id.pid) else {
            return false;
        };
        let Some((state, start)) = read_stat(&process) else {
            return false;
        };
        if matches!(state, 'Z' | 'X') || start != id.start {
            return false;
        }
        match process.metadata() {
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
