// SPDX-License-Identifier: AGPL-3.0-or-later
#![no_main]
//! The D-Bus body decoder on arbitrary signatures and bytes (design sections 3.4 and 10.3). The
//! input is a byte order, a signature and a body; the header around them is a valid one, so every
//! run reaches the values (arrays, structs, dictionary entries, variants), which a run on a whole
//! frame of arbitrary bytes seldom does. What is read must be written again as the same bytes, a
//! smaller allowance of values may only refuse, and a message that is refused for a limit must
//! still give its header, so that a call can be answered.

use libfuzzer_sys::fuzz_target;
use wren_core::dbus::{MAX_VALUES, Message};

/// A call from `:1.9` in the byte order `le`, with `signature` and `body` put in by hand.
fn frame(le: bool, signature: &[u8], body: &[u8]) -> Vec<u8> {
    let word = |value: u32| {
        if le {
            value.to_le_bytes()
        } else {
            value.to_be_bytes()
        }
    };
    let mut call = Message::call(":1.1", "/x", "org.a.B", "M", Vec::new());
    call.serial = 9;
    call.sender = Some(":1.9".to_owned());
    let mut bytes = call.encode_as(le).expect("the header is valid");
    let mut length = [0u8; 4];
    length.copy_from_slice(&bytes[12..16]);
    let fields = if le {
        u32::from_le_bytes(length)
    } else {
        u32::from_be_bytes(length)
    };
    bytes.truncate(16 + fields as usize);
    while !bytes.len().is_multiple_of(8) {
        bytes.push(0);
    }
    bytes.extend_from_slice(&[8, 1, b'g', 0]);
    bytes.push(u8::try_from(signature.len()).unwrap_or(u8::MAX));
    bytes.extend_from_slice(signature);
    bytes.push(0);
    let fields = u32::try_from(bytes.len() - 16).unwrap_or(u32::MAX);
    bytes[12..16].copy_from_slice(&word(fields));
    while !bytes.len().is_multiple_of(8) {
        bytes.push(0);
    }
    bytes.extend_from_slice(body);
    let length = u32::try_from(body.len()).unwrap_or(u32::MAX);
    bytes[4..8].copy_from_slice(&word(length));
    bytes
}

fuzz_target!(|data: &[u8]| {
    let Some((&first, rest)) = data.split_first() else {
        return;
    };
    let le = first & 0x80 == 0;
    let (signature, body) = rest.split_at(usize::from(first & 0x7f).min(rest.len()));
    let bytes = frame(le, signature, body);
    match Message::decode(&bytes) {
        Ok(message) => {
            assert_eq!(message.body_signature().as_bytes(), signature);
            let again = message
                .encode_as(le)
                .expect("a message that was read can be written");
            let twice = Message::decode(&again).expect("what the encoder wrote is read again");
            assert_eq!(twice.encode_as(le).as_ref(), Ok(&again));
            assert!(Message::decode_within(&bytes, MAX_VALUES).is_ok());
            match Message::decode_within(&bytes, 40) {
                Ok(same) => assert_eq!(same.encode_as(le).as_ref(), Ok(&again)),
                Err(error) => assert!(error.is_refusal(), "fewer values can only refuse"),
            }
            let header = Message::decode_header(&bytes).expect("the header is read alone");
            assert!(header.body.is_empty());
            assert_eq!(header.sender, message.sender);
        }
        Err(error) if error.is_refusal() => {
            // The header of a call that is refused is read, or is itself over a limit.
            if let Err(error) = Message::decode_header(&bytes) {
                assert!(error.is_refusal());
            }
        }
        Err(_) => {}
    }
});
