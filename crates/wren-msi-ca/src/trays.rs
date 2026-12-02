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
//!
//! The outcome goes to the installer's log, one line for the trays that ended after the stop
//! event and one for the trays the fallback ended, each with the process ids.

use std::ffi::c_void;
use std::time::{Duration, Instant};

use crate::Failure;

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::System::Threading::NtOpenEvent;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INVALID_PARAMETER, ERROR_NOT_ALL_ASSIGNED, GetLastError, HANDLE, LUID,
    LocalFree, STILL_ACTIVE, UNICODE_STRING,
};
use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, EqualSid, GetTokenInformation, LUID_AND_ATTRIBUTES,
    LookupPrivilegeValueW, OWNER_SECURITY_INFORMATION, PSID, SE_DEBUG_NAME, SE_PRIVILEGE_ENABLED,
    TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::GetLongPathNameW;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::RemoteDesktop::{ProcessIdToSessionId, WTSQueryUserToken};
use windows_sys::Win32::System::Threading::{
    EVENT_MODIFY_STATE, GetCurrentProcess, GetExitCodeProcess, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, QueryFullProcessImageNameW, SetEvent,
    Sleep, TerminateProcess,
};

/// How long the trays get to end after the stop event (design 5.3).
const STOP_WAIT: Duration = Duration::from_secs(10);
/// How often the trays are looked for while waiting.
const POLL: Duration = Duration::from_millis(200);
/// How many times the fallback ends the processes that are still running.
const TERMINATE_ROUNDS: u32 = 5;
/// The longest image path read, in characters.
const PATH_CHARS: usize = 1024;
/// The exit code Windows gives for a process that still runs (STILL_ACTIVE, 259).
const STILL_RUNNING: u32 = STILL_ACTIVE as u32;

/// `READ_CONTROL`: the owner of the event is read on its handle.
const READ_CONTROL: u32 = 0x0002_0000;
/// `OBJ_CASE_INSENSITIVE` and `OBJ_DONT_REPARSE` (a link is not followed, design 5.3, V46).
const OBJ_CASE_INSENSITIVE: u32 = 0x0000_0040;
const OBJ_DONT_REPARSE: u32 = 0x0000_1000;

/// Stops the trays of `program`, the installed `wren.exe` (design 5.3). Fails when a tray is still
/// running after the fallback. `log` writes one line to the installer's log.
pub fn stop_all(program: &str, log: &dyn Fn(&str)) -> Result<(), Failure> {
    let program = program.to_lowercase();
    if !program.ends_with("\\wren.exe") || !program.as_bytes().get(1).is_some_and(|b| *b == b':') {
        return Err(Failure::at(line!(), 0));
    }
    // The action runs as SYSTEM, whose token holds the debug privilege but does not have it on.
    // With it on, the image of a tray of any user can be read. This is best effort: without it the
    // rule of `trays` still holds, and a live wren.exe that cannot be read fails the action.
    match enable_debug_privilege() {
        Ok(()) => log("stop: debug privilege on"),
        Err(code) => log(&format!(
            "stop: debug privilege not on, error {code}; going on without it"
        )),
    }
    let before = trays(&program, log)?;
    if before.is_empty() {
        log("stop: no tray runs");
        return Ok(());
    }
    // Signal the stop event of every session that runs a tray (design 5.3, V21).
    let mut sessions: Vec<u32> = before.iter().filter_map(|pid| session_of(*pid)).collect();
    sessions.sort_unstable();
    sessions.dedup();
    for session in sessions {
        signal_stop_event(session);
    }
    let left = wait_until_stopped(&program, STOP_WAIT, log)?;
    let gentle: Vec<u32> = before
        .iter()
        .copied()
        .filter(|pid| !left.contains(pid))
        .collect();
    log(&outcome_line(&gentle, "ended after the stop event"));
    if left.is_empty() {
        return Ok(());
    }
    // The fallback: end the processes that are still running, but only the installed program.
    for _ in 0..TERMINATE_ROUNDS {
        for pid in trays(&program, log)? {
            terminate(pid, &program);
        }
        if wait_until_stopped(&program, Duration::from_secs(2), log)?.is_empty() {
            log(&outcome_line(&left, "ended by the fallback"));
            return Ok(());
        }
    }
    log(&outcome_line(
        &trays(&program, log)?,
        "still running after the fallback",
    ));
    Err(Failure::at(line!(), 0))
}

