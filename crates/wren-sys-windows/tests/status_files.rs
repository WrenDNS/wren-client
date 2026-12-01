// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform tests of the status file on Windows, as a standard user (design sections 4.1 and 11.2). Each
//! case that needs a file owned by SYSTEM or Administrators skips itself, with a line on the error stream,
//! when the run is not elevated; the others are proofs a standard user can make.

#![cfg(target_os = "windows")]

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::{
    ADMINISTRATORS, NOW_TEXT, STATUS_NAME, Scratch, finishes_within, give_to_user, make_junction,
    outcome, owner_of_path, runs_elevated, status_bytes,
};

use wren_core::parts::notice::part::READ_DEADLINE;
use wren_core::status::{Outcome, Reason, check};
use wren_sys_windows::WindowsNoticeFiles;

/// The status files of a folder given as the status folder, with no presence folder.
fn files_at(folder: PathBuf) -> WindowsNoticeFiles {
    WindowsNoticeFiles::new(Some(folder), None)
}

#[test]
fn a_status_folder_whose_parent_is_not_there_is_not_found() {
    let scratch = Scratch::new("status-missing");
    let files = files_at(scratch.join("HomeXDR").join("public"));
    assert_eq!(outcome(&files), Outcome::NotFound);
}

#[test]
fn a_missing_status_folder_under_a_parent_that_fails_its_owner_test_is_untrusted_not_not_found() {
    // The parent is there and this user made it, so it fails the owner test before `public` is looked at.
    let scratch = Scratch::new("status-missing-under-owned-parent");
    fs::create_dir(scratch.join("HomeXDR")).expect("the parent is made");
    let files = files_at(scratch.join("HomeXDR").join("public"));
    assert_eq!(outcome(&files), Outcome::Untrusted(Reason::Owner));
}

#[test]
fn a_junction_as_the_parent_to_a_tree_with_a_good_file_is_untrusted_as_a_folder() {
    // The real owner test, as a standard user: the parent is a link, so it is refused as a folder.
    let scratch = Scratch::new("status-junction-parent");
    let tree = scratch.join("tree");
    fs::create_dir_all(tree.join("public")).expect("the tree is made");
    fs::write(
        tree.join("public").join(STATUS_NAME),
        status_bytes(NOW_TEXT, "running"),
    )
    .expect("the forged file is made");
    let parent = scratch.join("HomeXDR");
    make_junction(&parent, &tree);
    assert_eq!(
        outcome(&files_at(parent.join("public"))),
        Outcome::Untrusted(Reason::Folder)
    );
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
fn a_junction_in_place_of_the_status_folder_is_never_a_good_read() {
    // The scratch folder, the parent, is this user's, so the parent fails first. The reason for a link in place
    // of `public` itself is checked with an injected owner test in the unit tests of the module.
    let scratch = Scratch::new("status-junction");
    let target = scratch.join("target");
    fs::create_dir(&target).expect("the target is made");
    fs::write(target.join(STATUS_NAME), status_bytes(NOW_TEXT, "running"))
        .expect("the file is made");
    let link = scratch.join("public");
    make_junction(&link, &target);
    assert_eq!(outcome(&files_at(link)), Outcome::Untrusted(Reason::Owner));
}

#[test]
fn a_file_in_place_of_the_status_folder_is_never_a_good_read() {
    let scratch = Scratch::new("status-file-in-place");
    let folder = scratch.join("public");
    fs::write(&folder, b"not a folder").expect("the file is made");
    assert_eq!(
        outcome(&files_at(folder)),
        Outcome::Untrusted(Reason::Owner)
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
        check(answer, common::now()),
        Outcome::Untrusted(Reason::Owner),
        "the parent fails its owner test first"
    );
}

#[test]
fn an_elevated_run_reads_a_status_file_of_administrators_with_the_agents_access_list_as_good() {
    if !runs_elevated(
        "an_elevated_run_reads_a_status_file_of_administrators_with_the_agents_access_list_as_good",
    ) {
        return;
    }
    let scratch = Scratch::new("status-good");
    let folder = scratch.join("public");
    fs::create_dir(&folder).expect("the folder is made");
    // The parent (the scratch folder) gets the agent's list too, so it passes its own owner test.
    let agents_list = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1200a9;;;BU)(A;OIIO;FR;;;BU)";
    common::set_folder_access(scratch.path(), agents_list);
    common::set_folder_access(&folder, agents_list);
    fs::write(folder.join(STATUS_NAME), status_bytes(NOW_TEXT, "running"))
        .expect("the file is made");
    let answer = outcome(&files_at(folder));
    assert!(matches!(answer, Outcome::Good(_)), "{answer:?}");
}

