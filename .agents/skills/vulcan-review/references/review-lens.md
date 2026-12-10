# Review lens

## Severity

| Priority | Meaning | `/post-review` severity |
|---|---|---|
| P0 | Data loss, PHI/PII exposure, security exploit, prod outage | Critical |
| P1 | Release blocker: AC fails, broken behavior, migration/deploy hazard | Critical |
| P2 | Real defect or demonstrated risk, not release-blocking | Warning |
| P3 | Specific, evidence-backed improvement | Suggestion |

An AC failure blocks PASS regardless of priority. Every finding needs: precise location, realistic
trigger, verified (or clearly static-traced) behavior, concrete impact, bounded fix.

## Recurring Vulcan defects — check these first

**Wiring and reachability**
- Built but not wired: new function/service/model/route/component with zero callers in the candidate.
- FastAPI DI bypassed (calling a `Depends()` provider directly); routers not registered.
- Errors raised outside `try`, or plain `Exception`, so an AC-required 4xx becomes a 500.

**Data contracts**
- Enum/status mapping holes (e.g. `valid` returned for `non_compliant`, singular vs plural keys,
  code aliases like DL vs DRVLIC, case-sensitive comparisons). Check exhaustiveness on both ends.
- Backend switched to snake_case while the frontend still reads camelCase (or vice versa).
- Silent fallbacks (`or ""`, `or []`, default enum) hiding missing data — parse, don't validate.
- Stale-state checks (testing `x is None` instead of the authoritative state/manifest).
- Save-time validation missing for values the evaluator can't handle (unsupported operators etc.).
- ORM vs migration drift (nullability, CHECK constraints, JSONB null vs SQL NULL).

**Migrations**
- Unbatched full-table rewrites/backfills inside a migration (the migration-160 timeout pattern).
- Revision-number collisions with other convoys; non-linear chains.

**Security and compliance** (GUIDELINES.md)
- PHI/PII in logs, responses, or fixtures; masking that persists the mask over real values.
- Auth details: JWKS caching/`kid`, PKCE, empty `oid`, scope checks; client secrets in deployed config.
- Hardcoded secret-looking strings (Snyk flags these).

**Tests**
- Tests that can't fail, mirror the implementation, or assert on mocks only.
- DB behavior "proven" with mocks or SQLite instead of Postgres.
- Order-dependent tests; shared fakes/harness not updated for new fields (breaks at stack top).

**Scope**
- Unrelated files, CI/workflow or lockfile changes, dependency downgrades, inline imports,
  bypassing `@amn/ui` components, stale contract docs left inconsistent with the code.

## What NOT to flag

- Plans, alternative architectures, speculative requirements, redesigns of working code.
- Naming/style preferences, generic best practices, "consider library X".
- Theoretical attacks needing unlikely preconditions; defense-in-depth when primary defenses hold.
- "Add error handling" without a traced unhandled failure; "add tests" without a concrete unproven risk.
- Issues in unchanged/unaffected code; duplicate symptoms of one root cause; already-fixed issues.
- Lint/type complaints you didn't actually run a tool to confirm.

Prefer fewer, stronger findings. If proof is missing, list it under verification gaps instead.
