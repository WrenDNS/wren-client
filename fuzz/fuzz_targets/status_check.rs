// SPDX-License-Identifier: AGPL-3.0-or-later
#![no_main]
//! The status parser and the panel model on arbitrary bytes (design section 11.1).

use libfuzzer_sys::fuzz_target;
use wren_core::clock::UtcTime;
use wren_core::ifaces::FixedOffset;
use wren_core::panel::panel;
use wren_core::status::{FileFacts, FolderFacts, Handed, Open, Outcome, Read, check};

fuzz_target!(|data: &[u8]| {
    let Some(now) = UtcTime::new(1_796_029_200, 0) else {
        return;
    };
    let handed = Handed {
        folder: Open::Found(FolderFacts {
            plain_dir: true,
            owner_ok: true,
        }),
        file: Open::Found(FileFacts {
            plain_file_one_link: true,
            owner_ok: true,
            read: Read::Bytes(data.to_vec()),
        }),
    };
    let outcome = check(handed, now);
    let zone = FixedOffset(Some(0));
    let _ = panel(&outcome, &zone, "0.0.0", None);
    if let Outcome::Good(status) = &outcome {
        let _ = panel(&Outcome::ReadError, &zone, "0.0.0", Some(status));
    }
});
