// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform tests of the presence file on Linux (design sections 4.2, 4.3 and 11.2). They run as a
//! normal user, in the container, with a runtime folder of the user's own. As root a write must be
//! refused, which the root-only test checks; the other tests print a skip line as root.

#![cfg(target_os = "linux")]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use common::{Scratch, finishes_within, is_root};
use wren_core::clock::UtcTime;
use wren_core::ifaces::{IconState, NoticeFiles, PresenceRead, ProcessId};
use wren_core::parts::notice::presence::{Content, content};
use wren_sys_linux::LinuxNoticeFiles;
use wren_testwriter as tw;

/// Skips the test when this process runs as root, with a line that says so.
macro_rules! user_only {
    () => {
        if is_root() {
            eprintln!("skipped: this test needs a normal user");
            return;
        }
    };
}

/// The presence file's name and the wren folder's name (contract section 5).
const PRESENCE: &str = "wren/xdr-presence.json";

/// The bytes of a presence file for process `me`, as the tray writes them (design section 4.2).
fn presence_bytes(me: ProcessId) -> Vec<u8> {
    let at = UtcTime::new(1_795_000_000, 0).expect("time");
    content(&Content {
        me,
        written_at: at,
        app_version: "0.0.0",
        icon: IconState::Shown,
        notified_at: None,
    })
    .expect("the presence content is made")
}

/// The runtime folder of a test, with mode 0700 as the agent's rule asks.
fn runtime(scratch: &Scratch) -> std::path::PathBuf {
    let dir = scratch.join("run");
    fs::create_dir(&dir).expect("mkdir runtime");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("mode");
    dir
}

fn files_for(runtime: &std::path::Path) -> LinuxNoticeFiles {
    LinuxNoticeFiles::new(
        "/nonexistent-status-folder".into(),
        Some(runtime.to_path_buf()),
    )
}

fn me() -> ProcessId {
    ProcessId {
        pid: 4312,
        start: 134_088_516_123_456_789,
    }
}

#[test]
fn write_then_read_gives_the_same_bytes_with_modes_0700_and_0600() {
    user_only!();
    let scratch = Scratch::new("roundtrip");
    let run = runtime(&scratch);
    let files = files_for(&run);
    let bytes = presence_bytes(me());
    files.write_presence(&bytes).expect("write");
    assert_eq!(files.read_presence(), PresenceRead::Bytes(bytes.clone()));
    let folder_mode = fs::metadata(run.join("wren"))
        .expect("folder")
        .permissions()
        .mode()
        & 0o777;
    let file_mode = fs::metadata(run.join(PRESENCE))
        .expect("file")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(folder_mode, 0o700);
    assert_eq!(file_mode, 0o600);
}

#[test]
fn symlink_in_place_of_the_presence_file_is_replaced_and_its_target_is_untouched() {
    user_only!();
    let scratch = Scratch::new("symlink-presence");
    let run = runtime(&scratch);
    fs::create_dir(run.join("wren")).expect("mkdir");
    fs::set_permissions(run.join("wren"), fs::Permissions::from_mode(0o700)).expect("mode");
    let target = scratch.join("victim.txt");
    fs::write(&target, b"keep me").expect("target");
    tw::symlink(&target, &run.join(PRESENCE)).expect("symlink");
    let files = files_for(&run);
    let bytes = presence_bytes(me());
    files
        .write_presence(&bytes)
        .expect("write replaces the link");
    assert_eq!(fs::read(&target).expect("target"), b"keep me");
    let meta = fs::symlink_metadata(run.join(PRESENCE)).expect("meta");
    assert!(
        meta.file_type().is_file(),
        "the presence name is now a plain file"
    );
    assert_eq!(files.read_presence(), PresenceRead::Bytes(bytes));
}

