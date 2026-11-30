// SPDX-License-Identifier: AGPL-3.0-or-later
//! The extended access list of a file or folder on macOS (design section 4.1, V51; contract
//! section 4, "On macOS, the same holds for an extended access list").
//!
//! The mode bits do not show an extended access list, so the ownership test reads it through the
//! handle of the file or folder. libc does not bind the access-list calls for Apple, so they are
//! declared here, each one called from one `unsafe` block with a SAFETY comment. The permission
//! and tag values are those of `sys/acl.h`; the unit tests check each one against the system's own
//! `chmod +a` names, so a wrong value shows as a failed test.

use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;

/// The extended access list, the one the system keeps beside the mode (`ACL_TYPE_EXTENDED`).
const ACL_TYPE_EXTENDED: libc::c_int = 0x0000_0100;
/// The first entry of an access list, for `acl_get_entry`.
const ACL_FIRST_ENTRY: libc::c_int = 0;
/// The next entry of an access list, for `acl_get_entry`.
const ACL_NEXT_ENTRY: libc::c_int = -1;
/// An entry that allows the rights it names (`ACL_EXTENDED_ALLOW`).
const ACL_EXTENDED_ALLOW: libc::c_int = 1;
/// An entry that denies the rights it names (`ACL_EXTENDED_DENY`).
const ACL_EXTENDED_DENY: libc::c_int = 2;

/// The rights of one entry, as the system's own mask of them (`acl_permset_mask_t`).
pub type Rights = u64;

/// The rights of `acl_perm_t` that change nothing. Each is one bit.
pub const READ_DATA: Rights = 1 << 1;
pub const EXECUTE: Rights = 1 << 3;
pub const READ_ATTRIBUTES: Rights = 1 << 7;
pub const READ_EXTATTRIBUTES: Rights = 1 << 9;
pub const READ_SECURITY: Rights = 1 << 11;
pub const SYNCHRONIZE: Rights = 1 << 20;

/// The rights that change nothing: read (and list), execute (and search), read attributes, read
/// extended attributes, read security, and synchronize.
const READ_ONLY: Rights =
    READ_DATA | EXECUTE | READ_ATTRIBUTES | READ_EXTATTRIBUTES | READ_SECURITY | SYNCHRONIZE;

/// Whether `rights` holds a right that changes a file or folder. Design section 4.1 and contract
/// section 4 name eight: write (and add a file), append (and add a subfolder), delete, delete
/// child, write attributes, write extended attributes, write security, and change owner.
///
/// Every other bit that is not one of the read-only rights counts as one of them too. The system
/// keeps bits in an entry that `sys/acl.h` gives no name, and when it decides it reads two of them
/// as "all rights" and "every write right" (`KAUTH_ACE_GENERIC_ALL`, bit 21, and
/// `KAUTH_ACE_GENERIC_WRITE`, bit 23, of `sys/kauth.h`; contract section 4: "or a generic right that
/// includes one"). A bit the reader does not know is not let through.
pub fn gives_write(rights: Rights) -> bool {
    rights & !READ_ONLY != 0
}

/// An access list, as the system returns it.
type AclT = *mut c_void;
/// One entry of an access list.
type AclEntryT = *mut c_void;

// The functions of `sys/acl.h` and of `membership.h`, which the system's C library exports, with
// the signatures of those headers.
unsafe extern "C" {
    fn acl_get_fd_np(fd: libc::c_int, acl_type: libc::c_int) -> AclT;
    fn acl_get_entry(acl: AclT, entry_id: libc::c_int, entry: *mut AclEntryT) -> libc::c_int;
    fn acl_get_tag_type(entry: AclEntryT, tag: *mut libc::c_int) -> libc::c_int;
    fn acl_get_permset_mask_np(entry: AclEntryT, mask: *mut Rights) -> libc::c_int;
    fn acl_get_qualifier(entry: AclEntryT) -> *mut c_void;
    fn acl_free(object: *mut c_void) -> libc::c_int;
    fn mbr_uid_to_uuid(id: libc::uid_t, uuid: *mut u8) -> libc::c_int;
}

/// An access list that the system gave, freed once when it is dropped.
struct Acl(AclT);

