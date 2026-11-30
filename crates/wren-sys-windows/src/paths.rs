// SPDX-License-Identifier: AGPL-3.0-or-later
//! The paths of the notice files on Windows (design sections 4.1 and 4.2; contract sections 4 and 5).
//! They are built from the known folders the native layer asks the system for. Nothing here reads an
//! environment variable, so a user cannot move the status folder by changing one.

use std::path::{Path, PathBuf};

/// The product folder under the program data folder (contract section 4, brand keep-list).
pub const STATUS_PARENT: &str = "HomeXDR";
/// The folder of the status file under the product folder (contract section 4).
pub const STATUS_FOLDER: &str = "public";
/// The status file's name (contract section 4).
pub const STATUS_NAME: &str = "notice.json";
/// The presence folder's name under the local application data folder (contract section 5).
pub const PRESENCE_FOLDER: &str = "Wren";
/// The presence file's name (contract section 5).
pub const PRESENCE_NAME: &str = "xdr-presence.json";

/// The status folder, `HomeXDR\public` under the program data folder (design section 4.1).
pub fn status_folder(program_data: &Path) -> PathBuf {
    program_data.join(STATUS_PARENT).join(STATUS_FOLDER)
}

/// The temporary file of one presence write, named for the writing process (design section 4.2,
/// step 2): `xdr-presence.json.<pid>.tmp`.
pub fn presence_temp_name(pid: u32) -> String {
    format!("{PRESENCE_NAME}.{pid}.tmp")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_status_folder_is_the_public_folder_of_the_product_under_program_data() {
        let folder = status_folder(Path::new(r"C:\ProgramData"));
        assert_eq!(folder, PathBuf::from(r"C:\ProgramData\HomeXDR\public"));
        assert_eq!(
            folder.join(STATUS_NAME),
            PathBuf::from(r"C:\ProgramData\HomeXDR\public\notice.json")
        );
    }

    #[test]
    fn the_presence_file_is_the_wren_folder_under_local_application_data() {
        let file = Path::new(r"C:\Fixture\Local")
            .join(PRESENCE_FOLDER)
            .join(PRESENCE_NAME);
        assert_eq!(
            file,
            PathBuf::from(r"C:\Fixture\Local\Wren\xdr-presence.json")
        );
    }

    #[test]
    fn the_temporary_name_carries_the_process_id_and_stays_one_name() {
        assert_eq!(presence_temp_name(4312), "xdr-presence.json.4312.tmp");
        assert_eq!(presence_temp_name(0), "xdr-presence.json.0.tmp");
        assert!(!presence_temp_name(7).contains(['/', '\\']));
    }
}
