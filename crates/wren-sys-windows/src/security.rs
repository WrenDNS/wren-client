// SPDX-License-Identifier: AGPL-3.0-or-later
//! Owners, access lists and tokens of the notice files on Windows (design sections 4.1, 4.2 and 4.3).
//! The owner and the access list are read from the open handle, never by name. The tokens give this
//! process's user (the presence file's owner) and whether it is elevated. Each `unsafe` block is one
//! call, and each has a SAFETY comment.

use std::ffi::c_void;
use std::fs::File;
use std::mem::zeroed;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use std::slice;

use windows_sys::Win32::Foundation::{HANDLE, HLOCAL, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    GetSecurityInfo, SE_FILE_OBJECT, SetSecurityInfo,
};
use windows_sys::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, GetLengthSid, GetTokenInformation, OWNER_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, PSID, TOKEN_ELEVATION, TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TOKEN_USER,
    TokenElevation, TokenUser,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// The owner and the access list of an object, as bytes copied out of the system's memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Security {
    /// The owner's SID, in binary form.
    pub owner: Vec<u8>,
    /// The access list in binary form, or `None` when the object has no access list at all.
    pub dacl: Option<Vec<u8>>,
}

/// Frees the security descriptor the system allocates for `GetSecurityInfo`, when it goes out of scope.
struct Descriptor(PSECURITY_DESCRIPTOR);

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: the descriptor came from `GetSecurityInfo`, which allocates it with `LocalAlloc`, and
        // nothing else frees it. The result of the free is not needed.
        unsafe {
            LocalFree(self.0 as HLOCAL);
        }
    }
}

/// The owner, and the access list when `with_dacl` is set, of an open handle (design 4.1 steps 3 and 6).
/// Needs the read-control right on the handle. `None` when the system does not give them.
fn read_security(file: &File, with_dacl: bool) -> Option<Security> {
    let mut info = OWNER_SECURITY_INFORMATION;
    if with_dacl {
        info |= DACL_SECURITY_INFORMATION;
    }
    let mut owner: PSID = null_mut();
    let mut dacl: *mut ACL = null_mut();
    let dacl_out: *mut *mut ACL = if with_dacl { &mut dacl } else { null_mut() };
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: the handle is live for the call. The out-pointers are valid for the call (or null, where
    // the information is not asked for), and the system writes them only on success. The owner and the
    // access list point into `descriptor`, which `Descriptor` frees after the bytes are copied out below.
    let status = unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            info,
            &mut owner,
            null_mut(),
            dacl_out,
            null_mut(),
            &mut descriptor,
        )
    };
    let guard = Descriptor(descriptor);
    if status != 0 || owner.is_null() {
        return None;
    }
    // SAFETY: `owner` is a SID the system returned in `descriptor`, which lives until `guard` drops
    // after this copy. `GetLengthSid` reads only the SID's own header and sub-authorities.
    let owner_bytes = unsafe {
        let length = GetLengthSid(owner) as usize;
        slice::from_raw_parts(owner.cast::<u8>(), length).to_vec()
    };
    let dacl_bytes = if dacl.is_null() {
        None
    } else {
        // SAFETY: `dacl` is an access list in `descriptor`. Its header gives its size, which the system
        // made, and the bytes of that size are in memory until `guard` drops after this copy.
        Some(unsafe {
            let size = usize::from((*dacl).AclSize);
            slice::from_raw_parts(dacl.cast::<u8>(), size).to_vec()
        })
    };
    drop(guard);
    Some(Security {
        owner: owner_bytes,
        dacl: dacl_bytes,
    })
}

/// The owner and the access list of an open handle, as bytes.
pub fn security_of(file: &File) -> Option<Security> {
    read_security(file, true)
}

/// The owner of an open handle, as bytes.
pub fn owner_of(file: &File) -> Option<Vec<u8>> {
    read_security(file, false).map(|security| security.owner)
}

/// Sets the owner of an open handle to `sid`. Needs the write-owner right on the handle. Used only by an
/// elevated process, which makes the folder and the file the user's own (design 4.2, the lead's choice).
pub fn set_owner(file: &File, sid: &[u8]) -> bool {
    // SAFETY: the handle is live for the call. `sid` is a SID in binary form and lives for the call; the
    // system reads it and does not write it. No access list is set (null).
    let status = unsafe {
        SetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            sid.as_ptr().cast_mut().cast::<c_void>(),
            null_mut(),
            null(),
            null(),
        )
    };
    status == 0
}

