// SPDX-License-Identifier: AGPL-3.0-or-later
//! The status file's extended access list, read as the running user reads it (design sections 4.1,
//! V51, and 11.2; contract section 4). The files are root's, made in a folder of the test's own. As
//! root they are made directly. As a normal user the tests make them with `sudo -n` on paths inside
//! a `wren-test-` folder, which is what the tray meets in a real run: a root-owned file read by a
//! normal user. A test prints a skip line when `sudo -n` is not allowed.
//!
//! The last tests are other things a normal user can try against a root-made status file, or that
//! root can leave on one: a hard link, an inherit-only entry, a file flag, extended attributes, and
//! a sparse file.

#![cfg(target_os = "macos")]

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use common::{
    GENERIC_ALL, GENERIC_WRITE, NOW_TEXT, RootCleanup, Scratch, can_sudo, is_root, make_root_owned,
    outcome, raw_acl_for_everyone, root_acl, root_acl_at,
};
use wren_core::status::{Outcome, Reason};
use wren_sys_macos::{MacosNoticeFiles, effective_uid};
use wren_testwriter as tw;

/// Skips the test when root commands cannot be run.
macro_rules! needs_root_power {
    () => {
        if !can_sudo() {
            eprintln!("skipped: this test needs root or `sudo -n`");
            return;
        }
    };
}

/// A status folder and file that root owns, at the contract's modes, read through
/// `MacosNoticeFiles`. `_clean` removes them, and must drop before the scratch folder.
struct Fixture {
    files: MacosNoticeFiles,
    dir: PathBuf,
    file: PathBuf,
    _clean: RootCleanup,
    _scratch: Scratch,
}

fn fixture(tag: &str) -> Fixture {
    fixture_with(tag, |_, _| {})
}

/// The same, with `before` run on the folder and the file while the test still owns them. A list
/// that only the owner can set is put on them there, and stays when root takes them over.
fn fixture_with(tag: &str, before: impl FnOnce(&Path, &Path)) -> Fixture {
    let scratch = Scratch::new(tag);
    let dir = scratch.join("public");
    let file = dir.join("notice.json");
    fs::create_dir(&dir).expect("mkdir");
    fs::write(&file, tw::status_json(NOW_TEXT, "running")).expect("the file is written");
    before(&dir, &file);
    // The folder is made root's last: a normal user cannot write into it after that.
    make_root_owned(&file, "0644");
    make_root_owned(&dir, "0755");
    let clean = RootCleanup(dir.clone());
    Fixture {
        files: MacosNoticeFiles::new(dir.clone(), None),
        dir,
        file,
        _clean: clean,
        _scratch: scratch,
    }
}

fn is_good(fx: &Fixture) -> bool {
    matches!(outcome(&fx.files), Outcome::Good(_))
}

#[test]
fn a_status_file_made_by_root_is_good_for_the_user_who_reads_it() {
    needs_root_power!();
    let fx = fixture("as-user-good");
    assert!(is_good(&fx));
}

#[test]
fn every_write_class_right_for_everyone_on_the_file_is_untrusted() {
    needs_root_power!();
    for right in [
        "write",
        "append",
        "delete",
        "delete_child",
        "writeattr",
        "writeextattr",
        "writesecurity",
        "chown",
    ] {
        let fx = fixture("right-file");
        root_acl(&fx.file, &format!("everyone allow {right}"));
        assert_eq!(
            outcome(&fx.files),
            Outcome::Untrusted(Reason::Owner),
            "{right} on the file"
        );
    }
}

#[test]
fn every_write_class_right_for_everyone_on_the_folder_is_untrusted() {
    needs_root_power!();
    for right in [
        "add_file",
        "add_subdirectory",
        "delete",
        "delete_child",
        "writeattr",
        "writeextattr",
        "writesecurity",
        "chown",
    ] {
        let fx = fixture("right-dir");
        root_acl(&fx.dir, &format!("everyone allow {right}"));
        assert_eq!(
            outcome(&fx.files),
            Outcome::Untrusted(Reason::Owner),
            "{right} on the folder"
        );
    }
}

