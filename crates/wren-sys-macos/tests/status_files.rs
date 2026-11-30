// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform tests of the status file on macOS (design sections 4.1 and 11.2). They make real files
//! with the test writer and read them through `MacosNoticeFiles`. They need root: the owner checks
//! compare with uid 0, and a normal user cannot make root-owned files. As a normal user every test
//! prints a skip line and passes, except the test that needs none.

#![cfg(target_os = "macos")]

mod common;

use std::fs;
use std::io::Write;
use std::time::Duration;

use common::{
    Immutable, NOW_TEXT, Scratch, USER_UID, chmod_acl, finishes_within, is_root, now, outcome,
    set_uchg,
};
use wren_core::ifaces::NoticeFiles;
use wren_core::status::{Handed, Open, Outcome, Reason, check};
use wren_sys_macos::MacosNoticeFiles;
use wren_testwriter as tw;

/// Skips the test when this process is not root, with a line that says so.
macro_rules! root_only {
    () => {
        if !is_root() {
            eprintln!("skipped: this test needs root");
            return;
        }
    };
}

/// A folder the status file is read from, holding the file `bytes`, as root's agent makes it.
fn agent_dir(
    scratch: &Scratch,
    bytes: &[u8],
    dir_mode: u32,
    file_mode: u32,
    uid: u32,
) -> MacosNoticeFiles {
    let dir = scratch.join("public");
    tw::write_status(&dir, bytes, dir_mode, file_mode, uid)
        .expect("the test writer makes the file");
    MacosNoticeFiles::new(dir, None)
}

fn good_bytes() -> Vec<u8> {
    tw::status_json(NOW_TEXT, "running")
}

#[test]
fn good_status_from_a_root_owned_closed_file_passes() {
    root_only!();
    let scratch = Scratch::new("good");
    let files = agent_dir(&scratch, &good_bytes(), 0o755, 0o644, 0);
    assert!(matches!(outcome(&files), Outcome::Good(_)));
}

#[test]
fn folder_owned_by_a_normal_user_is_untrusted() {
    root_only!();
    let scratch = Scratch::new("folder-owner");
    let files = agent_dir(&scratch, &good_bytes(), 0o755, 0o644, USER_UID);
    assert_eq!(outcome(&files), Outcome::Untrusted(Reason::Owner));
}

#[test]
fn file_owned_by_a_normal_user_is_untrusted() {
    root_only!();
    let scratch = Scratch::new("file-owner");
    let files = agent_dir(&scratch, &good_bytes(), 0o755, 0o644, 0);
    // Only the file's owner changes: the folder stays root's, so the file is what fails.
    tw::chown(&scratch.join("public/notice.json"), USER_UID).expect("chown");
    assert_eq!(outcome(&files), Outcome::Untrusted(Reason::Owner));
}

#[test]
fn file_with_group_write_is_untrusted() {
    root_only!();
    let scratch = Scratch::new("file-0664");
    let files = agent_dir(&scratch, &good_bytes(), 0o755, 0o664, 0);
    assert_eq!(outcome(&files), Outcome::Untrusted(Reason::Owner));
}

#[test]
fn file_with_world_write_is_untrusted() {
    root_only!();
    let scratch = Scratch::new("file-0646");
    let files = agent_dir(&scratch, &good_bytes(), 0o755, 0o646, 0);
    assert_eq!(outcome(&files), Outcome::Untrusted(Reason::Owner));
}

#[test]
fn folder_with_group_write_is_untrusted() {
    root_only!();
    let scratch = Scratch::new("dir-0775");
    let files = agent_dir(&scratch, &good_bytes(), 0o775, 0o644, 0);
    assert_eq!(outcome(&files), Outcome::Untrusted(Reason::Owner));
}

#[test]
fn folder_with_world_write_is_untrusted() {
    root_only!();
    let scratch = Scratch::new("dir-0757");
    let files = agent_dir(&scratch, &good_bytes(), 0o757, 0o644, 0);
    assert_eq!(outcome(&files), Outcome::Untrusted(Reason::Owner));
}

#[test]
fn an_access_list_entry_that_gives_everyone_write_on_the_file_is_untrusted() {
    root_only!();
    let scratch = Scratch::new("acl-file");
    let files = agent_dir(&scratch, &good_bytes(), 0o755, 0o644, 0);
    chmod_acl(&scratch.join("public/notice.json"), "everyone allow write");
    // The mode is 0644: only the access list shows the write.
    assert_eq!(outcome(&files), Outcome::Untrusted(Reason::Owner));
}

