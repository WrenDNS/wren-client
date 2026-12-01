// SPDX-License-Identifier: AGPL-3.0-or-later
//! The values of the D-Bus wire format: their types, their encoding, and their decoding from bytes
//! with every check of the format (padding, lengths, UTF-8, NUL bytes, grammar of paths and
//! signatures, booleans, nesting). The decoder reads the bytes that a signature asks for and no
//! more; the encoder refuses a value that the decoder would refuse.

use super::names::object_path_valid;
use super::sig::{alignment, complete_len, is_basic, single};
use super::{Error, MAX_ARRAY, MAX_DEPTH, MAX_MESSAGE, MAX_VALUES};

/// One value of the wire format.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// `y`, a byte.
    Byte(u8),
    /// `b`, a boolean (a 32-bit word that is 0 or 1 on the wire).
    Bool(bool),
    /// `n`, a 16-bit signed integer.
    Int16(i16),
    /// `q`, a 16-bit unsigned integer.
    Uint16(u16),
    /// `i`, a 32-bit signed integer.
    Int32(i32),
    /// `u`, a 32-bit unsigned integer.
    Uint32(u32),
    /// `x`, a 64-bit signed integer.
    Int64(i64),
    /// `t`, a 64-bit unsigned integer.
    Uint64(u64),
    /// `d`, a double.
    Double(f64),
    /// `s`, a string.
    Str(String),
    /// `o`, an object path.
    ObjectPath(String),
    /// `g`, a signature.
    Signature(String),
    /// `a`, an array. `element` is the signature of the element type; every item has that
    /// signature (a dictionary is an array of `{...}` entries).
    Array {
        /// The signature of one element, for example `s`, `(iiay)` or `{sv}`.
        element: String,
        /// The elements.
        items: Vec<Value>,
    },
    /// `(...)`, a struct of one or more fields.
    Struct(Vec<Value>),
    /// `v`, a variant: a value with its own signature.
    Variant(Box<Value>),
    /// `{kv}`, a dictionary entry. Its key is a basic value.
    DictEntry(Box<Value>, Box<Value>),
}

impl Value {
    /// The signature of this value, as it appears on the wire.
    pub fn signature(&self) -> String {
        let mut out = String::new();
        self.push_signature(&mut out);
        out
    }

    fn push_signature(&self, out: &mut String) {
        let code = match self {
            Self::Byte(_) => 'y',
            Self::Bool(_) => 'b',
            Self::Int16(_) => 'n',
            Self::Uint16(_) => 'q',
            Self::Int32(_) => 'i',
            Self::Uint32(_) => 'u',
            Self::Int64(_) => 'x',
            Self::Uint64(_) => 't',
            Self::Double(_) => 'd',
            Self::Str(_) => 's',
            Self::ObjectPath(_) => 'o',
            Self::Signature(_) => 'g',
            Self::Variant(_) => 'v',
            Self::Array { element, .. } => {
                out.push('a');
                out.push_str(element);
                return;
            }
            Self::Struct(fields) => {
                out.push('(');
                for field in fields {
                    field.push_signature(out);
                }
                out.push(')');
                return;
            }
            Self::DictEntry(key, value) => {
                out.push('{');
                key.push_signature(out);
                value.push_signature(out);
                out.push('}');
                return;
            }
        };
        out.push(code);
    }

    /// A string value.
    pub fn string(text: &str) -> Self {
        Self::Str(text.to_owned())
    }

    /// An array of `element` items. Refused when `element` is not one complete type.
    pub fn array(element: &str, items: Vec<Value>) -> Result<Self, Error> {
        array_type_ok(element.as_bytes(), 0)?;
        Ok(Self::Array {
            element: element.to_owned(),
            items,
        })
    }

    /// A struct of fields. Refused when there are none.
    pub fn structure(fields: Vec<Value>) -> Result<Self, Error> {
        if fields.is_empty() {
            return Err(Error::Signature);
        }
        Ok(Self::Struct(fields))
    }