// ---- The real ownership rule on a tree the Administrators group owns (design 4.1, 11.2) ----
//
// An elevated run makes what the agent's installer makes: folders and a file owned by the Administrators
// group, with the agent's own access lists. Each test below changes one thing in that tree, so the one
// thing is what the reader refuses. None of them can be made by a standard run, which owns what it makes.

/// The agent's access list of the parent `HomeXDR`: no list right for Users (plan line 47).
const PARENT_LIST: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1200a0;;;BU)";
/// The agent's access list of the status folder `public`; the file inherits its own from it.
const PUBLIC_LIST: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1200a9;;;BU)(A;OIIO;FR;;;BU)";

/// The agent's parent folder `HomeXDR` under `root`, with the agent's list. Returns its path.
fn agents_parent(root: &Path) -> PathBuf {
    let parent = root.join("HomeXDR");
    fs::create_dir_all(&parent).expect("the parent is made");
    common::set_folder_access(&parent, PARENT_LIST);
    parent
}

/// The agent's whole tree under `root`: `HomeXDR`, `public` and a good status file, each with the agent's
/// list. Returns the path of `public`, the status folder.
fn agents_tree(root: &Path) -> PathBuf {
    let public = agents_parent(root).join("public");
    fs::create_dir(&public).expect("the status folder is made");
    common::set_folder_access(&public, PUBLIC_LIST);
    fs::write(public.join(STATUS_NAME), status_bytes(NOW_TEXT, "running"))
        .expect("the file is made");
    public
}

/// Adds an allow entry with `rights` for the Users group to the list of `path`.
fn users_get(path: &Path, rights: &str) {
    let done = std::process::Command::new("icacls")
        .arg(path)
        .arg("/grant")
        .arg(format!("*S-1-5-32-545:{rights}"))
        .output()
        .expect("icacls runs");
    assert!(done.status.success(), "the entry for Users is added");
}

#[test]
fn an_elevated_run_reads_the_agents_tree_of_administrators_as_good_with_no_list_right_on_the_parent()
 {
    if !runs_elevated(
        "an_elevated_run_reads_the_agents_tree_of_administrators_as_good_with_no_list_right_on_the_parent",
    ) {
        return;
    }
    let scratch = Scratch::new("status-agents-tree");
    let public = agents_tree(scratch.path());
    // What the test stands on: the system gave all three to the Administrators group.
    for made in [
        scratch.join("HomeXDR"),
        public.clone(),
        public.join(STATUS_NAME),
    ] {
        assert_eq!(owner_of_path(&made), ADMINISTRATORS, "{}", made.display());
    }
    let files = files_at(public);
    assert!(!files.parent_is_link());
    let answer = outcome(&files);
    assert!(matches!(answer, Outcome::Good(_)), "{answer:?}");
}

#[test]
fn an_elevated_run_reads_the_agents_tree_as_untrusted_when_the_user_owns_one_object_of_it() {
    if !runs_elevated(
        "an_elevated_run_reads_the_agents_tree_as_untrusted_when_the_user_owns_one_object_of_it",
    ) {
        return;
    }
    // The access lists stay the agent's; only the owner of one object changes to the user of this run,
    // an administrator account. An account is not the Administrators group, so the owner rule refuses it.
    let scratch = Scratch::new("status-user-owned");
    let me = wren_sys_windows::current_user_sid().expect("the user's SID");
    assert_ne!(me, ADMINISTRATORS);
    for (case, changed) in [
        ("file", "HomeXDR\\public\\notice.json"),
        ("public", "HomeXDR\\public"),
        ("parent", "HomeXDR"),
    ] {
        let root = scratch.join(case);
        let public = agents_tree(&root);
        let files = files_at(public);
        let before = outcome(&files);
        assert!(matches!(before, Outcome::Good(_)), "{case}: {before:?}");
        let target = root.join(changed);
        give_to_user(&target);
        assert_eq!(owner_of_path(&target), me, "{case}: the user owns it now");
        assert_eq!(outcome(&files), Outcome::Untrusted(Reason::Owner), "{case}");
    }
}

