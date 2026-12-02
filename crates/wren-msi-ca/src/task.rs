// SPDX-License-Identifier: AGPL-3.0-or-later
//! The scheduled task `\Wren\Tray` (design sections 5.1, 6 and 7.1), through the Task Scheduler
//! COM service. The calls are made through the vtables of the interfaces, whose method order is
//! the order in the Windows SDK header `taskschd.h`:
//!
//! - ITaskService: GetFolder 7, Connect 10;
//! - ITaskFolder: CreateFolder 11, DeleteFolder 12, GetTask 13, DeleteTask 15, RegisterTask 16,
//!   GetSecurityDescriptor 18;
//! - IRegisteredTask: put_Enabled 11, Run 12;
//! - every object: Release 2.
//!
//! The first seven slots of each vtable are IUnknown and IDispatch.

use std::ffi::c_void;

use crate::Failure;

use windows_sys::Win32::Foundation::{SysAllocStringLen, SysFreeString, SysStringLen};
use windows_sys::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows_sys::core::{GUID, HRESULT};

/// The program's file name, as the task's action must name it (design 6).
const PROGRAM_TAIL: &str = "\\Wren\\wren.exe";
/// The task's folder and name (design 6): `\Wren\Tray`.
const FOLDER: &str = "Wren";
const TASK: &str = "Tray";
/// The security descriptor of the task and its folder (design 7.1): administrators and SYSTEM
/// have full control; authenticated users may read and run, and nothing else. A standard user
/// cannot change or delete the task.
const SDDL: &str = "D:P(A;;FA;;;BA)(A;;FA;;;SY)(A;;FRFX;;;AU)";
/// The group `Users`, as a SID (the least-privileged principal of design 5.1).
const USERS_SID: &str = "S-1-5-32-545";

/// `TASK_CREATE_OR_UPDATE`.
const TASK_CREATE_OR_UPDATE: i32 = 6;
/// `TASK_LOGON_GROUP`: the principal is a group.
const TASK_LOGON_GROUP: i32 = 4;
/// `VT_EMPTY` and `VT_BSTR`.
const VT_EMPTY: u16 = 0;
const VT_BSTR: u16 = 8;
/// `VARIANT_TRUE` and `VARIANT_FALSE`, the two values of a `VARIANT_BOOL`.
const VARIANT_TRUE: i16 = -1;
const VARIANT_FALSE: i16 = 0;
/// `S_OK`, `S_FALSE` and `RPC_E_CHANGED_MODE`, which `CoInitializeEx` may return.
const S_OK: HRESULT = 0;
const S_FALSE: HRESULT = 1;
const RPC_E_CHANGED_MODE: HRESULT = 0x8001_0106_u32 as i32;
/// `ERROR_FILE_NOT_FOUND` as the Task Scheduler reports a task or folder that is not there.
const HRESULT_FILE_NOT_FOUND: HRESULT = 0x8007_0002_u32 as i32;
/// `ERROR_PATH_NOT_FOUND` as the Task Scheduler reports a folder that is not there.
const HRESULT_PATH_NOT_FOUND: HRESULT = 0x8007_0003_u32 as i32;

type Bstr = *const u16;

/// A `VARIANT` on x64, 24 bytes. Only `VT_EMPTY` and `VT_BSTR` are used.
#[repr(C)]
#[derive(Clone, Copy)]
struct Variant {
    vt: u16,
    reserved: [u16; 3],
    value: [usize; 2],
}

const EMPTY: Variant = Variant {
    vt: VT_EMPTY,
    reserved: [0; 3],
    value: [0; 2],
};

fn bstr_variant(text: Bstr) -> Variant {
    Variant {
        vt: VT_BSTR,
        reserved: [0; 3],
        value: [text as usize, 0],
    }
}

/// The CLSID and IID of the Task Scheduler service (taskschd.h).
const CLSID_TASK_SCHEDULER: GUID = GUID {
    data1: 0x0f87_369f,
    data2: 0xa4e5,
    data3: 0x4cfc,
    data4: [0xbd, 0x3e, 0x73, 0xe6, 0x15, 0x45, 0x72, 0xdd],
};
const IID_ITASK_SERVICE: GUID = GUID {
    data1: 0x2fab_a4c7,
    data2: 0x4da9,
    data3: 0x4013,
    data4: [0x96, 0x97, 0x20, 0xcc, 0x3f, 0xd4, 0x0f, 0x85],
};

