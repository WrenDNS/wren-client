// SPDX-License-Identifier: AGPL-3.0-or-later
//! The status file, checked (design section 4.1, steps 1 to 14, in their order).
//!
//! `wren-core` makes no OS call. The native layer does the opens, the ownership tests and the
//! bounded read, and hands in what it found as the values of [`Handed`]. This module runs the
//! rest of the steps on the bytes it was given. Input from a file is hostile: nothing here
//! panics, and no index or arithmetic runs on a value taken from the file.
//!
//! A log never holds anything from the status file (design section 10.5). So the `Debug` of every
//! type here that carries file content is written by hand and prints no byte, string or time of
//! the file: only lengths, counts, and which members are present.

#![deny(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    clippy::panic
)]

use std::collections::BTreeSet;
use std::fmt;

use serde::Deserialize;
use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};

use crate::clock::UtcTime;
use crate::explain_url::explain_link;
use crate::text::{CONTACT_LINE_MAX, ID_MAX, REASON_MAX, TEXT_MAX, clean};
use crate::texts::text;
use crate::time::parse_utc;

/// Most bytes a status file may hold (contract section 4; design step 7).
pub const MAX_BYTES: usize = 8_192;
/// Deepest nesting of arrays and objects, the top-level object counting as one (design step 8).
pub const MAX_DEPTH: usize = 8;
/// Entries of `recording` and of `admin_can` that are used (contract section 4).
pub const MAX_ENTRIES: usize = 32;
/// The freshness window of `written_at`, in seconds either way (contract section 4; design 4.4).
pub const FRESH_WINDOW_SECS: i64 = 180;

/// The text the JSON parser puts in its error for a repeated member name. Checked by substring.
const DUPLICATE: &str = "duplicate member";

/// What the native layer got from an open at steps 1 and 4.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Open<T> {
    /// A not-found answer (`ENOENT`, `ERROR_FILE_NOT_FOUND`, `ERROR_PATH_NOT_FOUND` and their kin).
    NotFound,
    /// Any other failure: an access error, an oplock break, or a sharing violation after its retry.
    Error,
    /// The open worked. The value carries the facts of the checks that follow it.
    Found(T),
}

/// Steps 2 and 3 for the folder, as the native layer checked the open handle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderFacts {
    /// True when the folder is a directory and not a link or reparse point (step 2).
    pub plain_dir: bool,
    /// True when the folder passed the ownership test (step 3).
    pub owner_ok: bool,
}

/// The result of the bounded read of step 7.
#[derive(Clone, PartialEq, Eq)]
pub enum Read {
    /// The bytes read, at most 8,193 of them. The length is checked here, not by the caller.
    Bytes(Vec<u8>),
    /// The read call failed.
    Failed,
}

impl fmt::Debug for Read {
    /// The number of bytes, never the bytes.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bytes(bytes) => write!(f, "Bytes({} bytes)", bytes.len()),
            Self::Failed => f.write_str("Failed"),
        }
    }
}

/// Steps 5 to 7 for the file, as the native layer checked the open handle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFacts {
    /// True when the file is a regular file, not a link or reparse point (step 5). The link count
    /// is not checked. The field keeps its name from before that change.
    pub plain_file_one_link: bool,
    /// True when the file passed the ownership test (step 6).
    pub owner_ok: bool,
    /// The bounded read (step 7). Checked after steps 5 and 6, as the steps order them.
    pub read: Read,
}

/// What the native layer found at steps 1 to 7.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handed {
    /// Step 1 and, with it, steps 2 and 3.
    pub folder: Open<FolderFacts>,
    /// Step 4 and, with it, steps 5 to 7.
    pub file: Open<FileFacts>,
}