impl Drop for Acl {
    fn drop(&mut self) {
        // SAFETY: `self.0` is an access list that `acl_get_fd_np` returned, and nothing else frees
        // it. The result is not needed: a failed free leaks memory and nothing else.
        let _ = unsafe { acl_free(self.0) };
    }
}

/// The identifier of a user or group, as the system's 16-byte form of it.
pub type Who = [u8; 16];

/// One entry of an access list. `who` is read only for an allow entry that gives a write right,
/// and is `None` for the others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// `ACL_EXTENDED_ALLOW` or `ACL_EXTENDED_DENY`, or another value the system added.
    pub tag: libc::c_int,
    /// The rights of the entry: every bit of the system's mask, with or without a name above.
    pub rights: Rights,
    /// Who the entry names, when it was read.
    pub who: Option<Who>,
}

/// The identifier of a user, as the system maps it. `Err` when the system cannot map it.
pub fn who_of_uid(uid: libc::uid_t) -> Result<Who, ()> {
    let mut who: Who = [0; 16];
    // SAFETY: `who` is 16 bytes, the size of a `uuid_t`, and lives for the call.
    let rc = unsafe { mbr_uid_to_uuid(uid, who.as_mut_ptr()) };
    if rc == 0 { Ok(who) } else { Err(()) }
}

/// The access list of `file`, read through its handle. `Ok(None)` when it has none.
fn read(file: &File) -> Result<Option<Acl>, ()> {
    let fd = file.as_raw_fd();
    // SAFETY: the descriptor is live for the call because `file` is borrowed.
    let acl = unsafe { acl_get_fd_np(fd, ACL_TYPE_EXTENDED) };
    if !acl.is_null() {
        return Ok(Some(Acl(acl)));
    }
    // A file with no access list gives a null list with `ENOENT`. Any other error is not known.
    match io::Error::last_os_error().raw_os_error() {
        Some(libc::ENOENT) => Ok(None),
        _ => Err(()),
    }
}

/// The tag of an entry.
fn tag_of(entry: AclEntryT) -> Result<libc::c_int, ()> {
    let mut tag: libc::c_int = 0;
    // SAFETY: `entry` is an entry of a live access list, and `tag` lives for the call.
    let rc = unsafe { acl_get_tag_type(entry, &mut tag) };
    if rc == 0 { Ok(tag) } else { Err(()) }
}

/// The rights of an entry: the whole mask the system keeps for it, so that a bit with no name in
/// this module is seen as well.
fn rights_of(entry: AclEntryT) -> Result<Rights, ()> {
    let mut mask: Rights = 0;
    // SAFETY: `entry` is an entry of a live access list, and `mask` is the 64-bit value the call
    // writes, which lives for the call.
    let rc = unsafe { acl_get_permset_mask_np(entry, &mut mask) };
    if rc == 0 { Ok(mask) } else { Err(()) }
}

/// The identifier of an entry, copied out of the system's memory, which is then freed.
fn who_of(entry: AclEntryT) -> Result<Who, ()> {
    // SAFETY: `entry` is an entry of a live access list. The call returns a new object or null.
    let qualifier = unsafe { acl_get_qualifier(entry) };
    if qualifier.is_null() {
        return Err(());
    }
    // SAFETY: the system gives a 16-byte identifier for each user and group entry, so the read of
    // 16 bytes stays inside it. `read_unaligned` needs no alignment of the pointer.
    let who = unsafe { std::ptr::read_unaligned(qualifier.cast::<Who>()) };
    // SAFETY: `qualifier` came from `acl_get_qualifier` above and is freed here, once.
    let _ = unsafe { acl_free(qualifier) };
    Ok(who)
}

