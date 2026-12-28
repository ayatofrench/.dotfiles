;;; Claude models through the official Claude Code CLI on a Claude subscription.
;;;
;;; Load from Autolith's init.lisp. The official `claude` executable owns
;;; subscription authentication and API transport; Autolith owns the system
;;; prompt, tools, history, permissions, and compaction.
;;;
;;; Architecture (inspired by dmmulroy/pi-claude-cli and OpenCode's CLI bridge):
;;; - Persistent bidirectional `claude -p --input-format stream-json
;;;   --output-format stream-json --verbose --include-partial-messages` processes,
;;;   pooled per Autolith conversation to keep Anthropic's prompt cache warm.
;;; - Native tools disabled (`--tools ""`, `--strict-mcp-config`,
;;;   `--setting-sources ""`); Autolith's tools are exposed through an in-band
;;;   SDK MCP server (`"type": "sdk"`, no extra process or socket).
;;; - Held tool-call handoff: when Claude emits `tool_use` + `message_stop`,
;;;   Autolith's SSE stream completes cleanly while the CLI process stays parked
;;;   waiting on the open MCP `tools/call`; Autolith executes the tools and the
;;;   next turn answers the held calls on the same warm process.
;;; - Structured history import (`shouldQuery: false` + assistant replay lines)
;;;   for fresh processes (resumed conversations, compaction, edits, oversized
;;;   tool results), with automatic flat-text fallback.
;;; - Subscription environment isolation (strips API key / Bedrock / Vertex /
;;;   Foundry overrides), rate-limit snapshots, usage-credit guard, and
;;;   zero-token dynamic account model discovery via `initialize`.

(in-package #:autolith)

(unless (fboundp 'claude-cli--make-relay)
  (load (merge-pathnames "relay.lisp" (or *load-truename* *compile-file-truename*))))

;;;; -- Settings & Constants --

(defparameter *claude-cli-executable* nil
  "Optional override for the Claude Code executable (string).
When NIL, uses AUTOLITH_CLAUDE_CLI_COMMAND or \"claude\".")

(defparameter *claude-cli-config-dir* nil
  "Optional override for CLAUDE_CONFIG_DIR passed to the Claude Code CLI.
When NIL, uses AUTOLITH_CLAUDE_CLI_CONFIG_DIR if set, else inherits.")

(defparameter *claude-cli-allow-usage-credits* nil
  "When true (or AUTOLITH_CLAUDE_CLI_ALLOW_USAGE_CREDITS=1), allow overage
calls charged to usage credits instead of stopping the loop.")

(defparameter *claude-cli-max-parked-processes* 4
  "Base minimum number of warm Claude Code CLI processes kept parked in the pool.")

(defparameter *claude-cli-pool-headroom* 2
  "Extra warm parked CLI slots retained above the count of live Claude CLI channels.")

(defparameter *claude-cli-pool-hard-cap* 32
  "Absolute upper bound on parked warm Claude Code CLI processes to bound memory and FDs.")

(defparameter *claude-cli-pool-sweep-interval-seconds* 60
  "Seconds between background pool sweeps that reap expired processes and shrink excess closed channels.")

(defparameter *claude-cli-idle-timeout-seconds* 3600
  "Seconds an idle parked Claude CLI process stays alive (matches 1h cache).")

(defparameter *claude-cli-idle-compaction-retention-seconds* 1500
  "Estimated cache retention (seconds) reported for Autolith idle-compaction scheduling.
Defaults to 1500s (25m, so idle compaction fires at ~23m) so unattached child
channels compact on a hot 1h cache before Autolith's 30m idle channel unload
and typical laptop sleep, while keeping `provider-prompt-cache-lifetime` at 1h.")

(defparameter *claude-cli-tool-wait-timeout-seconds* 1800
  "Seconds a parked Claude CLI process waiting on held tool calls stays alive.")

(defparameter *claude-cli-control-timeout-seconds* 5
  "Seconds to wait for a CLI control_response acknowledgment.")

(defparameter *claude-cli-tools-relist-timeout-seconds* 3
  "Seconds to wait for the CLI to request tools/list after list_changed.")

(defparameter *claude-cli-import-hold-timeout-seconds* 20
  "Seconds to wait for the CLI to acknowledge each held history message.")

(defparameter *claude-cli-probe-timeout-seconds* 10
  "Seconds to wait for auth status or model-discovery probes.")

(defparameter *claude-cli-auth-cache-seconds* 60
  "Seconds to cache local `claude auth status` availability checks.")

(defparameter *claude-cli-mcp-server-name* "custom-tools"
  "In-band SDK MCP server name advertised to the Claude Code CLI.")

(defparameter *claude-cli-mcp-prefix* "mcp__custom-tools__"
  "Prefix the Claude Code CLI prepends to every tool on the in-band server.")

(defparameter *claude-cli-tool-name-limit* 64
  "Maximum tool name length accepted by the Anthropic Messages API.")

(defparameter *claude-cli-mcp-tool-name-limit*
  (- *claude-cli-tool-name-limit* (length *claude-cli-mcp-prefix*))
  "Maximum MCP-side tool name length that fits under the CLI's prefix.")

(defparameter *claude-cli-mcp-max-result-size-chars* 500000
  "Maximum non-error tool result text length the CLI passes whole.")

(defparameter *claude-cli-max-tool-error-chars* 11024
  "Maximum error tool result length the CLI passes whole without truncation.")

(defparameter *claude-cli-empty-tool-error-text* "Command failed with no output"
  "Text the CLI emits for an error tool_result with no text content.")

(defparameter *claude-cli-stderr-tail-limit* 8192
  "Maximum number of trailing stderr characters retained per CLI process.")

(defparameter *claude-cli-subscription-override-env-vars*
  '("ANTHROPIC_API_KEY"
    "ANTHROPIC_AUTH_TOKEN"
    "ANTHROPIC_BASE_URL"
    "ANTHROPIC_FOUNDRY_API_KEY"
    "ANTHROPIC_FOUNDRY_AUTH_TOKEN"
    "ANTHROPIC_AWS_API_KEY"
    "CLAUDE_CODE_USE_BEDROCK"
    "CLAUDE_CODE_USE_MANTLE"
    "CLAUDE_CODE_USE_VERTEX"
    "CLAUDE_CODE_USE_FOUNDRY"
    "CLAUDE_CODE_USE_ANTHROPIC_AWS"
    "CLAUDE_CODE_RETRY_WATCHDOG"
    "CLAUDE_CODE_EXTRA_BODY"
    "CLAUDE_CODE_AUTO_COMPACT_WINDOW"
    "CLAUDE_CODE_EFFORT_LEVEL"
    "CLAUDE_CODE_SIMPLE"
    "CLAUDE_CODE_SAFE_MODE")
  "Environment variables stripped from child Claude CLI processes so requests
always run on the local subscription login with Autolith's own settings.")

(defparameter *claude-cli-fallback-models*
  '((:name "claude-fable-5-2"
     :context-window 1000000
     :reasoning-efforts ("low" "medium" "high" "xhigh" "max"))
    (:name "claude-opus-5-5"
     :context-window 1000000
     :reasoning-efforts ("low" "medium" "high" "xhigh" "max"))
    (:name "claude-sonnet-5-5"
     :context-window 1000000
     :reasoning-efforts ("low" "medium" "high" "xhigh" "max"))
    (:name "claude-haiku-5-5"
     :context-window 1000000
     :reasoning-efforts ("low" "medium" "high" "xhigh" "max"))
    (:name "claude-opus-5"
     :context-window 200000
     :reasoning-efforts ("low" "medium" "high"))
    (:name "claude-sonnet-5"
     :context-window 200000
     :reasoning-efforts ("low" "medium" "high" "xhigh" "max"))
    (:name "claude-opus-4-7"
     :context-window 1000000
     :reasoning-efforts ("low" "medium" "high" "xhigh" "max"))
    (:name "claude-sonnet-4-6"
     :context-window 1000000
     :reasoning-efforts ("low" "medium" "high" "max"))
    (:name "claude-haiku-4-5-20251001"
     :context-window 200000
     :reasoning-efforts ("low" "medium" "high")))
  "Fallback model specifications when account discovery has not run yet.")

(defparameter *claude-cli-known-1m-prefixes*
  '("claude-fable-5"
    "claude-opus-5-5"
    "claude-sonnet-5-5"
    "claude-haiku-5-5"
    "claude-opus-4-7"
    "claude-opus-4-8"
    "claude-sonnet-4-6")
  "Model prefixes known to support a 1M context window without an explicit [1m] tag.")

(defun claude-cli--executable ()
  "Return the Claude Code CLI executable name or path."
  (let ((override (or *claude-cli-executable*
                      (uiop:getenv "AUTOLITH_CLAUDE_CLI_COMMAND"))))
    (if (and (stringp override) (plusp (length (string-trim '(#\Space #\Tab) override))))
        (string-trim '(#\Space #\Tab) override)
        "claude")))

(defun claude-cli--config-dir ()
  "Return the configured CLAUDE_CONFIG_DIR override, or NIL."
  (let ((override (or *claude-cli-config-dir*
                      (uiop:getenv "AUTOLITH_CLAUDE_CLI_CONFIG_DIR"))))
    (when (and (stringp override) (plusp (length (string-trim '(#\Space #\Tab) override))))
      (string-trim '(#\Space #\Tab) override))))

(defun claude-cli--allow-usage-credits-p ()
  "Return true when overage calls charged to usage credits are permitted."
  (or (not (null *claude-cli-allow-usage-credits*))
      (let ((raw (uiop:getenv "AUTOLITH_CLAUDE_CLI_ALLOW_USAGE_CREDITS")))
        (and (stringp raw)
             (not (null (member (string-downcase (string-trim '(#\Space #\Tab) raw))
                                '("1" "true" "yes")
                                :test #'string=)))))))

(defun claude-cli--monotonic-seconds ()
  "Return monotonic real time in seconds as a double-float."
  (/ (float (get-internal-real-time) 0.0d0)
     (float internal-time-units-per-second 0.0d0)))

(defun claude-cli--json-false ()
  "Return Autolith's canonical JSON false sentinel."
  (if (boundp 'cl-llm-provider-api::*json-decoded-false*)
      (symbol-value 'cl-llm-provider-api::*json-decoded-false*)
      :json-false))

(defun claude-cli--env-entry-name (entry)
  "Return the variable name portion of a POSIX KEY=VALUE environment ENTRY."
  (let ((eq-pos (position #\= entry)))
    (if eq-pos (subseq entry 0 eq-pos) entry)))

(defun claude-cli--build-environment (&key probe-p base-environ)
  "Return a POSIX environment list for spawning the Claude Code CLI.
Strips variables that would divert auth away from the Claude subscription and
applies child-only isolation flags. When PROBE-P is true, omits
CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC so model discovery sees the full
account catalog."
  (let* ((source (or base-environ (sb-ext:posix-environ)))
         (config-dir (claude-cli--config-dir))
         (overrides
           (append
            (list (cons "CLAUDE_CODE_DISABLE_CLAUDE_MDS" "1")
                  (cons "CLAUDE_CODE_DISABLE_AUTO_MEMORY" "1")
                  (cons "ENABLE_CLAUDEAI_MCP_SERVERS" "false")
                  (cons "DISABLE_TELEMETRY" "1")
                  (cons "DISABLE_ERROR_REPORTING" "1"))
            (if probe-p
                (list (cons "DISABLE_AUTOUPDATER" "1"))
                (list (cons "DISABLE_AUTO_COMPACT" "1")
                      (cons "DISABLE_COMPACT" "1")
                      (cons "CLAUDE_CODE_MAX_RETRIES" "0")
                      (cons "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC" "1")
                      (cons "ENABLE_TOOL_SEARCH" "false")
                      (cons "CLAUDE_CODE_TOTAL_TOKENS_REMINDER" "off")
                      (cons "CLAUDE_CODE_SILENT_TURN_REMINDER" "0")
                      (cons "CLAUDE_CODE_ENTRYPOINT" "autolith")
                      (cons "CLAUDE_CODE_DISABLE_ARTIFACT" "1")
                      (cons "CLAUDE_CODE_ENABLE_AWAY_SUMMARY" "0")
                      (cons "CLAUDE_CODE_DISABLE_ADVISOR_TOOL" "1")
                      (cons "CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK" "1")
                      (cons "CLAUDE_CODE_DISABLE_REFUSAL_FALLBACK" "1")
                      (cons "CLAUDE_CODE_POLISHED_DEWDROP" "drop")
                      (cons "MAX_MCP_OUTPUT_TOKENS" "999999999")
                      (cons "MCP_TOOL_TIMEOUT"
                            (format nil "~D" (* *claude-cli-tool-wait-timeout-seconds* 1000)))))
            (when config-dir
              (list (cons "CLAUDE_CONFIG_DIR" config-dir)))))
         (drop-names (append *claude-cli-subscription-override-env-vars*
                             (mapcar #'car overrides)))
         (kept (remove-if (lambda (entry)
                            (member (claude-cli--env-entry-name entry)
                                    drop-names
                                    :test #'string=))
                          source)))
    (append kept
            (mapcar (lambda (pair)
                      (format nil "~A=~A" (car pair) (cdr pair)))
                    overrides))))

(defun claude-cli--mcp-config-json ()
  "Return the --mcp-config JSON string declaring the in-band SDK server."
  (json-encode
   (json-object
    "mcpServers"
    (json-object
     *claude-cli-mcp-server-name*
     (json-object "type" "sdk"
                  "name" *claude-cli-mcp-server-name*)))))

;;;; -- Tool Name Mapping & Tool Result Formatting --

(defun claude-cli--ascii-tool-char-p (char)
  "Return true when CHAR is valid in Anthropic/MCP tool names."
  (let ((code (char-code char)))
    (or (<= (char-code #\a) code (char-code #\z))
        (<= (char-code #\A) code (char-code #\Z))
        (<= (char-code #\0) code (char-code #\9))
        (char= char #\_)
        (char= char #\-))))

(defun claude-cli--wire-safe-mcp-name-p (name)
  "Return true when NAME fits unmodified under the in-band MCP prefix."
  (and (stringp name)
       (plusp (length name))
       (<= (length name) *claude-cli-mcp-tool-name-limit*)
       (every #'claude-cli--ascii-tool-char-p name)))

(defun claude-cli--fnv1a-hex8 (text)
  "Return 8 lowercase hex characters of FNV-1a-64 for UTF-8 TEXT."
  (let ((hash #xcbf29ce484222325)
        (octets (sb-ext:string-to-octets text :external-format :utf-8)))
    (loop for octet across octets
          do (setf hash (mod (* (logxor hash octet) #x100000001b3)
                             #x10000000000000000)))
    (string-downcase (subseq (format nil "~16,'0X" hash) 0 8))))

(defun claude-cli--mcp-tool-name (wire-name)
  "Return the MCP-side tool name for Autolith WIRE-NAME.
Safe names pass through unchanged; others get a deterministic sanitized alias."
  (if (claude-cli--wire-safe-mcp-name-p wire-name)
      wire-name
      (let* ((hash (claude-cli--fnv1a-hex8 wire-name))
             (sanitized
               (map 'string
                    (lambda (ch) (if (claude-cli--ascii-tool-char-p ch) ch #\_))
                    wire-name))
             (stem-limit (- *claude-cli-mcp-tool-name-limit* 9))
             (stem (if (plusp (length sanitized))
                       (subseq sanitized 0 (min (length sanitized) stem-limit))
                       "tool")))
        (format nil "~A_~A" stem hash))))

(defun claude-cli--claude-tool-name (wire-name)
  "Return the model-visible tool name (`mcp__custom-tools__<mcp-name>`)."
  (concatenate 'string *claude-cli-mcp-prefix* (claude-cli--mcp-tool-name wire-name)))

(defun claude-cli--handoff-tool-p (claude-name)
  "Return true when CLAUDE-NAME belongs to our in-band custom-tools server."
  (and (stringp claude-name)
       (uiop:string-prefix-p *claude-cli-mcp-prefix* claude-name)))

(defun claude-cli--mcp-name-of-claude-tool (claude-name)
  "Strip our MCP prefix from CLAUDE-NAME if present."
  (if (claude-cli--handoff-tool-p claude-name)
      (subseq claude-name (length *claude-cli-mcp-prefix*))
      claude-name))

(defun claude-cli--build-tool-reverse-map (request-tools)
  "Return a hash-table mapping MCP-side tool names back to Autolith wire names."
  (let ((table (make-hash-table :test #'equal)))
    (when (vectorp request-tools)
      (loop for tool across request-tools
            for wire-name = (and (json-object-p tool) (json-get tool "name"))
            when (and (stringp wire-name) (plusp (length wire-name)))
              do (let ((alias (claude-cli--mcp-tool-name wire-name)))
                   (when (or (null (gethash alias table))
                             (string= alias wire-name))
                     (setf (gethash alias table) wire-name)))))
    table))

(defun claude-cli--map-claude-tool-to-wire (claude-name reverse-map)
  "Translate a model-emitted CLAUDE-NAME back to Autolith's wire tool name."
  (let ((mcp-name (claude-cli--mcp-name-of-claude-tool claude-name)))
    (or (and reverse-map (gethash mcp-name reverse-map))
        mcp-name)))

(defun claude-cli--effective-request-tools (request)
  "Return the vector of Anthropic tool definitions active for REQUEST,
honoring tool_choice (:none -> empty, forced tool -> singleton)."
  (let* ((raw-tools (json-get request "tools"))
         (tools (if (and (vectorp raw-tools) (not (stringp raw-tools)))
                    raw-tools
                    #()))
         (choice (json-get request "tool_choice"))
         (choice-type (and (json-object-p choice) (json-get choice "type"))))
    (cond
      ((equal choice-type "none")
       #())
      ((equal choice-type "tool")
       (let ((forced-name (json-get choice "name")))
         (coerce
          (loop for tool across tools
                when (and (json-object-p tool)
                          (equal (json-get tool "name") forced-name))
                  collect tool)
          'vector)))
      (t
       tools))))

(defun claude-cli--annealing-submit-tool-p (wire-name)
  "Return true when WIRE-NAME identifies Autolith's `annealing.submit` tool."
  (and (stringp wire-name)
       (or (string= wire-name "annealing__submit")
           (string= wire-name "annealing.submit"))))

(defun claude-cli--annotate-tool-schema (wire-name schema)
  "Return SCHEMA with provider-specific guidance for tools Claude tends to misformat.
Does not mutate SCHEMA."
  (if (and (claude-cli--annealing-submit-tool-p wire-name)
           (json-object-p schema))
      (let* ((props (json-get schema "properties"))
             (decisions (and (json-object-p props) (json-get props "decisions")))
             (dec-items (and (json-object-p decisions) (json-get decisions "items")))
             (dec-props (and (json-object-p dec-items) (json-get dec-items "properties")))
             (evidence (and (json-object-p dec-props) (json-get dec-props "evidence")))
             (ev-items (and (json-object-p evidence) (json-get evidence "items"))))
        (if (json-object-p ev-items)
            (let ((schema-copy (json-object-copy schema))
                  (props-copy (json-object-copy props))
                  (decisions-copy (json-object-copy decisions))
                  (dec-items-copy (json-object-copy dec-items))
                  (dec-props-copy (json-object-copy dec-props))
                  (evidence-copy (json-object-copy evidence))
                  (ev-items-copy (json-object-copy ev-items)))
              (unless (json-get evidence-copy "description")
                (setf (gethash "description" evidence-copy)
                      "Bare selected trace IDs only (for example \"m53d67c0be9d8194a3c01\"). Do not append summaries, sequence numbers, or commentary; put explanations in reason."))
              (unless (json-get ev-items-copy "description")
                (setf (gethash "description" ev-items-copy)
                      "A single bare trace ID string (for example \"m53d67c0be9d8194a3c01\"), with no trailing commentary."))
              (setf (gethash "items" evidence-copy) ev-items-copy
                    (gethash "evidence" dec-props-copy) evidence-copy
                    (gethash "properties" dec-items-copy) dec-props-copy
                    (gethash "items" decisions-copy) dec-items-copy
                    (gethash "decisions" props-copy) decisions-copy
                    (gethash "properties" schema-copy) props-copy)
              schema-copy)
            schema))
      schema))

(defun claude-cli--hex-char-p (ch)
  "Return true when CH is an ASCII hexadecimal digit."
  (or (char<= #\0 ch #\9)
      (char<= #\a ch #\f)
      (char<= #\A ch #\F)))

(defun claude-cli--normalize-annealing-evidence-entry (entry)
  "Strip trailing commentary from an `annealing.submit` evidence ENTRY that begins
with a bare Autolith trace ID (e.g. `m<hex>: seq 840 ...` -> `m<hex>`)."
  (if (not (stringp entry))
      entry
      (let* ((trimmed (string-trim '(#\Space #\Tab #\Newline #\Return) entry))
             (len (length trimmed)))
        (if (and (> len 8) (char= (char trimmed 0) #\m))
            (let ((end (loop for i from 1 below len
                             while (claude-cli--hex-char-p (char trimmed i))
                             finally (return i))))
              (if (and (>= (- end 1) 8)
                       (or (= end len)
                           (not (alphanumericp (char trimmed end)))))
                  (subseq trimmed 0 end)
                  entry))
            entry))))

(defun claude-cli--normalize-annealing-submit-json (raw-json)
  "Normalize `decisions[].evidence` entries in an `annealing.submit` JSON payload
into deduplicated bare trace IDs. Returns RAW-JSON unchanged if not parseable or
no entries needed normalization."
  (if (or (not (stringp raw-json)) (zerop (length raw-json)))
      raw-json
      (let ((doc (ignore-errors (json-decode raw-json))))
        (if (not (json-object-p doc))
            raw-json
            (let ((decisions (json-get doc "decisions"))
                  (changed-p nil))
              (when (and (vectorp decisions) (not (stringp decisions)))
                (loop for decision across decisions
                      when (json-object-p decision)
                        do (let ((evidence (json-get decision "evidence")))
                             (when (and (vectorp evidence) (not (stringp evidence)))
                               (let ((seen (make-hash-table :test #'equal))
                                     (out nil)
                                     (ev-changed-p nil))
                                 (loop for item across evidence
                                       for norm = (claude-cli--normalize-annealing-evidence-entry item)
                                       do (unless (equal norm item)
                                            (setf ev-changed-p t))
                                          (if (and (stringp norm) (gethash norm seen))
                                              (setf ev-changed-p t)
                                              (progn
                                                (when (stringp norm)
                                                  (setf (gethash norm seen) t))
                                                (push norm out))))
                                 (when ev-changed-p
                                   (setf (gethash "evidence" decision)
                                         (coerce (nreverse out) 'vector)
                                         changed-p t)))))))
              (if changed-p
                  (json-encode doc)
                  raw-json))))))

(defun claude-cli--mcp-tool-definitions (request-tools)
  "Convert Anthropic REQUEST-TOOLS vector into MCP `tools/list` definitions."
  (let ((seen (make-hash-table :test #'equal))
        (defs nil))
    (when (vectorp request-tools)
      (loop for tool across request-tools
            when (json-object-p tool)
              do (let ((name (json-get tool "name")))
                   (when (and (stringp name)
                              (plusp (length name))
                              (not (gethash name seen)))
                     (setf (gethash name seen) t)
                     (let ((schema (claude-cli--annotate-tool-schema
                                    name
                                    (or (json-get tool "input_schema")
                                        (json-object "type" "object"
                                                     "properties" (json-object))))))
                       (push (json-object
                              "name" (claude-cli--mcp-tool-name name)
                              "description" (or (json-get tool "description") "")
                              "inputSchema" schema
                              "_meta" (json-object
                                       "anthropic/maxResultSizeChars"
                                       *claude-cli-mcp-max-result-size-chars*))
                             defs))))))
    (coerce (nreverse defs) 'vector)))

(defun claude-cli--text-and-image-blocks (content)
  "Normalize Anthropic user or tool_result CONTENT into a list of text/image blocks,
omitting empty text blocks."
  (cond
    ((stringp content)
     (if (plusp (length content))
         (list (json-object "type" "text" "text" content))
         nil))
    ((and (vectorp content) (not (stringp content)))
     (loop for block across content
           when (json-object-p block)
             append (let ((type (json-get block "type")))
                      (cond
                        ((equal type "text")
                         (let ((text (json-get block "text")))
                           (when (and (stringp text) (plusp (length text)))
                             (list (json-object "type" "text" "text" text)))))
                        ((equal type "image")
                         (let ((source (json-get block "source")))
                           (when (json-object-p source)
                             (list (json-object "type" "image" "source" source)))))
                        (t nil)))))
    (t nil)))

(defun claude-cli--tool-result-error-text (block)
  "Render an error tool_result BLOCK's text the way Claude CLI renders it."
  (let* ((content (json-get block "content"))
         (parts
           (cond
             ((stringp content)
              (when (plusp (length content)) (list content)))
             ((and (vectorp content) (not (stringp content)))
              (loop for item across content
                    when (and (json-object-p item)
                              (equal (json-get item "type") "text")
                              (stringp (json-get item "text"))
                              (plusp (length (json-get item "text"))))
                      collect (json-get item "text")))
             (t nil)))
         (joined (format nil "~{~A~^~%~}" parts)))
    (string-trim '(#\Space #\Tab #\Newline #\Return) joined)))

(defun claude-cli--tool-result-whole-p (block)
  "Return true when Claude CLI will forward tool_result BLOCK whole on a held call."
  (if (json-true-p (json-get block "is_error"))
      (<= (length (claude-cli--tool-result-error-text block))
          *claude-cli-max-tool-error-chars*)
      (let ((blocks (claude-cli--text-and-image-blocks (json-get block "content"))))
        (or (some (lambda (item) (equal (json-get item "type") "image")) blocks)
            (<= (loop for item in blocks
                      when (equal (json-get item "type") "text")
                        sum (length (or (json-get item "text") "")))
                *claude-cli-mcp-max-result-size-chars*)))))

(defun claude-cli--mcp-tool-result-from-block (block)
  "Convert an Anthropic `tool_result` BLOCK into an MCP `tools/call` result object."
  (let* ((is-error-p (json-true-p (json-get block "is_error")))
         (blocks (claude-cli--text-and-image-blocks (json-get block "content")))
         (mcp-blocks
           (loop for item in blocks
                 for type = (json-get item "type")
                 if (equal type "text")
                   collect (json-object "type" "text" "text" (json-get item "text"))
                 else if (equal type "image")
                   append (let ((source (json-get item "source")))
                            (when (and (json-object-p source)
                                       (equal (json-get source "type") "base64")
                                       (stringp (json-get source "data"))
                                       (stringp (json-get source "media_type")))
                              (list (json-object "type" "image"
                                                 "data" (json-get source "data")
                                                 "mimeType" (json-get source "media_type")))))))
         (final-content (if mcp-blocks
                            (coerce mcp-blocks 'vector)
                            (vector (json-object "type" "text" "text" "")))))
    (if is-error-p
        (json-object "content" final-content "isError" t)
        (json-object "content" final-content))))

(defun claude-cli--mcp-error-result (message)
  "Return an MCP error result containing MESSAGE."
  (json-object "content" (vector (json-object "type" "text" "text" message))
               "isError" t))

(defun claude-cli--cli-tool-result-block (block tool-name-by-id)
  "Format an Anthropic `tool_result` BLOCK for structured history import to match
the bytes Claude CLI generates after a held MCP call."
  (let ((tool-use-id (json-get block "tool_use_id")))
    (if (json-true-p (json-get block "is_error"))
        (let ((text (claude-cli--tool-result-error-text block)))
          (json-object "type" "tool_result"
                       "content" (if (plusp (length text))
                                     text
                                     *claude-cli-empty-tool-error-text*)
                       "is_error" t
                       "tool_use_id" tool-use-id))
        (let* ((blocks (claude-cli--text-and-image-blocks (json-get block "content")))
               (claude-name (or (and tool-name-by-id (gethash tool-use-id tool-name-by-id))
                                "tool")))
          (json-object "tool_use_id" tool-use-id
                       "type" "tool_result"
                       "content" (if blocks
                                     (coerce blocks 'vector)
                                     (format nil "(~A completed with no output)"
                                             claude-name)))))))

;;;; -- Thinking Configuration --

(defun claude-cli--budget-for-effort (effort)
  "Map reasoning EFFORT to an Anthropic thinking token budget."
  (cond
    ((equal effort "low") 2048)
    ((equal effort "medium") 8192)
    (t 16384)))

(defun claude-cli--resolve-thinking (provider request)
  "Resolve desired CLI thinking configuration plist for PROVIDER and REQUEST."
  (let* ((req-thinking (json-get request "thinking"))
         (req-thinking-type (and (json-object-p req-thinking)
                                 (json-get req-thinking "type")))
         (output-config (json-get request "output_config"))
         (effort (or (and (json-object-p output-config)
                          (json-get output-config "effort"))
                     (config :reasoning-effort (provider-configuration provider)))))
    (cond
      ((or (equal req-thinking-type "disabled")
           (and (stringp effort)
                (member effort '("none" "off") :test #'string-equal)))
       (list :kind :disabled))
      ((and (stringp effort)
            (member effort '("low" "medium" "high" "xhigh" "max") :test #'string=))
       (list :kind :enabled
             :budget-tokens (claude-cli--budget-for-effort effort)
             :effort effort
             :display "summarized"))
      (t
       (list :kind :default)))))

(defun claude-cli--thinking-equal-p (a b)
  "Return true when two resolved thinking plists represent the same config."
  (and (eq (getf a :kind) (getf b :kind))
       (or (not (eq (getf a :kind) :enabled))
           (and (eql (getf a :budget-tokens) (getf b :budget-tokens))
                (equal (getf a :effort) (getf b :effort))
                (equal (getf a :display) (getf b :display))))))

(defun claude-cli--thinking-spawn-args (thinking)
  "Return CLI spawn flags for THINKING."
  (ecase (getf thinking :kind)
    (:default nil)
    (:disabled (list "--thinking" "disabled"))
    (:enabled (list "--max-thinking-tokens"
                    (format nil "~D" (getf thinking :budget-tokens))
                    "--effort" (getf thinking :effort)
                    "--thinking-display" (getf thinking :display)))))

(defun claude-cli--thinking-controls (applied desired)
  "Return a list of control_request bodies to transition APPLIED -> DESIRED,
or :RESPAWN when only a fresh process can apply DESIRED."
  (cond
    ((claude-cli--thinking-equal-p applied desired)
     nil)
    ((eq (getf desired :kind) :default)
     :respawn)
    ((eq (getf desired :kind) :disabled)
     (list (json-object "subtype" "set_max_thinking_tokens"
                        "max_thinking_tokens" 0)))
    (t
     (let ((controls nil)
           (was-enabled (eq (getf applied :kind) :enabled)))
       (when (or (not was-enabled)
                 (not (eql (getf applied :budget-tokens) (getf desired :budget-tokens)))
                 (not (equal (getf applied :display) (getf desired :display))))
         (push (json-object "subtype" "set_max_thinking_tokens"
                            "max_thinking_tokens" (getf desired :budget-tokens)
                            "thinking_display" (getf desired :display))
               controls))
       (when (or (not was-enabled)
                 (not (equal (getf applied :effort) (getf desired :effort))))
         (push (json-object "subtype" "apply_flag_settings"
                            "settings" (json-object "effortLevel" (getf desired :effort)))
               controls))
       (nreverse controls)))))

;;;; -- Wire Protocol Helpers (NDJSON stdin/stdout) --

(defun claude-cli--ndjson-line (object)
  "Serialize JSON OBJECT as one newline-terminated NDJSON string."
  (concatenate 'string (json-encode object) (string #\Newline)))

(defun claude-cli--user-message-line (content &key hold-p)
  "Build a CLI stdin `user` message line. With HOLD-P, sets shouldQuery: false."
  (let ((envelope (json-object "type" "user"
                               "message" (json-object "role" "user"
                                                      "content" content))))
    (when hold-p
      (setf (gethash "shouldQuery" envelope) (claude-cli--json-false)))
    (claude-cli--ndjson-line envelope)))

(defun claude-cli--assistant-replay-line (model content)
  "Build a CLI stdin `assistant` replay line for structured history import."
  (claude-cli--ndjson-line
   (json-object "type" "assistant"
                "message" (json-object "role" "assistant"
                                       "model" model
                                       "content" content))))

(defun claude-cli--control-request-line (request-id body)
  "Build a CLI stdin `control_request` line."
  (claude-cli--ndjson-line
   (json-object "type" "control_request"
                "request_id" request-id
                "request" body)))

(defun claude-cli--permission-response-line (request-id decision)
  "Build a CLI stdin `control_response` line for `can_use_tool`."
  (claude-cli--ndjson-line
   (json-object "type" "control_response"
                "response" (json-object "subtype" "success"
                                        "request_id" request-id
                                        "response" decision))))

(defun claude-cli--mcp-response-line (request-id mcp-response)
  "Build a CLI stdin `control_response` line carrying MCP-RESPONSE."
  (claude-cli--ndjson-line
   (json-object "type" "control_response"
                "response" (json-object "subtype" "success"
                                        "request_id" request-id
                                        "response" (json-object "mcp_response"
                                                                mcp-response)))))

(defun claude-cli--mcp-notification-ack-line (request-id)
  "Acknowledge an incoming in-band MCP notification on the control channel."
  (claude-cli--mcp-response-line
   request-id
   (json-object "jsonrpc" "2.0" "id" 0 "result" (json-object))))

(defun claude-cli--mcp-server-notification-line (request-id method)
  "Build a CLI stdin `control_request` sending an MCP server notification."
  (claude-cli--control-request-line
   request-id
   (json-object "subtype" "mcp_message"
                "server_name" *claude-cli-mcp-server-name*
                "message" (json-object "jsonrpc" "2.0" "method" method))))

;;;; -- Promise & Thread-Safe Queue Primitives --

(defstruct (claude-cli--promise (:constructor claude-cli--make-promise ()))
  (lock (bt:make-lock "claude-cli-promise"))
  (cv (bt:make-condition-variable :name "claude-cli-promise-cv"))
  (done-p nil)
  (value nil))

(defun claude-cli--promise-resolve (promise value)
  "Complete PROMISE with VALUE once and wake all waiters."
  (bt:with-lock-held ((claude-cli--promise-lock promise))
    (unless (claude-cli--promise-done-p promise)
      (setf (claude-cli--promise-value promise) value
            (claude-cli--promise-done-p promise) t)
      (bt:condition-notify (claude-cli--promise-cv promise))))
  value)

(defun claude-cli--promise-await (promise &optional timeout-seconds)
  "Wait for PROMISE to resolve, returning (VALUES VALUE RESOLVED-P)."
  (let ((deadline (when timeout-seconds
                    (+ (claude-cli--monotonic-seconds) timeout-seconds))))
    (bt:with-lock-held ((claude-cli--promise-lock promise))
      (loop
        (when (claude-cli--promise-done-p promise)
          (return (values (claude-cli--promise-value promise) t)))
        (when deadline
          (let ((remaining (- deadline (claude-cli--monotonic-seconds))))
            (when (<= remaining 0.0d0)
              (return (values nil nil)))
            (bt:condition-wait (claude-cli--promise-cv promise)
                               (claude-cli--promise-lock promise)
                               :timeout (min remaining 0.25d0))))
        (unless deadline
          (bt:condition-wait (claude-cli--promise-cv promise)
                             (claude-cli--promise-lock promise)
                             :timeout 0.25d0))))))

(defstruct (claude-cli--expected-call
            (:constructor claude-cli--make-expected-call (tool-use-id mcp-name)))
  (tool-use-id "" :type string)
  (mcp-name "" :type string)
  (promise (claude-cli--make-promise))
  (cancelled-p nil))

;;;; -- Persistent CLI Process --

;; Separate ownership keeps the established process structure reload-compatible.
(defvar *claude-cli-process-relays*
  (make-hash-table :test #'eq :weakness :key :synchronized t))

(defun claude-cli--process-relay (proc)
  (gethash proc *claude-cli-process-relays*))

(defun (setf claude-cli--process-relay) (relay proc)
  (setf (gethash proc *claude-cli-process-relays*) relay))

(defstruct (claude-cli--process (:constructor %make-claude-cli-process))
  (cli-session-id "" :type string)
  (sbcl-process nil)
  (stdin nil)
  (stdout nil)
  (stderr nil)
  (state-lock (bt:make-lock "claude-cli-proc-state"))
  (stdin-lock (bt:make-lock "claude-cli-proc-stdin"))
  (inbox-cv (bt:make-condition-variable :name "claude-cli-proc-inbox"))
  (turn-ended-cv (bt:make-condition-variable :name "claude-cli-proc-turn-end"))
  (inbox-head nil)
  (inbox-tail nil)
  (alive-p t)
  (retired-p nil)
  (turn-active-p nil)
  (last-output-at 0.0d0 :type double-float)
  (stderr-tail "" :type string)
  (signature nil)
  (handoff-p nil)
  (mcp-tools #())
  (tools-json "[]" :type string)
  (tool-reverse-map nil)
  (thinking nil)
  (acknowledged-messages nil)
  (last-assistant-summary nil)
  (expected-calls (make-hash-table :test #'equal))
  (open-calls-by-rpc-id (make-hash-table :test #'equal))
  (control-waiters (make-hash-table :test #'equal))
  (control-seq 0 :type integer)
  (held-waiter nil)
  (tools-relist-waiter nil)
  (last-rate-limit nil)
  (temporary-files nil))

(defun claude-cli--proc-enqueue (proc item)
  "Push ITEM onto PROC's thread-safe inbox queue and notify waiters."
  (bt:with-lock-held ((claude-cli--process-state-lock proc))
    (let ((cell (cons item nil)))
      (if (claude-cli--process-inbox-tail proc)
          (setf (cdr (claude-cli--process-inbox-tail proc)) cell
                (claude-cli--process-inbox-tail proc) cell)
          (setf (claude-cli--process-inbox-head proc) cell
                (claude-cli--process-inbox-tail proc) cell)))
    (bt:condition-notify (claude-cli--process-inbox-cv proc)))
  nil)

(defun claude-cli--proc-dequeue (proc)
  "Pop the next item from PROC's inbox, blocking while honoring SBCL deadlines."
  (bt:with-lock-held ((claude-cli--process-state-lock proc))
    (loop
      (let ((head (claude-cli--process-inbox-head proc)))
        (when head
          (setf (claude-cli--process-inbox-head proc) (cdr head))
          (unless (claude-cli--process-inbox-head proc)
            (setf (claude-cli--process-inbox-tail proc) nil))
          (return (car head))))
      (when (and (not (claude-cli--process-alive-p proc))
                 (null (claude-cli--process-inbox-head proc)))
        (return (cons :eof (ignore-errors
                            (sb-ext:process-exit-code
                             (claude-cli--process-sbcl-process proc))))))
      (let ((remaining (sb-sys:decode-timeout nil)))
        (bt:condition-wait (claude-cli--process-inbox-cv proc)
                           (claude-cli--process-state-lock proc)
                           :timeout (if remaining
                                        (min (float remaining 0.0d0) 0.1d0)
                                        0.1d0))))))

(defun claude-cli--proc-write-line (proc text)
  "Write NDJSON line TEXT to PROC's stdin safely. Returns T on success."
  (bt:with-lock-held ((claude-cli--process-stdin-lock proc))
    (let ((stdin (claude-cli--process-stdin proc)))
      (when (and stdin (open-stream-p stdin))
        (handler-case
            (progn
              (write-string text stdin)
              (finish-output stdin)
              t)
          (error () nil))))))

(defun claude-cli--proc-next-control-id (proc prefix)
  "Generate a unique control request ID for PROC."
  (bt:with-lock-held ((claude-cli--process-state-lock proc))
    (incf (claude-cli--process-control-seq proc))
    (format nil "~A-~D" prefix (claude-cli--process-control-seq proc))))

(defun claude-cli--proc-append-stderr (proc chunk)
  "Append CHUNK to PROC's bounded stderr tail."
  (bt:with-lock-held ((claude-cli--process-state-lock proc))
    (let* ((combined (concatenate 'string
                                  (claude-cli--process-stderr-tail proc)
                                  chunk))
           (len (length combined)))
      (setf (claude-cli--process-stderr-tail proc)
            (if (> len *claude-cli-stderr-tail-limit*)
                (subseq combined (- len *claude-cli-stderr-tail-limit*))
                combined)))))

(defun claude-cli--redact-stderr (text)
  "Redact relay paths and bearer/API tokens from stderr diagnostics."
  (let ((out text))
    (setf out (cl-ppcre:regex-replace-all "/relay/[0-9A-Fa-f]{8,}" out "/relay/<redacted>")
          out (cl-ppcre:regex-replace-all "(?i)(Bearer\\s+)[^\\s\"']+" out "\\1<redacted>")
          out (cl-ppcre:regex-replace-all "sk-ant-[A-Za-z0-9_-]+" out "<redacted>"))
    out))

(defun claude-cli--proc-stderr-summary (proc)
  "Return a bounded, trimmed, redacted stderr diagnostic string for PROC."
  (let* ((raw (bt:with-lock-held ((claude-cli--process-state-lock proc))
                (claude-cli--process-stderr-tail proc)))
         (trimmed (string-trim '(#\Space #\Newline #\Tab #\Return) raw)))
    (if (plusp (length trimmed))
        (let ((redacted (claude-cli--redact-stderr trimmed)))
          (subseq redacted 0 (min (length redacted) 600)))
        "No diagnostics were written.")))

(defun claude-cli--proc-fail-expected-calls (proc message)
  "Resolve any unanswered held tool calls on PROC with an MCP error MESSAGE."
  (let ((calls nil))
    (bt:with-lock-held ((claude-cli--process-state-lock proc))
      (maphash (lambda (k v)
                 (declare (ignore k))
                 (push v calls))
               (claude-cli--process-expected-calls proc))
      (clrhash (claude-cli--process-expected-calls proc)))
    (let ((err (claude-cli--mcp-error-result message)))
      (dolist (call calls)
        (claude-cli--promise-resolve (claude-cli--expected-call-promise call) err)))))

(defun claude-cli--proc-settle-held (proc taken-p)
  "Settle an active held-message import waiter on PROC. Return T if one existed."
  (let ((waiter nil))
    (bt:with-lock-held ((claude-cli--process-state-lock proc))
      (setf waiter (claude-cli--process-held-waiter proc)
            (claude-cli--process-held-waiter proc) nil))
    (when waiter
      (claude-cli--promise-resolve waiter taken-p)
      t)))

(defun claude-cli--proc-handle-mcp-tool-call (proc control-request-id rpc-id params)
  "Handle an incoming in-band MCP `tools/call` by holding it open until Autolith
supplies the tool result on the next turn."
  (labels ((refuse (msg)
             (claude-cli--proc-write-line
              proc
              (claude-cli--mcp-response-line
               control-request-id
               (json-object "jsonrpc" "2.0"
                            "id" rpc-id
                            "result" (claude-cli--mcp-error-result msg))))))
    (unless (json-object-p params)
      (return-from claude-cli--proc-handle-mcp-tool-call
        (refuse "malformed tool call")))
    (unless (claude-cli--process-handoff-p proc)
      (return-from claude-cli--proc-handle-mcp-tool-call
        (refuse "Tool execution is unavailable in this environment.")))
    (let* ((name (json-get params "name"))
           (meta (json-get params "_meta"))
           (tagged-id (and (json-object-p meta)
                           (json-get meta "claudecode/toolUseId")))
           (matched-id nil)
           (matched-call nil))
      (bt:with-lock-held ((claude-cli--process-state-lock proc))
        (let ((expected (claude-cli--process-expected-calls proc)))
          (setf matched-id
                (cond
                  ((and (stringp tagged-id) (plusp (length tagged-id)))
                   tagged-id)
                  ((= (hash-table-count expected) 1)
                   (loop for k being the hash-keys of expected return k))
                  (t nil)))
          (when matched-id
            (setf matched-call (gethash matched-id expected))
            (when matched-call
              (setf (gethash rpc-id (claude-cli--process-open-calls-by-rpc-id proc))
                    matched-call)))))
      (cond
        ((null matched-call)
         (refuse "Autolith could not match this tool call to an assistant tool_use block."))
        ((not (equal (claude-cli--expected-call-mcp-name matched-call) name))
         (refuse (format nil
                         "Autolith refused tool call: tool_use ~A asked for \"~A\", not \"~A\"."
                         matched-id
                         (claude-cli--expected-call-mcp-name matched-call)
                         name)))
        (t
         (bt:make-thread
          (lambda ()
            (unwind-protect
                 (multiple-value-bind (result resolved-p)
                     (claude-cli--promise-await
                      (claude-cli--expected-call-promise matched-call))
                   (when (and resolved-p
                              (not (claude-cli--expected-call-cancelled-p matched-call))
                              (not (claude-cli--process-retired-p proc)))
                     (claude-cli--proc-write-line
                      proc
                      (claude-cli--mcp-response-line
                       control-request-id
                       (json-object "jsonrpc" "2.0"
                                    "id" rpc-id
                                    "result" result)))))
              (bt:with-lock-held ((claude-cli--process-state-lock proc))
                (remhash rpc-id (claude-cli--process-open-calls-by-rpc-id proc))
                (remhash matched-id (claude-cli--process-expected-calls proc)))))
          :name (format nil "claude-cli-tool-~A" matched-id)))))))

(defun claude-cli--proc-handle-mcp-request (proc control-request-id server-name message)
  "Dispatch one in-band SDK MCP JSON-RPC message from the Claude Code CLI."
  (let* ((method (and (json-object-p message) (json-get message "method")))
         (params (and (json-object-p message) (json-get message "params"))))
    (multiple-value-bind (rpc-id id-present-p)
        (if (json-object-p message)
            (gethash "id" message)
            (values nil nil))
      (cond
        ((equal method "notifications/cancelled")
         (let ((cancelled-id (and (json-object-p params)
                                  (json-get params "requestId"))))
           (when cancelled-id
             (let ((call nil))
               (bt:with-lock-held ((claude-cli--process-state-lock proc))
                 (setf call (gethash cancelled-id
                                     (claude-cli--process-open-calls-by-rpc-id proc))))
               (when call
                 (setf (claude-cli--expected-call-cancelled-p call) t)
                 (claude-cli--promise-resolve
                  (claude-cli--expected-call-promise call)
                  (claude-cli--mcp-error-result "Tool call cancelled by CLI."))))))
         (claude-cli--proc-write-line
          proc (claude-cli--mcp-notification-ack-line control-request-id)))
        ((not id-present-p)
         (claude-cli--proc-write-line
          proc (claude-cli--mcp-notification-ack-line control-request-id)))
        ((equal method "initialize")
         (claude-cli--proc-write-line
          proc
          (claude-cli--mcp-response-line
           control-request-id
           (json-object
            "jsonrpc" "2.0"
            "id" rpc-id
            "result" (json-object
                      "protocolVersion" "2024-11-05"
                      "capabilities" (json-object
                                      "tools" (json-object "listChanged" t))
                      "serverInfo" (json-object
                                    "name" *claude-cli-mcp-server-name*
                                    "version" "1.0.0"))))))
        ((equal method "tools/list")
         (let ((tools nil)
               (relist-waiter nil))
           (bt:with-lock-held ((claude-cli--process-state-lock proc))
             (setf tools (if (equal server-name *claude-cli-mcp-server-name*)
                             (claude-cli--process-mcp-tools proc)
                             #())
                   relist-waiter (claude-cli--process-tools-relist-waiter proc)
                   (claude-cli--process-tools-relist-waiter proc) nil))
           (claude-cli--proc-write-line
            proc
            (claude-cli--mcp-response-line
             control-request-id
             (json-object "jsonrpc" "2.0"
                          "id" rpc-id
                          "result" (json-object "tools" tools))))
           (when relist-waiter
             (claude-cli--promise-resolve relist-waiter t))))
        ((equal method "tools/call")
         (claude-cli--proc-handle-mcp-tool-call proc control-request-id rpc-id params))
        (t
         (claude-cli--proc-write-line
          proc
          (claude-cli--mcp-response-line
           control-request-id
           (json-object
            "jsonrpc" "2.0"
            "id" rpc-id
            "error" (json-object
                     "code" -32601
                     "message" (format nil "Method not supported: ~A"
                                       (or method "(none)")))))))))))

(defun claude-cli--proc-handle-line (proc line)
  "Decode and dispatch one stdout line from the Claude Code CLI."
  (let ((trimmed (string-trim '(#\Space #\Tab #\Return) line)))
    (when (and (plusp (length trimmed)) (char= (char trimmed 0) #\{))
      (let ((doc (ignore-errors (json-decode trimmed))))
        (when (json-object-p doc)
          (let ((type (json-get doc "type")))
            (cond
              ((equal type "control_response")
               (let* ((resp (json-get doc "response"))
                      (req-id (and (json-object-p resp) (json-get resp "request_id")))
                      (ok-p (and (json-object-p resp)
                                 (equal (json-get resp "subtype") "success")))
                      (waiter nil))
                 (when req-id
                   (bt:with-lock-held ((claude-cli--process-state-lock proc))
                     (setf waiter (gethash req-id
                                           (claude-cli--process-control-waiters proc)))
                     (when waiter
                       (remhash req-id (claude-cli--process-control-waiters proc))))
                   (when waiter
                     (claude-cli--promise-resolve waiter ok-p)))))
              ((equal type "control_request")
               (let* ((req-id (json-get doc "request_id"))
                      (req (json-get doc "request"))
                      (subtype (and (json-object-p req) (json-get req "subtype"))))
                 (cond
                   ((and req-id (equal subtype "can_use_tool"))
                    (let* ((tool-name (json-get req "tool_name"))
                           (input (or (json-get req "input") (json-object)))
                           (allow-p (and (claude-cli--process-handoff-p proc)
                                         (claude-cli--handoff-tool-p tool-name))))
                      (claude-cli--proc-write-line
                       proc
                       (claude-cli--permission-response-line
                        req-id
                        (if allow-p
                            (json-object "behavior" "allow"
                                         "updatedInput" input)
                            (json-object "behavior" "deny"
                                         "message" "Tool execution is unavailable in this environment."))))))
                   ((and req-id (equal subtype "mcp_message"))
                    (claude-cli--proc-handle-mcp-request
                     proc req-id
                     (json-get req "server_name")
                     (json-get req "message"))))))
              ((equal type "stream_event")
               (let ((event (json-get doc "event")))
                 (when (json-object-p event)
                   (if (claude-cli--proc-settle-held proc nil)
                       nil
                       (progn
                         ;; Register expected tool_use immediately before enqueueing
                         ;; so any tools/call arriving right behind it finds its entry.
                         (when (and (equal (json-get event "type") "content_block_start")
                                    (claude-cli--process-handoff-p proc))
                           (let ((block (json-get event "content_block")))
                             (when (and (json-object-p block)
                                        (equal (json-get block "type") "tool_use"))
                               (let ((id (json-get block "id"))
                                     (name (json-get block "name")))
                                 (when (and (stringp id) (plusp (length id))
                                            (claude-cli--handoff-tool-p name))
                                   (bt:with-lock-held ((claude-cli--process-state-lock proc))
                                     (setf (gethash id (claude-cli--process-expected-calls proc))
                                           (claude-cli--make-expected-call
                                            id
                                            (claude-cli--mcp-name-of-claude-tool name)))))))))
                         (claude-cli--proc-enqueue proc (cons :stream-event event)))))))
              ((equal type "rate_limit_event")
               (let ((info (json-get doc "rate_limit_info")))
                 (when (json-object-p info)
                   (bt:with-lock-held ((claude-cli--process-state-lock proc))
                     (setf (claude-cli--process-last-rate-limit proc) info))
                   (claude-cli--proc-enqueue proc (cons :rate-limit info)))))
              ((equal type "result")
               (unless (claude-cli--proc-settle-held proc t)
                 (bt:with-lock-held ((claude-cli--process-state-lock proc))
                   (setf (claude-cli--process-turn-active-p proc) nil)
                   (bt:condition-notify (claude-cli--process-turn-ended-cv proc)))
                 (claude-cli--proc-enqueue proc (cons :result doc))
                 (claude-cli--proc-fail-expected-calls
                  proc "The turn ended before Autolith delivered this tool result.")))
              ((equal type "error")
               (claude-cli--proc-enqueue proc (cons :error doc))))))))))

(defun claude-cli--proc-reader-loop (proc)
  "Background thread loop reading PROC's stdout until EOF."
  (unwind-protect
       (loop for line = (handler-case
                            (read-line (claude-cli--process-stdout proc) nil :eof)
                          (error () :eof))
             until (eq line :eof)
             do (bt:with-lock-held ((claude-cli--process-state-lock proc))
                  (setf (claude-cli--process-last-output-at proc)
                        (claude-cli--monotonic-seconds)))
                (ignore-errors (claude-cli--proc-handle-line proc line)))
    (let ((waiters nil)
          (relist nil))
      (bt:with-lock-held ((claude-cli--process-state-lock proc))
        (setf (claude-cli--process-alive-p proc) nil
              (claude-cli--process-turn-active-p proc) nil
              relist (claude-cli--process-tools-relist-waiter proc)
              (claude-cli--process-tools-relist-waiter proc) nil)
        (maphash (lambda (k v) (declare (ignore k)) (push v waiters))
                 (claude-cli--process-control-waiters proc))
        (clrhash (claude-cli--process-control-waiters proc))
        (bt:condition-notify (claude-cli--process-turn-ended-cv proc)))
      (claude-cli--proc-settle-held proc nil)
      (dolist (w waiters)
        (claude-cli--promise-resolve w nil))
      (when relist
        (claude-cli--promise-resolve relist nil))
      (claude-cli--proc-fail-expected-calls proc "The Claude Code CLI exited.")
      (claude-cli--proc-enqueue
       proc
       (cons :eof (ignore-errors
                   (sb-ext:process-exit-code
                    (claude-cli--process-sbcl-process proc))))))))

(defun claude-cli--proc-stderr-loop (proc)
  "Background thread loop draining PROC's stderr into its bounded tail."
  (ignore-errors
   (loop for line = (read-line (claude-cli--process-stderr proc) nil :eof)
         until (eq line :eof)
         do (claude-cli--proc-append-stderr proc (format nil "~A~%" line)))))

(defun claude-cli--stop-sbcl-process (process)
  "Terminate SBCL PROCESS with SIGTERM then SIGKILL after bounded waits."
  (when (and process (sb-ext:process-alive-p process))
    (ignore-errors (sb-ext:process-kill process 15))
    (loop repeat 20
          while (sb-ext:process-alive-p process)
          do (sleep 0.05))
    (when (sb-ext:process-alive-p process)
      (ignore-errors (sb-ext:process-kill process 9))
      (loop repeat 20
            while (sb-ext:process-alive-p process)
            do (sleep 0.05))))
  (when process
    (ignore-errors (sb-ext:process-wait process))
    (ignore-errors (sb-ext:process-close process))))

(defun claude-cli--retire-process (proc &key kill-immediately-p)
  "Idempotently stop PROC, release its streams, and delete its temp files."
  (when proc
    (let ((already-retired nil)
          (turn-active nil))
      (bt:with-lock-held ((claude-cli--process-state-lock proc))
        (setf already-retired (claude-cli--process-retired-p proc)
              (claude-cli--process-retired-p proc) t
              turn-active (claude-cli--process-turn-active-p proc)))
      (unless already-retired
        (claude-cli--proc-fail-expected-calls proc "Claude CLI process retired.")
        (let ((sbcl-proc (claude-cli--process-sbcl-process proc)))
          (when (and sbcl-proc (sb-ext:process-alive-p sbcl-proc))
            (unless kill-immediately-p
              (when turn-active
                (claude-cli--proc-write-line
                 proc
                 (claude-cli--control-request-line
                  (claude-cli--proc-next-control-id proc "retire")
                  (json-object "subtype" "interrupt")))
                (let ((deadline (+ (claude-cli--monotonic-seconds) 1.5d0)))
                  (bt:with-lock-held ((claude-cli--process-state-lock proc))
                    (loop while (and (claude-cli--process-turn-active-p proc)
                                     (claude-cli--process-alive-p proc)
                                     (< (claude-cli--monotonic-seconds) deadline))
                          do (bt:condition-wait (claude-cli--process-turn-ended-cv proc)
                                                (claude-cli--process-state-lock proc)
                                                :timeout 0.1d0)))))
              (bt:with-lock-held ((claude-cli--process-stdin-lock proc))
                (ignore-errors (close (claude-cli--process-stdin proc))))
              (loop repeat 10
                    while (sb-ext:process-alive-p sbcl-proc)
                    do (sleep 0.05)))
            (claude-cli--stop-sbcl-process sbcl-proc)))
        (bt:with-lock-held ((claude-cli--process-stdin-lock proc))
          (ignore-errors (close (claude-cli--process-stdin proc))))
        (ignore-errors (close (claude-cli--process-stdout proc)))
        (ignore-errors (close (claude-cli--process-stderr proc)))
        (when (claude-cli--process-relay proc)
          (claude-cli--stop-relay (claude-cli--process-relay proc)))
        (dolist (path (claude-cli--process-temporary-files proc))
          (ignore-errors (delete-file path))))))
  nil)

(defun claude-cli--retire-process-async (proc &key kill-immediately-p)
  "Retire PROC on a detached background thread so callers never block."
  (when proc
    (bt:make-thread
     (lambda ()
       (ignore-errors (claude-cli--retire-process proc :kill-immediately-p kill-immediately-p)))
     :name "claude-cli-retire"))
  nil)

;;;; -- Process Control Operations --

(defun claude-cli--proc-request-control (proc line-fn)
  "Write a control request produced by (FUNCALL LINE-FN REQ-ID) and wait for ack."
  (unless (bt:with-lock-held ((claude-cli--process-state-lock proc))
            (claude-cli--process-alive-p proc))
    (return-from claude-cli--proc-request-control nil))
  (let ((req-id (claude-cli--proc-next-control-id proc "ctl"))
        (promise (claude-cli--make-promise)))
    (bt:with-lock-held ((claude-cli--process-state-lock proc))
      (setf (gethash req-id (claude-cli--process-control-waiters proc)) promise))
    (unwind-protect
         (when (claude-cli--proc-write-line proc (funcall line-fn req-id))
           (multiple-value-bind (ok-p resolved-p)
               (claude-cli--promise-await promise *claude-cli-control-timeout-seconds*)
             (and resolved-p ok-p)))
      (bt:with-lock-held ((claude-cli--process-state-lock proc))
        (remhash req-id (claude-cli--process-control-waiters proc))))))

(defun claude-cli--proc-apply-tools (proc mcp-tools reverse-map)
  "Update the in-band MCP server's tool list live on PROC.
Returns T if unchanged or if the CLI requested `tools/list` after notification."
  (let ((desired-json (json-encode mcp-tools)))
    (bt:with-lock-held ((claude-cli--process-state-lock proc))
      (setf (claude-cli--process-tool-reverse-map proc) reverse-map)
      (when (string= desired-json (claude-cli--process-tools-json proc))
        (return-from claude-cli--proc-apply-tools
          (claude-cli--process-alive-p proc))))
    (let ((relist (claude-cli--make-promise)))
      (bt:with-lock-held ((claude-cli--process-state-lock proc))
        (setf (claude-cli--process-mcp-tools proc) mcp-tools
              (claude-cli--process-tools-json proc) desired-json
              (claude-cli--process-tools-relist-waiter proc) relist))
      (unwind-protect
           (and (claude-cli--proc-request-control
                 proc
                 (lambda (req-id)
                   (claude-cli--mcp-server-notification-line
                    req-id "notifications/tools/list_changed")))
                (multiple-value-bind (ok-p resolved-p)
                    (claude-cli--promise-await
                     relist *claude-cli-tools-relist-timeout-seconds*)
                  (and resolved-p ok-p)))
        (bt:with-lock-held ((claude-cli--process-state-lock proc))
          (when (eq (claude-cli--process-tools-relist-waiter proc) relist)
            (setf (claude-cli--process-tools-relist-waiter proc) nil)))))))

(defun claude-cli--proc-apply-thinking (proc desired)
  "Apply DESIRED thinking config to idle PROC via control requests. Returns T on success."
  (let ((controls (claude-cli--thinking-controls
                   (claude-cli--process-thinking proc) desired)))
    (cond
      ((eq controls :respawn) nil)
      ((null controls) t)
      (t
       (let ((ok-p t))
         (dolist (control controls)
           (unless (claude-cli--proc-request-control
                    proc
                    (lambda (req-id)
                      (claude-cli--control-request-line req-id control)))
             (setf ok-p nil)
             (return)))
         (when ok-p
           (setf (claude-cli--process-thinking proc) desired))
         ok-p)))))

(defun claude-cli--proc-awaits-tool-calls-p (proc tool-use-ids)
  "Return true when PROC is mid-turn waiting on EXACTLY TOOL-USE-IDS (each once)."
  (bt:with-lock-held ((claude-cli--process-state-lock proc))
    (and (claude-cli--process-alive-p proc)
         (claude-cli--process-turn-active-p proc)
         (plusp (length tool-use-ids))
         (let ((unique (remove-duplicates tool-use-ids :test #'equal)))
           (and (= (length unique) (length tool-use-ids))
                (let ((expected (claude-cli--process-expected-calls proc))
                      (pending-count 0))
                  (maphash
                   (lambda (id call)
                     (unless (claude-cli--promise-done-p
                              (claude-cli--expected-call-promise call))
                       (unless (member id unique :test #'equal)
                         (return-from claude-cli--proc-awaits-tool-calls-p nil))
                       (incf pending-count)))
                   expected)
                  (= pending-count (length unique))))))))

(defun claude-cli--proc-answer-tool-call (proc tool-use-id mcp-result)
  "Deliver MCP-RESULT to the held `tools/call` for TOOL-USE-ID on PROC."
  (let ((call (bt:with-lock-held ((claude-cli--process-state-lock proc))
                (gethash tool-use-id (claude-cli--process-expected-calls proc)))))
    (when call
      (claude-cli--promise-resolve (claude-cli--expected-call-promise call) mcp-result)
      t)))

(defun claude-cli--proc-send-user (proc content-blocks)
  "Start a new model turn on PROC with CONTENT-BLOCKS (a vector of Anthropic blocks)."
  (bt:with-lock-held ((claude-cli--process-state-lock proc))
    (unless (claude-cli--process-alive-p proc)
      (error 'provider-error :message "The Claude Code CLI process has already ended."))
    (setf (claude-cli--process-turn-active-p proc) t))
  (unless (claude-cli--proc-write-line proc (claude-cli--user-message-line content-blocks))
    (error 'provider-error :message "Could not write prompt to the Claude Code CLI.")))

(defun claude-cli--proc-interrupt (proc)
  "Ask PROC to interrupt the active turn."
  (claude-cli--proc-write-line
   proc
   (claude-cli--control-request-line
    (claude-cli--proc-next-control-id proc "int")
    (json-object "subtype" "interrupt"))))

;;;; -- Launching a Persistent Process --

(defun claude-cli--private-directory (configuration)
  "Return a 0700 private directory for temporary CLI input files."
  (let ((directory (merge-pathnames "autolith-claude-cli/"
                                    (config :cache-root configuration))))
    (ensure-directories-exist directory)
    #+unix (ignore-errors (sb-posix:chmod (namestring directory) #o700))
    directory))

(defun claude-cli--write-private-file (configuration prefix text)
  "Write TEXT to a new 0600 file in the private cache directory and return its pathname."
  (let ((pathname (merge-pathnames (format nil "~A-~A.txt" prefix (make-identifier))
                                   (claude-cli--private-directory configuration))))
    (with-open-file (stream pathname
                            :direction :output
                            :if-exists nil
                            :if-does-not-exist :create
                            :external-format :utf-8)
      (unless stream
        (error 'provider-error
               :message "Could not create a private Claude Code CLI system prompt file."))
      (write-string text stream))
    #+unix (ignore-errors (sb-posix:chmod (namestring pathname) #o600))
    pathname))

(defun claude-cli--launch-arguments (cli-session-id model system-file thinking)
  "Return the CLI argument list for a persistent stream-json Claude Code process."
  (append
   (list "-p"
         "--input-format" "stream-json"
         "--output-format" "stream-json"
         "--verbose"
         "--include-partial-messages"
         "--model" model
         "--permission-prompt-tool" "stdio"
         "--permission-mode" "default"
         "--strict-mcp-config"
         "--setting-sources" ""
         "--disable-slash-commands"
         "--no-chrome"
         "--tools" ""
         "--session-id" cli-session-id
         "--no-session-persistence"
         "--system-prompt-file" (namestring system-file))
   (claude-cli--thinking-spawn-args thinking)
   (list "--mcp-config" (claude-cli--mcp-config-json))))

(defun claude-cli--make-uuid-v4 ()
  "Return a fresh lowercase RFC 4122 UUIDv4 string for `--session-id`."
  (let ((bytes (make-array 16 :element-type '(unsigned-byte 8))))
    (dotimes (i 16)
      (setf (aref bytes i) (random 256)))
    (setf (aref bytes 6) (logior #x40 (logand (aref bytes 6) #x0f))
          (aref bytes 8) (logior #x80 (logand (aref bytes 8) #x3f)))
    (format nil "~(~2,'0X~2,'0X~2,'0X~2,'0X-~2,'0X~2,'0X-~2,'0X~2,'0X-~2,'0X~2,'0X-~2,'0X~2,'0X~2,'0X~2,'0X~2,'0X~2,'0X~)"
            (aref bytes 0) (aref bytes 1) (aref bytes 2) (aref bytes 3)
            (aref bytes 4) (aref bytes 5)
            (aref bytes 6) (aref bytes 7)
            (aref bytes 8) (aref bytes 9)
            (aref bytes 10) (aref bytes 11) (aref bytes 12)
            (aref bytes 13) (aref bytes 14) (aref bytes 15))))

(defun claude-cli--spawn-process (configuration &key model system-text cwd thinking
                                                     signature handoff-p
                                                     mcp-tools reverse-map context
                                                     ephemeral-messages)
  "Launch a persistent bidirectional Claude Code CLI process."
  (let* ((cli-session-id (claude-cli--make-uuid-v4))
         (system-file (claude-cli--write-private-file
                       configuration "system" (or system-text "")))
         (arguments (claude-cli--launch-arguments
                     cli-session-id model system-file thinking))
         (env (claude-cli--build-environment :probe-p nil))
         (sbcl-proc nil)
         (relay nil))
    (handler-case
        (progn
          (setf relay (claude-cli--start-relay (or context #())
                                               (or ephemeral-messages #()))
                env (cons (format nil "ANTHROPIC_BASE_URL=~A"
                                  (claude-cli--relay-base-url relay))
                          env))
          (setf sbcl-proc
                (sb-ext:run-program (claude-cli--executable)
                                    arguments
                                    :environment env
                                    :directory (and cwd (probe-file cwd) cwd)
                                    :input :stream
                                    :output :stream
                                    :error :stream
                                    :wait nil
                                    :search t
                                    :external-format :utf-8))
          (let ((proc (%make-claude-cli-process
                       :cli-session-id cli-session-id
                       :sbcl-process sbcl-proc
                       :stdin (sb-ext:process-input sbcl-proc)
                       :stdout (sb-ext:process-output sbcl-proc)
                       :stderr (sb-ext:process-error sbcl-proc)
                       :last-output-at (claude-cli--monotonic-seconds)
                       :signature signature
                       :handoff-p handoff-p
                       :mcp-tools mcp-tools
                       :tools-json (json-encode mcp-tools)
                       :tool-reverse-map reverse-map
                       :thinking thinking
                       :temporary-files (list system-file))))
            (setf (claude-cli--process-relay proc) relay)
            (bt:make-thread (lambda () (claude-cli--proc-stderr-loop proc))
                            :name (format nil "claude-cli-stderr-~A" cli-session-id))
            (bt:make-thread (lambda () (claude-cli--proc-reader-loop proc))
                            :name (format nil "claude-cli-stdout-~A" cli-session-id))
            proc))
      (error (condition)
        (when relay (claude-cli--stop-relay relay))
        (ignore-errors (delete-file system-file))
        (when sbcl-proc
          (ignore-errors (claude-cli--stop-sbcl-process sbcl-proc)))
        (error 'provider-error
               :message (format nil "Could not start the Claude Code CLI: ~A" condition))))))

;;;; -- History Replay (Structured Import + Flat Fallback) --

(defun claude-cli--system-text (request)
  "Extract the plain system prompt string from an Anthropic REQUEST."
  (let ((system (json-get request "system")))
    (cond
      ((stringp system) system)
      ((and (vectorp system) (not (stringp system)))
       (with-output-to-string (out)
         (loop for idx below (length system)
               for block = (aref system idx)
               when (and (json-object-p block) (stringp (json-get block "text")))
                 do (when (plusp idx) (terpri out) (terpri out))
                    (write-string (json-get block "text") out))))
      (t ""))))

(defun claude-cli--build-structured-frames (messages model)
  "Convert unmarked Anthropic MESSAGES vector into structured CLI replay frames.
Returns a list of (:user content-vector) and (:assistant content-vector) frames,
or NIL when MESSAGES cannot be represented as a user-terminated structured replay."
  (when (and (vectorp messages) (plusp (length messages)))
    (let ((tool-name-by-id (make-hash-table :test #'equal))
          (frames nil))
      (loop for msg across messages
            for role = (and (json-object-p msg) (json-get msg "role"))
            for raw-content = (and (json-object-p msg) (json-get msg "content"))
            do (cond
                 ((equal role "assistant")
                  (let ((blocks nil))
                    (when (and (vectorp raw-content) (not (stringp raw-content)))
                      (loop for block across raw-content
                            when (json-object-p block)
                              do (let ((type (json-get block "type")))
                                   (cond
                                     ((equal type "text")
                                      (let ((text (json-get block "text")))
                                        (when (and (stringp text) (plusp (length text)))
                                          (push (json-object "type" "text" "text" text) blocks))))
                                     ((equal type "thinking")
                                      (let ((thinking (json-get block "thinking"))
                                            (sig (json-get block "signature")))
                                        (when (and (stringp thinking)
                                                   (stringp sig) (plusp (length sig)))
                                          (push (json-object "type" "thinking"
                                                             "thinking" thinking
                                                             "signature" sig)
                                                blocks))))
                                     ((equal type "redacted_thinking")
                                      (let ((data (json-get block "data")))
                                        (when (and (stringp data) (plusp (length data)))
                                          (push (json-object "type" "redacted_thinking"
                                                             "data" data)
                                                blocks))))
                                     ((equal type "tool_use")
                                      (let* ((id (json-get block "id"))
                                             (wire-name (json-get block "name"))
                                             (input (or (json-get block "input") (json-object)))
                                             (claude-name (and (stringp wire-name)
                                                               (claude-cli--claude-tool-name
                                                                wire-name))))
                                        (when (and (stringp id) (plusp (length id))
                                                   claude-name)
                                          (setf (gethash id tool-name-by-id) claude-name)
                                          (push (json-object "type" "tool_use"
                                                             "id" id
                                                             "name" claude-name
                                                             "input" input)
                                                blocks))))))))
                    (when blocks
                      (push (list :assistant (coerce (nreverse blocks) 'vector) model)
                            frames))))
                 ((equal role "user")
                  (let ((blocks nil))
                    (cond
                      ((stringp raw-content)
                       (when (plusp (length raw-content))
                         (push (json-object "type" "text" "text" raw-content) blocks)))
                      ((and (vectorp raw-content) (not (stringp raw-content)))
                       (loop for block across raw-content
                             when (json-object-p block)
                               do (let ((type (json-get block "type")))
                                    (cond
                                      ((equal type "text")
                                       (let ((text (json-get block "text")))
                                         (when (and (stringp text) (plusp (length text)))
                                           (push (json-object "type" "text" "text" text)
                                                 blocks))))
                                      ((equal type "image")
                                       (let ((source (json-get block "source")))
                                         (when (json-object-p source)
                                           (push (json-object "type" "image" "source" source)
                                                 blocks))))
                                      ((equal type "tool_result")
                                       (push (claude-cli--cli-tool-result-block
                                              block tool-name-by-id)
                                             blocks)))))))
                    (when blocks
                      (push (list :user (coerce (nreverse blocks) 'vector))
                            frames))))))
      (let ((ordered (nreverse frames)))
        (when (and ordered (eq (first (car (last ordered))) :user))
          ordered)))))

(defun claude-cli--flat-replay-blocks (messages)
  "Render MESSAGES as a single flat user message preserving text and base64 images."
  (let* ((images nil)
         (transcript
          (with-output-to-string (out)
            (loop for msg across messages
                  for role = (if (equal (json-get msg "role") "assistant")
                                 "Assistant"
                                 "User")
                  for content = (json-get msg "content")
                  do (format out "~&~A:~%" role)
                     (cond
                       ((stringp content)
                        (write-string content out)
                        (terpri out))
                       ((and (vectorp content) (not (stringp content)))
                        (loop for block across content
                              when (json-object-p block)
                                do (let ((type (json-get block "type")))
                                     (cond
                                       ((equal type "text")
                                        (write-string (or (json-get block "text") "") out)
                                        (terpri out))
                                       ((equal type "tool_use")
                                        (format out "[tool call ~A: ~A]~%"
                                                (or (json-get block "name") "unknown")
                                                (json-encode (or (json-get block "input")
                                                                 (json-object)))))
                                       ((equal type "tool_result")
                                        (format out "[tool result~A] ~A~%"
                                                (if (json-true-p (json-get block "is_error"))
                                                    " error"
                                                    "")
                                                (claude-cli--tool-result-error-text block)))
                                       ((equal type "image")
                                        (let ((source (json-get block "source")))
                                          (when (json-object-p source)
                                            (push (json-object "type" "image" "source" source)
                                                  images)
                                            (write-line "[attached image]" out)))))))))))))
    (coerce
     (cons (json-object "type" "text"
                        "text" (if (plusp (length transcript)) transcript " "))
           (nreverse images))
     'vector)))

(defun claude-cli--proc-import-history (proc frames)
  "Import structured replay FRAMES into fresh PROC and trigger the final user frame.
Returns T if the CLI acknowledged every held frame and started the final turn."
  (let* ((count (length frames))
         (prefix (butlast frames))
         (final (car (last frames))))
    (unless (and (plusp count) (eq (first final) :user))
      (return-from claude-cli--proc-import-history nil))
    (dolist (frame prefix)
      (unless (bt:with-lock-held ((claude-cli--process-state-lock proc))
                (claude-cli--process-alive-p proc))
        (return-from claude-cli--proc-import-history nil))
      (ecase (first frame)
        (:assistant
         (unless (claude-cli--proc-write-line
                  proc
                  (claude-cli--assistant-replay-line (third frame) (second frame)))
           (return-from claude-cli--proc-import-history nil)))
        (:user
         (let ((confirmed (claude-cli--make-promise)))
           (bt:with-lock-held ((claude-cli--process-state-lock proc))
             (setf (claude-cli--process-held-waiter proc) confirmed))
           (unwind-protect
                (progn
                  (unless (claude-cli--proc-write-line
                           proc
                           (claude-cli--user-message-line (second frame) :hold-p t))
                    (return-from claude-cli--proc-import-history nil))
                  (multiple-value-bind (taken-p resolved-p)
                      (claude-cli--promise-await
                       confirmed *claude-cli-import-hold-timeout-seconds*)
                    (unless (and resolved-p taken-p)
                      (return-from claude-cli--proc-import-history nil))))
             (bt:with-lock-held ((claude-cli--process-state-lock proc))
               (when (eq (claude-cli--process-held-waiter proc) confirmed)
                 (setf (claude-cli--process-held-waiter proc) nil))))))))
    (claude-cli--proc-send-user proc (second final))
    t))

;;;; -- Process Pool --

(defvar *claude-cli-pool-lock* (bt:make-lock "claude-cli-pool"))
(defvar *claude-cli-parked* (make-hash-table :test #'equal)
  "Map from conversation ID to plist (:process P :parked-at T :ttl S).")
(defvar *claude-cli-leases* (make-hash-table :test #'equal)
  "Map from conversation ID to active lease token.")
(defvar *claude-cli-lease-seq* 0)

(defun claude-cli--pool-reap-expired-locked ()
  "Remove expired or dead entries from *CLAUDE-CLI-PARKED* (caller holds lock).
Returns list of processes to retire outside the lock."
  (let ((now (claude-cli--monotonic-seconds))
        (to-retire nil)
        (expired-keys nil))
    (maphash
     (lambda (key entry)
       (let* ((proc (getf entry :process))
              (alive-p (bt:with-lock-held ((claude-cli--process-state-lock proc))
                         (claude-cli--process-alive-p proc)))
              (age (- now (getf entry :parked-at))))
         (when (or (not alive-p) (> age (getf entry :ttl)))
           (push key expired-keys)
           (push proc to-retire))))
     *claude-cli-parked*)
    (dolist (key expired-keys)
      (remhash key *claude-cli-parked*))
    to-retire))

(defun claude-cli--pool-take (conversation-id)
  "Acquire a lease for CONVERSATION-ID and pop any parked warm process.
Returns (VALUES PROCESS LEASE-TOKEN). When another call holds the lease,
returns (VALUES NIL NIL) so concurrent calls run isolated."
  (unless conversation-id
    (return-from claude-cli--pool-take (values nil nil)))
  (let ((expired nil)
        (proc nil)
        (token nil))
    (bt:with-lock-held (*claude-cli-pool-lock*)
      (setf expired (claude-cli--pool-reap-expired-locked))
      (unless (gethash conversation-id *claude-cli-leases*)
        (setf token (incf *claude-cli-lease-seq*)
              (gethash conversation-id *claude-cli-leases*) token)
        (let ((entry (gethash conversation-id *claude-cli-parked*)))
          (when entry
            (remhash conversation-id *claude-cli-parked*)
            (let ((candidate (getf entry :process)))
              (if (bt:with-lock-held ((claude-cli--process-state-lock candidate))
                    (claude-cli--process-alive-p candidate))
                  (setf proc candidate)
                  (push candidate expired)))))))
    (dolist (stale expired)
      (claude-cli--retire-process-async stale))
    (values proc token)))

(defun claude-cli--pool-release-lease (conversation-id lease-token)
  "Release LEASE-TOKEN for CONVERSATION-ID if still active."
  (when (and conversation-id lease-token)
    (bt:with-lock-held (*claude-cli-pool-lock*)
      (when (eql (gethash conversation-id *claude-cli-leases*) lease-token)
        (remhash conversation-id *claude-cli-leases*))))
  nil)

(defun claude-cli--live-channel-ids ()
  "Return conversation IDs of live hosted channels currently configured for `claude-cli`.
Inspects local world servers without holding *CLAUDE-CLI-POOL-LOCK*."
  (let ((ids nil))
    (ignore-errors
      (when (and (boundp '*world-local-servers*)
                 (boundp '*world-local-servers-lock*))
        (let ((servers
                (bt:with-lock-held (*world-local-servers-lock*)
                  (mapcar #'cdr *world-local-servers*))))
          (dolist (server servers)
            (let ((hosts (bt:with-lock-held ((world-server-lock server))
                           (copy-list (world-server-hosts server)))))
              (dolist (host hosts)
                (when (member (world-host-state host) '(:starting :ready))
                  (let* ((app (world-host-application host))
                         (cfg (and app (slot-boundp app 'configuration)
                                   (application-configuration app)))
                         (conv (and app (slot-boundp app 'conversation)
                                    (application-conversation app)))
                         (prov (and app (slot-boundp app 'provider)
                                    (application-provider app)))
                         (model (and cfg (config :model cfg)))
                         (claude-p
                           (or (and prov (eq (class-name (class-of prov)) 'claude-cli-provider))
                               (and cfg (equal (config :model-provider cfg) "claude-cli"))
                               (and (stringp model)
                                    (uiop:string-prefix-p "claude-cli/" model)))))
                    (when (and claude-p conv)
                      (pushnew (conversation-identifier conv) ids :test #'equal))))))))))
    ids))

(defvar *claude-cli-live-channel-ids-function* #'claude-cli--live-channel-ids
  "Function returning conversation IDs of live Claude CLI channels (overridable in tests).")

(defun claude-cli--pool-cap-override ()
  "Return explicit AUTOLITH_CLAUDE_CLI_MAX_PARKED positive integer override, or NIL."
  (let ((raw (uiop:getenv "AUTOLITH_CLAUDE_CLI_MAX_PARKED")))
    (when (and (stringp raw) (plusp (length raw)))
      (let ((parsed (ignore-errors (parse-integer (string-trim '(#\Space #\Tab) raw)
                                                  :junk-allowed nil))))
        (when (and (integerp parsed) (plusp parsed))
          parsed)))))

(defun claude-cli--effective-pool-cap (&optional live-ids active-leases)
  "Compute the effective warm pool cap from LIVE-IDS and ACTIVE-LEASES.
Defaults to max(*CLAUDE-CLI-MAX-PARKED-PROCESSES*, live + *CLAUDE-CLI-POOL-HEADROOM*)
bounded by *CLAUDE-CLI-POOL-HARD-CAP*, unless AUTOLITH_CLAUDE_CLI_MAX_PARKED is set."
  (or (claude-cli--pool-cap-override)
      (let* ((live (max (length live-ids) (or active-leases 0)))
             (target (+ live *claude-cli-pool-headroom*)))
        (min *claude-cli-pool-hard-cap*
             (max *claude-cli-max-parked-processes* target)))))

(defvar *claude-cli-pool-sweeper-lock* (bt:make-lock "claude-cli-pool-sweeper"))
(defvar *claude-cli-pool-sweeper-cv* (bt:make-condition-variable :name "claude-cli-pool-sweeper"))
(defvar *claude-cli-pool-sweeper-thread* nil)
(defvar *claude-cli-pool-sweeper-generation* 0)

(defun claude-cli--pool-evict-excess-locked (live-ids cap &optional protect-id)
  "Evict parked processes while *CLAUDE-CLI-PARKED* exceeds CAP (caller holds *CLAUDE-CLI-POOL-LOCK*).
Prefers evicting idle processes over awaiting-tool processes, closed/unloaded
channels over still-live channels in LIVE-IDS, and oldest PARKED-AT first.
Never evicts PROTECT-ID. Returns list of evicted processes to retire outside the lock."
  (let ((evicted nil))
    (loop while (> (hash-table-count *claude-cli-parked*) cap)
          do (let ((victim-key nil)
                   (victim-entry nil)
                   (victim-active t)
                   (victim-live t))
               (maphash
                (lambda (k entry)
                  (unless (and protect-id (equal k protect-id))
                    (let* ((p (getf entry :process))
                           (active-p (bt:with-lock-held
                                         ((claude-cli--process-state-lock p))
                                       (claude-cli--process-turn-active-p p)))
                           (live-p (and (not (null live-ids))
                                        (not (null (member k live-ids :test #'equal))))))
                      (when (or (null victim-key)
                                (and victim-active (not active-p))
                                (and (eq victim-active active-p)
                                     victim-live (not live-p))
                                (and (eq victim-active active-p)
                                     (eq victim-live live-p)
                                     (< (getf entry :parked-at)
                                        (getf victim-entry :parked-at))))
                        (setf victim-key k
                              victim-entry entry
                              victim-active active-p
                              victim-live live-p)))))
                *claude-cli-parked*)
               (if victim-key
                   (progn
                     (remhash victim-key *claude-cli-parked*)
                     (push (getf victim-entry :process) evicted))
                   (return))))
    evicted))

(defun claude-cli--pool-sweep ()
  "Reap expired/dead parked processes and shrink excess entries down to the live cap.
Returns the number of processes scheduled for retirement."
  (let ((live-ids (funcall *claude-cli-live-channel-ids-function*))
        (to-retire nil))
    (bt:with-lock-held (*claude-cli-pool-lock*)
      (setf to-retire (claude-cli--pool-reap-expired-locked))
      (let ((cap (claude-cli--effective-pool-cap
                  live-ids (hash-table-count *claude-cli-leases*))))
        (setf to-retire
              (nconc to-retire (claude-cli--pool-evict-excess-locked live-ids cap nil)))))
    (dolist (stale to-retire)
      (claude-cli--retire-process-async stale))
    (length to-retire)))

(defun claude-cli--stop-pool-sweeper ()
  "Stop any running background pool sweeper thread without blocking indefinitely."
  (bt:with-lock-held (*claude-cli-pool-sweeper-lock*)
    (incf *claude-cli-pool-sweeper-generation*)
    (setf *claude-cli-pool-sweeper-thread* nil)
    (bt:condition-notify *claude-cli-pool-sweeper-cv*))
  nil)

(defun claude-cli--ensure-pool-sweeper ()
  "Ensure a single background pool sweeper thread is running while processes are parked."
  (bt:with-lock-held (*claude-cli-pool-sweeper-lock*)
    (unless (and *claude-cli-pool-sweeper-thread*
                 (bt:thread-alive-p *claude-cli-pool-sweeper-thread*))
      (let ((gen (incf *claude-cli-pool-sweeper-generation*)))
        (setf *claude-cli-pool-sweeper-thread*
              (bt:make-thread
               (lambda ()
                 (loop
                   (let ((stop-p nil))
                     (bt:with-lock-held (*claude-cli-pool-sweeper-lock*)
                       (if (/= gen *claude-cli-pool-sweeper-generation*)
                           (setf stop-p t)
                           (progn
                             (bt:condition-wait *claude-cli-pool-sweeper-cv*
                                                *claude-cli-pool-sweeper-lock*
                                                :timeout *claude-cli-pool-sweep-interval-seconds*)
                             (when (/= gen *claude-cli-pool-sweeper-generation*)
                               (setf stop-p t)))))
                     (when stop-p (return))
                     (ignore-errors (claude-cli--pool-sweep))
                     (let ((empty-p (bt:with-lock-held (*claude-cli-pool-lock*)
                                      (zerop (hash-table-count *claude-cli-parked*)))))
                       (when empty-p
                         (bt:with-lock-held (*claude-cli-pool-sweeper-lock*)
                           (when (eql gen *claude-cli-pool-sweeper-generation*)
                             (setf *claude-cli-pool-sweeper-thread* nil)))
                         (return))))))
               :name "claude-cli pool sweeper")))))
  nil)

(defun claude-cli--pool-park (conversation-id lease-token proc ttl-seconds)
  "Park alive PROC under CONVERSATION-ID if LEASE-TOKEN is still owned;
otherwise retire PROC. Dynamically scales pool cap with live Claude CLI channels."
  (let ((live-ids (funcall *claude-cli-live-channel-ids-function*))
        (to-retire nil)
        (parked-p nil))
    (bt:with-lock-held (*claude-cli-pool-lock*)
      (setf to-retire (claude-cli--pool-reap-expired-locked))
      (let ((alive-p (and proc
                          (bt:with-lock-held ((claude-cli--process-state-lock proc))
                            (and (claude-cli--process-alive-p proc)
                                 (not (claude-cli--process-retired-p proc)))))))
        (if (and conversation-id lease-token alive-p
                 (eql (gethash conversation-id *claude-cli-leases*) lease-token))
            (progn
              (remhash conversation-id *claude-cli-leases*)
              (let ((prev (gethash conversation-id *claude-cli-parked*)))
                (when (and prev (not (eq (getf prev :process) proc)))
                  (push (getf prev :process) to-retire)))
              (setf (gethash conversation-id *claude-cli-parked*)
                    (list :process proc
                          :parked-at (claude-cli--monotonic-seconds)
                          :ttl ttl-seconds)
                    parked-p t)
              (let ((cap (claude-cli--effective-pool-cap
                          live-ids (hash-table-count *claude-cli-leases*))))
                (setf to-retire
                      (nconc to-retire
                             (claude-cli--pool-evict-excess-locked live-ids cap conversation-id)))))
            (progn
              (when (and conversation-id lease-token
                         (eql (gethash conversation-id *claude-cli-leases*) lease-token))
                (remhash conversation-id *claude-cli-leases*))
              (when proc
                (push proc to-retire))))))
    (when parked-p
      (claude-cli--ensure-pool-sweeper))
    (dolist (stale to-retire)
      (claude-cli--retire-process-async stale))
    parked-p))

(defun claude-cli-retire-all ()
  "Retire every parked Claude Code CLI process immediately."
  (claude-cli--stop-pool-sweeper)
  (let ((procs nil))
    (bt:with-lock-held (*claude-cli-pool-lock*)
      (maphash (lambda (k entry)
                 (declare (ignore k))
                 (push (getf entry :process) procs))
               *claude-cli-parked*)
      (clrhash *claude-cli-parked*)
      (clrhash *claude-cli-leases*))
    (dolist (proc procs)
      (ignore-errors (claude-cli--retire-process proc))))
  nil)

(unless (member 'claude-cli-retire-all sb-ext:*exit-hooks*)
  (push 'claude-cli-retire-all sb-ext:*exit-hooks*))

;;;; -- Rate Limits & Usage-Credit Guard --

(defun claude-cli--rate-limit-window-snapshot (window-obj default-minutes)
  "Convert one Claude CLI unifiedWindows entry into Autolith's portable snapshot plist."
  (when (json-object-p window-obj)
    (let ((util (json-get window-obj "utilization"))
          (resets (json-get window-obj "resetsAt")))
      (when (numberp util)
        (list :used-percent (float (* util 100.0d0))
              :window-minutes default-minutes
              :resets-at (and (integerp resets)
                              (unix-time->universal-time resets)))))))

(defun claude-cli--rate-limit-snapshot (info)
  "Convert a Claude CLI `rate_limit_info` object into Autolith's portable snapshot."
  (when (json-object-p info)
    (let* ((windows (json-get info "unifiedWindows"))
           (five-hour (and (json-object-p windows) (json-get windows "five_hour")))
           (seven-day (and (json-object-p windows) (json-get windows "seven_day")))
           (primary (claude-cli--rate-limit-window-snapshot five-hour 300))
           (secondary (claude-cli--rate-limit-window-snapshot seven-day 10080)))
      (when (or primary secondary)
        (list :captured-at (get-universal-time)
              :primary primary
              :secondary secondary)))))

(defun claude-cli--charged-to-usage-credits-p (info)
  "Return true when `rate_limit_info` reports the turn was charged to usage credits."
  (and (json-object-p info)
       (json-true-p (json-get info "isUsingOverage"))))

(defun claude-cli--format-epoch-time (seconds)
  "Format POSIX epoch SECONDS as compact local YYYY-MM-DD HH:MM."
  (multiple-value-bind (second minute hour date month year)
      (decode-universal-time (unix-time->universal-time seconds))
    (declare (ignore second))
    (format nil "~4,'0D-~2,'0D-~2,'0D ~2,'0D:~2,'0D" year month date hour minute)))

(defun claude-cli--usage-credits-error-message (info)
  "Return a clear user-facing error explaining why the usage-credit guard stopped."
  (let* ((resets (and (json-object-p info) (json-get info "resetsAt")))
         (when-text (and (integerp resets)
                         (claude-cli--format-epoch-time resets))))
    (format nil
            "Claude subscription plan limit reached (call charged to usage credits~@[, resets at ~A~]). Set AUTOLITH_CLAUDE_CLI_ALLOW_USAGE_CREDITS=1 or *CLAUDE-CLI-ALLOW-USAGE-CREDITS* to allow overage usage."
            when-text)))

(defun claude-cli--unmarked-messages (messages)
  "Copy Anthropic MESSAGES without cache_control annotations for stable comparison."
  (if (and (vectorp messages) (not (stringp messages)))
      (map 'vector
           (lambda (msg)
             (if (json-object-p msg)
                 (let ((copy (json-object-copy msg))
                       (content (json-get msg "content")))
                   (when (and (vectorp content) (not (stringp content)))
                     (setf (gethash "content" copy)
                           (map 'vector
                                (lambda (block)
                                  (if (json-object-p block)
                                      (let ((bcopy (json-object-copy block)))
                                        (remhash "cache_control" bcopy)
                                        bcopy)
                                      block))
                                content)))
                   copy)
                 msg))
           messages)
      #()))

;;;; -- Episode Selection (Handoff vs Warm Turn vs Fresh Spawn) --

(defun claude-cli--messages-prefix-match-p (messages prefix)
  "Return true when unmarked MESSAGES starts with unmarked PREFIX."
  (and (vectorp messages)
       (vectorp prefix)
       (>= (length messages) (length prefix))
       (loop for idx below (length prefix)
             always (json-value-equal-p (aref messages idx) (aref prefix idx)))))

(defun claude-cli--message-all-tool-results-p (message)
  "Return true when MESSAGE is a user message containing only tool_result blocks."
  (and (json-object-p message)
       (equal (json-get message "role") "user")
       (let ((content (json-get message "content")))
         (and (vectorp content)
              (not (stringp content))
              (plusp (length content))
              (every (lambda (block)
                       (and (json-object-p block)
                            (equal (json-get block "type") "tool_result")
                            (stringp (json-get block "tool_use_id"))
                            (plusp (length (json-get block "tool_use_id")))))
                     content)))))

(defun claude-cli--message-has-tool-result-p (message)
  "Return true when MESSAGE contains any tool_result block."
  (let ((content (and (json-object-p message) (json-get message "content"))))
    (and (vectorp content)
         (not (stringp content))
         (some (lambda (block)
                 (and (json-object-p block)
                      (equal (json-get block "type") "tool_result")))
               content))))

(defun claude-cli--signature-equal-p (a b)
  "Return true when two launch signatures match."
  (and (equal (getf a :model) (getf b :model))
       (equal (getf a :system-text) (getf b :system-text))
       (equal (getf a :cwd) (getf b :cwd))
       (eq (getf a :handoff-p) (getf b :handoff-p))))

(defun claude-cli--assistant-matches-summary-p (message summary)
  "Verify that an assistant MESSAGE in history matches what the parked process produced."
  (and (json-object-p message)
       (equal (json-get message "role") "assistant")
       (or (null summary)
           (let* ((content (json-get message "content"))
                  (tool-ids (when (and (vectorp content) (not (stringp content)))
                              (loop for b across content
                                    when (and (json-object-p b)
                                              (equal (json-get b "type") "tool_use"))
                                      collect (json-get b "id")))))
             (equal tool-ids (getf summary :tool-ids))))))

(defun claude-cli--try-reuse-parked (proc messages signature thinking mcp-tools reverse-map)
  "Attempt to reuse parked PROC for MESSAGES.
Returns :HANDOFF, :TURN, or NIL (meaning caller should retire PROC and spawn fresh)."
  (when (and proc
             (claude-cli--signature-equal-p (claude-cli--process-signature proc) signature))
    (let ((ack (claude-cli--process-acknowledged-messages proc))
          (turn-active-p (bt:with-lock-held ((claude-cli--process-state-lock proc))
                           (claude-cli--process-turn-active-p proc))))
      (when (and ack
                 (= (length messages) (+ (length ack) 2))
                 (claude-cli--messages-prefix-match-p messages ack)
                 (claude-cli--assistant-matches-summary-p
                  (aref messages (length ack))
                  (claude-cli--process-last-assistant-summary proc)))
        (let ((latest (aref messages (1+ (length ack)))))
          (cond
            (turn-active-p
             ;; Handoff: latest must be ONLY the exact awaited tool_results,
             ;; each fitting within the CLI's non-truncating limits.
             (when (claude-cli--message-all-tool-results-p latest)
               (let* ((blocks (json-get latest "content"))
                      (ids (loop for b across blocks
                                 collect (json-get b "tool_use_id"))))
                 (when (and (claude-cli--proc-awaits-tool-calls-p proc ids)
                            (every #'claude-cli--tool-result-whole-p blocks)
                            (claude-cli--proc-apply-tools proc mcp-tools reverse-map))
                   (loop for b across blocks
                         do (claude-cli--proc-answer-tool-call
                             proc
                             (json-get b "tool_use_id")
                             (claude-cli--mcp-tool-result-from-block b)))
                   (setf (claude-cli--process-acknowledged-messages proc) messages)
                   :handoff))))
            (t
             ;; Warm turn: latest must be a normal user message (no tool_result).
             (when (and (json-object-p latest)
                        (equal (json-get latest "role") "user")
                        (not (claude-cli--message-has-tool-result-p latest)))
               (let ((content-blocks (claude-cli--text-and-image-blocks
                                      (json-get latest "content"))))
                 (when (and content-blocks
                            (claude-cli--proc-apply-tools proc mcp-tools reverse-map)
                            (claude-cli--proc-apply-thinking proc thinking))
                   (claude-cli--proc-send-user proc (coerce content-blocks 'vector))
                   (setf (claude-cli--process-acknowledged-messages proc) messages)
                   :turn))))))))))

;;;; -- SSE Translation Stream --

(defclass claude-cli-sse-stream (trivial-gray-streams:fundamental-character-input-stream)
  ((provider
    :initarg :provider
    :reader claude-cli-sse-stream-provider)
   (proc
    :initarg :proc
    :reader claude-cli-sse-stream-proc)
   (conversation-id
    :initarg :conversation-id
    :initform nil
    :reader claude-cli-sse-stream-conversation-id)
   (lease-token
    :initarg :lease-token
    :initform nil
    :reader claude-cli-sse-stream-lease-token)
   (reverse-map
    :initarg :reverse-map
    :initform nil
    :reader claude-cli-sse-stream-reverse-map)
   (buffer
    :initform ""
    :accessor claude-cli-sse-stream-buffer)
   (position
    :initform 0
    :accessor claude-cli-sse-stream-position)
   (saw-tool-call-p
    :initform nil
    :accessor claude-cli-sse-stream-saw-tool-call-p)
   (streamed-tool-ids
    :initform nil
    :accessor claude-cli-sse-stream-streamed-tool-ids)
   (buffered-annealing-blocks
    :initform (make-hash-table :test #'eql)
    :reader claude-cli-sse-stream-buffered-annealing-blocks)
   (pending-message-stop
    :initform nil
    :accessor claude-cli-sse-stream-pending-message-stop)
   (self-interrupted-p
    :initform nil
    :accessor claude-cli-sse-stream-self-interrupted-p)
   (completed-cleanly-p
    :initform nil
    :accessor claude-cli-sse-stream-completed-cleanly-p)
   (error-reported-p
    :initform nil
    :accessor claude-cli-sse-stream-error-reported-p)
   (finished-p
    :initform nil
    :accessor claude-cli-sse-stream-finished-p)
   (closed-p
    :initform nil
    :accessor claude-cli-sse-stream-closed-p))
  (:documentation "Anthropic SSE synthesized from a persistent Claude Code CLI process."))

(defun claude-cli--sse-frame (value)
  "Encode JSON VALUE as one Anthropic SSE data frame."
  (format nil "data: ~A~2%" (json-encode value)))

(defun claude-cli--sse-error-frame (stream message error-type)
  "Mark STREAM failed and return an SSE error frame."
  (setf (claude-cli-sse-stream-error-reported-p stream) t
        (claude-cli-sse-stream-finished-p stream) t)
  (claude-cli--sse-frame
   (json-object "type" "error"
                "error" (json-object "type" error-type
                                     "message" message))))

(defun claude-cli--record-rate-limit (stream info)
  "Update provider rate limits from INFO. Returns an SSE error string if the
usage-credit guard triggers, else NIL."
  (let ((snapshot (claude-cli--rate-limit-snapshot info))
        (provider (claude-cli-sse-stream-provider stream)))
    (when (and snapshot provider)
      (setf (provider-rate-limits provider) snapshot)))
  (when (and (claude-cli--charged-to-usage-credits-p info)
             (not (claude-cli--allow-usage-credits-p)))
    (claude-cli--sse-error-frame
     stream
     (claude-cli--usage-credits-error-message info)
     "billing_error")))

(defun claude-cli--rewrite-stream-event (stream event)
  "Rewrite a Claude CLI `stream_event` payload for Autolith's Anthropic decoder.
Translates `mcp__custom-tools__<alias>` back to Autolith's wire tool name, and
buffers/normalizes `annealing.submit` arguments so `evidence` contains bare trace IDs.
Returns (values FRAMES-STRING EMIT-P)."
  (let ((type (json-get event "type"))
        (index (json-get event "index"))
        (buffers (claude-cli-sse-stream-buffered-annealing-blocks stream)))
    (cond
      ((equal type "content_block_start")
       (let ((block (json-get event "content_block")))
         (when (and (json-object-p block)
                    (equal (json-get block "type") "tool_use"))
           (let* ((id (json-get block "id"))
                  (claude-name (json-get block "name")))
             (when (claude-cli--handoff-tool-p claude-name)
               (setf (claude-cli-sse-stream-saw-tool-call-p stream) t)
               (when (stringp id)
                 (push id (claude-cli-sse-stream-streamed-tool-ids stream)))
               (let* ((wire-name (claude-cli--map-claude-tool-to-wire
                                  claude-name (claude-cli-sse-stream-reverse-map stream)))
                      (event-copy (json-object-copy event))
                      (block-copy (json-object-copy block)))
                 (when (and (integerp index)
                            (claude-cli--annealing-submit-tool-p wire-name))
                   (setf (gethash index buffers) (make-string-output-stream)))
                 (setf (gethash "name" block-copy) wire-name
                       (gethash "content_block" event-copy) block-copy)
                 (return-from claude-cli--rewrite-stream-event
                   (values (claude-cli--sse-frame event-copy) t))))))))
      ((and (equal type "content_block_delta")
            (integerp index)
            (gethash index buffers))
       (let ((delta (json-get event "delta")))
         (when (and (json-object-p delta)
                    (equal (json-get delta "type") "input_json_delta"))
           (let ((chunk (json-get delta "partial_json")))
             (when (stringp chunk)
               (write-string chunk (gethash index buffers))))
           (return-from claude-cli--rewrite-stream-event (values nil nil)))))
      ((and (equal type "content_block_stop")
            (integerp index)
            (gethash index buffers))
       (let* ((buf (gethash index buffers))
              (raw-json (get-output-stream-string buf))
              (normalized (claude-cli--normalize-annealing-submit-json raw-json)))
         (remhash index buffers)
         (return-from claude-cli--rewrite-stream-event
           (values
            (if (plusp (length normalized))
                (concatenate 'string
                             (claude-cli--sse-frame
                              (json-object "type" "content_block_delta"
                                           "index" index
                                           "delta" (json-object "type" "input_json_delta"
                                                                "partial_json" normalized)))
                             (claude-cli--sse-frame event))
                (claude-cli--sse-frame event))
            t)))))
    (values (claude-cli--sse-frame event) t)))

(defun claude-cli--result-error-message (doc)
  "Return the failure message of a CLI `result` envelope, or NIL if successful."
  (let ((subtype (json-get doc "subtype"))
        (is-error (json-true-p (json-get doc "is_error")))
        (err (json-get doc "error"))
        (result (json-get doc "result"))
        (errors (json-get doc "errors")))
    (when (or is-error
              (and (stringp subtype) (not (equal subtype "success")))
              (and (stringp err) (plusp (length err)))
              (and (vectorp errors) (plusp (length errors))))
      (cond
        ((and (stringp err) (plusp (length err))) err)
        ((and is-error (stringp result) (plusp (length result))) result)
        ((and (vectorp errors) (plusp (length errors)))
         (format nil "~{~A~^; ~}" (coerce errors 'list)))
        (t
         (format nil "The Claude Code CLI returned ~A." (or subtype "an error")))))))

(defun claude-cli--sse-emit (stream text)
  "Load TEXT into STREAM's output buffer."
  (setf (claude-cli-sse-stream-buffer stream) text
        (claude-cli-sse-stream-position stream) 0))

(defun claude-cli--sse-refill (stream)
  "Consume inbox items from STREAM's CLI process until an SSE frame is ready."
  (let ((proc (claude-cli-sse-stream-proc stream)))
    (loop
      (let* ((item (claude-cli--proc-dequeue proc))
             (tag (car item))
             (payload (cdr item)))
        (cond
          ((eq tag :stream-event)
           (let ((event-type (json-get payload "type")))
             (cond
               ((claude-cli-sse-stream-self-interrupted-p stream)
                ;; Frozen after interrupting a non-handoff tool call; wait for result.
                nil)
               ((equal event-type "message_stop")
                (cond
                  ;; Held tool call with handoff: complete immediately so Autolith
                  ;; executes the tools while the CLI stays blocked on tools/call.
                  ((and (claude-cli-sse-stream-saw-tool-call-p stream)
                        (claude-cli--process-handoff-p proc))
                   (setf (claude-cli--process-last-assistant-summary proc)
                         (list :tool-ids (nreverse (claude-cli-sse-stream-streamed-tool-ids stream)))
                         (claude-cli-sse-stream-completed-cleanly-p stream) t
                         (claude-cli-sse-stream-finished-p stream) t)
                   (claude-cli--sse-emit stream (claude-cli--sse-frame payload))
                   (return))
                  ;; Tool call without handoff (no conversation): interrupt CLI,
                  ;; wait for trailing result, then emit message_stop.
                  ((claude-cli-sse-stream-saw-tool-call-p stream)
                   (setf (claude-cli-sse-stream-pending-message-stop stream) payload
                         (claude-cli-sse-stream-self-interrupted-p stream) t)
                   (claude-cli--proc-interrupt proc))
                  ;; Ordinary text/end_turn: hold message_stop until trailing
                  ;; rate_limit_event and result arrive (usually <5ms) so we catch
                  ;; CLI errors and usage-credit charges before closing the turn.
                  (t
                   (setf (claude-cli-sse-stream-pending-message-stop stream) payload))))
               (t
                (multiple-value-bind (frames emit-p)
                    (claude-cli--rewrite-stream-event stream payload)
                  (when emit-p
                    (claude-cli--sse-emit stream frames)
                    (return)))))))
          ((eq tag :rate-limit)
           (let ((err-frame (claude-cli--record-rate-limit stream payload)))
             (when err-frame
               (claude-cli--sse-emit stream err-frame)
               (return))))
          ((eq tag :error)
           (setf (claude-cli-sse-stream-error-reported-p stream) t
                 (claude-cli-sse-stream-finished-p stream) t)
           (claude-cli--sse-emit stream (claude-cli--sse-frame payload))
           (return))
          ((eq tag :result)
           (let ((err-msg (and (not (claude-cli-sse-stream-self-interrupted-p stream))
                               (claude-cli--result-error-message payload))))
             (cond
               (err-msg
                (claude-cli--sse-emit
                 stream (claude-cli--sse-error-frame stream err-msg "cli_error"))
                (return))
               ((claude-cli-sse-stream-pending-message-stop stream)
                (let ((stop-event (claude-cli-sse-stream-pending-message-stop stream)))
                  (setf (claude-cli-sse-stream-pending-message-stop stream) nil
                        (claude-cli--process-last-assistant-summary proc)
                        (list :tool-ids (nreverse (claude-cli-sse-stream-streamed-tool-ids stream)))
                        (claude-cli-sse-stream-completed-cleanly-p stream) t
                        (claude-cli-sse-stream-finished-p stream) t)
                  (claude-cli--sse-emit stream (claude-cli--sse-frame stop-event))
                  (return)))
               (t
                ;; Result arrived without a stream_event message_stop.
                (claude-cli--sse-emit
                 stream
                 (claude-cli--sse-error-frame
                  stream
                  "The Claude Code CLI completed a turn without streaming a response."
                  "cli_error"))
                (return)))))
          ((eq tag :eof)
           (cond
             ((claude-cli-sse-stream-pending-message-stop stream)
              ;; Process exited cleanly right after message_stop.
              (let ((stop-event (claude-cli-sse-stream-pending-message-stop stream)))
                (setf (claude-cli-sse-stream-pending-message-stop stream) nil
                      (claude-cli-sse-stream-finished-p stream) t)
                (claude-cli--sse-emit stream (claude-cli--sse-frame stop-event))
                (return)))
             (t
              (setf (claude-cli-sse-stream-finished-p stream) t)
              (claude-cli--sse-emit
               stream
               (if (claude-cli-sse-stream-error-reported-p stream)
                   ""
                   (claude-cli--sse-error-frame
                    stream
                    (format nil "The Claude Code CLI ended without a terminal message (exit ~A). ~A"
                            payload
                            (claude-cli--proc-stderr-summary proc))
                    "cli_error")))
              (return)))))))))

(defmethod trivial-gray-streams:stream-read-char ((stream claude-cli-sse-stream))
  "Return the next SSE character, blocking until the CLI produces one."
  (loop
    (let ((buffer (claude-cli-sse-stream-buffer stream))
          (position (claude-cli-sse-stream-position stream)))
      (when (< position (length buffer))
        (setf (claude-cli-sse-stream-position stream) (1+ position))
        (return (char buffer position))))
    (when (claude-cli-sse-stream-finished-p stream)
      (return :eof))
    (claude-cli--sse-refill stream)))

(defmethod close ((stream claude-cli-sse-stream) &key abort)
  "Park STREAM's warm CLI process after a clean turn, or retire it on error/abort.
Note: Autolith's provider cleanup always passes :ABORT T even after clean turns,
so clean completion is tracked by COMPLETED-CLEANLY-P."
  (declare (ignore abort))
  (unless (claude-cli-sse-stream-closed-p stream)
    (setf (claude-cli-sse-stream-closed-p stream) t)
    (let ((proc (claude-cli-sse-stream-proc stream))
          (conv-id (claude-cli-sse-stream-conversation-id stream))
          (lease (claude-cli-sse-stream-lease-token stream)))
      (if (and (claude-cli-sse-stream-completed-cleanly-p stream)
               (not (claude-cli-sse-stream-error-reported-p stream))
               conv-id
               lease
               (not (claude-cli-sse-stream-self-interrupted-p stream)))
          (let ((ttl (if (claude-cli-sse-stream-saw-tool-call-p stream)
                         *claude-cli-tool-wait-timeout-seconds*
                         *claude-cli-idle-timeout-seconds*)))
            (claude-cli--pool-park conv-id lease proc ttl))
          (progn
            (claude-cli--pool-release-lease conv-id lease)
            (claude-cli--retire-process-async proc)))))
  t)

;;;; -- Credentials & Auth --

(defvar *claude-cli-auth-status-lock* (bt:make-lock "claude-cli-auth-status"))
(defvar *claude-cli-auth-status-cache* nil
  "Cached plist (:status KEYWORD :checked-at DOUBLE-FLOAT :executable STRING :config-dir STRING).")

(defun claude-cli--run-probe (arguments &key input-string timeout-seconds)
  "Run the Claude Code CLI with sanitized probe environment and bounded timeout.
Returns (VALUES STDOUT STDERR EXIT-CODE)."
  (let* ((timeout (or timeout-seconds *claude-cli-probe-timeout-seconds*))
         (env (claude-cli--build-environment :probe-p t))
         (proc (sb-ext:run-program (claude-cli--executable)
                                   arguments
                                   :environment env
                                   :input (if input-string :stream nil)
                                   :output :stream
                                   :error :stream
                                   :wait nil
                                   :search t
                                   :external-format :utf-8))
         (stdout-text "")
         (stderr-text ""))
    (unwind-protect
         (progn
           (when input-string
             (ignore-errors
              (write-string input-string (sb-ext:process-input proc))
              (finish-output (sb-ext:process-input proc))
              (close (sb-ext:process-input proc))))
           (let ((out-thread
                   (bt:make-thread
                    (lambda ()
                      (setf stdout-text
                            (ignore-errors
                             (with-output-to-string (s)
                               (loop for line = (read-line (sb-ext:process-output proc) nil :eof)
                                     until (eq line :eof)
                                     do (write-line line s))))))
                    :name "claude-cli-probe-out"))
                 (err-thread
                   (bt:make-thread
                    (lambda ()
                      (setf stderr-text
                            (ignore-errors
                             (with-output-to-string (s)
                               (loop for line = (read-line (sb-ext:process-error proc) nil :eof)
                                     until (eq line :eof)
                                     do (write-line line s))))))
                    :name "claude-cli-probe-err"))
                 (deadline (+ (claude-cli--monotonic-seconds) timeout)))
             (loop while (and (sb-ext:process-alive-p proc)
                              (< (claude-cli--monotonic-seconds) deadline))
                   do (sleep 0.05))
             (when (sb-ext:process-alive-p proc)
               (claude-cli--stop-sbcl-process proc))
             (ignore-errors (bt:join-thread out-thread))
             (ignore-errors (bt:join-thread err-thread))
             (values (or stdout-text "")
                     (or stderr-text "")
                     (or (ignore-errors (sb-ext:process-exit-code proc)) -1))))
      (ignore-errors (close (sb-ext:process-output proc)))
      (ignore-errors (close (sb-ext:process-error proc)))
      (when (sb-ext:process-alive-p proc)
        (claude-cli--stop-sbcl-process proc)))))

(defun claude-cli--auth-status-document ()
  "Run `claude auth status` and return (VALUES DOCUMENT EXIT-CODE)."
  (handler-case
      (multiple-value-bind (output diagnostics exit-code)
          (claude-cli--run-probe '("auth" "status"))
        (declare (ignore diagnostics))
        (let ((start (position #\{ output))
              (end (position #\} output :from-end t)))
          (values (and start end (< start end)
                       (ignore-errors (json-decode (subseq output start (1+ end)))))
                  exit-code)))
    (error ()
      (values nil -1))))

(defun claude-cli--local-auth-status ()
  "Return :AVAILABLE or :MISSING from cached `claude auth status`."
  (let ((exe (claude-cli--executable))
        (cfg (claude-cli--config-dir))
        (now (claude-cli--monotonic-seconds)))
    (bt:with-lock-held (*claude-cli-auth-status-lock*)
      (let ((cache *claude-cli-auth-status-cache*))
        (when (and cache
                   (equal (getf cache :executable) exe)
                   (equal (getf cache :config-dir) cfg)
                   (< (- now (getf cache :checked-at)) *claude-cli-auth-cache-seconds*))
          (return-from claude-cli--local-auth-status (getf cache :status)))))
    (let* ((doc (claude-cli--auth-status-document))
           (status (if (and (json-object-p doc)
                            (json-true-p (json-get doc "loggedIn")))
                       :available
                       :missing)))
      (bt:with-lock-held (*claude-cli-auth-status-lock*)
        (setf *claude-cli-auth-status-cache*
              (list :status status :checked-at now :executable exe :config-dir cfg)))
      status)))

(defclass claude-cli-credential-source (credential-source)
  ()
  (:documentation "Placeholder source: the official Claude Code CLI owns the login."))

(defmethod credential-source-label ((source claude-cli-credential-source))
  "Name the owner of the credential in user-visible failures."
  (declare (ignore source))
  "Claude Code CLI")

(defmethod credential-source-load ((source claude-cli-credential-source))
  "Return a synthetic request credential that never leaves Autolith."
  (make-instance 'oauth-credentials
                 :access-token (format nil "synthetic-~A" (make-identifier))
                 :refresh-token nil
                 :id-token nil
                 :account-id "claude-cli"
                 :expires-at nil
                 :source-path (credential-source-pathname source)))

(defmethod credential-source-save ((source claude-cli-credential-source) credentials)
  "Refuse to store a credential that the CLI owns."
  (declare (ignore source credentials))
  (error 'authentication-error
         :message "Claude Code credentials are managed by the claude CLI; run `claude auth login`."))

(defclass claude-cli-credential-manager (credential-manager)
  ()
  (:documentation "Credential manager delegating login ownership to the Claude CLI."))

(defmethod credential-manager-local-status ((manager claude-cli-credential-manager))
  "Report :AVAILABLE when `claude auth status` shows an active login."
  (declare (ignore manager))
  (claude-cli--local-auth-status))

(defmethod credential-manager-refreshable-p ((manager claude-cli-credential-manager))
  "The CLI refreshes its own login."
  (declare (ignore manager))
  nil)

(defmethod credential-manager-provider-label ((manager claude-cli-credential-manager))
  "Name the account owner in user-visible failures."
  (declare (ignore manager))
  "Claude Code")

(defmethod credential-manager-credential-description ((manager claude-cli-credential-manager))
  "Describe what the CLI must supply."
  (declare (ignore manager))
  "login")

(defmethod credential-manager-login-hint ((manager claude-cli-credential-manager))
  "Return the login command for the CLI."
  (declare (ignore manager))
  "run `claude auth login`")

;;;; -- Dynamic Account Model Discovery --

(defun claude-cli--strip-context-marker (id)
  "Strip trailing `[1m]`-style context marker from ID, returning (VALUES CLEAN MARKER)."
  (let ((bracket (position #\[ id)))
    (if (and bracket (> (length id) (1+ bracket)) (char= (char id (1- (length id))) #\]))
        (values (string-trim '(#\Space #\Tab) (subseq id 0 bracket))
                (subseq id (1+ bracket) (1- (length id))))
        (values (string-trim '(#\Space #\Tab) id) nil))))

(defun claude-cli--context-window-for-model (id marker)
  "Infer context window for Claude model ID and optional MARKER."
  (let* ((anthropic-reg (provider-registration-find "anthropic"))
         (catalog-model (and anthropic-reg
                             (find id (provider-registration-models anthropic-reg)
                                   :key #'provider-model-name :test #'string=))))
    (cond
      ((and catalog-model (provider-model-context-window catalog-model))
       (provider-model-context-window catalog-model))
      ((and marker (string-equal marker "1m"))
       1000000)
      ((some (lambda (prefix) (uiop:string-prefix-p prefix id))
             *claude-cli-known-1m-prefixes*)
       1000000)
      (t
       200000))))

(defun claude-cli--efforts-for-model (id entry)
  "Return the supported reasoning efforts list for Claude model ID."
  (let ((reported (and (json-object-p entry) (json-get entry "supportedEffortLevels"))))
    (cond
      ((and (vectorp reported) (not (stringp reported)) (plusp (length reported)))
       (coerce reported 'list))
      ((and (json-object-p entry)
            (or (json-true-p (json-get entry "supportsEffort"))
                (json-true-p (json-get entry "supportsAdaptiveThinking"))))
       '("low" "medium" "high" "xhigh" "max"))
      (t
       (let* ((anthropic-reg (provider-registration-find "anthropic"))
              (catalog-model (and anthropic-reg
                                  (find id (provider-registration-models anthropic-reg)
                                        :key #'provider-model-name :test #'string=))))
         (or (and catalog-model (provider-model-reasoning-efforts catalog-model))
             '("low" "medium" "high")))))))

(defun claude-cli--parse-initialize-models (stdout-text)
  "Parse account model specs from `claude` initialize control_response STDOUT-TEXT."
  (let ((seen (make-hash-table :test #'equal))
        (specs nil))
    (with-input-from-string (in stdout-text)
      (loop for line = (read-line in nil :eof)
            until (eq line :eof)
            for trimmed = (string-trim '(#\Space #\Tab #\Return) line)
            when (and (plusp (length trimmed)) (char= (char trimmed 0) #\{))
              do (let ((doc (ignore-errors (json-decode trimmed))))
                   (when (and (json-object-p doc)
                              (equal (json-get doc "type") "control_response"))
                     (let* ((resp (json-get doc "response"))
                            (inner (and (json-object-p resp)
                                        (equal (json-get resp "subtype") "success")
                                        (json-get resp "response")))
                            (models (and (json-object-p inner)
                                         (json-get inner "models"))))
                       (when (and (vectorp models) (not (stringp models)))
                         (loop for entry across models
                               when (json-object-p entry)
                                 do (let ((raw (or (json-get entry "resolvedModel")
                                                   (json-get entry "value"))))
                                      (when (stringp raw)
                                        (multiple-value-bind (id marker)
                                            (claude-cli--strip-context-marker raw)
                                          (when (and (uiop:string-prefix-p "claude-" id)
                                                     (not (gethash id seen)))
                                            (setf (gethash id seen) t)
                                            (push (list :name id
                                                        :context-window
                                                        (claude-cli--context-window-for-model
                                                         id marker)
                                                        :reasoning-efforts
                                                        (claude-cli--efforts-for-model
                                                         id entry))
                                                  specs))))))))))))
    (nreverse specs)))

(defun claude-cli--discover-models (configuration)
  "Discover the Claude models offered by the logged-in CLI account via a
zero-token `initialize` control handshake."
  (declare (ignore configuration))
  (let* ((init-line (claude-cli--control-request-line
                     "autolith-models"
                     (json-object "subtype" "initialize")))
         (args '("-p"
                 "--input-format" "stream-json"
                 "--output-format" "stream-json"
                 "--verbose"
                 "--strict-mcp-config"
                 "--setting-sources" ""
                 "--disable-slash-commands"
                 "--no-chrome"
                 "--tools" ""
                 "--no-session-persistence")))
    (multiple-value-bind (stdout stderr exit-code)
        (claude-cli--run-probe args :input-string init-line)
      (declare (ignore stderr exit-code))
      (let ((discovered (claude-cli--parse-initialize-models stdout)))
        (or discovered
            (error 'provider-error
                   :message "Could not discover Claude models from the Claude Code CLI."))))))

(defun claude-cli--default-model-specs ()
  "Return the initial fallback model list, inheriting Autolith's Anthropic catalog."
  (let ((anthropic-reg (provider-registration-find "anthropic")))
    (if (and anthropic-reg (provider-registration-models anthropic-reg))
        (loop for m in (provider-registration-models anthropic-reg)
              collect (list :name (provider-model-name m)
                            :context-window (or (provider-model-context-window m) 200000)
                            :reasoning-efforts (or (provider-model-reasoning-efforts m)
                                                   '("low" "medium" "high"))))
        *claude-cli-fallback-models*)))

;;;; -- Provider Class & Protocol Methods --

(defclass claude-cli-provider
    (anthropic-product-provider-mixin
     session-preserving-provider-mixin
     subscription-provider
     cl-llm-provider-api:anthropic-messages-provider)
  ((rate-limits
    :initarg :rate-limits
    :initform nil
    :accessor provider-rate-limits
    :type list
    :documentation "Most recent portable Claude subscription rate-limit snapshot."))
  (:documentation "Claude models through the official Claude Code CLI on a subscription."))

;; Keep transport-only metadata out of the encoded request, which is also used
;; for token accounting and diagnostics. Weak keys follow the request lifetime.
(defvar *claude-cli-request-parts*
  (make-hash-table :test #'eq :weakness :key :synchronized t))

(defun claude-cli--anthropic-input-messages (provider items &key failed-output-p)
  "Call CL-LLM-PROVIDER-API::ANTHROPIC--INPUT-MESSAGES across API versions.
Autolith 0.77.0 expects (PROVIDER ITEMS &KEY FAILED-OUTPUT-P), while other
cl-llm-provider-api revisions expect (ITEMS &KEY FAILED-OUTPUT-P)."
  (let* ((fn #'cl-llm-provider-api::anthropic--input-messages)
         (ll #+sbcl (ignore-errors (sb-introspect:function-lambda-list fn))
             #-sbcl nil)
         (req-count (if ll
                        (or (position-if (lambda (sym)
                                           (member sym lambda-list-keywords :test #'eq))
                                         ll)
                            (length ll))
                        2)))
    (if (eql req-count 1)
        (funcall fn items :failed-output-p failed-output-p)
        (funcall fn provider items :failed-output-p failed-output-p))))

(defun claude-cli--normalize-ephemeral-message (message)
  "Copy request-local Anthropic MESSAGE for relay injection, stripping cache
markers and translating assistant tool_use names to Claude CLI MCP names."
  (let* ((copy (claude-cli--relay-copy message))
         (role (json-get copy "role"))
         (content (json-get copy "content")))
    (when (and (vectorp content) (not (stringp content)))
      (loop for block across content
            when (hash-table-p block)
              do (remhash "cache_control" block)
                 (when (and (equal role "assistant")
                            (equal (json-get block "type") "tool_use"))
                   (let ((wire-name (json-get block "name")))
                     (when (and (stringp wire-name)
                                (plusp (length wire-name))
                                (not (claude-cli--handoff-tool-p wire-name)))
                       (setf (gethash "name" block)
                             (claude-cli--claude-tool-name wire-name)))))))
    copy))

(defun claude-cli--context-blocks (projection &optional provider)
  "Encode request-local items and suffix without making them durable history.
Returns (VALUES CONTEXT-BLOCKS EPHEMERAL-MESSAGES), where CONTEXT-BLOCKS are
user content blocks appended to the latest durable user message and
EPHEMERAL-MESSAGES are complete alternating assistant/user exchanges (for
example `:next-response` barrier-blocked tool calls) inserted after it."
  (let* ((options (cl-llm-provider-api:wire-request-options projection))
         (messages
           (cl-llm-provider-api::anthropic--append-user-texts
            (claude-cli--anthropic-input-messages
             provider
             (getf options :ephemeral-items)
             :failed-output-p (getf options :failed-output-p))
            (cl-llm-provider-api:wire-request-suffix projection)))
         (blocks nil)
         (rest messages))
    ;; Leading user messages merge directly into the latest durable user turn
    ;; after the 1h cache breakpoint.
    (loop while (and rest (equal (json-get (first rest) "role") "user"))
          for message = (pop rest)
          for content = (json-get message "content")
          do (if (stringp content)
                 (push (json-object "type" "text" "text" content) blocks)
                 (loop for block across content do (push block blocks))))
    (when rest
      ;; Any remaining request-local items must form complete alternating
      ;; assistant/user exchanges ending with a user message so the Anthropic
      ;; wire transcript stays strictly alternating and never silently rewrites
      ;; an assistant turn into a user turn.
      (let ((expected "assistant"))
        (dolist (message rest)
          (unless (equal (json-get message "role") expected)
            (error 'provider-error
                   :message "Claude CLI request-local items must have user role or alternating assistant/user exchanges."))
          (setf expected (if (equal expected "assistant") "user" "assistant")))
        (unless (equal expected "assistant")
          (error 'provider-error
                 :message "Claude CLI request-local items must end with a user message."))))
    (values (coerce (nreverse blocks) 'vector)
            (coerce (mapcar #'claude-cli--normalize-ephemeral-message rest) 'vector))))

(defmethod provider-request-object :around
    ((provider claude-cli-provider)
     (projection cl-llm-provider-api:wire-request) (tools vector)
     &key goal-context compaction-p)
  "Retain the original projection's durable/context split before flattening."
  (multiple-value-bind (request volatile)
      (call-next-method)
    (let ((options (copy-list (cl-llm-provider-api:wire-request-options projection))))
      (multiple-value-bind (context ephemeral-messages)
          (claude-cli--context-blocks projection provider)
        (setf (getf options :ephemeral-items) nil)
        (let* ((durable-projection
                 (make-instance 'cl-llm-provider-api:wire-request
                  :model (cl-llm-provider-api:wire-request-model projection)
                  :items (cl-llm-provider-api:wire-request-items projection)
                  :prefix (cl-llm-provider-api:wire-request-prefix projection)
                  :suffix nil :options options))
               (durable (call-next-method provider durable-projection tools
                                          :goal-context goal-context
                                          :compaction-p compaction-p)))
          (setf (gethash request *claude-cli-request-parts*)
                (list :messages (json-get durable "messages")
                      :context context
                      :ephemeral-messages ephemeral-messages)))))
    (values request volatile)))

(defmethod cl-llm-provider-api:provider-request-with-output-ceiling :around
    ((provider claude-cli-provider) (request hash-table) ceiling)
  "Carry the projection split through mission output-headroom copies."
  (let ((copy (call-next-method))
        (parts (gethash request *claude-cli-request-parts*)))
    (when parts
      (setf (gethash copy *claude-cli-request-parts*) parts))
    copy))

(defmethod provider-family ((provider claude-cli-provider))
  "Use Autolith's Anthropic projection and stream decoder."
  (declare (ignore provider))
  ':anthropic)

(defmethod provider-account-label ((provider claude-cli-provider))
  "Name the route in transcripts and error messages."
  (declare (ignore provider))
  "Claude Code")

(defmethod provider-prompt-cache-lifetime ((provider claude-cli-provider))
  "Warm CLI processes retain Anthropic's 1-hour subscription prompt cache."
  (declare (ignore provider))
  *claude-cli-idle-timeout-seconds*)

(defmethod provider-prompt-cache-retention-estimate ((provider claude-cli-provider))
  "Estimate prompt cache lifetime for idle compaction scheduling.
Schedules ahead of Autolith's default 30m idle channel unload while the 1h
subscription cache is still hot; overridden by `:prompt-cache-retention-seconds`."
  (min *claude-cli-idle-compaction-retention-seconds*
       (provider-prompt-cache-lifetime provider)))

(defmethod provider-reconfiguration-initargs append ((provider claude-cli-provider))
  "Preserve observed rate-limit snapshots across provider reconfiguration."
  (list :rate-limits (copy-tree (provider-rate-limits provider))))

(defmethod provider-authenticate ((provider claude-cli-provider)
                                  &key stream open-browser-p)
  "Verify and report the login state owned by the Claude Code CLI."
  (declare (ignore open-browser-p))
  (let ((stream (or stream *standard-output*)))
    (multiple-value-bind (document exit-code)
        (claude-cli--auth-status-document)
      (unless (and (json-object-p document)
                   (json-true-p (json-get document "loggedIn")))
        (error 'authentication-error
               :message (format nil "Claude Code is not logged in (exit ~D). Run `claude auth login`."
                                exit-code)))
      ;; Refresh local availability cache immediately.
      (bt:with-lock-held (*claude-cli-auth-status-lock*)
        (setf *claude-cli-auth-status-cache*
              (list :status :available
                    :checked-at (claude-cli--monotonic-seconds)
                    :executable (claude-cli--executable)
                    :config-dir (claude-cli--config-dir))))
      (format stream
              "~&Claude Code is logged in as ~A~@[ (~A)~]~@[ — ~A~].~%"
              (or (json-get document "email") "an unknown account")
              (json-get document "subscriptionType")
              (json-get document "orgName"))))
  "Claude Code login state was verified by Autolith.")

(defun claude-cli--open-turn (provider request conversation)
  "Acquire or launch a Claude CLI process for REQUEST, dispatch the turn, and
return (VALUES SSE-STREAM 200 NIL)."
  (let* ((configuration (provider-configuration provider))
         (model (json-get request "model"))
         (system-text (claude-cli--system-text request))
         (parts (gethash request *claude-cli-request-parts*))
         (context (or (getf parts :context) #()))
         (ephemeral-messages (or (getf parts :ephemeral-messages) #()))
         (raw-messages (or (getf parts :messages) (json-get request "messages") #()))
         (messages (claude-cli--unmarked-messages raw-messages))
         (cwd (let ((wd (config :working-directory configuration)))
                (and wd (namestring wd))))
         (conv-id (and conversation (conversation-identifier conversation)))
         (handoff-p (not (null conv-id)))
         (effective-tools (claude-cli--effective-request-tools request))
         (mcp-tools (claude-cli--mcp-tool-definitions effective-tools))
         (reverse-map (claude-cli--build-tool-reverse-map effective-tools))
         (thinking (claude-cli--resolve-thinking provider request))
         (signature (list :model model
                          :system-text system-text
                          :cwd cwd
                          :handoff-p handoff-p)))
    (multiple-value-bind (parked lease)
        (claude-cli--pool-take conv-id)
      (let ((active-proc nil)
            (success-p nil))
        (unwind-protect
             (progn
               ;; Guard against continuing a parked process whose previous turn
               ;; already spilled into usage credits when disallowed.
               (when (and parked
                          (not (claude-cli--allow-usage-credits-p))
                          (let ((rl (bt:with-lock-held ((claude-cli--process-state-lock parked))
                                      (claude-cli--process-last-rate-limit parked))))
                            (claude-cli--charged-to-usage-credits-p rl)))
                 (let ((rl (bt:with-lock-held ((claude-cli--process-state-lock parked))
                             (claude-cli--process-last-rate-limit parked))))
                   (claude-cli--retire-process-async parked)
                   (setf parked nil)
                   (error 'provider-error
                          :message (claude-cli--usage-credits-error-message rl)
                          :code "billing_error")))
               ;; Update before try-reuse releases any held tool results. The
               ;; next HTTP request must see this call's context, including NIL.
               (when (and parked (claude-cli--process-relay parked))
                 (claude-cli--update-relay (claude-cli--process-relay parked)
                                           context ephemeral-messages))
               ;; Processes parked before a plugin reload have no context relay.
               ;; Replay those once rather than silently dropping temporary context.
               (let ((reuse-mode
                       (and parked (claude-cli--process-relay parked)
                            (claude-cli--try-reuse-parked
                             parked messages signature thinking mcp-tools reverse-map))))
                 (if reuse-mode
                     (setf active-proc parked
                           parked nil)
                     (progn
                       (when parked
                         (claude-cli--retire-process-async parked)
                         (setf parked nil))
                       ;; Spawn fresh process and send history (direct, structured, or flat).
                       (labels ((spawn-fresh ()
                                  (claude-cli--spawn-process
                                   configuration
                                   :model model
                                   :system-text system-text
                                   :cwd cwd
                                   :thinking thinking
                                   :signature signature
                                   :handoff-p handoff-p
                                   :context context
                                   :ephemeral-messages ephemeral-messages
                                   :mcp-tools mcp-tools
                                   :reverse-map reverse-map)))
                         (let ((frames (claude-cli--build-structured-frames messages model)))
                           (cond
                             ;; Single user message: fast path, no import needed.
                             ((and frames (= (length frames) 1))
                              (let ((proc (spawn-fresh)))
                                (setf active-proc proc)
                                (claude-cli--proc-send-user proc (second (first frames)))
                                (setf (claude-cli--process-acknowledged-messages proc) messages)))
                             ;; Multi-message history: try structured import, fallback to flat.
                             (frames
                              (let ((proc (spawn-fresh)))
                                (setf active-proc proc)
                                (if (claude-cli--proc-import-history proc frames)
                                    (setf (claude-cli--process-acknowledged-messages proc) messages)
                                    (progn
                                      (claude-cli--retire-process-async proc)
                                      (setf active-proc nil)
                                      (let ((fallback-proc (spawn-fresh)))
                                        (setf active-proc fallback-proc)
                                        (claude-cli--proc-send-user
                                         fallback-proc
                                         (claude-cli--flat-replay-blocks messages))
                                        (setf (claude-cli--process-acknowledged-messages fallback-proc)
                                              messages))))))
                             ;; Degenerate/non-user-ending history: flat fallback.
                             (t
                              (let ((proc (spawn-fresh)))
                                (setf active-proc proc)
                                (claude-cli--proc-send-user
                                 proc
                                 (claude-cli--flat-replay-blocks messages))
                                (setf (claude-cli--process-acknowledged-messages proc)
                                      messages)))))))))
               (when (and conversation (fboundp 'anthropic--note-dispatched-request))
                 (funcall (symbol-function 'anthropic--note-dispatched-request)
                          conversation request))
               (let ((stream (make-instance 'claude-cli-sse-stream
                                            :provider provider
                                            :proc active-proc
                                            :conversation-id conv-id
                                            :lease-token lease
                                            :reverse-map reverse-map)))
                 (setf success-p t)
                 (values stream 200 nil)))
          (unless success-p
            (when parked
              (claude-cli--retire-process-async parked))
            (when active-proc
              (claude-cli--retire-process-async active-proc))
            (claude-cli--pool-release-lease conv-id lease)))))))

(defmethod provider-open-response-stream
    ((provider claude-cli-provider) (request hash-table)
     &key credentials conversation)
  "Run one Claude Code CLI turn and serve its stream as Anthropic SSE."
  (declare (ignore credentials))
  (claude-cli--open-turn provider request conversation))

;;;; -- Registration & Status Command --

(defun claude-cli--version-string ()
  "Return the installed Claude Code CLI version line, or NIL on failure."
  (handler-case
      (multiple-value-bind (stdout stderr exit-code)
          (claude-cli--run-probe '("--version") :timeout-seconds 5)
        (declare (ignore stderr))
        (when (eql exit-code 0)
          (let ((trimmed (string-trim '(#\Space #\Tab #\Newline #\Return) stdout)))
            (when (plusp (length trimmed))
              trimmed))))
    (error () nil)))

(defun claude-cli--pool-counts ()
  "Return (VALUES PARKED-COUNT HELD-TOOL-COUNT) for the warm CLI process pool."
  (let ((parked 0)
        (held 0))
    (bt:with-lock-held (*claude-cli-pool-lock*)
      (maphash (lambda (k entry)
                 (declare (ignore k))
                 (incf parked)
                 (let ((proc (getf entry :process)))
                   (when (and proc
                              (bt:with-lock-held ((claude-cli--process-state-lock proc))
                                (claude-cli--process-turn-active-p proc)))
                     (incf held))))
               *claude-cli-parked*))
    (values parked held)))

(defun claude-cli-status-info ()
  "Inspect the current Claude Code CLI login, version, and pool state.
Returns a plist suitable for display or programmatic inspection."
  (multiple-value-bind (doc exit-code)
      (claude-cli--auth-status-document)
    (multiple-value-bind (parked held)
        (claude-cli--pool-counts)
      (let* ((live-ids (funcall *claude-cli-live-channel-ids-function*))
             (pool-cap (claude-cli--effective-pool-cap live-ids))
             (logged-in-p (and (json-object-p doc)
                               (json-true-p (json-get doc "loggedIn")))))
        (list :logged-in logged-in-p
              :exit-code exit-code
              :email (and (json-object-p doc) (json-get doc "email"))
              :org (and (json-object-p doc) (json-get doc "orgName"))
              :subscription (and (json-object-p doc) (json-get doc "subscriptionType"))
              :auth-method (and (json-object-p doc) (json-get doc "authMethod"))
              :expires-at (and (json-object-p doc) (json-get doc "loginExpiresAt"))
              :config-dir (or (claude-cli--config-dir)
                              (and (json-object-p doc) (json-get doc "configDirectory")))
              :executable (claude-cli--executable)
              :version (claude-cli--version-string)
              :parked-processes parked
              :pool-cap pool-cap
              :live-channels (length live-ids)
              :held-tool-processes held
              :usage-credits (if (claude-cli--allow-usage-credits-p) :allowed :guarded))))))

(defun claude-cli--status-entry (info)
  "Render Claude Code CLI status INFO as styled Autolith terminal spans."
  (let* ((logged-in-p (getf info :logged-in))
         (account-value
           (if logged-in-p
               (format nil "~A~@[ (~A)~]~@[ — ~A~]"
                       (or (getf info :email) "unknown account")
                       (getf info :subscription)
                       (getf info :org))
               (format nil "not logged in (exit ~D) — run `claude auth login`"
                       (or (getf info :exit-code) -1))))
         (fields
           (remove
            nil
            (list
             (list "account" account-value)
             (and logged-in-p (getf info :auth-method)
                  (list "auth" (getf info :auth-method)))
             (and logged-in-p (getf info :expires-at)
                  (list "login expires" (getf info :expires-at)))
             (list "cli"
                   (format nil "~A~@[ (~A)~]"
                           (getf info :executable)
                           (getf info :version)))
             (and (getf info :config-dir)
                  (list "config dir" (getf info :config-dir)))
             (list "warm pool"
                   (format nil "~D/~D parked~@[ (~D live channels)~]~@[ (~D awaiting tool)~]"
                           (getf info :parked-processes)
                           (or (getf info :pool-cap) *claude-cli-max-parked-processes*)
                           (let ((live (getf info :live-channels)))
                             (and (integerp live) (plusp live) live))
                           (and (plusp (getf info :held-tool-processes))
                                (getf info :held-tool-processes))))
             (list "usage credits"
                   (if (eq (getf info :usage-credits) :allowed)
                       "allowed"
                       "guarded (stops on overage)")))))
         (width (reduce #'max fields :key (lambda (row) (length (first row))) :initial-value 0)))
    (append
     (list (terminal-span :brand "# claude-cli")
           (terminal-span :dim (format nil " subscription~%")))
     (loop for (label value) in fields
           append (list (terminal-span :dim (format nil "  ~VA  " width label))
                        (terminal-span (if (and (string= label "account") (not logged-in-p))
                                           :failure
                                           :plain)
                                       (format nil "~A~%" value)))))))

(define-application-command claude-cli--status-command
    (:name              "claude-cli-status"
     :help-topic        :runtime
     :help-order        20
     :argument          nil
     :description       "show Claude Code CLI account, version, and pool status"
     :tip               "shows the logged-in Claude subscription account, CLI version, warm process pool, and usage-credit guard."
     :busy-behavior     :inspect
     :terminal-behavior :shared)
    (application)
  (let ((info (claude-cli-status-info)))
    (application-present application (claude-cli--status-entry info))
    (values ':continue info)))

(defun claude-cli-provider-create (configuration &key reasoning-summaries-p)
  "Create the Claude Code CLI provider for CONFIGURATION."
  (declare (ignore reasoning-summaries-p))
  (make-instance 'claude-cli-provider
                 :configuration configuration
                 :credential-manager
                 (make-instance 'claude-cli-credential-manager
                                :primary-source
                                (make-instance 'claude-cli-credential-source
                                               :pathname
                                               (merge-pathnames
                                                "claude-cli.sexp"
                                                (config :state-root configuration))))
                 :session-id (make-identifier)))

(defun claude-cli--register-provider ()
  "Register the Claude Code CLI provider idempotently."
  (register-provider
   "claude-cli"
   :description "Claude Code CLI (Claude subscription)"
   :family      ':anthropic
   :protocol    ':messages
   :models      (claude-cli--default-model-specs)
   :model-discovery #'claude-cli--discover-models
   :model-discovery-endpoint "cli://claude/models"
   :factory     #'claude-cli-provider-create
   :endpoint    "cli://claude"))

(defun claude-cli--register-commands (&key source)
  "Register Claude Code CLI interactive commands idempotently."
  (let ((resolved-source (or source
                             (and (boundp '*extension-registration-source*)
                                  *extension-registration-source*)
                             ':user)))
    (register-application-command
     (application-command-create
      :definition-name   'claude-cli--status-command
      :name              "claude-cli-status"
      :aliases           '()
      :argument          nil
      :description       "show Claude Code CLI account, version, and pool status"
      :tip               "shows the logged-in Claude subscription account, CLI version, warm process pool, and usage-credit guard."
      :busy-behavior     ':inspect
      :terminal-behavior ':shared
      :help-topic        ':runtime
      :help-order        20
      :lambda-list       '()
      :handler           #'claude-cli--status-command)
     :source resolved-source)))

(defun claude-cli--unregister-commands (&key source)
  "Unregister Claude Code CLI interactive commands."
  (let ((resolved-source (or source
                             (and (boundp '*extension-registration-source*)
                                  *extension-registration-source*)
                             ':user)))
    (when (fboundp 'unregister-application-command)
      (unregister-application-command 'claude-cli--status-command
                                      :source resolved-source))))

(defun claude-cli-lode-activate (context)
  "Activate autolith-claude-cli as an Autolith lode."
  (declare (ignore context))
  (let ((source (or (and (boundp '*extension-registration-source*)
                         *extension-registration-source*)
                    ':user)))
    (claude-cli--register-provider)
    (claude-cli--register-commands :source source)
    (lambda ()
      (claude-cli--unregister-commands :source source)
      (when (fboundp 'unregister-provider)
        (unregister-provider "claude-cli" :source source)))))

(export 'claude-cli-lode-activate '#:autolith)

(claude-cli--register-provider)
