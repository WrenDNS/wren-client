// SPDX-License-Identifier: AGPL-3.0-or-later
//! Tests of the D-Bus wire format: round trips in both byte orders, every limit, and the malformed
//! inputs the decoder must refuse. The hand-made frames below are built from the protocol's rules,
//! not from this module's encoder, so the decoder is checked against its own specification.

use super::*;

/// A header field of `(yv)` form, with the value given as a variant.
fn field(code: u8, value: Value) -> Value {
    Value::Struct(vec![Value::Byte(code), Value::Variant(Box::new(value))])
}

/// A complete frame of a signal with the given header fields and body bytes. The fields are encoded
/// as the protocol does; the body bytes are copied as they are, after the padding to eight.
fn frame(fields: Vec<Value>, body: &[u8]) -> Vec<u8> {
    let mut out = vec![b'l', 4, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0];
    Value::array("(yv)", fields)
        .expect("an array of fields")
        .encode_into(&mut out, true, 0)
        .expect("the fields encode");
    while out.len() % 8 != 0 {
        out.push(0);
    }
    out.extend_from_slice(body);
    let len = u32::try_from(body.len()).expect("a short body");
    out[4..8].copy_from_slice(&len.to_le_bytes());
    out
}

/// The three header fields a signal needs, plus the signature of the body.
fn signal_fields(sig: &str) -> Vec<Value> {
    vec![
        field(1, Value::ObjectPath("/org/example".to_owned())),
        field(2, Value::Str("org.example.Iface".to_owned())),
        field(3, Value::Str("Changed".to_owned())),
        field(8, Value::Signature(sig.to_owned())),
    ]
}

/// A signal frame whose body signature is the one byte `sig`, for signatures the encoder refuses
/// (a file descriptor, an unknown code). The frame is encoded with `y` and that byte is replaced.
fn frame_with_byte_signature(sig: u8, body: &[u8]) -> Vec<u8> {
    let mut bytes = frame(signal_fields("y"), body);
    let start = bytes.len() - body.len();
    let at = bytes[..start]
        .iter()
        .rposition(|byte| *byte == b'y')
        .expect("the signature byte is in the header");
    bytes[at] = sig;
    bytes
}

fn sample_call() -> Message {
    let mut call = Message::call(
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
        "Notify",
        vec![
            Value::string("Wren"),
            Value::Uint32(0),
            Value::string(""),
            Value::string("summary"),
            Value::string("body"),
            Value::array("s", vec![Value::string("open"), Value::string("Open")]).expect("a"),
            Value::array(
                "{sv}",
                vec![Value::DictEntry(
                    Box::new(Value::string("desktop-entry")),
                    Box::new(Value::Variant(Box::new(Value::string("wren")))),
                )],
            )
            .expect("a dict"),
            Value::Int32(-1),
        ],
    );
    call.serial = 77;
    call
}

#[test]
fn a_method_call_round_trips_in_both_byte_orders() {
    let call = sample_call();
    for le in [true, false] {
        let bytes = call.encode_as(le).expect("encodes");
        assert_eq!(
            frame_len(&bytes),
            Ok(bytes.len()),
            "the frame length is the whole message"
        );
        let back = Message::decode(&bytes).expect("decodes");
        assert_eq!(back, call, "little-endian: {le}");
    }
}

#[test]
fn replies_errors_and_signals_round_trip() {
    let call = sample_call();
    let mut reply = Message::reply_to(&call, vec![Value::Uint32(9)]);
    reply.serial = 2;
    let error = Message::error_to(
        &call,
        "org.freedesktop.DBus.Error.UnknownMethod",
        "no such method",
    );
    let mut error = error;
    error.serial = 3;
    let mut signal = Message::signal(
        "/a",
        "org.a.B",
        "C",
        vec![Value::Bool(true), Value::Int32(4)],
    );
    signal.serial = 4;
    for message in [reply, error, signal] {
        let bytes = message.encode().expect("encodes");
        assert_eq!(Message::decode(&bytes), Ok(message));
    }
}

#[test]
fn a_message_with_no_body_round_trips() {
    let mut message = Message::signal("/a", "org.a.B", "C", Vec::new());
    message.serial = 5;
    let bytes = message.encode().expect("encodes");
    assert_eq!(Message::decode(&bytes), Ok(message));
}

