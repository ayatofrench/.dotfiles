# Fan-out

The main agent is the coordinator. It holds the intake summary, `kit/slices.json`, `kit/context.md`,
and the JSON each subagent returns. It never reads a raw diff beyond the lines a finding cites. The
review work happens in subagents.

## Roster

Spawn each role with the Pi `subagent` CLI (see the `subagent` skill). Role definitions are in
`references/agents/`. Pass the definition as the first `--file`, then the brief as `--prompt`.

| Role | Definition | Tools (`--tools`) | Count | Writes |
|---|---|---|---|---|
| Story reviewer | `agents/vulcan-reviewer.md` | `read,bash,grep,find,ls` | one per story slice | nothing |
| Lens reviewer | `agents/vulcan-reviewer.md` | `read,bash,grep,find,ls` | one per lens slice | nothing |
| Refuter | `agents/vulcan-reviewer.md` | `read,bash,grep,find,ls` | one per P0–P2 finding | nothing |
| CI verifier | `agents/vulcan-verifier.md` | default | one per touched service | `<review>/ci/` |
| Proof verifier | `agents/vulcan-verifier.md` | default | one per database, batched | `<review>/ci/` |
| QA runner | `agents/vulcan-verifier.md` | default | one, owns stack and browser | `<review>/media/` |
| Fixer (`intervene` findings only) | none (brief only) | default | one per owning story | its own jj workspace |

Spawn example:

```sh
subagent spawn --name "review-story-<slice>" \
  --model claude-code/claude-sonnet-5-5 --thinking xhigh \
  --file ~/.agents/skills/vulcan-review/references/agents/vulcan-reviewer.md \
  --tools read,bash,grep,find,ls \
  --prompt "Review dir: <review>. Slice: <id>. Mode: story."
```

- Always pass `--model claude-code/claude-sonnet-5-5` on every spawn. The `model:` and `effort:`
  lines in the `agents/` definitions are Claude Code frontmatter. The Pi CLI ignores them.
  For reviewers and refuters add `--thinking xhigh`. For verifiers add `--thinking high`.
  Do not pass `--provider`.
- Reviewers need `bash` for `rg` and `jj file show`. `bash` can write, so read-only is a fence in
  the definition, not a tool restriction. Say so in the hand-off.
- Collect results with `subagent wait <handle>`. Run it directly, set the bash timeout above 1800 s,
  and do not pipe it. Use `subagent list` to find handles again.
- Run `subagent stop <handle>` for every subagent when you have its JSON. Do not leave idle
  subagents running.
- Pi children cannot spawn subagents. The coordinator is the only dispatcher.

Cost scales with slice lines. Size `--max-lines` to the convoy, not to a habit.

## 0. Kit

```bash
python3 ~/.agents/skills/vulcan-review/scripts/review_kit.py <review>/intake/manifest.json
```

Then write `<review>/kit/context.md` yourself:

- Workspace path, reviewed top SHA, `test` SHA merged in, and the line "read-only for you".
- Convoy map: order, PR, story, title, `from → to` SHAs (from `workspace.json`).
- AC per story and for the root, verbatim from ADO, under `## AB#<id>` headings.
- User rulings on brief conflicts, verbatim, with date.
- Governing docs: `GUIDELINES.md`, `.claude/rules/python-conventions.md`,
  `.claude/rules/typescript-conventions.md` when greenlight is touched, and each touched service's
  `CLAUDE.md`.

## 1. Wave one (spawn all, then wait)

- Every **lens** slice and every **CI verifier** start immediately.
- **Story** slices start once Copilot has landed on every requested PR (re-run intake, then
  `review_kit.py`, so `threads/` is current). Until then they would triage stale threads.
- **QA runner** starts once the AC→check map exists, only when UI or runtime AC are in scope.
- Verifiers never share a database. greenlight-api tests own greenlight-postgres (5433), synapse
  tests own synapse-postgres (5432), one runner covers all node workspaces. The QA runner owns
  docker and the browser.

Brief per reviewer, nothing more: review dir, slice id, mode, and for refute the finding verbatim.
The definition file carries the rest. Brief per verifier: workspace, revision, service dir, database,
mode, commands or node ids, the docker allowance, and the seed tag `VR-<root>-`.

## 2. Aggregate

1. Parse each final `json` block. A missing or malformed block, or a verifier whose revision is not
   the reviewed top: respawn that slice once with a fresh subagent. A second miss is a gap, never a pass.
2. Merge findings by root cause, not by text. One cause found by a story and a lens slice is one
   finding owned by the introducing story.
3. Read the cited lines yourself for every P0–P2. Assign `F-nn` ids.
4. Merge AC tables: an AC is PASS only when some slice shows impl and a test that can fail, and
   a verifier ran that test green at the top.

## 3. Refute

For every P0–P2 finding, spawn a fresh refuter for each (all spawned before any `wait`). Batch every finding's `proof` node
ids into proof verifiers, one per database. Keep CONFIRMED. REFUTED drops out, and if a Copilot
thread raised it the rec matrix says invalid with the refuter's evidence. UNPROVEN stays only as a
static-trace finding with that label, or moves to gaps. P3 findings: spot-check the location yourself.

## 4. Intervene (`intervene` findings, after the user approves the routes)

For each owning story, create `vr-<label>-fix-<story>` with
`jj -R ~/work/catalyst workspace add <dir> --name vr-<label>-fix-<story> -r <story commit>`. Spawn
one fixer per workspace (`--cwd` set to that workspace) with the findings it owns, `fix(AB#<story>): …` commit messages, and the
smallest regression test. Integrate bottom to top in the review workspace with
`jj squash --from <fix commit> --into <story commit>`, resolve conflicts there, then rerun wave
one's CI verifiers at the new top. A fix round is always fresh agents with the consolidated brief.

## Budget

`review_kit.py` caps a slice at 3000 changed lines. Pass `--max-lines` lower for dense code, higher
for docs or fixtures. More slices is cheaper than one reviewer skimming.