type GetFolderFn = unsafe extern "system" fn(*mut c_void, Bstr, *mut *mut c_void) -> HRESULT;
type ConnectFn = unsafe extern "system" fn(
    *mut c_void,
    *const Variant,
    *const Variant,
    *const Variant,
    *const Variant,
) -> HRESULT;
type CreateFolderFn =
    unsafe extern "system" fn(*mut c_void, Bstr, *const Variant, *mut *mut c_void) -> HRESULT;
type DeleteFn = unsafe extern "system" fn(*mut c_void, Bstr, i32) -> HRESULT;
type GetTaskFn = unsafe extern "system" fn(*mut c_void, Bstr, *mut *mut c_void) -> HRESULT;
type RegisterTaskFn = unsafe extern "system" fn(
    *mut c_void,
    Bstr,
    Bstr,
    i32,
    *const Variant,
    *const Variant,
    i32,
    *const Variant,
    *mut *mut c_void,
) -> HRESULT;
type RunFn = unsafe extern "system" fn(*mut c_void, *const Variant, *mut *mut c_void) -> HRESULT;
type PutEnabledFn = unsafe extern "system" fn(*mut c_void, i16) -> HRESULT;
type GetSddlFn = unsafe extern "system" fn(*mut c_void, i32, *mut Bstr) -> HRESULT;
type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;

/// The function in `index` of the object's vtable.
///
/// # Safety
/// `object` must point to a live COM object whose vtable has a function at `index`, and the
/// caller must cast the result to the signature that slot has.
unsafe fn slot(object: *mut c_void, index: usize) -> usize {
    // SAFETY: a COM object starts with its vtable pointer; the caller guarantees the slot exists.
    unsafe {
        let vtable = *(object as *const *const usize);
        *vtable.add(index)
    }
}

/// A COM object, released when it goes out of scope.
struct Object(*mut c_void);

impl Object {
    /// The object's own pointer, for passing it on as `this`.
    fn this(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for Object {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer came from a successful call that returned one reference, and
            // the slot 2 of every COM object is Release.
            unsafe {
                let release: ReleaseFn = std::mem::transmute::<usize, ReleaseFn>(slot(self.0, 2));
                release(self.0);
            }
        }
    }
}

/// A BSTR made here, freed when it goes out of scope.
struct OwnedBstr(Bstr);

impl OwnedBstr {
    fn new(text: &str) -> Result<Self, Failure> {
        let wide: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: the pointer and length describe the wide characters just made.
        let bstr = unsafe { SysAllocStringLen(wide.as_ptr(), wide.len() as u32) };
        if bstr.is_null() {
            Err(Failure::at(line!(), 0))
        } else {
            Ok(Self(bstr))
        }
    }
}

impl Drop for OwnedBstr {
    fn drop(&mut self) {
        // SAFETY: the BSTR came from SysAllocStringLen and is freed once.
        unsafe { SysFreeString(self.0) };
    }
}

/// Initialises COM for this thread and uninitialises it again, only when it did initialise.
struct ComApartment(bool);

impl ComApartment {
    fn enter() -> Result<Self, Failure> {
        // SAFETY: no arguments but the mode; a null reserved pointer is required.
        let status = unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };
        match status {
            S_OK | S_FALSE => Ok(Self(true)),
            RPC_E_CHANGED_MODE => Ok(Self(false)),
            _ => Err(Failure::at(line!(), i64::from(status))),
        }
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: this thread initialised COM in `enter`.
            unsafe { CoUninitialize() };
        }
    }
}

/// The Task Scheduler service, connected to this computer.
fn service() -> Result<Object, Failure> {
    let mut raw: *mut c_void = std::ptr::null_mut();
    // SAFETY: the CLSID and IID are valid for the call; the out pointer is written on success.
    let status = unsafe {
        CoCreateInstance(
            &CLSID_TASK_SCHEDULER,
            std::ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ITASK_SERVICE,
            &mut raw,
        )
    };
    if status != S_OK || raw.is_null() {
        return Err(Failure::at(line!(), i64::from(status)));
    }
    let service = Object(raw);
    // SAFETY: slot 10 of ITaskService is Connect, which takes four VARIANTs by pointer.
    let connect: ConnectFn =
        unsafe { std::mem::transmute::<usize, ConnectFn>(slot(service.this(), 10)) };
    // SAFETY: the object is live and the arguments are empty variants: the local computer.
    let status = unsafe { connect(service.this(), &EMPTY, &EMPTY, &EMPTY, &EMPTY) };
    if status != S_OK {
        return Err(Failure::at(line!(), i64::from(status)));
    }
    Ok(service)
}

