// SPDX-License-Identifier: AGPL-3.0-or-later
//! Stops every tray of the program before the installer replaces or removes it (design 5.3).
//!
//! The order is the one design 5.3 gives. Each session that runs a tray has its stop event
//! `\Sessions\<n>\BaseNamedObjects\Wren.Stop` opened without following a link, checked for its
//! owner (the user of that session), and signalled. Then the installer waits up to 10 seconds
//! for the trays to end. A tray still running after that is ended by process, and only when its
//! image, read on the handle, is the installed program. Nothing is ended by name alone.
//!
//! The tray's exit code is 0 when it stops cleanly, and the watcher ends with a clean stop too,
//! so the terminate fallback uses 0 as well: the watcher does not start a new tray after it.

use std::ffi::c_void;
use std::time::{Duration, Instant};

use crate::Failure;

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::System::Threading::NtOpenEvent;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree, UNICODE_STRING};
use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
use windows_sys::Win32::Security::{
    EqualSid, GetTokenInformation, OWNER_SECURITY_INFORMATION, PSID, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::GetLongPathNameW;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::RemoteDesktop::{ProcessIdToSessionId, WTSQueryUserToken};
use windows_sys::Win32::System::Threading::{
    EVENT_MODIFY_STATE, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    QueryFullProcessImageNameW, SetEvent, Sleep, TerminateProcess,
};

/// How long the trays get to end after the stop event (design 5.3).
const STOP_WAIT: Duration = Duration::from_secs(10);
/// How often the trays are looked for while waiting.
const POLL: Duration = Duration::from_millis(200);
/// How many times the fallback ends the processes that are still running.
const TERMINATE_ROUNDS: u32 = 5;
/// The longest image path read, in characters.
const PATH_CHARS: usize = 1024;

/// `READ_CONTROL`: the owner of the event is read on its handle.
const READ_CONTROL: u32 = 0x0002_0000;
/// `OBJ_CASE_INSENSITIVE` and `OBJ_DONT_REPARSE` (a link is not followed, design 5.3, V46).
const OBJ_CASE_INSENSITIVE: u32 = 0x0000_0040;
const OBJ_DONT_REPARSE: u32 = 0x0000_1000;

/// Stops the trays of `program`, the installed `wren.exe` (design 5.3). Fails when a tray is still
/// running after the fallback.
pub fn stop_all(program: &str) -> Result<(), Failure> {
    let program = program.to_lowercase();
    if !program.ends_with("\\wren.exe") || !program.as_bytes().get(1).is_some_and(|b| *b == b':') {
        return Err(Failure::at(line!(), 0));
    }
    if trays(&program)?.is_empty() {
        return Ok(());
    }
    // Signal the stop event of every session that runs a tray (design 5.3, V21).
    let mut sessions: Vec<u32> = trays(&program)?
        .iter()
        .filter_map(|pid| session_of(*pid))
        .collect();
    sessions.sort_unstable();
    sessions.dedup();
    for session in sessions {
        signal_stop_event(session);
    }
    if wait_until_stopped(&program, STOP_WAIT)? {
        return Ok(());
    }
    // The fallback: end the processes that are still running, but only the installed program.
    for _ in 0..TERMINATE_ROUNDS {
        for pid in trays(&program)? {
            terminate(pid, &program);
        }
        if wait_until_stopped(&program, Duration::from_secs(2))? {
            return Ok(());
        }
    }
    Err(Failure::at(line!(), 0))
}

/// Waits until no process of the program runs, up to `limit`. `Ok(true)` when none is left.
fn wait_until_stopped(program: &str, limit: Duration) -> Result<bool, Failure> {
    let start = Instant::now();
    loop {
        if trays(program)?.is_empty() {
            return Ok(true);
        }
        if start.elapsed() >= limit {
            return Ok(false);
        }
        // SAFETY: Sleep takes a plain millisecond count and has no other effect here.
        unsafe { Sleep(POLL.as_millis() as u32) };
    }
}

/// The process ids whose image is `program` (lower case, as the caller passes it).
fn trays(program: &str) -> Result<Vec<u32>, Failure> {
    // SAFETY: a process snapshot with no process id: all processes. Closed below.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot.is_null() || snapshot as isize == -1 {
        return Err(Failure::at(line!(), 0));
    }
    let mut found = Vec::new();
    // A process named wren.exe whose image cannot be read is not known to be no tray. The stop then
    // cannot be shown to have worked, so the action fails and the installer rolls back (design 5.3).
    let mut unreadable = false;
    // SAFETY: PROCESSENTRY32W is plain data for which all-zero bytes are a valid value.
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    // SAFETY: the snapshot is live and the entry has its size set, as the API requires.
    let mut more = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
    while more {
        let pid = entry.th32ProcessID;
        match image_of(pid) {
            Some(image) => {
                if image == program {
                    found.push(pid);
                }
            }
            None => unreadable |= exe_name(&entry) == "wren.exe",
        }
        // SAFETY: the same snapshot and entry as above.
        more = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
    }
    // SAFETY: the snapshot came from CreateToolhelp32Snapshot and is closed once.
    unsafe { CloseHandle(snapshot) };
    if unreadable {
        return Err(Failure::at(line!(), 0));
    }
    Ok(found)
}