#[test]
fn a_generic_right_for_everyone_on_the_file_or_the_folder_is_untrusted() {
    needs_root_power!();
    // `chmod` cannot write these two bits, but the system keeps them in a list and reads them as
    // "every write right" and "all rights": with either on a root-owned file of mode 0644, a normal
    // user can write to the file and delete it.
    for rights in [GENERIC_WRITE, GENERIC_ALL] {
        let on_file = fixture_with("generic-file", |_, file| {
            raw_acl_for_everyone(file, rights);
        });
        assert_eq!(
            outcome(&on_file.files),
            Outcome::Untrusted(Reason::Owner),
            "{rights:#x} on the file"
        );
        let on_dir = fixture_with("generic-dir", |dir, _| {
            raw_acl_for_everyone(dir, rights);
        });
        assert_eq!(
            outcome(&on_dir.files),
            Outcome::Untrusted(Reason::Owner),
            "{rights:#x} on the folder"
        );
    }
}

#[test]
fn a_right_with_no_name_for_everyone_is_untrusted() {
    needs_root_power!();
    // Bits that `sys/acl.h` gives no name, and that are not the two generic write bits. The reader
    // does not know what a later system may read them as, so none is let through.
    for bit in [0_u32, 14, 19, 22, 24, 25, 31] {
        let fx = fixture_with("unnamed-bit", |_, file| {
            raw_acl_for_everyone(file, 1 << bit);
        });
        assert_eq!(
            outcome(&fx.files),
            Outcome::Untrusted(Reason::Owner),
            "bit {bit} on the file"
        );
    }
}

#[test]
fn rights_that_only_read_are_not_a_break() {
    needs_root_power!();
    for right in ["read", "readattr", "readextattr", "readsecurity", "execute"] {
        let fx = fixture("read-rights");
        root_acl(&fx.file, &format!("everyone allow {right}"));
        assert!(is_good(&fx), "{right} on the file");
    }
}

#[test]
fn an_entry_for_a_group_that_gives_write_is_untrusted() {
    needs_root_power!();
    // `admin` and `wheel` are groups of every Mac. Root's own entry is the only one that passes.
    for group in ["admin", "wheel", "staff"] {
        let fx = fixture("group");
        root_acl(&fx.file, &format!("group:{group} allow write"));
        assert_eq!(
            outcome(&fx.files),
            Outcome::Untrusted(Reason::Owner),
            "group {group}"
        );
    }
}

#[test]
fn the_reading_user_is_not_let_through_by_an_entry_that_names_that_user() {
    needs_root_power!();
    if is_root() {
        eprintln!("skipped: this test needs a normal user");
        return;
    }
    // The file's owner is root, so the owner's own grant is root's. The reading user is not root.
    let fx = fixture("named-user");
    root_acl(
        &fx.file,
        &format!("{} allow write", common::account_of(effective_uid())),
    );
    assert_eq!(outcome(&fx.files), Outcome::Untrusted(Reason::Owner));
}