/// Why a status file is untrusted. The code is what the log holds (design section 10.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The folder is not a plain directory (step 2).
    Folder,
    /// An ownership test failed, for the folder or the file (steps 3 and 6).
    Owner,
    /// The file is not a plain regular file, not a link or reparse point (step 5).
    File,
    /// More than 8,192 bytes (step 7).
    Size,
    /// Not valid UTF-8 (step 8).
    Utf8,
    /// Not valid JSON (step 8).
    Json,
    /// The top level is not an object (step 8).
    Object,
    /// A member name is repeated in one object (step 8).
    Duplicate,
    /// Nested deeper than `MAX_DEPTH` (step 8).
    Depth,
    /// `schema` is not the integer 1 (step 9).
    Schema,
    /// `product` is not `"WrenXDR"` (step 9).
    Product,
    /// `written_at` is missing or not a valid time (step 9).
    WrittenAt,
    /// A required member is missing or has the wrong type (step 9).
    Member,
}

impl Reason {
    /// The short code of the reason, as the log holds it.
    pub fn code(self) -> &'static str {
        match self {
            Self::Folder => "status.folder",
            Self::Owner => "status.owner",
            Self::File => "status.file",
            Self::Size => "status.size",
            Self::Utf8 => "status.utf8",
            Self::Json => "status.json",
            Self::Object => "status.object",
            Self::Duplicate => "status.duplicate",
            Self::Depth => "status.depth",
            Self::Schema => "status.schema",
            Self::Product => "status.product",
            Self::WrittenAt => "status.written-at",
            Self::Member => "status.member",
        }
    }
}

/// The result of the checks. Only [`Outcome::Good`] carries file content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// A not-found answer. The caller applies the one-poll rule of design section 4.1.
    NotFound,
    /// A failed open or read that is not a not-found answer.
    ReadError,
    /// The file or its folder failed a check. The panel shows the fixed sentence alone.
    Untrusted(Reason),
    /// Every check of steps 1 to 9 passed. Steps 10 to 13 gave the values below.
    Good(Box<Status>),
}

/// The checked content of a good read.
#[derive(Clone, PartialEq, Eq)]
pub struct Status {
    /// Step 10: whether the file says the agent is running and fresh, stopped, or neither.
    pub liveness: Liveness,
    /// Step 11: `live` shows the live members, anything else is treated as `notice_only`.
    pub panel: PanelMode,
    /// Step 11: how to notify when the icon is hidden. Unknown values count as `notify_and_report`.
    pub when_hidden: WhenHidden,
    /// Step 11: the cleaned contact line; `None` when empty after cleaning.
    pub contact_line: Option<String>,
    /// Step 12: the explain link, when it passed the whole-string check; `None` otherwise.
    pub explain_url: Option<String>,
    /// Step 11: the first 32 `recording` entries that are objects with string `id` and `text`.
    pub recording: Vec<Entry>,
    /// Step 11: the first 32 `admin_can` entries that are objects with string `id` and `text`.
    pub admin_can: Vec<Entry>,
    /// Step 13, live only: the last contact, when it is a valid time.
    pub last_contact: Option<UtcTime>,
    /// Step 13, live only: the cut-off, when `network.cut_off` is true.
    pub cut_off: Option<CutOff>,
}

impl fmt::Debug for Status {
    /// The settings, the counts of the lists and which members are present. No string and no
    /// time of the file.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Status")
            .field("liveness", &self.liveness)
            .field("panel", &self.panel)
            .field("when_hidden", &self.when_hidden)
            .field("contact_line", &self.contact_line.is_some())
            .field("explain_url", &self.explain_url.is_some())
            .field("recording", &self.recording.len())
            .field("admin_can", &self.admin_can.len())
            .field("last_contact", &self.last_contact.is_some())
            .field("cut_off", &self.cut_off.is_some())
            .finish()
    }
}

/// What step 10 makes of `agent` and `written_at`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Liveness {
    /// `agent` is `running` and `written_at` is within the window either way of the wall clock.
    Fresh,
    /// `agent` is `running` but stale or in the future, `stopped` with a time more than 180 seconds
    /// ahead of the clock, or `agent` is anything else.
    Unknown,
    /// `agent` is `stopped`, at any age in the past. Carries `written_at`, which the line shows.
    Stopped(UtcTime),
}