/// Every entry of the access list of `file`, read through its handle. An empty list when there is
/// no list. An entry that gives a write right carries `who`. `Err` when the list cannot be read
/// in full.
pub fn entries(file: &File) -> Result<Vec<Entry>, ()> {
    let Some(acl) = read(file)? else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    let mut index = ACL_FIRST_ENTRY;
    loop {
        let mut entry: AclEntryT = std::ptr::null_mut();
        // SAFETY: `acl.0` is live for the call, and `entry` lives for the call.
        let rc = unsafe { acl_get_entry(acl.0, index, &mut entry) };
        if rc != 0 {
            // The list ends with `EINVAL` once every entry has been read.
            return match io::Error::last_os_error().raw_os_error() {
                Some(libc::EINVAL) => Ok(out),
                _ => Err(()),
            };
        }
        index = ACL_NEXT_ENTRY;
        let tag = tag_of(entry)?;
        if tag == ACL_EXTENDED_DENY {
            // A deny entry only takes rights away, so its rights are not read.
            out.push(Entry {
                tag,
                rights: 0,
                who: None,
            });
            continue;
        }
        let rights = rights_of(entry)?;
        let who = if tag == ACL_EXTENDED_ALLOW && gives_write(rights) {
            Some(who_of(entry)?)
        } else {
            None
        };
        out.push(Entry { tag, rights, who });
    }
}

/// Whether one entry breaks the rule of design 4.1: an allow entry that gives a write right to
/// anyone but one of `allowed`, or an entry of a kind the reader does not know.
pub fn breaks_the_rule(entry: &Entry, allowed: &[Who]) -> bool {
    match entry.tag {
        ACL_EXTENDED_DENY => false,
        ACL_EXTENDED_ALLOW => {
            gives_write(entry.rights) && !entry.who.is_some_and(|who| allowed.contains(&who))
        }
        _ => true,
    }
}

/// Whether every entry of `list` passes. `resolve` gives the system's identifier of a user, for each
/// uid of `allowed_uids`. An entry that gives a write right passes only for one of those users.
///
/// The identifiers are asked for only when an allow entry gives a write right. A file with no list,
/// or with entries that give no write right, is judged without asking the system anything, so a
/// user database that does not answer cannot make such a file untrusted.
fn list_passes(
    list: &[Entry],
    allowed_uids: &[libc::uid_t],
    resolve: &mut dyn FnMut(libc::uid_t) -> Result<Who, ()>,
) -> bool {
    let mut allowed: Option<Vec<Who>> = None;
    for entry in list {
        if entry.tag == ACL_EXTENDED_ALLOW && gives_write(entry.rights) && allowed.is_none() {
            let mut names = Vec::new();
            for uid in allowed_uids {
                match resolve(*uid) {
                    Ok(who) => names.push(who),
                    Err(()) => return false,
                }
            }
            allowed = Some(names);
        }
        if breaks_the_rule(entry, allowed.as_deref().unwrap_or(&[])) {
            return false;
        }
    }
    true
}

