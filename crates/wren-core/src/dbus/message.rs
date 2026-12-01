// SPDX-License-Identifier: AGPL-3.0-or-later
//! Messages of the D-Bus wire format: the fixed header, the header fields, and the body. A message
//! is read from one complete frame (see [`frame_len`]) and written as one byte vector.

use super::names::{
    bus_name_valid, error_name_valid, interface_valid, member_valid, object_path_valid,
};
use super::sig::validate;
use super::value::{Reader, decode_value};
use super::{
    Error, MAX_ARRAY, MAX_MESSAGE, MAX_VALUES, PROTOCOL_MAX_ARRAY, PROTOCOL_MAX_MESSAGE, Value,
};

/// The byte that starts a little-endian header.
const LITTLE: u8 = b'l';
/// The byte that starts a big-endian header.
const BIG: u8 = b'B';
/// The only protocol version this client speaks.
const VERSION: u8 = 1;
/// The fixed part of a header: endianness, type, flags, version, body length, serial, and the
/// length of the header fields.
const FIXED: usize = 16;

/// The kind of a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A call to a method.
    MethodCall,
    /// The answer to a method call.
    MethodReturn,
    /// The answer to a method call that failed.
    Error,
    /// A signal, sent to everyone who subscribed to it.
    Signal,
}

impl Kind {
    fn code(self) -> u8 {
        match self {
            Self::MethodCall => 1,
            Self::MethodReturn => 2,
            Self::Error => 3,
            Self::Signal => 4,
        }
    }

    fn from_code(code: u8) -> Result<Self, Error> {
        match code {
            1 => Ok(Self::MethodCall),
            2 => Ok(Self::MethodReturn),
            3 => Ok(Self::Error),
            4 => Ok(Self::Signal),
            _ => Err(Error::Header),
        }
    }
}

/// A message, with its header fields in named form and its body as values.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    /// The kind of message.
    pub kind: Kind,
    /// The flags byte, kept as it is (the protocol's flags are hints the client may ignore).
    pub flags: u8,
    /// The serial of this message. It is never zero.
    pub serial: u32,
    /// The object path (`PATH`).
    pub path: Option<String>,
    /// The interface (`INTERFACE`).
    pub interface: Option<String>,
    /// The member (`MEMBER`): the method or signal name.
    pub member: Option<String>,
    /// The error name (`ERROR_NAME`).
    pub error_name: Option<String>,
    /// The serial of the message this one answers (`REPLY_SERIAL`).
    pub reply_serial: Option<u32>,
    /// The destination bus name (`DESTINATION`).
    pub destination: Option<String>,
    /// The sender's bus name, set by the bus (`SENDER`).
    pub sender: Option<String>,
    /// The body values. Their signatures make the body signature.
    pub body: Vec<Value>,
}

impl Message {
    /// A message of `kind` with no header fields and no body. The serial is 1; the sender sets
    /// its own.
    pub fn new(kind: Kind) -> Self {
        Self {
            kind,
            flags: 0,
            serial: 1,
            path: None,
            interface: None,
            member: None,
            error_name: None,
            reply_serial: None,
            destination: None,
            sender: None,
            body: Vec::new(),
        }
    }

    /// A method call to `member` of `interface` at `path`, on the connection named `destination`.
    pub fn call(
        destination: &str,
        path: &str,
        interface: &str,
        member: &str,
        body: Vec<Value>,
    ) -> Self {
        let mut message = Self::new(Kind::MethodCall);
        message.destination = Some(destination.to_owned());
        message.path = Some(path.to_owned());
        message.interface = Some(interface.to_owned());
        message.member = Some(member.to_owned());
        message.body = body;
        message
    }

    /// A signal `member` of `interface` from `path`, to every subscriber.
    pub fn signal(path: &str, interface: &str, member: &str, body: Vec<Value>) -> Self {
        let mut message = Self::new(Kind::Signal);
        message.path = Some(path.to_owned());
        message.interface = Some(interface.to_owned());
        message.member = Some(member.to_owned());
        message.body = body;
        message
    }

    /// The answer to `call`, sent to its sender with the given body.
    pub fn reply_to(call: &Message, body: Vec<Value>) -> Self {
        let mut message = Self::new(Kind::MethodReturn);
        message.reply_serial = Some(call.serial);
        message.destination = call.sender.clone();
        message.body = body;
        message
    }

    /// An error answer to `call`, named `error_name`, with one string that says why.
    pub fn error_to(call: &Message, error_name: &str, text: &str) -> Self {
        let mut message = Self::new(Kind::Error);
        message.reply_serial = Some(call.serial);
        message.destination = call.sender.clone();
        message.error_name = Some(error_name.to_owned());
        message.body = vec![Value::string(text)];
        message
    }