#[test]
fn symlink_in_place_of_the_wren_folder_refuses_the_write_and_writes_nothing_outside() {
    user_only!();
    let scratch = Scratch::new("symlink-folder");
    let run = runtime(&scratch);
    let elsewhere = scratch.join("elsewhere");
    fs::create_dir(&elsewhere).expect("mkdir");
    fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o700)).expect("mode");
    tw::symlink(&elsewhere, &run.join("wren")).expect("symlink");
    let files = files_for(&run);
    assert!(files.write_presence(&presence_bytes(me())).is_err());
    assert!(
        !elsewhere.join("xdr-presence.json").exists(),
        "nothing is written through the link"
    );
}

#[test]
fn wren_folder_with_group_or_world_bits_is_refused() {
    user_only!();
    let scratch = Scratch::new("folder-bits");
    let run = runtime(&scratch);
    fs::create_dir(run.join("wren")).expect("mkdir");
    fs::set_permissions(run.join("wren"), fs::Permissions::from_mode(0o770)).expect("mode");
    let files = files_for(&run);
    assert!(files.can_write_presence().is_err());
    assert!(files.write_presence(&presence_bytes(me())).is_err());
    assert_eq!(
        files.read_presence(),
        PresenceRead::Unusable("presence-folder")
    );
}

#[test]
fn runtime_folder_that_is_not_mode_0700_is_refused() {
    user_only!();
    let scratch = Scratch::new("runtime-mode");
    let run = runtime(&scratch);
    fs::set_permissions(&run, fs::Permissions::from_mode(0o755)).expect("mode");
    let files = files_for(&run);
    assert_eq!(files.can_write_presence(), Err("runtime-folder-mode"));
    assert!(files.write_presence(&presence_bytes(me())).is_err());
    assert!(!run.join(PRESENCE).exists());
}

#[test]
fn unset_runtime_folder_writes_nothing_and_reads_unusable() {
    user_only!();
    let files = LinuxNoticeFiles::new("/nonexistent-status-folder".into(), None);
    assert!(files.can_write_presence().is_err());
    assert!(files.write_presence(b"{}").is_err());
    assert_eq!(
        files.read_presence(),
        PresenceRead::Unusable("runtime-folder")
    );
}

#[test]
fn missing_presence_file_reads_as_no_file() {
    user_only!();
    let scratch = Scratch::new("no-file");
    let run = runtime(&scratch);
    assert_eq!(files_for(&run).read_presence(), PresenceRead::NoFile);
}

#[test]
fn fifo_in_place_of_the_presence_file_reads_unusable_without_hanging() {
    user_only!();
    let scratch = Scratch::new("fifo-presence");
    let run = runtime(&scratch);
    fs::create_dir(run.join("wren")).expect("mkdir");
    fs::set_permissions(run.join("wren"), fs::Permissions::from_mode(0o700)).expect("mode");
    tw::fifo(&run.join(PRESENCE)).expect("mkfifo");
    let files = files_for(&run);
    let result = finishes_within(Duration::from_secs(10), move || files.read_presence());
    assert_eq!(result, PresenceRead::Unusable("presence-file"));
}

#[test]
fn symlink_in_place_of_the_presence_file_reads_unusable() {
    user_only!();
    let scratch = Scratch::new("symlink-read");
    let run = runtime(&scratch);
    fs::create_dir(run.join("wren")).expect("mkdir");
    fs::set_permissions(run.join("wren"), fs::Permissions::from_mode(0o700)).expect("mode");
    let target = scratch.join("t.json");
    fs::write(&target, presence_bytes(me())).expect("target");
    tw::symlink(&target, &run.join(PRESENCE)).expect("symlink");
    assert_eq!(
        files_for(&run).read_presence(),
        PresenceRead::Unusable("presence-open")
    );
}

