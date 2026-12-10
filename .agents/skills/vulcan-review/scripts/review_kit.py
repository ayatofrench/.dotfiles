#!/usr/bin/env python3
"""Export a materialized convoy into review slices that read-only subagents can consume.

Usage:
  review_kit.py <manifest.json> [--max-lines N]

Needs `workspace.json` from vulcan_workspace.py next to the manifest. Writes `<review dir>/kit/`:
  diffs/pr-<n>.diff     each story's own diff (git format)
  diffs/<slice-id>.diff the diff one subagent reviews
  threads/pr-<n>.md     review threads per PR, unresolved first
  slices.json           the fan-out plan: story and lens slices with line counts

Story slices cover each story's diff. Lens slices cover the whole convoy diff filtered to the files
that lens cares about. Any slice over --max-lines changed lines is packed into chunks of whole
files, kept in path order so neighbours stay together. Read-only: runs `jj diff` only.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
from pathlib import Path

TESTS = re.compile(r"(^|/)(tests?|__tests__)/|(^|/)conftest\.py$|\.(test|spec)\.tsx?$")
CODE = re.compile(r"\.(py|tsx?|sql)$")
LENSES = {
    "contracts-wiring": ("Cross-service contracts (field names, casing, enums, error shapes) and wiring: every new route, service, model, component has a caller.",
                         lambda p: (CODE.search(p) and not TESTS.search(p)) or "contract" in p),
    "security-audit": ("GUIDELINES.md security and compliance: authn/authz, audit actor attribution, PHI/PII in logs, responses, fixtures, secrets.",
                       lambda p: (CODE.search(p) and not TESTS.search(p)) or p.startswith((".pipelines/", "infra/", ".github/")) or ".env" in p),
    "data-concurrency": ("Migrations (linear chain, batched backfills, ORM drift), transactions, row locks, races, idempotency.",
                         lambda p: p.endswith((".py", ".sql")) and not TESTS.search(p)),
    "test-integrity": ("Tests that cannot fail, mocks or SQLite standing in for Postgres, shared fakes not updated for new fields, AC with no test.",
                       lambda p: bool(TESTS.search(p))),
}
HEADER = re.compile(r"^diff --git a/(\S+) b/(\S+)$", re.M)


def service(path: str) -> str:
    parts = path.split("/")
    if len(parts) == 1:
        return "root"
    return "/".join(parts[:2]) if parts[0] in {"packages", "tools"} else parts[0]


def jj_diff(ws: str, frm: str, to: str) -> str:
    return subprocess.run(["jj", "-R", ws, "diff", "--git", "--from", frm, "--to", to],
                          check=True, capture_output=True, text=True).stdout


def split_files(diff: str) -> list[tuple[str, str]]:
    starts = [m.start() for m in HEADER.finditer(diff)] + [len(diff)]
    return [(HEADER.match(diff, s).group(2), diff[s:e]) for s, e in zip(starts, starts[1:])]


def changed(chunk: str) -> int:
    return sum(1 for l in chunk.splitlines()
               if l[:1] in "+-" and not l.startswith(("+++", "---")))


def pack(files: list[tuple[str, str]], budget: int) -> list[list[tuple[str, str]]]:
    chunks: list[list[tuple[str, str]]] = [[]]
    size = 0
    for path, chunk in sorted(files):
        n = changed(chunk)
        if chunks[-1] and size + n > budget:
            chunks.append([])
            size = 0
        chunks[-1].append((path, chunk))
        size += n
    return [c for c in chunks if c]


def emit(kit: Path, base_id: str, files: list[tuple[str, str]], budget: int, meta: dict) -> list[dict]:
    chunks = pack(files, budget)
    out = []
    for i, chunk in enumerate(chunks, 1):
        sid = base_id if len(chunks) == 1 else f"{base_id}-{i}of{len(chunks)}"
        path = kit / "diffs" / f"{sid}.diff"
        path.write_text("".join(c for _, c in chunk))
        out.append({**meta, "id": sid, "diff": str(path), "files": len(chunk),
                    "services": sorted({service(p) for p, _ in chunk}), "lines": sum(changed(c) for _, c in chunk)})
    return out


def threads_md(path: Path) -> str:
    if not path.exists():
        return "_No thread data in intake._\n"
    threads = sorted(json.loads(path.read_text()), key=lambda t: t["isResolved"])
    lines = []
    for t in threads:
        nodes = t["comments"]["nodes"]
        if not nodes:
            continue
        head = nodes[0]
        state = "resolved" if t["isResolved"] else "OPEN"
        lines.append(f"### [{state}] {t['path']}:{t.get('line') or '?'} by {head['author']['login'] if head.get('author') else '?'}\n"
                     f"{head['url']}\n\n{head['body'][:1500]}\n")
        for reply in nodes[1:]:
            who = reply["author"]["login"] if reply.get("author") else "?"
            lines.append(f"> reply by {who}: {reply['body'][:400]}\n")
    return "\n".join(lines) or "_No review threads._\n"


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("manifest", type=Path)
    ap.add_argument("--max-lines", type=int, default=3000)
    args = ap.parse_args()
    intake = args.manifest.parent
    ws = json.loads((intake / "workspace.json").read_text())
    kit = intake.parent / "kit"
    for sub in ("diffs", "threads"):
        (kit / sub).mkdir(parents=True, exist_ok=True)

    slices = []
    for m in ws["members"]:
        if m["commit"] == m["diffFrom"]:
            continue
        diff = jj_diff(ws["workspace"], m["diffFrom"], m["commit"])
        (kit / "diffs" / f"pr-{m['number']}.diff").write_text(diff)
        (kit / "threads" / f"pr-{m['number']}.md").write_text(threads_md(intake / f"pr-{m['number']}" / "threads.json"))
        meta = {"kind": "story", "pr": m["number"], "story": m["story"], "from": m["diffFrom"], "to": m["commit"],
                "storyDiff": str(kit / "diffs" / f"pr-{m['number']}.diff"),
                "threads": str(kit / "threads" / f"pr-{m['number']}.md")}
        slices += emit(kit, f"story-{m['number']}", split_files(diff), args.max_lines, meta)

    whole_from, whole_to = ws["members"][0]["diffFrom"], ws["top"]["commit"]
    whole = split_files(jj_diff(ws["workspace"], whole_from, whole_to))
    total = sum(changed(c) for _, c in whole)
    services = sorted({service(p) for p, _ in whole})
    for lens, (focus, wanted) in LENSES.items():
        files = [(p, c) for p, c in whole if wanted(p)]
        if files:
            slices += emit(kit, f"lens-{lens}", files, args.max_lines,
                           {"kind": "lens", "lens": lens, "focus": focus, "from": whole_from, "to": whole_to})

    plan = {"label": ws["label"], "workspace": ws["workspace"], "top": ws["top"], "testMerged": ws["testMerged"],
            "wholeFrom": whole_from, "maxLines": args.max_lines, "slices": slices}
    (kit / "slices.json").write_text(json.dumps(plan, indent=2))
    print(f"| slice | kind | services | lines |\n|---|---|---|---|")
    for s in slices:
        print(f"| {s['id']} | {s['kind']} | {', '.join(s['services'])} | {s['lines']} |")
    print(f"\n{len(slices)} slices ({total} changed lines across {len(services)} services). Plan: {kit / 'slices.json'}")


if __name__ == "__main__":
    main()