#[test]
fn an_elevated_run_reads_the_agents_tree_as_untrusted_when_users_hold_a_write_right_on_one_object()
{
    if !runs_elevated(
        "an_elevated_run_reads_the_agents_tree_as_untrusted_when_users_hold_a_write_right_on_one_object",
    ) {
        return;
    }
    // The owner stays the Administrators group; one entry for Users is added to one list. The parent's
    // case is the folder a standard user may add folders to, as the program data folder itself allows.
    let scratch = Scratch::new("status-users-write");
    for (case, changed, rights) in [
        ("file-write-data", "HomeXDR\\public\\notice.json", "(WD)"),
        ("file-write-list", "HomeXDR\\public\\notice.json", "(WDAC)"),
        ("public-add-file", "HomeXDR\\public", "(WD)"),
        ("public-delete-child", "HomeXDR\\public", "(DC)"),
        ("parent-add-folder", "HomeXDR", "(AD)"),
        ("parent-write-owner", "HomeXDR", "(WO)"),
    ] {
        let root = scratch.join(case);
        let public = agents_tree(&root);
        let files = files_at(public);
        let before = outcome(&files);
        assert!(matches!(before, Outcome::Good(_)), "{case}: {before:?}");
        let target = root.join(changed);
        users_get(&target, rights);
        assert_eq!(owner_of_path(&target), ADMINISTRATORS, "{case}");
        assert_eq!(outcome(&files), Outcome::Untrusted(Reason::Owner), "{case}");
    }
}

#[test]
fn an_elevated_run_refuses_a_junction_to_a_good_tree_of_administrators_as_the_parent_or_the_status_folder()
 {
    if !runs_elevated(
        "an_elevated_run_refuses_a_junction_to_a_good_tree_of_administrators_as_the_parent_or_the_status_folder",
    ) {
        return;
    }
    // The case the parent step was added for (design 4.1): a tree that passes every owner and list test,
    // reached through a link. Only the link check can refuse it, and the real owner test runs here.
    let scratch = Scratch::new("status-junction-to-good");
    let real = scratch.join("real");
    let real_public = agents_tree(&real);
    let direct = outcome(&files_at(real_public.clone()));
    assert!(matches!(direct, Outcome::Good(_)), "{direct:?}");

    // `HomeXDR` is a junction to the good parent.
    let linked_root = scratch.join("linked-parent");
    fs::create_dir(&linked_root).expect("the folder is made");
    make_junction(&linked_root.join("HomeXDR"), &real.join("HomeXDR"));
    let through_parent = files_at(linked_root.join("HomeXDR").join("public"));
    assert!(through_parent.parent_is_link());
    assert_eq!(
        outcome(&through_parent),
        Outcome::Untrusted(Reason::Folder),
        "a junction as the parent"
    );

    // `HomeXDR` is a good folder of its own, and `public` in it is a junction to the good status folder.
    let linked_public = agents_parent(&scratch.join("linked-public")).join("public");
    make_junction(&linked_public, &real_public);
    let through_public = files_at(linked_public);
    assert!(!through_public.parent_is_link());
    assert_eq!(
        outcome(&through_public),
        Outcome::Untrusted(Reason::Folder),
        "a junction as the status folder"
    );
}

#[test]
fn an_elevated_run_reads_a_missing_status_folder_or_file_under_the_agents_parent_as_not_found() {
    if !runs_elevated(
        "an_elevated_run_reads_a_missing_status_folder_or_file_under_the_agents_parent_as_not_found",
    ) {
        return;
    }
    // Not found is the one answer that turns the notice off, and only a parent that passes its test may
    // give it (design 4.1). The standard run proves the other half: a parent of the user's never does.
    let scratch = Scratch::new("status-good-parent-missing");
    let no_public = agents_parent(&scratch.join("no-public")).join("public");
    assert_eq!(outcome(&files_at(no_public)), Outcome::NotFound);

    let public = agents_tree(&scratch.join("no-file"));
    fs::remove_file(public.join(STATUS_NAME)).expect("the file is removed");
    assert_eq!(outcome(&files_at(public)), Outcome::NotFound);
}

#[test]
fn a_status_folder_whose_parent_is_missing_is_not_found() {
    // STATUS_OBJECT_PATH_NOT_FOUND, the other not-found answer of step 1.
    let scratch = Scratch::new("status-no-parent");
    let files = files_at(scratch.join("HomeXDR").join("public"));
    assert_eq!(outcome(&files), Outcome::NotFound);
}

#[test]
fn a_file_in_place_of_the_parent_folder_is_untrusted_as_a_folder() {
    // A file where the parent folder should be is not a missing parent: the parent is opened as a folder,
    // which such a file refuses, and the read is untrusted (design 4.1, the parent step).
    let scratch = Scratch::new("status-parent-is-file");
    fs::write(scratch.join("HomeXDR"), b"not a folder").expect("the file is made");
    let files = files_at(scratch.join("HomeXDR").join("public"));
    assert_eq!(outcome(&files), Outcome::Untrusted(Reason::Folder));
}