    /// The signature of the body: the signatures of its values, in order.
    pub fn body_signature(&self) -> String {
        self.body.iter().map(Value::signature).collect()
    }

    /// The text of body value `index`, when it is a string-like value.
    pub fn text_arg(&self, index: usize) -> Option<&str> {
        self.body.get(index).and_then(Value::as_text)
    }

    /// The 32-bit unsigned integer of body value `index`.
    pub fn u32_arg(&self, index: usize) -> Option<u32> {
        self.body.get(index).and_then(Value::as_u32)
    }

    /// The 32-bit signed integer of body value `index`.
    pub fn i32_arg(&self, index: usize) -> Option<i32> {
        self.body.get(index).and_then(Value::as_i32)
    }

    /// The boolean of body value `index`.
    pub fn bool_arg(&self, index: usize) -> Option<bool> {
        self.body.get(index).and_then(Value::as_bool)
    }

    /// Encodes the message in little-endian order, as the client writes it.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        self.encode_as(true)
    }

    /// Encodes the message in the chosen byte order.
    pub fn encode_as(&self, le: bool) -> Result<Vec<u8>, Error> {
        if self.serial == 0 {
            return Err(Error::Serial);
        }
        self.check_fields()?;
        let sig = self.body_signature();
        validate(sig.as_bytes())?;
        let mut out = Vec::with_capacity(64);
        out.push(if le { LITTLE } else { BIG });
        out.push(self.kind.code());
        out.push(self.flags);
        out.push(VERSION);
        out.extend_from_slice(&[0; 4]);
        put_u32(&mut out, self.serial, le);
        let fields = Value::array("(yv)", self.header_fields(&sig))?;
        let values = self.body.iter().fold(fields.count(), |sum, value| {
            sum.saturating_add(value.count())
        });
        if values > MAX_VALUES {
            return Err(Error::TooLarge);
        }
        fields.encode_into(&mut out, le, 0)?;
        pad_to(&mut out, 8);
        let body_start = out.len();
        for value in &self.body {
            value.encode_into(&mut out, le, 0)?;
        }
        let body_len = u32::try_from(out.len() - body_start).map_err(|_| Error::TooLarge)?;
        if out.len() > MAX_MESSAGE {
            return Err(Error::TooLarge);
        }
        out.get_mut(4..8)
            .ok_or(Error::Length)?
            .copy_from_slice(&if le {
                body_len.to_le_bytes()
            } else {
                body_len.to_be_bytes()
            });
        Ok(out)
    }

    /// Checks the header fields of this message against the grammar and the kind's rules.
    fn check_fields(&self) -> Result<(), Error> {
        if let Some(path) = &self.path
            && !object_path_valid(path)
        {
            return Err(Error::Path);
        }
        if let Some(name) = &self.interface
            && !interface_valid(name)
        {
            return Err(Error::Name);
        }
        if let Some(name) = &self.member
            && !member_valid(name)
        {
            return Err(Error::Name);
        }
        if let Some(name) = &self.error_name
            && !error_name_valid(name)
        {
            return Err(Error::Name);
        }
        for name in [&self.destination, &self.sender].into_iter().flatten() {
            if !bus_name_valid(name) {
                return Err(Error::Name);
            }
        }
        if self.reply_serial == Some(0) {
            return Err(Error::Serial);
        }
        let required = match self.kind {
            Kind::MethodCall => self.path.is_some() && self.member.is_some(),
            Kind::Signal => {
                self.path.is_some() && self.interface.is_some() && self.member.is_some()
            }
            Kind::Error => self.error_name.is_some() && self.reply_serial.is_some(),
            Kind::MethodReturn => self.reply_serial.is_some(),
        };
        if required { Ok(()) } else { Err(Error::Header) }
    }

    /// The header fields as `(yv)` values, in the order of the protocol's codes.
    fn header_fields(&self, sig: &str) -> Vec<Value> {
        let mut fields: Vec<(u8, Value)> = Vec::new();
        if let Some(path) = &self.path {
            fields.push((1, Value::ObjectPath(path.clone())));
        }
        if let Some(name) = &self.interface {
            fields.push((2, Value::Str(name.clone())));
        }
        if let Some(name) = &self.member {
            fields.push((3, Value::Str(name.clone())));
        }
        if let Some(name) = &self.error_name {
            fields.push((4, Value::Str(name.clone())));
        }
        if let Some(serial) = self.reply_serial {
            fields.push((5, Value::Uint32(serial)));
        }
        if let Some(name) = &self.destination {
            fields.push((6, Value::Str(name.clone())));
        }
        if let Some(name) = &self.sender {
            fields.push((7, Value::Str(name.clone())));
        }
        if !sig.is_empty() {
            fields.push((8, Value::Signature(sig.to_owned())));
        }
        fields
            .into_iter()
            .map(|(code, value)| {
                Value::Struct(vec![Value::Byte(code), Value::Variant(Box::new(value))])
            })
            .collect()
    }

    /// Decodes one complete message of at most [`MAX_VALUES`] values. `bytes` must hold exactly
    /// one frame: a short frame is [`Error::Truncated`] and bytes after it are [`Error::Trailing`].
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        Self::decode_within(bytes, MAX_VALUES)
    }

    /// Decodes one complete message, as [`Message::decode`] does, of at most `values` values
    /// (header fields included). A message with more is refused with [`Error::TooLarge`] as soon
    /// as the count is passed, so the memory a message can take is bounded by `values` and by the
    /// length of the frame, whatever its arrays say.
    pub fn decode_within(bytes: &[u8], values: usize) -> Result<Self, Error> {
        let total = frame_len(bytes)?;
        match bytes.len().cmp(&total) {
            std::cmp::Ordering::Less => return Err(Error::Truncated),
            std::cmp::Ordering::Greater => return Err(Error::Trailing),
            std::cmp::Ordering::Equal => {}
        }
        let (mut message, body_sig, mut r) = Self::header(bytes, values)?;
        validate(body_sig.as_bytes())?;
        let mut body = Vec::new();
        let mut at = 0;
        while at < body_sig.len() {
            let rest = body_sig.as_bytes().get(at..).ok_or(Error::Signature)?;
            let len = super::sig::complete_len(rest, 0)?;
            let one = rest.get(..len).ok_or(Error::Signature)?;
            body.push(decode_value(&mut r, one, 0)?);
            at += len;
        }
        if r.pos() != total {
            return Err(Error::Length);
        }
        message.body = body;
        Ok(message)
    }

    /// Decodes the header of a message and leaves its body unread: the kind, the flags, the
    /// serial and the header fields, with an empty `body`. The body signature is checked as a
    /// signature of the protocol only, because nothing is read by it here. `bytes` must hold the header
    /// ([`header_len`] bytes) and may hold any part of the body after it. This is what a reader
    /// needs to answer a call whose body it refuses ([`Error::is_refusal`]) or does not keep.
    pub fn decode_header(bytes: &[u8]) -> Result<Self, Error> {
        let head = header_len(bytes)?;
        let head = bytes.get(..head).ok_or(Error::Truncated)?;
        Self::header(head, MAX_VALUES).map(|(message, _, _)| message)
    }

    /// Reads the fixed header and the header fields of `bytes`, which must reach at least to the
    /// start of the body. Returns the message without its body, the signature of the body (a
    /// signature of the protocol, not yet checked as one this client reads by), and the reader at
    /// the start of the body.
    fn header(bytes: &[u8], values: usize) -> Result<(Self, String, Reader<'_>), Error> {
        let le = byte_order(bytes)?;
        let kind = Kind::from_code(*bytes.get(1).ok_or(Error::Truncated)?)?;
        let flags = *bytes.get(2).ok_or(Error::Truncated)?;
        let serial = read_u32(bytes.get(8..12).ok_or(Error::Truncated)?, le);
        if serial == 0 {
            return Err(Error::Serial);
        }
        let mut message = Self::new(kind);
        message.flags = flags;
        message.serial = serial;
        let mut r = Reader::new(bytes, 12, le).with_values(values);
        let fields = decode_value(&mut r, b"a(yv)", 0)?;
        r.pad_to(8)?;
        let mut body_sig: Option<String> = None;
        if let Value::Array { items, .. } = fields {
            for item in items {
                message.set_field(item, &mut body_sig)?;
            }
        }
        message.check_fields()?;
        Ok((message, body_sig.unwrap_or_default(), r))
    }

    /// Stores one decoded header field. A known field must have its protocol type and appear once;
    /// an unknown field is skipped, as the protocol asks. The signature field is returned through
    /// `body_sig`.
    fn set_field(&mut self, item: Value, body_sig: &mut Option<String>) -> Result<(), Error> {
        let Value::Struct(parts) = item else {
            return Err(Error::Header);
        };
        let mut parts = parts.into_iter();
        let (Some(Value::Byte(code)), Some(Value::Variant(value)), None) =
            (parts.next(), parts.next(), parts.next())
        else {
            return Err(Error::Header);
        };
        match (code, *value) {
            (1, Value::ObjectPath(path)) => set_once(&mut self.path, path)?,
            (2, Value::Str(name)) => set_once(&mut self.interface, name)?,
            (3, Value::Str(name)) => set_once(&mut self.member, name)?,
            (4, Value::Str(name)) => set_once(&mut self.error_name, name)?,
            (5, Value::Uint32(serial)) => set_once(&mut self.reply_serial, serial)?,
            (6, Value::Str(name)) => set_once(&mut self.destination, name)?,
            (7, Value::Str(name)) => set_once(&mut self.sender, name)?,
            (8, Value::Signature(sig)) => set_once(body_sig, sig)?,
            (9, Value::Uint32(count)) => {
                if count != 0 {
                    return Err(Error::Fds);
                }
            }
            (0..=9, _) => return Err(Error::Header),
            _ => {}
        }
        Ok(())
    }
}