impl fmt::Debug for Liveness {
    /// The kind, never the file's time.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Fresh => "Fresh",
            Self::Unknown => "Unknown",
            Self::Stopped(_) => "Stopped(..)",
        })
    }
}

/// The panel mode from `panel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelMode {
    /// `panel` is `live`.
    Live,
    /// `panel` is `notice_only`, or any other value.
    NoticeOnly,
}

/// The `when_hidden` setting from the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhenHidden {
    /// `notify_and_report`, and any value the reader does not know.
    NotifyAndReport,
    /// `notify_only`.
    NotifyOnly,
    /// `icon_only`.
    IconOnly,
}

/// One row of `recording` or `admin_can`, cleaned and cut.
#[derive(Clone, PartialEq, Eq)]
pub struct Entry {
    /// The `id`, cleaned and cut at 64 characters.
    pub id: String,
    /// The `text`, cleaned and cut at 200 characters. May be empty.
    pub text: String,
    /// The `state` word, for a `recording` entry in a live panel only.
    pub state: Option<State>,
}

impl fmt::Debug for Entry {
    /// The state word's kind only. The id and the text are the file's.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Entry")
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

/// The `state` of a recorded sensor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// `running`.
    Running,
    /// `degraded`.
    Degraded,
    /// `failed`.
    Failed,
}

/// The cut-off line of a live panel.
#[derive(Clone, PartialEq, Eq)]
pub struct CutOff {
    /// The `since` time, when it is a valid time.
    pub since: Option<UtcTime>,
    /// The reason shown: the rule sentence for `automatic rule`, else the cleaned `reason` when it
    /// is a non-empty string, else none.
    pub reason: Option<String>,
}

impl fmt::Debug for CutOff {
    /// Which parts are present, never the time or the reason.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CutOff")
            .field("since", &self.since.is_some())
            .field("reason", &self.reason.is_some())
            .finish()
    }
}

/// Runs the checks of design section 4.1 on what the native layer handed in.
///
/// Steps 1 to 7 are read from `handed` in their order: a not-found answer, a read error, and an
/// untrusted result each stop the checks there. Steps 8 to 13 run on the bytes. Step 10 uses
/// `now`, the wall clock of this poll; nothing is carried from one poll to the next.
pub fn check(handed: Handed, now: UtcTime) -> Outcome {
    let folder = match handed.folder {
        Open::NotFound => return Outcome::NotFound,
        Open::Error => return Outcome::ReadError,
        Open::Found(facts) => facts,
    };
    if !folder.plain_dir {
        return Outcome::Untrusted(Reason::Folder);
    }
    if !folder.owner_ok {
        return Outcome::Untrusted(Reason::Owner);
    }
    let file = match handed.file {
        Open::NotFound => return Outcome::NotFound,
        Open::Error => return Outcome::ReadError,
        Open::Found(facts) => facts,
    };
    if !file.plain_file_one_link {
        return Outcome::Untrusted(Reason::File);
    }
    if !file.owner_ok {
        return Outcome::Untrusted(Reason::Owner);
    }
    let bytes = match file.read {
        Read::Failed => return Outcome::ReadError,
        Read::Bytes(bytes) => bytes,
    };
    if bytes.len() > MAX_BYTES {
        return Outcome::Untrusted(Reason::Size);
    }
    let json = match parse(&bytes) {
        Ok(json) => json,
        Err(reason) => return Outcome::Untrusted(reason),
    };
    match read_members(&json, now) {
        Ok(status) => Outcome::Good(Box::new(status)),
        Err(reason) => Outcome::Untrusted(reason),
    }
}

