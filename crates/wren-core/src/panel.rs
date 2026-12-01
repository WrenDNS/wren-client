// SPDX-License-Identifier: AGPL-3.0-or-later
//! The panel model (design section 2.3 and the cases of section 2.5): what the menu shows, row by
//! row, from the read result. A pure function: it makes no OS call and reads no clock. The zone
//! for the times comes in as a value.
//!
//! A row may hold text of the status file, so the `Debug` of [`Row`] prints lengths and never the
//! words (design section 10.5: a log never holds anything from the status file).

#![deny(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    clippy::panic
)]

use std::fmt;

use crate::ifaces::LocalTime;
use crate::status::{CutOff, Entry, Liveness, Outcome, State, Status};
use crate::texts::text;
use crate::time::show;

/// One row of the panel.
#[derive(Clone, PartialEq, Eq)]
pub enum Row {
    /// A row that does nothing when chosen. Its words are the whole row.
    Text(String),
    /// The explain link. Choosing it opens `url` in the browser and nothing else.
    Link {
        /// The row's words, "Read more about this monitoring".
        label: String,
        /// The checked address from the file.
        url: String,
    },
}

impl fmt::Debug for Row {
    /// The kind of the row and its length in characters, never its words or its address.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(words) => write!(f, "Text({} chars)", words.chars().count()),
            Self::Link { url, .. } => write!(f, "Link({} chars)", url.chars().count()),
        }
    }
}

/// The rows of the panel, top to bottom, for one poll.
///
/// - `NotFound` gives `None`: the notice part is off, or the caller keeps its last display for
///   one more poll (design section 4.1). This model does not decide that.
/// - `Good` gives the full panel. Row 2 shows "Status unknown." for an unknown liveness, the
///   stopped sentence for `stopped`, and nothing for a fresh `running`.
/// - `Untrusted` gives the fixed sentence alone, with the version row.
/// - `ReadError` gives the earlier good read's panel with "Status unknown." as row 2 when there is
///   one, or the fixed sentence alone when there is none in this run.
pub fn panel(
    outcome: &Outcome,
    local: &dyn LocalTime,
    version: &str,
    last_good: Option<&Status>,
) -> Option<Vec<Row>> {
    match outcome {
        Outcome::NotFound => None,
        Outcome::Untrusted(_) => Some(fixed_alone(version)),
        Outcome::ReadError => Some(match last_good {
            Some(status) => {
                status_rows(status, Some(fixed("notice.status-unknown")), local, version)
            }
            None => fixed_alone(version),
        }),
        Outcome::Good(status) => Some(status_rows(
            status,
            second_row(status.liveness, local),
            local,
            version,
        )),
    }
}

/// Rows 1 and 9: the fixed sentence and the version line.
pub fn fixed_alone(version: &str) -> Vec<Row> {
    vec![
        Row::Text(fixed("notice.monitored-1")),
        Row::Text(version_line(version)),
    ]
}

/// Row 2 for a good read: the stopped sentence, "Status unknown.", or nothing.
fn second_row(liveness: Liveness, local: &dyn LocalTime) -> Option<String> {
    match liveness {
        Liveness::Fresh => None,
        Liveness::Unknown => Some(fixed("notice.status-unknown")),
        Liveness::Stopped(written_at) => Some(fill(
            "notice.agent-stopped",
            &[("<time>", &show(written_at, local))],
        )),
    }
}

/// The nine rows of design section 2.3, in their order, from a status and its row 2.
fn status_rows(
    status: &Status,
    second: Option<String>,
    local: &dyn LocalTime,
    version: &str,
) -> Vec<Row> {
    let mut rows = vec![Row::Text(fixed("notice.monitored-1"))];
    rows.extend(second.map(Row::Text));
    rows.extend(status.contact_line.clone().map(Row::Text));
    if let Some(cut) = &status.cut_off {
        rows.push(Row::Text(cut_off_line(cut, local)));
    }
    rows.push(Row::Text(fixed("notice.recorded-heading")));
    rows.extend(list_rows(&status.recording, "recording."));
    rows.push(Row::Text(fixed("notice.admin-heading")));
    rows.extend(list_rows(&status.admin_can, "admin_can."));
    if let Some(last) = status.last_contact {
        rows.push(Row::Text(fill(
            "notice.last-contact",
            &[("<time>", &show(last, local))],
        )));
    }
    if let Some(url) = &status.explain_url {
        rows.push(Row::Link {
            label: fixed("notice.explain-link"),
            url: url.clone(),
        });
    }
    rows.push(Row::Text(version_line(version)));
    rows
}

/// The cut-off line for the four frames of contract section 8 rule 2: the time and the reason
/// each shown when valid or present.
fn cut_off_line(cut: &CutOff, local: &dyn LocalTime) -> String {
    match (cut.since, cut.reason.as_deref()) {
        (Some(since), Some(reason)) => fill(
            "notice.cut-off",
            &[("<time>", &show(since, local)), ("<reason>", reason)],
        ),
        (None, Some(reason)) => fill("notice.cut-off-no-time", &[("<reason>", reason)]),
        (Some(since), None) => fill(
            "notice.cut-off-no-reason",
            &[("<time>", &show(since, local))],
        ),
        (None, None) => fixed("notice.cut-off-bare"),
    }
}

/// A list of entries under its heading: one row per entry, or the empty sentence.
fn list_rows(entries: &[Entry], prefix: &str) -> Vec<Row> {
    if entries.is_empty() {
        return vec![Row::Text(fixed("notice.list-empty"))];
    }
    entries
        .iter()
        .map(|entry| Row::Text(entry_line(entry, prefix)))
        .collect()
}

/// One entry's words, with its state word in brackets when it has one.
pub(crate) fn entry_line(entry: &Entry, prefix: &str) -> String {
    let sentence = entry_sentence(entry, prefix);
    match entry.state {
        Some(state) => format!("{sentence} ({})", fixed(state_id(state))),
        None => sentence,
    }
}

/// The tray's own sentence for a known id; else the file's text; else the list's unknown sentence
/// when the file's text is empty. The id `unknown` is not a known id.
fn entry_sentence(entry: &Entry, prefix: &str) -> String {
    let known = if entry.id.is_empty() || entry.id == "unknown" {
        None
    } else {
        text(&format!("{prefix}{}", entry.id))
    };
    if let Some(sentence) = known {
        return sentence.to_owned();
    }
    if entry.text.is_empty() {
        fixed(&format!("{prefix}unknown"))
    } else {
        entry.text.clone()
    }
}

fn state_id(state: State) -> &'static str {
    match state {
        State::Running => "notice.state-running",
        State::Degraded => "notice.state-degraded",
        State::Failed => "notice.state-failed",
    }
}

fn version_line(version: &str) -> String {
    fill("app.version", &[("<version>", version)])
}

/// The text with this id. The table has every id used here, and a test checks that.
pub(crate) fn fixed(id: &str) -> String {
    text(id).unwrap_or_default().to_owned()
}

/// The text with this id, each placeholder replaced once, in the order given. A value is never
/// searched for placeholders, because it is inserted after the search of its own placeholder.
fn fill(id: &str, pairs: &[(&str, &str)]) -> String {
    let mut out = fixed(id);
    for (placeholder, value) in pairs {
        out = out.replacen(placeholder, value, 1);
    }
    out
}