#[test]
fn presence_file_over_the_read_cap_is_read_one_byte_past_it() {
    user_only!();
    let scratch = Scratch::new("big-presence");
    let run = runtime(&scratch);
    fs::create_dir(run.join("wren")).expect("mkdir");
    fs::set_permissions(run.join("wren"), fs::Permissions::from_mode(0o700)).expect("mode");
    fs::write(run.join(PRESENCE), vec![b' '; 5_000]).expect("write");
    match files_for(&run).read_presence() {
        PresenceRead::Bytes(bytes) => {
            assert_eq!(bytes.len(), 1_025, "the reader stops one byte past the cap")
        }
        other => panic!("expected bytes, got {other:?}"),
    }
}

#[test]
fn delete_removes_only_our_own_file() {
    user_only!();
    let scratch = Scratch::new("delete");
    let run = runtime(&scratch);
    let files = files_for(&run);
    let other = ProcessId { pid: 999, start: 5 };
    files.write_presence(&presence_bytes(other)).expect("write");
    files.delete_own_presence(me()).expect("no error");
    assert!(run.join(PRESENCE).exists(), "another process's file stays");
    files.write_presence(&presence_bytes(me())).expect("write");
    files.delete_own_presence(me()).expect("delete");
    assert!(!run.join(PRESENCE).exists(), "our own file is deleted");
}

#[test]
fn root_writes_nothing_and_is_refused() {
    if !is_root() {
        eprintln!("skipped: this test needs root");
        return;
    }
    let scratch = Scratch::new("root-refused");
    let run = scratch.join("run");
    fs::create_dir(&run).expect("mkdir");
    fs::set_permissions(&run, fs::Permissions::from_mode(0o700)).expect("mode");
    let files = files_for(&run);
    assert_eq!(files.can_write_presence(), Err("root"));
    assert!(files.write_presence(&presence_bytes(me())).is_err());
    assert!(
        !run.join(PRESENCE).exists() && !run.join("wren").exists(),
        "nothing is created as root"
    );
}

#[test]
fn root_reads_a_presence_file_of_a_normal_user_as_unusable() {
    if !is_root() {
        eprintln!("skipped: this test needs root");
        return;
    }
    let scratch = Scratch::new("root-read");
    let run = scratch.join("run");
    fs::create_dir(&run).expect("mkdir");
    fs::set_permissions(&run, fs::Permissions::from_mode(0o700)).expect("mode");
    // The folder is root's and the file is a normal user's: the file is what fails.
    fs::create_dir(run.join("wren")).expect("mkdir");
    fs::set_permissions(run.join("wren"), fs::Permissions::from_mode(0o700)).expect("mode");
    fs::write(run.join(PRESENCE), presence_bytes(me())).expect("write");
    tw::chown(&run.join(PRESENCE), 1000).expect("chown file");
    assert_eq!(
        files_for(&run).read_presence(),
        PresenceRead::Unusable("presence-file")
    );
}

#[test]
fn a_temporary_file_left_by_an_earlier_run_does_not_stop_the_write() {
    user_only!();
    // A crash can leave `xdr-presence.json.<pid>.tmp` behind, and the pid can come round again. The
    // tray's own folder is its own, so it removes the name and makes the file again. A link of that
    // name is removed itself and its target is left alone.
    let scratch = Scratch::new("stale-tmp");
    let run = runtime(&scratch);
    let files = files_for(&run);
    let bytes = presence_bytes(me());
    files.write_presence(&bytes).expect("first write");
    let tmp = run.join(format!("wren/xdr-presence.json.{}.tmp", std::process::id()));
    fs::write(&tmp, b"left over").expect("stale file");
    files
        .write_presence(&bytes)
        .expect("write after a stale temporary file");
    assert!(!tmp.exists(), "the temporary name is gone after the rename");
    assert_eq!(files.read_presence(), PresenceRead::Bytes(bytes.clone()));

    let target = scratch.join("victim.txt");
    fs::write(&target, b"keep me").expect("target");
    tw::symlink(&target, &tmp).expect("planted link");
    files
        .write_presence(&bytes)
        .expect("write after a planted link");
    assert_eq!(fs::read(&target).expect("target"), b"keep me");
    assert_eq!(files.read_presence(), PresenceRead::Bytes(bytes));
}

