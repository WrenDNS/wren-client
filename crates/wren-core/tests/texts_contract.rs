// SPDX-License-Identifier: AGPL-3.0-or-later
//! The text table of `wren-core` against the copy of the frozen contract's texts.
//!
//! The copy is `contract/notice-v1-texts.json`, written by `scripts/make-notice-texts.py` from
//! the v1 document. It is read here with a small parser, because the crate has no dependencies.

use std::collections::BTreeMap;

use wren_core::texts::{TEXTS, text};

const COPY: &str = include_str!("../../../contract/notice-v1-texts.json");

/// The parts of a JSON value this test reads: strings, integers and objects.
#[derive(Debug, PartialEq)]
enum Json {
    Str(String),
    Num(i64),
    Obj(Vec<(String, Json)>),
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn skip_space(&mut self) {
        while matches!(self.bytes.get(self.at), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.at += 1;
        }
    }

    fn expect(&mut self, byte: u8) -> Result<(), String> {
        self.skip_space();
        if self.bytes.get(self.at) == Some(&byte) {
            self.at += 1;
            Ok(())
        } else {
            Err(format!(
                "expected {:?} at byte {}",
                char::from(byte),
                self.at
            ))
        }
    }

    fn value(&mut self) -> Result<Json, String> {
        self.skip_space();
        match self.bytes.get(self.at) {
            Some(b'{') => self.object(),
            Some(b'"') => self.string().map(Json::Str),
            Some(b'0'..=b'9') => self.number(),
            _ => Err(format!("unexpected value at byte {}", self.at)),
        }
    }

    fn object(&mut self) -> Result<Json, String> {
        self.expect(b'{')?;
        let mut members = Vec::new();
        self.skip_space();
        if self.bytes.get(self.at) == Some(&b'}') {
            self.at += 1;
            return Ok(Json::Obj(members));
        }
        loop {
            self.skip_space();
            let key = self.string()?;
            self.expect(b':')?;
            let value = self.value()?;
            members.push((key, value));
            self.skip_space();
            match self.bytes.get(self.at) {
                Some(b',') => self.at += 1,
                Some(b'}') => {
                    self.at += 1;
                    return Ok(Json::Obj(members));
                }
                _ => return Err(format!("expected ',' or '}}' at byte {}", self.at)),
            }
        }
    }

    fn number(&mut self) -> Result<Json, String> {
        let start = self.at;
        while matches!(self.bytes.get(self.at), Some(b'0'..=b'9')) {
            self.at += 1;
        }
        let digits = std::str::from_utf8(&self.bytes[start..self.at]).map_err(|e| e.to_string())?;
        digits.parse().map(Json::Num).map_err(|e| format!("{e}"))
    }

    fn string(&mut self) -> Result<String, String> {
        self.expect(b'"')?;
        let mut out: Vec<u8> = Vec::new();
        loop {
            let Some(&byte) = self.bytes.get(self.at) else {
                return Err("unterminated string".into());
            };
            self.at += 1;
            match byte {
                b'"' => break,
                b'\\' => {
                    let Some(&escaped) = self.bytes.get(self.at) else {
                        return Err("unterminated escape".into());
                    };
                    self.at += 1;
                    match escaped {
                        b'"' | b'\\' | b'/' => out.push(escaped),
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'u' => {
                            let hex = self.bytes.get(self.at..self.at + 4).ok_or("short escape")?;
                            let code = u32::from_str_radix(
                                std::str::from_utf8(hex).map_err(|e| e.to_string())?,
                                16,
                            )
                            .map_err(|e| e.to_string())?;
                            self.at += 4;
                            let c = char::from_u32(code).ok_or("escape is not a character")?;
                            let mut buf = [0u8; 4];
                            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                        }
                        _ => return Err("unknown escape".into()),
                    }
                }
                other => out.push(other),
            }
        }
        String::from_utf8(out).map_err(|e| e.to_string())
    }
}

fn parse(text: &str) -> Result<Json, String> {
    let mut reader = Reader {
        bytes: text.as_bytes(),
        at: 0,
    };
    let value = reader.value()?;
    reader.skip_space();
    if reader.at != text.len() {
        return Err("text after the value".into());
    }
    Ok(value)
}

fn member<'a>(object: &'a Json, key: &str) -> Option<&'a Json> {
    match object {
        Json::Obj(members) => members.iter().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

/// The copy, read once: the document's name, the hash field and the texts.
struct Copy {
    document: String,
    sha256: String,
    texts: BTreeMap<String, String>,
}

fn read_copy() -> Copy {
    let root = parse(COPY).expect("the copy is valid JSON");
    let Some(Json::Str(document)) = member(&root, "document") else {
        panic!("the copy has no document name");
    };
    let Some(Json::Str(sha256)) = member(&root, "sha256") else {
        panic!("the copy has no hash");
    };
    let Some(Json::Obj(members)) = member(&root, "texts") else {
        panic!("the copy has no texts");
    };
    let texts = members
        .iter()
        .map(|(id, value)| match value {
            Json::Str(s) => (id.clone(), s.clone()),
            other => panic!("text {id} is not a string: {other:?}"),
        })
        .collect();
    Copy {
        document: document.clone(),
        sha256: sha256.clone(),
        texts,
    }
}

#[test]
fn the_copy_names_the_v1_document_and_holds_a_well_formed_hash() {
    let copy = read_copy();
    assert_eq!(copy.document, "monitoring-notice-contract-v1.md");
    assert_eq!(copy.sha256.len(), 64, "the hash has 64 hex digits");
    assert!(
        copy.sha256
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "the hash is lower-case hex"
    );
}

#[test]
fn every_contract_text_in_the_copy_is_in_the_table_word_for_word() {
    let copy = read_copy();
    assert_eq!(copy.texts.len(), 50, "the v1 document has 50 fixed texts");
    for (id, expected) in &copy.texts {
        assert_eq!(text(id), Some(expected.as_str()), "{id}");
    }
}

#[test]
fn the_table_has_no_contract_text_that_the_copy_lacks() {
    let copy = read_copy();
    for (id, _) in TEXTS {
        let from_contract = ["notice.", "recording.", "admin_can."]
            .iter()
            .any(|p| id.starts_with(p));
        if from_contract {
            assert!(
                copy.texts.contains_key(*id),
                "{id} is a contract id that the copy lacks"
            );
        }
    }
}

#[test]
fn the_other_texts_are_the_apps_own_and_carry_no_contract_prefix() {
    let copy = read_copy();
    let own: Vec<&str> = TEXTS
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| !copy.texts.contains_key(*id))
        .collect();
    assert_eq!(own.len(), TEXTS.len() - 50);
    for id in own {
        assert!(id.starts_with("app.") || id.starts_with("check."), "{id}");
    }
}

#[test]
fn the_json_parser_reads_escapes() {
    let value = parse(r#"{"a": "x\"y\\zé\n", "b": 7}"#).expect("valid");
    assert_eq!(
        member(&value, "a"),
        Some(&Json::Str("x\"y\\z\u{e9}\n".into()))
    );
    assert_eq!(member(&value, "b"), Some(&Json::Num(7)));
    assert!(parse(r#"{"a" "b"}"#).is_err());
    assert!(parse(r#"{"a": "b"} x"#).is_err());
}
