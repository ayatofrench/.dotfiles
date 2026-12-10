#!/usr/bin/env python3
"""Report Copilot review coverage for a convoy and request missing reviews bottom-to-top.

Usage:
  copilot_review.py <manifest.json> [--request] [--stale]

Reads member order from the intake manifest and live review state from GitHub. For each open
story PR, status is one of:
  current   Copilot reviewed the current head
  stale     Copilot reviewed an older head only
  pending   a Copilot review is already requested
  none      Copilot never reviewed this PR

Without --request this only reports. With --request it runs `gh pr edit <n> --add-reviewer
@copilot` for every `none` PR, bottom to top; --stale also re-requests `stale` PRs.
"""

from __future__ import annotations

import argparse
import json
import subprocess
from pathlib import Path

COPILOT_LOGINS = {"copilot-pull-request-reviewer[bot]", "copilot-pull-request-reviewer", "Copilot"}


def gh(*args: str) -> str:
    return subprocess.run(["gh", *args], check=True, capture_output=True, text=True).stdout


def status(repo: str, number: int) -> tuple[str, str]:
    pr = json.loads(gh("pr", "view", str(number), "-R", repo, "--json", "headRefOid,reviewRequests"))
    if any((r.get("login") or r.get("name") or "") in COPILOT_LOGINS for r in pr["reviewRequests"]):
        return "pending", pr["headRefOid"]
    reviews = json.loads(gh("api", "--paginate", "--slurp", f"repos/{repo}/pulls/{number}/reviews"))
    commits = {r["commit_id"] for page in reviews for r in page if r["user"]["login"] in COPILOT_LOGINS}
    if pr["headRefOid"] in commits:
        return "current", pr["headRefOid"]
    return ("stale" if commits else "none"), pr["headRefOid"]


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("manifest", type=Path)
    ap.add_argument("--request", action="store_true")
    ap.add_argument("--stale", action="store_true")
    args = ap.parse_args()
    manifest = json.loads(args.manifest.read_text())
    repo = manifest["repo"]

    wanted = {"none", "stale"} if args.stale else {"none"}
    print(f"| # | PR | Head | Copilot | Action |\n|---|---|---|---|---|")
    for i, m in enumerate(manifest["members"], 1):
        kind = (m.get("orchestration") or {}).get("kind")
        if kind == "root-delivery":
            continue
        if m["state"] != "OPEN":
            print(f"| {i} | #{m['number']} | `{m['headOid'][:10]}` | — | skip ({m['state'].lower()}) |")
            continue
        state, head = status(repo, m["number"])
        action = "—"
        if state in wanted:
            action = "requested" if args.request else "would request"
            if args.request:
                gh("pr", "edit", str(m["number"]), "-R", repo, "--add-reviewer", "@copilot")
        print(f"| {i} | #{m['number']} | `{head[:10]}` | {state} | {action} |")


if __name__ == "__main__":
    main()
