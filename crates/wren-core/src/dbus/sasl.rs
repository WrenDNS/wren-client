// SPDX-License-Identifier: AGPL-3.0-or-later
//! The authentication conversation of the D-Bus session (SASL, as the bus speaks it). The client
//! uses one mechanism, `EXTERNAL`, with its own user id, and sends `BEGIN` after the bus says `OK`.
//! Every line is ASCII, ends with CRLF, and is at most [`MAX_LINE`] bytes. Descriptor passing
//! (`NEGOTIATE_UNIX_FD`, `AGREE_UNIX_FD`) is never asked for, so an `AGREE_UNIX_FD` line is refused.

use super::Error;

/// The longest line of the conversation, CRLF included.
pub const MAX_LINE: usize = 1024;
/// The line that ends the conversation and starts the messages.
pub const BEGIN_LINE: &[u8] = b"BEGIN\r\n";

/// A line the bus sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerLine {
    /// `OK <guid>`: the bus accepted the authentication. The guid is 32 hexadecimal digits.
    Ok(String),
    /// `REJECTED`: the bus refused the mechanism.
    Rejected,
    /// `ERROR`: the bus failed the conversation. Its text is not kept.
    Failed,
}

/// The first line the client sends: a NUL byte, then `AUTH EXTERNAL` with the user id as the hex
/// of its decimal digits, and CRLF.
pub fn auth_external_line(uid: u32) -> Vec<u8> {
    let mut line = b"\0AUTH EXTERNAL ".to_vec();
    for digit in uid.to_string().bytes() {
        line.extend_from_slice(format!("{digit:02x}").as_bytes());
    }
    line.extend_from_slice(b"\r\n");
    line
}

/// Reads one line the bus sent. `line` is the line with its CRLF.
pub fn parse_line(line: &[u8]) -> Result<ServerLine, Error> {
    if line.len() > MAX_LINE {
        return Err(Error::TooLarge);
    }
    let text = line.strip_suffix(b"\r\n").ok_or(Error::Line)?;
    if text.iter().any(|byte| !(0x20..=0x7e).contains(byte)) {
        return Err(Error::Line);
    }
    let text = std::str::from_utf8(text).map_err(|_| Error::Line)?;
    let (command, rest) = match text.split_once(' ') {
        Some((command, rest)) => (command, Some(rest)),
        None => (text, None),
    };
    match (command, rest) {
        ("OK", Some(guid)) if is_guid(guid) => Ok(ServerLine::Ok(guid.to_owned())),
        ("REJECTED", _) => Ok(ServerLine::Rejected),
        ("ERROR", _) => Ok(ServerLine::Failed),
        ("AGREE_UNIX_FD", _) => Err(Error::Fds),
        _ => Err(Error::Line),
    }
}

/// Whether `text` is a bus guid: 32 hexadecimal digits.
fn is_guid(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_client_line_hex_encodes_the_user_id() {
        assert_eq!(auth_external_line(0), b"\0AUTH EXTERNAL 30\r\n".to_vec());
        assert_eq!(
            auth_external_line(1000),
            b"\0AUTH EXTERNAL 31303030\r\n".to_vec()
        );
    }

    #[test]
    fn the_bus_lines_are_read() {
        let guid = "0123456789abcdef0123456789ABCDEF";
        assert_eq!(
            parse_line(format!("OK {guid}\r\n").as_bytes()),
            Ok(ServerLine::Ok(guid.to_owned()))
        );
        assert_eq!(
            parse_line(b"REJECTED EXTERNAL\r\n"),
            Ok(ServerLine::Rejected)
        );
        assert_eq!(parse_line(b"ERROR \"no\"\r\n"), Ok(ServerLine::Failed));
        assert_eq!(parse_line(b"ERROR\r\n"), Ok(ServerLine::Failed));
    }

    #[test]
    fn a_line_that_is_not_one_of_these_is_refused() {
        let guid = "0123456789abcdef0123456789abcdef";
        assert_eq!(parse_line(b"OK\r\n"), Err(Error::Line), "no guid");
        assert_eq!(parse_line(b"OK abc\r\n"), Err(Error::Line), "a short guid");
        assert_eq!(
            parse_line(format!("OK {guid}x\r\n").as_bytes()),
            Err(Error::Line)
        );
        assert_eq!(parse_line(b"DATA\r\n"), Err(Error::Line));
        assert_eq!(parse_line(b"AGREE_UNIX_FD\r\n"), Err(Error::Fds));
        assert_eq!(
            parse_line(b"OK 0123\n"),
            Err(Error::Line),
            "no carriage return"
        );
        assert_eq!(parse_line(b"\r\n"), Err(Error::Line), "an empty line");
        assert_eq!(
            parse_line(b"REJECTED\x00\r\n"),
            Err(Error::Line),
            "a NUL byte"
        );
        assert_eq!(
            parse_line(b"REJECTED \xc3\xa9\r\n"),
            Err(Error::Line),
            "not ASCII"
        );
    }

    #[test]
    fn a_line_over_the_limit_is_refused_before_it_is_read() {
        let mut long = b"ERROR ".to_vec();
        long.extend(std::iter::repeat_n(b'x', MAX_LINE));
        long.extend_from_slice(b"\r\n");
        assert_eq!(parse_line(&long), Err(Error::TooLarge));
        let mut exact = b"ERROR ".to_vec();
        exact.extend(std::iter::repeat_n(b'x', MAX_LINE - 8));
        exact.extend_from_slice(b"\r\n");
        assert_eq!(exact.len(), MAX_LINE);
        assert_eq!(parse_line(&exact), Ok(ServerLine::Failed));
    }
}