#[test]
fn an_access_list_entry_that_gives_everyone_append_on_the_folder_is_untrusted() {
    root_only!();
    let scratch = Scratch::new("acl-folder");
    let files = agent_dir(&scratch, &good_bytes(), 0o755, 0o644, 0);
    chmod_acl(&scratch.join("public"), "everyone allow add_subdirectory");
    assert_eq!(outcome(&files), Outcome::Untrusted(Reason::Owner));
}

#[test]
fn an_access_list_entry_that_gives_everyone_only_read_is_not_a_break() {
    root_only!();
    let scratch = Scratch::new("acl-read");
    let files = agent_dir(&scratch, &good_bytes(), 0o755, 0o644, 0);
    chmod_acl(&scratch.join("public/notice.json"), "everyone allow read");
    chmod_acl(&scratch.join("public"), "everyone allow list");
    assert!(matches!(outcome(&files), Outcome::Good(_)));
}

#[test]
fn an_access_list_entry_for_root_and_a_deny_entry_are_not_breaks() {
    root_only!();
    let scratch = Scratch::new("acl-root-deny");
    let files = agent_dir(&scratch, &good_bytes(), 0o755, 0o644, 0);
    chmod_acl(&scratch.join("public/notice.json"), "root allow write");
    chmod_acl(&scratch.join("public"), "everyone deny write");
    assert!(matches!(outcome(&files), Outcome::Good(_)));
}

#[test]
fn a_file_with_the_immutable_flag_is_read_as_any_other() {
    root_only!();
    // The flag stops a change, not a read: the owner, the mode and the access list are the checks.
    let scratch = Scratch::new("uchg");
    let files = agent_dir(&scratch, &good_bytes(), 0o755, 0o644, 0);
    let file = scratch.join("public/notice.json");
    set_uchg(&file, true);
    let _clear = Immutable(vec![file]);
    assert!(matches!(outcome(&files), Outcome::Good(_)));
}

#[test]
fn symlink_in_place_of_the_file_is_untrusted_and_not_followed() {
    root_only!();
    let scratch = Scratch::new("symlink-file");
    let files = agent_dir(&scratch, &good_bytes(), 0o755, 0o644, 0);
    let target = scratch.join("elsewhere.json");
    fs::write(&target, good_bytes()).expect("write the target");
    let link = scratch.join("public/notice.json");
    fs::remove_file(&link).expect("remove the agent's file");
    tw::symlink(&target, &link).expect("symlink");
    assert_eq!(outcome(&files), Outcome::Untrusted(Reason::File));
}

#[test]
fn a_dangling_symlink_in_place_of_the_file_is_untrusted_and_not_a_missing_file() {
    root_only!();
    let scratch = Scratch::new("dangling-file");
    let files = agent_dir(&scratch, &good_bytes(), 0o755, 0o644, 0);
    let link = scratch.join("public/notice.json");
    fs::remove_file(&link).expect("remove the agent's file");
    tw::symlink(&scratch.join("no-such-target"), &link).expect("symlink");
    assert_eq!(outcome(&files), Outcome::Untrusted(Reason::File));
}

#[test]
fn a_dangling_symlink_in_place_of_the_folder_is_untrusted_and_not_a_missing_folder() {
    root_only!();
    let scratch = Scratch::new("dangling-dir");
    tw::symlink(&scratch.join("no-such-target"), &scratch.join("public")).expect("symlink");
    let files = MacosNoticeFiles::new(scratch.join("public"), None);
    assert_eq!(outcome(&files), Outcome::Untrusted(Reason::Folder));
}

#[test]
fn symlink_in_place_of_the_folder_is_untrusted() {
    root_only!();
    let scratch = Scratch::new("symlink-dir");
    let real = scratch.join("real");
    fs::create_dir(&real).expect("mkdir");
    tw::set_mode(&real, 0o755).expect("mode");
    tw::write_status(&real, &good_bytes(), 0o755, 0o644, 0).expect("status in the real folder");
    tw::symlink(&real, &scratch.join("public")).expect("symlink");
    let files = MacosNoticeFiles::new(scratch.join("public"), None);
    assert_eq!(outcome(&files), Outcome::Untrusted(Reason::Folder));
}

