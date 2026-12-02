// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reads the installer's properties from inside a custom action (design 7.1).

use windows_sys::Win32::System::ApplicationInstallationAndServicing::{
    INSTALLMESSAGE_INFO, MsiCloseHandle, MsiCreateRecord, MsiGetPropertyW, MsiProcessMessage,
    MsiRecordSetStringW,
};

use crate::Failure;

/// `ERROR_MORE_DATA`: the buffer was too small; the call says how big it must be.
const ERROR_MORE_DATA: u32 = 234;
/// Largest value read, in characters. A program path is far shorter.
const MAX_CHARS: u32 = 4096;

/// The CustomActionData of the running action: the program path the installer passed. The
/// installer hands a deferred action its data in this property.
pub fn custom_action_data(hinstall: u32) -> Result<String, Failure> {
    property(hinstall, "CustomActionData")
}

/// The value of one installer property, as text.
pub fn property(hinstall: u32, name: &str) -> Result<String, Failure> {
    let wide_name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut capacity: u32 = 512;
    loop {
        let mut buffer = vec![0u16; capacity as usize];
        let mut length = capacity;
        // SAFETY: the name is NUL-terminated; the buffer holds `capacity` characters and `length`
        // says so; both stay alive for the call.
        let status = unsafe {
            MsiGetPropertyW(
                hinstall,
                wide_name.as_ptr(),
                buffer.as_mut_ptr(),
                &mut length,
            )
        };
        match status {
            0 => {
                buffer.truncate(length as usize);
                return String::from_utf16(&buffer).map_err(|_| Failure::at(line!(), 0));
            }
            ERROR_MORE_DATA if capacity < MAX_CHARS => capacity = length + 1,
            _ => return Err(Failure::at(line!(), i64::from(status))),
        }
    }
}

/// Writes one line to the installer's verbose log through the installer itself (no file, no
/// window). A text with a square bracket would be read as a template, so brackets are replaced.
pub fn log(hinstall: u32, text: &str) {
    let safe = text.replace(['[', ']', '{', '}'], " ");
    let wide: Vec<u16> = safe.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: the record has one field; the text is NUL-terminated and stays alive for the call.
    unsafe {
        let record = MsiCreateRecord(1);
        if record == 0 {
            return;
        }
        MsiRecordSetStringW(record, 0, wide.as_ptr());
        MsiProcessMessage(hinstall, INSTALLMESSAGE_INFO, record);
        MsiCloseHandle(record);
    }
}
