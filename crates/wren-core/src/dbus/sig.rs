// SPDX-License-Identifier: AGPL-3.0-or-later
//! The signature grammar of the D-Bus wire format: how long one complete type is, and whether a
//! whole signature is valid. Every function takes the bytes that follow the type and returns the
//! length it reads, so no caller can read past its own data.

use super::{Error, MAX_DEPTH, MAX_SIGNATURE};

/// Whether a type code is a basic type (a single code that is not a container).
pub(crate) fn is_basic(code: u8) -> bool {
    matches!(
        code,
        b'y' | b'b' | b'n' | b'q' | b'i' | b'u' | b'x' | b't' | b'd' | b's' | b'o' | b'g'
    )
}

/// The alignment of a value of the type that starts with `code`, in bytes.
pub(crate) fn alignment(code: u8) -> usize {
    match code {
        b'y' | b'g' | b'v' => 1,
        b'n' | b'q' => 2,
        b'b' | b'i' | b'u' | b's' | b'o' | b'a' => 4,
        _ => 8,
    }
}

/// The length of the complete type at the start of `sig`, where `depth` is the number of
/// containers around it. Refuses a malformed type, a type nested deeper than [`MAX_DEPTH`], an
/// empty struct, and a file descriptor type (`h`).
pub(crate) fn complete_len(sig: &[u8], depth: usize) -> Result<usize, Error> {
    let code = *sig.first().ok_or(Error::Signature)?;
    if is_basic(code) || code == b'v' {
        return Ok(1);
    }
    match code {
        b'h' => Err(Error::Fds),
        b'a' => {
            if depth >= MAX_DEPTH {
                return Err(Error::TooLarge);
            }
            let rest = sig.get(1..).ok_or(Error::Signature)?;
            if rest.first() == Some(&b'{') {
                Ok(1 + dict_len(rest, depth + 1)?)
            } else {
                Ok(1 + complete_len(rest, depth + 1)?)
            }
        }
        b'(' => {
            if depth >= MAX_DEPTH {
                return Err(Error::TooLarge);
            }
            let mut at = 1;
            let mut fields = 0;
            loop {
                match sig.get(at) {
                    Some(b')') => break,
                    Some(_) => {
                        let rest = sig.get(at..).ok_or(Error::Signature)?;
                        at += complete_len(rest, depth + 1)?;
                        fields += 1;
                    }
                    None => return Err(Error::Signature),
                }
            }
            if fields == 0 {
                return Err(Error::Signature);
            }
            Ok(at + 1)
        }
        _ => Err(Error::Signature),
    }
}

/// The length of the dictionary entry `{kv}` at the start of `sig`: a basic key and one complete
/// value. A dictionary entry is valid only as the element of an array, which the caller checks.
pub(crate) fn dict_len(sig: &[u8], depth: usize) -> Result<usize, Error> {
    if sig.first() != Some(&b'{') {
        return Err(Error::Signature);
    }
    if depth >= MAX_DEPTH {
        return Err(Error::TooLarge);
    }
    let key = *sig.get(1).ok_or(Error::Signature)?;
    if !is_basic(key) {
        return Err(Error::Signature);
    }
    let rest = sig.get(2..).ok_or(Error::Signature)?;
    let value = complete_len(rest, depth + 1)?;
    if rest.get(value) != Some(&b'}') {
        return Err(Error::Signature);
    }
    Ok(2 + value + 1)
}

/// Checks that `sig` is exactly one complete type, at `depth` containers.
pub(crate) fn single(sig: &[u8], depth: usize) -> Result<(), Error> {
    if complete_len(sig, depth)? == sig.len() {
        Ok(())
    } else {
        Err(Error::Signature)
    }
}

/// Checks a whole signature: at most [`MAX_SIGNATURE`] bytes, and a run of complete types with
/// nothing left over.
pub(crate) fn validate(sig: &[u8]) -> Result<(), Error> {
    if sig.len() > MAX_SIGNATURE {
        return Err(Error::TooLarge);
    }
    let mut at = 0;
    while at < sig.len() {
        let rest = sig.get(at..).ok_or(Error::Signature)?;
        at += complete_len(rest, 0)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_and_container_types_have_their_lengths() {
        assert_eq!(complete_len(b"y", 0), Ok(1));
        assert_eq!(complete_len(b"v", 0), Ok(1));
        assert_eq!(complete_len(b"ai", 0), Ok(2));
        assert_eq!(complete_len(b"(iiay)", 0), Ok(6));
        assert_eq!(complete_len(b"a{sv}", 0), Ok(5));
        assert_eq!(complete_len(b"a(iiay)", 0), Ok(7));
    }

    #[test]
    fn malformed_and_refused_types_are_errors() {
        assert_eq!(complete_len(b"", 0), Err(Error::Signature));
        assert_eq!(complete_len(b"a", 0), Err(Error::Signature));
        assert_eq!(complete_len(b"()", 0), Err(Error::Signature));
        assert_eq!(complete_len(b"(i", 0), Err(Error::Signature));
        assert_eq!(complete_len(b"{sv}", 0), Err(Error::Signature));
        assert_eq!(complete_len(b"a{vs}", 0), Err(Error::Signature));
        assert_eq!(complete_len(b"a{s", 0), Err(Error::Signature));
        assert_eq!(complete_len(b"h", 0), Err(Error::Fds));
        assert_eq!(complete_len(b"ah", 0), Err(Error::Fds));
        assert_eq!(complete_len(b"Z", 0), Err(Error::Signature));
        assert_eq!(complete_len(b")", 0), Err(Error::Signature));
    }

    #[test]
    fn nesting_is_capped_at_the_depth_limit() {
        let ok = "a".repeat(MAX_DEPTH) + "y";
        assert!(complete_len(ok.as_bytes(), 0).is_ok());
        let deep = "a".repeat(MAX_DEPTH + 1) + "y";
        assert_eq!(
            complete_len(deep.as_bytes(), 0),
            Err(Error::TooLarge),
            "one level past the cap"
        );
        let structs = "(".repeat(MAX_DEPTH + 1) + "y" + &")".repeat(MAX_DEPTH + 1);
        assert_eq!(
            complete_len(structs.as_bytes(), 0),
            Err(Error::TooLarge),
            "structs count too"
        );
    }

    #[test]
    fn a_whole_signature_is_checked_for_length_and_leftovers() {
        assert_eq!(validate(b""), Ok(()));
        assert_eq!(validate(b"sssu"), Ok(()));
        assert_eq!(validate(b"ai)"), Err(Error::Signature));
        assert_eq!(validate(&[b'y'; MAX_SIGNATURE]), Ok(()));
        assert_eq!(
            validate(&[b'y'; MAX_SIGNATURE + 1]),
            Err(Error::TooLarge),
            "one byte past the cap"
        );
    }

    #[test]
    fn single_needs_exactly_one_complete_type() {
        assert_eq!(single(b"a(yv)", 0), Ok(()));
        assert_eq!(single(b"yy", 0), Err(Error::Signature));
        assert_eq!(single(b"a", 0), Err(Error::Signature));
    }
}
