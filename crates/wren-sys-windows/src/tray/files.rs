// SPDX-License-Identifier: AGPL-3.0-or-later
//! The notice files the tray uses: the product's, or with the test hooks, the test's with the owner
//! test injected for the status read only (design 4.1, step 3 and 6). Every other operation is the
//! product's in both.

use wren_core::ifaces::{NoticeFiles, PresenceRead, ProcessId};
use wren_core::status::Handed;

use crate::notice_files::WindowsNoticeFiles;

/// The notice files of this run.
#[derive(Debug, Clone)]
pub enum Files {
    /// The product's files at the system's folders.
    Product(WindowsNoticeFiles),
    /// A test's files, whose status read trusts the owner that is this user (test hooks only).
    #[cfg(feature = "test-hooks")]
    Injected(WindowsNoticeFiles),
}

impl Files {
    fn inner(&self) -> &WindowsNoticeFiles {
        match self {
            Self::Product(files) => files,
            #[cfg(feature = "test-hooks")]
            Self::Injected(files) => files,
        }
    }
}

impl NoticeFiles for Files {
    fn read_status(&self) -> Handed {
        match self {
            Self::Product(files) => files.read_status(),
            #[cfg(feature = "test-hooks")]
            Self::Injected(files) => files.read_status_with_injected_owner(),
        }
    }

    fn read_presence(&self) -> PresenceRead {
        self.inner().read_presence()
    }

    fn write_presence(&self, bytes: &[u8]) -> Result<(), &'static str> {
        self.inner().write_presence(bytes)
    }

    fn delete_own_presence(&self, me: ProcessId) -> Result<(), &'static str> {
        self.inner().delete_own_presence(me)
    }

    fn can_write_presence(&self) -> Result<(), &'static str> {
        self.inner().can_write_presence()
    }
}