#[test]
fn hard_link_to_the_file_reads_as_the_file_itself() {
    root_only!();
    let scratch = Scratch::new("hardlink");
    let files = agent_dir(&scratch, &good_bytes(), 0o755, 0o644, 0);
    let before = outcome(&files);
    assert!(matches!(before, Outcome::Good(_)), "got {before:?}");
    // A second link, made by root in another root folder. A hard link gives no write, so the
    // status file still reads as the file it is: the same answer as before the link.
    let elsewhere = scratch.join("elsewhere");
    fs::create_dir(&elsewhere).expect("mkdir");
    tw::set_mode(&elsewhere, 0o755).expect("mode");
    tw::chown(&elsewhere, 0).expect("chown");
    tw::hard_link(
        &scratch.join("public/notice.json"),
        &elsewhere.join("notice.json"),
    )
    .expect("hard link");
    {
        use std::os::unix::fs::MetadataExt;
        let links = fs::metadata(scratch.join("public/notice.json"))
            .expect("metadata")
            .nlink();
        assert_eq!(links, 2, "the test needs a file with two links");
    }
    assert_eq!(outcome(&files), before);
}

#[test]
fn fifo_in_place_of_the_file_is_untrusted_and_does_not_hang() {
    root_only!();
    let scratch = Scratch::new("fifo");
    let dir = scratch.join("public");
    fs::create_dir(&dir).expect("mkdir");
    tw::set_mode(&dir, 0o755).expect("mode");
    tw::chown(&dir, 0).expect("chown");
    tw::fifo(&dir.join("notice.json")).expect("mkfifo");
    let files = MacosNoticeFiles::new(dir, None);
    // Nothing writes to the FIFO. A blocking open or read would wait here forever.
    let result = finishes_within(Duration::from_secs(10), move || outcome(&files));
    assert_eq!(result, Outcome::Untrusted(Reason::File));
}

#[test]
fn file_over_the_size_limit_is_untrusted() {
    root_only!();
    let scratch = Scratch::new("oversize");
    let mut bytes = good_bytes();
    bytes.resize(8_193, b' ');
    let files = agent_dir(&scratch, &bytes, 0o755, 0o644, 0);
    assert_eq!(outcome(&files), Outcome::Untrusted(Reason::Size));
}

#[test]
fn file_at_the_size_limit_is_read() {
    root_only!();
    let scratch = Scratch::new("at-limit");
    let mut bytes = good_bytes();
    bytes.resize(8_192, b' ');
    let files = agent_dir(&scratch, &bytes, 0o755, 0o644, 0);
    assert!(matches!(outcome(&files), Outcome::Good(_)));
}

#[test]
fn missing_folder_and_missing_file_are_not_found() {
    root_only!();
    let scratch = Scratch::new("missing");
    let no_folder = MacosNoticeFiles::new(scratch.join("nope"), None);
    assert_eq!(outcome(&no_folder), Outcome::NotFound);
    fs::create_dir(scratch.join("empty")).expect("mkdir");
    tw::set_mode(&scratch.join("empty"), 0o755).expect("mode");
    let no_file = MacosNoticeFiles::new(scratch.join("empty"), None);
    assert_eq!(outcome(&no_file), Outcome::NotFound);
}

#[test]
fn file_replaced_by_rename_while_read_is_always_a_whole_file() {
    root_only!();
    let scratch = Scratch::new("churn-rename");
    let files = agent_dir(&scratch, &good_bytes(), 0o755, 0o644, 0);
    let dir = scratch.join("public");
    let writer_dir = dir.clone();
    let writer = std::thread::spawn(move || {
        let oversize = {
            let mut b = tw::status_json(NOW_TEXT, "running");
            b.resize(9_000, b' ');
            b
        };
        for round in 0..400 {
            let bytes = if round % 2 == 0 {
                tw::status_json(NOW_TEXT, "running")
            } else {
                oversize.clone()
            };
            tw::write_status(&writer_dir, &bytes, 0o755, 0o644, 0).expect("replace");
        }
    });
    let results: Vec<Outcome> = (0..400).map(|_| outcome(&files)).collect();
    // The writer is joined before any assertion, so a failed assertion cannot drop the folder
    // while the writer still writes into it.
    writer.join().expect("writer");
    for result in results {
        // A read gives a whole file: a good one, or an oversize one. A file replaced by a rename
        // after the open is still read whole, since the handle is the old file and the link count
        // is not checked (design 4.1 step 5). Any other answer would be a mix of two files.
        assert!(
            matches!(
                result,
                Outcome::Good(_)
                    | Outcome::Untrusted(Reason::Size)
                    | Outcome::Untrusted(Reason::File)
            ),
            "a rename-replaced file must read whole, got {result:?}"
        );
    }
}