fn set_once<T>(slot: &mut Option<T>, value: T) -> Result<(), Error> {
    if slot.is_some() {
        return Err(Error::Header);
    }
    *slot = Some(value);
    Ok(())
}

/// The byte order named by the first byte of a header.
fn byte_order(prefix: &[u8]) -> Result<bool, Error> {
    match prefix.first() {
        Some(&LITTLE) => Ok(true),
        Some(&BIG) => Ok(false),
        _ => Err(Error::Endian),
    }
}

fn read_u32(bytes: &[u8], le: bool) -> u32 {
    let mut word = [0u8; 4];
    word.copy_from_slice(&bytes[..4]);
    if le {
        u32::from_le_bytes(word)
    } else {
        u32::from_be_bytes(word)
    }
}

fn put_u32(out: &mut Vec<u8>, value: u32, le: bool) {
    let bytes = if le {
        value.to_le_bytes()
    } else {
        value.to_be_bytes()
    };
    out.extend_from_slice(&bytes);
}

fn pad_to(out: &mut Vec<u8>, align: usize) {
    while !out.len().is_multiple_of(align) {
        out.push(0);
    }
}

/// The length of the whole frame that starts with `prefix`, from its fixed header: the header
/// fields, the padding to the body, and the body. Needs the first [`FIXED`] bytes only, so a
/// reader can decide how much to read next. Refuses a frame over [`MAX_MESSAGE`], a header
/// array over [`MAX_ARRAY`], an unknown byte order, and another protocol version.
pub fn frame_len(prefix: &[u8]) -> Result<usize, Error> {
    let total = frame_extent(prefix)?;
    header_len(prefix)?;
    if total > MAX_MESSAGE {
        return Err(Error::TooLarge);
    }
    Ok(total)
}

