// SPDX-License-Identifier: AGPL-3.0-or-later
#![no_main]
//! The D-Bus message decoder on arbitrary bytes (design sections 3.4 and 10.3). A message that is
//! decoded must be one the encoder can write, and its encoding must decode to the same bytes again
//! (compared as bytes, because a NaN is not equal to itself as a value). The functions that read
//! the first bytes of a frame must agree with each other and with the decoder, the header read
//! alone must be the header of the whole message, and a smaller allowance of values may only
//! refuse.

use libfuzzer_sys::fuzz_target;
use wren_core::dbus::{
    MAX_MESSAGE, MAX_VALUES, Message, PROTOCOL_MAX_MESSAGE, frame_extent, frame_len, header_len,
};

fuzz_target!(|data: &[u8]| {
    let extent = frame_extent(data);
    let length = frame_len(data);
    let head = header_len(data);
    if let Ok(total) = extent {
        assert!(total <= PROTOCOL_MAX_MESSAGE);
    }
    if let Ok(total) = length {
        assert!(total <= MAX_MESSAGE);
        assert_eq!(extent, Ok(total), "the two lengths of a frame agree");
        assert!(head.is_ok_and(|head| head <= total));
    }
    let header = Message::decode_header(data);
    if let Ok(message) = Message::decode(data) {
        assert_eq!(length, Ok(data.len()));
        let mut bare = message.clone();
        bare.body.clear();
        assert_eq!(header.as_ref(), Ok(&bare), "the header alone is the header");
        let bytes = message
            .encode()
            .expect("a message that was read can be written");
        let again = Message::decode(&bytes).expect("what the encoder wrote is read again");
        assert_eq!(again.encode().as_ref(), Ok(&bytes));
        assert!(Message::decode_within(data, MAX_VALUES).is_ok());
        match Message::decode_within(data, 40) {
            Ok(same) => assert_eq!(same.encode().as_ref(), Ok(&bytes)),
            Err(error) => assert!(error.is_refusal(), "fewer values can only refuse"),
        }
    }
});
