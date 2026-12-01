// SPDX-License-Identifier: AGPL-3.0-or-later
#![no_main]
//! The authentication line parser on arbitrary bytes (design sections 3.4 and 10.3): a line is
//! either one of the three the client expects, or refused. An accepted guid is 32 hex digits.

use libfuzzer_sys::fuzz_target;
use wren_core::dbus::sasl::{ServerLine, parse_line};

fuzz_target!(|data: &[u8]| {
    if let Ok(ServerLine::Ok(guid)) = parse_line(data) {
        assert_eq!(guid.len(), 32);
        assert!(guid.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }
});
