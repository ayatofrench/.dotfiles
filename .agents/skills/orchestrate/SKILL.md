---
name: orchestrate
description: >-
  Run a 3-tier T3 Code orchestration workflow where the main thread stays focused
  on conversation and scoping, delegates features to a coordinator agent
  (Antigravity Gemini 4 Neon), and the coordinator delegates implementation to
  worker agents (OpenCode DeepSeek V4.1 Flash) and reviews their work. Use when
  the user asks to orchestrate, run swarm-mode, or implement features via the
  main -> coordinator -> worker pipeline in T3 Code.
---

# T3 Code 3-Tier Orchestration (`orchestrate`)

Keep the main conversation thread clean for planning, scoping, and user dialogue while delegating feature delivery to a coordinator that fans out implementation to fast workers and verifies the result.

## Default Roster (easy to swap)

Override any model or option when the user specifies a different one.

| Tier | Role | `providerInstanceId` | `model` | Default `options` |
| :--- | :--- | :--- | :--- | :--- |
| **1. Main** | Conversation, scoping, prioritization, final reporting | *(current thread)* | *(current model)* | — |
| **2. Coordinator** | Task decomposition, worker delegation, diff/test review, integration | `antigravity` | `gemini-4-neon` | `{ "thought_level": "high" }` |
| **3. Worker** | Bounded, self-contained implementation units | `opencode` | `opencode-go/deepseek-v4.1-flash` | `{ "variant": "max" }` |

> Never silently swap providers or models. If a configured provider/model is unavailable in `orchestrator_capabilities`, stop and report it to the user.

---

## When to Use (and When to Skip)

- **Use** for multi-file features, parallel feature tracks, or whenever the user wants the main thread free while implementation and review run asynchronously.
- **Skip** for trivial 1–2 file fixes, quick lookups, or single-step questions—handle those directly.

---

## Step 1: Main Thread Procedure

1. **Verify capabilities once per thread**: Call `orchestrator_capabilities` before the first `delegate_task` to confirm both the coordinator (`antigravity` / `gemini-4-neon`) and worker (`opencode` / `opencode-go/deepseek-v4.1-flash`) are enabled.
2. **Scope the work**: Clarify (or make reasonable assumptions on) the goal, constraints, acceptance criteria, and verification commands. Split into multiple independent coordinators only if the user has multiple independent features/tracks.
3. **Choose checkout isolation**:
   - **Independent feature or parallel coordinators**: `isolation: "worktree"` (starts from the parent **commit**, excluding uncommitted edits).
   - **Single feature building on uncommitted edits or current branch**: `isolation: "shared"`.
   - Never create child worktrees manually in the shell.
4. **Spawn the coordinator** via `delegate_task`:
   - `mode: "async"`
   - `role: "implementation"` (or `"general"` for mixed research + implementation)
   - `target`: `{ "providerInstanceId": "antigravity", "model": "gemini-4-neon", "options": { "thought_level": "high" } }`
   - `task`: Use the **Coordinator Brief Template** below. You **must** explicitly authorize the coordinator to spawn OpenCode workers via `delegate_task`, because T3 Code children do not spawn subagents unless their task says to.
5. **Wait reactively**: Follow the running delegate's `next` guidance—do not poll with `task_status`, `sleep`, or timers. Stop unneeded or replaced delegates with `task_cancel` (never `t3_thread_interrupt`).
6. **Report back**: When the coordinator finishes, summarize what changed, verification results, worktree/branch status (if applicable), and any open decisions or risks.

---

## Step 2: Coordinator Brief Template

Include the following structure in the coordinator's `task` prompt (remember: children start with **no parent chat history**):

```markdown
You are the **Coordinator** for this feature. Your job is to plan the implementation, delegate coding work to OpenCode workers via T3 Code's `delegate_task` tool, review and verify their changes, and return a clean final report.

## Goal & Scope
<Clear description of the feature/task, key files or areas, and out-of-scope items.>

## Acceptance Criteria & Verification
- <Concrete requirement 1>
- <Concrete requirement 2>
- Commands to verify: <typecheck / lint / test commands>

## Delegation Rules (Explicit Authorization)
You are explicitly authorized and expected to spawn implementation workers using T3 Code's `delegate_task` tool:
1. Call `orchestrator_capabilities` once before your first `delegate_task`.
2. Target for implementation workers:
   - `providerInstanceId`: `"opencode"`
   - `model`: `"opencode-go/deepseek-v4.1-flash"`
   - `options`: `{ "variant": "max" }`
   - Do not silently switch providers or models if unavailable; report the error instead.
3. Partition work cleanly:
   - Run workers in parallel (`isolation: "shared"`) **only** when their owned files are strictly disjoint.
   - If tasks touch overlapping files, run them sequentially in `"shared"`, or use `isolation: "worktree"` and integrate their commits yourself.
4. Give each worker a self-contained brief: objective, exact files it owns (and must not touch), conventions/context, acceptance criteria, and verification commands. Tell workers **not** to spawn their own subagents.
5. Follow each running delegate's `next` instruction; never poll (`task_status` / `sleep`). Cancel unneeded delegates with `task_cancel`.

## Review & Rework Loop
1. Never trust a worker's summary blindly—inspect `git diff`, read modified files, and run verification commands yourself.
2. Fix small/trivial nits yourself instead of spawning another worker.
3. For substantive bugs or missing requirements, spawn a **new** `delegate_task` worker with concrete findings and exact acceptance criteria (never use `t3_thread_send` for a rework/review pass). Cap rework at 2 rounds per unit; if still stuck, resolve directly or report the blocker.

## Final Report Format
Return:
1. Concise summary of what was implemented.
2. Files created/modified.
3. Exact verification commands run and their results.
4. Any blockers, trade-offs, or follow-ups for the main thread.
```

---

## Operational Guardrails

- **No silent fallbacks**: If `opencode` or `opencode-go/deepseek-v4.1-flash` fails or is unavailable, surface the failure instead of switching to another model unasked.
- **No nested sprawl**: Only Tier 2 (Coordinator) spawns Tier 3 (Workers); Tier 3 workers never spawn subagents.
- **Clean cancellation**: If the user changes direction mid-flight, `task_cancel` active coordinators/workers before starting replacements.
- **Thread references**: When citing another thread read via `t3_thread_read`, include its `link` verbatim.
