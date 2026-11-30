// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Windows native layer of the notice part (design sections 3.3, 3.4 and 4; contract sections 4
//! and 5): the access-list rules of the ownership test, and the notice file paths.
//!
//! Everything here is compiled for Windows only. On other systems the crate is empty.

#![cfg(target_os = "windows")]

mod acl;
mod paths;
