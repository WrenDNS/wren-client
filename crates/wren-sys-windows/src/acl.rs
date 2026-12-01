// SPDX-License-Identifier: AGPL-3.0-or-later
//! The access-list rules of the ownership test on Windows (design section 4.1, steps 3 and 6;
//! contract section 4, "Rules for any reader").
//!
//! The rules are decided here over the bytes of an access list (an ACL as the system lays it out in
//! memory), so every rule is a unit test that needs no system call. The native layer reads the owner
//! and the access list of an open handle and passes their bytes in.
//!
//! The rule, as the design states it for the status file and its folder:
//! - the owner SID is SYSTEM or Administrators;
//! - the access list exists;
//! - an entry that is inherit-only is skipped, and so is a deny entry (it can only take rights away);
//! - an allow entry that gives any write-class right is allowed only for SYSTEM, Administrators or
//!   TrustedInstaller;
//! - an entry of a type the reader does not know fails the test.
//!
//! Stricter than the design's list of write rights, on purpose (the same choice as the macOS layer,
//! design 4.1 and V51): a right that this module does not name as read-only counts as a write right,
//! so a bit the system gives a meaning this module does not know is not let through.

/// The entry types of `winnt.h` that allow rights (`ACCESS_ALLOWED_*`).
const ALLOWED_TYPES: [u8; 4] = [0x00, 0x05, 0x09, 0x0B];
/// The entry types of `winnt.h` that deny rights (`ACCESS_DENIED_*`).
const DENIED_TYPES: [u8; 4] = [0x01, 0x06, 0x0A, 0x0C];
/// The object entry types, which carry object type GUIDs after the mask when their flags say so.
const OBJECT_TYPES: [u8; 4] = [0x05, 0x06, 0x0B, 0x0C];
/// The object flag of a GUID of the object type (`ACE_OBJECT_TYPE_PRESENT`).
const OBJECT_TYPE_PRESENT: u32 = 0x1;
/// The object flag of a GUID of the inherited object type (`ACE_INHERITED_OBJECT_TYPE_PRESENT`).
const INHERITED_OBJECT_TYPE_PRESENT: u32 = 0x2;
/// The flag of an entry that does not apply to this object (`INHERIT_ONLY_ACE`).
const INHERIT_ONLY: u8 = 0x08;
/// The size of a GUID inside an object entry.
const GUID_LEN: usize = 16;
/// The header of an access list: revision, padding, size, count, padding.
const ACL_HEADER_LEN: usize = 8;
/// The header of an entry: type, flags, size.
const ACE_HEADER_LEN: usize = 4;
/// A SID has at most this many sub-authorities.
const MAX_SUB_AUTHORITIES: usize = 15;

/// The read-only rights that change nothing: read data (and list a folder), read extended attributes,
/// execute (and traverse), read attributes, read control, synchronize, and the two generic reads and
/// the generic execute.
const READ_ONLY: u32 = 0x0000_0001
    | 0x0000_0008
    | 0x0000_0020
    | 0x0000_0080
    | 0x0002_0000
    | 0x0010_0000
    | 0x2000_0000
    | 0x8000_0000;

/// Whether `mask` holds a right that changes the object: anything that is not read-only. The named
/// write rights of design section 4.1 are among them (write data or add a file, append or add a
/// subfolder, write extended attributes, write attributes, delete child, delete, write DAC, write
/// owner), and so are the generic write and all rights, and every bit with no name in this module.
pub fn gives_write(mask: u32) -> bool {
    mask & !READ_ONLY != 0
}

/// The kind of an entry, as far as the reader knows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// An entry that allows its rights.
    Allow,
    /// An entry that denies its rights.
    Deny,
    /// An entry of a type this module does not know.
    Unknown,
}

/// One entry of an access list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ace {
    /// Allow, deny or unknown.
    pub kind: Kind,
    /// The inherit-only flag: the entry does not apply to this object.
    pub inherit_only: bool,
    /// The access mask. Zero for an unknown entry, whose layout is not read.
    pub mask: u32,
    /// The SID of the entry, in its binary form. Empty for an unknown entry.
    pub sid: Vec<u8>,
}

/// The binary form of a SID under the NT authority (authority 5) with these sub-authorities. The
/// revision is 1 and the count is the number of sub-authorities.
pub fn sid_of(sub_authorities: &[u32]) -> Vec<u8> {
    let mut sid = vec![1, sub_authorities.len() as u8, 0, 0, 0, 0, 0, 5];
    for part in sub_authorities {
        sid.extend_from_slice(&part.to_le_bytes());
    }
    sid
}