/// The folder of a path inside the service. `None` when the folder does not exist.
fn get_folder(service: &Object, path: &str) -> Result<Option<Object>, Failure> {
    let path = OwnedBstr::new(path)?;
    let mut raw: *mut c_void = std::ptr::null_mut();
    // SAFETY: slot 7 of ITaskService is GetFolder; the BSTR and out pointer are valid.
    let get: GetFolderFn =
        unsafe { std::mem::transmute::<usize, GetFolderFn>(slot(service.this(), 7)) };
    // SAFETY: the service is live; the BSTR and the out pointer are valid for the call.
    let status = unsafe { get(service.this(), path.0, &mut raw) };
    match status {
        S_OK if !raw.is_null() => Ok(Some(Object(raw))),
        HRESULT_FILE_NOT_FOUND | HRESULT_PATH_NOT_FOUND => Ok(None),
        _ => Err(Failure::at(line!(), i64::from(status))),
    }
}

/// The folder `\Wren`, made under the root when it is not there yet (design 7.1). A folder that is
/// there must be this program's (see [`is_ours`]): anything else fails the action, so no task is
/// made in a folder that a standard user may own.
fn wren_folder(service: &Object) -> Result<Object, Failure> {
    if let Some(folder) = get_folder(service, &format!("\\{FOLDER}"))? {
        if is_ours(&folder)? {
            return Ok(folder);
        }
        return Err(Failure::at(line!(), 0));
    }
    let root = get_folder(service, "\\")?.ok_or(Failure::at(line!(), 0))?;
    let name = OwnedBstr::new(FOLDER)?;
    let sddl = OwnedBstr::new(SDDL)?;
    let mut raw: *mut c_void = std::ptr::null_mut();
    // SAFETY: slot 11 of ITaskFolder is CreateFolder; the arguments are valid for the call.
    let create: CreateFolderFn =
        unsafe { std::mem::transmute::<usize, CreateFolderFn>(slot(root.this(), 11)) };
    // SAFETY: the root folder is live; the BSTRs, the variant and the out pointer outlive the call.
    let status = unsafe { create(root.this(), name.0, &bstr_variant(sddl.0), &mut raw) };
    if status != S_OK || raw.is_null() {
        return Err(Failure::at(line!(), i64::from(status)));
    }
    Ok(Object(raw))
}

/// Whether the folder has the descriptor this program gives `\Wren`: an owner that is an
/// administrator or SYSTEM, and the protected discretionary list of [`SDDL`] (design 7.1).
fn is_ours(folder: &Object) -> Result<bool, Failure> {
    let mut raw: Bstr = std::ptr::null();
    // SAFETY: slot 18 of ITaskFolder is GetSecurityDescriptor, which takes the flags and an out BSTR.
    let get: GetSddlFn =
        unsafe { std::mem::transmute::<usize, GetSddlFn>(slot(folder.this(), 18)) };
    // The owner, the group and the discretionary list (flags 1, 2 and 4).
    // SAFETY: the folder is live; the out pointer is valid for one BSTR.
    let status = unsafe { get(folder.this(), 7, &mut raw) };
    if status != S_OK || raw.is_null() {
        return Err(Failure::at(line!(), i64::from(status)));
    }
    let text = take_bstr(raw);
    let owner_ok = text.starts_with("O:BA") || text.starts_with("O:SY");
    // The protected list, from its "D:" to the end. The service writes the rights of authenticated
    // users as a number (0x1200a9), so the list is compared entry by entry, not as text.
    let dacl = text.find("D:").map(|at| &text[at..]);
    Ok(owner_ok && dacl.is_some_and(dacl_is_ours))
}

