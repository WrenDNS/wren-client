// SPDX-License-Identifier: AGPL-3.0-or-later
#![no_main]
//! The D-Bus message decoder on arbitrary bytes (design sections 3.4 and 10.3). A message that is
//! decoded must be one the encoder can write, and its encoding must decode to the same bytes again
//! (compared as bytes, because a NaN is not equal to itself as a value).

use libfuzzer_sys::fuzz_target;
use wren_core::dbus::Message;

fuzz_target!(|data: &[u8]| {
    if let Ok(message) = Message::decode(data) {
        let bytes = message.encode().expect("a message that was read can be written");
        let again = Message::decode(&bytes).expect("what the encoder wrote is read again");
        assert_eq!(again.encode().as_ref(), Ok(&bytes));
    }
});