/// The length of the whole frame that starts with `prefix`, as [`frame_len`] gives it, but
/// bounded by the protocol's own limits only ([`PROTOCOL_MAX_MESSAGE`], [`PROTOCOL_MAX_ARRAY`]),
/// not by this client's. A reader uses it to pass over a frame that [`frame_len`] refuses: such a
/// frame is one a bus relays, and the reader must stay in step with the messages after it.
pub fn frame_extent(prefix: &[u8]) -> Result<usize, Error> {
    let (body_len, fields_len) = fixed_lengths(prefix)?;
    if fields_len > PROTOCOL_MAX_ARRAY {
        return Err(Error::TooLarge);
    }
    let fields_end = FIXED.checked_add(fields_len).ok_or(Error::TooLarge)?;
    let body_start = fields_end
        .checked_add(alignment_gap(fields_end, 8))
        .ok_or(Error::TooLarge)?;
    let total = body_start.checked_add(body_len).ok_or(Error::TooLarge)?;
    if total > PROTOCOL_MAX_MESSAGE {
        return Err(Error::TooLarge);
    }
    Ok(total)
}

/// The length of the header of the frame that starts with `prefix`: the fixed part, the header
/// fields and the padding to the body. Refuses a header array over [`MAX_ARRAY`], an unknown byte
/// order, and another protocol version.
pub fn header_len(prefix: &[u8]) -> Result<usize, Error> {
    let (_, fields_len) = fixed_lengths(prefix)?;
    if fields_len > MAX_ARRAY {
        return Err(Error::TooLarge);
    }
    let fields_end = FIXED.checked_add(fields_len).ok_or(Error::TooLarge)?;
    fields_end
        .checked_add(alignment_gap(fields_end, 8))
        .ok_or(Error::TooLarge)
}

/// The body length and the length of the header fields that the fixed header of `prefix` names,
/// after the checks of its byte order and its version.
fn fixed_lengths(prefix: &[u8]) -> Result<(usize, usize), Error> {
    if prefix.len() < FIXED {
        return Err(Error::Truncated);
    }
    let le = byte_order(prefix)?;
    if prefix[3] != VERSION {
        return Err(Error::Version);
    }
    let body_len = usize::try_from(read_u32(&prefix[4..8], le)).map_err(|_| Error::TooLarge)?;
    let fields_len = usize::try_from(read_u32(&prefix[12..16], le)).map_err(|_| Error::TooLarge)?;
    Ok((body_len, fields_len))
}

/// The number of zero bytes that pad `at` up to a multiple of `align`.
fn alignment_gap(at: usize, align: usize) -> usize {
    (align - at % align) % align
}