#[test]
fn the_encoder_refuses_what_the_decoder_would_refuse() {
    let mut call = sample_call();
    call.serial = 0;
    assert_eq!(call.encode(), Err(Error::Serial));
    let mut call = sample_call();
    call.member = Some("bad member".to_owned());
    assert_eq!(call.encode(), Err(Error::Name));
    let mut call = sample_call();
    call.destination = Some("not a name".to_owned());
    assert_eq!(call.encode(), Err(Error::Name));
    let mut call = sample_call();
    call.path = None;
    assert_eq!(call.encode(), Err(Error::Header), "a call needs its path");
    let mut call = sample_call();
    call.reply_serial = Some(0);
    assert_eq!(call.encode(), Err(Error::Serial));
    let mut huge = sample_call();
    huge.body = vec![Value::string(&"x".repeat(MAX_MESSAGE))];
    assert_eq!(
        huge.encode(),
        Err(Error::TooLarge),
        "a message over the cap"
    );
}

#[test]
fn a_frame_over_the_message_cap_is_refused_from_its_first_sixteen_bytes() {
    let mut prefix = [0u8; 16];
    prefix[0] = b'l';
    prefix[3] = 1;
    prefix[4..8].copy_from_slice(&(MAX_MESSAGE as u32).to_le_bytes());
    assert_eq!(
        frame_len(&prefix),
        Err(Error::TooLarge),
        "the body alone reaches the cap"
    );
    prefix[4..8].copy_from_slice(&(MAX_MESSAGE as u32 - 16).to_le_bytes());
    assert_eq!(
        frame_len(&prefix),
        Ok(MAX_MESSAGE),
        "exactly the cap is allowed"
    );
    prefix[4..8].copy_from_slice(&(MAX_MESSAGE as u32 - 15).to_le_bytes());
    assert_eq!(
        frame_len(&prefix),
        Err(Error::TooLarge),
        "one byte over the cap"
    );
    prefix[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(
        frame_len(&prefix),
        Err(Error::TooLarge),
        "the largest length is refused"
    );
}

#[test]
fn a_header_array_over_the_array_cap_is_refused() {
    let mut prefix = [0u8; 16];
    prefix[0] = b'l';
    prefix[3] = 1;
    prefix[12..16].copy_from_slice(&((MAX_ARRAY as u32) + 1).to_le_bytes());
    assert_eq!(frame_len(&prefix), Err(Error::TooLarge));
}

#[test]
fn a_short_prefix_is_truncated_and_a_bad_endianness_or_version_is_refused() {
    assert_eq!(frame_len(&[b'l', 1, 0, 1]), Err(Error::Truncated));
    let mut prefix = [0u8; 16];
    prefix[0] = b'X';
    prefix[3] = 1;
    assert_eq!(frame_len(&prefix), Err(Error::Endian));
    prefix[0] = b'l';
    prefix[3] = 2;
    assert_eq!(frame_len(&prefix), Err(Error::Version));
}

#[test]
fn a_truncated_or_trailing_message_is_refused() {
    let bytes = sample_call().encode().expect("encodes");
    assert_eq!(
        Message::decode(&bytes[..bytes.len() - 1]),
        Err(Error::Truncated)
    );
    let mut long = bytes.clone();
    long.push(0);
    assert_eq!(Message::decode(&long), Err(Error::Trailing));
}

#[test]
fn a_zero_serial_is_refused() {
    let mut bytes = sample_call().encode().expect("encodes");
    bytes[8..12].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(Message::decode(&bytes), Err(Error::Serial));
}

#[test]
fn an_unknown_message_type_is_refused() {
    let mut bytes = sample_call().encode().expect("encodes");
    bytes[1] = 9;
    assert_eq!(Message::decode(&bytes), Err(Error::Header));
}

#[test]
fn a_missing_or_repeated_or_mistyped_header_field_is_refused() {
    let missing_path = frame(
        vec![
            field(2, Value::Str("org.example.Iface".to_owned())),
            field(3, Value::Str("Changed".to_owned())),
        ],
        &[],
    );
    let mut as_call = missing_path.clone();
    as_call[1] = 1;
    assert_eq!(
        Message::decode(&as_call),
        Err(Error::Header),
        "a call needs a path"
    );
    let mut repeated = signal_fields("");
    repeated.push(field(1, Value::ObjectPath("/again".to_owned())));
    assert_eq!(Message::decode(&frame(repeated, &[])), Err(Error::Header));
    let mistyped = vec![
        field(1, Value::Str("/not-an-object-path-type".to_owned())),
        field(2, Value::Str("org.example.Iface".to_owned())),
        field(3, Value::Str("Changed".to_owned())),
    ];
    assert_eq!(Message::decode(&frame(mistyped, &[])), Err(Error::Header));
    let code_zero = vec![field(0, Value::Uint32(1))];
    assert_eq!(Message::decode(&frame(code_zero, &[])), Err(Error::Header));
}

#[test]
fn a_file_descriptor_is_refused_in_the_header_and_in_the_signature() {
    let mut fields = signal_fields("");
    fields.push(field(9, Value::Uint32(1)));
    assert_eq!(Message::decode(&frame(fields, &[])), Err(Error::Fds));
    let with_none = {
        let mut fields = signal_fields("");
        fields.push(field(9, Value::Uint32(0)));
        frame(fields, &[])
    };
    assert!(
        Message::decode(&with_none).is_ok(),
        "zero descriptors is allowed"
    );
    assert_eq!(
        Message::decode(&frame_with_byte_signature(b'h', &[0, 0, 0, 0])),
        Err(Error::Fds),
        "the type h in a body signature"
    );
}

#[test]
fn an_unknown_header_field_is_skipped() {
    let mut fields = signal_fields("");
    fields.push(field(200, Value::Uint32(5)));
    let bytes = frame(fields, &[]);
    assert_eq!(
        Message::decode(&bytes).map(|m| m.member),
        Ok(Some("Changed".to_owned()))
    );
}

#[test]
fn a_body_with_bad_padding_is_refused() {
    // Byte 1, then a u32 that needs three padding bytes: the second padding byte is not zero.
    let body = [1u8, 0, 9, 0, 5, 0, 0, 0];
    assert_eq!(
        Message::decode(&frame(signal_fields("yu"), &body)),
        Err(Error::Padding)
    );
    let good = [1u8, 0, 0, 0, 5, 0, 0, 0];
    assert!(Message::decode(&frame(signal_fields("yu"), &good)).is_ok());
}

#[test]
fn a_body_that_does_not_match_its_signature_is_refused() {
    assert_eq!(
        Message::decode(&frame(signal_fields("u"), &[])),
        Err(Error::Truncated),
        "the signature asks for four bytes"
    );
    assert_eq!(
        Message::decode(&frame(signal_fields("u"), &[5, 0, 0, 0, 9])),
        Err(Error::Length),
        "a byte left after the value"
    );
    assert_eq!(
        Message::decode(&frame(signal_fields(""), &[1])),
        Err(Error::Length),
        "a body with no signature"
    );
    assert_eq!(
        Message::decode(&frame_with_byte_signature(b'Z', &[1])),
        Err(Error::Signature),
        "a type code that does not exist"
    );
}

#[test]
fn a_bad_string_or_boolean_or_path_in_the_body_is_refused() {
    assert_eq!(
        Message::decode(&frame(signal_fields("s"), &[1, 0, 0, 0, 0xc3, 0])),
        Err(Error::String),
        "not UTF-8"
    );
    assert_eq!(
        Message::decode(&frame(signal_fields("s"), &[2, 0, 0, 0, b'a', 0, 0])),
        Err(Error::String),
        "a NUL inside"
    );
    assert_eq!(
        Message::decode(&frame(signal_fields("b"), &[2, 0, 0, 0])),
        Err(Error::Boolean)
    );
    assert_eq!(
        Message::decode(&frame(signal_fields("o"), &[2, 0, 0, 0, b'x', b'y', 0])),
        Err(Error::Path)
    );
}

#[test]
fn an_array_length_past_the_end_or_over_the_cap_is_refused() {
    assert_eq!(
        Message::decode(&frame(signal_fields("au"), &[100, 0, 0, 0, 1, 0, 0, 0])),
        Err(Error::Length),
        "the array claims more bytes than the body has"
    );
    let over = u32::try_from(MAX_ARRAY + 1).expect("a length");
    assert_eq!(
        Message::decode(&frame(signal_fields("au"), &over.to_le_bytes())),
        Err(Error::TooLarge)
    );
}

#[test]
fn a_variant_nested_past_the_depth_cap_is_refused() {
    // The body is one variant. Each further variant is the signature `v`, its NUL terminator and the
    // next variant. Sixteen variants in all is the cap and is read; seventeen is refused.
    let variant_header = [1u8, b'v', 0];
    let mut sixteen = Vec::new();
    for _ in 0..15 {
        sixteen.extend_from_slice(&variant_header);
    }
    sixteen.extend_from_slice(&[1, b'y', 0, 7]);
    assert!(Message::decode(&frame(signal_fields("v"), &sixteen)).is_ok());
    let mut seventeen = Vec::new();
    for _ in 0..16 {
        seventeen.extend_from_slice(&variant_header);
    }
    seventeen.extend_from_slice(&[1, b'y', 0, 7]);
    assert_eq!(
        Message::decode(&frame(signal_fields("v"), &seventeen)),
        Err(Error::TooLarge)
    );
}

#[test]
fn a_big_endian_message_is_read_with_its_own_byte_order() {
    let mut message = Message::signal("/a", "org.a.B", "C", vec![Value::Uint32(0x0102_0304)]);
    message.serial = 6;
    let bytes = message.encode_as(false).expect("encodes big-endian");
    assert_eq!(bytes[0], b'B');
    assert_eq!(Message::decode(&bytes), Ok(message));
}

#[test]
fn a_sender_is_checked_and_an_interface_with_one_element_is_refused() {
    let mut message = sample_call();
    message.sender = Some(":1.5".to_owned());
    let bytes = message.encode().expect("encodes");
    assert_eq!(
        Message::decode(&bytes).map(|m| m.sender),
        Ok(Some(":1.5".to_owned()))
    );
    let mut bad = vec![b'l', 4, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0];
    let fields = vec![
        field(1, Value::ObjectPath("/a".to_owned())),
        field(2, Value::Str("noDots".to_owned())),
        field(3, Value::Str("M".to_owned())),
    ];
    Value::array("(yv)", fields)
        .expect("an array")
        .encode_into(&mut bad, true, 0)
        .expect("encodes the fields");
    while bad.len() % 8 != 0 {
        bad.push(0);
    }
    assert_eq!(
        Message::decode(&bad),
        Err(Error::Name),
        "an interface with one element"
    );
}

/// Mutating every byte of valid messages, and feeding pseudo-random bytes, never panics: each
/// input is either decoded or refused.
#[test]
fn no_input_panics_the_decoder() {
    let samples = [
        sample_call().encode().expect("encodes"),
        sample_call().encode_as(false).expect("encodes"),
        frame(signal_fields("yu"), &[1, 0, 0, 0, 5, 0, 0, 0]),
    ];
    for sample in &samples {
        for index in 0..sample.len() {
            for value in [0u8, 1, 0x7f, 0x80, 0xff] {
                let mut mutated = sample.clone();
                mutated[index] = value;
                let _ = Message::decode(&mutated);
            }
        }
        for cut in 0..sample.len() {
            let _ = Message::decode(&sample[..cut]);
        }
    }
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    for _ in 0..4000 {
        let len = usize::try_from(seed % 300).expect("a length");
        let mut bytes = Vec::with_capacity(len);
        for _ in 0..len {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            bytes.push(u8::try_from(seed >> 56).expect("a byte"));
        }
        if let Some(first) = bytes.first_mut() {
            *first = b'l';
        }
        let _ = Message::decode(&bytes);
    }
}

#[test]
fn the_frame_length_is_the_length_of_the_encoded_message() {
    let bytes = sample_call().encode().expect("encodes");
    assert_eq!(frame_len(&bytes), Ok(bytes.len()));
}

/// A NaN is not equal to itself as a value, so the round trip of a double is checked as bytes: the
/// payload of the NaN is kept and what the decoder reads, the encoder writes again unchanged.
#[test]
fn a_double_that_is_not_a_number_round_trips_as_the_same_bytes() {
    let mut signal = Message::signal(
        "/org/example",
        "org.example.Iface",
        "Changed",
        vec![Value::Double(f64::from_bits(0x7ff8_0000_0000_0123))],
    );
    signal.serial = 5;
    let bytes = signal.encode().expect("encodes");
    let back = Message::decode(&bytes).expect("decodes");
    assert_eq!(back.encode().expect("encodes again"), bytes);
}

/// The padding after the header fields (to the start of the body) is checked like every other.
#[test]
fn padding_after_the_header_fields_must_be_zero() {
    let mut gaps = 0;
    for count in 1..=8 {
        let sig = "y".repeat(count);
        let good = frame(signal_fields(&sig), &vec![1u8; count]);
        assert!(Message::decode(&good).is_ok(), "{count} bytes of body");
        let fields_len = usize::try_from(u32::from_le_bytes(good[12..16].try_into().expect("4")))
            .expect("a length");
        let end = 16 + fields_len;
        if end % 8 != 0 {
            gaps += 1;
            let mut bad = good.clone();
            bad[end] = 1;
            assert_eq!(Message::decode(&bad), Err(Error::Padding), "{count}");
        }
    }
    assert!(gaps > 0, "some signature length leaves a gap to pad");
}

/// An empty array still has the padding to its first element, and it must be zero.
#[test]
fn the_padding_of_an_empty_array_is_there_and_must_be_zero() {
    let good = frame(signal_fields("ax"), &[0; 8]);
    assert_eq!(
        Message::decode(&good).expect("decodes").body,
        vec![Value::array("x", Vec::new()).expect("an array")]
    );
    let mut bad = good.clone();
    let last = bad.len() - 4;
    bad[last] = 1;
    assert_eq!(Message::decode(&bad), Err(Error::Padding));
    // Without the padding the frame is short: the length of the body does not hold the array.
    let short = frame(signal_fields("ax"), &[0; 4]);
    assert!(Message::decode(&short).is_err());
}