/// The executable's file name of a snapshot entry, lower case.
fn exe_name(entry: &PROCESSENTRY32W) -> String {
    let end = entry
        .szExeFile
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(entry.szExeFile.len());
    String::from_utf16_lossy(&entry.szExeFile[..end]).to_lowercase()
}

/// The image path of a process, lower case, when it can be read.
fn image_of(pid: u32) -> Option<String> {
    // SAFETY: a query-only handle; closed below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return None;
    }
    let image = image_on(process);
    // SAFETY: the handle came from OpenProcess and is closed once.
    unsafe { CloseHandle(process) };
    image
}

/// The image path read on an open process handle, lower case.
fn image_on(process: HANDLE) -> Option<String> {
    let mut buffer = vec![0u16; PATH_CHARS];
    let mut length = PATH_CHARS as u32;
    // SAFETY: the buffer holds `length` characters and stays alive for the call.
    let ok = unsafe { QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut length) };
    if ok == 0 {
        return None;
    }
    buffer.truncate(length as usize);
    let text = String::from_utf16(&buffer).ok()?;
    // The kernel may report the 8.3 form of the path (PROGRA~1): both sides are compared in long form.
    Some(long_path(&text).unwrap_or(text).to_lowercase())
}

/// The long form of a path, when Windows can give it.
fn long_path(path: &str) -> Option<String> {
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut buffer = vec![0u16; PATH_CHARS];
    // SAFETY: the input is a NUL-terminated wide string and the buffer holds PATH_CHARS characters;
    // both live for the call.
    let n = unsafe { GetLongPathNameW(wide.as_ptr(), buffer.as_mut_ptr(), PATH_CHARS as u32) };
    if n == 0 || n as usize >= PATH_CHARS {
        return None;
    }
    String::from_utf16(&buffer[..n as usize]).ok()
}

/// The session a process runs in.
fn session_of(pid: u32) -> Option<u32> {
    let mut session = 0u32;
    // SAFETY: the out pointer is valid for one u32.
    let ok = unsafe { ProcessIdToSessionId(pid, &mut session) };
    (ok != 0).then_some(session)
}

/// Ends one process when its image, read on the same handle, is `program`. Exit code 0: a clean
/// end, so the watcher does not start the tray again (design 5.3).
fn terminate(pid: u32, program: &str) {
    // SAFETY: a handle with query and terminate rights only; closed below.
    let process = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
            0,
            pid,
        )
    };
    if process.is_null() {
        return;
    }
    if image_on(process).is_some_and(|image| image == program) {
        // SAFETY: the handle has the terminate right.
        unsafe { TerminateProcess(process, 0) };
    }
    // SAFETY: the handle came from OpenProcess and is closed once.
    unsafe { CloseHandle(process) };
}

