// SPDX-License-Identifier: AGPL-3.0-or-later
//! The `wren` program (design section 5). Its commands (design sections 5.5, 5.1 and 16.6):
//!
//! - `wren --print` prints the panel the tray would show now, in the words of section 2.3.
//! - `wren --check` runs the checks of section 4.1 once and prints what it found, in the words of
//!   section 16.6, with the reason code of a failed check. It never prints anything from the file.
//! - `wren --tray` runs the tray of this session (Windows and macOS): the icon, the menu, the notice.
//!   On macOS launchd starts it at each sign-in (design 5.1); there is no watcher there.
//! - `wren` with no argument is the watcher (Windows): it starts `wren --tray` and restarts it. On
//!   macOS it runs the tray, so that Finder and `open` start it; so does a single `-psn_` argument,
//!   which older LaunchServices passed (design 5.1, 5.2).
//!
//! The terminal commands show no icon, take no lock, write or delete no file and open no socket.

// A windowed program on Windows: the watcher and the tray start with no console window. The terminal
// commands attach to their parent's console (design 5.5).
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::io::Write;
use std::process::ExitCode;

#[cfg(target_os = "linux")]
mod linux_tray;
#[cfg(target_os = "linux")]
use linux_tray::{run_tray, run_watcher};

/// The macOS tray (design sections 2 and 3.4): `wren --tray` on macOS only.
#[cfg(target_os = "macos")]
mod macos_tray;

/// The exit code of a usage error, as `sysexits.h` gives it.
const USAGE: u8 = 64;

/// Writes one line to the error stream. A failed write (a closed pipe, a full disk) is not a
/// panic, which `eprintln!` would make of it: the exit code still says what happened.
fn complain(line: &str) {
    let _ = writeln!(std::io::stderr(), "{line}");
}

fn main() -> ExitCode {
    // `args_os` with a lossy conversion: a non-UTF-8 argument is a usage error, never a panic.
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    match command(&args) {
        Command::Print => print_panel(),
        Command::Check => run_check(),
        Command::Tray => run_tray(),
        #[cfg(not(target_os = "macos"))]
        Command::Watcher => run_watcher(),
        Command::Usage => {
            complain("usage: wren --print | wren --check | wren --tray, or wren with no argument");
            ExitCode::from(USAGE)
        }
    }
}

/// The command the arguments ask for. It runs nothing, so the tests check every form on every
/// system, also the forms that start a real tray.
#[derive(Debug, PartialEq, Eq)]
enum Command {
    Print,
    Check,
    Tray,
    /// macOS has no watcher: launchd does its work (design 5.1).
    #[cfg(not(target_os = "macos"))]
    Watcher,
    Usage,
}

fn command(args: &[String]) -> Command {
    match args {
        [flag] if flag == "--print" => Command::Print,
        [flag] if flag == "--check" => Command::Check,
        [flag] if flag == "--tray" => Command::Tray,
        // Finder and `open` pass no argument. Older LaunchServices passed one `-psn_` argument.
        #[cfg(target_os = "macos")]
        [] => Command::Tray,
        #[cfg(target_os = "macos")]
        [arg] if arg.starts_with("-psn_") => Command::Tray,
        #[cfg(not(target_os = "macos"))]
        [] => Command::Watcher,
        _ => Command::Usage,
    }
}

/// `wren --tray`: the tray of this session. Its exit code is 0 for a clean stop (design 5.3).
#[cfg(windows)]
fn run_tray() -> ExitCode {
    ExitCode::from(wren_sys_windows::tray::run_tray())
}

/// `wren` with no argument: the watcher (design 5.1), on Windows.
#[cfg(windows)]
fn run_watcher() -> ExitCode {
    match wren_sys_windows::tray::Config::for_run() {
        Ok(config) => ExitCode::from(wren_sys_windows::watcher::run(&config.stop_name)),
        Err(_) => ExitCode::from(2),
    }
}

/// `wren --tray` on macOS (design 2 and 3.4): the tray, from the macOS module.
#[cfg(target_os = "macos")]
fn run_tray() -> ExitCode {
    macos_tray::run()
}