#[test]
fn file_rewritten_in_place_while_read_never_panics() {
    root_only!();
    let scratch = Scratch::new("churn-inplace");
    let files = agent_dir(&scratch, &good_bytes(), 0o755, 0o644, 0);
    let path = scratch.join("public/notice.json");
    let writer = std::thread::spawn(move || {
        for round in 0..400 {
            // Truncate and write in two steps, so a read can see a half-written file.
            if let Ok(mut file) = fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&path)
            {
                let bytes = if round % 2 == 0 {
                    tw::status_json(NOW_TEXT, "running")
                } else {
                    b"{\"schema\":".to_vec()
                };
                let _ = file.write_all(&bytes);
            }
        }
    });
    for _ in 0..400 {
        // Any outcome is allowed; the test is that none panics and each is a value of the check.
        let _ = outcome(&files);
    }
    writer.join().expect("writer");
}

#[test]
fn read_within_a_deadline_gives_the_same_good_result() {
    root_only!();
    let scratch = Scratch::new("deadline");
    let files = agent_dir(&scratch, &good_bytes(), 0o755, 0o644, 0);
    let handed: Handed = files.read_status_within(Duration::from_secs(5));
    assert!(matches!(check(handed, now()), Outcome::Good(_)));
    // Folder found and file found: the shape the check needs.
    let shape = files.read_status();
    assert!(matches!(shape.folder, Open::Found(_)));
}

#[test]
fn a_folder_that_fails_its_checks_is_not_asked_for_its_file() {
    root_only!();
    // Design 4.1: a failure stops the steps. The file of an untrusted folder is not opened or read.
    for (tag, dir_mode, uid) in [("owner", 0o755, USER_UID), ("mode", 0o775, 0)] {
        let scratch = Scratch::new(tag);
        let files = agent_dir(&scratch, &good_bytes(), dir_mode, 0o644, uid);
        let handed = files.read_status();
        assert!(
            !matches!(handed.file, Open::Found(_)),
            "the file of an untrusted folder was opened ({tag})"
        );
        assert_eq!(
            check(handed, now()),
            Outcome::Untrusted(Reason::Owner),
            "{tag}"
        );
    }
    // An access list on the folder stops the steps the same way.
    let scratch = Scratch::new("acl-stop");
    let files = agent_dir(&scratch, &good_bytes(), 0o755, 0o644, 0);
    chmod_acl(&scratch.join("public"), "everyone allow write");
    let handed = files.read_status();
    assert!(!matches!(handed.file, Open::Found(_)));
    assert_eq!(check(handed, now()), Outcome::Untrusted(Reason::Owner));
}

#[test]
fn a_fifo_in_place_of_the_folder_is_untrusted_and_does_not_hang() {
    root_only!();
    let scratch = Scratch::new("fifo-folder");
    let dir = scratch.join("public");
    tw::fifo(&dir).expect("mkfifo");
    let files = MacosNoticeFiles::new(dir, None);
    let result = finishes_within(Duration::from_secs(10), move || outcome(&files));
    assert_eq!(result, Outcome::Untrusted(Reason::Folder));
}

#[test]
fn a_folder_in_place_of_the_file_is_untrusted() {
    root_only!();
    let scratch = Scratch::new("dir-as-file");
    let files = agent_dir(&scratch, &good_bytes(), 0o755, 0o644, 0);
    let file = scratch.join("public/notice.json");
    fs::remove_file(&file).expect("remove");
    fs::create_dir(&file).expect("mkdir");
    assert_eq!(outcome(&files), Outcome::Untrusted(Reason::File));
}

