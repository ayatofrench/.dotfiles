#!/usr/bin/env python3
"""Materialize a Vulcan PR/convoy (from vulcan_intake.py's manifest) in one isolated jj workspace.

Usage:
  vulcan_workspace.py <manifest.json> [--no-test-merge] [--dir DIR] [--dry-run]

- Fetches every member head (quoting `vulcan/AB#N` correctly for jj) and verifies pinned SHAs.
- Creates ONE workspace at the top of the convoy (all stories together). By default the working
  copy is a merge of that top with current `test`, which is what delivery will produce — conflicts
  show up immediately. `--no-test-merge` uses the convoy top alone.
- Never touches the default workspace, never moves bookmarks, never pushes.
- Writes `workspace.json` + per-story diff commands next to the manifest's review dir.

All revsets use commit SHAs, so no hand-typed `"vulcan/AB#N"@origin` quoting is needed later.
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path

REPO_DIR = Path.home() / "work" / "catalyst"
WORKSPACES = Path.home() / "work" / "catalyst-workspaces"


def run(cmd: list[str], dry: bool = False, check: bool = True) -> str:
    print("$ " + " ".join(cmd))
    if dry:
        return ""
    proc = subprocess.run(cmd, capture_output=True, text=True)
    if check and proc.returncode != 0:
        sys.exit(f"FAILED ({proc.returncode}): {proc.stderr.strip()}")
    return proc.stdout.strip()


def jj_pattern(ref: str) -> str:
    # jj parses -b values as string patterns; `#` is a revset token, so quote it exactly.
    return f'exact:"{ref}"'


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("manifest", type=Path)
    parser.add_argument("--no-test-merge", action="store_true", help="do not merge current test into the candidate")
    parser.add_argument("--dir", type=Path, help="workspace dir (default ~/work/catalyst-workspaces/vr-<label>)")
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()

    manifest = json.loads(args.manifest.read_text())
    label = manifest["label"]
    members = manifest["members"]
    ws_dir = args.dir or WORKSPACES / f"vr-{label}"
    ws_name = f"vr-{label}"
    if ws_dir.exists():
        sys.exit(f"{ws_dir} already exists — reuse it (jj -R {ws_dir} ...) or pass --dir. Never delete a dirty workspace.")

    refs = sorted({m["head"] for m in members} | {m["base"] for m in members if m["base"].startswith("vulcan/")})
    fetch = ["jj", "-R", str(REPO_DIR), "git", "fetch", "--remote", "origin", "-b", jj_pattern("test")]
    for ref in refs:
        fetch += ["-b", jj_pattern(ref)]
    run(fetch, args.dry_run)

    # Pin each member: merged stories contribute their accepted merge commit, open ones their head.
    rows, prev_commit = [], None
    for m in members:
        commit = m["mergeCommit"] if m["state"] == "MERGED" and m["mergeCommit"] else m["headOid"]
        found = run(["jj", "-R", str(REPO_DIR), "log", "-r", commit, "--no-graph", "-T", "commit_id"], args.dry_run, check=False)
        if not args.dry_run and found != commit:
            sys.exit(f"#{m['number']}: pinned commit {commit} not found locally after fetch — re-run intake (head moved?)")
        base = m["baseOid"] if m["state"] != "MERGED" or prev_commit is None else prev_commit
        rows.append({"number": m["number"], "story": m["orchestration"].get("workItemId"), "state": m["state"],
                     "commit": commit, "diffFrom": base})
        prev_commit = commit

    open_stories = [m for m in members if m["state"] == "OPEN" and not m["head"].startswith("vulcan/integration/")]
    delivery = [m for m in members if m["head"].startswith("vulcan/integration/") and m["state"] == "OPEN"]
    top = (open_stories[-1] if open_stories else delivery[-1] if delivery else members[-1])
    top_commit = top["headOid"] if top["state"] != "MERGED" else (top["mergeCommit"] or top["headOid"])

    parents = [top_commit]
    test_sha = None
    if not args.no_test_merge:
        test_sha = run(["gh", "api", "repos/AMNEngineering/catalyst/branches/test", "--jq", ".commit.sha"], args.dry_run)
        parents.append(test_sha or "<test-sha>")

    add = ["jj", "-R", str(REPO_DIR), "workspace", "add", str(ws_dir), "--name", ws_name]
    for parent in parents:
        add += ["-r", parent]
    run(add, args.dry_run)
    if test_sha:
        run(["jj", "-R", str(REPO_DIR), "describe", "-r", f"{ws_name}@", "-m", f"vulcan-review {label}: convoy top + test"], args.dry_run)

    conflicts = "" if args.dry_run else run(["jj", "-R", str(ws_dir), "resolve", "--list"], check=False)
    info = {"label": label, "workspace": str(ws_dir), "name": ws_name, "top": {"pr": top["number"], "commit": top_commit},
            "testMerged": test_sha, "conflicts": conflicts.splitlines(), "members": rows}
    out = args.manifest.parent / "workspace.json"
    if not args.dry_run:
        out.write_text(json.dumps(info, indent=2))

    print(f"\nWorkspace: {ws_dir}  (top #{top['number']} {top_commit[:12]}"
          f"{' + test ' + test_sha[:12] if test_sha else ''})")
    if conflicts:
        print("CONFLICTS merging with test (finding: convoy does not apply cleanly to current test):\n" + conflicts)
    print("\nPer-story diffs (review each story's own changes; findings belong to the introducing story):")
    for r in rows:
        print(f"  #{r['number']} AB#{r['story']}: jj -R {ws_dir} diff --from {r['diffFrom'][:12]} --to {r['commit'][:12]} --stat")
    print(f"  Whole convoy:   jj -R {ws_dir} diff --from {rows[0]['diffFrom'][:12]} --to {top_commit[:12]} --stat")
    print(f"\nRun a story at its own revision: jj -R {ws_dir} new <commit>   (return: `jj -R {ws_dir} new {' '.join(x[:12] for x in parents)}`)")
    print(f"Cleanup later (confirm first): jj -R {REPO_DIR} workspace forget {ws_name} && rm -rf {ws_dir}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
