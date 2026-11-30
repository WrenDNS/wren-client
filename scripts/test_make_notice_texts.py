#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Tests for scripts/make-notice-texts.py. Run: python3 scripts/test_make_notice_texts.py"""

from __future__ import annotations

import hashlib
import importlib.util
import json
import re
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("make_notice_texts", HERE / "make-notice-texts.py")
assert SPEC and SPEC.loader
gen = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(gen)

HEADER = "| id | text |\n|---|---|\n"
GOOD = (
    "# Contract\n\n## 1. Intent\n\nText.\n\n## 16. The fixed texts\n\n"
    "### 16.1 The panel\n\n" + HEADER + "| notice.monitored-1 | This computer is monitored. |\n"
    "| notice.status-unknown | Status unknown. |\n\n"
    "### 16.2 Recorded\n\n" + HEADER + "| recording.process | Programs that are started |\n"
    "| recording.unknown | Other security information |\n\n"
    "### 16.3 Admin\n\n" + HEADER + "| admin_can.process.kill | Stop a program |\n"
    "| admin_can.unknown | Another administrator action |\n\n"
    "## 17. How this document changes\n\nFrozen.\n"
).encode("utf-8")


class Parse(unittest.TestCase):
    def test_reads_every_row_of_the_three_tables(self):
        texts = gen.read_texts(GOOD)
        self.assertEqual(
            texts,
            {
                "notice.monitored-1": "This computer is monitored.",
                "notice.status-unknown": "Status unknown.",
                "recording.process": "Programs that are started",
                "recording.unknown": "Other security information",
                "admin_can.process.kill": "Stop a program",
                "admin_can.unknown": "Another administrator action",
            },
        )

    def test_header_and_separator_rows_are_not_texts(self):
        pairs = gen.table_rows(HEADER.splitlines())
        self.assertEqual(pairs, [])

    def test_a_row_with_three_cells_is_refused(self):
        bad = GOOD.replace(b"Stop a program |", b"Stop a program | extra |")
        with self.assertRaises(gen.DocumentError):
            gen.read_texts(bad)

    def test_an_id_outside_the_three_prefixes_is_refused(self):
        bad = GOOD.replace(b"notice.status-unknown", b"status.unknown")
        with self.assertRaises(gen.DocumentError):
            gen.read_texts(bad)

    def test_an_id_with_a_capital_letter_is_refused(self):
        bad = GOOD.replace(b"notice.status-unknown", b"notice.Status")
        with self.assertRaises(gen.DocumentError):
            gen.read_texts(bad)

    def test_a_repeated_id_is_refused(self):
        bad = GOOD.replace(b"recording.unknown", b"recording.process")
        with self.assertRaises(gen.DocumentError):
            gen.read_texts(bad)

    def test_an_empty_text_is_refused(self):
        bad = GOOD.replace(b"Status unknown.", b"")
        with self.assertRaises(gen.DocumentError):
            gen.read_texts(bad)

    def test_a_missing_subsection_is_refused(self):
        bad = GOOD.replace(b"### 16.2 Recorded", b"### 16.9 Recorded")
        with self.assertRaises(gen.DocumentError):
            gen.read_texts(bad)

    def test_a_missing_section_17_is_refused(self):
        bad = GOOD.replace(b"## 17.", b"## 18.")
        with self.assertRaises(gen.DocumentError):
            gen.read_texts(bad)

    def test_crlf_line_ends_read_the_same(self):
        self.assertEqual(gen.read_texts(GOOD.replace(b"\n", b"\r\n")), gen.read_texts(GOOD))

    def test_rows_outside_section_16_are_not_read(self):
        extra = GOOD.replace(b"## 16. The fixed", b"| notice.other | Not a text |\n\n## 16. The fixed")
        self.assertNotIn("notice.other", gen.read_texts(extra))


class Output(unittest.TestCase):
    def test_hash_is_sha256_of_the_bytes(self):
        body = json.loads(gen.build(GOOD, "doc.md"))
        self.assertEqual(body["sha256"], hashlib.sha256(GOOD).hexdigest())

    def test_document_name_is_the_file_name_only(self):
        body = json.loads(gen.build(GOOD, "doc.md"))
        self.assertEqual(body["document"], "doc.md")

    def test_output_ends_with_one_newline(self):
        text = gen.build(GOOD, "doc.md")
        self.assertTrue(text.endswith("}\n"))
        self.assertFalse(text.endswith("\n\n"))


class Shipped(unittest.TestCase):
    """The copy this repository holds must have the shape the script writes."""

    def test_shipped_file_has_its_hash_and_name_and_texts(self):
        path = HERE.parent / "contract" / "notice-v1-texts.json"
        body = json.loads(path.read_text(encoding="utf-8"))
        self.assertEqual(body["document"], "monitoring-notice-contract-v1.md")
        self.assertRegex(body["sha256"], re.compile(r"^[0-9a-f]{64}$"))
        self.assertEqual(len(body["texts"]), 50)
        for text_id in body["texts"]:
            self.assertRegex(text_id, gen.ID)


if __name__ == "__main__":
    unittest.main()