#[test]
fn a_plain_file_in_place_of_the_folder_is_untrusted() {
    root_only!();
    let scratch = Scratch::new("file-as-folder");
    fs::write(scratch.join("public"), good_bytes()).expect("file");
    let files = MacosNoticeFiles::new(scratch.join("public"), None);
    assert_eq!(outcome(&files), Outcome::Untrusted(Reason::Folder));
}

#[test]
fn a_device_node_in_place_of_the_file_is_untrusted_and_never_read() {
    root_only!();
    let scratch = Scratch::new("device");
    let files = agent_dir(&scratch, &good_bytes(), 0o755, 0o644, 0);
    let file = scratch.join("public/notice.json");
    fs::remove_file(&file).expect("remove");
    if tw::char_device(&file).is_err() {
        eprintln!("skipped: this system cannot make a device node");
        return;
    }
    let result = finishes_within(Duration::from_secs(10), move || outcome(&files));
    assert_eq!(result, Outcome::Untrusted(Reason::File));
}

#[test]
fn a_user_who_swaps_the_folder_name_during_reads_never_gets_a_good_read() {
    root_only!();
    // The planted case: the status folder's name is in a folder a normal user can write. (On macOS
    // the real name is in /Library, which only root can write.) The user swaps the name between a
    // link to a good folder that root made, a folder of their own with a good file, and a folder of
    // their own whose file is a link to root's good file. No read may be a good read: the folder and
    // the file are checked on their handles, and no link is followed (design 4.1).
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let scratch = Scratch::new("status-race");
    let good = scratch.join("good");
    tw::write_status(&good, &good_bytes(), 0o755, 0o644, 0).expect("root's folder");
    let parent = scratch.join("parent");
    fs::create_dir(&parent).expect("mkdir");
    let own = parent.join("own");
    tw::write_status(&own, &good_bytes(), 0o755, 0o644, USER_UID).expect("the user's folder");
    let own_with_link = parent.join("own-with-link");
    fs::create_dir(&own_with_link).expect("mkdir");
    tw::symlink(
        &good.join(tw::STATUS_NAME),
        &own_with_link.join(tw::STATUS_NAME),
    )
    .expect("link");
    tw::chown(&own_with_link, USER_UID).expect("chown");
    let status = parent.join("status");
    let files = MacosNoticeFiles::new(status.clone(), None);

    let stop = Arc::new(AtomicBool::new(false));
    let swapper = {
        let (stop, parent, good) = (Arc::clone(&stop), parent.clone(), good.clone());
        std::thread::spawn(move || {
            let link = parent.join("link");
            while !stop.load(Ordering::Relaxed) {
                let _ = fs::remove_file(&link);
                let _ = tw::symlink(&good, &link);
                let _ = fs::rename(&link, &status);
                let _ = fs::remove_file(&status);
                for folder in [&own, &own_with_link] {
                    let _ = fs::rename(folder, &status);
                    std::thread::yield_now();
                    let _ = fs::rename(&status, folder);
                }
            }
        })
    };
    let started = std::time::Instant::now();
    let (mut reads, mut untrusted) = (0_u32, 0_u32);
    while started.elapsed() < Duration::from_secs(2) {
        match outcome(&files) {
            Outcome::Good(_) => panic!("a good read from a name the user controls"),
            Outcome::Untrusted(_) => untrusted += 1,
            Outcome::NotFound | Outcome::ReadError => {}
        }
        reads += 1;
    }
    stop.store(true, Ordering::Relaxed);
    swapper.join().expect("the swapper ends");
    assert!(
        reads > 0 && untrusted > 0,
        "the reads met the swapped names"
    );
}

#[test]
fn a_status_folder_of_the_normal_user_is_untrusted_and_its_file_is_not_read() {
    if is_root() {
        eprintln!("skipped: this test is for a normal user, whose files are its own");
        return;
    }
    // The normal user cannot make a root-owned file, so the owner check is the one that fails: the
    // folder and the file are the user's own, and the rule wants root's.
    let scratch = Scratch::new("user-run");
    let dir = scratch.join("public");
    fs::create_dir(&dir).expect("mkdir");
    fs::write(dir.join("notice.json"), good_bytes()).expect("the file");
    let files = MacosNoticeFiles::new(dir, None);
    let handed = files.read_status();
    assert!(
        matches!(handed.folder, Open::Found(_)),
        "the folder is found"
    );
    assert_eq!(check(handed, now()), Outcome::Untrusted(Reason::Owner));
}