    /// The text of a string-like value (`s`, `o`, `g`), or `None` for any other value.
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Str(text) | Self::ObjectPath(text) | Self::Signature(text) => Some(text),
            _ => None,
        }
    }

    /// The value of a 32-bit unsigned integer, or `None`.
    pub fn as_u32(&self) -> Option<u32> {
        match self {
            Self::Uint32(number) => Some(*number),
            _ => None,
        }
    }

    /// The value of a 32-bit signed integer, or `None`.
    pub fn as_i32(&self) -> Option<i32> {
        match self {
            Self::Int32(number) => Some(*number),
            _ => None,
        }
    }

    /// The value of a boolean, or `None`.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(flag) => Some(*flag),
            _ => None,
        }
    }

    /// The value inside a variant, or `None` when this is not a variant.
    pub fn unwrap_variant(&self) -> Option<&Value> {
        match self {
            Self::Variant(inner) => Some(inner),
            _ => None,
        }
    }

    /// The number of values this value is made of: itself, and every value inside it. The decoder
    /// counts the same way against its limit (see [`Reader::with_values`]).
    pub(crate) fn count(&self) -> usize {
        let inside: usize = match self {
            Self::Array { items, .. } | Self::Struct(items) => items.iter().map(Self::count).sum(),
            Self::Variant(inner) => inner.count(),
            Self::DictEntry(key, value) => key.count().saturating_add(value.count()),
            _ => 0,
        };
        inside.saturating_add(1)
    }

    /// Appends the encoding of this value to `out`. `out` holds the whole message so far, so
    /// alignment is measured from its start. `depth` counts the containers around the value.
    pub(crate) fn encode_into(
        &self,
        out: &mut Vec<u8>,
        le: bool,
        depth: usize,
    ) -> Result<(), Error> {
        match self {
            Self::Byte(v) => out.push(*v),
            Self::Bool(v) => {
                pad(out, 4);
                put(out, &u32::from(*v).to_le_bytes(), le);
            }
            Self::Int16(v) => {
                pad(out, 2);
                put(out, &v.to_le_bytes(), le);
            }
            Self::Uint16(v) => {
                pad(out, 2);
                put(out, &v.to_le_bytes(), le);
            }
            Self::Int32(v) => {
                pad(out, 4);
                put(out, &v.to_le_bytes(), le);
            }
            Self::Uint32(v) => {
                pad(out, 4);
                put(out, &v.to_le_bytes(), le);
            }
            Self::Int64(v) => {
                pad(out, 8);
                put(out, &v.to_le_bytes(), le);
            }
            Self::Uint64(v) => {
                pad(out, 8);
                put(out, &v.to_le_bytes(), le);
            }
            Self::Double(v) => {
                pad(out, 8);
                put(out, &v.to_bits().to_le_bytes(), le);
            }
            Self::Str(text) => put_string(out, text, le)?,
            Self::ObjectPath(path) => {
                if !object_path_valid(path) {
                    return Err(Error::Path);
                }
                put_string(out, path, le)?;
            }
            Self::Signature(sig) => put_signature(out, sig.as_bytes())?,
            Self::Array { element, items } => {
                encode_array(out, element, items, le, depth)?;
            }
            Self::Struct(fields) => {
                enter(depth)?;
                if fields.is_empty() {
                    return Err(Error::Signature);
                }
                pad(out, 8);
                for field in fields {
                    field.encode_into(out, le, depth + 1)?;
                }
            }
            Self::Variant(inner) => {
                enter(depth)?;
                let sig = inner.signature();
                single(sig.as_bytes(), depth + 1)?;
                put_signature(out, sig.as_bytes())?;
                inner.encode_into(out, le, depth + 1)?;
            }
            Self::DictEntry(key, value) => {
                enter(depth)?;
                if !key.is_basic_value() {
                    return Err(Error::Mismatch);
                }
                pad(out, 8);
                key.encode_into(out, le, depth + 1)?;
                value.encode_into(out, le, depth + 1)?;
            }
        }
        Ok(())
    }

    /// Whether this value is of a basic type (the only type a dictionary key may have).
    fn is_basic_value(&self) -> bool {
        match self {
            Self::Byte(_)
            | Self::Bool(_)
            | Self::Int16(_)
            | Self::Uint16(_)
            | Self::Int32(_)
            | Self::Uint32(_)
            | Self::Int64(_)
            | Self::Uint64(_)
            | Self::Double(_)
            | Self::Str(_)
            | Self::ObjectPath(_)
            | Self::Signature(_) => true,
            Self::Array { .. } | Self::Struct(_) | Self::Variant(_) | Self::DictEntry(..) => false,
        }
    }
}

