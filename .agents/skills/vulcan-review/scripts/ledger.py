#!/usr/bin/env python3
"""Validate and summarize the cross-convoy findings ledger.

Usage:
  ledger.py [--ledger PATH] [--min N]

Each line of the ledger is one JSON finding:
  {"convoy": "CV-ENG-37", "root": 534003, "story": 534008, "id": "F-01", "p": "P1",
   "class": "security", "caught_by": "human-review", "should_catch": "vulcan-guardrail",
   "title": "agent close audited as user"}

Prints counts of class x should_catch, then the promotion candidates: classes a machine layer
should own that recur at least --min times. Exits 1 on any invalid row.
"""

from __future__ import annotations

import argparse
import json
import sys
from collections import Counter
from pathlib import Path

DEFAULT_LEDGER = Path.home() / "work" / "catalyst-workspaces" / "reviews" / "ledger.jsonl"
CLASSES = {
    "security", "concurrency", "contract", "migration", "wiring", "tests", "lint", "deps",
    "docs", "spec", "correctness", "merge", "scope",
}
CAUGHT_BY = {"ci", "copilot", "vulcan-review", "human-review", "escaped"}
SHOULD_CATCH = {"ci", "lint-rule", "vulcan-guardrail", "copilot", "human"}
PRIORITIES = {"P0", "P1", "P2", "P3"}
REQUIRED = ("convoy", "root", "story", "id", "p", "class", "caught_by", "should_catch", "title")


def parse(path: Path) -> list[dict]:
    rows, errors = [], []
    for n, line in enumerate(path.read_text().splitlines(), 1):
        if not line.strip():
            continue
        try:
            row = json.loads(line)
        except json.JSONDecodeError as e:
            errors.append(f"{path}:{n}: invalid JSON ({e.msg})")
            continue
        missing = [k for k in REQUIRED if k not in row]
        bad = [
            f"{k}={row.get(k)!r}"
            for k, allowed in (("p", PRIORITIES), ("class", CLASSES), ("caught_by", CAUGHT_BY),
                               ("should_catch", SHOULD_CATCH))
            if k in row and row[k] not in allowed
        ]
        if missing or bad:
            errors.append(f"{path}:{n}: missing {missing} invalid {bad}")
        else:
            rows.append(row)
    if errors:
        sys.exit("\n".join(errors))
    return rows


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--ledger", type=Path, default=DEFAULT_LEDGER)
    ap.add_argument("--min", type=int, default=2)
    args = ap.parse_args()
    rows = parse(args.ledger)

    convoys = sorted({r["convoy"] for r in rows})
    print(f"{len(rows)} findings across {len(convoys)} convoys: {', '.join(convoys)}\n")
    pairs = Counter((r["class"], r["should_catch"]) for r in rows)
    print(f"{'class':<12} {'should_catch':<17} count")
    for (cls, layer), count in sorted(pairs.items(), key=lambda kv: (-kv[1], kv[0])):
        print(f"{cls:<12} {layer:<17} {count}")

    promote = [(k, c) for k, c in pairs.items() if k[1] != "human" and c >= args.min]
    print("\nPromotion candidates (encode in that layer, then stop checking by hand):")
    for (cls, layer), count in sorted(promote, key=lambda kv: -kv[1]):
        ids = ", ".join(f"{r['convoy']}/{r['id']}" for r in rows
                        if (r["class"], r["should_catch"]) == (cls, layer))
        print(f"- {cls} -> {layer} ({count}): {ids}")
    if not promote:
        print("- (none yet)")


if __name__ == "__main__":
    main()