/// The tray exists on Windows, macOS and Linux only.
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn run_tray() -> ExitCode {
    complain("wren --tray needs a native layer, which this build does not have on this system");
    ExitCode::from(NO_NATIVE_LAYER)
}

/// See [`run_tray`]. macOS has no watcher: no argument runs the tray there.
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn run_watcher() -> ExitCode {
    complain("usage: wren --print | wren --check | wren --tray");
    ExitCode::from(USAGE)
}

/// What the two commands print, made from the result of a read. Nothing here touches the system,
/// so the tests run on every system. A string from the status file reaches this code only through
/// the panel rows, which wren-core has cleaned (design section 4.1).
#[cfg_attr(
    not(any(target_os = "linux", target_os = "macos", target_os = "windows")),
    allow(dead_code)
)]
mod render {
    use wren_core::ifaces::LocalTime;
    use wren_core::panel::{Row, panel};
    use wren_core::status::Outcome;
    use wren_core::texts::text;

    /// The reason code `--check` prints for a read error. A read error carries no reason of its own
    /// in wren-core (design section 10.5), so this one is the program's.
    pub const READ_ERROR_CODE: &str = "status.read";

    /// The words of `id` from the text table, with `placeholder` replaced by `value`.
    fn words(id: &str, placeholder: &str, value: &str) -> String {
        text(id).unwrap_or(id).replace(placeholder, value)
    }

    /// The lines of `wren --check` and its exit code (design sections 5.5 and 16.6): the elevated
    /// line first when `elevated`, then the result line, then the status folder.
    pub fn check_lines(outcome: &Outcome, elevated: bool, folder: &str) -> (Vec<String>, u8) {
        let mut lines = Vec::new();
        if elevated {
            lines.push(words("check.elevated", "", ""));
        }
        let (line, code) = match outcome {
            Outcome::Good(_) => (words("check.good", "", ""), 0),
            Outcome::NotFound => (words("check.not-found", "", ""), 1),
            Outcome::Untrusted(reason) => (words("check.untrusted", "<code>", reason.code()), 2),
            Outcome::ReadError => (words("check.read-error", "<code>", READ_ERROR_CODE), 3),
        };
        lines.push(line);
        lines.push(words("check.folder", "<path>", folder));
        (lines, code)
    }

    /// The lines `wren --check` adds on Windows after the result (design 5.5): the link line when the
    /// `HomeXDR` folder is a link, junction or other reparse point, and the planted-folder hint for an
    /// untrusted read for the owner or the write entries (the owner test covers both). Not for a link in
    /// place of the status folder itself, a failed file check, or any other result.
    #[cfg(any(windows, test))]
    pub fn windows_check_lines(parent_is_link: bool, outcome: &Outcome) -> Vec<String> {
        let mut lines = Vec::new();
        if parent_is_link {
            lines.push(words("check.parent-link", "", ""));
        }
        if matches!(
            outcome,
            Outcome::Untrusted(wren_core::status::Reason::Owner)
        ) {
            lines.push(words("check.planted-hint", "", ""));
        }
        lines
    }

    /// The lines of `wren --print`: the panel rows the tray would show, or `None` when no notice
    /// applies (not found).
    pub fn print_lines(
        outcome: &Outcome,
        local: &dyn LocalTime,
        version: &str,
    ) -> Option<Vec<String>> {
        let rows = panel(outcome, local, version, None)?;
        Some(
            rows.into_iter()
                .map(|row| match row {
                    Row::Text(line) => line,
                    Row::Link { label, url } => format!("{label}: {url}"),
                })
                .collect(),
        )
    }
}