/// A process token, closed when it goes out of scope.
fn open_token(process: HANDLE) -> Option<OwnedHandle> {
    let mut token: HANDLE = null_mut();
    // SAFETY: `process` is a live process handle or the pseudo handle of this process, and `token` is
    // written by the call only on success.
    let ok = unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) };
    if ok == 0 {
        return None;
    }
    // SAFETY: the call succeeded, so `token` is a new handle that nothing else holds. The new owner
    // closes it.
    Some(unsafe { OwnedHandle::from_raw_handle(token) })
}

/// The bytes of one class of token information, in a buffer of 64-bit words so that the structures in
/// it are aligned. `None` when the system gives no answer.
fn token_info(token: &OwnedHandle, class: TOKEN_INFORMATION_CLASS) -> Option<Vec<u64>> {
    let raw = token.as_raw_handle();
    let mut needed = 0_u32;
    // SAFETY: a null buffer of zero length is the documented way to ask for the size; the call writes
    // only the size. It fails with the size requested, which is what this call wants.
    unsafe {
        GetTokenInformation(raw, class, null_mut(), 0, &mut needed);
    }
    if needed == 0 {
        return None;
    }
    let words = (needed as usize).div_ceil(8);
    let mut buffer = vec![0_u64; words];
    // SAFETY: `buffer` holds `words * 8 >= needed` bytes and lives for the call, so the system writes
    // inside it.
    let ok = unsafe {
        GetTokenInformation(
            raw,
            class,
            buffer.as_mut_ptr().cast::<c_void>(),
            needed,
            &mut needed,
        )
    };
    (ok != 0).then_some(buffer)
}

/// The user SID of a token, in binary form.
fn user_sid_of_token(token: &OwnedHandle) -> Option<Vec<u8>> {
    let buffer = token_info(token, TokenUser)?;
    // SAFETY: the buffer begins with a `TOKEN_USER` that the system wrote, aligned for it. Its SID is
    // inside the same buffer, which lives until the copy below is done.
    unsafe {
        let user = buffer.as_ptr().cast::<TOKEN_USER>();
        let sid = (*user).User.Sid;
        if sid.is_null() {
            return None;
        }
        let length = GetLengthSid(sid) as usize;
        Some(slice::from_raw_parts(sid.cast::<u8>(), length).to_vec())
    }
}

/// The user SID of this process, in binary form.
pub fn current_user_sid() -> Option<Vec<u8>> {
    // SAFETY: the pseudo handle of this process is always valid to pass.
    let token = open_token(unsafe { GetCurrentProcess() })?;
    user_sid_of_token(&token)
}

/// The user SID of a process, from its token, when this process may read it (design 4.3). `process`
/// is a live handle of the process.
pub fn user_sid_of_process(process: HANDLE) -> Option<Vec<u8>> {
    let token = open_token(process)?;
    user_sid_of_token(&token)
}

