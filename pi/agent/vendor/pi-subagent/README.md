# Pi Subagent for Rex

A Rex-based fork of [earendil-works/pi-subagent](https://github.com/earendil-works/pi-subagent).

Observable, persistent Pi subagents for independent reviews, investigations, and delegated implementation.

Each parent Pi session gets one dedicated Rex session. Its subagents run in separate named windows, which Rex displays as tabs. Each child retains its own Pi JSONL transcript. The parent can inspect status, wait for durable results, steer active work, queue follow-ups, or attach directly to the child TUI.

## Requirements

- Pi
- Node.js 22.19 or newer
- Rex on `PATH` (tested with `0.0.1791811459-ga601bc`)

## Install

Clone the fork, register the local package, and expose the CLI on `PATH`:

```sh
mkdir -p ~/git
jj git clone https://github.com/ayatofrench/pi-subagent ~/git/pi-subagent
pi install ~/git/pi-subagent
mkdir -p ~/.pi/agent/bin
ln -s ~/git/pi-subagent/subagent.ts ~/.pi/agent/bin/subagent
```

Ensure `~/.pi/agent/bin` is on `PATH`. Disable other subagent extensions before enabling this package. The local checkout remains the source for updates.

Run `/reload` in an existing Pi session. The extension contributes its bundled skill automatically.

## Usage

Spawn with a descriptive name using the parent session's provider, model, and thinking level:

```sh
subagent spawn --name review --prompt "Review the current diff independently"
```

Names appear in the parent UI. Generated handles remain the stable identifiers used by management commands.

Override the model configuration when needed:

```sh
subagent spawn \
  --provider openai-codex \
  --model gpt-5.4-mini \
  --thinking low \
  --prompt "Find the relevant implementation"
```

Provide multiple prompt fragments and files:

```sh
subagent spawn \
  --file /tmp/spec.md \
  --prompt "Implement this specification" \
  --prompt "Run the targeted tests"
```

Restrict tools for a read-only investigation:

```sh
subagent spawn --tools read,grep,find,ls --prompt "Investigate the failure"
```

Manage a run by its generated handle:

```sh
subagent status a1b2c3
subagent rename a1b2c3 "error handling review"
subagent send a1b2c3 "Focus on error handling"
subagent send a1b2c3 --follow-up "Then summarize"
subagent wait a1b2c3
subagent stop a1b2c3
subagent list
```

Use `/subagent` to select and attach to an active child. The status widget shows active names (or handles for unnamed runs), their current state, and active tool names. It does not copy tool arguments or streamed text into the parent.

## Rex behavior

- Each parent Pi session has a dedicated group labeled `pi-subagents-<session-hash>`. Children start in named tabs without changing the active tab. Metadata records both the stable Rex session ID and window ID. Different Pi sessions get different groups, even when they share a host terminal.
- Group creation and last-tab cleanup use a filesystem lock. Concurrent spawns cannot create duplicate groups. Stopping one child closes only its tab; stopping the last child also removes the empty group.
- Parent monitoring uses one Rex event stream, filesystem notifications for durable child state, and asynchronous snapshots shared by siblings. Refreshes are coalesced. A 10-second recovery check covers missed notifications. The widget redraws only when its visible content changes. Shutdown closes watchers, timers, and the event stream, and cancels in-flight snapshot commands.
- Server outages retain durable state and show `Rex unavailable`; they are not reported as child exits. The event stream reconnects automatically.
- Commands and prompts are passed as literal arguments with `--shell none`. The child receives the spawning process's `PATH` and Pi agent directory, not only the Rex server's environment.
- Inside Rex, `/subagent` uses the app's `session.select` action. `REX_CLIENT` selects a client; without it, Rex requires exactly one connected app. Return to the parent with Rex's session picker. If selection fails, Pi reports the error instead of opening a nested terminal.
- Outside Rex, `/subagent` temporarily stops Pi's TUI and runs `rex attach`. Detach with Rex's configured detach key to return to Pi.
- Rex can retain empty windows after commands exit. Status checks inspect each child's window for live blocks. Stop closes the child's window, including an empty one.
- Control commands use the current `REX_SERVER` or Rex's default server. Keep the same server when managing or resuming runs. Server errors are reported, not treated as missing children.
- Old single-session run records are not regrouped. Finish and stop those runs with the previous plugin version before switching. Records without a window ID are retained rather than risking a group-wide stop.
- If a CLI process is forcibly killed while it holds a group lock, later lifecycle commands report the lock path after a bounded wait. Remove that lock directory only after you confirm that no lifecycle command still owns it.

## Tests

```sh
npm ci --ignore-scripts
npm run check
npm test
RUN_REX_TESTS=1 npm test
```

The opt-in suite uses temporary Rex sessions and the upstream `pi-test.sh` launcher seam. It tests literal arguments, environment, process exit, event delivery, concurrent grouping, separate-parent isolation, focus preservation, sibling-safe stop, monitor cleanup, event-loop responsiveness during control I/O, CLI spawn/status/send/wait/stop, and transcript reuse on relaunch without model calls. Test sessions are removed afterward. It does not test live model output, the interactive picker, app selection, or terminal attachment.

## Isolation

Optional spawn flags:

- `--tools <names>`: comma-separated tool allowlist
- `--no-extensions`: disable extension discovery while retaining the control bridge
- `--no-skills`: disable skills
- `--no-prompt-templates`: disable prompt templates
- `--no-context-files`: ignore repository instruction files

Nested subagents are disabled. Child sessions do not receive the subagent skill. Children survive `/reload`. When their spawning Pi session quits or is replaced, running children are suspended: the process stops, but transcript and metadata are kept. Resuming that parent session relaunches them idle with their full history. `subagent stop` removes a run permanently.
