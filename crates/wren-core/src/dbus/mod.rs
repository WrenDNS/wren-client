// SPDX-License-Identifier: AGPL-3.0-or-later
//! The D-Bus wire format and the SASL line rules of the Linux tray (design sections 3.4, 3.5 and
//! 10.1). Pure functions only: no socket, no clock, no file. The native layer (`wren-sys-linux`)
//! moves the bytes; this module turns bytes into messages and messages into bytes, and refuses
//! every input it cannot prove well formed.
//!
//! The rules, and the limits this client chooses (all far below the protocol's own):
//!
//! - A message is at most [`MAX_MESSAGE`] bytes, counting its header. An array's data is at most
//!   [`MAX_ARRAY`] bytes. A signature is at most [`MAX_SIGNATURE`] bytes. Containers may nest at
//!   most [`MAX_DEPTH`] deep (variants count as containers). A message holds at most
//!   [`MAX_VALUES`] values, because a value in memory is many times its bytes on the wire.
//! - A message that is well formed and only passes one of these limits is refused with
//!   [`Error::TooLarge`] (or [`Error::Fds`] for a descriptor type). A reader can tell that refusal
//!   from a malformed message ([`Error::is_refusal`]): another program can send such a message
//!   through the bus, so it must cost the reader that one message and not its connection.
//! - Byte order: the encoder writes little-endian only. The decoder reads both orders, the flag byte
//!   of the header says which, and every length and number is read in that order.
//! - Protocol version 1 only. Message types other than the four the protocol defines are refused.
//! - Descriptor passing is never negotiated. A message whose signature has the type `h`, or whose
//!   header names a non-zero `UNIX_FDS` count, is refused.
//! - Padding bytes must be zero. A message has no bytes after its last value.
//! - Strings are UTF-8 with no NUL byte inside and a NUL terminator. Object paths, signatures, and
//!   the bus, interface, member and error names are checked against the protocol's grammar.
//! - Every length is checked against the bytes that are really there, with checked arithmetic.
//!   Nothing is allocated for a length before the bytes behind it are read.

pub mod message;
pub mod names;
pub mod sasl;
mod sig;
mod value;

#[cfg(test)]
mod tests;

pub use message::{Kind, Message, frame_extent, frame_len, header_len};
pub use value::Value;

/// The largest message the client reads or writes, header included (1 MiB; the protocol allows
/// 128 MiB).
pub const MAX_MESSAGE: usize = 1 << 20;
/// The largest data of one array, in bytes (64 KiB).
pub const MAX_ARRAY: usize = 64 * 1024;
/// The longest signature, in bytes (the protocol's own limit).
pub const MAX_SIGNATURE: usize = 255;
/// The deepest nesting of containers, variants included (the protocol allows 64).
pub const MAX_DEPTH: usize = 16;
/// The most values one message holds, header fields included: every basic value and every
/// container counts as one. A reader that keeps messages can ask for fewer
/// ([`Message::decode_within`]).
pub const MAX_VALUES: usize = 16 * 1024;
/// The largest message the protocol itself allows (128 MiB). A frame that says it is longer is
/// not a frame.
pub const PROTOCOL_MAX_MESSAGE: usize = 1 << 27;
/// The largest array the protocol itself allows (64 MiB), which bounds the header fields.
pub const PROTOCOL_MAX_ARRAY: usize = 1 << 26;

/// Why bytes or a value were refused. The variants carry no content of the message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The bytes end before the value or the message does.
    Truncated,
    /// A limit of this module is passed (message, array, signature, nesting, or number of values).
    TooLarge,
    /// Bytes are left after the message or the value that should fill them.
    Trailing,
    /// A padding byte that must be zero is not.
    Padding,
    /// A length does not match the data that follows it.
    Length,
    /// The endianness flag of a header is neither `l` nor `B`.
    Endian,
    /// The protocol version of a header is not 1.
    Version,
    /// A boolean is neither 0 nor 1.
    Boolean,
    /// A string is not UTF-8, has a NUL byte inside, or lacks its NUL terminator.
    String,
    /// A signature is malformed, too long, or has an empty struct.
    Signature,
    /// An object path does not follow the protocol's grammar.
    Path,
    /// A bus, interface, member or error name does not follow the protocol's grammar.
    Name,
    /// A type code this client does not read or write.
    Type,
    /// A file descriptor is carried, or its type appears in a signature.
    Fds,
    /// A header field is missing, repeated, or of the wrong type, or the message type is unknown.
    Header,
    /// A value does not match the element signature of its array, or the body signature.
    Mismatch,
    /// A message serial is zero.
    Serial,
    /// A line of the authentication conversation is not one the client expects.
    Line,
}

impl Error {
    /// Whether the error says that a message passes a limit this client chose, or names a
    /// descriptor type, and says nothing against its form. The bus relays such a message from any
    /// program of the session, so its reader drops the message and keeps the connection. Every
    /// other error is a malformed message, which a bus never relays.
    pub fn is_refusal(self) -> bool {
        matches!(self, Self::TooLarge | Self::Fds)
    }
}