/// Opens the stop event of `session` and signals it, when its owner is the session's user
/// (design 5.3). Any other result leaves it alone; the caller then falls back to ending processes.
fn signal_stop_event(session: u32) {
    let Some(event) = open_stop_event(session) else {
        return;
    };
    if owner_is_session_user(event, session) {
        // SAFETY: the handle was opened with the modify right.
        unsafe { SetEvent(event) };
    }
    // SAFETY: the handle came from NtOpenEvent and is closed once.
    unsafe { CloseHandle(event) };
}

/// Opens `\Sessions\<n>\BaseNamedObjects\Wren.Stop` with `OBJ_DONT_REPARSE`, so a link under the
/// name is not followed (design 5.3, V46). `NtOpenEvent` fails for an object that is not an event,
/// so the type is checked by the open itself.
fn open_stop_event(session: u32) -> Option<HANDLE> {
    let name: Vec<u16> = format!("\\Sessions\\{session}\\BaseNamedObjects\\Wren.Stop")
        .encode_utf16()
        .collect();
    let byte_length = (name.len() * 2) as u16;
    let object_name = UNICODE_STRING {
        Length: byte_length,
        MaximumLength: byte_length,
        Buffer: name.as_ptr() as *mut u16,
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: std::ptr::null_mut(),
        ObjectName: &object_name,
        Attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
        SecurityDescriptor: std::ptr::null(),
        SecurityQualityOfService: std::ptr::null(),
    };
    let mut event: HANDLE = std::ptr::null_mut();
    // SAFETY: the name, the attributes and the out pointer are valid for the call.
    let status = unsafe { NtOpenEvent(&mut event, EVENT_MODIFY_STATE | READ_CONTROL, &attributes) };
    (status >= 0 && !event.is_null()).then_some(event)
}

/// Whether the event's owner is the user of `session`. The user's token gives the SID; any failure
/// is "not the user", which leaves the event unsignalled.
fn owner_is_session_user(event: HANDLE, session: u32) -> bool {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the out pointer is valid; the token is closed below when it was opened.
    if unsafe { WTSQueryUserToken(session, &mut token) } == 0 {
        return false;
    }
    let same = user_sid_matches_owner(token, event);
    // SAFETY: the token came from WTSQueryUserToken and is closed once.
    unsafe { CloseHandle(token) };
    same
}

fn user_sid_matches_owner(token: HANDLE, event: HANDLE) -> bool {
    let mut needed = 0u32;
    // SAFETY: a size query with no buffer; the call reports the size needed.
    unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed) };
    if needed == 0 {
        return false;
    }
    // A buffer of pointer-sized words keeps the TOKEN_USER structure aligned.
    let words = (needed as usize).div_ceil(std::mem::size_of::<usize>());
    let mut buffer = vec![0usize; words];
    let mut returned = 0u32;
    // SAFETY: the buffer is at least `needed` bytes and stays alive for the call.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr() as *mut c_void,
            needed,
            &mut returned,
        )
    };
    if ok == 0 {
        return false;
    }
    // SAFETY: the buffer now holds a TOKEN_USER written by the call.
    let user_sid: PSID = unsafe { (*(buffer.as_ptr() as *const TOKEN_USER)).User.Sid };

    let mut owner: PSID = std::ptr::null_mut();
    let mut descriptor: *mut c_void = std::ptr::null_mut();
    // SAFETY: the out pointers are valid; the descriptor is freed below.
    let status = unsafe {
        GetSecurityInfo(
            event,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut descriptor,
        )
    };
    // SAFETY: EqualSid reads two valid SIDs: the owner from the descriptor, the user from the token buffer.
    let same = status == 0 && !owner.is_null() && unsafe { EqualSid(owner, user_sid) } != 0;
    if !descriptor.is_null() {
        // SAFETY: GetSecurityInfo allocated the descriptor with LocalAlloc; freed once.
        unsafe { LocalFree(descriptor) };
    }
    same
}