/// Whether a protected discretionary list (as SDDL text) holds only the entries of [`SDDL`]:
/// full control for administrators and SYSTEM, read and execute for authenticated users.
fn dacl_is_ours(dacl: &str) -> bool {
    let Some(entries) = dacl.strip_prefix("D:P") else {
        return false;
    };
    let mut count = 0;
    for entry in entries.split('(').skip(1) {
        let Some(body) = entry.strip_suffix(')') else {
            return false;
        };
        let fields: Vec<&str> = body.split(';').collect();
        // The count first: a short entry such as "(A)" must not be read past its end.
        if fields.len() != 6 {
            return false;
        }
        // An allow entry with no flags and no object types.
        let plain = fields[1].is_empty() && fields[3].is_empty() && fields[4].is_empty();
        if fields[0] != "A" || !plain {
            return false;
        }
        let ours = matches!(
            (fields[2], fields[5]),
            ("FA", "BA") | ("FA", "SY") | ("FRFX", "AU") | ("0x1200a9", "AU")
        );
        if !ours {
            return false;
        }
        count += 1;
    }
    count == 3
}

/// The text of a BSTR the service returned. The BSTR is freed here.
fn take_bstr(raw: Bstr) -> String {
    // SAFETY: the BSTR came from the service, is non-null, and is read and freed once, here.
    unsafe {
        let units = std::slice::from_raw_parts(raw, SysStringLen(raw) as usize);
        let text = String::from_utf16_lossy(units);
        SysFreeString(raw);
        text
    }
}

/// The task's program path, checked before it goes into a task: an absolute path to `wren.exe`
/// in a `Wren` folder (design 6). The installer passes it; nothing else reaches the task.
fn checked_program(path: &str) -> Result<&str, Failure> {
    let ok = path.len() > PROGRAM_TAIL.len()
        && path.ends_with(PROGRAM_TAIL)
        && path.as_bytes()[1] == b':'
        && !path.contains(['"', '<', '>', '&', '\n', '\r']);
    if ok {
        Ok(path)
    } else {
        Err(Failure::at(line!(), 0))
    }
}

/// The task definition (design 5.1): at log on of any user, the group Users with the least
/// privilege, run only when the user is signed in, no time limit, also on battery.
fn task_xml(program: &str) -> String {
    format!(
        concat!(
            r#"<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">"#,
            r#"<RegistrationInfo><Description>Starts the Wren tray in each signed-in session.</Description></RegistrationInfo>"#,
            r#"<Triggers><LogonTrigger><Enabled>true</Enabled></LogonTrigger></Triggers>"#,
            r#"<Principals><Principal id="Users"><GroupId>{sid}</GroupId>"#,
            r#"<LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>"#,
            r#"<Settings>"#,
            r#"<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>"#,
            r#"<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>"#,
            r#"<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>"#,
            r#"<StartWhenAvailable>false</StartWhenAvailable>"#,
            r#"<RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>"#,
            r#"<AllowStartOnDemand>true</AllowStartOnDemand>"#,
            r#"<Enabled>true</Enabled><Hidden>false</Hidden>"#,
            r#"<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"#,
            r#"</Settings>"#,
            r#"<Actions Context="Users"><Exec><Command>{program}</Command></Exec></Actions>"#,
            r#"</Task>"#,
        ),
        sid = USERS_SID,
        program = program,
    )
}

/// Makes or replaces `\Wren\Tray` for the program at `data` (design 5.1 and 7.1).
pub fn register(data: &str) -> Result<(), Failure> {
    let program = checked_program(data)?;
    let xml = OwnedBstr::new(&task_xml(program))?;
    let path = OwnedBstr::new(TASK)?;
    let sddl = OwnedBstr::new(SDDL)?;
    let _com = ComApartment::enter()?;
    let service = service()?;
    let folder = wren_folder(&service)?;
    // A task of that name that is already there is deleted first, so the task made here has the
    // owner and the descriptor this call gives (design 7.1). A task that is not there is no error.
    // SAFETY: slot 15 of ITaskFolder is DeleteTask, whose signature DeleteFn has.
    let delete_task: DeleteFn =
        unsafe { std::mem::transmute::<usize, DeleteFn>(slot(folder.this(), 15)) };
    // SAFETY: the folder is live; the name BSTR lives across the call.
    let status = unsafe { delete_task(folder.this(), path.0, 0) };
    if status != S_OK && status != HRESULT_FILE_NOT_FOUND {
        return Err(Failure::at(line!(), i64::from(status)));
    }
    let mut raw: *mut c_void = std::ptr::null_mut();
    // SAFETY: slot 16 of ITaskFolder is RegisterTask; every BSTR and VARIANT lives across the call.
    let register: RegisterTaskFn =
        unsafe { std::mem::transmute::<usize, RegisterTaskFn>(slot(folder.this(), 16)) };
    // SAFETY: the folder is live; every BSTR and VARIANT lives across the call.
    let status = unsafe {
        register(
            folder.this(),
            path.0,
            xml.0,
            TASK_CREATE_OR_UPDATE,
            &EMPTY,
            &EMPTY,
            TASK_LOGON_GROUP,
            &bstr_variant(sddl.0),
            &mut raw,
        )
    };
    if status != S_OK {
        return Err(Failure::at(line!(), i64::from(status)));
    }
    drop(Object(raw));
    Ok(())
}

