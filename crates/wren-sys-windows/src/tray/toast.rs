// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Windows sign-in toast (design 2.4, 3.5, 10.4): a WinRT toast under the application ID the MSI's
//! Start-menu shortcut carries, sent synchronously from the user interface thread.
//!
//! `windows-sys` 0.59 has no WinRT feature, no `Ro*` function and no `HSTRING`. The four entry points of
//! `combase.dll` that are needed are found at run time with `LoadLibraryExW` (system folder only) and
//! `GetProcAddress`, and the interfaces are called through their vtables by slot number, the way
//! `wren-msi-ca` calls the Task Scheduler. No crate and no `windows-sys` feature is added, and no event
//! delegate or hand-written COM object exists.
//!
//! # Source of every IID and slot
//!
//! Each interface below lists its IID and the slots used. The slot is `6 + the method's position`
//! after the six methods of `IInspectable` (`QueryInterface` 0, `AddRef` 1, `Release` 2, `GetIids` 3,
//! `GetRuntimeClassName` 4, `GetTrustLevel` 5). The IIDs and the order of the methods are those of
//! the Windows metadata that the SDK headers `windows.ui.notifications.h` and `windows.data.xml.dom.h`
//! are generated from, read from the `windows-rs` generated bindings, repository `microsoft/windows-rs`
//! at commit `a5a704dff379f65b9611c55c6bf121de8ef0a3e6`:
//!
//! - `crates/libs/windows/src/Windows/UI/Notifications/mod.rs` (`define_winrt_interface!` lines with
//!   the IID, and the `*_Vtbl` structs with the method order);
//! - `crates/libs/windows/src/Windows/Data/Xml/Dom/mod.rs`.
//!
//! The IIDs are pinned by unit tests below, and a smoke test calls every slot that is used against
//! the real platform (everything but `Show`).
//!
//! # Threading
//!
//! Every call runs on the user interface thread. That thread has no apartment until the first try, which
//! makes a single-threaded one and keeps it for the life of the process (never `CoUninitialize`): no WinRT
//! pointer is kept between tries, because every [`Com`] guard is dropped before [`run`] returns. An
//! outgoing call of a single-threaded apartment can run messages, so the caller must hold no borrow of
//! its own state across [`run`] (see `ui::toast_now`).

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::{NonNull, null, null_mut};

use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::Win32::UI::Shell::SHQueryUserNotificationState;
use windows_sys::core::{GUID, HRESULT};

use wren_core::log::Event;
use wren_core::parts::notice::notify::{
    Answer, HoldReason, Mode, PlatformStep, PreShow, Setting, ToastFacts, UserState, pre_show,
    toast_verdict,
};

/// `S_OK`, `S_FALSE` and `RPC_E_CHANGED_MODE`, which `CoInitializeEx` may return (as in
/// `wren-msi-ca`'s `task.rs`).
const S_FALSE: HRESULT = 1;
const RPC_E_CHANGED_MODE: HRESULT = 0x8001_0106_u32 as i32;
/// `E_NOINTERFACE`: the object does not have the interface, which for the optional interfaces below
/// means "not on this build".
const E_NOINTERFACE: HRESULT = 0x8000_4002_u32 as i32;
/// `E_POINTER`: a call succeeded and gave no object.
const E_POINTER: HRESULT = 0x8000_4003_u32 as i32;

/// The toast's tag and group: a later toast under the same pair replaces the earlier one in the
/// notification centre (design 2.4).
const TOAST_TAG: &str = "signin";
const TOAST_GROUP: &str = "wren";

// --- Interface identifiers and vtable slots -----------------------------------------------------

/// The runtime class names the factories and the document are made from.
const CLASS_MANAGER: &str = "Windows.UI.Notifications.ToastNotificationManager";
const CLASS_TOAST: &str = "Windows.UI.Notifications.ToastNotification";
const CLASS_XML_DOCUMENT: &str = "Windows.Data.Xml.Dom.XmlDocument";

/// `IToastNotificationManagerStatics`, the manager's statics, from
/// `RoGetActivationFactory(CLASS_MANAGER)`. IID 50ac103f-d235-4598-bbef-98fe4d1a3ad4.
/// Slots: `CreateToastNotifier` 6, `CreateToastNotifierWithId` 7, `GetTemplateContent` 8.
const IID_TOAST_MANAGER_STATICS: GUID = GUID {
    data1: 0x50ac_103f,
    data2: 0xd235,
    data3: 0x4598,
    data4: [0xbb, 0xef, 0x98, 0xfe, 0x4d, 0x1a, 0x3a, 0xd4],
};
const SLOT_STATICS_CREATE_NOTIFIER_WITH_ID: usize = 7;