/// The two terminal commands on the systems that have a native layer. The layer's types have a
/// name of their own on each system, given here under one name.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod native {
    use std::io::{self, Write};
    use std::process::ExitCode;

    use wren_core::clock::Clock;
    use wren_core::parts::notice::part::READ_DEADLINE;
    use wren_core::status::{Outcome, check};

    #[cfg(target_os = "linux")]
    use wren_sys_linux::{
        LinuxLocalTime as LocalTime, LinuxNoticeFiles as NoticeFiles, STATUS_DIR, SystemClock,
        effective_uid,
    };
    #[cfg(target_os = "macos")]
    use wren_sys_macos::{
        MacosLocalTime as LocalTime, MacosNoticeFiles as NoticeFiles, STATUS_DIR, SystemClock,
        effective_uid,
    };
    #[cfg(target_os = "windows")]
    use wren_sys_windows::{
        SystemClock, WindowsLocalTime as LocalTime, WindowsNoticeFiles as NoticeFiles, is_elevated,
    };

    use crate::render::{check_lines, print_lines};

    /// The version of the program, as the panel's version row shows it.
    const VERSION: &str = env!("CARGO_PKG_VERSION");

    /// The notice files of this computer, at the system's folders.
    fn system_files() -> NoticeFiles {
        NoticeFiles::system()
    }

    /// One status read at the system folder, checked at the wall clock of this moment.
    fn read_now(files: &NoticeFiles) -> Outcome {
        let clock = SystemClock::new();
        check(files.read_status_within(READ_DEADLINE), clock.wall())
    }

    /// Whether this run has administrator rights: the root user on the Unix systems, an elevated token
    /// on Windows (design 5.5).
    #[cfg(not(windows))]
    fn elevated() -> bool {
        effective_uid() == 0
    }

    #[cfg(windows)]
    fn elevated() -> bool {
        is_elevated()
    }

    /// The status folder as the check prints it: the fixed path on the Unix systems, the known folder
    /// on Windows, or `unknown` when the system gives none.
    #[cfg(not(windows))]
    fn folder_text(_files: &NoticeFiles) -> String {
        STATUS_DIR.to_owned()
    }

    #[cfg(windows)]
    fn folder_text(files: &NoticeFiles) -> String {
        files
            .folder_path()
            .map_or_else(|| "unknown".to_owned(), |path| path.display().to_string())
    }

    /// The lines that the system adds after the result of `--check` (design 5.5): Windows only, and
    /// nothing on the Unix systems.
    #[cfg(not(windows))]
    fn extra_lines(_files: &NoticeFiles, _outcome: &Outcome) -> Vec<String> {
        Vec::new()
    }

    #[cfg(windows)]
    fn extra_lines(files: &NoticeFiles, outcome: &Outcome) -> Vec<String> {
        crate::render::windows_check_lines(files.parent_is_link(), outcome)
    }

    /// Writes the lines to the terminal. A failed write (a closed pipe, a full disk) stops the
    /// output and is not a panic; the exit code still says what the read found.
    fn emit(lines: &[String]) {
        let mut out = io::stdout().lock();
        for line in lines {
            if writeln!(out, "{line}").is_err() {
                return;
            }
        }
        let _ = out.flush();
    }

    /// `wren --print`: the panel rows the tray would show, or nothing when no notice applies.
    pub fn print_panel() -> ExitCode {
        #[cfg(windows)]
        wren_sys_windows::console::attach_to_parent_when_no_output();
        match print_lines(&read_now(&system_files()), &LocalTime, VERSION) {
            Some(lines) => {
                emit(&lines);
                ExitCode::SUCCESS
            }
            // Not found: the tray shows no notice, so there is nothing to print.
            None => ExitCode::from(1),
        }
    }

    /// `wren --check`: the result of the checks, the reason code, and the status folder. The exit
    /// code is 0 for a good read, 1 for not found, 2 for an untrusted read and 3 for a read error.
    pub fn run_check() -> ExitCode {
        #[cfg(windows)]
        wren_sys_windows::console::attach_to_parent_when_no_output();
        let files = system_files();
        let outcome = read_now(&files);
        let (mut lines, code) = check_lines(&outcome, elevated(), &folder_text(&files));
        lines.extend(extra_lines(&files, &outcome));
        emit(&lines);
        ExitCode::from(code)
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
use native::{print_panel, run_check};

/// The exit code of a command this system has no native layer for.
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
const NO_NATIVE_LAYER: u8 = 70;

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn print_panel() -> ExitCode {
    complain("wren --print needs the native layer of this system, which this build does not have");
    ExitCode::from(NO_NATIVE_LAYER)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn run_check() -> ExitCode {
    complain("wren --check needs the native layer of this system, which this build does not have");
    ExitCode::from(NO_NATIVE_LAYER)
}

#[cfg(test)]
mod tests {
    use wren_core::ifaces::LocalTime;
    use wren_core::status::{FileFacts, FolderFacts, Handed, Open, Outcome, Read, Reason, check};
    use wren_core::time::parse_utc;

    use crate::render::{check_lines, print_lines, windows_check_lines};
    use crate::{Command, command};

    fn command_of(args: &[&str]) -> Command {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        command(&args)
    }

    #[test]
    fn the_commands_and_their_usage_errors_are_the_same_on_every_system() {
        assert_eq!(command_of(&["--print"]), Command::Print);
        assert_eq!(command_of(&["--check"]), Command::Check);
        assert_eq!(command_of(&["--tray"]), Command::Tray);
        for args in [
            &["--bogus"][..],
            &["--print", "extra"],
            &["--tray", "--tray"],
            &["-psn_0_12345", "--print"],
            &["--tray", "-psn_0_1"],
            &["-psn"],
            &["-PSN_0_1"],
        ] {
            assert_eq!(command_of(args), Command::Usage, "{args:?}");
        }
    }

    /// Finder and `open` pass no argument, older LaunchServices one `-psn_` argument: both run the
    /// tray on macOS (design 5.1, 5.2).
    #[cfg(target_os = "macos")]
    #[test]
    fn no_argument_or_a_single_psn_argument_runs_the_tray_on_macos() {
        assert_eq!(command_of(&[]), Command::Tray);
        assert_eq!(command_of(&["-psn_0_12345"]), Command::Tray);
    }

    /// With no argument the program is the watcher on Windows and Linux (design 5.1). A `-psn_`
    /// argument means nothing there.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn no_argument_is_the_watcher_and_a_psn_argument_a_usage_error_elsewhere() {
        assert_eq!(command_of(&[]), Command::Watcher);
        assert_eq!(command_of(&["-psn_0_12345"]), Command::Usage);
    }

    const NOW: &str = "2026-11-30T09:00:00Z";
    const FOLDER: &str = "/run/homexdr";

    struct Utc;
    impl LocalTime for Utc {
        fn offset_secs(&self, _unix_secs: i64) -> Option<i32> {
            Some(0)
        }
    }

    fn outcome_of(bytes: &[u8]) -> Outcome {
        let handed = Handed {
            folder: Open::Found(FolderFacts {
                plain_dir: true,
                owner_ok: true,
            }),
            file: Open::Found(FileFacts {
                plain_file_one_link: true,
                owner_ok: true,
                read: Read::Bytes(bytes.to_vec()),
            }),
        };
        check(handed, parse_utc(NOW).expect("time"))
    }

    /// Every character of `text` as a JSON `\u` escape, so a control character can sit in a string.
    fn escaped(text: &str) -> String {
        text.chars()
            .map(|c| format!("\\u{:04x}", c as u32))
            .collect()
    }

    /// A good file whose strings hold an escape, a bell, a line break and a right-to-left
    /// override, and whose explain_url is refused.
    fn hostile_file() -> Vec<u8> {
        let contact = escaped("Ask \u{1b}[31mDad\u{7}\n\u{202e}evil");
        let text = escaped("Programs\u{1b}]0;x\u{7} run");
        let reason = escaped("why\u{1b}[2J\r\u{2028}now");
        format!(
            "{{\"schema\":1,\"product\":\"WrenXDR\",\"written_at\":\"{NOW}\",\"agent\":\"running\",\
             \"notice\":{{\"text_id\":\"monitored-1\",\"contact_line\":\"{contact}\",\
             \"explain_url\":\"https://x.example.test/a b\"}},\"panel\":\"live\",\
             \"when_hidden\":\"notify_and_report\",\
             \"recording\":[{{\"id\":\"process\",\"text\":\"{text}\",\"state\":\"running\"}}],\
             \"admin_can\":[],\"last_contact\":\"{NOW}\",\
             \"network\":{{\"cut_off\":true,\"by\":\"administrator\",\"reason\":\"{reason}\"}}}}"
        )
        .into_bytes()
    }

    #[test]
    fn print_writes_only_clean_text_for_a_hostile_file() {
        let outcome = outcome_of(&hostile_file());
        assert!(matches!(outcome, Outcome::Good(_)), "{outcome:?}");
        let lines = print_lines(&outcome, &Utc, "0.0.0").expect("a panel");
        let all = lines.join("\n");
        assert!(all.contains("Dad"), "the cleaned text is shown: {all:?}");
        for line in &lines {
            let bad = |c: char| {
                c.is_control()
                    || matches!(
                        c,
                        '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
                    )
            };
            assert!(
                !line.chars().any(bad),
                "a control or bidi character reached the terminal: {line:?}"
            );
        }
    }

    #[test]
    fn print_of_not_found_is_nothing_and_of_an_untrusted_file_is_the_fixed_sentence() {
        assert!(print_lines(&Outcome::NotFound, &Utc, "0.0.0").is_none());
        let lines = print_lines(&Outcome::Untrusted(Reason::Owner), &Utc, "0.0.0").expect("rows");
        assert!(
            lines
                .iter()
                .any(|line| line.contains("monitored by WrenXDR"))
        );
        assert!(!lines.iter().any(|line| line.contains("status.owner")));
    }

    #[test]
    fn check_prints_exactly_the_lines_of_16_6_and_the_exit_codes_of_5_5() {
        let (lines, code) = check_lines(&outcome_of(&hostile_file()), false, FOLDER);
        assert_eq!(code, 0);
        assert_eq!(
            lines,
            [
                "The monitoring status file is present and passed every check. Wren shows the full notice.",
                "Status folder: /run/homexdr"
            ]
        );
        let (lines, code) = check_lines(&Outcome::NotFound, false, FOLDER);
        assert_eq!(code, 1);
        assert_eq!(
            lines[0],
            "There is no monitoring status file on this computer. Wren shows no notice."
        );
        let (lines, code) = check_lines(&Outcome::Untrusted(Reason::Owner), false, FOLDER);
        assert_eq!(code, 2);
        assert_eq!(
            lines[0],
            "The monitoring status file failed a check (status.owner). Wren shows the monitoring sentence alone."
        );
        let (lines, code) = check_lines(&Outcome::ReadError, false, FOLDER);
        assert_eq!(code, 3);
        assert_eq!(
            lines[0],
            "The monitoring status file could not be read (status.read). Wren shows the monitoring sentence, with the last good detail if it has one."
        );
        assert_eq!(lines.len(), 2);
    }

    #[test]
    fn check_prints_the_elevated_line_first_and_nothing_from_the_file() {
        let (lines, _) = check_lines(&outcome_of(&hostile_file()), true, FOLDER);
        assert_eq!(
            lines[0],
            "This check runs with administrator rights. It only reads, but run it from a normal prompt by its full path, as Wren's readme says."
        );
        assert_eq!(lines.len(), 3);
        let all = lines.join("\n");
        assert!(!all.contains("Dad") && !all.contains("Programs") && !all.contains("example"));
    }

    #[test]
    fn the_windows_lines_are_the_link_line_for_a_link_and_the_hint_for_an_owner_failure_only() {
        let link = wren_core::texts::text("check.parent-link").expect("the text exists");
        let hint = wren_core::texts::text("check.planted-hint").expect("the text exists");
        let owner = Outcome::Untrusted(Reason::Owner);
        assert_eq!(
            windows_check_lines(true, &owner),
            vec![link.to_owned(), hint.to_owned()],
            "the link line comes first, whatever the rest of the read gave"
        );
        assert_eq!(windows_check_lines(false, &owner), vec![hint.to_owned()]);
        assert_eq!(
            windows_check_lines(true, &Outcome::NotFound),
            vec![link.to_owned()]
        );
        for outcome in [
            Outcome::NotFound,
            Outcome::ReadError,
            Outcome::Untrusted(Reason::Folder),
            Outcome::Untrusted(Reason::File),
            Outcome::Untrusted(Reason::Size),
        ] {
            assert!(
                windows_check_lines(false, &outcome).is_empty(),
                "{outcome:?}: nothing is added"
            );
        }
    }
}
