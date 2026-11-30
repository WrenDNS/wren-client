#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Writes contract/notice-v1-texts.json from the frozen monitoring notice contract, version 1.

The contract's section 16 holds the fixed texts in three tables (id and text). This script reads
those tables from the document, checks them, and writes them as JSON with the SHA-256 of the
document's bytes. The client repository never holds the document itself: give its path.

    python3 scripts/make-notice-texts.py PATH_TO_DOCUMENT [--out PATH]

The default output is contract/notice-v1-texts.json in this repository. The output holds the
document's file name (not its full path), the hash and the texts, so it shows nothing about the
machine that made it. A change to the document needs a new run of this script in the same change.

Exit 0 on success; exit 1 with a message on a document that does not hold the expected tables.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
from pathlib import Path

SECTION_START = "## 16. "
SECTION_END = "## 17. "
ID = re.compile(r"^(notice|recording|admin_can)\.[a-z0-9][a-z0-9._-]*$")
SUBSECTIONS = ("### 16.1 ", "### 16.2 ", "### 16.3 ")
ROOT = Path(__file__).resolve().parent.parent
DEFAULT_OUT = ROOT / "contract" / "notice-v1-texts.json"


class DocumentError(Exception):
    """The document does not hold the tables this script reads."""


def section_16(lines: list[str]) -> list[str]:
    """The lines of section 16, from its heading to the heading of section 17."""
    start = next((i for i, line in enumerate(lines) if line.startswith(SECTION_START)), None)
    if start is None:
        raise DocumentError("section 16 is missing")
    end = next((i for i in range(start + 1, len(lines)) if lines[i].startswith(SECTION_END)), None)
    if end is None:
        raise DocumentError("section 17 is missing, so section 16 has no end")
    return lines[start:end]


def table_rows(lines: list[str]) -> list[tuple[str, str]]:
    """The (id, text) pairs of every two-column table of `lines`, in document order.

    A table row has the form `| id | text |`. The header row `| id | text |` and the separator
    row are skipped. Any other row that does not have two cells is an error.
    """
    pairs: list[tuple[str, str]] = []
    for line in lines:
        if not line.startswith("|"):
            continue
        cells = [cell.strip() for cell in line.strip().strip("|").split("|")]
        if all(set(cell) <= {"-", ":"} and cell for cell in cells):
            continue
        if cells == ["id", "text"]:
            continue
        if len(cells) != 2:
            raise DocumentError(f"a table row does not have two cells: {line[:60]!r}")
        pairs.append((cells[0].strip("`"), cells[1]))
    return pairs


def read_texts(document: bytes) -> dict[str, str]:
    """The contract's texts, id to text, from the three tables of section 16."""
    lines = document.decode("utf-8").splitlines()
    section = section_16(lines)
    for heading in SUBSECTIONS:
        if not any(line.startswith(heading) for line in section):
            raise DocumentError(f"subsection {heading.strip()!r} is missing from section 16")
    texts: dict[str, str] = {}
    for text_id, text in table_rows(section):
        if not ID.match(text_id):
            raise DocumentError(f"an id is not in the form of the contract: {text_id[:60]!r}")
        if not text:
            raise DocumentError(f"the text of {text_id} is empty")
        if text_id in texts:
            raise DocumentError(f"the id {text_id} is in the tables twice")
        texts[text_id] = text
    if not texts:
        raise DocumentError("section 16 holds no texts")
    return texts


def build(document: bytes, name: str) -> str:
    """The JSON text for `document`, named `name`, with a trailing newline."""
    body = {
        "document": name,
        "sha256": hashlib.sha256(document).hexdigest(),
        "texts": read_texts(document),
    }
    return json.dumps(body, ensure_ascii=False, indent=2) + "\n"


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("document", type=Path, help="the contract's v1 document")
    ap.add_argument("--out", type=Path, default=DEFAULT_OUT, help="where to write the JSON")
    args = ap.parse_args()
    try:
        data = args.document.read_bytes()
        text = build(data, args.document.name)
    except DocumentError as err:
        print(f"make-notice-texts: {err}", file=sys.stderr)
        return 1
    args.out.parent.mkdir(parents=True, exist_ok=True)
    with args.out.open("w", encoding="utf-8", newline="\n") as handle:
        handle.write(text)
    count = len(json.loads(text)["texts"])
    shown = args.out.resolve().relative_to(ROOT) if args.out.resolve().is_relative_to(ROOT) else args.out.name
    print(f"make-notice-texts: wrote {count} texts to {shown}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