/// The first and last moments of the freshness window around `now`, 180 seconds either way.
/// `None` only at the very ends of the clock, where no window fits.
fn window(now: UtcTime) -> Option<(UtcTime, UtcTime)> {
    let lo = UtcTime::new(
        now.unix_secs().saturating_sub(FRESH_WINDOW_SECS),
        now.subsec_nanos(),
    )?;
    let hi = UtcTime::new(
        now.unix_secs().saturating_add(FRESH_WINDOW_SECS),
        now.subsec_nanos(),
    )?;
    Some((lo, hi))
}

/// Whether `written_at` is within the freshness window either way of `now`. Exactly 180 seconds
/// is fresh; 181 is not.
pub fn is_fresh(written_at: UtcTime, now: UtcTime) -> bool {
    window(now).is_some_and(|(lo, hi)| lo <= written_at && written_at <= hi)
}

/// Whether `written_at` is no more than 180 seconds ahead of `now`. The contract excuses a
/// `stopped` file from the rule for an old time only; a time further ahead is "status unknown".
fn not_ahead(written_at: UtcTime, now: UtcTime) -> bool {
    window(now).is_some_and(|(_, hi)| written_at <= hi)
}

/// Step 8: UTF-8, then JSON with no repeated member name, a top-level object, and nesting within
/// `MAX_DEPTH`.
pub(crate) fn parse(bytes: &[u8]) -> Result<Json, Reason> {
    let text = std::str::from_utf8(bytes).map_err(|_| Reason::Utf8)?;
    let mut de = serde_json::Deserializer::from_str(text);
    let value = Json::deserialize(&mut de).map_err(|err| {
        if err.to_string().contains(DUPLICATE) {
            Reason::Duplicate
        } else {
            Reason::Json
        }
    })?;
    de.end().map_err(|_| Reason::Json)?;
    if !matches!(value, Json::Obj(_)) {
        return Err(Reason::Object);
    }
    if depth(&value) > MAX_DEPTH {
        return Err(Reason::Depth);
    }
    Ok(value)
}

/// Steps 9 to 13 on a parsed top-level object.
fn read_members(json: &Json, now: UtcTime) -> Result<Status, Reason> {
    let Json::Obj(top) = json else {
        return Err(Reason::Object);
    };
    if !matches!(member(top, "schema"), Some(Json::Int(1))) {
        return Err(Reason::Schema);
    }
    if !matches!(member(top, "product"), Some(Json::Str(name)) if name == "WrenXDR") {
        return Err(Reason::Product);
    }
    let written_at = match member(top, "written_at") {
        Some(Json::Str(raw)) => parse_utc(raw),
        _ => None,
    }
    .ok_or(Reason::WrittenAt)?;
    let agent = string(top, "agent")?;
    let notice = object(top, "notice")?;
    let _text_id = string(notice, "text_id")?;
    let contact_raw = string(notice, "contact_line")?;
    let explain_raw = string(notice, "explain_url")?;
    let panel_word = string(top, "panel")?;
    let when_word = string(top, "when_hidden")?;
    let recording = array(top, "recording")?;
    let admin_can = array(top, "admin_can")?;

    let live = panel_word == "live";
    let panel = if live {
        PanelMode::Live
    } else {
        PanelMode::NoticeOnly
    };
    let when_hidden = match when_word {
        "notify_only" => WhenHidden::NotifyOnly,
        "icon_only" => WhenHidden::IconOnly,
        _ => WhenHidden::NotifyAndReport,
    };
    let contact_line = Some(clean(contact_raw, CONTACT_LINE_MAX)).filter(|line| !line.is_empty());
    let (last_contact, cut_off) = if live {
        let last = match member(top, "last_contact") {
            Some(Json::Str(raw)) => parse_utc(raw),
            _ => None,
        };
        (last, cut_off(member(top, "network")))
    } else {
        (None, None)
    };
    Ok(Status {
        liveness: liveness(agent, written_at, now),
        panel,
        when_hidden,
        contact_line,
        explain_url: explain_link(explain_raw),
        recording: entries(recording, live),
        admin_can: entries(admin_can, false),
        last_contact,
        cut_off,
    })
}