/// `IToastNotificationManagerStatics5`, from the same factory by `QueryInterface`. IID
/// d6f5f569-d40d-407c-8989-88cab42cfd14. Slot: `GetDefault` 6, which returns the manager for the
/// current user.
const IID_TOAST_MANAGER_STATICS5: GUID = GUID {
    data1: 0xd6f5_f569,
    data2: 0xd40d,
    data3: 0x407c,
    data4: [0x89, 0x89, 0x88, 0xca, 0xb4, 0x2c, 0xfd, 0x14],
};
const SLOT_STATICS5_GET_DEFAULT: usize = 6;

/// `IToastNotificationManagerForUser3`, by `QueryInterface` on the manager for the user (UniversalApiContract
/// 15, build 23504 or later). IID 3efcb176-6cc1-56dc-973b-251f7aacb1c5. Slots: `NotificationMode` 6,
/// `NotificationModeChanged` 7, `RemoveNotificationModeChanged` 8. `E_NOINTERFACE` means the build has
/// no mode.
const IID_TOAST_MANAGER_FOR_USER3: GUID = GUID {
    data1: 0x3efc_b176,
    data2: 0x6cc1,
    data3: 0x56dc,
    data4: [0x97, 0x3b, 0x25, 0x1f, 0x7a, 0xac, 0xb1, 0xc5],
};
const SLOT_FOR_USER3_NOTIFICATION_MODE: usize = 6;

/// `IToastNotifier`, from `CreateToastNotifierWithId`. IID 75927b93-03f3-41ec-91d3-6e5bac1b38e7.
/// Slots: `Show` 6, `Hide` 7, `Setting` 8 (the getter of the `NotificationSetting` property),
/// `AddToSchedule` 9, `RemoveFromSchedule` 10, `GetScheduledToastNotifications` 11. It is the interface
/// the notifier object is returned as, so no `QueryInterface` is needed.
const SLOT_NOTIFIER_SHOW: usize = 6;
const SLOT_NOTIFIER_SETTING: usize = 8;

/// `IToastNotificationFactory`, from `RoGetActivationFactory(CLASS_TOAST)`. IID
/// 04124b20-82c6-4229-b109-fd9ed4662b53. Slot: `CreateToastNotification(IXmlDocument*)` 6.
const IID_TOAST_FACTORY: GUID = GUID {
    data1: 0x0412_4b20,
    data2: 0x82c6,
    data3: 0x4229,
    data4: [0xb1, 0x09, 0xfd, 0x9e, 0xd4, 0x66, 0x2b, 0x53],
};
const SLOT_FACTORY_CREATE_TOAST: usize = 6;

/// `IToastNotification2`, by `QueryInterface` on the toast. IID 9dfb9fd1-143a-490e-90bf-b9fba7132de7.
/// Slots: `put_Tag` 6, `get_Tag` 7, `put_Group` 8, `get_Group` 9, `put_SuppressPopup` 10,
/// `get_SuppressPopup` 11.
const IID_TOAST2: GUID = GUID {
    data1: 0x9dfb_9fd1,
    data2: 0x143a,
    data3: 0x490e,
    data4: [0x90, 0xbf, 0xb9, 0xfb, 0xa7, 0x13, 0x2d, 0xe7],
};
const SLOT_TOAST2_PUT_TAG: usize = 6;
const SLOT_TOAST2_PUT_GROUP: usize = 8;

/// `IToastNotification6`, the interface that carries `ExpiresOnReboot` (build 18362 or later), by
/// `QueryInterface` on the toast. IID 43ebfe53-89ae-5c1e-a279-3aecfe9b6f54. Slots: `get_ExpiresOnReboot` 6,
/// `put_ExpiresOnReboot` 7. A failed `QueryInterface` skips the step.
const IID_TOAST6: GUID = GUID {
    data1: 0x43eb_fe53,
    data2: 0x89ae,
    data3: 0x5c1e,
    data4: [0xa2, 0x79, 0x3a, 0xec, 0xfe, 0x9b, 0x6f, 0x54],
};
const SLOT_TOAST6_PUT_EXPIRES_ON_REBOOT: usize = 7;

/// `IXmlDocumentIO`, by `QueryInterface` on the activated `XmlDocument`. IID
/// 6cd0e74e-ee65-4489-9ebf-ca43e87ba637. Slots: `LoadXml(HSTRING)` 6, `LoadXmlWithSettings` 7,
/// `SaveToFileAsync` 8.
const IID_XML_DOCUMENT_IO: GUID = GUID {
    data1: 0x6cd0_e74e,
    data2: 0xee65,
    data3: 0x4489,
    data4: [0x9e, 0xbf, 0xca, 0x43, 0xe8, 0x7b, 0xa6, 0x37],
};
const SLOT_XML_IO_LOAD_XML: usize = 6;

