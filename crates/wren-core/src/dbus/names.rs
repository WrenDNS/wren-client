// SPDX-License-Identifier: AGPL-3.0-or-later
//! The grammar of the names and paths the tray sends and reads: bus names (well-known and
//! unique), interface names, member names and error names (the last two take the interface rule),
//! and object paths. Each check is a pure function of the text.

/// The longest bus, interface, member or error name (the protocol's limit).
const MAX_NAME: usize = 255;

fn is_letter_or_underscore(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_'
}

/// Whether `text` is a bus name: a unique name (`:` then elements that may begin with a digit) or a
/// well-known name (at least two elements, none beginning with a digit). Elements may hold a hyphen.
pub fn bus_name_valid(text: &str) -> bool {
    if text.is_empty() || text.len() > MAX_NAME {
        return false;
    }
    let (unique, body) = match text.strip_prefix(':') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let mut elements = 0;
    for element in body.split('.') {
        let bytes = element.as_bytes();
        let Some(&first) = bytes.first() else {
            return false;
        };
        if !unique && first.is_ascii_digit() {
            return false;
        }
        let ok = bytes
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'-');
        if !ok {
            return false;
        }
        elements += 1;
    }
    elements >= 2
}

/// Whether `text` is an interface name: at least two elements, each beginning with a letter or an
/// underscore, with no hyphen.
pub fn interface_valid(text: &str) -> bool {
    if text.is_empty() || text.len() > MAX_NAME {
        return false;
    }
    let mut elements = 0;
    for element in text.split('.') {
        let bytes = element.as_bytes();
        let Some(&first) = bytes.first() else {
            return false;
        };
        if !is_letter_or_underscore(first) {
            return false;
        }
        if !bytes
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || *c == b'_')
        {
            return false;
        }
        elements += 1;
    }
    elements >= 2
}

/// Whether `text` is a member name: one element, beginning with a letter or an underscore.
pub fn member_valid(text: &str) -> bool {
    let bytes = text.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= MAX_NAME
        && is_letter_or_underscore(bytes[0])
        && bytes
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || *c == b'_')
}

/// Whether `text` is an error name. It follows the interface rule.
pub fn error_name_valid(text: &str) -> bool {
    interface_valid(text)
}

/// Whether `text` is an object path: `/` alone, or `/` followed by non-empty elements of letters,
/// digits and underscores, separated by `/`, with no trailing `/`.
pub fn object_path_valid(text: &str) -> bool {
    if text == "/" {
        return true;
    }
    let Some(rest) = text.strip_prefix('/') else {
        return false;
    };
    rest.split('/').all(|element| {
        !element.is_empty()
            && element
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bus_names_follow_the_grammar() {
        assert!(bus_name_valid("org.freedesktop.DBus"));
        assert!(bus_name_valid("org.kde.StatusNotifierItem-1234-1"));
        assert!(bus_name_valid(":1.42"));
        assert!(bus_name_valid(":1.-7"));
        assert!(!bus_name_valid(""));
        assert!(!bus_name_valid("org"), "one element is not enough");
        assert!(!bus_name_valid("org..freedesktop"), "an empty element");
        assert!(
            !bus_name_valid("1org.freedesktop"),
            "a well-known element begins with a digit"
        );
        assert!(!bus_name_valid("org.free desktop"), "a space");
        assert!(!bus_name_valid(":"), "a bare colon");
        let long = format!("a.{}", "b".repeat(MAX_NAME));
        assert!(!bus_name_valid(&long), "longer than the limit");
    }

    #[test]
    fn interface_member_and_error_names_follow_the_grammar() {
        assert!(interface_valid("org.kde.StatusNotifierWatcher"));
        assert!(
            !interface_valid("org.kde-x.Watcher"),
            "no hyphen in an interface"
        );
        assert!(
            !interface_valid("org.1x.Watcher"),
            "an element begins with a digit"
        );
        assert!(!interface_valid(":1.2"));
        assert!(!interface_valid("single"));
        assert!(member_valid("RegisterStatusNotifierItem"));
        assert!(member_valid("_x9"));
        assert!(!member_valid("9x"));
        assert!(!member_valid("a.b"));
        assert!(!member_valid(""));
        assert!(error_name_valid("org.freedesktop.DBus.Error.UnknownMethod"));
        assert!(!error_name_valid("UnknownMethod"));
    }

    #[test]
    fn object_paths_follow_the_grammar() {
        assert!(object_path_valid("/"));
        assert!(object_path_valid("/StatusNotifierItem"));
        assert!(object_path_valid("/org/freedesktop/DBus"));
        assert!(!object_path_valid(""));
        assert!(!object_path_valid("org"));
        assert!(!object_path_valid("/a/"), "trailing slash");
        assert!(!object_path_valid("/a//b"), "empty element");
        assert!(!object_path_valid("/a-b"), "a hyphen is not allowed");
        assert!(!object_path_valid("/a b"), "a space");
    }
}