/// Adds, or takes away again, a deny entry for everyone on the link `path` itself (`icacls /L`), with the
/// rights in `rights`. The user who planted a link owns it, so a standard user can do this.
fn deny_everyone_on_link(path: &std::path::Path, rights: Option<&str>) -> bool {
    let mut command = std::process::Command::new("icacls");
    command.arg(path).arg("/L");
    match rights {
        Some(rights) => command.args(["/deny", &format!("*S-1-1-0:{rights}")]),
        None => command.args(["/remove:d", "*S-1-1-0"]),
    };
    command.output().is_ok_and(|done| done.status.success())
}

#[test]
fn a_junction_as_the_parent_is_reported_when_its_access_list_denies_everyone_every_read_right() {
    // The user who plants `HomeXDR` as a junction owns it and sets its access list. A deny entry for the
    // rights to list it, to read its access list, its attributes and its extended attributes, to pass
    // through it and to wait on it must not hide the link from `wren --check`, which the administrator
    // runs before removing the folder (design 5.5, 10.6).
    let scratch = Scratch::new("status-parent-denied");
    let target = scratch.join("elsewhere");
    fs::create_dir(&target).expect("the target is made");
    let parent = scratch.join("HomeXDR");
    make_junction(&parent, &target);
    let files = files_at(parent.join("public"));
    assert!(files.parent_is_link(), "the junction is seen before");

    assert!(
        deny_everyone_on_link(&parent, Some("(RD,RC,REA,RA,S,X)")),
        "the deny entry is set on the link itself"
    );
    let seen = files.parent_is_link();
    // The entry is taken away before the result is judged, so the scratch folder can be removed.
    assert!(deny_everyone_on_link(&parent, None), "the entry is removed");
    assert!(
        seen,
        "a link whose access list denies every read right is still a link"
    );
}

#[test]
fn a_plain_parent_folder_whose_access_list_denies_every_read_right_is_not_reported_as_a_link() {
    let scratch = Scratch::new("status-parent-plain-denied");
    let parent = scratch.join("HomeXDR");
    fs::create_dir(&parent).expect("the parent is made");
    let files = files_at(parent.join("public"));
    assert!(deny_everyone_on_link(&parent, Some("(RD,RC,REA,RA,S,X)")));
    let seen = files.parent_is_link();
    assert!(deny_everyone_on_link(&parent, None), "the entry is removed");
    assert!(!seen, "a folder is not a link, whatever its access list");
}

#[test]
fn a_folder_and_a_junction_swapped_during_many_reads_are_never_a_good_read_and_never_a_wait() {
    // A second thread of the same user swaps the status folder with a junction to another folder that
    // holds a status file, again and again. No read is a good read (the user owns all of it), none
    // panics, and each one answers well inside the deadline (design 4.1, 11.2).
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;
    let scratch = Scratch::new("status-race");
    let folder = scratch.join("HomeXDR").join("public");
    let other = scratch.join("other");
    let aside = scratch.join("HomeXDR").join("aside");
    for made in [&folder, &other] {
        fs::create_dir_all(made).expect("a folder is made");
        fs::write(made.join(STATUS_NAME), status_bytes(NOW_TEXT, "running"))
            .expect("a status file is made");
    }
    let stop = Arc::new(AtomicBool::new(false));
    let swapper = {
        let stop = Arc::clone(&stop);
        let folder = folder.clone();
        std::thread::spawn(move || {
            let mut swaps = 0_u32;
            while !stop.load(Ordering::SeqCst) {
                if fs::rename(&folder, &aside).is_ok() {
                    make_junction(&folder, &other);
                    let _ = fs::remove_dir(&folder);
                    let _ = fs::rename(&aside, &folder);
                    swaps += 1;
                }
            }
            swaps
        })
    };
    let files = files_at(folder);
    let started = Instant::now();
    let mut slowest = Duration::ZERO;
    let mut reads = 0_u32;
    while started.elapsed() < Duration::from_millis(1500) {
        let one = Instant::now();
        let outcome = outcome(&files);
        slowest = slowest.max(one.elapsed());
        reads += 1;
        assert!(
            matches!(
                outcome,
                Outcome::NotFound | Outcome::Untrusted(_) | Outcome::ReadError
            ),
            "a read of a user's own files was good"
        );
    }
    stop.store(true, Ordering::SeqCst);
    let swaps = swapper.join().expect("the second thread ends");
    assert!(reads > 10 && swaps > 2, "{reads} reads, {swaps} swaps");
    assert!(
        slowest < Duration::from_secs(2),
        "the slowest read: {slowest:?}"
    );
}