/// Step 10: `stopped` at any age in the past (not more than 180 seconds ahead of the clock);
/// `running` when fresh; otherwise unknown.
fn liveness(agent: &str, written_at: UtcTime, now: UtcTime) -> Liveness {
    match agent {
        "stopped" if not_ahead(written_at, now) => Liveness::Stopped(written_at),
        "running" if is_fresh(written_at, now) => Liveness::Fresh,
        _ => Liveness::Unknown,
    }
}

/// Step 13: the cut-off of a live `network` object whose `cut_off` is the boolean true.
fn cut_off(network: Option<&Json>) -> Option<CutOff> {
    let Some(Json::Obj(members)) = network else {
        return None;
    };
    if !matches!(member(members, "cut_off"), Some(Json::Bool(true))) {
        return None;
    }
    let since = match member(members, "since") {
        Some(Json::Str(raw)) => parse_utc(raw),
        _ => None,
    };
    let by_rule = matches!(member(members, "by"), Some(Json::Str(by)) if by == "automatic rule");
    let reason = if by_rule {
        text("notice.cut-off-rule").map(str::to_owned)
    } else {
        match member(members, "reason") {
            Some(Json::Str(raw)) => Some(clean(raw, REASON_MAX)).filter(|r| !r.is_empty()),
            _ => None,
        }
    };
    Some(CutOff { since, reason })
}

/// Step 11: the first `MAX_ENTRIES` items that are objects with string `id` and `text`. The
/// `state` word is read only when the panel is live.
fn entries(items: &[Json], with_state: bool) -> Vec<Entry> {
    items
        .iter()
        .take(MAX_ENTRIES)
        .filter_map(|item| {
            let Json::Obj(members) = item else {
                return None;
            };
            let id = match member(members, "id") {
                Some(Json::Str(raw)) => clean(raw, ID_MAX),
                _ => return None,
            };
            let text = match member(members, "text") {
                Some(Json::Str(raw)) => clean(raw, TEXT_MAX),
                _ => return None,
            };
            let state = match (with_state, member(members, "state")) {
                (true, Some(Json::Str(word))) => state_of(word),
                _ => None,
            };
            Some(Entry { id, text, state })
        })
        .collect()
}

fn state_of(word: &str) -> Option<State> {
    match word {
        "running" => Some(State::Running),
        "degraded" => Some(State::Degraded),
        "failed" => Some(State::Failed),
        _ => None,
    }
}

/// The value of a member, by name. Only the first member of a name is looked at, and a repeated
/// name has already been refused by `parse`.
pub(crate) fn member<'a>(members: &'a [(String, Json)], name: &str) -> Option<&'a Json> {
    members
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value)
}

fn string<'a>(members: &'a [(String, Json)], name: &str) -> Result<&'a str, Reason> {
    match member(members, name) {
        Some(Json::Str(value)) => Ok(value.as_str()),
        _ => Err(Reason::Member),
    }
}

fn object<'a>(members: &'a [(String, Json)], name: &str) -> Result<&'a [(String, Json)], Reason> {
    match member(members, name) {
        Some(Json::Obj(value)) => Ok(value.as_slice()),
        _ => Err(Reason::Member),
    }
}

fn array<'a>(members: &'a [(String, Json)], name: &str) -> Result<&'a [Json], Reason> {
    match member(members, name) {
        Some(Json::Arr(value)) => Ok(value.as_slice()),
        _ => Err(Reason::Member),
    }
}

/// The deepest nesting of arrays and objects, a scalar counting as zero and a container as one
/// more than its deepest child.
fn depth(value: &Json) -> usize {
    match value {
        Json::Arr(items) => items.iter().map(depth).max().unwrap_or(0).saturating_add(1),
        Json::Obj(members) => members
            .iter()
            .map(|(_, child)| depth(child))
            .max()
            .unwrap_or(0)
            .saturating_add(1),
        _ => 0,
    }
}

