# Verification

Repository policy (`GUIDELINES.md`, service `CLAUDE.md`s) is authoritative. Establish AC before
deciding what proves them. Missing environment access is a verification gap, never a pass.

## Strategy

| Strategy | Scope | Required evidence |
|---|---|---|
| UI | greenlight, packages/ui, amanda widget/admin | Focused tests + in-app browser assertions; screenshots/video tied to assertions |
| Backend/API | services, models, rules, migrations | Focused tests + live API probes for runtime claims; migration up/down on local Postgres |
| Config/Infra | CI, pipelines, deps, runtime settings | Config validation, build/startup checks, runtime evidence where behavior changes |
| Docs | instructions, contracts | Consistency with code, executable recipe checks |
| Mixed | more than one | Per-scope checks; browser only for affected UI claims |

## Evidence ledger (build before running)

| ID | Story / AC / finding | Assertion + negative case | Check / environment | Revision | Result | Artifact |
|---|---|---|---|---|---|---|

Include invalid inputs, permissions, empty/error states, and regressions relevant to the change.

## CI-equivalent checks (members without a `CI` run on their head, and always at the integrated top)

```bash
# Python services/packages (cd <service>)
uv run --extra dev ruff check . && uv run --extra dev ruff format --check .
uv run --extra dev pyrefly check --baseline .pyrefly_baseline.json
uv run --extra dev pytest <focused paths> --tb=short -rfE      # then the service suite at the top
# Node workspaces (cd greenlight | packages/ui | …)
npx oxfmt --check src/ && npx eslint . && npx tsc --noEmit && npm test   # check package.json for the typecheck script
# Repo-wide
python scripts/check_alembic_chains.py
```

Record command, working dir, revision, exit code, and the summary line. Distinguish run / skipped /
unavailable / previously-run. CI results only count if they belong to the observed head.

## Runtime (local stack)

- `docker compose ps` first. Reuse the running stack; ask before restarting shared services.
- The running app must be bound to the reviewed source. The review workspace is a different
  directory from the one compose mounts — either point the relevant service at the workspace
  (with the user's OK) or state exactly which revision the running app serves. A healthy stale
  process proves nothing.
- Never start a separate Vite/uvicorn outside compose to "verify" without saying so.
- Seed AC-exercising states in **local** Postgres (root compose: synapse-postgres 5432, greenlight-postgres 5433) or via
  local APIs / Synapse mock data. Synthetic data only, no PHI, record and clean up what you seed.
- Migrations: `alembic upgrade head` then `downgrade -1` and back on local data where the story adds one.

## Browser evidence (UI scope)

- Use the `playwriter` skill against the docker-served app (greenlight :3000 / :5173 dev).
- Confirm you are on the intended page and logged in before asserting.
- Define assertions before capture; check actual DOM/state, not just page load.
- Each image/video maps to an AC or finding with an observed result. No empty placeholders.
- Diagnostic captures before fixes are fine — label them diagnostic. Final acceptance captures
  come after P0/P1 closure on a frozen candidate.

## Staleness

When source, base, predecessor, config, or seeded data changes, re-run affected checks. If you
can't, label old results historical and mark the current verdict BLOCKED.