/// Runs `\Wren\Tray` once, so a tray starts in each signed-in session (design 7.1, V27). The
/// action is not fatal to the install: the installer ignores its result, and the log keeps the line
/// and the code of a failure. A folder `\Wren` that is not this program's (see [`is_ours`]) fails
/// the action, so no task in a folder a standard user may own is ever run.
pub fn start(data: &str) -> Result<(), Failure> {
    checked_program(data)?;
    let path = OwnedBstr::new(TASK)?;
    let _com = ComApartment::enter()?;
    let service = service()?;
    let folder = get_folder(&service, &format!("\\{FOLDER}"))?.ok_or(Failure::at(line!(), 0))?;
    if !is_ours(&folder)? {
        return Err(Failure::at(line!(), 0));
    }
    let mut task: *mut c_void = std::ptr::null_mut();
    // SAFETY: slot 13 of ITaskFolder is GetTask; the BSTR and out pointer are valid.
    let get_task: GetTaskFn =
        unsafe { std::mem::transmute::<usize, GetTaskFn>(slot(folder.this(), 13)) };
    // SAFETY: the folder is live; the BSTR and the out pointer are valid for the call.
    let status = unsafe { get_task(folder.this(), path.0, &mut task) };
    if status != S_OK || task.is_null() {
        return Err(Failure::at(line!(), i64::from(status)));
    }
    let task = Object(task);
    let mut running: *mut c_void = std::ptr::null_mut();
    // SAFETY: slot 12 of IRegisteredTask is Run; an empty VARIANT means no parameters.
    let run: RunFn = unsafe { std::mem::transmute::<usize, RunFn>(slot(task.this(), 12)) };
    // SAFETY: the task object is live and the empty variant means no parameters.
    let status = unsafe { run(task.this(), &EMPTY, &mut running) };
    if status != S_OK {
        return Err(Failure::at(line!(), i64::from(status)));
    }
    drop(Object(running));
    Ok(())
}

/// Checks the folder `\Wren` first on a repair (owner decision of 2026-12-02), before the task is
/// disabled and before a tray is stopped. A folder that is there and is not this program's (see
/// [`is_ours`]) fails the action, so the repair ends before it changes anything: the registration
/// after the files would fail on that folder anyway, and by then the trays would be stopped with
/// no task to start them again. A folder that is not there is fine: the registration makes it.
/// `log` writes one line to the installer's log.
pub fn check_folder(data: &str, log: &dyn Fn(&str)) -> Result<(), Failure> {
    checked_program(data)?;
    let _com = ComApartment::enter()?;
    let service = service()?;
    let Some(folder) = get_folder(&service, &format!("\\{FOLDER}"))? else {
        log("check: no task folder, the registration makes it");
        return Ok(());
    };
    if !is_ours(&folder)? {
        log("check: the task folder is not the package's, the repair stops here");
        return Err(Failure::at(line!(), 0));
    }
    log("check: the task folder is the package's");
    Ok(())
}

/// Disables `\Wren\Tray` before the trays are stopped (owner decision of 2026-12-02), so that a
/// sign-in between the stop and the start of a repair, or between the stop and the removal of an
/// uninstall, starts no tray that holds the old file. A folder or a task that is not there is not
/// an error: there is nothing that could start a tray. A folder `\Wren` that is not this program's
/// (see [`is_ours`]) is left as it is, as the removal leaves it, so that such a folder cannot block
/// an uninstall. `log` writes one line to the installer's log.
pub fn disable(data: &str, log: &dyn Fn(&str)) -> Result<(), Failure> {
    set_enabled(data, false, "disable", log)
}