#[test]
fn a_breaking_entry_is_found_wherever_it_stands_in_a_long_list() {
    needs_root_power!();
    // `chmod` joins entries of one kind for one name, so each entry here names a different user or
    // group of the system, and the list really has this many entries.
    let harmless = [
        "everyone allow read",
        "user:daemon allow readattr",
        "user:nobody allow readextattr",
        "user:_www allow readsecurity",
        "group:staff allow execute",
        "group:daemon allow read",
        "group:wheel deny write",
        "user:daemon deny append",
        "user:nobody deny delete",
        "group:staff deny chown",
        "root allow write",
    ];
    let breaker = "group:_www allow append";
    let last = fixture("long-last");
    for spec in harmless {
        root_acl(&last.file, spec);
    }
    assert!(is_good(&last), "the harmless list alone is good");
    root_acl(&last.file, breaker);
    assert_eq!(outcome(&last.files), Outcome::Untrusted(Reason::Owner));

    // The same list with the break put first.
    let first = fixture("long-first");
    for spec in harmless {
        root_acl(&first.file, spec);
    }
    root_acl_at(&first.file, 0, breaker);
    assert_eq!(outcome(&first.files), Outcome::Untrusted(Reason::Owner));

    // And in the middle.
    let middle = fixture("long-middle");
    for spec in harmless {
        root_acl(&middle.file, spec);
    }
    root_acl_at(&middle.file, 5, breaker);
    assert_eq!(outcome(&middle.files), Outcome::Untrusted(Reason::Owner));
}

#[test]
fn a_hard_link_made_by_a_normal_user_leaves_the_status_read_good() {
    needs_root_power!();
    if is_root() {
        eprintln!("skipped: this test needs a normal user");
        return;
    }
    // macOS lets a user link to a file that the user can only read. The link stands in a folder of
    // the user's own, on the same volume. The status file then has two links. A hard link gives no
    // write, and the link count is not checked (design 4.1 step 5), so the read stays good.
    let fx = fixture("user-link");
    assert!(is_good(&fx));
    let link = fx.dir.parent().expect("the scratch folder").join("link");
    if let Err(err) = fs::hard_link(&fx.file, &link) {
        eprintln!("skipped: this system refused the link ({:?})", err.kind());
        return;
    }
    {
        use std::os::unix::fs::MetadataExt;
        let links = fs::metadata(&fx.file).expect("metadata").nlink();
        assert_eq!(links, 2, "the test needs a file with two links");
    }
    assert!(is_good(&fx));
    fs::remove_file(&link).expect("the link is removed");
    assert!(is_good(&fx));
}

#[test]
fn an_entry_on_the_folder_that_only_new_files_inherit_is_untrusted() {
    needs_root_power!();
    // Such an entry gives no right on the folder itself. The contract's macOS rule has no exception
    // for it ("no entry may give such a right to anyone but root"), and a file made later would get
    // the right, so the folder fails.
    let fx = fixture_with("inherit-only", |dir, _| {
        common::chmod_acl(dir, "everyone allow add_file,file_inherit,only_inherit");
    });
    assert_eq!(outcome(&fx.files), Outcome::Untrusted(Reason::Owner));
}

#[test]
fn a_hidden_flag_and_extended_attributes_do_not_change_a_good_read() {
    needs_root_power!();
    let fx = fixture_with("flag-xattr", |dir, file| {
        for (name, value) in [
            ("com.apple.ResourceFork", "not the status"),
            ("user.wren-test", "x"),
        ] {
            let done = Command::new("/usr/bin/xattr")
                .args(["-w", name, value])
                .arg(file)
                .status()
                .expect("xattr runs");
            assert!(done.success(), "xattr -w {name} failed");
        }
        for path in [file, dir] {
            let done = Command::new("/usr/bin/chflags")
                .arg("hidden")
                .arg(path)
                .status()
                .expect("chflags runs");
            assert!(done.success(), "chflags hidden failed");
        }
    });
    // The read takes the file's own bytes, not the resource fork's.
    assert!(is_good(&fx));
}

#[test]
fn a_sparse_file_of_a_terabyte_is_over_the_size_cap_and_is_not_read_whole() {
    needs_root_power!();
    let fx = fixture_with("sparse", |_, file| {
        let handle = fs::OpenOptions::new()
            .write(true)
            .open(file)
            .expect("the file opens");
        handle.set_len(1 << 40).expect("the file is made sparse");
    });
    let started = Instant::now();
    assert_eq!(outcome(&fx.files), Outcome::Untrusted(Reason::Size));
    assert!(started.elapsed() < Duration::from_secs(2));
}
