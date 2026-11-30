// SPDX-License-Identifier: AGPL-3.0-or-later
//! The text table: every text a person sees, keyed by id (design section 2.1).
//!
//! The contract's texts (ids `notice.*`, `recording.*`, `admin_can.*`) are copied from the
//! frozen v1 document. The other texts are the app's own: the names, the check tool's lines and
//! the version line. The table is in a public repository, so it holds no price, no currency and
//! no wording about a paid offering (checked by the tests below).

/// Every text, as (id, text). Placeholders in angle brackets are filled in when shown.
pub const TEXTS: &[(&str, &str)] = &[
    // The contract's fixed texts, in the order of contract section 16. They must equal
    // contract/notice-v1-texts.json; the integration test tests/texts_contract.rs checks that.
    (
        "notice.monitored-1",
        "This computer is monitored by WrenXDR for your household's security.",
    ),
    ("notice.status-unknown", "Status unknown."),
    (
        "notice.agent-stopped",
        "The WrenXDR agent on this computer has been stopped since <time>.",
    ),
    ("notice.cut-off", "Network cut off at <time>: <reason>"),
    ("notice.cut-off-no-time", "Network cut off: <reason>"),
    ("notice.cut-off-no-reason", "Network cut off at <time>."),
    ("notice.cut-off-bare", "Network cut off."),
    (
        "notice.cut-off-rule",
        "A security rule cut off the network. Ask your administrator.",
    ),
    (
        "notice.recorded-heading",
        "What is recorded on this computer:",
    ),
    ("notice.state-running", "working"),
    ("notice.state-degraded", "partly working"),
    ("notice.state-failed", "not working"),
    ("notice.admin-heading", "What an administrator can do:"),
    ("notice.list-empty", "Nothing is listed."),
    (
        "notice.last-contact",
        "Last contact with the WrenXDR server: <time>",
    ),
    ("notice.explain-link", "Read more about this monitoring"),
    ("notice.signin-title", "Wren"),
    (
        "notice.signin-body",
        "This computer is monitored by WrenXDR. Open Wren to see what is recorded.",
    ),
    (
        "recording.process",
        "Programs that are started, with their command line",
    ),
    (
        "recording.network",
        "Network connections this computer makes, and the program that made them",
    ),
    (
        "recording.dns",
        "Names of websites and services this computer looks up",
    ),
    (
        "recording.file",
        "Files that are created, changed, renamed or deleted in watched folders (names, not contents)",
    ),
    (
        "recording.auth",
        "Sign-ins, sign-outs, screen locks and use of administrator rights",
    ),
    (
        "recording.eventlog",
        "Windows security and system logs (sign-ins, PowerShell, antivirus, scheduled tasks)",
    ),
    (
        "recording.registry",
        "Changes to Windows settings (the registry)",
    ),
    (
        "recording.library",
        "Program parts (libraries) that programs load",
    ),
    (
        "recording.fim",
        "A regular check of whether important system files have changed",
    ),
    ("recording.logs", "Log files the administrator has chosen"),
    (
        "recording.inventory",
        "A list of installed software, user accounts and services",
    ),
    (
        "recording.decoy",
        "Bait files placed in user folders, and anything that opens or changes them",
    ),
    (
        "recording.sysmon",
        "Extra detail about programs from Windows Sysmon, such as one program reaching into another",
    ),
    ("recording.unknown", "Other security information"),
    ("admin_can.process.kill", "Stop a program"),
    ("admin_can.host.isolate", "Cut off this computer's network"),
    (
        "admin_can.host.release",
        "Reconnect this computer's network",
    ),
    (
        "admin_can.file.quarantine",
        "Move a named file into quarantine so it cannot run",
    ),
    ("admin_can.file.restore", "Put a quarantined file back"),
    (
        "admin_can.file.get",
        "Fetch a named file from this computer",
    ),
    (
        "admin_can.file.hash",
        "Read the fingerprint of a named file",
    ),
    (
        "admin_can.artifact.collect",
        "Collect a list from this computer, such as running programs, connections or accounts",
    ),
    (
        "admin_can.defender.action",
        "Run a Microsoft Defender scan or update, and remove what it finds",
    ),
    (
        "admin_can.defender.harden",
        "Change Microsoft Defender's protection settings",
    ),
    (
        "admin_can.appcontrol.apply",
        "Block named programs from running",
    ),
    (
        "admin_can.firewall.apply",
        "Block network addresses in this computer's firewall",
    ),
    ("admin_can.host.reboot", "Restart the computer"),
    ("admin_can.host.shutdown", "Shut down the computer"),
    ("admin_can.agent.restart", "Restart the WrenXDR agent"),
    (
        "admin_can.agent.logs",
        "Collect the WrenXDR agent's own logs",
    ),
    (
        "admin_can.agent.flush_queue",
        "Discard security records that are waiting to be sent",
    ),
    ("admin_can.unknown", "Another administrator action"),
    // The app's own texts: names (16.5), the check tool's lines (16.6) and the version line (16.1).
    ("app.name", "Wren"),
    (
        "app.package-description",
        "Shows the WrenXDR monitoring notice on this computer.",
    ),
    ("app.version", "Wren <version>"),
    (
        "check.good",
        "The monitoring status file is present and passed every check. Wren shows the full notice.",
    ),
    (
        "check.not-found",
        "There is no monitoring status file on this computer. Wren shows no notice.",
    ),
    (
        "check.untrusted",
        "The monitoring status file failed a check (<code>). Wren shows the monitoring sentence alone.",
    ),
    (
        "check.read-error",
        "The monitoring status file could not be read (<code>). Wren shows the monitoring sentence, with the last good detail if it has one.",
    ),
    ("check.folder", "Status folder: <path>"),
    (
        "check.planted-hint",
        "If no WrenXDR agent is installed on this computer, a standard user may have made the HomeXDR folder. An administrator can remove it by the steps in Wren's readme, \"Wren shows the monitoring notice, but no WrenXDR agent is installed\". Do not run other commands inside that folder.",
    ),
    (
        "check.parent-link",
        "The HomeXDR folder is a link to another place (status.parent-link). Remove only the link, as Wren's readme says, never the folder it points to.",
    ),
    (
        "check.elevated",
        "This check runs with administrator rights. It only reads, but run it from a normal prompt by its full path, as Wren's readme says.",
    ),
];