/// Enables `\Wren\Tray` again. The rollback of [`disable`]: a failed repair or a failed uninstall
/// leaves the task enabled. The same cases as for [`disable`] change nothing and are no error.
pub fn enable(data: &str, log: &dyn Fn(&str)) -> Result<(), Failure> {
    set_enabled(data, true, "enable", log)
}

/// Sets the enabled state of `\Wren\Tray`, when the task is there in this program's folder.
fn set_enabled(data: &str, enabled: bool, what: &str, log: &dyn Fn(&str)) -> Result<(), Failure> {
    checked_program(data)?;
    let path = OwnedBstr::new(TASK)?;
    let _com = ComApartment::enter()?;
    let service = service()?;
    let Some(folder) = get_folder(&service, &format!("\\{FOLDER}"))? else {
        log(&format!("{what}: no task folder, nothing to change"));
        return Ok(());
    };
    if !is_ours(&folder)? {
        log(&format!(
            "{what}: the task folder is not the package's, left as it is"
        ));
        return Ok(());
    }
    let mut task: *mut c_void = std::ptr::null_mut();
    // SAFETY: slot 13 of ITaskFolder is GetTask; the BSTR and out pointer are valid.
    let get_task: GetTaskFn =
        unsafe { std::mem::transmute::<usize, GetTaskFn>(slot(folder.this(), 13)) };
    // SAFETY: the folder is live; the BSTR and the out pointer are valid for the call.
    let status = unsafe { get_task(folder.this(), path.0, &mut task) };
    match status {
        S_OK if !task.is_null() => {}
        HRESULT_FILE_NOT_FOUND | HRESULT_PATH_NOT_FOUND => {
            log(&format!("{what}: no task, nothing to change"));
            return Ok(());
        }
        _ => return Err(Failure::at(line!(), i64::from(status))),
    }
    let task = Object(task);
    let value = if enabled { VARIANT_TRUE } else { VARIANT_FALSE };
    // SAFETY: slot 11 of IRegisteredTask is put_Enabled, which takes one VARIANT_BOOL.
    let put_enabled: PutEnabledFn =
        unsafe { std::mem::transmute::<usize, PutEnabledFn>(slot(task.this(), 11)) };
    // SAFETY: the task object is live and the value is a plain VARIANT_BOOL.
    let status = unsafe { put_enabled(task.this(), value) };
    if status != S_OK {
        return Err(Failure::at(line!(), i64::from(status)));
    }
    let state = if enabled { "enabled" } else { "disabled" };
    log(&format!("{what}: task {state}"));
    Ok(())
}