/// `IXmlDocument`, by `QueryInterface` on the activated `XmlDocument`; it is the argument type of
/// `CreateToastNotification`. IID f7f3a506-1e87-42d6-bcfb-b8c809fa5494.
const IID_XML_DOCUMENT: GUID = GUID {
    data1: 0xf7f3_a506,
    data2: 0x1e87,
    data3: 0x42d6,
    data4: [0xbc, 0xfb, 0xb8, 0xc8, 0x09, 0xfa, 0x54, 0x94],
};

/// The slots every COM object has: `QueryInterface` 0 and `Release` 2.
const SLOT_QUERY_INTERFACE: usize = 0;
const SLOT_RELEASE: usize = 2;

// --- The four combase entry points --------------------------------------------------------------

/// A WinRT string handle (`HSTRING`).
type Hstring = *mut c_void;

/// `HRESULT RoGetActivationFactory(HSTRING activatableClassId, REFIID iid, void** factory)` (roapi.h).
type RoGetActivationFactoryFn =
    unsafe extern "system" fn(Hstring, *const GUID, *mut *mut c_void) -> HRESULT;
/// `HRESULT RoActivateInstance(HSTRING activatableClassId, IInspectable** instance)` (roapi.h).
type RoActivateInstanceFn = unsafe extern "system" fn(Hstring, *mut *mut c_void) -> HRESULT;
/// `HRESULT WindowsCreateString(PCNZWCH sourceString, UINT32 length, HSTRING* string)` (winstring.h).
type WindowsCreateStringFn = unsafe extern "system" fn(*const u16, u32, *mut Hstring) -> HRESULT;
/// `HRESULT WindowsDeleteString(HSTRING string)` (winstring.h).
type WindowsDeleteStringFn = unsafe extern "system" fn(Hstring) -> HRESULT;

/// The address `GetProcAddress` returns, before it is given its signature.
type Farproc = unsafe extern "system" fn() -> isize;

/// The resolved entry points of `combase.dll`. The module is never freed.
#[derive(Clone, Copy)]
struct Combase {
    get_factory: RoGetActivationFactoryFn,
    activate: RoActivateInstanceFn,
    create_string: WindowsCreateStringFn,
    delete_string: WindowsDeleteStringFn,
}