/// Checks that `element` is one complete element type of an array at `depth` containers. A
/// dictionary entry (`{kv}`) is valid here and nowhere else, so the check goes through the array
/// type as a whole.
fn array_type_ok(element: &[u8], depth: usize) -> Result<(), Error> {
    let mut whole = Vec::with_capacity(element.len() + 1);
    whole.push(b'a');
    whole.extend_from_slice(element);
    if complete_len(&whole, depth)? == whole.len() {
        Ok(())
    } else {
        Err(Error::Signature)
    }
}

/// Refuses to enter a container when the nesting is at its cap.
fn enter(depth: usize) -> Result<(), Error> {
    if depth >= MAX_DEPTH {
        Err(Error::TooLarge)
    } else {
        Ok(())
    }
}

/// Pads `out` with zero bytes to a multiple of `align`.
fn pad(out: &mut Vec<u8>, align: usize) {
    while !out.len().is_multiple_of(align) {
        out.push(0);
    }
}

/// Writes `bytes` (little-endian) in the chosen order.
fn put(out: &mut Vec<u8>, bytes: &[u8], le: bool) {
    if le {
        out.extend_from_slice(bytes);
    } else {
        out.extend(bytes.iter().rev());
    }
}

fn put_string(out: &mut Vec<u8>, text: &str, le: bool) -> Result<(), Error> {
    if text.as_bytes().contains(&0) {
        return Err(Error::String);
    }
    let len = u32::try_from(text.len()).map_err(|_| Error::TooLarge)?;
    if text.len() + 16 > MAX_MESSAGE {
        return Err(Error::TooLarge);
    }
    pad(out, 4);
    put(out, &len.to_le_bytes(), le);
    out.extend_from_slice(text.as_bytes());
    out.push(0);
    Ok(())
}

fn put_signature(out: &mut Vec<u8>, sig: &[u8]) -> Result<(), Error> {
    super::sig::validate_named(sig)?;
    let len = u8::try_from(sig.len()).map_err(|_| Error::TooLarge)?;
    out.push(len);
    out.extend_from_slice(sig);
    out.push(0);
    Ok(())
}

fn encode_array(
    out: &mut Vec<u8>,
    element: &str,
    items: &[Value],
    le: bool,
    depth: usize,
) -> Result<(), Error> {
    enter(depth)?;
    let element_sig = element.as_bytes();
    array_type_ok(element_sig, depth)?;
    let code = element_sig.first().copied().unwrap_or(b'y');
    pad(out, 4);
    let length_at = out.len();
    put(out, &0u32.to_le_bytes(), le);
    // The padding before the first element is written even when the array is empty, and is not
    // counted in the length.
    pad(out, alignment(code));
    let data_start = out.len();
    for item in items {
        if item.signature() != element {
            return Err(Error::Mismatch);
        }
        item.encode_into(out, le, depth + 1)?;
        if out.len() - data_start > MAX_ARRAY {
            return Err(Error::TooLarge);
        }
    }
    let len = u32::try_from(out.len() - data_start).map_err(|_| Error::TooLarge)?;
    let field = out.get_mut(length_at..length_at + 4).ok_or(Error::Length)?;
    let bytes = if le {
        len.to_le_bytes()
    } else {
        len.to_be_bytes()
    };
    field.copy_from_slice(&bytes);
    Ok(())
}

/// A reader over the bytes of one message. Every read is checked against the end of the message
/// and against `limit`, the end of the array being read. The reader also counts the values it
/// reads: a value in memory is many times larger than its bytes on the wire (a byte of a byte array
/// becomes a whole [`Value`]), so the count, not the byte length, bounds what one message costs.
pub(crate) struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
    limit: usize,
    le: bool,
    /// How many more values may be read.
    values: usize,
}

impl<'a> Reader<'a> {
    /// A reader at `pos`, over the whole of `buf`, reading in the given order.
    pub(crate) fn new(buf: &'a [u8], pos: usize, le: bool) -> Self {
        Self {
            limit: buf.len(),
            buf,
            pos,
            le,
            values: MAX_VALUES,
        }
    }

    /// The same reader, allowed to read at most `values` values in all.
    pub(crate) fn with_values(mut self, values: usize) -> Self {
        self.values = values;
        self
    }

    /// The current offset.
    pub(crate) fn pos(&self) -> usize {
        self.pos
    }

