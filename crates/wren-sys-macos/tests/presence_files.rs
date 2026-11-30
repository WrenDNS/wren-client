// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform tests of the presence file on macOS (design sections 4.2, 4.3 and 11.2). They run as a
//! normal user, in a home folder of the test's own with `Library/Application Support` in it. As root
//! a write must be refused, which the root-only test checks; the other tests print a skip line as
//! root.

#![cfg(target_os = "macos")]

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::{Immutable, Scratch, chmod_acl, finishes_within, is_root, set_uchg};
use wren_core::clock::UtcTime;
use wren_core::ifaces::{IconState, NoticeFiles, PresenceRead, ProcessId};
use wren_core::parts::notice::presence::{Content, content};
use wren_sys_macos::MacosNoticeFiles;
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

/// The presence file's path inside a home folder (contract section 5).
const PRESENCE: &str = "Library/Application Support/Wren/xdr-presence.json";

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

/// Sets the Unix mode bits of `path`, and fails the test if the system refuses.
fn set_mode(path: &Path, bits: u32) {
    tw::set_mode(path, bits).expect("mode");
}

/// A home folder of a test with `Library/Application Support` in it, as the system has them.
fn home(scratch: &Scratch) -> PathBuf {
    let home = scratch.join("home");
    let support = home.join("Library/Application Support");
    fs::create_dir_all(&support).expect("mkdir support");
    tw::set_mode(&home, 0o700).expect("mode");
    tw::set_mode(&support, 0o700).expect("mode");
    home
}

/// The `Wren` folder of a home folder, made with mode 0700 as the tray makes it.
fn wren_folder(home: &Path) -> PathBuf {
    let folder = home.join("Library/Application Support/Wren");
    fs::create_dir(&folder).expect("mkdir Wren");
    tw::set_mode(&folder, 0o700).expect("mode");
    folder
}

