// SPDX-License-Identifier: AGPL-3.0-or-later
//! The `wren` program. In this build it has two terminal commands (design sections 5.5 and 16.6):
//!
//! - `wren --print` prints the panel the tray would show now, in the words of section 2.3.
//! - `wren --check` runs the checks of section 4.1 once and prints what it found, in the words of
//!   section 16.6, with the reason code of a failed check. It never prints anything from the file.
//!
//! Neither shows an icon, takes a lock, writes or deletes a file, or opens a socket.

use std::process::ExitCode;

/// The exit code of a usage error, as `sysexits.h` gives it.
const USAGE: u8 = 64;

fn main() -> ExitCode {
    // `args_os` with a lossy conversion: a non-UTF-8 argument is a usage error, never a panic.
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    match args.as_slice() {
        [flag] if flag == "--print" => print_panel(),
        [flag] if flag == "--check" => run_check(),
        _ => {
            eprintln!("usage: wren --print | wren --check");
            ExitCode::from(USAGE)
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::process::ExitCode;

    use wren_core::clock::Clock;
    use wren_core::panel::{Row, panel};
    use wren_core::parts::notice::part::READ_DEADLINE;
    use wren_core::status::{Outcome, check};
    use wren_core::texts::text;
    use wren_sys_linux::{
        LinuxLocalTime, LinuxNoticeFiles, STATUS_DIR, SystemClock, effective_uid,
    };

    /// The version of the program, as the panel's version row shows it.
    const VERSION: &str = env!("CARGO_PKG_VERSION");

    /// The reason code `--check` prints for a read error. A read error carries no reason of its own
    /// (design section 10.5), so this one is the program's.
    const READ_ERROR_CODE: &str = "status.read";

    /// The words of `id` from the text table, with `placeholder` replaced by `value`.
    fn words(id: &str, placeholder: &str, value: &str) -> String {
        text(id).unwrap_or(id).replace(placeholder, value)
    }

    /// One status read at the system folder, checked at the wall clock of this moment.
    fn read_now() -> Outcome {
        let files = LinuxNoticeFiles::system();
        let clock = SystemClock::new();
        check(files.read_status_within(READ_DEADLINE), clock.wall())
    }

    /// `wren --print`: the panel rows the tray would show, or nothing when no notice applies.
    pub fn print_panel() -> ExitCode {
        let outcome = read_now();
        let Some(rows) = panel(&outcome, &LinuxLocalTime, VERSION, None) else {
            // Not found: the tray shows no notice, so there is nothing to print.
            return ExitCode::from(1);
        };
        for row in rows {
            match row {
                Row::Text(line) => println!("{line}"),
                Row::Link { label, url } => println!("{label}: {url}"),
            }
        }
        ExitCode::SUCCESS
    }

    /// `wren --check`: the result of the checks, the reason code, and the status folder. The exit
    /// code is 0 for a good read, 1 for not found, 2 for an untrusted read and 3 for a read error.
    pub fn run_check() -> ExitCode {
        if effective_uid() == 0 {
            println!("{}", words("check.elevated", "", ""));
        }
        let (line, code) = match read_now() {
            Outcome::Good(_) => (words("check.good", "", ""), 0),
            Outcome::NotFound => (words("check.not-found", "", ""), 1),
            Outcome::Untrusted(reason) => (words("check.untrusted", "<code>", reason.code()), 2),
            Outcome::ReadError => (words("check.read-error", "<code>", READ_ERROR_CODE), 3),
        };
        println!("{line}");
        println!("{}", words("check.folder", "<path>", STATUS_DIR));
        ExitCode::from(code)
    }
}

#[cfg(target_os = "linux")]
use linux::{print_panel, run_check};

/// The exit code of a command this build cannot run on this system.
#[cfg(not(target_os = "linux"))]
const NO_NATIVE_LAYER: u8 = 70;

#[cfg(not(target_os = "linux"))]
fn print_panel() -> ExitCode {
    eprintln!("wren --print needs the native layer of this system, which this build does not have");
    ExitCode::from(NO_NATIVE_LAYER)
}

#[cfg(not(target_os = "linux"))]
fn run_check() -> ExitCode {
    eprintln!("wren --check needs the native layer of this system, which this build does not have");
    ExitCode::from(NO_NATIVE_LAYER)
}