/// One line of the installer's log about the stop: how many trays, what became of them, and
/// their process ids.
fn outcome_line(pids: &[u32], what: &str) -> String {
    let mut line = format!("stop: {} tray(s) {what}", pids.len());
    if !pids.is_empty() {
        let ids: Vec<String> = pids.iter().map(u32::to_string).collect();
        line.push_str(", process ids ");
        line.push_str(&ids.join(" "));
    }
    line
}

/// Waits until no process of the program runs, up to `limit`. Gives the processes still running
/// at the end: none when all have ended.
fn wait_until_stopped(
    program: &str,
    limit: Duration,
    log: &dyn Fn(&str),
) -> Result<Vec<u32>, Failure> {
    let start = Instant::now();
    loop {
        let running = trays(program, log)?;
        if running.is_empty() || start.elapsed() >= limit {
            return Ok(running);
        }
        // SAFETY: Sleep takes a plain millisecond count and has no other effect here.
        unsafe { Sleep(POLL.as_millis() as u32) };
    }
}

/// What one look at a process found.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Look {
    /// The process runs and this is its image path, lower case.
    Image(String),
    /// The process has ended, or ended while it was looked at. It is no tray any more.
    Ended,
    /// The process may still run, but the step named failed with this Win32 error code.
    Unreadable(Step, u32),
}

/// The step of a look that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// The process could not be opened.
    Open,
    /// The process was opened, but its image could not be read.
    Image,
}

/// The process ids whose image is `program` (lower case, as the caller passes it).
fn trays(program: &str, log: &dyn Fn(&str)) -> Result<Vec<u32>, Failure> {
    // SAFETY: a process snapshot with no process id: all processes. Closed below.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot.is_null() || snapshot as isize == -1 {
        // SAFETY: GetLastError only reads the error code of this thread, right after the call.
        return Err(Failure::at(line!(), i64::from(unsafe { GetLastError() })));
    }
    let mut found = Vec::new();
    // A live process named wren.exe whose image cannot be read is not known to be no tray. The
    // stop then cannot be shown to have worked, so the action fails and the installer rolls back
    // (design 5.3). A process that has ended is no tray and does not count: a tray that ends after
    // the stop event can still be in the snapshot for a moment.
    let mut unreadable: Option<(u32, Step, u32)> = None;
    // SAFETY: PROCESSENTRY32W is plain data for which all-zero bytes are a valid value.
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    // SAFETY: the snapshot is live and the entry has its size set, as the API requires.
    let mut more = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
    while more {
        let pid = entry.th32ProcessID;
        match look(pid) {
            Look::Image(image) => {
                if image == program {
                    found.push(pid);
                }
            }
            Look::Ended => {}
            Look::Unreadable(step, code) => {
                if unreadable.is_none() && exe_name(&entry) == "wren.exe" {
                    unreadable = Some((pid, step, code));
                }
            }
        }
        // SAFETY: the same snapshot and entry as above.
        more = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
    }
    // SAFETY: the snapshot came from CreateToolhelp32Snapshot and is closed once.
    unsafe { CloseHandle(snapshot) };
    // Each case fails at its own line, with the Win32 error code of the step that failed.
    match unreadable {
        None => Ok(found),
        Some((pid, Step::Open, code)) => {
            log(&format!(
                "stop: process {pid} named wren.exe runs and cannot be opened, error {code}"
            ));
            Err(Failure::at(line!(), i64::from(code)))
        }
        Some((pid, Step::Image, code)) => {
            log(&format!(
                "stop: process {pid} named wren.exe runs and its image cannot be read, error {code}"
            ));
            Err(Failure::at(line!(), i64::from(code)))
        }
    }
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

