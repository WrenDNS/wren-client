// SPDX-License-Identifier: AGPL-3.0-or-later
//! The tray's configuration: the object names, the notice files, the log and the way a link is
//! opened (design sections 5.2, 5.3, 6 and 10.1).
//!
//! The product configuration uses the names of design section 6 and the known folders. With the
//! `test-hooks` feature, a configuration can instead come from the environment, for the live runs
//! only: a folder of the test writer's (named `wren-test-*`), its own names, a recording launcher
//! in place of the system's URL handler, and the status read with the owner injected. Without the
//! feature, the environment is never read and none of those values exists in the program.

#[cfg(feature = "test-hooks")]
use std::path::PathBuf;

use super::files::Files;
use super::launch::Opener;
use crate::instance::INSTANCE_NAME;
use crate::log::WindowsLog;
#[cfg(feature = "test-hooks")]
use crate::log::open_log_at;
use crate::notice_files::WindowsNoticeFiles;
#[cfg(feature = "test-hooks")]
use crate::security::current_user_sid;
use crate::stop::STOP_NAME;

/// The window class of the hidden window (a product name; a test has its own).
pub const WINDOW_CLASS: &str = "Wren.Tray";
/// The registered window message that a second instance posts to the running tray.
pub const SHOW_MESSAGE: &str = "Wren.ShowNotice";
/// The application ID of the product: the one the MSI's Start-menu shortcut carries, under which the
/// sign-in toast is sent, so the switch the person sees under Settings is the one the tray reads
/// (design 2.4, 6).
pub const APP_ID: &str = "Wren.Client";
/// The application ID of a test run (test hooks only): no shortcut carries it, so a test run shows no
/// toast on a system and makes no change to the product's switch.
#[cfg(feature = "test-hooks")]
pub const TEST_APP_ID: &str = "Wren.Client.Test";

/// Where the log file goes: the system's place, or a folder of a test.
#[derive(Debug, Clone)]
pub enum LogSite {
    /// The local application data folder of the user, through the system (design 6).
    System,
    /// A folder of a test, in place of the local application data folder.
    #[cfg(feature = "test-hooks")]
    At(PathBuf),
}

impl LogSite {
    /// The open log, or `None` when no log may be written (elevated, or the folder cannot be found).
    pub fn open(&self) -> Option<WindowsLog> {
        match self {
            Self::System => WindowsLog::system(),
            #[cfg(feature = "test-hooks")]
            Self::At(dir) => open_log_at(dir, &current_user_sid()?).ok(),
        }
    }
}

/// Everything the tray needs to start.
#[derive(Debug)]
pub struct Config {
    /// True for the product configuration; the process's application ID is set only then.
    pub product: bool,
    /// The application ID the sign-in toast is sent under, or none: a run with none shows no toast
    /// and the sign-in machine keeps `notified_at` out (design 2.4).
    pub app_id: Option<&'static str>,
    /// The instance mutex name (design 5.2).
    pub instance_name: String,
    /// The stop event name (design 5.3).
    pub stop_name: String,
    /// The hidden window's class name, which a second instance finds.
    pub window_class: String,
    /// The registered message a second instance posts to the running tray.
    pub show_message: String,
    /// The notice files: the status folder and the presence folder.
    pub files: Files,
    /// Where the log file goes.
    pub log: LogSite,
    /// How an explain link is opened.
    pub opener: Opener,
    /// The file the test hooks write their observations to, when a test runs.
    #[cfg(feature = "test-hooks")]
    pub probe: Option<PathBuf>,
}

impl Config {
    /// The product's configuration (design section 6).
    pub fn product() -> Self {
        Self {
            product: true,
            app_id: Some(APP_ID),
            instance_name: INSTANCE_NAME.to_owned(),
            stop_name: STOP_NAME.to_owned(),
            window_class: WINDOW_CLASS.to_owned(),
            show_message: SHOW_MESSAGE.to_owned(),
            files: Files::Product(WindowsNoticeFiles::system()),
            log: LogSite::System,
            opener: Opener::Shell,
            #[cfg(feature = "test-hooks")]
            probe: None,
        }
    }