/// Whether the access list of `file` lets no one but root and `uid` write to it (contract section
/// 4: "no entry may give such a right to anyone but root"). A list that cannot be read in full is
/// not let through: the answer is `false`, which the status check reads as untrusted.
pub fn only_uid_writes(file: &File, uid: libc::uid_t) -> bool {
    match entries(file) {
        Ok(list) => list_passes(&list, &[0, uid], &mut who_of_uid),
        Err(()) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    /// A file of its own in the system's temporary folder, removed when dropped.
    struct TempFile(PathBuf);

    impl TempFile {
        fn new(tag: &str) -> Self {
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let path = std::env::temp_dir()
                .join(format!("wren-test-acl-{}-{n}-{tag}", std::process::id()));
            std::fs::write(&path, b"x").expect("the test file is made");
            Self(path)
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn chmod_acl(path: &Path, spec: &str) {
        let status = Command::new("/bin/chmod")
            .arg("+a")
            .arg(spec)
            .arg(path)
            .status()
            .expect("chmod runs");
        assert!(status.success(), "chmod +a {spec} failed");
    }

    fn open(path: &Path) -> File {
        File::open(path).expect("the file opens")
    }

    /// The effective user id of this process, for the entries that name it.
    fn own_uid() -> libc::uid_t {
        crate::system::effective_uid()
    }

    /// The account name of a user, as `chmod +a` takes it. The name is asked for at run time and is
    /// never written into the repository. `root` is the name of uid 0; the running user's name comes
    /// from `id -un`. Only those two are asked for.
    fn account_of(uid: libc::uid_t) -> String {
        if uid == 0 {
            return "root".to_owned();
        }
        assert_eq!(
            uid,
            own_uid(),
            "the tests name only root and the running user"
        );
        let out = Command::new("/usr/bin/id")
            .arg("-un")
            .output()
            .expect("id runs");
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    /// The eight rights of `acl_perm_t` that design section 4.1 names. The reader needs no name for
    /// them, because every right that is not read-only counts; the tests name them.
    const WRITE_DATA: Rights = 1 << 2;
    const DELETE: Rights = 1 << 4;
    const APPEND_DATA: Rights = 1 << 5;
    const DELETE_CHILD: Rights = 1 << 6;
    const WRITE_ATTRIBUTES: Rights = 1 << 8;
    const WRITE_EXTATTRIBUTES: Rights = 1 << 10;
    const WRITE_SECURITY: Rights = 1 << 12;
    const CHANGE_OWNER: Rights = 1 << 13;

    /// All eight together, for the entries of the tests.
    const WRITE_CLASS: Rights = WRITE_DATA
        | APPEND_DATA
        | DELETE
        | DELETE_CHILD
        | WRITE_ATTRIBUTES
        | WRITE_EXTATTRIBUTES
        | WRITE_SECURITY
        | CHANGE_OWNER;

    #[test]
    fn a_file_with_no_access_list_has_no_entries() {
        let file = TempFile::new("none");
        assert_eq!(entries(&open(&file.0)), Ok(Vec::new()));
        assert!(only_uid_writes(&open(&file.0), 4_242));
    }

    #[test]
    fn each_right_named_by_chmod_is_the_constant_this_module_uses() {
        // The names of `chmod +a`, each with the one constant it sets. A wrong constant fails here.
        let pairs = [
            ("read", READ_DATA),
            ("write", WRITE_DATA),
            ("append", APPEND_DATA),
            ("delete", DELETE),
            ("delete_child", DELETE_CHILD),
            ("readattr", READ_ATTRIBUTES),
            ("writeattr", WRITE_ATTRIBUTES),
            ("readextattr", READ_EXTATTRIBUTES),
            ("writeextattr", WRITE_EXTATTRIBUTES),
            ("readsecurity", READ_SECURITY),
            ("writesecurity", WRITE_SECURITY),
            ("chown", CHANGE_OWNER),
        ];
        for (name, expected) in pairs {
            let file = TempFile::new(name);
            chmod_acl(&file.0, &format!("everyone allow {name}"));
            let list = entries(&open(&file.0)).expect("the list is read");
            assert_eq!(list.len(), 1, "{name}");
            assert_eq!(list[0].tag, ACL_EXTENDED_ALLOW, "{name}");
            assert_eq!(list[0].rights, expected, "{name}");
        }
    }

    #[test]
    fn a_write_right_for_everyone_breaks_the_rule_and_a_read_right_does_not() {
        let file = TempFile::new("everyone-write");
        chmod_acl(&file.0, "everyone allow write");
        assert!(!only_uid_writes(&open(&file.0), 4_242));

        let read_only = TempFile::new("everyone-read");
        chmod_acl(&read_only.0, "everyone allow read");
        assert!(only_uid_writes(&open(&read_only.0), 4_242));
    }

    #[test]
    fn a_write_right_for_one_user_is_that_users_own_and_breaks_the_rule_for_others() {
        if own_uid() == 0 {
            // Under root the named user is root, which is always allowed: the root case is the next test.
            eprintln!("skipped: this test needs a normal user");
            return;
        }
        let file = TempFile::new("user-write");
        let own = own_uid();
        chmod_acl(&file.0, &format!("{} allow write", account_of(own)));
        // The user named in the entry may write: that is the owner's own grant.
        assert!(only_uid_writes(&open(&file.0), own));
        // Any other user may not.
        assert!(!only_uid_writes(&open(&file.0), own.wrapping_add(1)));
    }

    #[test]
    fn a_write_right_for_root_is_not_a_break() {
        let file = TempFile::new("root-write");
        chmod_acl(&file.0, &format!("{} allow write", account_of(0)));
        assert!(only_uid_writes(&open(&file.0), 4_242));
    }

    #[test]
    fn a_deny_entry_is_not_counted() {
        let file = TempFile::new("deny");
        chmod_acl(&file.0, "everyone deny write");
        assert!(only_uid_writes(&open(&file.0), 4_242));
    }

    fn entry(tag: libc::c_int, rights: Rights, who: Option<Who>) -> Entry {
        Entry { tag, rights, who }
    }

    #[test]
    fn the_names_of_users_are_asked_for_only_when_an_entry_gives_a_write_right() {
        let some = [9_u8; 16];
        let asked = std::cell::Cell::new(0);
        let mut resolve = |_: libc::uid_t| {
            asked.set(asked.get() + 1);
            Err(())
        };
        // No list, and lists with nothing that gives a write right to anyone: no name is needed, so
        // a system that cannot map a user does not make such a file untrusted.
        assert!(list_passes(&[], &[0, 501], &mut resolve));
        let harmless = [
            entry(ACL_EXTENDED_ALLOW, READ_DATA | EXECUTE, None),
            entry(ACL_EXTENDED_DENY, WRITE_CLASS, None),
        ];
        assert!(list_passes(&harmless, &[0, 501], &mut resolve));
        assert_eq!(asked.get(), 0);
        // An entry that gives a write right needs the names, and a name that cannot be mapped fails.
        let writes = [entry(ACL_EXTENDED_ALLOW, WRITE_DATA, Some(some))];
        assert!(!list_passes(&writes, &[0, 501], &mut resolve));
        assert!(asked.get() > 0);
        // An unknown kind of entry fails without a name.
        let asked_again = std::cell::Cell::new(0);
        let mut counting = |_: libc::uid_t| {
            asked_again.set(asked_again.get() + 1);
            Ok(some)
        };
        assert!(!list_passes(&[entry(7, 0, None)], &[0], &mut counting));
        assert_eq!(asked_again.get(), 0);
        // And with the names mapped, the entry of an allowed user passes.
        let mut mapped = |_: libc::uid_t| Ok(some);
        assert!(list_passes(&writes, &[0, 501], &mut mapped));
    }

    #[test]
    fn an_entry_of_a_kind_the_reader_does_not_know_breaks_the_rule_whatever_its_rights() {
        let root = [1_u8; 16];
        for tag in [0, 3, 4, -1, libc::c_int::MAX] {
            for rights in [0, READ_DATA, WRITE_DATA] {
                let entry = Entry {
                    tag,
                    rights,
                    who: Some(root),
                };
                assert!(
                    breaks_the_rule(&entry, &[root]),
                    "tag {tag}, rights {rights}"
                );
            }
        }
    }

    #[test]
    fn an_allow_entry_with_a_write_right_passes_only_for_a_name_that_is_allowed() {
        let root = [1_u8; 16];
        let other = [2_u8; 16];
        let allow = |rights, who| Entry {
            tag: ACL_EXTENDED_ALLOW,
            rights,
            who,
        };
        assert!(!breaks_the_rule(&allow(WRITE_DATA, Some(root)), &[root]));
        assert!(breaks_the_rule(&allow(WRITE_DATA, Some(other)), &[root]));
        // A write right whose name was not read does not pass.
        assert!(breaks_the_rule(&allow(WRITE_DATA, None), &[root]));
        for right in [
            WRITE_DATA,
            APPEND_DATA,
            DELETE,
            DELETE_CHILD,
            WRITE_ATTRIBUTES,
            WRITE_EXTATTRIBUTES,
            WRITE_SECURITY,
            CHANGE_OWNER,
        ] {
            assert!(
                breaks_the_rule(&allow(right, Some(other)), &[root]),
                "{right}"
            );
        }
        for right in [
            READ_DATA,
            EXECUTE,
            READ_ATTRIBUTES,
            READ_EXTATTRIBUTES,
            READ_SECURITY,
            SYNCHRONIZE,
        ] {
            assert!(!breaks_the_rule(&allow(right, None), &[root]), "{right}");
        }
        let deny = Entry {
            tag: ACL_EXTENDED_DENY,
            rights: WRITE_CLASS,
            who: None,
        };
        assert!(!breaks_the_rule(&deny, &[root]));
    }

    // The calls that put a list on a file from the system's stored form of it. Only the tests use
    // them: the tray never changes a list.
    unsafe extern "C" {
        fn acl_copy_int(buf: *const c_void) -> AclT;
        fn acl_set_fd_np(fd: libc::c_int, acl: AclT, acl_type: libc::c_int) -> libc::c_int;
    }

    /// The identifier of the group `everyone`, which every Mac has.
    const EVERYONE: Who = [
        0xab, 0xcd, 0xef, 0xab, 0xcd, 0xef, 0xab, 0xcd, 0xef, 0xab, 0xcd, 0xef, 0, 0, 0, 0x0c,
    ];

    /// Gives `path` a list of one allow entry for everyone whose rights word is `rights`, bit for
    /// bit. `chmod` and the list calls of the C library refuse the bits that have no name, so the
    /// list is made in the system's stored form (`kauth_filesec`, big-endian): the magic number, an
    /// empty owner and group, one entry, no flags, then the entry's identifier, its kind and its
    /// rights.
    fn set_raw_entry_for_everyone(path: &Path, rights: u32) {
        let mut stored = Vec::new();
        stored.extend_from_slice(&0x012c_c16d_u32.to_be_bytes());
        stored.extend_from_slice(&[0; 32]);
        stored.extend_from_slice(&1_u32.to_be_bytes());
        stored.extend_from_slice(&0_u32.to_be_bytes());
        stored.extend_from_slice(&EVERYONE);
        stored.extend_from_slice(&1_u32.to_be_bytes());
        stored.extend_from_slice(&rights.to_be_bytes());
        // SAFETY: `stored` is a whole stored list of one entry, and it lives for the call.
        let acl = unsafe { acl_copy_int(stored.as_ptr().cast()) };
        assert!(!acl.is_null(), "the stored list is taken");
        let acl = Acl(acl);
        let file = open(path);
        // SAFETY: the descriptor is live for the call, and `acl.0` is the live list made above.
        let rc = unsafe { acl_set_fd_np(file.as_raw_fd(), acl.0, ACL_TYPE_EXTENDED) };
        assert_eq!(rc, 0, "the list is set");
    }

    /// The rights bits that have no name in `sys/acl.h`. The system reads two of them as "all
    /// rights" and "every write right" when it decides (`KAUTH_ACE_GENERIC_ALL` and
    /// `KAUTH_ACE_GENERIC_WRITE` of `sys/kauth.h`).
    const GENERIC_ALL: u32 = 1 << 21;
    const GENERIC_WRITE: u32 = 1 << 23;

    #[test]
    fn a_generic_write_right_on_a_real_file_breaks_the_rule() {
        for rights in [GENERIC_WRITE, GENERIC_ALL] {
            let file = TempFile::new("generic");
            set_raw_entry_for_everyone(&file.0, rights);
            let list = entries(&open(&file.0)).expect("the list is read");
            assert_eq!(list.len(), 1, "{rights:#x}");
            assert_eq!(list[0].tag, ACL_EXTENDED_ALLOW, "{rights:#x}");
            assert_eq!(list[0].rights, Rights::from(rights), "{rights:#x}");
            assert!(
                !only_uid_writes(&open(&file.0), 4_242),
                "an entry with the rights {rights:#x} for everyone passed"
            );
        }
    }

    #[test]
    fn a_right_the_reader_has_no_name_for_counts_as_a_write_right() {
        let root = [1_u8; 16];
        let other = [2_u8; 16];
        let reads = READ_DATA
            | EXECUTE
            | READ_ATTRIBUTES
            | READ_EXTATTRIBUTES
            | READ_SECURITY
            | SYNCHRONIZE;
        for bit in 0..Rights::BITS {
            let right: Rights = 1 << bit;
            let entry = Entry {
                tag: ACL_EXTENDED_ALLOW,
                rights: right,
                who: Some(other),
            };
            assert_eq!(
                breaks_the_rule(&entry, &[root]),
                right & reads == 0,
                "bit {bit}"
            );
            // The same right for root is root's own.
            let roots = Entry {
                who: Some(root),
                ..entry
            };
            assert!(!breaks_the_rule(&roots, &[root]), "bit {bit}");
        }
    }

    #[test]
    fn a_folder_with_a_write_entry_breaks_the_rule() {
        let dir = std::env::temp_dir().join(format!("wren-test-acl-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).expect("the folder is made");
        chmod_acl(&dir, "everyone allow add_file");
        let answer = only_uid_writes(&open(&dir), 4_242);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!answer);
    }
}