/// The SYSTEM account, `S-1-5-18`.
pub fn system_sid() -> Vec<u8> {
    sid_of(&[18])
}

/// The Administrators group, `S-1-5-32-544`.
pub fn administrators_sid() -> Vec<u8> {
    sid_of(&[32, 544])
}

/// The TrustedInstaller service, `S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464`.
pub fn trusted_installer_sid() -> Vec<u8> {
    sid_of(&[
        80,
        956_008_885,
        3_418_522_649,
        1_831_038_044,
        1_853_292_631,
        2_271_478_464,
    ])
}

/// Whether an owner is SYSTEM or Administrators (design section 4.1, steps 3 and 6).
pub fn owner_is_trusted(owner: &[u8]) -> bool {
    owner == system_sid() || owner == administrators_sid()
}

/// Whether an allow entry may give write rights: SYSTEM, Administrators or TrustedInstaller (design
/// section 4.1, steps 3 and 6).
pub fn writer_is_trusted(sid: &[u8]) -> bool {
    sid == system_sid() || sid == administrators_sid() || sid == trusted_installer_sid()
}

/// The length of the SID at the start of `bytes`, when it is a well-formed SID: revision 1, at most
/// 15 sub-authorities, and all of its bytes present.
fn sid_len(bytes: &[u8]) -> Option<usize> {
    let (&revision, rest) = bytes.split_first()?;
    let &count = rest.first()?;
    let count = usize::from(count);
    if revision != 1 || count > MAX_SUB_AUTHORITIES {
        return None;
    }
    let len = 8 + 4 * count;
    (bytes.len() >= len).then_some(len)
}

/// A little-endian `u16` at `at`, when the bytes are there.
fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    let pair: [u8; 2] = bytes.get(at..at.checked_add(2)?)?.try_into().ok()?;
    Some(u16::from_le_bytes(pair))
}

/// A little-endian `u32` at `at`, when the bytes are there.
fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    let quad: [u8; 4] = bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_le_bytes(quad))
}

/// One entry, from its type, its flags and its bytes (header included). `None` when the entry is not
/// laid out as its type says, so the whole list is refused.
fn parse_ace(ace_type: u8, flags: u8, ace: &[u8]) -> Option<Ace> {
    let inherit_only = flags & INHERIT_ONLY != 0;
    let kind = if ALLOWED_TYPES.contains(&ace_type) {
        Kind::Allow
    } else if DENIED_TYPES.contains(&ace_type) {
        Kind::Deny
    } else {
        return Some(Ace {
            kind: Kind::Unknown,
            inherit_only,
            mask: 0,
            sid: Vec::new(),
        });
    };
    let mask = u32_at(ace, 4)?;
    let sid_at = if OBJECT_TYPES.contains(&ace_type) {
        let object_flags = u32_at(ace, 8)?;
        let mut at = 12;
        if object_flags & OBJECT_TYPE_PRESENT != 0 {
            at += GUID_LEN;
        }
        if object_flags & INHERITED_OBJECT_TYPE_PRESENT != 0 {
            at += GUID_LEN;
        }
        at
    } else {
        8
    };
    let sid = ace.get(sid_at..)?;
    let len = sid_len(sid)?;
    Some(Ace {
        kind,
        inherit_only,
        mask,
        sid: sid[..len].to_vec(),
    })
}

/// The entries of an access list given as its bytes. `None` when the list is not laid out as an
/// access list: a size that is not the length of the bytes given, a count that the entries do not
/// fill, or an entry that does not fit or is malformed. Opaque data after a callback's SID is not read.
pub fn parse(acl: &[u8]) -> Option<Vec<Ace>> {
    let size = usize::from(u16_at(acl, 2)?);
    let count = usize::from(u16_at(acl, 4)?);
    if size < ACL_HEADER_LEN || size > acl.len() {
        return None;
    }
    let acl = &acl[..size];
    let mut entries = Vec::new();
    let mut at = ACL_HEADER_LEN;
    for _ in 0..count {
        let ace_type = *acl.get(at)?;
        let flags = *acl.get(at + 1)?;
        let len = usize::from(u16_at(acl, at + 2)?);
        if len < ACE_HEADER_LEN || at.checked_add(len)? > size {
            return None;
        }
        entries.push(parse_ace(ace_type, flags, &acl[at..at + len])?);
        at += len;
    }
    (at == size).then_some(entries)
}