    /// The configuration of this run: the product's, or, with the test hooks and `WREN_TEST_ROOT`
    /// set, the test's. A test configuration that does not pass the checks is refused, so a test
    /// never runs with a product name or outside a `wren-test-*` folder.
    pub fn for_run() -> Result<Self, &'static str> {
        #[cfg(feature = "test-hooks")]
        {
            if std::env::var_os("WREN_TEST_ROOT").is_some() {
                return test_hooks::from_environment();
            }
        }
        Ok(Self::product())
    }
}

#[cfg(feature = "test-hooks")]
mod test_hooks {
    use std::path::PathBuf;

    use super::{Config, LogSite, check_test_names};
    use crate::notice_files::WindowsNoticeFiles;
    use crate::tray::files::Files;
    use crate::tray::launch::Opener;

    /// The test's configuration from the environment. Every variable must be set and pass
    /// [`check_test_names`].
    pub fn from_environment() -> Result<Config, &'static str> {
        let root = PathBuf::from(std::env::var_os("WREN_TEST_ROOT").ok_or("test-root")?);
        let root_name = root
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_owned();
        let mut values = Vec::new();
        for var in [
            "WREN_TEST_INSTANCE",
            "WREN_TEST_STOP",
            "WREN_TEST_CLASS",
            "WREN_TEST_SHOW",
        ] {
            values.push(std::env::var(var).map_err(|_| "test-name-missing")?);
        }
        let [instance, stop, class, show]: [String; 4] =
            values.try_into().map_err(|_| "test-name-missing")?;
        check_test_names(&root_name, [&instance, &stop, &class, &show])?;
        let status_dir = root.join("HomeXDR").join("public");
        let local = root.join("data");
        Ok(Config {
            product: false,
            app_id: Some(super::TEST_APP_ID),
            instance_name: instance,
            stop_name: stop,
            window_class: class,
            show_message: show,
            files: Files::Injected(WindowsNoticeFiles::new(
                Some(status_dir),
                Some(local.clone()),
            )),
            log: LogSite::At(local),
            opener: Opener::Record,
            probe: Some(root.join("probe.txt")),
        })
    }
}

/// The checks of a test configuration (design section 6 and the live-run rules): the root folder's name
/// starts with `wren-test-`, and each object name contains `wren-test` and is not a product name.
/// Pure, so the refusal is tested without the environment.
#[cfg(any(feature = "test-hooks", test))]
pub fn check_test_names(root_name: &str, names: [&str; 4]) -> Result<(), &'static str> {
    if !root_name.starts_with("wren-test-") {
        return Err("test-root-name");
    }
    for name in names {
        if !name.contains("wren-test") {
            return Err("test-name-refused");
        }
        if PRODUCT_NAMES.contains(&name) {
            return Err("test-name-is-product");
        }
    }
    Ok(())
}

/// The names of the product, which no test may use.
#[cfg(any(feature = "test-hooks", test))]
pub const PRODUCT_NAMES: [&str; 4] = [
    r"Local\Wren.Instance",
    r"Local\Wren.Stop",
    "Wren.Tray",
    "Wren.ShowNotice",
];

#[cfg(test)]
mod tests {
    use super::check_test_names;

    const GOOD: [&str; 4] = [
        r"Local\wren-test-1.Instance",
        r"Local\wren-test-1.Stop",
        "wren-test-1.Tray",
        "wren-test-1.ShowNotice",
    ];

    #[test]
    fn a_test_with_its_own_names_in_a_test_folder_passes() {
        assert_eq!(check_test_names("wren-test-abc", GOOD), Ok(()));
    }

    #[test]
    fn a_folder_that_is_not_a_test_folder_is_refused() {
        assert_eq!(
            check_test_names("Wren", GOOD),
            Err("test-root-name"),
            "the product's own folder name is never used"
        );
        assert_eq!(
            check_test_names("wren-tests-x", GOOD),
            Err("test-root-name")
        );
    }

    #[test]
    fn a_name_without_the_test_mark_is_refused() {
        let mut names = GOOD;
        names[1] = r"Local\Wren.Other";
        assert_eq!(
            check_test_names("wren-test-abc", names),
            Err("test-name-refused")
        );
    }

    #[test]
    fn a_product_name_is_refused_by_its_missing_test_mark() {
        let mut names = GOOD;
        names[0] = r"Local\Wren.Instance";
        assert_eq!(
            check_test_names("wren-test-abc", names),
            Err("test-name-refused")
        );
    }
}
