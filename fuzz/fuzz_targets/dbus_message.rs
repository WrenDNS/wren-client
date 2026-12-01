// SPDX-License-Identifier: AGPL-3.0-or-later
#![no_main]
//! The D-Bus message decoder on arbitrary bytes (design sections 3.4 and 10.3). A message that is
//! decoded and can be encoded again must come back the same when decoded (the round trip).

use libfuzzer_sys::fuzz_target;
use wren_core::dbus::Message;

fuzz_target!(|data: &[u8]| {
    if let Ok(message) = Message::decode(data)
        && let Ok(bytes) = message.encode()
    {
        assert_eq!(Message::decode(&bytes), Ok(message));
    }
});
