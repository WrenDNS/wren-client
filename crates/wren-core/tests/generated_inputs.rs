// SPDX-License-Identifier: AGPL-3.0-or-later
//! The fuzz targets' code paths, run as a plain test with a fixed seed (design section 11.1).
//!
//! The cargo-fuzz targets under `fuzz/` need a nightly toolchain and cannot run in the pinned
//! Docker image. This test feeds a few thousand generated and mutated inputs through the same
//! functions with a seeded generator, so every CI run exercises them. A panic fails the test.

use wren_core::clock::UtcTime;
use wren_core::explain_url::explain_link;
use wren_core::ifaces::FixedOffset;
use wren_core::panel::panel;
use wren_core::status::{FileFacts, FolderFacts, Handed, Open, Outcome, Read, check};
use wren_core::text::clean;

const SEED: u64 = 0x9E37_79B9_7F4A_7C15;
const RANDOM_CASES: usize = 4_000;
const MUTATED_CASES: usize = 4_000;

const VALID: &str = "{\"schema\":1,\"product\":\"WrenXDR\",\"written_at\":\"2026-11-30T09:00:00Z\",\"agent\":\"running\",\"notice\":{\"text_id\":\"monitored-1\",\"contact_line\":\"Questions?\",\"explain_url\":\"https://xdr.example.test/notice\"},\"panel\":\"live\",\"when_hidden\":\"notify_and_report\",\"admin_can\":[{\"id\":\"file.get\",\"text\":\"Fetch\"}],\"recording\":[{\"id\":\"process\",\"text\":\"Programs\",\"state\":\"running\"}],\"last_contact\":\"2026-11-30T08:59:34Z\",\"network\":{\"cut_off\":true,\"since\":\"2026-11-30T06:02:11Z\",\"by\":\"administrator\",\"reason\":\"Checking\"}}";

/// A xorshift generator with a fixed seed, so every run sees the same inputs.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    /// A value in `0..n`, or 0 when `n` is 0.
    fn below(&mut self, n: usize) -> usize {
        match u64::try_from(n) {
            Ok(0) | Err(_) => 0,
            Ok(n) => usize::try_from(self.next() % n).unwrap_or(0),
        }
    }

    fn byte(&mut self) -> u8 {
        u8::try_from(self.next() & 0xFF).unwrap_or(0)
    }
}

fn now() -> UtcTime {
    UtcTime::new(1_796_029_200, 0).expect("valid nanos")
}

fn handed(bytes: Vec<u8>) -> Handed {
    Handed {
        folder: Open::Found(FolderFacts {
            plain_dir: true,
            owner_ok: true,
        }),
        file: Open::Found(FileFacts {
            plain_file_one_link: true,
            owner_ok: true,
            read: Read::Bytes(bytes),
        }),
    }
}

/// Runs the status checks and the panel on one input, the way the fuzz target does.
fn exercise(bytes: &[u8]) -> Outcome {
    let outcome = check(handed(bytes.to_vec()), now());
    let zone = FixedOffset(Some(0));
    let _ = panel(&outcome, &zone, "0.0.0", None);
    if let Outcome::Good(status) = &outcome {
        let _ = panel(&Outcome::ReadError, &zone, "0.0.0", Some(status));
    }
    outcome
}

/// Characters that stress the cleaner and the link check: controls, bidi controls, separators,
/// multi-byte characters, and the characters the link check treats specially.
const STRESS: &[char] = &[
    '\u{0}',
    '\u{7}',
    '\t',
    '\n',
    '\r',
    ' ',
    '"',
    '\\',
    '/',
    ':',
    '%',
    '@',
    '<',
    '>',
    '#',
    '?',
    '\u{061C}',
    '\u{200E}',
    '\u{202E}',
    '\u{2066}',
    '\u{2028}',
    '\u{FEFF}',
    '\u{65E5}',
    '\u{1F600}',
    'a',
    'Z',
    '0',
    '9',
    '-',
    '.',
    '~',
    'h',
    't',
    's',
    'p',
];

fn random_string(rng: &mut Rng, max_len: usize) -> String {
    let len = rng.below(max_len + 1);
    (0..len)
        .map(|_| {
            if rng.below(4) == 0 {
                char::from(rng.byte() & 0x7F)
            } else {
                STRESS[rng.below(STRESS.len())]
            }
        })
        .collect()
}

#[test]
fn the_unmutated_document_is_good() {
    assert!(matches!(exercise(VALID.as_bytes()), Outcome::Good(_)));
}

#[test]
fn random_bytes_never_panic_the_checks_or_the_panel() {
    let mut rng = Rng(SEED);
    for _ in 0..RANDOM_CASES {
        let len = rng.below(700);
        let bytes: Vec<u8> = (0..len).map(|_| rng.byte()).collect();
        exercise(&bytes);
    }
}

#[test]
fn mutated_documents_never_panic_the_checks_or_the_panel() {
    const INTERESTING: &[u8] = b"{}[]\":,\\0-.tfn \x00\x7f\xff\xc3";
    let mut rng = Rng(SEED ^ 0xA5A5_A5A5);
    for _ in 0..MUTATED_CASES {
        let mut bytes = VALID.as_bytes().to_vec();
        let edits = 1 + rng.below(8);
        for _ in 0..edits {
            let at = rng.below(bytes.len() + 1);
            match rng.below(5) {
                0 => {
                    if let Some(slot) = bytes.get_mut(at) {
                        *slot = INTERESTING[rng.below(INTERESTING.len())];
                    }
                }
                1 => bytes.insert(at, INTERESTING[rng.below(INTERESTING.len())]),
                2 => {
                    if at < bytes.len() {
                        bytes.remove(at);
                    }
                }
                3 => bytes.truncate(at),
                _ => {
                    let copy = bytes.get(..at).unwrap_or_default().to_vec();
                    bytes.extend_from_slice(&copy);
                }
            }
        }
        exercise(&bytes);
    }
}

#[test]
fn random_handed_results_never_panic() {
    let mut rng = Rng(SEED ^ 0x5A5A_5A5A);
    for _ in 0..RANDOM_CASES {
        let folder = match rng.below(3) {
            0 => Open::NotFound,
            1 => Open::Error,
            _ => Open::Found(FolderFacts {
                plain_dir: rng.below(2) == 0,
                owner_ok: rng.below(2) == 0,
            }),
        };
        let file = match rng.below(3) {
            0 => Open::NotFound,
            1 => Open::Error,
            _ => Open::Found(FileFacts {
                plain_file_one_link: rng.below(2) == 0,
                owner_ok: rng.below(2) == 0,
                read: if rng.below(4) == 0 {
                    Read::Failed
                } else {
                    Read::Bytes(VALID.as_bytes().to_vec())
                },
            }),
        };
        let _ = check(Handed { folder, file }, now());
    }
}

#[test]
fn random_strings_never_panic_the_cleaner_or_the_link_check() {
    let mut rng = Rng(SEED ^ 0x0F0F_0F0F);
    for _ in 0..RANDOM_CASES {
        let raw = random_string(&mut rng, 600);
        let max = [0usize, 1, 64, 120, 200, 512][rng.below(6)];
        let cleaned = clean(&raw, max);
        assert!(cleaned.chars().count() <= max);
        let _ = explain_link(&raw);
        let _ = explain_link(&format!("https://{raw}"));
    }
}
