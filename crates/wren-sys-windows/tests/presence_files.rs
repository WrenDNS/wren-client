// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform tests of the presence file on Windows, as a standard user (design sections 4.2, 4.3 and
//! 11.2; contract section 5). Each test gives a folder of its own as the local application data folder,
//! so no test writes the real presence path of the user. Each case that needs an elevated run skips
//! itself, with a line on the error stream, when the run is not elevated.

#![cfg(target_os = "windows")]

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::{
    ADMINISTRATORS, NOW_TEXT, Scratch, make_junction, make_user_folder, owner_of_path,
    runs_elevated,
};
use wren_core::ifaces::{NoticeFiles, PresenceRead, ProcessId};
use wren_sys_windows::{WindowsNoticeFiles, WindowsProcessInfo};

const PRESENCE_NAME: &str = "xdr-presence.json";
const WREN_FOLDER: &str = "Wren";

/// The files with `local` as the local application data folder and no status folder.
fn files_in(local: &Path) -> WindowsNoticeFiles {
    WindowsNoticeFiles::new(None, Some(local.to_path_buf()))
}

/// The presence file's content for a process, as the contract writes it.
fn presence_json(pid: u32, start: u64, written_at: &str) -> Vec<u8> {
    format!(
        "{{\"schema\":1,\"written_at\":\"{written_at}\",\"pid\":{pid},\"pid_start\":\"{start}\",\"app_version\":\"0.0.0\",\"icon\":\"unknown\"}}"
    )
    .into_bytes()
}

/// This process's own id, from the crate.
fn me() -> ProcessId {
    WindowsProcessInfo.own_id().expect("this process has facts")
}

/// The `Wren` folder inside a local application data folder.
fn wren_of(local: &Path) -> PathBuf {
    local.join(WREN_FOLDER)
}

#[test]
fn a_presence_file_written_is_read_back_unchanged() {
    let scratch = Scratch::new("presence-round-trip");
    let files = files_in(scratch.path());
    let bytes = presence_json(4312, 134_088_516_123_456_789, NOW_TEXT);
    files.write_presence(&bytes).expect("the write succeeds");
    assert_eq!(files.read_presence(), PresenceRead::Bytes(bytes));
}