#[test]
fn runtime_folder_with_a_set_id_or_sticky_bit_is_not_mode_0700_and_is_refused() {
    user_only!();
    // Design 4.2 asks for mode 0700. A folder with the set-user, set-group or sticky bit has the
    // same permission bits and another mode.
    for mode in [0o1700, 0o2700, 0o4700, 0o7700] {
        let scratch = Scratch::new("runtime-special-bits");
        let run = runtime(&scratch);
        fs::set_permissions(&run, fs::Permissions::from_mode(mode)).expect("mode");
        let files = files_for(&run);
        assert_eq!(
            files.can_write_presence(),
            Err("runtime-folder-mode"),
            "mode {mode:o}"
        );
        assert!(files.write_presence(&presence_bytes(me())).is_err());
        assert!(!run.join("wren").exists(), "nothing is made, mode {mode:o}");
    }
}

#[test]
fn links_swapped_in_during_writes_never_lead_a_write_outside_the_folder() {
    user_only!();
    // Another program of the same user swaps the `wren` folder for a link to a folder elsewhere,
    // and plants links to a file elsewhere at the presence name and at the temporary name, while
    // the tray writes, reads and deletes. A write may fail. Nothing may ever be made in the
    // folder elsewhere, and the file elsewhere may never change (design 4.2: no link is followed).
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let scratch = Scratch::new("write-race");
    let run = runtime(&scratch);
    let victim_dir = scratch.join("victim-dir");
    fs::create_dir(&victim_dir).expect("mkdir");
    fs::set_permissions(&victim_dir, fs::Permissions::from_mode(0o700)).expect("mode");
    let victim_file = scratch.join("victim.txt");
    fs::write(&victim_file, b"keep me").expect("victim file");
    let parked = scratch.join("parked-wren");
    let files = files_for(&run);
    let bytes = presence_bytes(me());
    files.write_presence(&bytes).expect("first write");

    let stop = Arc::new(AtomicBool::new(false));
    let swapper = {
        let (stop, run) = (Arc::clone(&stop), run.clone());
        let (victim_dir, victim_file) = (victim_dir.clone(), victim_file.clone());
        std::thread::spawn(move || {
            let wren = run.join("wren");
            let link = run.join("link");
            let tmp = format!("xdr-presence.json.{}.tmp", std::process::id());
            while !stop.load(Ordering::Relaxed) {
                // The folder's name becomes a link to the folder elsewhere, then the folder again.
                let _ = fs::remove_file(&link);
                let _ = tw::symlink(&victim_dir, &link);
                let _ = fs::rename(&wren, &parked);
                let _ = fs::rename(&link, &wren);
                std::thread::yield_now();
                let _ = fs::remove_file(&wren);
                let _ = fs::rename(&parked, &wren);
                // Links to the file elsewhere, at the two names the write uses.
                let _ = fs::remove_file(wren.join("xdr-presence.json"));
                let _ = tw::symlink(&victim_file, &wren.join("xdr-presence.json"));
                let _ = tw::symlink(&victim_file, &wren.join(&tmp));
            }
        })
    };
    let started = std::time::Instant::now();
    let mut written = 0_u32;
    while started.elapsed() < Duration::from_secs(2) {
        if files.write_presence(&bytes).is_ok() {
            written += 1;
        }
        let _ = files.read_presence();
        let _ = files.delete_own_presence(me());
    }
    stop.store(true, Ordering::Relaxed);
    swapper.join().expect("the swapper ends");

    assert!(written > 0, "some writes went through between the swaps");
    assert_eq!(
        fs::read_dir(&victim_dir).expect("list").count(),
        0,
        "nothing was made through the link to the folder elsewhere"
    );
    assert_eq!(fs::read(&victim_file).expect("victim file"), b"keep me");
}
