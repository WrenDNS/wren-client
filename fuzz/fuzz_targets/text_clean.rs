// SPDX-License-Identifier: AGPL-3.0-or-later
#![no_main]
//! The string cleaner on arbitrary text (design section 11.1).

use libfuzzer_sys::fuzz_target;
use wren_core::text::{REASON_MAX, clean};

fuzz_target!(|data: &[u8]| {
    let raw = String::from_utf8_lossy(data);
    let cleaned = clean(&raw, REASON_MAX);
    assert!(cleaned.chars().count() <= REASON_MAX);
});