/// Looks at one process: its image path, or that it has ended, or the step that failed.
fn look(pid: u32) -> Look {
    // SAFETY: a query-only handle; closed below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        // SAFETY: GetLastError only reads the error code of this thread, right after the call.
        return after_failed_open(unsafe { GetLastError() });
    }
    let image = image_on(process);
    // The exit state is read after the image, so a process that ended during the read is seen.
    let exit = exit_code(process);
    // SAFETY: the handle came from OpenProcess and is closed once.
    unsafe { CloseHandle(process) };
    on_handle(image, exit)
}

/// What a failed open of a process means. Windows gives ERROR_INVALID_PARAMETER for a process id
/// that names no process any more: the process has ended. Any other error (access denied above
/// all) leaves a process that may run and cannot be inspected.
fn after_failed_open(error: u32) -> Look {
    if error == ERROR_INVALID_PARAMETER {
        Look::Ended
    } else {
        Look::Unreadable(Step::Open, error)
    }
}

/// What a look on an open handle found, from the image read (the path or the Win32 error) and the
/// exit code (the code or the Win32 error). A process that has ended is no tray, whatever the
/// image read gave. A process whose exit state cannot be read counts as running.
fn on_handle(image: Result<String, u32>, exit: Result<u32, u32>) -> Look {
    match (exit, image) {
        (Ok(code), _) if code != STILL_RUNNING => Look::Ended,
        (_, Ok(path)) => Look::Image(path),
        (_, Err(error)) => Look::Unreadable(Step::Image, error),
    }
}

/// The exit code of a process, read on an open handle: STILL_ACTIVE while it runs.
fn exit_code(process: HANDLE) -> Result<u32, u32> {
    let mut code = 0u32;
    // SAFETY: the handle is open with a query right and the out pointer is valid for one u32.
    if unsafe { GetExitCodeProcess(process, &mut code) } == 0 {
        // SAFETY: GetLastError only reads the error code of this thread, right after the call.
        return Err(unsafe { GetLastError() });
    }
    Ok(code)
}

/// The image path read on an open process handle, lower case, or the Win32 error code.
fn image_on(process: HANDLE) -> Result<String, u32> {
    let mut buffer = vec![0u16; PATH_CHARS];
    let mut length = PATH_CHARS as u32;
    // SAFETY: the buffer holds `length` characters and stays alive for the call.
    let ok = unsafe { QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut length) };
    if ok == 0 {
        // SAFETY: GetLastError only reads the error code of this thread, right after the call.
        return Err(unsafe { GetLastError() });
    }
    buffer.truncate(length as usize);
    // A path that is not valid UTF-16 cannot be the program's path; it is reported with code 0.
    let text = String::from_utf16(&buffer).map_err(|_| 0u32)?;
    // The kernel may report the 8.3 form of the path (PROGRA~1): both sides are compared in long form.
    Ok(long_path(&text).unwrap_or(text).to_lowercase())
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

/// Switches on the debug privilege in the token of this process, when the token holds it. Gives
/// the Win32 error code when it could not be switched on. The deferred action runs in a process
/// of its own that the installer starts for custom actions, so nothing else of the installer
/// gets the privilege from this.
fn enable_debug_privilege() -> Result<(), u32> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the pseudo handle of this process needs no closing; the token is closed below.
    let opened = unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )
    };
    if opened == 0 {
        // SAFETY: GetLastError only reads the error code of this thread, right after the call.
        return Err(unsafe { GetLastError() });
    }
    let outcome = enable_debug_on(token);
    // SAFETY: the token came from OpenProcessToken and is closed once.
    unsafe { CloseHandle(token) };
    outcome
}

