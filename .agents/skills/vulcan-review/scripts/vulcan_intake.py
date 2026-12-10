#!/usr/bin/env python3
"""Read-only intake for a Vulcan PR or convoy.

Usage:
  vulcan_intake.py <PR number | AB#root | root id> [--out DIR] [--single]

Resolves the convoy (via the `vulcan:orchestration:v1` PR-body block), orders
members bottom-to-top, and saves per-PR metadata, review bodies, issue
comments, inline comments, review threads (with resolved state), checks, and
changed files. Writes `manifest.json` and `summary.md` into the output dir.

Only issues read-only `gh` calls. Never mutates GitHub, ADO, or the repo.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path

REPO = "AMNEngineering/catalyst"
OWNER, NAME = REPO.split("/")
DEFAULT_ROOT = Path.home() / "work" / "catalyst-workspaces" / "reviews"
ORCH_RE = re.compile(r"<!--\s*vulcan:orchestration:v1\s*(\{.*?\})\s*-->", re.S)
WARN_RE = re.compile(r"\*\*Review warning:\*\*[^\n]*")
GH_DIFF_LINE_LIMIT = 20_000
PR_FIELDS = (
    "number,url,title,body,state,isDraft,mergedAt,mergeCommit,baseRefName,baseRefOid,"
    "headRefName,headRefOid,additions,deletions,changedFiles,files,reviewDecision,"
    "statusCheckRollup,author"
)
THREADS_QUERY = """
query($owner:String!,$name:String!,$number:Int!,$cursor:String){
  repository(owner:$owner,name:$name){
    pullRequest(number:$number){
      reviewThreads(first:100,after:$cursor){
        pageInfo{hasNextPage endCursor}
        nodes{isResolved isOutdated path line
          comments(first:1){nodes{author{login} body url}}}
      }
    }
  }
}"""


def gh(*args: str) -> str:
    proc = subprocess.run(["gh", *args], capture_output=True, text=True)
    if proc.returncode != 0:
        raise RuntimeError(f"gh {' '.join(args)}: {proc.stderr.strip()}")
    return proc.stdout


def gh_json(*args: str):
    return json.loads(gh(*args) or "null")


def gh_paginated(path: str) -> list:
    # --slurp wraps each page in an outer array; flatten it.
    pages = gh_json("api", "--paginate", "--slurp", path)
    return [item for page in pages for item in page]


def orchestration(body: str | None) -> dict:
    match = ORCH_RE.search(body or "")
    if not match:
        return {}
    try:
        return json.loads(match.group(1))
    except json.JSONDecodeError:
        return {}


def review_threads(number: int) -> list:
    threads, cursor = [], None
    while True:
        args = ["api", "graphql", "-f", f"query={THREADS_QUERY}", "-F", f"owner={OWNER}",
                "-F", f"name={NAME}", "-F", f"number={number}"]
        if cursor:
            args += ["-F", f"cursor={cursor}"]
        data = gh_json(*args)["data"]["repository"]["pullRequest"]["reviewThreads"]
        threads += data["nodes"]
        if not data["pageInfo"]["hasNextPage"]:
            return threads
        cursor = data["pageInfo"]["endCursor"]


def check_summary(rollup: list | None) -> dict:
    counts: dict[str, int] = {}
    failing = []
    for check in rollup or []:
        state = (check.get("conclusion") or check.get("state") or check.get("status") or "UNKNOWN").upper()
        counts[state] = counts.get(state, 0) + 1
        if state in {"FAILURE", "ERROR", "TIMED_OUT", "CANCELLED", "ACTION_REQUIRED"}:
            failing.append(check.get("name") or check.get("context"))
    # ci.yml (workflow "CI") triggers on PRs into vulcan/**, but convoys branched before that trigger
    # landed get only ADO image builds + Snyk. Absence on the current head is a verification gap.
    ci_ran = any(c.get("workflowName") == "CI" for c in rollup or [])
    return {"counts": counts, "failing": failing, "ci_workflow_ran": ci_ran}


def list_vulcan_prs(state: str = "all", fields: str = "number,headRefName,baseRefName,state,body,mergedAt",
                    limit: int = 150) -> list:
    # Keep the field set small: requesting files/bodies for hundreds of PRs makes GraphQL 504.
    return gh_json("pr", "list", "--repo", REPO, "--state", state, "--limit", str(limit),
                   "--search", "head:vulcan/", "--json", fields)


def resolve_members(target: str, single: bool) -> tuple[int | None, list[int], list[str]]:
    """Return (root_id, ordered member PR numbers bottom→top, notes)."""
    notes: list[str] = []
    root_id: int | None = None
    target = target.strip()
    if re.fullmatch(r"(?i)ab#?\d+", target) or (target.isdigit() and len(target) >= 6):
        root_id = int(re.sub(r"\D", "", target))
    else:
        pr = gh_json("pr", "view", target, "--repo", REPO, "--json", "number,body,headRefName")
        meta = orchestration(pr["body"])
        if single:
            return meta.get("rootId"), [pr["number"]], notes
        root_id = meta.get("rootId")
        if root_id is None:
            match = re.fullmatch(r"vulcan/integration/AB#(\d+)", pr["headRefName"])
            root_id = int(match.group(1)) if match else None
        if root_id is None:
            notes.append("No orchestration rootId found; reviewing as a standalone PR.")
            return None, [pr["number"]], notes

    prs = list_vulcan_prs()
    integration = f"vulcan/integration/AB#{root_id}"
    in_convoy = [p for p in prs if orchestration(p["body"]).get("rootId") == root_id
                 or p["headRefName"] == integration]
    # Vulcan closes and reopens PRs for the same head; drop closed-unmerged duplicates.
    by_head: dict[str, dict] = {}
    for p in sorted(in_convoy, key=lambda p: p["number"]):
        prev = by_head.get(p["headRefName"])
        if prev and prev["state"] in {"OPEN", "MERGED"} and p["state"] == "CLOSED":
            continue
        if prev:
            notes.append(f"Duplicate PRs for {p['headRefName']}: #{prev['number']} superseded by #{p['number']}")
        by_head[p["headRefName"]] = p
    members = list(by_head.values())

    delivery = [p for p in members if p["headRefName"] == integration]
    stories = [p for p in members if p["headRefName"] != integration]
    merged = sorted((p for p in stories if p["state"] == "MERGED"), key=lambda p: p["mergedAt"] or "")
    open_ = {p["baseRefName"]: p for p in stories if p["state"] == "OPEN"}
    chain, base = [], integration
    while base in open_:
        nxt = open_.pop(base)
        chain.append(nxt)
        base = nxt["headRefName"]
    for orphan in open_.values():
        notes.append(f"#{orphan['number']} ({orphan['headRefName']}) base {orphan['baseRefName']} "
                     "is not in the linear chain — reconcile before a convoy verdict.")
    closed = [p for p in stories if p["state"] == "CLOSED"]
    for p in closed:
        notes.append(f"#{p['number']} ({p['headRefName']}) is closed unmerged — confirm the story was removed.")
    ordered = [p["number"] for p in merged + chain + list(open_.values()) + delivery]
    return root_id, ordered, notes


def migration_files(files: list | None) -> list[str]:
    return [f["path"] for f in files or [] if "/alembic/versions/" in f["path"]]


def migration_collisions(prs: list) -> list[str]:
    """Flag a leading revision number added by PRs from more than one convoy/standalone PR."""
    seen: dict[str, dict[str, set[str]]] = {}
    for p in prs:
        if p["state"] == "CLOSED":
            continue
        root = orchestration(p.get("body")).get("rootId")
        match = re.fullmatch(r"vulcan/integration/AB#(\d+)", p.get("headRefName", ""))
        group = str(root or (match and match.group(1)) or f"pr{p['number']}")
        for path in migration_files(p.get("files")):
            rev = re.match(r"(\d+)_", Path(path).name)
            if rev:
                key = f"{path.split('/alembic/')[0]}:{rev.group(1)}"
                seen.setdefault(key, {}).setdefault(group, set()).add(f"#{p['number']}")
    return [f"{key} used by " + "; ".join(f"{g}: {', '.join(sorted(n))}" for g, n in sorted(groups.items()))
            for key, groups in sorted(seen.items()) if len(groups) > 1]


def collect(number: int, out: Path) -> dict:
    pr_dir = out / f"pr-{number}"
    pr_dir.mkdir(parents=True, exist_ok=True)
    pr = gh_json("pr", "view", str(number), "--repo", REPO, "--json", PR_FIELDS)
    reviews = gh_paginated(f"repos/{REPO}/pulls/{number}/reviews")
    issue_comments = gh_paginated(f"repos/{REPO}/issues/{number}/comments")
    inline = gh_paginated(f"repos/{REPO}/pulls/{number}/comments")
    threads = review_threads(number)
    for name, data in [("pr", pr), ("reviews", reviews), ("issue-comments", issue_comments),
                       ("inline-comments", inline), ("threads", threads)]:
        (pr_dir / f"{name}.json").write_text(json.dumps(data, indent=2))

    big = (pr["additions"] + pr["deletions"]) > GH_DIFF_LINE_LIMIT
    if not big:
        try:
            (pr_dir / "pr.diff").write_text(gh("pr", "diff", str(number), "--repo", REPO))
        except RuntimeError:
            big = True
    # Re-read the head: intake can race with a Vulcan force-push.
    head_after = gh_json("pr", "view", str(number), "--repo", REPO, "--json", "headRefOid")["headRefOid"]

    def who(item: dict) -> str:
        return (item.get("user") or item.get("author") or {}).get("login", "?")

    return {
        "number": number,
        "url": pr["url"],
        "title": pr["title"],
        "state": pr["state"],
        "isDraft": pr["isDraft"],
        "base": pr["baseRefName"],
        "baseOid": pr["baseRefOid"],
        "head": pr["headRefName"],
        "headOid": pr["headRefOid"],
        "headMovedDuringIntake": head_after != pr["headRefOid"],
        "mergeCommit": (pr.get("mergeCommit") or {}).get("oid"),
        "orchestration": orchestration(pr["body"]),
        "abLinks": sorted(set(re.findall(r"AB#(\d+)", pr["title"] + (pr["body"] or "")))),
        "bodyWarnings": WARN_RE.findall(pr["body"] or ""),
        "size": {"additions": pr["additions"], "deletions": pr["deletions"], "files": pr["changedFiles"],
                 "diffTooLargeForGh": big},
        "migrations": migration_files(pr.get("files")),
        "checks": check_summary(pr.get("statusCheckRollup")),
        "reviewDecision": pr.get("reviewDecision"),
        "reviews": [{"author": who(r), "state": r["state"], "hasBody": bool(r.get("body"))} for r in reviews],
        "issueCommentAuthors": sorted({who(c) for c in issue_comments}),
        "unresolvedThreads": sum(1 for t in threads if not t["isResolved"]),
        "totalThreads": len(threads),
        "inlineComments": len(inline),
    }


def render_summary(manifest: dict) -> str:
    lines = [f"# Vulcan intake — {manifest['label']}", "",
             f"Collected {manifest['collectedAt']} · root {manifest['rootId']} · {len(manifest['members'])} PR(s)", ""]
    if manifest["notes"]:
        lines += ["## Reconcile first", *[f"- {n}" for n in manifest["notes"]], ""]
    lines += ["## Members (bottom → top)", "",
              "| # | PR | Story | State | Base → Head | Head SHA | +/- | Checks | GH CI ran | Threads open | Warnings |",
              "|---|---|---|---|---|---|---|---|---|---|---|"]
    for i, m in enumerate(manifest["members"], 1):
        orch = m["orchestration"]
        story = orch.get("workItemId") or ",".join(m["abLinks"]) or "?"
        checks = ", ".join(f"{k}:{v}" for k, v in m["checks"]["counts"].items()) or "none"
        flags = []
        if m["bodyWarnings"]:
            flags.append("body review warning")
        if m["isDraft"]:
            flags.append("draft")
        if m["headMovedDuringIntake"]:
            flags.append("HEAD MOVED — re-run intake")
        if m["size"]["diffTooLargeForGh"]:
            flags.append("diff > gh limit — diff locally")
        if m["migrations"]:
            flags.append(f"{len(m['migrations'])} migration(s)")
        lines.append(
            f"| {i} | #{m['number']} | AB#{story} ({orch.get('kind', 'n/a')}) | {m['state']} | "
            f"`{m['base']}` → `{m['head']}` | `{m['headOid'][:10]}` | "
            f"+{m['size']['additions']}/-{m['size']['deletions']} ({m['size']['files']}f) | {checks} | "
            f"{'yes' if m['checks']['ci_workflow_ran'] else '**NO**'} | "
            f"{m['unresolvedThreads']}/{m['totalThreads']} | {'; '.join(flags) or '—'} |")
    if manifest["migrationCollisions"]:
        lines += ["", "## Alembic revision-number collisions across convoys (open vulcan/* PRs)",
                  *[f"- {c}" for c in manifest["migrationCollisions"]]]
    failing = [(m["number"], m["checks"]["failing"]) for m in manifest["members"] if m["checks"]["failing"]]
    if failing:
        lines += ["", "## Failing checks", *[f"- #{n}: {', '.join(f)}" for n, f in failing]]
    lines += ["", "Raw data per PR: `pr-<n>/{pr,reviews,issue-comments,inline-comments,threads}.json`."]
    return "\n".join(lines) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("target", help="PR number, or AB#<root>/<root id> for a whole convoy")
    parser.add_argument("--out", type=Path, help=f"output dir (default {DEFAULT_ROOT}/<label>/intake)")
    parser.add_argument("--single", action="store_true", help="only this PR, do not expand to the convoy")
    args = parser.parse_args()

    root_id, numbers, notes = resolve_members(args.target, args.single)
    label = f"convoy-{root_id}" if root_id and not args.single else f"pr-{numbers[0]}"
    out = args.out or DEFAULT_ROOT / label / "intake"
    out.mkdir(parents=True, exist_ok=True)

    members = [collect(n, out) for n in numbers]
    # Compare against every open vulcan/* PR plus this convoy's merged members.
    open_prs = list_vulcan_prs("open", "number,state,headRefName,body,files", 60)
    open_numbers = {p["number"] for p in open_prs}
    pool = open_prs + [{"number": m["number"], "state": m["state"], "headRefName": m["head"],
                        "body": f"<!-- vulcan:orchestration:v1 {json.dumps(m['orchestration'])} -->",
                        "files": [{"path": f} for f in m["migrations"]]}
                       for m in members if m["number"] not in open_numbers]
    reviewed = {f"#{m['number']}" for m in members}
    collisions = [c for c in migration_collisions(pool) if any(re.search(rf"{n}\b", c) for n in reviewed)]
    manifest = {
        "label": label,
        "repo": REPO,
        "rootId": root_id,
        "collectedAt": datetime.now(timezone.utc).isoformat(timespec="seconds"),
        "notes": notes,
        "members": members,
        "migrationCollisions": collisions,
    }
    (out / "manifest.json").write_text(json.dumps(manifest, indent=2))
    summary = render_summary(manifest)
    (out / "summary.md").write_text(summary)
    print(summary)
    print(f"Wrote {out}/manifest.json")
    return 0


if __name__ == "__main__":
    sys.exit(main())
