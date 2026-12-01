// SPDX-License-Identifier: AGPL-3.0-or-later
#![no_main]
//! The authentication line parser on arbitrary bytes (design sections 3.4 and 10.3): a line is
//! either one of the three the client expects, or refused. A line that is taken is at most the
//! line limit, ends with CRLF and is printable ASCII before it. An accepted guid is 32 hex digits.

use libfuzzer_sys::fuzz_target;
use wren_core::dbus::sasl::{MAX_LINE, ServerLine, parse_line};

fuzz_target!(|data: &[u8]| {
    if let Ok(line) = parse_line(data) {
        assert!(data.len() <= MAX_LINE);
        let text = data.strip_suffix(b"\r\n").expect("a line ends with CRLF");
        assert!(text.iter().all(|byte| (0x20..=0x7e).contains(byte)));
        match line {
            ServerLine::Ok(guid) => {
                assert_eq!(guid.len(), 32);
                assert!(guid.bytes().all(|byte| byte.is_ascii_hexdigit()));
                assert!(text.starts_with(b"OK "));
            }
            ServerLine::Rejected => assert!(text.starts_with(b"REJECTED")),
            ServerLine::Failed => assert!(text.starts_with(b"ERROR")),
        }
    }
});