    /// Skips the padding up to a multiple of `align`. Each skipped byte must be zero.
    pub(crate) fn pad_to(&mut self, align: usize) -> Result<(), Error> {
        let target = self.pos.checked_add(align - 1).ok_or(Error::Truncated)? / align * align;
        if target > self.limit {
            return Err(Error::Truncated);
        }
        let gap = self.buf.get(self.pos..target).ok_or(Error::Truncated)?;
        if gap.iter().any(|byte| *byte != 0) {
            return Err(Error::Padding);
        }
        self.pos = target;
        Ok(())
    }

    /// The next `count` bytes, without alignment.
    pub(crate) fn take(&mut self, count: usize) -> Result<&'a [u8], Error> {
        let end = self.pos.checked_add(count).ok_or(Error::Truncated)?;
        if end > self.limit {
            return Err(Error::Truncated);
        }
        let bytes = self.buf.get(self.pos..end).ok_or(Error::Truncated)?;
        self.pos = end;
        Ok(bytes)
    }

    /// A 32-bit unsigned integer, aligned to four bytes.
    pub(crate) fn u32(&mut self) -> Result<u32, Error> {
        self.pad_to(4)?;
        let bytes: [u8; 4] = self.take(4)?.try_into().map_err(|_| Error::Truncated)?;
        Ok(if self.le {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        })
    }

    /// A value of `N` bytes in the chosen order, after its alignment.
    fn fixed<const N: usize>(&mut self, align: usize) -> Result<[u8; N], Error> {
        self.pad_to(align)?;
        let mut bytes: [u8; N] = self.take(N)?.try_into().map_err(|_| Error::Truncated)?;
        if !self.le {
            bytes.reverse();
        }
        Ok(bytes)
    }

    fn string(&mut self) -> Result<&'a str, Error> {
        let len = usize::try_from(self.u32()?).map_err(|_| Error::TooLarge)?;
        let bytes = self.take(len)?;
        if self.take(1)? != [0] {
            return Err(Error::String);
        }
        if bytes.contains(&0) {
            return Err(Error::String);
        }
        std::str::from_utf8(bytes).map_err(|_| Error::String)
    }

    fn signature(&mut self) -> Result<&'a [u8], Error> {
        let len = usize::from(self.take(1)?[0]);
        let sig = self.take(len)?;
        if self.take(1)? != [0] {
            return Err(Error::Signature);
        }
        Ok(sig)
    }
}

