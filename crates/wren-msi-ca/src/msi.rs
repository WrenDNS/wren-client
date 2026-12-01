// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reads the installer's properties from inside a custom action (design 7.1).

use windows_sys::Win32::System::ApplicationInstallationAndServicing::MsiGetPropertyW;

/// `ERROR_MORE_DATA`: the buffer was too small; the call says how big it must be.
const ERROR_MORE_DATA: u32 = 234;
/// Largest value read, in characters. A program path is far shorter.
const MAX_CHARS: u32 = 4096;

/// The CustomActionData of the running action: the program path the installer passed. The
/// installer hands a deferred action its data in this property.
pub fn custom_action_data(hinstall: u32) -> Result<String, ()> {
    property(hinstall, "CustomActionData")
}

/// The value of one installer property, as text.
pub fn property(hinstall: u32, name: &str) -> Result<String, ()> {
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
                return String::from_utf16(&buffer).map_err(|_| ());
            }
            ERROR_MORE_DATA if capacity < MAX_CHARS => capacity = length + 1,
            _ => return Err(()),
        }
    }
}
