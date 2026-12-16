# Claude Code CLI Provider for Autolith

A loadable Common Lisp provider plugin for running Claude models in [Autolith](https://github.com/lambda-symbolics/autolith) through the official `claude` CLI using your Claude account (Pro / Max / Team / Enterprise). Billing follows your account configuration, including API-billed enterprise usage.

Inspired by [Dillon Mulroy’s `pi-claude-cli`](https://github.com/dmmulroy/pi-claude-cli) and OpenCode’s Claude Code CLI bridge.

## How it works

- **CLI-owned login:** Authenticate with `claude auth login`. Autolith does not read credential files or manage login tokens. The per-process relay forwards the CLI's authorization header in memory to the fixed `https://api.anthropic.com` origin. Credentials and request bodies are not logged. API-key / Bedrock / Vertex / Foundry environment overrides are stripped from child CLI processes.
- **Autolith owns everything else:** Autolith’s system prompt replaces Claude Code’s (`--system-prompt-file`), native Claude Code tools and user/project settings are disabled (`--tools ""`, `--strict-mcp-config`, `--setting-sources ""`, `--no-session-persistence`), and Autolith’s own tools are advertised through an in-band SDK MCP server (`"type": "sdk"`, no extra process or socket).
- **Held tool-call handoff & warm process pool:** Each Autolith conversation keeps a warm bidirectional `claude -p --input-format stream-json --output-format stream-json` process (up to 4 parked, 1h idle / 30m tool-wait TTL). When Claude calls a tool, Autolith’s SSE stream finishes cleanly while the CLI stays blocked on the in-band `tools/call`; Autolith executes the tool natively and answers the held call on the next turn, keeping Anthropic’s prompt cache warm.
- **Request-local context:** Durable history is acknowledged separately from temporary context before encoding. A token-protected loopback relay adds only the current context to each outgoing request, including updates during a held tool call. The cache breakpoint is placed before temporary context, so changing or removing it does not invalidate the durable prefix. Retiring a CLI process closes its relay and active upstream response streams.
- **Structured history import:** Fresh processes (resumed conversations, compaction, edits, model switches, or oversized tool results) replay history structurally (`shouldQuery: false` user holds + assistant replay lines preserving signed thinking, images, and `tool_use`/`tool_result` blocks), falling back to flat text + images if needed.
- **Dynamic account models & rate limits:** `:model-discovery` queries the CLI’s zero-token `initialize` handshake for your account’s models; `rate_limit_event` feeds Autolith’s `(status)` limits display and stops turns charged to overage usage credits unless opted in.

## Install

Ensure Claude Code CLI (`claude`) is installed and logged in:

```bash
claude auth login
```

Load the plugin from `${XDG_CONFIG_HOME:-~/.config}/autolith/init.lisp`:

```lisp
(let ((plugin (merge-pathnames ".dotfiles/autolith/claude-cli/plugin.lisp"
                               (user-homedir-pathname))))
  (when (probe-file plugin)
    (load plugin)))
```

## Use

```bash
autolith auth claude-cli
autolith models | grep '^claude-cli/'
autolith --model claude-cli/claude-sonnet-5-5 open
```

In an interactive Autolith session:

- `/claude-cli-status` or `(claude-cli-status)` shows the currently logged-in Claude subscription account, organization, plan tier, login expiry, CLI version, config directory, warm pool count, and usage-credit guard state.
- `(auth "claude-cli")` verifies and prints the active Claude Code login.
- `(claude-cli-retire-all)` terminates all parked CLI processes immediately.

## Configuration

| Variable / Parameter | Default | Purpose |
| --- | --- | --- |
| `AUTOLITH_CLAUDE_CLI_COMMAND` / `*claude-cli-executable*` | `"claude"` | Claude Code executable name or path |
| `AUTOLITH_CLAUDE_CLI_CONFIG_DIR` / `*claude-cli-config-dir*` | unset | Passed as `CLAUDE_CONFIG_DIR` to the CLI |
| `AUTOLITH_CLAUDE_CLI_ALLOW_USAGE_CREDITS` / `*claude-cli-allow-usage-credits*` | unset / `nil` | Set to `1` / `t` to allow overage usage-credit calls |

For enterprise TLS interception, configure a CA bundle with `SSL_CERT_FILE` or `REQUESTS_CA_BUNDLE`, or set `dexador.backend.usocket:*ca-bundle*` in `init.lisp`. Otherwise the relay uses `NIX_SSL_CERT_FILE` when present, then the TLS library's default trust store. Certificate verification is required.

## Tests

Run the deterministic stub test suite inside Autolith’s SBCL environment:

```bash
/nix/store/6l7z754sj2jj2mwms4n6rqhj11g7bkr8-sbcl-with-packages/bin/sbcl \
  --noinform --non-interactive \
  --eval '(require :asdf)' \
  --eval '(asdf:load-system :autolith :verbose nil)' \
  --load ~/.dotfiles/autolith/claude-cli/tests.lisp \
  --load ~/.dotfiles/autolith/claude-cli/relay-tests.lisp
```