/// Reads one value of the complete type `sig` (exactly one type), at `depth` containers.
pub(crate) fn decode_value(r: &mut Reader<'_>, sig: &[u8], depth: usize) -> Result<Value, Error> {
    let code = *sig.first().ok_or(Error::Signature)?;
    r.values = r.values.checked_sub(1).ok_or(Error::TooLarge)?;
    Ok(match code {
        b'y' => Value::Byte(r.take(1)?[0]),
        b'b' => match r.u32()? {
            0 => Value::Bool(false),
            1 => Value::Bool(true),
            _ => return Err(Error::Boolean),
        },
        b'n' => Value::Int16(i16::from_le_bytes(r.fixed::<2>(2)?)),
        b'q' => Value::Uint16(u16::from_le_bytes(r.fixed::<2>(2)?)),
        b'i' => Value::Int32(i32::from_le_bytes(r.fixed::<4>(4)?)),
        b'u' => Value::Uint32(u32::from_le_bytes(r.fixed::<4>(4)?)),
        b'x' => Value::Int64(i64::from_le_bytes(r.fixed::<8>(8)?)),
        b't' => Value::Uint64(u64::from_le_bytes(r.fixed::<8>(8)?)),
        b'd' => Value::Double(f64::from_bits(u64::from_le_bytes(r.fixed::<8>(8)?))),
        b's' => Value::Str(r.string()?.to_owned()),
        b'o' => {
            let path = r.string()?;
            if !object_path_valid(path) {
                return Err(Error::Path);
            }
            Value::ObjectPath(path.to_owned())
        }
        b'g' => {
            // A signature that is a value names types and nothing is read by it: it may name
            // what this client does not read (see `sig::validate_named`).
            let sig = r.signature()?;
            super::sig::validate_named(sig)?;
            Value::Signature(text_of(sig)?)
        }
        b'v' => {
            enter(depth)?;
            let inner_sig = r.signature()?;
            single(inner_sig, depth + 1)?;
            let inner = decode_value(r, inner_sig, depth + 1)?;
            Value::Variant(Box::new(inner))
        }
        b'a' => {
            enter(depth)?;
            let whole = complete_len(sig, depth)?;
            let element = sig.get(1..whole).ok_or(Error::Signature)?;
            let len = usize::try_from(r.u32()?).map_err(|_| Error::TooLarge)?;
            if len > MAX_ARRAY {
                return Err(Error::TooLarge);
            }
            let first = element.first().copied().unwrap_or(b'y');
            r.pad_to(alignment(first))?;
            let end = r.pos().checked_add(len).ok_or(Error::Length)?;
            if end > r.limit {
                return Err(Error::Length);
            }
            let saved = r.limit;
            r.limit = end;
            let mut items = Vec::new();
            while r.pos() < end {
                // An element that runs past the declared data is a bad length, not a short message.
                let item = decode_value(r, element, depth + 1).map_err(|error| match error {
                    Error::Truncated => Error::Length,
                    other => other,
                });
                items.push(item?);
            }
            r.limit = saved;
            if r.pos() != end {
                return Err(Error::Length);
            }
            Value::Array {
                element: text_of(element)?,
                items,
            }
        }
        b'(' => {
            enter(depth)?;
            let len = complete_len(sig, depth)?;
            if len != sig.len() {
                return Err(Error::Signature);
            }
            r.pad_to(8)?;
            let inner = sig.get(1..len - 1).ok_or(Error::Signature)?;
            let mut fields = Vec::new();
            let mut at = 0;
            while at < inner.len() {
                let rest = inner.get(at..).ok_or(Error::Signature)?;
                let field_len = complete_len(rest, depth + 1)?;
                let field_sig = rest.get(..field_len).ok_or(Error::Signature)?;
                fields.push(decode_value(r, field_sig, depth + 1)?);
                at += field_len;
            }
            Value::Struct(fields)
        }
        b'{' => {
            enter(depth)?;
            let len = super::sig::dict_len(sig, depth)?;
            if len != sig.len() {
                return Err(Error::Signature);
            }
            r.pad_to(8)?;
            let key_sig = sig.get(1..2).ok_or(Error::Signature)?;
            if !is_basic(key_sig[0]) {
                return Err(Error::Mismatch);
            }
            let value_sig = sig.get(2..len - 1).ok_or(Error::Signature)?;
            let key = decode_value(r, key_sig, depth + 1)?;
            let value = decode_value(r, value_sig, depth + 1)?;
            Value::DictEntry(Box::new(key), Box::new(value))
        }
        _ => return Err(Error::Type),
    })
}