/// Removes `\Wren\Tray` and then its folder when it is empty (design 7.1). A task that is not
/// there is not an error: the state the action wants already holds.
///
/// The argument is ignored: the removal needs only the fixed name. It takes the same argument as
/// the other actions so that the installer passes them alike.
pub fn remove_ignoring_path(_data: &str) -> Result<(), Failure> {
    let _com = ComApartment::enter()?;
    let service = service()?;
    let Some(folder) = get_folder(&service, &format!("\\{FOLDER}"))? else {
        return Ok(());
    };
    // A folder that is not this program's is left as it is: the installer never changes it.
    if !is_ours(&folder)? {
        return Ok(());
    }
    let name = OwnedBstr::new(TASK)?;
    // SAFETY: slot 15 of ITaskFolder is DeleteTask; the BSTR is valid for the call.
    let delete_task: DeleteFn =
        unsafe { std::mem::transmute::<usize, DeleteFn>(slot(folder.this(), 15)) };
    // SAFETY: the task folder is live; the name BSTR lives across the call.
    let status = unsafe { delete_task(folder.this(), name.0, 0) };
    if status != S_OK && status != HRESULT_FILE_NOT_FOUND {
        return Err(Failure::at(line!(), i64::from(status)));
    }
    // SAFETY: slot 12 of ITaskFolder is DeleteFolder, called on the root for `\Wren`. A folder
    // that still holds a task fails, which is the safe result, so the status is not checked.
    if let Some(root) = get_folder(&service, "\\")? {
        let folder_name = OwnedBstr::new(FOLDER)?;
        // SAFETY: slot 12 of ITaskFolder is DeleteFolder, whose signature DeleteFn has.
        let delete_folder: DeleteFn =
            unsafe { std::mem::transmute::<usize, DeleteFn>(slot(root.this(), 12)) };
        // SAFETY: the root folder is live; the slot cast above is DeleteFolder; the BSTR lives across the call.
        let _ = unsafe { delete_folder(root.this(), folder_name.0, 0) };
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROGRAM: &str = r"C:\Program Files\Wren\wren.exe";

    #[test]
    fn the_task_follows_design_5_1() {
        let xml = task_xml(PROGRAM);
        assert!(xml.contains("<LogonTrigger><Enabled>true</Enabled></LogonTrigger>"));
        assert!(!xml.contains("<UserId>"), "the trigger names no user");
        assert!(xml.contains("<GroupId>S-1-5-32-545</GroupId>"));
        assert!(xml.contains("<RunLevel>LeastPrivilege</RunLevel>"));
        assert!(!xml.contains("HighestAvailable"));
        assert!(xml.contains("<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>"));
        assert!(xml.contains("<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>"));
        assert!(xml.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
        assert!(xml.contains(&format!("<Command>{PROGRAM}</Command>")));
        assert!(!xml.contains("<Arguments>"), "the action has no arguments");
    }

    #[test]
    fn a_registered_task_is_enabled() {
        // The rollbacks of a repair and of an uninstall register the task again; a task registered
        // from this definition is enabled, so a failed run that disabled it leaves it enabled.
        let xml = task_xml(PROGRAM);
        assert!(xml.contains("<Settings>"));
        assert!(xml.contains("<Enabled>true</Enabled><Hidden>false</Hidden>"));
        assert!(!xml.contains("<Enabled>false</Enabled>"));
    }

    #[test]
    fn the_security_descriptor_lets_standard_users_only_read_and_run() {
        // Full control for administrators and SYSTEM; read and execute for authenticated users.
        assert_eq!(SDDL, "D:P(A;;FA;;;BA)(A;;FA;;;SY)(A;;FRFX;;;AU)");
    }

    #[test]
    fn a_folder_is_ours_only_with_exactly_the_package_entries() {
        // The text the Task Scheduler gives for a folder the package made.
        assert!(dacl_is_ours(
            "D:PAI(A;;FA;;;BA)(A;;FA;;;SY)(A;;0x1200a9;;;AU)"
        ));
        assert!(dacl_is_ours("D:P(A;;FA;;;BA)(A;;FA;;;SY)(A;;FRFX;;;AU)"));
        for bad in [
            "D:AI(A;;FA;;;BA)(A;;FA;;;SY)(A;;0x1200a9;;;AU)",
            "D:P(A;;FA;;;BA)(A;;FA;;;SY)(A;;0x1200a9;;;AU)(A;;FA;;;WD)",
            "D:P(A;;FA;;;BA)(A;;FA;;;SY)(A;;0x1200a9;;;AU)(A;ID;FA;;;BU)",
            "D:P(A;;FA;;;BA)(A;;FA;;;SY)(A;;FW;;;AU)",
            "D:P(A;;FA;;;BA)(A;;FA;;;SY)",
            "D:P(A;;FA;;;BA)(A;;FA;;;SY)(A;;0x1200a9;;;AU",
            "D:P(A;;FA;;;BA)(A;;FA;;;SY)(A)",
            "D:P(A;;FA;;;BA)(A;;FA;;;SY)(A;;FA)",
        ] {
            assert!(!dacl_is_ours(bad), "accepted {bad:?}");
        }
    }

    #[test]
    fn only_the_installed_program_path_is_accepted() {
        assert!(checked_program(PROGRAM).is_ok());
        for bad in [
            "",
            "wren.exe",
            r"C:\Program Files\Wren\other.exe",
            r#"C:\Program Files\Wren\wren.exe" /x"#,
            r"C:\a<b>\Wren\wren.exe",
            r"C:\a&b\Wren\wren.exe",
            r"\server\Wren\wren.exe",
        ] {
            assert!(checked_program(bad).is_err(), "accepted {bad:?}");
        }
    }
}
