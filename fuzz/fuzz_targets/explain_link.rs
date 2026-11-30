// SPDX-License-Identifier: AGPL-3.0-or-later
#![no_main]
//! The explain link check on arbitrary text (design section 11.1).

use libfuzzer_sys::fuzz_target;
use wren_core::explain_url::explain_link;

fuzz_target!(|data: &[u8]| {
    let raw = String::from_utf8_lossy(data);
    if let Some(link) = explain_link(&raw) {
        assert!(link.starts_with("https://"));
    }
});