/// Whether every entry passes the rule of section 4.1 (see the module notes). `trusted` says whether
/// an allow entry's SID may hold a write right.
pub fn list_passes(entries: &[Ace], trusted: &dyn Fn(&[u8]) -> bool) -> bool {
    entries.iter().all(|ace| match ace.kind {
        Kind::Unknown => false,
        _ if ace.inherit_only => true,
        Kind::Deny => true,
        Kind::Allow => !gives_write(ace.mask) || trusted(&ace.sid),
    })
}

/// The ownership test of section 4.1 (steps 3 and 6) over the bytes read from a handle: the owner is
/// SYSTEM or Administrators, the access list exists, it parses, and every entry passes. `dacl` is
/// `None` when the object has no access list at all.
pub fn holder_passes(owner: &[u8], dacl: Option<&[u8]>) -> bool {
    let Some(dacl) = dacl else {
        return false;
    };
    let Some(entries) = parse(dacl) else {
        return false;
    };
    owner_is_trusted(owner) && list_passes(&entries, &writer_is_trusted)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Builtin Users group, `S-1-5-32-545`.
    fn users_sid() -> Vec<u8> {
        sid_of(&[32, 545])
    }

    /// The rights the design names as write-class, one bit each (design section 4.1).
    const NAMED_WRITE_RIGHTS: [u32; 10] = [
        0x0000_0002, // FILE_WRITE_DATA (and add a file)
        0x0000_0004, // FILE_APPEND_DATA (and add a subdirectory)
        0x0000_0010, // FILE_WRITE_EA
        0x0000_0040, // FILE_DELETE_CHILD
        0x0000_0100, // FILE_WRITE_ATTRIBUTES
        0x0001_0000, // DELETE
        0x0004_0000, // WRITE_DAC
        0x0008_0000, // WRITE_OWNER
        0x4000_0000, // GENERIC_WRITE
        0x1000_0000, // GENERIC_ALL
    ];

    /// Rights with no name in this module, and the system's access-system-security and
    /// maximum-allowed bits. All count as write.
    const UNNAMED_OR_SPECIAL: [u32; 4] = [0x0000_0200, 0x0000_0400, 0x0100_0000, 0x0200_0000];

    /// SIDs that an ordinary user's token can hold. None may hold a write right.
    fn ordinary_holders() -> Vec<Vec<u8>> {
        vec![
            users_sid(),
            sid_of(&[11]),                            // Authenticated Users
            sid_of(&[4]),                             // Interactive
            sid_of(&[5, 1_234_567_890, 987_654_321]), // a logon session
            vec![1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0], // Everyone, S-1-1-0
            sid_of(&[21, 111_111_111, 222_222_222, 333_333_333, 1001]), // a user of the computer
            sid_of(&[32, 1000]),                      // a local group
        ]
    }

    /// An entry of the simple form: type, flags, mask and SID, with its header.
    fn ace(ace_type: u8, flags: u8, mask: u32, sid: &[u8]) -> Vec<u8> {
        let len = 8 + sid.len();
        let mut bytes = vec![ace_type, flags];
        bytes.extend_from_slice(&(len as u16).to_le_bytes());
        bytes.extend_from_slice(&mask.to_le_bytes());
        bytes.extend_from_slice(sid);
        bytes
    }

    /// An object entry, with the GUIDs that its flags name.
    fn object_ace(ace_type: u8, flags: u8, mask: u32, object_flags: u32, sid: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&mask.to_le_bytes());
        body.extend_from_slice(&object_flags.to_le_bytes());
        if object_flags & OBJECT_TYPE_PRESENT != 0 {
            body.extend_from_slice(&[0x11; GUID_LEN]);
        }
        if object_flags & INHERITED_OBJECT_TYPE_PRESENT != 0 {
            body.extend_from_slice(&[0x22; GUID_LEN]);
        }
        body.extend_from_slice(sid);
        let len = 4 + body.len();
        let mut bytes = vec![ace_type, flags];
        bytes.extend_from_slice(&(len as u16).to_le_bytes());
        bytes.extend_from_slice(&body);
        bytes
    }

    /// An access list of these entries, with its header.
    fn acl(entries: &[Vec<u8>]) -> Vec<u8> {
        let body: Vec<u8> = entries.concat();
        let size = (ACL_HEADER_LEN + body.len()) as u16;
        let mut bytes = vec![2, 0];
        bytes.extend_from_slice(&size.to_le_bytes());
        bytes.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        bytes.extend_from_slice(&[0, 0]);
        bytes.extend_from_slice(&body);
        bytes
    }

    /// Whether a list passes with SYSTEM as the owner.
    fn passes(bytes: &[u8]) -> bool {
        holder_passes(&system_sid(), Some(bytes))
    }

    #[test]
    fn every_named_write_right_is_a_write_and_the_read_rights_are_not() {
        for right in NAMED_WRITE_RIGHTS.iter().chain(UNNAMED_OR_SPECIAL.iter()) {
            assert!(gives_write(*right), "{right:#x} must count as a write");
        }
        for right in [
            0x1,
            0x8,
            0x20,
            0x80,
            0x2_0000,
            0x10_0000,
            0x8000_0000,
            0x2000_0000,
        ] {
            assert!(!gives_write(right), "{right:#x} is a read right");
        }
        assert!(!gives_write(0), "no rights is not a write");
        // The Users entries of the agent's own list (design 4.1): read and list, and traverse.
        assert!(!gives_write(0x0012_00a9));
        assert!(!gives_write(0x0012_00a0));
    }

    #[test]
    fn a_plain_allow_entry_with_any_write_right_fails_for_each_ordinary_holder() {
        for holder in ordinary_holders() {
            for right in NAMED_WRITE_RIGHTS.iter().chain(UNNAMED_OR_SPECIAL.iter()) {
                let list = acl(&[ace(0x00, 0, *right, &holder)]);
                assert!(!passes(&list), "{holder:?} with {right:#x} must fail");
            }
        }
    }

    #[test]
    fn an_allow_entry_with_only_read_rights_passes_for_every_holder() {
        for holder in ordinary_holders() {
            assert!(passes(&acl(&[ace(0x00, 0, 0x0012_00a9, &holder)])));
            assert!(passes(&acl(&[ace(0x00, 0, 0x0012_00a0, &holder)])));
        }
    }

    #[test]
    fn a_generic_write_or_generic_all_fails_for_an_ordinary_holder_and_passes_for_a_trusted_one() {
        for mask in [0x4000_0000_u32, 0x1000_0000] {
            assert!(!passes(&acl(&[ace(0x00, 0, mask, &users_sid())])));
            for trusted in [system_sid(), administrators_sid(), trusted_installer_sid()] {
                assert!(passes(&acl(&[ace(0x00, 0, mask, &trusted)])));
            }
        }
    }

    #[test]
    fn the_trusted_writers_may_hold_every_write_right() {
        for trusted in [system_sid(), administrators_sid(), trusted_installer_sid()] {
            for right in NAMED_WRITE_RIGHTS.iter().chain(UNNAMED_OR_SPECIAL.iter()) {
                assert!(passes(&acl(&[ace(0x00, 0, *right, &trusted)])));
            }
        }
    }

    #[test]
    fn an_entry_that_is_inherit_only_is_skipped_for_every_write_right() {
        for holder in ordinary_holders() {
            for right in NAMED_WRITE_RIGHTS {
                let list = acl(&[ace(0x00, INHERIT_ONLY, right, &holder)]);
                assert!(
                    passes(&list),
                    "inherit-only {right:#x} for {holder:?} must pass"
                );
            }
        }
    }

    #[test]
    fn a_deny_entry_is_skipped_for_every_write_right() {
        for holder in ordinary_holders() {
            for right in NAMED_WRITE_RIGHTS {
                let list = acl(&[ace(0x01, 0, right, &holder)]);
                assert!(passes(&list), "deny {right:#x} for {holder:?} must pass");
            }
        }
    }

    #[test]
    fn an_entry_of_a_type_the_reader_does_not_know_fails_even_when_inherit_only() {
        for unknown in [0x02_u8, 0x03, 0x04, 0x07, 0x08, 0x11] {
            assert!(!passes(&acl(&[ace(unknown, 0, 0x0012_00a9, &users_sid())])));
            assert!(!passes(&acl(&[ace(
                unknown,
                INHERIT_ONLY,
                0,
                &users_sid()
            )])));
        }
    }

    #[test]
    fn an_object_entry_is_read_past_its_guids_and_judged_by_its_sid() {
        for object_flags in [0, OBJECT_TYPE_PRESENT, INHERITED_OBJECT_TYPE_PRESENT, 3] {
            let bad = acl(&[object_ace(0x05, 0, 0x2, object_flags, &users_sid())]);
            assert!(
                !passes(&bad),
                "object flags {object_flags} with write must fail"
            );
            let good = acl(&[object_ace(0x05, 0, 0x2, object_flags, &system_sid())]);
            assert!(
                passes(&good),
                "object flags {object_flags} for SYSTEM must pass"
            );
            let deny = acl(&[object_ace(0x06, 0, 0x2, object_flags, &users_sid())]);
            assert!(passes(&deny));
        }
    }

    #[test]
    fn a_callback_entry_is_judged_by_its_sid_and_its_opaque_data_is_not_read() {
        let mut callback = ace(0x09, 0, 0x2, &users_sid());
        callback.extend_from_slice(&[0xAA; 12]);
        let len = callback.len() as u16;
        callback[2..4].copy_from_slice(&len.to_le_bytes());
        assert!(!passes(&acl(&[callback])));
        let mut for_system = ace(0x09, 0, 0x2, &system_sid());
        for_system.extend_from_slice(&[0xBB; 4]);
        let len = for_system.len() as u16;
        for_system[2..4].copy_from_slice(&len.to_le_bytes());
        assert!(passes(&acl(&[for_system])));
    }

    #[test]
    fn one_bad_entry_fails_the_whole_list_wherever_it_is() {
        let good = [
            ace(0x00, 0, 0x0012_00a9, &users_sid()),
            ace(0x00, 0, 0x001f_01ff, &system_sid()),
            ace(0x00, 0, 0x001f_01ff, &administrators_sid()),
        ];
        assert!(passes(&acl(&good)));
        let bad = ace(0x00, 0, 0x2, &users_sid());
        for at in 0..=good.len() {
            let mut list = good.to_vec();
            list.insert(at, bad.clone());
            assert!(
                !passes(&acl(&list)),
                "a bad entry at {at} must fail the list"
            );
        }
    }

    #[test]
    fn the_agents_own_list_of_design_4_1_passes() {
        // SYSTEM and Administrators full; Users read and list; Users read as inherit-only.
        let list = acl(&[
            ace(0x00, 0x03, 0x001f_01ff, &system_sid()),
            ace(0x00, 0x03, 0x001f_01ff, &administrators_sid()),
            ace(0x00, 0x00, 0x0012_00a9, &users_sid()),
            ace(0x00, INHERIT_ONLY | 0x03, 0x0012_00a9, &users_sid()),
        ]);
        assert!(passes(&list));
    }

    #[test]
    fn a_missing_list_and_an_owner_other_than_system_or_administrators_fail() {
        let good = acl(&[ace(0x00, 0, 0x001f_01ff, &system_sid())]);
        assert!(!holder_passes(&system_sid(), None));
        assert!(holder_passes(&system_sid(), Some(&good)));
        assert!(holder_passes(&administrators_sid(), Some(&good)));
        assert!(!holder_passes(&trusted_installer_sid(), Some(&good)));
        assert!(!holder_passes(&users_sid(), Some(&good)));
        let own_user = sid_of(&[21, 111_111_111, 222_222_222, 333_333_333, 1001]);
        assert!(!holder_passes(&own_user, Some(&good)));
    }

    #[test]
    fn an_empty_list_is_a_list_with_no_entries_and_passes() {
        assert_eq!(parse(&acl(&[])), Some(Vec::new()));
        assert!(holder_passes(&system_sid(), Some(&acl(&[]))));
    }

    #[test]
    fn a_malformed_list_is_refused_and_never_read_past_its_end() {
        let good = acl(&[ace(0x00, 0, 0x001f_01ff, &system_sid())]);
        // A size larger than the bytes, and one smaller than the header.
        let mut big = good.clone();
        big[2..4].copy_from_slice(&200_u16.to_le_bytes());
        assert_eq!(parse(&big), None);
        let mut small = good.clone();
        small[2..4].copy_from_slice(&4_u16.to_le_bytes());
        assert_eq!(parse(&small), None);
        // A count that the entries do not fill, and a count of zero with an entry present.
        let mut count = good.clone();
        count[4..6].copy_from_slice(&2_u16.to_le_bytes());
        assert_eq!(parse(&count), None);
        let mut none = good.clone();
        none[4..6].copy_from_slice(&0_u16.to_le_bytes());
        assert_eq!(parse(&none), None);
        // An entry shorter than its header, and one longer than the list.
        assert_eq!(parse(&acl(&[vec![0, 0, 3, 0]])), None);
        let mut long = good.clone();
        long[10..12].copy_from_slice(&200_u16.to_le_bytes());
        assert_eq!(parse(&long), None);
        // A SID with more sub-authorities than the bytes give, one with a revision other than 1,
        // and one with 16 sub-authorities.
        let mut short_sid = vec![1, 3, 0, 0, 0, 0, 0, 5];
        short_sid.extend_from_slice(&[1, 0, 0, 0]);
        assert_eq!(parse(&acl(&[ace(0x00, 0, 0x2, &short_sid)])), None);
        let mut revision = system_sid();
        revision[0] = 2;
        assert_eq!(parse(&acl(&[ace(0x00, 0, 0x2, &revision)])), None);
        let mut many = vec![1, 16, 0, 0, 0, 0, 0, 5];
        many.extend_from_slice(&[0; 64]);
        assert_eq!(parse(&acl(&[ace(0x00, 0, 0x2, &many)])), None);
        // No bytes at all, and a list cut short.
        assert_eq!(parse(&[]), None);
        assert_eq!(parse(&good[..good.len() - 1]), None);
        assert!(!holder_passes(&system_sid(), Some(&good[..6])));
    }

    #[test]
    fn the_well_known_sids_are_the_binary_forms_of_their_names() {
        assert_eq!(system_sid(), [1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0]);
        assert_eq!(
            administrators_sid(),
            [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 32, 2, 0, 0]
        );
        assert_eq!(
            users_sid(),
            [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 33, 2, 0, 0]
        );
        assert_eq!(trusted_installer_sid().len(), 8 + 4 * 6);
        assert_eq!(&trusted_installer_sid()[..8], &[1, 6, 0, 0, 0, 0, 0, 5]);
        assert!(writer_is_trusted(&trusted_installer_sid()));
        assert!(!owner_is_trusted(&trusted_installer_sid()));
    }

    #[test]
    fn a_sid_with_a_trailing_byte_is_compared_as_its_whole_length() {
        let mut longer = system_sid();
        longer.push(0);
        assert!(!writer_is_trusted(&longer));
        assert!(!owner_is_trusted(&longer));
    }

    #[test]
    fn a_sid_that_only_looks_like_a_trusted_one_is_not_trusted_as_owner_or_as_writer() {
        let mut other_installer = trusted_installer_sid();
        let last = other_installer.len() - 1;
        other_installer[last] ^= 1;
        let look_alikes = [
            sid_of(&[18, 0]),            // SYSTEM's number with one more part
            sid_of(&[32]),               // the built-in domain itself
            sid_of(&[32, 544, 0]),       // Administrators with one more part
            sid_of(&[32, 545]),          // Users
            sid_of(&[32, 547]),          // Power Users
            sid_of(&[21, 1, 2, 3, 544]), // an account of a domain whose last part is 544
            sid_of(&[21, 1, 2, 3, 500]), // the built-in administrator account: a user, not the group
            sid_of(&[21, 1, 2, 3, 512]), // the administrators of a domain
            sid_of(&[19]),               // the local service
            sid_of(&[20]),               // the network service
            sid_of(&[80, 956_008_885, 3_418_522_649, 1_831_038_044, 1_853_292_631]), // the installer, cut
            other_installer,                                        // another service
            vec![1, 1, 0, 0, 0, 0, 0, 1, 18, 0, 0, 0],              // 18 under another authority
            vec![1, 2, 0, 0, 0, 0, 0, 1, 32, 0, 0, 0, 32, 2, 0, 0], // 32-544 under another authority
            vec![1, 1, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0],               // the creator owner
            vec![1, 1, 0, 0, 0, 0, 0, 3, 4, 0, 0, 0],               // the owner rights
            vec![1, 1, 0, 0, 0, 0, 0, 16, 0, 0x40, 0, 0],           // the system integrity label
            vec![1, 0, 0, 0, 0, 0, 0, 5],                           // the authority with no parts
        ];
        let good = acl(&[ace(0x00, 0, 0x001f_01ff, &system_sid())]);
        for sid in &look_alikes {
            assert!(!owner_is_trusted(sid), "{sid:?} as owner");
            assert!(!writer_is_trusted(sid), "{sid:?} as writer");
            assert!(!holder_passes(sid, Some(&good)), "{sid:?} owns a good list");
            for ace_type in ALLOWED_TYPES {
                let list = if OBJECT_TYPES.contains(&ace_type) {
                    acl(&[object_ace(ace_type, 0, 0x2, 0, sid)])
                } else {
                    acl(&[ace(ace_type, 0, 0x2, sid)])
                };
                assert!(!passes(&list), "{sid:?} writes by type {ace_type:#x}");
            }
        }
    }
}