/// The text of a signature or element signature, which is ASCII by the grammar.
fn text_of(bytes: &[u8]) -> Result<String, Error> {
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| Error::Signature)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(value: &Value, le: bool) -> Value {
        let mut out = vec![0u8; 3];
        value.encode_into(&mut out, le, 0).expect("encodes");
        let sig = value.signature();
        let mut r = Reader::new(&out, 3, le);
        let back = decode_value(&mut r, sig.as_bytes(), 0).expect("decodes");
        assert_eq!(r.pos(), out.len(), "every byte is read");
        back
    }

    #[test]
    fn scalars_round_trip_in_both_orders() {
        let values = [
            Value::Byte(7),
            Value::Bool(true),
            Value::Int16(-300),
            Value::Uint16(65000),
            Value::Int32(-70000),
            Value::Uint32(4_000_000_000),
            Value::Int64(-5_000_000_000),
            Value::Uint64(u64::MAX),
            Value::Double(-1.5),
            Value::Str("héllo".to_owned()),
            Value::ObjectPath("/org/example".to_owned()),
            Value::Signature("a{sv}".to_owned()),
        ];
        for value in &values {
            assert_eq!(&round_trip(value, true), value, "little-endian {value:?}");
            assert_eq!(&round_trip(value, false), value, "big-endian {value:?}");
        }
    }

    #[test]
    fn containers_round_trip() {
        let dict = Value::Array {
            element: "{sv}".to_owned(),
            items: vec![Value::DictEntry(
                Box::new(Value::string("label")),
                Box::new(Value::Variant(Box::new(Value::string("Open")))),
            )],
        };
        let rows = Value::array(
            "(iiay)",
            vec![
                Value::structure(vec![
                    Value::Int32(22),
                    Value::Int32(22),
                    Value::array("y", vec![Value::Byte(1), Value::Byte(2)]).expect("y"),
                ])
                .expect("a struct"),
            ],
        )
        .expect("an array");
        for value in [dict, rows, Value::array("s", Vec::new()).expect("empty")] {
            assert_eq!(round_trip(&value, true), value);
            assert_eq!(round_trip(&value, false), value);
        }
    }

    #[test]
    fn a_bad_element_or_dict_key_is_refused_on_encode() {
        let bad = Value::array("s", vec![Value::Byte(1)]);
        let array = bad.expect("the element type is valid");
        let mut out = Vec::new();
        assert_eq!(array.encode_into(&mut out, true, 0), Err(Error::Mismatch));
        assert!(
            Value::array("ss", Vec::new()).is_err(),
            "two types are not one element"
        );
        let key = Value::DictEntry(
            Box::new(Value::Variant(Box::new(Value::Byte(1)))),
            Box::new(Value::Byte(1)),
        );
        assert_eq!(
            key.encode_into(&mut Vec::new(), true, 0),
            Err(Error::Mismatch)
        );
    }

    #[test]
    fn an_array_over_the_size_cap_is_refused_on_encode() {
        let items = vec![Value::Byte(0); MAX_ARRAY + 1];
        let array = Value::array("y", items).expect("valid element");
        assert_eq!(
            array.encode_into(&mut Vec::new(), true, 0),
            Err(Error::TooLarge)
        );
    }

    #[test]
    fn a_string_with_a_nul_or_a_bad_path_is_refused_on_encode() {
        assert_eq!(
            Value::string("a\0b").encode_into(&mut Vec::new(), true, 0),
            Err(Error::String)
        );
        assert_eq!(
            Value::ObjectPath("no-slash".to_owned()).encode_into(&mut Vec::new(), true, 0),
            Err(Error::Path)
        );
    }

    #[test]
    fn padding_must_be_zero_and_is_skipped_for_alignment() {
        // A u32 after one byte: three padding bytes, all zero.
        let good = [1u8, 0, 0, 0, 5, 0, 0, 0];
        let mut r = Reader::new(&good, 0, true);
        assert_eq!(decode_value(&mut r, b"y", 0), Ok(Value::Byte(1)));
        assert_eq!(decode_value(&mut r, b"u", 0), Ok(Value::Uint32(5)));
        let bad = [1u8, 9, 0, 0, 5, 0, 0, 0];
        let mut r = Reader::new(&bad, 0, true);
        decode_value(&mut r, b"y", 0).expect("the byte");
        assert_eq!(decode_value(&mut r, b"u", 0), Err(Error::Padding));
    }

    #[test]
    fn a_length_past_the_end_is_refused() {
        let bytes = [9u8, 0, 0, 0, b'a'];
        let mut r = Reader::new(&bytes, 0, true);
        assert_eq!(decode_value(&mut r, b"s", 0), Err(Error::Truncated));
        let huge = [0xffu8, 0xff, 0xff, 0x7f, 0];
        let mut r = Reader::new(&huge, 0, true);
        assert!(decode_value(&mut r, b"s", 0).is_err());
        let array = [0x40u8, 0, 0, 0, 1, 2];
        let mut r = Reader::new(&array, 0, true);
        assert_eq!(decode_value(&mut r, b"ay", 0), Err(Error::Length));
    }

    #[test]
    fn a_string_needs_its_nul_and_no_nul_inside() {
        let no_nul = [2u8, 0, 0, 0, b'a', b'b'];
        let mut r = Reader::new(&no_nul, 0, true);
        assert_eq!(decode_value(&mut r, b"s", 0), Err(Error::Truncated));
        let wrong_end = [1u8, 0, 0, 0, b'a', b'b'];
        let mut r = Reader::new(&wrong_end, 0, true);
        assert_eq!(decode_value(&mut r, b"s", 0), Err(Error::String));
        let inner_nul = [2u8, 0, 0, 0, b'a', 0, 0];
        let mut r = Reader::new(&inner_nul, 0, true);
        assert_eq!(decode_value(&mut r, b"s", 0), Err(Error::String));
        let bad_utf8 = [1u8, 0, 0, 0, 0xc3, 0];
        let mut r = Reader::new(&bad_utf8, 0, true);
        assert_eq!(decode_value(&mut r, b"s", 0), Err(Error::String));
    }

    #[test]
    fn a_boolean_other_than_zero_or_one_is_refused() {
        let bytes = [2u8, 0, 0, 0];
        let mut r = Reader::new(&bytes, 0, true);
        assert_eq!(decode_value(&mut r, b"b", 0), Err(Error::Boolean));
    }

    #[test]
    fn an_array_whose_elements_overrun_its_length_is_refused() {
        // An array of u32 of length 6: the second element would end past the declared data.
        let bytes = [6u8, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0];
        let mut r = Reader::new(&bytes, 0, true);
        assert_eq!(decode_value(&mut r, b"au", 0), Err(Error::Length));
    }

    #[test]
    fn a_variant_must_hold_one_complete_type() {
        // Signature "yy" in a variant is two types.
        let bytes = [2u8, b'y', b'y', 0, 1, 1];
        let mut r = Reader::new(&bytes, 0, true);
        assert_eq!(decode_value(&mut r, b"v", 0), Err(Error::Signature));
        // A variant whose signature is a file descriptor is refused.
        let fd = [1u8, b'h', 0, 0];
        let mut r = Reader::new(&fd, 0, true);
        assert_eq!(decode_value(&mut r, b"v", 0), Err(Error::Fds));
    }

    #[test]
    fn deep_nesting_is_refused_while_the_value_is_read() {
        // A variant holding a variant, one level too deep for the cap.
        let mut value = Value::Byte(1);
        for _ in 0..=MAX_DEPTH {
            value = Value::Variant(Box::new(value));
        }
        assert_eq!(
            value.encode_into(&mut Vec::new(), true, 0),
            Err(Error::TooLarge)
        );
        // An array of arrays at the cap is still fine.
        let mut nested = Value::Byte(1);
        for _ in 0..(MAX_DEPTH - 1) {
            nested = Value::array(&nested.signature(), vec![nested]).expect("an element");
        }
        let mut out = Vec::new();
        assert!(nested.encode_into(&mut out, true, 0).is_ok());
    }

    #[test]
    fn the_values_read_are_counted_and_the_count_has_a_limit() {
        // A byte array of 100 bytes is 101 values: the array and each byte.
        let array = Value::array("y", vec![Value::Byte(7); 100]).expect("bytes");
        assert_eq!(array.count(), 101);
        let mut out = Vec::new();
        array.encode_into(&mut out, true, 0).expect("encodes");
        let mut exact = Reader::new(&out, 0, true).with_values(101);
        assert_eq!(decode_value(&mut exact, b"ay", 0), Ok(array.clone()));
        let mut short = Reader::new(&out, 0, true).with_values(100);
        assert_eq!(decode_value(&mut short, b"ay", 0), Err(Error::TooLarge));
        // Containers count themselves and what they hold.
        let nested = Value::Variant(Box::new(
            Value::structure(vec![
                Value::Int32(1),
                Value::array(
                    "{sv}",
                    vec![Value::DictEntry(
                        Box::new(Value::string("k")),
                        Box::new(Value::Variant(Box::new(Value::Bool(true)))),
                    )],
                )
                .expect("a dict"),
            ])
            .expect("a struct"),
        ));
        assert_eq!(nested.count(), 8);
        let mut out = Vec::new();
        nested.encode_into(&mut out, true, 0).expect("encodes");
        let mut exact = Reader::new(&out, 0, true).with_values(8);
        assert_eq!(decode_value(&mut exact, b"v", 0), Ok(nested));
        let mut short = Reader::new(&out, 0, true).with_values(7);
        assert_eq!(decode_value(&mut short, b"v", 0), Err(Error::TooLarge));
    }

    #[test]
    fn a_struct_with_no_fields_is_refused() {
        assert_eq!(Value::structure(Vec::new()), Err(Error::Signature));
        let bytes = [0u8; 4];
        let mut r = Reader::new(&bytes, 0, true);
        assert_eq!(decode_value(&mut r, b"()", 0), Err(Error::Signature));
    }

    #[test]
    fn an_unknown_type_code_is_refused() {
        let bytes = [0u8; 4];
        let mut r = Reader::new(&bytes, 0, true);
        assert_eq!(decode_value(&mut r, b"Z", 0), Err(Error::Type));
    }
}
