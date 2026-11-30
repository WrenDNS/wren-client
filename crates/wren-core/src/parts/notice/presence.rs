// SPDX-License-Identifier: AGPL-3.0-or-later
//! The presence file (design section 4.2, contract section 5): the content the tray writes, and
//! the reading of a presence file for the yield rule (design section 4.3).

#![deny(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    clippy::panic
)]

use crate::clock::UtcTime;
use crate::ifaces::{IconState, ProcessId};
use crate::status::{Json, member, parse};
use crate::time::{parse_utc, utc_text};

/// Most bytes a presence file may hold (contract section 5; design section 4.2 step 1).
pub const MAX_BYTES: usize = 1_024;

/// The values the tray writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Content<'a> {
    /// The tray's own process: `pid` and `pid_start`.
    pub me: ProcessId,
    /// The wall clock of this write.
    pub written_at: UtcTime,
    /// The app version. Written as a JSON string, so its characters are escaped.
    pub app_version: &'a str,
    /// The icon state the system reports.
    pub icon: IconState,
    /// When the sign-in notification counted as shown in this run. Absent until it did.
    pub notified_at: Option<UtcTime>,
}

/// Why the content could not be made. Nothing is written then, and the notice stays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentError {
    /// A time is outside years 0000 to 9999.
    Time,
    /// The app version cannot be written as a JSON string.
    Version,
    /// The content is more than `MAX_BYTES`.
    TooLarge,
}

/// The content of the presence file, exactly: the members of the contract's example, in its
/// order, with no spaces. `pid_start` is written as the decimal digits of the start value, which
/// have no leading zero by construction (the value 0 is `0`).
pub fn content(values: &Content<'_>) -> Result<Vec<u8>, ContentError> {
    let written = utc_text(values.written_at).ok_or(ContentError::Time)?;
    let version = serde_json::to_string(values.app_version).map_err(|_| ContentError::Version)?;
    let mut members = vec![
        "\"schema\":1".to_owned(),
        format!("\"written_at\":\"{written}\""),
        format!("\"pid\":{}", values.me.pid),
        format!("\"pid_start\":\"{}\"", values.me.start),
        format!("\"app_version\":{version}"),
        format!("\"icon\":\"{}\"", values.icon.word()),
    ];
    if let Some(at) = values.notified_at {
        let text = utc_text(at).ok_or(ContentError::Time)?;
        members.push(format!("\"notified_at\":\"{text}\""));
    }
    let out = format!("{{{}}}", members.join(","));
    if out.len() > MAX_BYTES {
        return Err(ContentError::TooLarge);
    }
    Ok(out.into_bytes())
}

/// What the yield rule needs from another app's presence file, once every check of its reading
/// passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Other {
    /// The file's `written_at`.
    pub written_at: UtcTime,
    /// The file's `pid` and `pid_start`.
    pub process: ProcessId,
}

/// Reads another app's presence file for the yield rule (contract section 5). `None` for any
/// reason the file cannot be used: over the size cap, not JSON, not an object, a repeated member
/// name, no `schema` of 1, no valid `written_at`, a `pid` that is not a 32-bit integer, or a
/// `pid_start` that is not canonical decimal digits within 64 bits. The caller then shows and writes.
pub fn read_other(bytes: &[u8]) -> Option<Other> {
    if bytes.len() > MAX_BYTES {
        return None;
    }
    let json = parse(bytes).ok()?;
    let Json::Obj(members) = &json else {
        return None;
    };
    if !matches!(member(members, "schema"), Some(Json::Int(1))) {
        return None;
    }
    let written_at = match member(members, "written_at") {
        Some(Json::Str(raw)) => parse_utc(raw)?,
        _ => return None,
    };
    let pid = match member(members, "pid") {
        Some(Json::Int(number)) => u32::try_from(*number).ok()?,
        _ => return None,
    };
    let start = match member(members, "pid_start") {
        Some(Json::Str(raw)) => canonical_u64(raw)?,
        _ => return None,
    };
    Some(Other {
        written_at,
        process: ProcessId { pid, start },
    })
}

/// Decimal digits with no leading zero (the value 0 is `0`), within an unsigned 64-bit integer.
/// Any other text is `None`, so "99" and "100" are never compared as text.
fn canonical_u64(text: &str) -> Option<u64> {
    let digits_only = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let no_leading_zero = text == "0" || !text.starts_with('0');
    if !(digits_only && no_leading_zero) {
        return None;
    }
    text.parse::<u64>().ok()
}
