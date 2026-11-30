// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform tests of the status file on Windows, as a standard user (design sections 4.1 and 11.2). Each
//! case that needs a file owned by SYSTEM or Administrators skips itself, with a line on the error stream,
//! when the run is not elevated; the others are proofs a standard user can make.

#![cfg(target_os = "windows")]

mod common;

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use common::{
    NOW_TEXT, STATUS_NAME, Scratch, elevated_run, finishes_within, make_junction, outcome,
    status_bytes,
};

use wren_core::parts::notice::part::READ_DEADLINE;
use wren_core::status::{Outcome, Reason};
use wren_sys_windows::WindowsNoticeFiles;

/// The status files of a folder given as the status folder, with no presence folder.
fn files_at(folder: PathBuf) -> WindowsNoticeFiles {
    WindowsNoticeFiles::new(Some(folder), None)
}

#[test]
fn a_status_folder_that_is_not_there_is_not_found() {
    let scratch = Scratch::new("status-missing");
    let files = files_at(scratch.join("public"));
    assert_eq!(outcome(&files), Outcome::NotFound);
}

#[test]
fn a_folder_and_file_made_by_this_user_are_untrusted_because_the_owner_is_not_system_or_administrators()
 {
    let scratch = Scratch::new("status-owner");
    let folder = scratch.join("public");
    fs::create_dir(&folder).expect("the folder is made");
    fs::write(folder.join(STATUS_NAME), status_bytes(NOW_TEXT, "running"))
        .expect("the file is made");
    assert_eq!(
        outcome(&files_at(folder)),
        Outcome::Untrusted(Reason::Owner)
    );
}

#[test]
fn a_file_made_by_this_user_in_a_folder_the_user_made_is_never_a_good_read() {
    let scratch = Scratch::new("status-never-good");
    let folder = scratch.join("public");
    fs::create_dir(&folder).expect("the folder is made");
    let file = folder.join(STATUS_NAME);
    fs::write(&file, status_bytes(NOW_TEXT, "stopped")).expect("the file is made");
    let answer = outcome(&files_at(folder));
    assert!(
        !matches!(answer, Outcome::Good(_)),
        "a standard user's file must not pass: {answer:?}"
    );
    assert!(!matches!(answer, Outcome::NotFound), "the file is there");
}

#[test]
fn a_junction_in_place_of_the_status_folder_is_untrusted_as_a_folder() {
    let scratch = Scratch::new("status-junction");
    let target = scratch.join("target");
    fs::create_dir(&target).expect("the target is made");
    fs::write(target.join(STATUS_NAME), status_bytes(NOW_TEXT, "running"))
        .expect("the file is made");
    let link = scratch.join("public");
    make_junction(&link, &target);
    assert_eq!(outcome(&files_at(link)), Outcome::Untrusted(Reason::Folder));
}

#[test]
fn a_file_in_place_of_the_status_folder_is_untrusted_as_a_folder() {
    let scratch = Scratch::new("status-file-in-place");
    let folder = scratch.join("public");
    fs::write(&folder, b"not a folder").expect("the file is made");
    assert_eq!(
        outcome(&files_at(folder)),
        Outcome::Untrusted(Reason::Folder)
    );
}

#[test]
fn a_status_folder_path_that_is_not_absolute_is_a_read_error_and_not_a_panic() {
    let files = files_at(PathBuf::from("relative-public"));
    assert_eq!(outcome(&files), Outcome::ReadError);
}

#[test]
fn no_status_folder_at_all_is_a_read_error_and_not_a_panic() {
    let files = WindowsNoticeFiles::new(None, None);
    assert_eq!(outcome(&files), Outcome::ReadError);
}

#[test]
fn the_parent_folder_is_reported_as_a_link_only_when_it_is_one() {
    let scratch = Scratch::new("status-parent");
    let parent = scratch.join("HomeXDR");
    fs::create_dir(&parent).expect("the parent is made");
    let plain = files_at(parent.join("public"));
    assert!(!plain.parent_is_link(), "a folder is not a link");

    let linked_parent = scratch.join("linked");
    let target = scratch.join("elsewhere");
    fs::create_dir(&target).expect("the target is made");
    make_junction(&linked_parent, &target);
    let linked = files_at(linked_parent.join("public"));
    assert!(
        linked.parent_is_link(),
        "a junction as the parent is reported"
    );
}

#[test]
fn a_status_read_over_a_junction_returns_within_its_deadline() {
    let scratch = Scratch::new("status-deadline");
    let target = scratch.join("target");
    fs::create_dir(&target).expect("the target is made");
    let link = scratch.join("public");
    make_junction(&link, &target);
    let files = files_at(link);
    let answer = finishes_within(Duration::from_secs(5), move || {
        files.read_status_within(READ_DEADLINE)
    });
    assert_eq!(
        answer.folder,
        wren_core::status::Open::Found(wren_core::status::FolderFacts {
            plain_dir: false,
            owner_ok: false,
        })
    );
}

#[test]
fn an_elevated_run_reads_a_status_file_of_administrators_with_the_agents_access_list_as_good() {
    if !elevated_run() {
        eprintln!(
            "skipped: an_elevated_run_reads_a_status_file_of_administrators_with_the_agents_access_list_as_good needs an elevated run"
        );
        return;
    }
    let scratch = Scratch::new("status-good");
    let folder = scratch.join("public");
    fs::create_dir(&folder).expect("the folder is made");
    common::set_folder_access(
        &folder,
        "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1200a9;;;BU)(A;OIIO;FR;;;BU)",
    );
    fs::write(folder.join(STATUS_NAME), status_bytes(NOW_TEXT, "running"))
        .expect("the file is made");
    let answer = outcome(&files_at(folder));
    assert!(matches!(answer, Outcome::Good(_)), "{answer:?}");
}

#[test]
fn a_status_folder_whose_parent_is_missing_is_not_found() {
    // STATUS_OBJECT_PATH_NOT_FOUND, the other not-found answer of step 1.
    let scratch = Scratch::new("status-no-parent");
    let files = files_at(scratch.join("HomeXDR").join("public"));
    assert_eq!(outcome(&files), Outcome::NotFound);
}

#[test]
fn a_file_in_place_of_the_parent_folder_is_the_systems_path_not_found_answer() {
    // The system answers STATUS_OBJECT_PATH_NOT_FOUND for a path through a file, which design 4.1 step 1
    // lists as not found. No agent can write below such a file, so there is no notice it hides.
    let scratch = Scratch::new("status-parent-is-file");
    fs::write(scratch.join("HomeXDR"), b"not a folder").expect("the file is made");
    let files = files_at(scratch.join("HomeXDR").join("public"));
    assert_eq!(outcome(&files), Outcome::NotFound);
}