fn files_for(home: &Path) -> MacosNoticeFiles {
    MacosNoticeFiles::new(
        "/nonexistent-status-folder".into(),
        Some(home.to_path_buf()),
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
    let home = home(&scratch);
    let files = files_for(&home);
    let bytes = presence_bytes(me());
    files.write_presence(&bytes).expect("write");
    assert_eq!(files.read_presence(), PresenceRead::Bytes(bytes.clone()));
    let folder_mode = fs::metadata(home.join("Library/Application Support/Wren"))
        .expect("folder")
        .permissions();
    let file_mode = fs::metadata(home.join(PRESENCE))
        .expect("file")
        .permissions();
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(folder_mode.mode() & 0o777, 0o700);
    assert_eq!(file_mode.mode() & 0o777, 0o600);
}

#[test]
fn symlink_in_place_of_the_presence_file_is_replaced_and_its_target_is_untouched() {
    user_only!();
    let scratch = Scratch::new("symlink-presence");
    let home = home(&scratch);
    wren_folder(&home);
    let target = scratch.join("victim.txt");
    fs::write(&target, b"keep me").expect("target");
    tw::symlink(&target, &home.join(PRESENCE)).expect("symlink");
    let files = files_for(&home);
    let bytes = presence_bytes(me());
    files
        .write_presence(&bytes)
        .expect("write replaces the link");
    assert_eq!(fs::read(&target).expect("target"), b"keep me");
    let meta = fs::symlink_metadata(home.join(PRESENCE)).expect("meta");
    assert!(
        meta.file_type().is_file(),
        "the presence name is now a plain file"
    );
    assert_eq!(files.read_presence(), PresenceRead::Bytes(bytes));
}

#[test]
fn a_folder_in_place_of_the_presence_file_fails_the_write_and_leaves_no_temporary_file() {
    user_only!();
    let scratch = Scratch::new("dir-presence");
    let home = home(&scratch);
    let wren = wren_folder(&home);
    fs::create_dir(wren.join("xdr-presence.json")).expect("a folder of that name");
    let files = files_for(&home);
    assert_eq!(
        files.write_presence(&presence_bytes(me())),
        Err("presence-rename")
    );
    let names: Vec<_> = fs::read_dir(&wren)
        .expect("read the folder")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert_eq!(names, vec![std::ffi::OsString::from("xdr-presence.json")]);
    assert_eq!(
        files.read_presence(),
        PresenceRead::Unusable("presence-file")
    );
    // Nothing is deleted that is not our file, and nothing hangs or fails.
    assert_eq!(files.delete_own_presence(me()), Ok(()));
    assert!(wren.join("xdr-presence.json").is_dir());
}

#[test]
fn a_fifo_in_place_of_the_presence_file_is_replaced_by_the_write() {
    user_only!();
    let scratch = Scratch::new("fifo-presence-write");
    let home = home(&scratch);
    let wren = wren_folder(&home);
    tw::fifo(&wren.join("xdr-presence.json")).expect("mkfifo");
    let files = files_for(&home);
    let bytes = presence_bytes(me());
    let written = finishes_within(Duration::from_secs(10), {
        let files = files.clone();
        let bytes = bytes.clone();
        move || files.write_presence(&bytes)
    });
    assert_eq!(written, Ok(()));
    assert_eq!(files.read_presence(), PresenceRead::Bytes(bytes));
}

#[test]
fn a_fifo_in_place_of_any_folder_of_the_path_does_not_block_a_read_or_a_write() {
    user_only!();
    // Each folder of the path in turn is a FIFO: an open that waits for a writer would hang.
    for level in [
        "Library",
        "Library/Application Support",
        "Library/Application Support/Wren",
    ] {
        let scratch = Scratch::new("fifo-folder");
        let home = home(&scratch);
        let folder = home.join(level);
        fs::create_dir_all(&folder).expect("the folder exists");
        fs::remove_dir_all(&folder).expect("remove the folder");
        tw::fifo(&folder).expect("mkfifo");
        let files = files_for(&home);
        let bytes = presence_bytes(me());
        let (read, written, can) = finishes_within(Duration::from_secs(10), move || {
            (
                files.read_presence(),
                files.write_presence(&bytes),
                files.can_write_presence(),
            )
        });
        assert!(
            matches!(read, PresenceRead::Unusable(_)),
            "{level}: {read:?}"
        );
        assert!(written.is_err(), "{level}");
        assert!(can.is_err(), "{level}");
    }
}

#[test]
fn symlink_in_place_of_the_wren_folder_refuses_the_write_and_writes_nothing_outside() {
    user_only!();
    let scratch = Scratch::new("symlink-folder");
    let home = home(&scratch);
    let elsewhere = scratch.join("elsewhere");
    fs::create_dir(&elsewhere).expect("mkdir");
    set_mode(&elsewhere, 0o700);
    tw::symlink(&elsewhere, &home.join("Library/Application Support/Wren")).expect("symlink");
    let files = files_for(&home);
    assert!(files.write_presence(&presence_bytes(me())).is_err());
    assert!(
        !elsewhere.join("xdr-presence.json").exists(),
        "nothing is written through the link"
    );
    assert_eq!(
        files.read_presence(),
        PresenceRead::Unusable("presence-folder")
    );
}

#[test]
fn a_link_as_application_support_refuses_the_write_and_writes_nothing_outside() {
    user_only!();
    let scratch = Scratch::new("symlink-support");
    let home = home(&scratch);
    let elsewhere = scratch.join("elsewhere-support");
    fs::create_dir(&elsewhere).expect("mkdir");
    set_mode(&elsewhere, 0o700);
    fs::remove_dir(home.join("Library/Application Support")).expect("remove the folder");
    tw::symlink(&elsewhere, &home.join("Library/Application Support")).expect("symlink");
    let files = files_for(&home);
    assert!(files.write_presence(&presence_bytes(me())).is_err());
    assert!(
        !elsewhere.join("Wren").exists(),
        "no folder is made through the link"
    );
}

#[test]
fn wren_folder_with_group_or_world_bits_is_refused() {
    user_only!();
    let scratch = Scratch::new("folder-bits");
    let home = home(&scratch);
    let folder = home.join("Library/Application Support/Wren");
    fs::create_dir(&folder).expect("mkdir");
    set_mode(&folder, 0o770);
    let files = files_for(&home);
    assert!(files.can_write_presence().is_err());
    assert!(files.write_presence(&presence_bytes(me())).is_err());
    assert_eq!(
        files.read_presence(),
        PresenceRead::Unusable("presence-folder")
    );
}

#[test]
fn wren_folder_with_an_access_list_that_lets_everyone_write_is_refused() {
    user_only!();
    let scratch = Scratch::new("folder-acl");
    let home = home(&scratch);
    let folder = wren_folder(&home);
    chmod_acl(&folder, "everyone allow write");
    let files = files_for(&home);
    assert_eq!(files.can_write_presence(), Err("presence-folder-owner"));
    assert!(files.write_presence(&presence_bytes(me())).is_err());
    assert!(!folder.join("xdr-presence.json").exists());
    assert_eq!(
        files.read_presence(),
        PresenceRead::Unusable("presence-folder")
    );
}

#[test]
fn a_home_folder_the_database_does_not_give_refuses_and_reads_unusable() {
    user_only!();
    let files = MacosNoticeFiles::new("/nonexistent-status-folder".into(), None);
    assert_eq!(files.can_write_presence(), Err("home-folder"));
    assert!(files.write_presence(b"{}").is_err());
    assert_eq!(files.read_presence(), PresenceRead::Unusable("home-folder"));
}

#[test]
fn a_missing_application_support_folder_is_refused_for_a_write_and_no_file_to_read() {
    user_only!();
    let scratch = Scratch::new("no-support");
    let home = scratch.join("home");
    fs::create_dir(&home).expect("mkdir home");
    set_mode(&home, 0o700);
    let files = files_for(&home);
    assert_eq!(files.can_write_presence(), Err("presence-folder"));
    assert_eq!(files.read_presence(), PresenceRead::NoFile);
}

#[test]
fn missing_presence_file_reads_as_no_file() {
    user_only!();
    let scratch = Scratch::new("no-file");
    let home = home(&scratch);
    assert_eq!(files_for(&home).read_presence(), PresenceRead::NoFile);
}

#[test]
fn fifo_in_place_of_the_presence_file_reads_unusable_without_hanging() {
    user_only!();
    let scratch = Scratch::new("fifo-presence");
    let home = home(&scratch);
    wren_folder(&home);
    tw::fifo(&home.join(PRESENCE)).expect("mkfifo");
    let files = files_for(&home);
    let result = finishes_within(Duration::from_secs(10), move || files.read_presence());
    assert_eq!(result, PresenceRead::Unusable("presence-file"));
}

#[test]
fn symlink_in_place_of_the_presence_file_reads_unusable() {
    user_only!();
    let scratch = Scratch::new("symlink-read");
    let home = home(&scratch);
    wren_folder(&home);
    let target = scratch.join("t.json");
    fs::write(&target, presence_bytes(me())).expect("target");
    tw::symlink(&target, &home.join(PRESENCE)).expect("symlink");
    assert_eq!(
        files_for(&home).read_presence(),
        PresenceRead::Unusable("presence-open")
    );
}

#[test]
fn a_presence_file_with_a_second_hard_link_reads_unusable() {
    user_only!();
    let scratch = Scratch::new("hardlink-presence");
    let home = home(&scratch);
    let wren = wren_folder(&home);
    let files = files_for(&home);
    files.write_presence(&presence_bytes(me())).expect("write");
    tw::hard_link(&wren.join("xdr-presence.json"), &wren.join("other-name")).expect("link");
    assert_eq!(
        files.read_presence(),
        PresenceRead::Unusable("presence-file")
    );
}

#[test]
fn a_presence_file_that_root_owns_reads_unusable() {
    user_only!();
    if !common::can_sudo() {
        eprintln!("skipped: this test needs `sudo -n`");
        return;
    }
    let scratch = Scratch::new("root-owned-presence");
    let home = home(&scratch);
    let wren = wren_folder(&home);
    let files = files_for(&home);
    files.write_presence(&presence_bytes(me())).expect("write");
    let file = wren.join("xdr-presence.json");
    // The folder is the user's, so the user can still remove or replace the file after this.
    common::make_root_owned(&file, "0644");
    assert_eq!(
        files.read_presence(),
        PresenceRead::Unusable("presence-file")
    );
    // A write replaces it with the user's own file.
    let bytes = presence_bytes(me());
    files.write_presence(&bytes).expect("write replaces it");
    assert_eq!(files.read_presence(), PresenceRead::Bytes(bytes));
}

#[test]
fn presence_file_over_the_read_cap_is_read_one_byte_past_it() {
    user_only!();
    let scratch = Scratch::new("big-presence");
    let home = home(&scratch);
    wren_folder(&home);
    fs::write(home.join(PRESENCE), vec![b' '; 5_000]).expect("write");
    match files_for(&home).read_presence() {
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
    let home = home(&scratch);
    let files = files_for(&home);
    let other = ProcessId { pid: 999, start: 5 };
    files.write_presence(&presence_bytes(other)).expect("write");
    files.delete_own_presence(me()).expect("no error");
    assert!(home.join(PRESENCE).exists(), "another process's file stays");
    files.write_presence(&presence_bytes(me())).expect("write");
    files.delete_own_presence(me()).expect("delete");
    assert!(!home.join(PRESENCE).exists(), "our own file is deleted");
}

#[test]
fn an_immutable_presence_file_is_not_replaced_and_no_temporary_file_is_left() {
    user_only!();
    // The owner may set the user-immutable flag on its own file. The rename over it is then refused:
    // the old file stays, the temporary file is removed, and the write reports the failure.
    let scratch = Scratch::new("uchg-presence");
    let home = home(&scratch);
    let folder = wren_folder(&home);
    let files = files_for(&home);
    let before = presence_bytes(me());
    files.write_presence(&before).expect("first write");
    let file = home.join(PRESENCE);
    set_uchg(&file, true);
    let _clear = Immutable(vec![file.clone()]);

    let other = presence_bytes(ProcessId { pid: 999, start: 5 });
    assert!(
        files.write_presence(&other).is_err(),
        "the rename is refused"
    );
    assert_eq!(files.read_presence(), PresenceRead::Bytes(before));
    let leftovers: Vec<_> = fs::read_dir(&folder)
        .expect("list")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name())
        .filter(|name| name.to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "no temporary file is left: {leftovers:?}"
    );
}

#[test]
fn an_immutable_presence_file_is_not_deleted_and_the_delete_reports_it() {
    user_only!();
    let scratch = Scratch::new("uchg-delete");
    let home = home(&scratch);
    wren_folder(&home);
    let files = files_for(&home);
    files.write_presence(&presence_bytes(me())).expect("write");
    let file = home.join(PRESENCE);
    set_uchg(&file, true);
    let _clear = Immutable(vec![file.clone()]);
    assert_eq!(files.delete_own_presence(me()), Err("presence-delete"));
    assert!(file.exists(), "the immutable file stays");
}

#[test]
fn root_writes_nothing_and_is_refused() {
    if !is_root() {
        eprintln!("skipped: this test needs root");
        return;
    }
    let scratch = Scratch::new("root-refused");
    let home = scratch.join("home");
    fs::create_dir_all(home.join("Library/Application Support")).expect("mkdir");
    set_mode(&home, 0o700);
    let files = files_for(&home);
    assert_eq!(files.can_write_presence(), Err("root"));
    assert!(files.write_presence(&presence_bytes(me())).is_err());
    assert!(
        !home.join(PRESENCE).exists() && !home.join("Library/Application Support/Wren").exists(),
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
    let home = scratch.join("home");
    fs::create_dir_all(home.join("Library/Application Support")).expect("mkdir");
    set_mode(&home, 0o700);
    // The folder is root's and the file is a normal user's: the file is what fails.
    let folder = home.join("Library/Application Support/Wren");
    fs::create_dir(&folder).expect("mkdir");
    set_mode(&folder, 0o700);
    fs::write(home.join(PRESENCE), presence_bytes(me())).expect("write");
    tw::chown(&home.join(PRESENCE), common::USER_UID).expect("chown file");
    assert_eq!(
        files_for(&home).read_presence(),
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
    let home = home(&scratch);
    let folder = wren_folder(&home);
    let files = files_for(&home);
    let bytes = presence_bytes(me());
    files.write_presence(&bytes).expect("first write");
    let tmp = folder.join(format!("xdr-presence.json.{}.tmp", std::process::id()));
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
fn links_swapped_in_during_writes_never_lead_a_write_outside_the_folder() {
    user_only!();
    // Another program of the same user swaps the `Wren` folder for a link to a folder elsewhere, and
    // plants links to a file elsewhere at the presence name and at the temporary name, while the tray
    // writes, reads and deletes. A write may fail. Nothing may ever be made in the folder elsewhere,
    // and the file elsewhere may never change (design 4.2: no link is followed).
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let scratch = Scratch::new("write-race");
    let home = home(&scratch);
    let support = home.join("Library/Application Support");
    let wren = wren_folder(&home);
    let victim_dir = scratch.join("victim-dir");
    fs::create_dir(&victim_dir).expect("mkdir");
    set_mode(&victim_dir, 0o700);
    let victim_file = scratch.join("victim.txt");
    fs::write(&victim_file, b"keep me").expect("victim file");
    let parked = support.join("parked-wren");
    let files = files_for(&home);
    let bytes = presence_bytes(me());
    files.write_presence(&bytes).expect("first write");

    let stop = Arc::new(AtomicBool::new(false));
    let swapper = {
        let (stop, support, wren) = (Arc::clone(&stop), support.clone(), wren.clone());
        let (victim_dir, victim_file, parked) =
            (victim_dir.clone(), victim_file.clone(), parked.clone());
        std::thread::spawn(move || {
            let link = support.join("link");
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
