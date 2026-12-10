# Review packet

Fill [the HTML shell](../assets/review-packet.html) with real content; never share the unfilled
template. Escape all untrusted text (PR bodies, comments, logs). Local relative media only; no
scripts or remote embeds (diagrams as inline SVG or pre-rendered images). Blockers and evidence
come before details; metadata goes last. Write to `~/work/catalyst-workspaces/reviews/<label>/packet.html`
and open it.

## 1. Decision (top, above the fold)

- **Convoy verdict:** PASS / FAIL / BLOCKED — and the reviewed scope (convoy / `--single` PR)
- **Per-story verdicts:** one line each, bottom→top
- **Top blockers:** up to three, each with owning story
- **Requested decision / next action** for the lead dev, always including the routes to approve:
  which findings go to Vulcan, and which need an intervention and why
- **Candidate:** integrated top commit (+ `test` commit merged in), local fix commits if any
- **Remote state:** unchanged / local fixes unpublished; GitHub CI current / stale / never ran

## 2. Strategy and evidence

Strategy, browser requirement, runtime source binding, then the evidence ledger with real artifacts.

## 3. Convoy map and coverage

Table from `convoy.md`, plus whole-convoy checks (applies to `test`, end-to-end scenario, wiring,
contracts, migrations, tests at top, CI coverage) with results.

## 4. Findings and comment rec matrix

| ID | P | Story | Location | Finding | Evidence | Caught by → should catch | Route | Status |
|---|---|---|---|---|---|---|---|---|

| Comment | Source (human name / Copilot / Vulcan) | Valid? | Recommendation | Story |
|---|---|---|---|---|

Status: Open / Fixed locally + verified / Deferred (owner + user decision). Coverage gaps listed
separately from defects.

## 5. Local fixes and verification log

| Finding | Change | Files | Commit | Regression evidence |
|---|---|---|---|---|

| Check | Command + dir | Revision | Result | Key output |
|---|---|---|---|---|

## 6. Follow-ups

Ledger promotion candidates, merge order (bottom-up), who fixes what, publication of local fixes, delivery-PR CI, re-review
triggers, cleanup (`jj workspace forget vr-<label>`). Name an owner for each.

## 7. Metadata

UTC timestamps, intake path, tool versions, duration. No credentials or tokens.

## Human reviewer callouts (non-blocking)

Last section. Only applicable items, these exact labels (shared with `/post-review`), with files:

- **DB migration:**
- **New dependency:**
- **Dependency/lockfile change:**
- **Auth/permission behavior:**
- **Config defaults:**
- **Backwards-incompatible public schema/API/contract:**
- **Irreversible/destructive operation:**
- **Feature flags added/removed:** (call out reuse of dormant flags)
- **Deploy ordering:** / **Prod rollout:**

If none apply: `- (none)`. Callouts are informational; an independent defect in the same area still
goes in Findings.