/// Whether this process runs with an elevated token (design 4.2, 5.5). `false` when the system does not
/// say.
pub fn is_elevated() -> bool {
    // SAFETY: the pseudo handle of this process is always valid to pass.
    let Some(token) = open_token(unsafe { GetCurrentProcess() }) else {
        return false;
    };
    // SAFETY: `TOKEN_ELEVATION` is a plain C struct, and the zero value is valid for it.
    let mut elevation: TOKEN_ELEVATION = unsafe { zeroed() };
    let mut returned = 0_u32;
    let size = std::mem::size_of::<TOKEN_ELEVATION>() as u32;
    // SAFETY: `elevation` lives for the call and is `size` bytes, which the system writes inside.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast::<c_void>(),
            size,
            &mut returned,
        )
    };
    ok != 0 && elevation.TokenIsElevated != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_current_user_sid_is_a_well_formed_sid_of_the_nt_authority_or_a_domain_one() {
        let sid = current_user_sid().expect("this process has a token");
        assert_eq!(sid[0], 1, "revision 1");
        assert_eq!(
            sid.len(),
            8 + 4 * usize::from(sid[1]),
            "the length is the count of sub-authorities"
        );
        assert!(sid[1] >= 1);
    }

    /// The access list that the system's own parser gives for `sddl`, copied out as the reader copies
    /// one from a handle. `None` for no list at all (a null list, which is everyone's).
    fn dacl_of(sddl: &str) -> Option<Vec<u8>> {
        use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
        use windows_sys::Win32::Security::{ACL, GetSecurityDescriptorDacl};
        let text: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
        let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: `text` is NUL-terminated and lives for the call; the system allocates `descriptor`,
        // which is freed below.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                1,
                &mut descriptor,
                null_mut(),
            )
        };
        assert!(ok != 0, "the test's access list text parses: {sddl}");
        let mut present = 0;
        let mut defaulted = 0;
        let mut dacl: *mut ACL = null_mut();
        // SAFETY: `descriptor` is the one made above, and the out-pointers are valid for the call.
        let ok = unsafe {
            GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted)
        };
        let bytes = if ok == 0 || present == 0 || dacl.is_null() {
            None
        } else {
            // SAFETY: `dacl` is a list in `descriptor`, whose header gives its size; the bytes are alive
            // until `descriptor` is freed below, and are copied before that.
            Some(unsafe {
                let size = usize::from((*dacl).AclSize);
                slice::from_raw_parts(dacl.cast::<u8>(), size).to_vec()
            })
        };
        // SAFETY: `descriptor` was allocated by the system above and is freed once, here.
        unsafe {
            LocalFree(descriptor as HLOCAL);
        }
        bytes
    }

    /// Whether the access list of `sddl` passes the rule, with SYSTEM as the owner.
    fn passes_with_system_owner(sddl: &str) -> bool {
        crate::acl::holder_passes(&crate::acl::system_sid(), dacl_of(sddl).as_deref())
    }

    #[test]
    fn the_agents_own_access_lists_of_the_plan_pass_the_ownership_rule() {
        // The strings of the plan (design 4.1 and 11.2): the parent and the public folder.
        assert!(passes_with_system_owner(
            "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1200a0;;;BU)"
        ));
        assert!(passes_with_system_owner(
            "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1200a9;;;BU)(A;OIIO;FR;;;BU)"
        ));
    }

    #[test]
    fn a_write_right_for_an_ordinary_holder_fails_whichever_trustee_holds_it() {
        let holders = [
            "BU",
            "AU",
            "WD",
            "IU",
            "S-1-5-5-1-2",
            "S-1-5-21-1-2-3-1001",
            "S-1-5-32-1000",
        ];
        let rights = [
            "FW", "FA", "GW", "GA", "WD", "WO", "0x10000", "0x2", "0x4", "0x10", "0x40", "0x100",
            "0x200",
        ];
        for holder in holders {
            for right in rights {
                let sddl = format!("D:P(A;;{right};;;{holder})");
                assert!(!passes_with_system_owner(&sddl), "{sddl} must fail");
            }
        }
    }

    #[test]
    fn an_inherit_only_entry_or_a_deny_entry_with_a_write_right_passes() {
        assert!(passes_with_system_owner(
            "D:P(A;OIIO;FW;;;BU)(A;;0x1200a9;;;BU)"
        ));
        assert!(passes_with_system_owner(
            "D:P(D;;FW;;;BU)(A;;0x1200a9;;;BU)"
        ));
    }

    #[test]
    fn a_trusted_writer_may_hold_a_write_right() {
        assert!(passes_with_system_owner("D:P(A;;FA;;;BA)"));
        assert!(passes_with_system_owner("D:P(A;;FA;;;SY)"));
        assert!(passes_with_system_owner(
            "D:P(A;;FA;;;S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464)"
        ));
    }

    #[test]
    fn an_object_entry_with_a_write_right_for_users_fails() {
        assert!(!passes_with_system_owner("D:P(OA;;FW;;;BU)"));
    }

    #[test]
    fn a_missing_access_list_fails() {
        assert!(dacl_of("O:SY").is_none(), "no list at all");
        assert!(!passes_with_system_owner("O:SY"));
    }

    #[test]
    fn the_elevation_query_answers_without_an_error() {
        // The answer depends on the run; the query itself must not fail or panic.
        let _ = is_elevated();
    }
}