/// A parsed JSON value. Numbers keep only whether they are integers, because the file uses one
/// number, `schema`, and that is an integer.
pub(crate) enum Json {
    Bool(bool),
    Int(i64),
    /// A null or a number that is not an integer in range. The reader never looks at it.
    Other,
    Str(String),
    Arr(Vec<Json>),
    /// The members in file order. Names are unique: the parser refuses a repeat.
    Obj(Vec<(String, Json)>),
}

impl fmt::Debug for Json {
    /// The kind of the value, never the value: it is file content.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Bool(_) => "Bool",
            Self::Int(_) => "Int",
            Self::Other => "Other",
            Self::Str(_) => "Str",
            Self::Arr(_) => "Arr",
            Self::Obj(_) => "Obj",
        })
    }
}

impl<'de> Deserialize<'de> for Json {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(JsonVisitor)
    }
}

struct JsonVisitor;

impl<'de> Visitor<'de> for JsonVisitor {
    type Value = Json;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Json, E> {
        Ok(Json::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Json, E> {
        Ok(Json::Int(value))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Json, E> {
        Ok(i64::try_from(value).map_or(Json::Other, Json::Int))
    }

    fn visit_f64<E>(self, _value: f64) -> Result<Json, E> {
        Ok(Json::Other)
    }

    fn visit_str<E>(self, value: &str) -> Result<Json, E> {
        Ok(Json::Str(value.to_owned()))
    }

    fn visit_unit<E>(self) -> Result<Json, E> {
        Ok(Json::Other)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Json, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element::<Json>()? {
            items.push(item);
        }
        Ok(Json::Arr(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Json, A::Error> {
        let mut names = BTreeSet::new();
        let mut members = Vec::new();
        while let Some(name) = map.next_key::<String>()? {
            if !names.insert(name.clone()) {
                return Err(<A::Error as de::Error>::custom(DUPLICATE));
            }
            let value = map.next_value::<Json>()?;
            members.push((name, value));
        }
        Ok(Json::Obj(members))
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn at(secs: i64) -> UtcTime {
        UtcTime::new(secs, 0).expect("valid nanos")
    }

    #[test]
    fn freshness_is_exactly_the_window_either_way() {
        let now = at(10_000);
        assert!(is_fresh(at(10_000 - 180), now));
        assert!(!is_fresh(at(10_000 - 181), now));
        assert!(is_fresh(at(10_000 + 180), now));
        assert!(!is_fresh(at(10_000 + 181), now));
        assert!(is_fresh(UtcTime::new(10_000 - 180, 1).expect("valid"), now));
        assert!(!is_fresh(
            UtcTime::new(10_000 - 181, 999_999_999).expect("valid"),
            now
        ));
        assert!(is_fresh(
            UtcTime::new(10_000 - 179, 999_999_999).expect("valid"),
            now
        ));
    }

    #[test]
    fn freshness_does_not_overflow_at_the_ends_of_time() {
        let _ = is_fresh(at(i64::MIN), at(i64::MIN));
        let _ = is_fresh(at(i64::MAX), at(i64::MAX));
        assert!(!is_fresh(at(i64::MAX), at(i64::MIN)));
    }

    #[test]
    fn reason_codes_are_stable_and_distinct() {
        let all = [
            Reason::Folder,
            Reason::Owner,
            Reason::File,
            Reason::Size,
            Reason::Utf8,
            Reason::Json,
            Reason::Object,
            Reason::Duplicate,
            Reason::Depth,
            Reason::Schema,
            Reason::Product,
            Reason::WrittenAt,
            Reason::Member,
        ];
        let mut codes: Vec<&str> = all.iter().map(|r| r.code()).collect();
        assert!(codes.iter().all(|c| c.starts_with("status.")));
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), all.len());
    }
}
