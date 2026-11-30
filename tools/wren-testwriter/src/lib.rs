// SPDX-License-Identifier: AGPL-3.0-or-later
//! The test writer (design section 11.2). It writes a status file as the agent does (contract
//! section 4: temporary file, then rename) with the owner and the modes a test asks for, and it
//! makes the wrong shapes the platform tests need: links, a FIFO, an oversized file, an access
//! list. It is for tests only and is never part of a shipped package.
//!
//! The owner and mode steps are Unix calls; on other systems they return an error, so the crate
//! still builds there for the workspace's checks.

#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::io::{self, Write};
#[cfg(unix)]
use std::path::Path;
#[cfg(unix)]
use std::process::Command;

/// The file name of the status file (contract section 4).
pub const STATUS_NAME: &str = "notice.json";

/// A status file of contract schema 1 with the contract's example members. `written_at` is the
/// RFC 3339 text to write, and `agent` is `running` or `stopped` as the test needs.
pub fn status_json(written_at: &str, agent: &str) -> Vec<u8> {
    let value = serde_json::json!({
        "schema": 1,
        "product": "WrenXDR",
        "written_at": written_at,
        "agent": agent,
        "notice": {
            "text_id": "monitored-1",
            "contact_line": "Questions? Ask Dad.",
            "explain_url": "https://xdr.example.test/notice"
        },
        "panel": "live",
        "when_hidden": "notify_and_report",
        "admin_can": [{"id": "file.get", "text": "Fetch a named file from this computer"}],
        "recording": [
            {"id": "process", "text": "Programs that are started, with their command line", "state": "running"},
            {"id": "dns", "text": "Names of websites and services this computer looks up", "state": "running"}
        ],
        "last_contact": written_at,
        "network": {"cut_off": false}
    });
    value.to_string().into_bytes()
}

/// Writes `bytes` to `dir/STATUS_NAME` the way the agent does: a temporary file in the same
/// folder, then a rename over the name. The file gets `file_mode` and `owner_uid`. The folder is
/// created with `dir_mode` and `owner_uid` when it is missing, and left as it is otherwise.
#[cfg(unix)]
pub fn write_status(
    dir: &Path,
    bytes: &[u8],
    dir_mode: u32,
    file_mode: u32,
    owner_uid: u32,
) -> io::Result<()> {
    if !dir.exists() {
        fs::create_dir(dir)?;
        set_mode(dir, dir_mode)?;
        chown(dir, owner_uid)?;
    }
    let tmp = dir.join(format!(".{STATUS_NAME}.testwriter.tmp"));
    let mut file = fs::File::create(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    set_mode(&tmp, file_mode)?;
    chown(&tmp, owner_uid)?;
    fs::rename(&tmp, dir.join(STATUS_NAME))
}

/// Sets the Unix permission bits of `path`.
#[cfg(unix)]
pub fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

/// Sets the owner of `path` (not following a link) to `uid`, keeping its group.
#[cfg(unix)]
pub fn chown(path: &Path, uid: u32) -> io::Result<()> {
    std::os::unix::fs::lchown(path, Some(uid), None)
}

/// Makes a symbolic link at `link` that points to `target`.
#[cfg(unix)]
pub fn symlink(target: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

/// Makes a hard link at `link` to the file `target`.
#[cfg(unix)]
pub fn hard_link(target: &Path, link: &Path) -> io::Result<()> {
    fs::hard_link(target, link)
}

/// Makes a named pipe (FIFO) at `path`, with the system's `mkfifo` command.
#[cfg(unix)]
pub fn fifo(path: &Path) -> io::Result<()> {
    run("mkfifo", &[path.as_os_str()])
}

/// Adds a POSIX access-list entry that gives user `uid` the permissions `perms` (for example
/// `rw`), with the system's `setfacl` command. An error when the command is not installed.
#[cfg(unix)]
pub fn grant_acl(path: &Path, uid: u32, perms: &str) -> io::Result<()> {
    let spec = format!("u:{uid}:{perms}");
    run("setfacl", &["-m".as_ref(), spec.as_ref(), path.as_os_str()])
}

/// Runs a system command and turns a failure into an error.
#[cfg(unix)]
fn run(program: &str, args: &[&std::ffi::OsStr]) -> io::Result<()> {
    let status = Command::new(program).args(args).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("{program} failed")))
    }
}

/// Makes a character device node at `path` with the major and minor numbers of `/dev/null`
/// (1 and 3), with the system's `mknod` command. Needs root.
#[cfg(unix)]
pub fn char_device(path: &Path) -> io::Result<()> {
    run(
        "mknod",
        &[path.as_os_str(), "c".as_ref(), "1".as_ref(), "3".as_ref()],
    )
}