fn enable_debug_on(token: HANDLE) -> Result<(), u32> {
    let mut luid = LUID {
        LowPart: 0,
        HighPart: 0,
    };
    // SAFETY: the name is a NUL-terminated constant and the out pointer is valid for one LUID.
    if unsafe { LookupPrivilegeValueW(std::ptr::null(), SE_DEBUG_NAME, &mut luid) } == 0 {
        // SAFETY: GetLastError only reads the error code of this thread, right after the call.
        return Err(unsafe { GetLastError() });
    }
    let wanted = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES {
            Luid: luid,
            Attributes: SE_PRIVILEGE_ENABLED,
        }],
    };
    // SAFETY: the token is open with the adjust right; the new state lives for the call and no
    // previous state is asked for.
    let ok = unsafe {
        AdjustTokenPrivileges(
            token,
            0,
            &wanted,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    // The call also succeeds when the token does not hold the privilege; the error code then says
    // ERROR_NOT_ALL_ASSIGNED.
    // SAFETY: GetLastError only reads the error code of this thread, right after the call.
    let error = unsafe { GetLastError() };
    if ok == 0 || error == ERROR_NOT_ALL_ASSIGNED {
        return Err(error);
    }
    Ok(())
}

/// The session a process runs in.
fn session_of(pid: u32) -> Option<u32> {
    let mut session = 0u32;
    // SAFETY: the out pointer is valid for one u32.
    let ok = unsafe { ProcessIdToSessionId(pid, &mut session) };
    (ok != 0).then_some(session)
}

/// Ends one process when it still runs and its image, read on the same handle, is `program`. Exit
/// code 0: a clean end, so the watcher does not start the tray again (design 5.3).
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
    if on_handle(image_on(process), exit_code(process)) == Look::Image(program.to_string()) {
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

#[cfg(test)]
mod tests {
    use super::*;

    const ACCESS_DENIED: u32 = 5;
    const PARTIAL_COPY: u32 = 299;

    #[test]
    fn a_process_that_is_gone_at_open_is_no_tray() {
        assert_eq!(after_failed_open(ERROR_INVALID_PARAMETER), Look::Ended);
    }

    #[test]
    fn a_refused_open_is_a_process_that_cannot_be_inspected() {
        assert_eq!(
            after_failed_open(ACCESS_DENIED),
            Look::Unreadable(Step::Open, ACCESS_DENIED)
        );
    }

    #[test]
    fn a_process_that_has_ended_is_no_tray_whatever_the_image_read_gave() {
        assert_eq!(on_handle(Err(PARTIAL_COPY), Ok(0)), Look::Ended);
        assert_eq!(on_handle(Ok("c:\\x\\wren.exe".into()), Ok(1)), Look::Ended);
    }

    #[test]
    fn a_live_process_gives_its_image_or_the_error_of_the_read() {
        assert_eq!(
            on_handle(Ok("c:\\x\\wren.exe".into()), Ok(STILL_RUNNING)),
            Look::Image("c:\\x\\wren.exe".into())
        );
        assert_eq!(
            on_handle(Err(PARTIAL_COPY), Ok(STILL_RUNNING)),
            Look::Unreadable(Step::Image, PARTIAL_COPY)
        );
    }

    #[test]
    fn a_process_whose_exit_state_cannot_be_read_counts_as_running() {
        assert_eq!(
            on_handle(Ok("c:\\x\\wren.exe".into()), Err(ACCESS_DENIED)),
            Look::Image("c:\\x\\wren.exe".into())
        );
        assert_eq!(
            on_handle(Err(PARTIAL_COPY), Err(ACCESS_DENIED)),
            Look::Unreadable(Step::Image, PARTIAL_COPY)
        );
    }

    #[test]
    fn the_outcome_lines_name_the_count_and_the_process_ids() {
        assert_eq!(
            outcome_line(&[5260, 5464], "ended after the stop event"),
            "stop: 2 tray(s) ended after the stop event, process ids 5260 5464"
        );
        assert_eq!(
            outcome_line(&[], "ended after the stop event"),
            "stop: 0 tray(s) ended after the stop event"
        );
    }

    #[test]
    fn this_test_process_is_seen_as_running_with_its_own_image() {
        let own = std::env::current_exe().expect("the test program's path");
        let expected = long_path(&own.to_string_lossy())
            .unwrap_or_else(|| own.to_string_lossy().into_owned())
            .to_lowercase();
        assert_eq!(look(std::process::id()), Look::Image(expected));
    }
}
