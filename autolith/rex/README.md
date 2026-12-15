# Rex for Autolith

A loadable Common Lisp plugin, inspired by [Dillon Mulroy’s Rex SDK](https://github.com/dmmulroy/rex-sdk). It uses the installed `rex api call` CLI for transport and session attachment, so it does not require Node or the SDK’s revision-18 protocol. Tested with Rex `0.1.0-preview.18` (API revision 13).

## Install

Add this to `${XDG_CONFIG_HOME:-~/.config}/autolith/init.lisp`, adjusting the checkout path if needed. To load it in an open Autolith prompt, evaluate the same form there.

```lisp
(load (merge-pathnames ".dotfiles/autolith/rex/plugin.lisp" (user-homedir-pathname)))
```

Rex must be on `PATH`, or set `rex:*executable*` to its absolute path after loading. Bind `rex:*server*` to select another server or `rex:*timeout*` to override the default `"10s"`. With no server override, Rex uses its CLI defaults, including `REX_SERVER`. Loading makes no connection, and calls never autostart a server. Standalone SBCL needs ASDF and YASON.

## Use

```lisp
(mapcar #'rex:session-label (rex:list-sessions))
(rex:session-view "session:…")

;; Open a shell in a specific session and queue a line of input.
(multiple-value-bind (window-id terminal)
    (rex:open-window "session:…" :label "Logs" :cwd "/tmp" :focus nil)
  (rex:write-line terminal "pwd")
  (values window-id terminal))

;; Read the current terminal if the Autolith process inherited Rex's IDs.
(let ((terminal (rex:current-terminal)))
  (when terminal (rex:read-terminal terminal :max-bytes 8192)))
```

Pass a session from `list-sessions` or its ID to `session-view`, `open-window`, and `close-window`. Construct a terminal target with `make-terminal-target` or get one from `current-terminal`. `read-terminal` returns text and a second value indicating whether the result is complete. `write-terminal` queues text as-is, and `write-line` appends a newline. A successful write does not mean the shell has executed it yet. `close-window` takes a session and an explicit window ID and terminates the programs in that window.

Catch `rex:rex-error` to distinguish `:process-error`, `:cli-error`, and `:invalid-reply`. CLI failures include the exit code. This plugin makes one synchronous CLI call per operation. Streaming, events, and tunnels are outside its current scope.

Run the fixture tests with `sbcl --script autolith/rex/tests.lisp` (requires `jq`).