/// Finds the four entry points in the system's `combase.dll`. `None` when the module or any name
/// is missing.
fn load_combase() -> Option<Combase> {
    let name: Vec<u16> = "combase.dll\0".encode_utf16().collect();
    // SAFETY: `name` is NUL-terminated and lives for the call; no file handle is given; the flag
    // limits the search to the system folder, so no program folder or search path can supply it.
    let module = unsafe { LoadLibraryExW(name.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
    if module.is_null() {
        return None;
    }
    // SAFETY: `module` is a live module handle (never freed) and every name is a NUL-terminated
    // byte string.
    let (get_factory, activate, create_string, delete_string) = unsafe {
        (
            GetProcAddress(module, c"RoGetActivationFactory".as_ptr().cast())?,
            GetProcAddress(module, c"RoActivateInstance".as_ptr().cast())?,
            GetProcAddress(module, c"WindowsCreateString".as_ptr().cast())?,
            GetProcAddress(module, c"WindowsDeleteString".as_ptr().cast())?,
        )
    };
    // SAFETY: each function pointer is the address `GetProcAddress` returned for a name whose
    // signature is the one of the type it is cast to (roapi.h and winstring.h, see the type
    // aliases). Function pointers of one size and ABI are exchanged; nothing else is read.
    unsafe {
        Some(Combase {
            get_factory: std::mem::transmute::<Farproc, RoGetActivationFactoryFn>(get_factory),
            activate: std::mem::transmute::<Farproc, RoActivateInstanceFn>(activate),
            create_string: std::mem::transmute::<Farproc, WindowsCreateStringFn>(create_string),
            delete_string: std::mem::transmute::<Farproc, WindowsDeleteStringFn>(delete_string),
        })
    }
}

/// An `HSTRING` made here, deleted when it goes out of scope.
struct Hs {
    raw: Hstring,
    delete: WindowsDeleteStringFn,
}

impl Hs {
    fn new(combase: &Combase, text: &str) -> Result<Self, HRESULT> {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let Ok(len) = u32::try_from(wide.len()) else {
            return Err(E_POINTER);
        };
        let mut raw: Hstring = null_mut();
        // SAFETY: the pointer and length describe the wide characters just made (no terminator is
        // needed), and `raw` is written on success.
        let status = unsafe { (combase.create_string)(wide.as_ptr(), len, &mut raw) };
        if status < 0 {
            return Err(status);
        }
        Ok(Self {
            raw,
            delete: combase.delete_string,
        })
    }
}

impl Drop for Hs {
    fn drop(&mut self) {
        // SAFETY: `raw` came from a successful `WindowsCreateString` and is deleted once.
        unsafe { (self.delete)(self.raw) };
    }
}

// --- COM objects and calls by slot --------------------------------------------------------------

/// A COM object, released when it goes out of scope.
struct Com(NonNull<c_void>);

type QueryInterfaceFn =
    unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT;
type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;
/// A method with one out pointer: `get_X(this, T* value)`.
type GetOutFn = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT;
/// A method with one in pointer and one out pointer: `Create(this, arg, T* value)`.
type GetWithArgFn =
    unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT;
/// A method with one in pointer: `Show(this, arg)`, `put_Tag(this, HSTRING)`, `LoadXml(this, HSTRING)`.
type PutPtrFn = unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT;
/// A getter of an enumeration (`i32`): `get_Setting`, `get_NotificationMode`.
type GetI32Fn = unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT;
/// A setter of a `boolean` (one byte): `put_ExpiresOnReboot`.
type PutBoolFn = unsafe extern "system" fn(*mut c_void, u8) -> HRESULT;

/// The function in `index` of the object's vtable.
///
/// # Safety
/// `object` must point to a live COM object whose vtable has a function at `index`, and the caller
/// must cast the result to the signature that slot has.
unsafe fn slot(object: *mut c_void, index: usize) -> usize {
    // SAFETY: a COM object starts with its vtable pointer; the caller guarantees the slot exists.
    unsafe {
        let vtable = *(object as *const *const usize);
        *vtable.add(index)
    }
}

impl Com {
    /// Takes the object a successful call returned, or reports `E_POINTER` when it returned none.
    ///
    /// # Safety
    /// `raw` must be null or a COM object pointer holding one reference that the caller hands over
    /// (the out value of a call that returned `status`).
    unsafe fn from_out(raw: *mut c_void, status: HRESULT) -> Result<Self, HRESULT> {
        if status < 0 {
            return Err(status);
        }
        NonNull::new(raw).map(Self).ok_or(E_POINTER)
    }

    fn this(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    /// `QueryInterface` for `iid`.
    fn query(&self, iid: &GUID) -> Result<Self, HRESULT> {
        let mut raw: *mut c_void = null_mut();
        // SAFETY: slot 0 of every COM object is `QueryInterface(this, iid, out)`; the object is live
        // and the IID and out pointer are valid for the call.
        let status = unsafe {
            let call = std::mem::transmute::<usize, QueryInterfaceFn>(slot(
                self.this(),
                SLOT_QUERY_INTERFACE,
            ));
            call(self.this(), iid, &mut raw)
        };
        // SAFETY: `raw` is the out value of the call above, which hands over one reference or none.
        unsafe { Self::from_out(raw, status) }
    }

    /// Calls a method of the shape `HRESULT M(this, T** out)` at `index`.
    ///
    /// # Safety
    /// Slot `index` of this object's vtable must have that shape.
    unsafe fn get_out(&self, index: usize) -> Result<Self, HRESULT> {
        let mut raw: *mut c_void = null_mut();
        // SAFETY: the caller guarantees the shape of the slot; the object is live and `raw` is valid.
        let status = unsafe {
            let call = std::mem::transmute::<usize, GetOutFn>(slot(self.this(), index));
            call(self.this(), &mut raw)
        };
        // SAFETY: `raw` is the out value of the call above, which hands over one reference or none.
        unsafe { Self::from_out(raw, status) }
    }

    /// Calls a method of the shape `HRESULT M(this, void* arg, T** out)` at `index`.
    ///
    /// # Safety
    /// Slot `index` must have that shape, and `arg` must be a live argument of the type it takes.
    unsafe fn get_with_arg(&self, index: usize, arg: *mut c_void) -> Result<Self, HRESULT> {
        let mut raw: *mut c_void = null_mut();
        // SAFETY: the caller guarantees the shape of the slot and the argument; the object is live.
        let status = unsafe {
            let call = std::mem::transmute::<usize, GetWithArgFn>(slot(self.this(), index));
            call(self.this(), arg, &mut raw)
        };
        // SAFETY: `raw` is the out value of the call above, which hands over one reference or none.
        unsafe { Self::from_out(raw, status) }
    }

    /// Calls a method of the shape `HRESULT M(this, void* arg)` at `index`.
    ///
    /// # Safety
    /// Slot `index` must have that shape, and `arg` must be a live argument of the type it takes.
    unsafe fn put_ptr(&self, index: usize, arg: *mut c_void) -> HRESULT {
        // SAFETY: the caller guarantees the shape of the slot and the argument; the object is live.
        unsafe {
            let call = std::mem::transmute::<usize, PutPtrFn>(slot(self.this(), index));
            call(self.this(), arg)
        }
    }

    /// Calls a getter of the shape `HRESULT M(this, int* value)` at `index`.
    ///
    /// # Safety
    /// Slot `index` must have that shape.
    unsafe fn get_i32(&self, index: usize) -> Result<i32, HRESULT> {
        let mut value = 0_i32;
        // SAFETY: the caller guarantees the shape of the slot; the object is live and `value` valid.
        let status = unsafe {
            let call = std::mem::transmute::<usize, GetI32Fn>(slot(self.this(), index));
            call(self.this(), &mut value)
        };
        if status < 0 { Err(status) } else { Ok(value) }
    }

    /// Calls a setter of the shape `HRESULT M(this, boolean value)` at `index`.
    ///
    /// # Safety
    /// Slot `index` must have that shape.
    unsafe fn put_bool(&self, index: usize, value: bool) -> HRESULT {
        // SAFETY: the caller guarantees the shape of the slot; the object is live.
        unsafe {
            let call = std::mem::transmute::<usize, PutBoolFn>(slot(self.this(), index));
            call(self.this(), u8::from(value))
        }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: the pointer came from a successful call that returned one reference, and slot 2 of
        // every COM object is `Release`.
        unsafe {
            let release = std::mem::transmute::<usize, ReleaseFn>(slot(self.this(), SLOT_RELEASE));
            release(self.this());
        }
    }
}

impl Combase {
    /// The activation factory of `class`, as interface `iid`.
    fn factory(&self, class: &str, iid: &GUID) -> Result<Com, HRESULT> {
        let name = Hs::new(self, class)?;
        let mut raw: *mut c_void = null_mut();
        // SAFETY: `name` is a live HSTRING, the IID is valid, and `raw` is written on success.
        let status = unsafe { (self.get_factory)(name.raw, iid, &mut raw) };
        // SAFETY: `raw` is the out value of the call above, which hands over one reference or none.
        unsafe { Com::from_out(raw, status) }
    }

    /// A new instance of `class` (an `IInspectable`).
    fn instance(&self, class: &str) -> Result<Com, HRESULT> {
        let name = Hs::new(self, class)?;
        let mut raw: *mut c_void = null_mut();
        // SAFETY: `name` is a live HSTRING and `raw` is written on success.
        let status = unsafe { (self.activate)(name.raw, &mut raw) };
        // SAFETY: `raw` is the out value of the call above, which hands over one reference or none.
        unsafe { Com::from_out(raw, status) }
    }
}

// --- State and the try --------------------------------------------------------------------------

/// What the apartment of the user interface thread is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ComState {
    /// Not tried yet.
    Untried,
    /// This thread made a single-threaded apartment (never uninitialised: it lives as long as the
    /// thread).
    Owned,
    /// The thread already had another kind of apartment; the toast classes are agile, so the calls
    /// work from it.
    Foreign,
    /// The initialisation failed with this code; it is tried again at the next try.
    Failed(HRESULT),
}

/// The toast state of the user interface thread (design 3.4).
struct ToastState {
    com: ComState,
    /// `None` until the entry points were looked for; `Some(None)` when that failed (it is not
    /// repeated, so no module reference is added by each try).
    combase: Option<Option<Combase>>,
    /// Consecutive busy holds, for `toast_verdict`.
    busy_streak: u8,
    /// The reason of the last hold that was logged, so a reason is logged when it changes.
    last_hold: Option<HoldReason>,
}

thread_local! {
    static STATE: RefCell<ToastState> = const {
        RefCell::new(ToastState { com: ComState::Untried, combase: None, busy_streak: 0, last_hold: None })
    };
}

/// Makes the thread's apartment once and finds the combase entry points once. A failure is kept,
/// and tried again at the next try.
fn platform(state: &mut ToastState) -> Result<Combase, PlatformStep> {
    if matches!(state.com, ComState::Untried | ComState::Failed(_)) {
        // SAFETY: no arguments but the mode; the reserved pointer must be null.
        let status = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
        state.com = match status {
            0 | S_FALSE => ComState::Owned,
            RPC_E_CHANGED_MODE => ComState::Foreign,
            other => ComState::Failed(other),
        };
    }
    if matches!(state.com, ComState::Failed(_)) {
        return Err(PlatformStep::ComInit);
    }
    state
        .combase
        .get_or_insert_with(load_combase)
        .ok_or(PlatformStep::WinrtMissing)
}

/// The user's state, from `SHQueryUserNotificationState`.
fn user_state() -> Result<UserState, i32> {
    let mut raw = 0_i32;
    // SAFETY: the out pointer is valid for the call.
    let status = unsafe { SHQueryUserNotificationState(&mut raw) };
    if status < 0 {
        Err(status)
    } else {
        Ok(UserState::from_raw(raw))
    }
}

/// The toast mode: `None` where the build does not report one, `Some(Err)` where reading it failed.
fn notification_mode(combase: &Combase) -> Option<Result<Mode, i32>> {
    let statics5 = match combase.factory(CLASS_MANAGER, &IID_TOAST_MANAGER_STATICS5) {
        Ok(factory) => factory,
        Err(E_NOINTERFACE) => return None,
        Err(status) => return Some(Err(status)),
    };
    // SAFETY: slot 6 of `IToastNotificationManagerStatics5` is `GetDefault(out)`.
    let for_user = match unsafe { statics5.get_out(SLOT_STATICS5_GET_DEFAULT) } {
        Ok(for_user) => for_user,
        Err(status) => return Some(Err(status)),
    };
    let user3 = match for_user.query(&IID_TOAST_MANAGER_FOR_USER3) {
        Ok(user3) => user3,
        Err(E_NOINTERFACE) => return None,
        Err(status) => return Some(Err(status)),
    };
    // SAFETY: slot 6 of `IToastNotificationManagerForUser3` is the getter `NotificationMode(out)`.
    Some(unsafe { user3.get_i32(SLOT_FOR_USER3_NOTIFICATION_MODE) }.map(Mode::from_raw))
}

/// The notifier's switch, as the system reports it.
fn setting(notifier: &Com) -> Result<Setting, i32> {
    // SAFETY: slot 8 of `IToastNotifier` is the getter `Setting(out NotificationSetting)`.
    unsafe { notifier.get_i32(SLOT_NOTIFIER_SETTING) }.map(Setting::from_raw)
}

/// Builds the toast from `xml` and the tag, group and expiry. The toast is returned with one
/// reference.
fn build_toast(combase: &Combase, xml: &str) -> Result<Com, HRESULT> {
    let document = combase.instance(CLASS_XML_DOCUMENT)?;
    let text = Hs::new(combase, xml)?;
    let io = document.query(&IID_XML_DOCUMENT_IO)?;
    // SAFETY: slot 6 of `IXmlDocumentIO` is `LoadXml(HSTRING)`; `text` is a live HSTRING.
    let status = unsafe { io.put_ptr(SLOT_XML_IO_LOAD_XML, text.raw) };
    if status < 0 {
        return Err(status);
    }
    let document = document.query(&IID_XML_DOCUMENT)?;
    let factory = combase.factory(CLASS_TOAST, &IID_TOAST_FACTORY)?;
    // SAFETY: slot 6 of `IToastNotificationFactory` is `CreateToastNotification(IXmlDocument*, out)`
    // and `document` is an `IXmlDocument`.
    let toast = unsafe { factory.get_with_arg(SLOT_FACTORY_CREATE_TOAST, document.this()) }?;
    // The tag and group make a later toast replace this one. A failure leaves a stacking toast, which
    // is harmless, so it does not stop the show.
    if let Ok(toast2) = toast.query(&IID_TOAST2) {
        if let Ok(tag) = Hs::new(combase, TOAST_TAG) {
            // SAFETY: slot 6 of `IToastNotification2` is `put_Tag(HSTRING)`.
            unsafe { toast2.put_ptr(SLOT_TOAST2_PUT_TAG, tag.raw) };
        }
        if let Ok(group) = Hs::new(combase, TOAST_GROUP) {
            // SAFETY: slot 8 of `IToastNotification2` is `put_Group(HSTRING)`.
            unsafe { toast2.put_ptr(SLOT_TOAST2_PUT_GROUP, group.raw) };
        }
    }
    // The entry leaves the notification centre at the next restart. Where the interface is not there
    // (before build 18362) the step is skipped.
    if let Ok(toast6) = toast.query(&IID_TOAST6) {
        // SAFETY: slot 7 of `IToastNotification6` is `put_ExpiresOnReboot(boolean)`.
        unsafe { toast6.put_bool(SLOT_TOAST6_PUT_EXPIRES_ON_REBOOT, true) };
    }
    Ok(toast)
}

/// Reads the facts of one try, in the order of design 2.4, and makes the show call only when the pure
/// `pre_show` rule says so. Every `Com` and `Hs` made here is dropped before it returns.
fn gather(app_id: Option<&str>, xml: &str, state: &mut ToastState) -> ToastFacts {
    let mut facts = ToastFacts {
        app_id: app_id.is_some(),
        platform: Ok(()),
        user: Err(0),
        mode: None,
        before: Err(0),
        build: None,
        show: None,
        after: None,
    };
    let Some(app_id) = app_id else {
        return facts;
    };
    let combase = match platform(state) {
        Ok(combase) => combase,
        Err(step) => {
            facts.platform = Err(step);
            return facts;
        }
    };
    let statics = match combase.factory(CLASS_MANAGER, &IID_TOAST_MANAGER_STATICS) {
        Ok(statics) => statics,
        Err(_) => {
            facts.platform = Err(PlatformStep::Factory);
            return facts;
        }
    };
    facts.user = user_state();
    facts.mode = notification_mode(&combase);
    let notifier = Hs::new(&combase, app_id).and_then(|id| {
        // SAFETY: slot 7 of `IToastNotificationManagerStatics` is `CreateToastNotifierWithId(HSTRING, out)`;
        // `id` is a live HSTRING.
        unsafe { statics.get_with_arg(SLOT_STATICS_CREATE_NOTIFIER_WITH_ID, id.raw) }
    });
    let notifier = match notifier {
        Ok(notifier) => notifier,
        Err(status) => {
            facts.before = Err(status);
            return facts;
        }
    };
    facts.before = setting(&notifier);
    if pre_show(&facts, state.busy_streak) != PreShow::Show {
        return facts;
    }
    // From here the person's toast is due. A failure to build it is its own hold; one of the show
    // call is another. Both count as a show (design 2.4).
    let toast = match build_toast(&combase, xml) {
        Ok(toast) => toast,
        Err(status) => {
            facts.build = Some(status);
            return facts;
        }
    };
    // SAFETY: slot 6 of `IToastNotifier` is `Show(IToastNotification*)`; `toast` is one.
    facts.show = Some(unsafe { notifier.put_ptr(SLOT_NOTIFIER_SHOW, toast.this()) });
    if facts.show.is_some_and(|status| status >= 0) {
        facts.after = Some(setting(&notifier));
    }
    facts
}

/// One toast try: the answer for the sign-in machine, and the log events it caused. Holds the
/// busy streak and the last logged hold between tries.
pub fn run(app_id: Option<&str>, xml: &str) -> (Answer, Vec<Event>) {
    STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        let facts = gather(app_id, xml, &mut state);
        let verdict = toast_verdict(&facts, state.busy_streak);
        state.busy_streak = verdict.busy_streak;
        let mut events = Vec::new();
        match verdict.hold {
            Some(reason) => {
                if state.last_hold != Some(reason) {
                    events.push(Event::NotifyHeld(reason.code()));
                }
                state.last_hold = Some(reason);
                let failed = match reason {
                    HoldReason::BuildFailed => facts.build,
                    HoldReason::ShowFailed => facts.show,
                    _ => None,
                };
                if let Some(status) = failed.filter(|status| *status < 0) {
                    events.push(Event::NotifyShowFailed(status as u32));
                }
            }
            None => state.last_hold = None,
        }
        (verdict.answer, events)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A GUID as the text of its registry form.
    fn text(guid: &GUID) -> String {
        format!(
            "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            guid.data1,
            guid.data2,
            guid.data3,
            guid.data4[0],
            guid.data4[1],
            guid.data4[2],
            guid.data4[3],
            guid.data4[4],
            guid.data4[5],
            guid.data4[6],
            guid.data4[7],
        )
    }

    #[test]
    fn every_iid_is_the_one_of_the_windows_metadata() {
        // Source: the Windows metadata as generated in microsoft/windows-rs (see the module notes).
        let pins = [
            (
                &IID_TOAST_MANAGER_STATICS,
                "50ac103f-d235-4598-bbef-98fe4d1a3ad4",
            ),
            (
                &IID_TOAST_MANAGER_STATICS5,
                "d6f5f569-d40d-407c-8989-88cab42cfd14",
            ),
            (
                &IID_TOAST_MANAGER_FOR_USER3,
                "3efcb176-6cc1-56dc-973b-251f7aacb1c5",
            ),
            (&IID_TOAST_FACTORY, "04124b20-82c6-4229-b109-fd9ed4662b53"),
            (&IID_TOAST2, "9dfb9fd1-143a-490e-90bf-b9fba7132de7"),
            (&IID_TOAST6, "43ebfe53-89ae-5c1e-a279-3aecfe9b6f54"),
            (&IID_XML_DOCUMENT_IO, "6cd0e74e-ee65-4489-9ebf-ca43e87ba637"),
            (&IID_XML_DOCUMENT, "f7f3a506-1e87-42d6-bcfb-b8c809fa5494"),
        ];
        for (guid, want) in pins {
            assert_eq!(text(guid), want);
        }
    }

    #[test]
    fn every_slot_is_six_plus_the_methods_position() {
        assert_eq!(SLOT_QUERY_INTERFACE, 0);
        assert_eq!(SLOT_RELEASE, 2);
        // IToastNotificationManagerStatics: CreateToastNotifier, CreateToastNotifierWithId.
        assert_eq!(SLOT_STATICS_CREATE_NOTIFIER_WITH_ID, 6 + 1);
        // IToastNotificationManagerStatics5: GetDefault.
        assert_eq!(SLOT_STATICS5_GET_DEFAULT, 6);
        // IToastNotificationManagerForUser3: NotificationMode first.
        assert_eq!(SLOT_FOR_USER3_NOTIFICATION_MODE, 6);
        // IToastNotifier: Show, Hide, Setting.
        assert_eq!(SLOT_NOTIFIER_SHOW, 6);
        assert_eq!(SLOT_NOTIFIER_SETTING, 6 + 2);
        // IToastNotificationFactory: CreateToastNotification.
        assert_eq!(SLOT_FACTORY_CREATE_TOAST, 6);
        // IToastNotification2: SetTag, Tag, SetGroup.
        assert_eq!(SLOT_TOAST2_PUT_TAG, 6);
        assert_eq!(SLOT_TOAST2_PUT_GROUP, 6 + 2);
        // IToastNotification6: ExpiresOnReboot, SetExpiresOnReboot.
        assert_eq!(SLOT_TOAST6_PUT_EXPIRES_ON_REBOOT, 6 + 1);
        // IXmlDocumentIO: LoadXml.
        assert_eq!(SLOT_XML_IO_LOAD_XML, 6);
    }

    #[test]
    fn the_class_names_and_the_tag_are_the_fixed_words() {
        assert_eq!(
            CLASS_MANAGER,
            "Windows.UI.Notifications.ToastNotificationManager"
        );
        assert_eq!(CLASS_TOAST, "Windows.UI.Notifications.ToastNotification");
        assert_eq!(CLASS_XML_DOCUMENT, "Windows.Data.Xml.Dom.XmlDocument");
        assert_eq!((TOAST_TAG, TOAST_GROUP), ("signin", "wren"));
    }

    /// The platform on a thread of its own, so the test's apartment does not leak into another test.
    /// An apartment makes a hidden window, so the test holds the lock of the tests that count the
    /// process's user objects.
    fn on_a_thread<R: Send + 'static>(work: impl FnOnce() -> R + Send + 'static) -> R {
        let _lock = super::super::test_lock::gui_lock();
        std::thread::spawn(work)
            .join()
            .expect("the platform test thread does not panic")
    }

    #[test]
    fn combase_gives_the_four_entry_points_and_an_hstring_round_trips() {
        on_a_thread(|| {
            let mut state = ToastState {
                com: ComState::Untried,
                combase: None,
                busy_streak: 0,
                last_hold: None,
            };
            let combase = platform(&mut state).expect("the platform is there");
            assert!(matches!(state.com, ComState::Owned | ComState::Foreign));
            let text = Hs::new(&combase, "Wren.Client").expect("an HSTRING is made");
            assert!(!text.raw.is_null());
        });
    }

    #[test]
    fn the_toast_xml_loads_and_the_toast_is_built_with_tag_group_and_expiry() {
        on_a_thread(|| {
            let mut state = ToastState {
                com: ComState::Untried,
                combase: None,
                busy_streak: 0,
                last_hold: None,
            };
            let combase = platform(&mut state).expect("the platform is there");
            let (title, body) = wren_core::tray::balloon();
            let xml = wren_core::tray::toast_xml(&title, &body);
            let toast = build_toast(&combase, &xml).expect("the toast is built");
            // The interfaces that carry the tag, the group and the expiry answer.
            assert!(toast.query(&IID_TOAST2).is_ok());
            // The expiry interface is there from build 18362; where it is not, the step is skipped.
            let _ = toast.query(&IID_TOAST6);
            // Text that is not XML does not load, and is a failed show, not a crash.
            assert!(build_toast(&combase, "<toast><visual>").is_err());
        });
    }

    #[test]
    fn the_notifier_and_the_mode_and_the_user_state_can_be_read() {
        on_a_thread(|| {
            let mut state = ToastState {
                com: ComState::Untried,
                combase: None,
                busy_streak: 0,
                last_hold: None,
            };
            let combase = platform(&mut state).expect("the platform is there");
            let statics = combase
                .factory(CLASS_MANAGER, &IID_TOAST_MANAGER_STATICS)
                .expect("the manager's statics");
            // The mode is not on every build; where it is, it reads as one of the known values.
            match notification_mode(&combase) {
                None => {}
                Some(Ok(mode)) => assert!(!matches!(mode, Mode::Other(_)), "{mode:?}"),
                Some(Err(status)) => panic!("the mode read failed: {status:#x}"),
            }
            // A notifier for an id the system does not know is still made; whether its switch reads
            // is the live check V4b, so only the shape of the answer is asserted.
            let id = Hs::new(&combase, "Wren.Client.Test.Unregistered").expect("an HSTRING");
            // SAFETY: slot 7 of `IToastNotificationManagerStatics` is `CreateToastNotifierWithId`.
            let notifier =
                unsafe { statics.get_with_arg(SLOT_STATICS_CREATE_NOTIFIER_WITH_ID, id.raw) }
                    .expect("a notifier is made for any id");
            let _ = setting(&notifier);
            if let Ok(state) = user_state() {
                assert!(!matches!(state, UserState::Other(_)), "{state:?}");
            }
        });
    }

    #[test]
    fn a_try_with_no_application_id_is_held_and_makes_no_call_to_the_platform() {
        on_a_thread(|| {
            let (answer, events) = run(None, "<toast/>");
            assert_eq!(answer, Answer::Withheld { showed: false });
            assert_eq!(events, vec![Event::NotifyHeld("no-app-id")]);
            // The same hold again is not logged again.
            let (_, events) = run(None, "<toast/>");
            assert!(events.is_empty());
        });
    }
}