#[test]
fn a_second_write_replaces_the_first_and_leaves_no_temporary_file_behind() {
    let scratch = Scratch::new("presence-replace");
    let files = files_in(scratch.path());
    files
        .write_presence(b"{\"first\":true}")
        .expect("the first write");
    let second = presence_json(7, 9, NOW_TEXT);
    files.write_presence(&second).expect("the second write");
    assert_eq!(files.read_presence(), PresenceRead::Bytes(second));
    let names: Vec<String> = fs::read_dir(wren_of(scratch.path()))
        .expect("the folder is read")
        .map(|entry| {
            entry
                .expect("an entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(
        names,
        vec![PRESENCE_NAME.to_owned()],
        "only the presence file is left"
    );
}

#[test]
fn a_temporary_file_left_by_an_earlier_run_with_this_pid_does_not_stop_the_write() {
    let scratch = Scratch::new("presence-stale-temp");
    let wren = wren_of(scratch.path());
    make_user_folder(&wren);
    let stale = wren.join(wren_core_temp_name());
    fs::write(&stale, b"left over").expect("the stale file is made");
    let files = files_in(scratch.path());
    let bytes = presence_json(1, 2, NOW_TEXT);
    files
        .write_presence(&bytes)
        .expect("the write succeeds over the stale file");
    assert_eq!(files.read_presence(), PresenceRead::Bytes(bytes));
    assert!(!stale.exists(), "the stale temporary file is gone");
}

/// The temporary name this process uses, from the crate's own rule (design 4.2, step 2).
fn wren_core_temp_name() -> String {
    format!("{PRESENCE_NAME}.{}.tmp", std::process::id())
}

#[test]
fn a_folder_in_place_of_the_temporary_file_stops_the_write_and_keeps_the_old_file() {
    let scratch = Scratch::new("presence-temp-folder");
    let files = files_in(scratch.path());
    let old = presence_json(3, 4, NOW_TEXT);
    files.write_presence(&old).expect("the first write");
    let blocking = wren_of(scratch.path()).join(wren_core_temp_name());
    fs::create_dir(&blocking).expect("the folder in the way is made");
    assert_eq!(files.write_presence(b"{}"), Err("presence-create"));
    assert_eq!(
        files.read_presence(),
        PresenceRead::Bytes(old),
        "the old file is kept"
    );
}

#[test]
fn a_hard_link_to_the_presence_file_makes_it_unusable_by_the_one_link_rule() {
    let scratch = Scratch::new("presence-hard-link");
    let files = files_in(scratch.path());
    files
        .write_presence(&presence_json(5, 6, NOW_TEXT))
        .expect("the write");
    let wren = wren_of(scratch.path());
    fs::hard_link(wren.join(PRESENCE_NAME), wren.join("second-name.json"))
        .expect("the link is made");
    assert_eq!(
        files.read_presence(),
        PresenceRead::Unusable("presence-file")
    );
}

#[test]
fn a_junction_in_place_of_the_wren_folder_refuses_the_read_and_the_write() {
    let scratch = Scratch::new("presence-junction");
    let target = scratch.join("target");
    fs::create_dir(&target).expect("the target is made");
    fs::write(target.join(PRESENCE_NAME), presence_json(8, 9, NOW_TEXT)).expect("the file is made");
    make_junction(&wren_of(scratch.path()), &target);
    let files = files_in(scratch.path());
    assert!(
        matches!(files.read_presence(), PresenceRead::Unusable(_)),
        "a link is not read"
    );
    assert_eq!(files.write_presence(b"{}"), Err("presence-folder-owner"));
    assert!(
        files.can_write_presence().is_err(),
        "the write is refused before anything is changed"
    );
}

#[test]
fn a_presence_file_larger_than_its_cap_is_read_only_one_byte_past_the_cap() {
    let scratch = Scratch::new("presence-big");
    let files = files_in(scratch.path());
    files.write_presence(&vec![b' '; 2_000]).expect("the write");
    match files.read_presence() {
        PresenceRead::Bytes(bytes) => {
            assert_eq!(bytes.len(), 1_025, "the read stops one byte past 1 KiB")
        }
        other => panic!("expected bytes, got {other:?}"),
    }
}

#[test]
fn a_missing_presence_folder_or_local_folder_is_no_file() {
    let scratch = Scratch::new("presence-none");
    assert_eq!(
        files_in(scratch.path()).read_presence(),
        PresenceRead::NoFile
    );
    let absent = scratch.join("absent-local");
    assert_eq!(files_in(&absent).read_presence(), PresenceRead::NoFile);
}

#[test]
fn a_write_into_a_local_folder_that_is_not_there_is_refused_and_writes_nothing() {
    let scratch = Scratch::new("presence-no-local");
    let absent = scratch.join("absent-local");
    assert_eq!(files_in(&absent).write_presence(b"{}"), Err("local-folder"));
    assert!(!absent.exists(), "no folder is made above the local folder");
}

#[test]
fn delete_own_presence_removes_a_file_that_names_this_process_and_keeps_any_other() {
    let scratch = Scratch::new("presence-delete");
    let files = files_in(scratch.path());
    let mine = me();
    files
        .write_presence(&presence_json(mine.pid, mine.start, NOW_TEXT))
        .expect("the write");
    files
        .delete_own_presence(mine)
        .expect("the delete is not an error");
    assert_eq!(files.read_presence(), PresenceRead::NoFile);

    let other = presence_json(mine.pid.wrapping_add(1), mine.start, NOW_TEXT);
    files.write_presence(&other).expect("the write");
    files
        .delete_own_presence(mine)
        .expect("nothing is deleted and nothing fails");
    assert_eq!(
        files.read_presence(),
        PresenceRead::Bytes(other),
        "another process's file is kept"
    );
}

#[test]
fn can_write_presence_is_ok_before_the_folder_exists_and_for_the_users_own_folder() {
    let scratch = Scratch::new("presence-can-write");
    let files = files_in(scratch.path());
    assert_eq!(files.can_write_presence(), Ok(()));
    files
        .write_presence(&presence_json(1, 1, NOW_TEXT))
        .expect("the write");
    assert_eq!(files.can_write_presence(), Ok(()));
}

#[test]
fn an_elevated_write_gives_a_file_the_user_owns_and_is_skipped_for_a_standard_run() {
    if !runs_elevated(
        "an_elevated_write_gives_a_file_the_user_owns_and_is_skipped_for_a_standard_run",
    ) {
        return;
    }
    let scratch = Scratch::new("presence-elevated");
    let me = wren_sys_windows::current_user_sid().expect("the user's SID");
    // What the test stands on: left alone, the system gives what this run makes to the Administrators
    // group, so the user as the owner below is the product's own doing (design 4.2, V45).
    let probe = scratch.join("probe");
    fs::write(&probe, b"x").expect("the probe is made");
    assert_eq!(owner_of_path(&probe), ADMINISTRATORS);
    assert_ne!(me, ADMINISTRATORS);

    let files = files_in(scratch.path());
    let bytes = presence_json(10, 11, NOW_TEXT);
    files
        .write_presence(&bytes)
        .expect("the write succeeds when elevated");
    // The owners are read by the system's call, not by the product's reader.
    let wren = wren_of(scratch.path());
    assert_eq!(owner_of_path(&wren), me, "the folder is the user's");
    assert_eq!(
        owner_of_path(&wren.join(PRESENCE_NAME)),
        me,
        "the file is the user's"
    );
    assert_eq!(files.read_presence(), PresenceRead::Bytes(bytes));
    // A second write replaces the file, and the new one is the user's too.
    let second = presence_json(12, 13, NOW_TEXT);
    files.write_presence(&second).expect("the second write");
    assert_eq!(owner_of_path(&wren.join(PRESENCE_NAME)), me);
    assert_eq!(files.read_presence(), PresenceRead::Bytes(second));
    assert_eq!(names_in(&wren), [PRESENCE_NAME]);
}

#[test]
fn an_elevated_run_refuses_a_wren_folder_that_the_administrators_group_owns() {
    if !runs_elevated("an_elevated_run_refuses_a_wren_folder_that_the_administrators_group_owns") {
        return;
    }
    // A folder some other elevated program made under the name is not the user's own: the tray writes
    // nothing into it and reads nothing from it, elevated or not (design 4.2).
    let scratch = Scratch::new("presence-elevated-admin-folder");
    let wren = wren_of(scratch.path());
    fs::create_dir(&wren).expect("the folder is made");
    assert_eq!(owner_of_path(&wren), ADMINISTRATORS);
    let files = files_in(scratch.path());
    assert_eq!(files.can_write_presence(), Err("presence-folder-owner"));
    assert_eq!(
        files.write_presence(&presence_json(1, 2, NOW_TEXT)),
        Err("presence-folder-owner")
    );
    assert_eq!(
        files.read_presence(),
        PresenceRead::Unusable("presence-folder-owner")
    );
    assert!(names_in(&wren).is_empty(), "nothing was made in the folder");
    assert_eq!(
        owner_of_path(&wren),
        ADMINISTRATORS,
        "the owner is not changed"
    );
}

#[test]
fn an_elevated_run_does_not_read_a_presence_file_of_administrators_and_a_write_replaces_it() {
    if !runs_elevated(
        "an_elevated_run_does_not_read_a_presence_file_of_administrators_and_a_write_replaces_it",
    ) {
        return;
    }
    let scratch = Scratch::new("presence-elevated-admin-file");
    let wren = wren_of(scratch.path());
    make_user_folder(&wren);
    let file = wren.join(PRESENCE_NAME);
    fs::write(&file, presence_json(1, 2, NOW_TEXT)).expect("the file is made");
    assert_eq!(owner_of_path(&file), ADMINISTRATORS);
    let files = files_in(scratch.path());
    assert_eq!(
        files.read_presence(),
        PresenceRead::Unusable("presence-file"),
        "a file the user does not own is not read"
    );
    let bytes = presence_json(3, 4, NOW_TEXT);
    files.write_presence(&bytes).expect("the write replaces it");
    let me = wren_sys_windows::current_user_sid().expect("the user's SID");
    assert_eq!(owner_of_path(&file), me);
    assert_eq!(files.read_presence(), PresenceRead::Bytes(bytes));
}

#[test]
fn a_folder_in_place_of_the_presence_file_is_unusable_and_the_write_is_refused_without_a_leftover()
{
    let scratch = Scratch::new("presence-folder-as-file");
    let wren = wren_of(scratch.path());
    make_user_folder(&wren);
    fs::create_dir(wren.join(PRESENCE_NAME)).expect("the folder in the way is made");
    let files = files_in(scratch.path());
    assert_eq!(
        files.read_presence(),
        PresenceRead::Unusable("presence-open")
    );
    assert_eq!(files.write_presence(b"{}"), Err("presence-rename"));
    let names: Vec<String> = fs::read_dir(&wren)
        .expect("the folder is read")
        .map(|entry| {
            entry
                .expect("an entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(
        names,
        vec![PRESENCE_NAME.to_owned()],
        "the temporary file of the failed write is gone"
    );
}

#[test]
fn a_file_in_place_of_the_wren_folder_is_refused_for_the_read_the_write_and_the_check() {
    let scratch = Scratch::new("presence-file-as-folder");
    fs::write(wren_of(scratch.path()), b"not a folder").expect("the file is made");
    let files = files_in(scratch.path());
    assert!(matches!(files.read_presence(), PresenceRead::Unusable(_)));
    assert_eq!(files.write_presence(b"{}"), Err("presence-folder"));
    assert!(files.can_write_presence().is_err());
}

#[test]
fn a_stale_temporary_file_with_a_second_link_is_removed_by_its_name_and_the_other_name_is_kept() {
    let scratch = Scratch::new("presence-stale-linked");
    let wren = wren_of(scratch.path());
    make_user_folder(&wren);
    let stale = wren.join(wren_core_temp_name());
    fs::write(&stale, b"left over").expect("the stale file is made");
    let other_name = scratch.join("other-name.tmp");
    fs::hard_link(&stale, &other_name).expect("the link is made");
    let files = files_in(scratch.path());
    let bytes = presence_json(1, 2, NOW_TEXT);
    files.write_presence(&bytes).expect("the write succeeds");
    assert_eq!(files.read_presence(), PresenceRead::Bytes(bytes));
    assert_eq!(
        fs::read(&other_name).expect("the other name is kept"),
        b"left over",
        "nothing was written through the link"
    );
}

#[test]
fn a_presence_file_with_a_second_link_is_replaced_by_name_and_the_other_link_keeps_the_old_bytes() {
    let scratch = Scratch::new("presence-linked-replace");
    let wren = wren_of(scratch.path());
    let files = files_in(scratch.path());
    files
        .write_presence(&presence_json(1, 2, NOW_TEXT))
        .expect("the first write");
    let other_name = scratch.join("watcher.json");
    fs::hard_link(wren.join(PRESENCE_NAME), &other_name).expect("the link is made");
    let old = fs::read(&other_name).expect("read");
    let new = presence_json(3, 4, NOW_TEXT);
    files
        .write_presence(&new)
        .expect("the write replaces the name");
    assert_eq!(
        files.read_presence(),
        PresenceRead::Bytes(new),
        "the new file has one link and reads"
    );
    assert_eq!(
        fs::read(&other_name).expect("read"),
        old,
        "no write through a link"
    );
}

#[test]
fn a_junction_as_the_stale_temporary_name_stops_the_write_and_its_target_is_never_touched() {
    let scratch = Scratch::new("presence-stale-junction");
    let wren = wren_of(scratch.path());
    make_user_folder(&wren);
    let target = scratch.join("target");
    fs::create_dir(&target).expect("the target is made");
    fs::write(target.join("keep.txt"), b"keep").expect("the file in the target is made");
    make_junction(&wren.join(wren_core_temp_name()), &target);
    let files = files_in(scratch.path());
    assert_eq!(files.write_presence(b"{}"), Err("presence-create"));
    assert_eq!(
        fs::read(target.join("keep.txt")).expect("the target is intact"),
        b"keep"
    );
    assert!(
        !target.join(PRESENCE_NAME).exists() && fs::read_dir(&target).expect("read").count() == 1,
        "nothing was made in the target"
    );
}

/// The entries of the `Wren` folder, sorted.
fn names_in(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .expect("the folder is listed")
        .map(|entry| {
            entry
                .expect("an entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

#[test]
fn a_write_replaces_a_presence_file_that_a_reader_holds_open_with_delete_sharing() {
    // The agent, a second tray and any scanner read the presence file with read, write and delete
    // sharing. A write at that moment must still replace the file (design 11.2, "the rename over a file
    // another process holds open with delete sharing"): the reader keeps the old bytes on its handle.
    use std::io::Read;
    use std::os::windows::fs::OpenOptionsExt;
    let scratch = Scratch::new("presence-held-shared");
    let files = files_in(scratch.path());
    let first = presence_json(7, 9, NOW_TEXT);
    files.write_presence(&first).expect("the first write");
    let mut reader = fs::OpenOptions::new()
        .read(true)
        .share_mode(7)
        .open(wren_of(scratch.path()).join(PRESENCE_NAME))
        .expect("the reader opens the file");

    let second = presence_json(8, 10, NOW_TEXT);
    assert_eq!(
        files.write_presence(&second),
        Ok(()),
        "an open reader that shares the delete does not stop the replace"
    );
    assert_eq!(files.read_presence(), PresenceRead::Bytes(second.clone()));
    let mut held = Vec::new();
    reader
        .read_to_end(&mut held)
        .expect("the reader's handle still reads");
    assert_eq!(held, first, "the reader's handle keeps the file it opened");
    drop(reader);
    assert_eq!(files.read_presence(), PresenceRead::Bytes(second));
    assert_eq!(names_in(&wren_of(scratch.path())), [PRESENCE_NAME]);
}

#[test]
fn a_presence_file_held_open_without_delete_sharing_keeps_its_bytes_and_the_write_leaves_nothing() {
    use std::os::windows::fs::OpenOptionsExt;
    let scratch = Scratch::new("presence-held-no-delete");
    let files = files_in(scratch.path());
    let first = presence_json(7, 9, NOW_TEXT);
    files.write_presence(&first).expect("the first write");
    let holder = fs::OpenOptions::new()
        .read(true)
        .share_mode(3)
        .open(wren_of(scratch.path()).join(PRESENCE_NAME))
        .expect("the holder opens the file");

    assert_eq!(
        files.write_presence(&presence_json(8, 10, NOW_TEXT)),
        Err("presence-rename")
    );
    assert_eq!(files.read_presence(), PresenceRead::Bytes(first));
    assert_eq!(
        names_in(&wren_of(scratch.path())),
        [PRESENCE_NAME],
        "the temporary file of the failed write is gone"
    );
    drop(holder);
    assert_eq!(
        files.write_presence(&presence_json(8, 10, NOW_TEXT)),
        Ok(())
    );
}

#[test]
fn a_junction_in_place_of_the_presence_file_is_never_written_through() {
    // The name of the presence file is a junction to another folder. The read refuses it. The write may
    // replace the link itself, by its name, or fail; it never makes, changes or removes anything in the
    // folder the junction points to.
    let scratch = Scratch::new("presence-junction-as-file");
    let files = files_in(scratch.path());
    files.write_presence(b"{}").expect("the folder is made");
    let wren = wren_of(scratch.path());
    fs::remove_file(wren.join(PRESENCE_NAME)).expect("the first file is removed");
    let target = scratch.join("elsewhere");
    fs::create_dir(&target).expect("the target is made");
    fs::write(target.join("keep.txt"), b"keep").expect("the target's file is made");
    make_junction(&wren.join(PRESENCE_NAME), &target);

    assert_eq!(
        files.read_presence(),
        PresenceRead::Unusable("presence-open")
    );
    let me = WindowsProcessInfo.own_id().expect("this process has facts");
    assert_eq!(files.delete_own_presence(me), Ok(()));
    let bytes = presence_json(7, 9, NOW_TEXT);
    match files.write_presence(&bytes) {
        Ok(()) => assert_eq!(
            files.read_presence(),
            PresenceRead::Bytes(bytes),
            "the link itself was replaced by the file"
        ),
        Err(why) => assert_eq!(why, "presence-rename"),
    }
    assert_eq!(names_in(&target), ["keep.txt"], "the target is untouched");
    assert_eq!(
        fs::read(target.join("keep.txt")).expect("the target's file is read"),
        b"keep"
    );
    assert_eq!(
        names_in(&wren),
        [PRESENCE_NAME],
        "no temporary file is left"
    );
}

#[test]
fn links_swapped_in_during_many_writes_reads_and_deletes_never_reach_their_target() {
    // A second thread of the same user keeps putting a hard link to another file under the presence
    // file's name and under the temporary file's name, while this thread writes, reads and deletes. The
    // other file must keep its bytes, and its folder must get nothing (design 4.2, 11.2).
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};
    let scratch = Scratch::new("presence-race");
    let files = files_in(scratch.path());
    let me = WindowsProcessInfo.own_id().expect("this process has facts");
    let bytes = presence_json(me.pid, me.start, NOW_TEXT);
    files.write_presence(&bytes).expect("the first write");
    let wren = wren_of(scratch.path());
    let elsewhere = scratch.join("elsewhere");
    fs::create_dir(&elsewhere).expect("the other folder is made");
    let victim = elsewhere.join("victim.json");
    // The other file names this process, so a delete that followed a link would remove it.
    fs::write(&victim, &bytes).expect("the other file is made");

    let stop = Arc::new(AtomicBool::new(false));
    let swapper = {
        let stop = Arc::clone(&stop);
        let presence = wren.join(PRESENCE_NAME);
        let temp = wren.join(wren_core_temp_name());
        let victim = victim.clone();
        std::thread::spawn(move || {
            let mut planted = 0_u32;
            while !stop.load(Ordering::SeqCst) {
                let _ = fs::remove_file(&presence);
                if fs::hard_link(&victim, &presence).is_ok() {
                    planted += 1;
                }
                if fs::hard_link(&victim, &temp).is_ok() {
                    planted += 1;
                }
            }
            planted
        })
    };
    let started = Instant::now();
    let mut rounds = 0_u32;
    while started.elapsed() < Duration::from_millis(1500) {
        let _ = files.write_presence(&bytes);
        let _ = files.read_presence();
        let _ = files.delete_own_presence(me);
        let _ = files.can_write_presence();
        rounds += 1;
    }
    stop.store(true, Ordering::SeqCst);
    let planted = swapper.join().expect("the second thread ends");
    assert!(
        rounds > 10 && planted > 10,
        "{rounds} rounds, {planted} links"
    );
    assert_eq!(
        fs::read(&victim).expect("the other file is still there"),
        bytes,
        "the other file keeps its bytes"
    );
    assert_eq!(names_in(&elsewhere), ["victim.json"]);
}