/// The text with this id, or `None` when the table has no such id.
pub fn text(id: &str) -> Option<&'static str> {
    TEXTS
        .iter()
        .find(|(key, _)| *key == id)
        .map(|(_, value)| *value)
}

/// Returns true for a Unicode currency sign (category Sc, the ones that a text could use).
#[cfg(test)]
fn is_currency_sign(c: char) -> bool {
    matches!(
        u32::from(c),
        0x24 | 0xA2..=0xA5
            | 0x58F
            | 0x60B
            | 0x9F2..=0x9F3
            | 0xAF1
            | 0xBF9
            | 0xE3F
            | 0x17DB
            | 0x20A0..=0x20C0
            | 0xFDFC
            | 0xFE69
            | 0xFF04
            | 0xFFE0..=0xFFE1
            | 0xFFE5..=0xFFE6
    )
}

/// The ISO 4217 alphabetic currency codes, as they are written in capitals.
#[cfg(test)]
const CURRENCY_CODES: &[&str] = &[
    "AED", "AFN", "ALL", "AMD", "ANG", "AOA", "ARS", "AUD", "AWG", "AZN", "BAM", "BBD", "BDT",
    "BGN", "BHD", "BIF", "BMD", "BND", "BOB", "BOV", "BRL", "BSD", "BTN", "BWP", "BYN", "BZD",
    "CAD", "CDF", "CHE", "CHF", "CHW", "CLF", "CLP", "CNY", "COP", "COU", "CRC", "CUC", "CUP",
    "CVE", "CZK", "DJF", "DKK", "DOP", "DZD", "EGP", "ERN", "ETB", "EUR", "FJD", "FKP", "GBP",
    "GEL", "GHS", "GIP", "GMD", "GNF", "GTQ", "GYD", "HKD", "HNL", "HTG", "HUF", "IDR", "ILS",
    "INR", "IQD", "IRR", "ISK", "JMD", "JOD", "JPY", "KES", "KGS", "KHR", "KMF", "KPW", "KRW",
    "KWD", "KYD", "KZT", "LAK", "LBP", "LKR", "LRD", "LSL", "LYD", "MAD", "MDL", "MGA", "MKD",
    "MMK", "MNT", "MOP", "MRU", "MUR", "MVR", "MWK", "MXN", "MXV", "MYR", "MZN", "NAD", "NGN",
    "NIO", "NOK", "NPR", "NZD", "OMR", "PAB", "PEN", "PGK", "PHP", "PKR", "PLN", "PYG", "QAR",
    "RON", "RSD", "RUB", "RWF", "SAR", "SBD", "SCR", "SDG", "SEK", "SGD", "SHP", "SLE", "SLL",
    "SOS", "SRD", "SSP", "STN", "SVC", "SYP", "SZL", "THB", "TJS", "TMT", "TND", "TOP", "TRY",
    "TTD", "TWD", "TZS", "UAH", "UGX", "USD", "USN", "UYI", "UYU", "UYW", "UZS", "VED", "VES",
    "VND", "VUV", "WST", "XAF", "XAG", "XAU", "XBA", "XBB", "XBC", "XBD", "XCD", "XCG", "XDR",
    "XOF", "XPD", "XPF", "XPT", "XSU", "XTS", "XUA", "XXX", "YER", "ZAR", "ZMW", "ZWG", "ZWL",
];

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs of ASCII letters, each as one word. `WrenXDR` is one word, so it never reads as `XDR`.
    fn words(text: &str) -> impl Iterator<Item = &str> {
        text.split(|c: char| !c.is_ascii_alphabetic())
            .filter(|w| !w.is_empty())
    }

    #[test]
    fn no_text_holds_a_currency_sign() {
        for (id, value) in TEXTS {
            assert!(
                !value.chars().any(is_currency_sign),
                "{id} holds a currency sign"
            );
        }
    }

    #[test]
    fn no_text_holds_a_currency_code() {
        for (id, value) in TEXTS {
            for word in words(value) {
                assert!(
                    !CURRENCY_CODES.contains(&word),
                    "{id} holds a currency code"
                );
            }
        }
    }

    #[test]
    fn the_currency_list_has_no_repeats() {
        let mut sorted = CURRENCY_CODES.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), CURRENCY_CODES.len());
        assert!(
            CURRENCY_CODES
                .iter()
                .all(|c| c.len() == 3 && c.chars().all(|ch| ch.is_ascii_uppercase()))
        );
    }

    #[test]
    fn ids_are_unique_and_have_a_known_prefix() {
        let mut seen = std::collections::BTreeSet::new();
        for (id, _) in TEXTS {
            assert!(seen.insert(*id), "{id} is in the table twice");
            let known = ["notice.", "recording.", "admin_can.", "app.", "check."];
            assert!(known.iter().any(|p| id.starts_with(p)), "{id}");
        }
    }

    #[test]
    fn every_text_is_non_empty_plain_and_trimmed() {
        for (id, value) in TEXTS {
            assert!(!value.is_empty(), "{id}");
            assert_eq!(value.trim(), *value, "{id} has a space at an end");
            assert!(
                !value.chars().any(char::is_control),
                "{id} holds a control character"
            );
        }
    }

    #[test]
    fn lookup_finds_a_known_id_and_refuses_an_unknown_one() {
        assert_eq!(text("notice.status-unknown"), Some("Status unknown."));
        assert_eq!(text("notice.nothing"), None);
    }
}
