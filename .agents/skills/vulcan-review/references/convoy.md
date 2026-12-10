# Convoy review

## Shape

- Integration branch `vulcan/integration/AB#<root>`; delivery PR integration → `test`, titled
  "Deliver WK nn-26 · Convoy CV-…".
- Story PRs `vulcan/AB#<story>` form a linear chain: the bottom targets the integration branch,
  each later story targets its predecessor. As stories merge, successors are retargeted to the
  integration branch.
- Each PR body carries `<!-- vulcan:orchestration:v1 {kind, rootId, checkpointId, workItemId, …} -->`.
  `vulcan_intake.py` uses it to find members; a branch name or board state alone is not authority.
- Vulcan closes and reopens PRs for the same head — the latest non-closed PR wins.
- Vulcan's own reviewers don't load `CLAUDE.md` / `.claude/rules/`, so convention drift is expected.

## Review map (packet section 3)

| Order | PR | Story | Role / base | Pinned commit | AC covered | Story verdict |
|---|---|---|---|---|---|---|

Merged members contribute their accepted merge commit; open members their current published head —
never another workspace's unpublished fixes.

## Whole-convoy checks (run at the integrated top)

1. **Applies to current `test`** — the workspace merges `test` in; conflicts are a finding against
   the delivery, attributed to the story that touched the conflicting file.
2. **End-to-end scenario** — exercise the convoy's root AC as a user/API flow across all stories.
3. **Wiring** — every new service/model/endpoint/component has a caller in the candidate. A story
   whose feature only becomes reachable through a later story is scope bleed: note which story owns
   the wiring, and whether merging the stories out of order would ship dead or broken code.
4. **Contracts both ends** — field names/casing, enums/status values, error shapes agree between
   synapse ↔ greenlight-api ↔ greenlight (and amanda where touched).
5. **Migrations** — one linear chain (`python scripts/check_alembic_chains.py`), no revision-number
   collisions with other open convoys (intake reports these), large-table rewrites are batched.
6. **Tests at the top** — stories commonly pass alone and break when stacked (shared fakes missing
   new fields, fixtures, serialization round-trips). The full touched-service suite runs at the top.
7. **CI coverage** — `ci.yml` runs on PRs into `vulcan/**`, but only for convoys whose branches
   contain that trigger. Intake reports `CI` per member; a member without a run on its current head
   has only local evidence. No story run covers the whole stack merged with `test`.

## Per-story pass

For each story's own diff (`jj diff --from <prev> --to <story>`): AC → evidence, findings with
file:line at that story's revision, scope pollution (unrelated files, CI/lockfile edits, version
downgrades). Attribute a cross-story defect once, to its introducing story, listing affected
consumers.

## Delivery readiness and merge guidance (packet section 6)

- Merge bottom-up onto the integration branch, one at a time, retargeting the next story after each.
  Out-of-order merges leave delivery waiting indefinitely (`docs/convoy-constraints-verified.md`).
- Delivery is ready when every story is merged or explicitly removed, the delivery PR's head matches
  the reviewed top, and its GitHub `CI` run is green on that head.
- Never recommend bypassing repository rules or the merge queue.

## Changed membership

- Closed-unmerged story → confirm removal in ADO; its code may still be in later stories.
- Any head/base move after intake makes affected evidence stale: re-run intake + affected checks,
  or label the evidence historical and mark the current verdict BLOCKED.
- A `--single` review approves only that PR; siblings are context only.
