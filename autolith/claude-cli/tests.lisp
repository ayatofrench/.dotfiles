;;; Deterministic tests for the Autolith Claude Code CLI provider plugin.
;;;
;;; Run inside Autolith's SBCL environment:
;;;   /nix/store/...-sbcl-with-packages/bin/sbcl --noinform --non-interactive \
;;;     --eval '(require :asdf)' --eval '(asdf:load-system :autolith :verbose nil)' \
;;;     --load ~/.dotfiles/autolith/claude-cli/tests.lisp

(in-package #:autolith)

(load (merge-pathnames "plugin.lisp" *load-truename*))

(let* ((here (uiop:pathname-directory-pathname *load-truename*))
       (stub (namestring (merge-pathnames "stub-claude.py" here))))

  ;; 1. Subscription environment isolation
  (let* ((env (claude-cli--build-environment
               :probe-p nil
               :base-environ '("PATH=/usr/bin"
                               "ANTHROPIC_API_KEY=sk-ant-leak"
                               "ANTHROPIC_BASE_URL=https://evil.example"
                               "CLAUDE_CODE_USE_BEDROCK=1"
                               "CLAUDE_CODE_EXTRA_BODY={}")))
         (probe-env (claude-cli--build-environment
                     :probe-p t
                     :base-environ '("PATH=/usr/bin" "ANTHROPIC_API_KEY=sk-ant-leak"))))
    (assert (not (some (lambda (e) (uiop:string-prefix-p "ANTHROPIC_API_KEY=" e)) env)))
    (assert (not (some (lambda (e) (uiop:string-prefix-p "ANTHROPIC_BASE_URL=" e)) env)))
    (assert (not (some (lambda (e) (uiop:string-prefix-p "CLAUDE_CODE_USE_BEDROCK=" e)) env)))
    (assert (member "DISABLE_AUTO_COMPACT=1" env :test #'string=))
    (assert (member "CLAUDE_CODE_MAX_RETRIES=0" env :test #'string=))
    (assert (member "MAX_MCP_OUTPUT_TOKENS=999999999" env :test #'string=))
    (assert (member "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1" env :test #'string=))
    (assert (not (member "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1" probe-env :test #'string=)))
    (assert (not (some (lambda (e) (uiop:string-prefix-p "ANTHROPIC_API_KEY=" e)) probe-env))))

  ;; 2. Tool name mapping & reverse map
  (let* ((safe-name "shell__run")
         (dotted-name "deploy.prod")
         (long-name (make-string 55 :initial-element #\a))
         (tools (vector (json-object "name" safe-name "description" "run" "input_schema" (json-object "type" "object"))
                        (json-object "name" dotted-name "description" "dep" "input_schema" (json-object "type" "object"))
                        (json-object "name" long-name "description" "long" "input_schema" (json-object "type" "object"))))
         (rev (claude-cli--build-tool-reverse-map tools)))
    (assert (string= (claude-cli--mcp-tool-name safe-name) safe-name))
    (assert (<= (length (claude-cli--claude-tool-name dotted-name)) 64))
    (assert (<= (length (claude-cli--claude-tool-name long-name)) 64))
    (assert (string= (claude-cli--map-claude-tool-to-wire
                      (claude-cli--claude-tool-name safe-name) rev)
                     safe-name))
    (assert (string= (claude-cli--map-claude-tool-to-wire
                      (claude-cli--claude-tool-name dotted-name) rev)
                     dotted-name))
    (assert (string= (claude-cli--map-claude-tool-to-wire
                      (claude-cli--claude-tool-name long-name) rev)
                     long-name)))

  ;; 3. Tool choice filtering (none / forced / auto)
  (let* ((t1 (json-object "name" "shell__run" "description" "run" "input_schema" (json-object "type" "object")))
         (t2 (json-object "name" "compaction__submit" "description" "cmp" "input_schema" (json-object "type" "object")))
         (req-none (json-object "tools" (vector t1 t2) "tool_choice" (json-object "type" "none")))
         (req-forced (json-object "tools" (vector t1 t2)
                                  "tool_choice" (json-object "type" "tool" "name" "compaction__submit")))
         (req-auto (json-object "tools" (vector t1 t2) "tool_choice" (json-object "type" "auto"))))
    (assert (= 0 (length (claude-cli--effective-request-tools req-none))))
    (assert (= 1 (length (claude-cli--effective-request-tools req-forced))))
    (assert (string= "compaction__submit"
                     (json-get (aref (claude-cli--effective-request-tools req-forced) 0) "name")))
    (assert (= 2 (length (claude-cli--effective-request-tools req-auto)))))

  ;; Projection boundary: context is accounted in the ordinary request but is
  ;; never imported into the CLI transcript or acknowledged as durable history.
  (let* ((provider (make-instance 'claude-cli-provider))
         (question (json-object "type" "message" "role" "user"
                                "content" "question"))
         (call (json-object "type" "function_call" "call_id" "call1"
                            "name" "test" "arguments" "{}"))
         (result (json-object "type" "function_call_output" "call_id" "call1"
                              "output" "answer")))
    (labels ((encode (items suffix)
               (provider-request-object
                provider
                (make-instance 'cl-llm-provider-api:wire-request
                 :model "claude-sonnet-5-5" :items items
                 :prefix '("stable system") :suffix suffix)
                #())))
      (let* ((first (encode (list question) '("old context")))
             (next (encode (list question call result) '("new context")))
             (empty (encode (list question call result) nil))
             (old-parts (gethash first *claude-cli-request-parts*))
             (new-parts (gethash next *claude-cli-request-parts*))
             (empty-parts (gethash empty *claude-cli-request-parts*))
             (old-history (claude-cli--unmarked-messages (getf old-parts :messages)))
             (new-history (claude-cli--unmarked-messages (getf new-parts :messages))))
        (assert (= 3 (length new-history)))
        (assert (claude-cli--messages-prefix-match-p new-history old-history))
        (assert (claude-cli--message-all-tool-results-p (aref new-history 2)))
        (assert (= 1 (length (getf old-parts :context))))
        (assert (string= "new context" (json-get (aref (getf new-parts :context) 0) "text")))
        (assert (zerop (length (getf empty-parts :context))))
        (assert (equalp (getf new-parts :messages) (getf empty-parts :messages)))
        (let ((limited (cl-llm-provider-api:provider-request-with-output-ceiling
                        provider next 128)))
          (assert (not (eq limited next)))
          (assert (eq (gethash limited *claude-cli-request-parts*) new-parts)))
        ;; Full encoded requests still expose context for usage accounting.
        (assert (= 2 (length (json-get (aref (json-get first "messages") 0) "content"))))
        (assert (not (claude-cli--messages-prefix-match-p
                      (json-get next "messages") (json-get first "messages")))))
      ;; The context encoder preserves rich user content and rejects assistant
      ;; turns rather than silently changing their role.
      (let* ((image (json-object "type" "input_image"
                                "image_url" "data:image/png;base64,AA=="))
             (projection (make-instance 'cl-llm-provider-api:wire-request
                          :model "claude-sonnet-5-5"
                          :options (list :ephemeral-items
                                         (list (json-object "type" "message" "role" "user"
                                                            "content" (vector image))))
                          :suffix '("extra")))
             (blocks (claude-cli--context-blocks projection)))
        (assert (= 2 (length blocks)))
        (assert (string= "image" (json-get (aref blocks 0) "type")))
        (assert (string= "extra" (json-get (aref blocks 1) "text"))))
      (let ((projection (make-instance 'cl-llm-provider-api:wire-request
                         :model "claude-sonnet-5-5"
                         :options (list :ephemeral-items
                                        (list (json-object "type" "message" "role" "assistant"
                                                           "content" "context"))))))
        (assert (handler-case (progn (claude-cli--context-blocks projection) nil)
                  (provider-error () t))))
      ;; Regression: :next-response barrier-blocked tool calls (e.g. a sibling
      ;; tool call emitted alongside skill.load) place an assistant function_call
      ;; and user function_call_output in :ephemeral-items. Keep durable history
      ;; clean and carry the alternating assistant/user exchange separately for
      ;; relay injection with Claude CLI MCP tool names.
      (let* ((blocked-call (json-object "type" "function_call" "call_id" "blocked1"
                                        "namespace" "fs" "name" "read"
                                        "arguments" "{\"path\":\"a\"}"))
             (blocked-out (json-object "type" "function_call_output" "call_id" "blocked1"
                                       "output" "Not executed due to barrier"))
             (projection (make-instance 'cl-llm-provider-api:wire-request
                          :model "claude-sonnet-5-5"
                          :items (list question call result)
                          :prefix '("stable system")
                          :suffix '("skill instructions")
                          :options (list :ephemeral-items (list blocked-call blocked-out)))))
        (multiple-value-bind (blocks eph-msgs)
            (claude-cli--context-blocks projection provider)
          (assert (zerop (length blocks)))
          (assert (= 2 (length eph-msgs)))
          (assert (equal "assistant" (json-get (aref eph-msgs 0) "role")))
          (let ((tu (aref (json-get (aref eph-msgs 0) "content") 0)))
            (assert (equal "tool_use" (json-get tu "type")))
            (assert (equal "blocked1" (json-get tu "id")))
            (assert (claude-cli--handoff-tool-p (json-get tu "name"))))
          (assert (equal "user" (json-get (aref eph-msgs 1) "role")))
          (let ((uc (json-get (aref eph-msgs 1) "content")))
            (assert (= 2 (length uc)))
            (assert (equal "tool_result" (json-get (aref uc 0) "type")))
            (assert (equal "skill instructions" (json-get (aref uc 1) "text")))))
        (let* ((req (provider-request-object provider projection #()))
               (parts (gethash req *claude-cli-request-parts*)))
          (assert (= 3 (length (getf parts :messages))))
          (assert (zerop (length (getf parts :context))))
          (assert (= 2 (length (getf parts :ephemeral-messages))))))))

  ;; 4. Stub end-to-end tests: auth, discovery, warm reuse, held tool handoff,
  ;;    live tool update, structured import, rate limits, usage-credit guard.
  (let* ((*claude-cli-executable* stub)
         (*claude-cli-allow-usage-credits* nil)
         (*claude-cli-auth-status-cache* nil)
         (temp-root (merge-pathnames
                     (format nil "autolith-claude-cli-test-~A/" (make-identifier))
                     (uiop:temporary-directory)))
         (cfg (make-configuration :model "claude-sonnet-5-5"
                                  :model-provider "claude-cli"
                                  :reasoning-effort "medium"
                                  :working-directory temp-root
                                  :cache-root (merge-pathnames "cache/" temp-root)
                                  :state-root (merge-pathnames "state/" temp-root)
                                  :data-root (merge-pathnames "data/" temp-root)
                                  :config-root (merge-pathnames "config/" temp-root)))
         (provider (claude-cli-provider-create cfg)))
    (ensure-directories-exist temp-root)
    (unwind-protect
         (progn
           ;; 4a. Auth, local credential status & claude-cli-status-info
           (let ((out (with-output-to-string (s)
                        (provider-authenticate provider :stream s))))
             (assert (search "test@example.com" out))
             (assert (search "max" out)))
           (assert (eq :available (credential-manager-local-status
                                   (provider-credential-manager provider))))
           (let ((status (claude-cli-status-info)))
             (assert (getf status :logged-in))
             (assert (string= (getf status :email) "test@example.com"))
             (assert (string= (getf status :org) "TestOrg"))
             (assert (string= (getf status :subscription) "max"))
             (assert (search "2.1.332" (getf status :version)))
             (assert (eq (getf status :usage-credits) :guarded))
             (assert (consp (claude-cli--status-entry status))))

           ;; 4b. Zero-token account model discovery
           (let ((models (claude-cli--discover-models cfg)))
             (assert (= (length models) 2))
             (assert (string= (getf (first models) :name) "claude-sonnet-5-5"))
             (assert (= (getf (first models) :context-window) 1000000))
             (assert (string= (getf (second models) :name) "claude-haiku-4-5-20251001")))

           ;; Helper to execute one request through cl-llm-provider-api's real Anthropic SSE decoder!
           (let ((conv (make-instance 'conversation :identifier (format nil "conv-~A" (make-identifier))))
                 (wire-tool-name (cl-llm-provider-api:provider-wire-tool-name provider "shell" "run"))
                  (extra-tool-name (cl-llm-provider-api:provider-wire-tool-name provider "file" "read"))
                  (context-seq 0))
              (labels ((make-req (messages &key (system "You are Autolith.") tools)
                        (let ((r (json-object
                                  "model" "claude-sonnet-5-5"
                                  "system" (vector (json-object "type" "text" "text" system))
                                  "messages" messages
                                  "max_tokens" 4096
                                  "stream" t)))
                          (when tools
                            (setf (gethash "tools" r) tools))
                          ;; Exercise actual open-turn warm reuse with the split
                          ;; metadata and a moving suffix, not just its guards.
                          (let ((context (if (= (incf context-seq) 4)
                                             #()
                                             (vector (json-object "type" "text" "text"
                                                                  (format nil "context-~D" context-seq))))))
                            (setf (gethash r *claude-cli-request-parts*)
                                  (list :messages messages :context context)
                                  (gethash "messages" r)
                                  (coerce
                                   (cl-llm-provider-api::anthropic--append-user-texts
                                    (map 'list #'json-object-copy messages)
                                    (loop for block across context collect (json-get block "text")))
                                   'vector)))
                          r))
                      (run-req (req &optional (conversation conv))
                        (let* ((events nil)
                               (result
                                 (cl-llm-provider-api::provider-execute-request
                                  provider req
                                  :event-callback (lambda (ev) (push ev events))
                                  :transport (lambda (r)
                                               (provider-open-response-stream
                                                provider r :credentials nil :conversation conversation)))))
                          (let* ((entry (bt:with-lock-held (*claude-cli-pool-lock*)
                                          (gethash (conversation-identifier conversation)
                                                   *claude-cli-parked*)))
                                 (proc (getf entry :process))
                                 (relay (and proc (claude-cli--process-relay proc))))
                            (assert relay)
                            (bt:with-lock-held ((claude-cli--relay-lock relay))
                              (assert (equalp (claude-cli--relay-context relay)
                                              (getf (gethash req *claude-cli-request-parts*) :context)))))
                          result))
                      (result-text (res)
                        (let* ((item (first (provider-result-output-items res)))
                               (content (and item (json-get item "content"))))
                          (and (vectorp content) (plusp (length content))
                               (json-get (aref content 0) "text")))))

               ;; 4c. Turn 1 -> warm Turn 2 on SAME PID, plus rate-limit capture
               (let* ((m1 (vector (json-object "role" "user"
                                               "content" (vector (json-object "type" "text" "text" "hello")))))
                      (r1 (run-req (make-req m1)))
                      (t1 (result-text r1))
                      (pid1 (subseq t1 (+ (search "pid=" t1) 4)
                                    (position #\Space t1 :start (search "pid=" t1)))))
                 (assert (search "env_key=STRIPPED" t1))
                 (assert (not (null (provider-rate-limits provider))))
                 (assert (= 25.0 (getf (getf (provider-rate-limits provider) :primary) :used-percent)))
                 (let* ((m2 (vector (aref m1 0)
                                    (json-object "role" "assistant"
                                                 "content" (vector (json-object "type" "text" "text" t1)))
                                    (json-object "role" "user"
                                                 "content" (vector (json-object "type" "text" "text" "second")))))
                        (r2 (run-req (make-req m2)))
                        (t2 (result-text r2)))
                   (assert (search (format nil "pid=~A " pid1) t2))
                   (assert (search "hist=3" t2))

                   ;; 4d. Live tool list update + Held tool-call handoff across turns on SAME PID!
                   (let* ((tools1 (vector (json-object "name" wire-tool-name
                                                       "description" "run shell"
                                                       "input_schema" (json-object "type" "object"))))
                          (m3 (vector (aref m2 0) (aref m2 1) (aref m2 2)
                                      (json-object "role" "assistant"
                                                   "content" (vector (json-object "type" "text" "text" t2)))
                                      (json-object "role" "user"
                                                   "content" (vector (json-object "type" "text" "text" "TRIGGER_TOOL")))))
                          (r3 (run-req (make-req m3 :tools tools1)))
                          (calls (provider-result-tool-calls r3)))
                     (assert (= 1 (length calls)))
                     (let* ((call (first calls))
                            (call-id (json-get call "call_id")))
                       ;; Verify Anthropic decoder decoded namespace & name cleanly!
                       (assert (string= (json-get call "namespace") "shell"))
                       (assert (string= (json-get call "name") "run"))
                       (assert (eq :continue (provider-result-turn-completion r3)))
                       ;; Now supply tool_result and add a second tool -> handoff on SAME PID!
                       (let* ((tools2 (vector (aref tools1 0)
                                              (json-object "name" extra-tool-name
                                                           "description" "read file"
                                                           "input_schema" (json-object "type" "object"))))
                              (m4 (vector (aref m3 0) (aref m3 1) (aref m3 2) (aref m3 3) (aref m3 4)
                                          (json-object
                                           "role" "assistant"
                                           "content" (vector (json-object "type" "tool_use"
                                                                          "id" call-id
                                                                          "name" wire-tool-name
                                                                          "input" (json-object "cmd" "echo hi"))))
                                          (json-object
                                           "role" "user"
                                           "content" (vector (json-object "type" "tool_result"
                                                                          "tool_use_id" call-id
                                                                          "content" "hi-from-autolith")))))
                              (r4 (run-req (make-req m4 :tools tools2)))
                              (t4 (result-text r4)))
                         (assert (search (format nil "pid=~A " pid1) t4))
                         (assert (search "tool_out=hi-from-autolith" t4))
                         (assert (search "tools=2" t4))

                         ;; 4e. Changed system prompt triggers fresh PID + structured history import!
                         (let* ((m5 (vector (aref m4 0) (aref m4 1) (aref m4 2) (aref m4 3) (aref m4 4)
                                            (aref m4 5) (aref m4 6)
                                            (json-object "role" "assistant"
                                                         "content" (vector (json-object "type" "text" "text" t4)))
                                            (json-object "role" "user"
                                                         "content" (vector (json-object "type" "text" "text" "after-prompt-change")))))
                                (r5 (run-req (make-req m5 :system "Updated system prompt." :tools tools2)))
                                (t5 (result-text r5)))
                           (assert (not (search (format nil "pid=~A " pid1) t5)))
                           (assert (search "hist=9" t5))))))))

               ;; 4f. Usage-credit guard stops overage turns with billing_error
               (let ((caught-p nil))
                 (handler-case
                     (run-req (make-req (vector (json-object "role" "user"
                                                             "content" (vector (json-object "type" "text" "text" "TRIGGER_OVERAGE"))))))
                   (provider-error (err)
                     (setf caught-p (and (equal (provider-error-code err) "billing_error")
                                         (not (null (search "usage credits"
                                                            (cl-llm-provider-api:provider-api-error-message err))))))))
                 (assert caught-p)))))
      (claude-cli-retire-all)
      (ignore-errors (uiop:delete-directory-tree temp-root :validate t))))

  ;; 5. Annealing submit schema annotation and evidence trace-ID normalization
  (let* ((ev-items (json-object "type" "string"))
         (evidence (json-object "type" "array" "items" ev-items))
         (dec-props (json-object "id" (json-object "type" "string")
                                 "evidence" evidence))
         (dec-items (json-object "type" "object" "properties" dec-props))
         (decisions (json-object "type" "array" "items" dec-items))
         (schema (json-object "type" "object"
                              "properties" (json-object "decisions" decisions)))
         (tools (vector (json-object "name" "annealing__submit"
                                     "description" "Submit review."
                                     "input_schema" schema)))
         (defs (claude-cli--mcp-tool-definitions tools))
         (annotated-schema (json-get (aref defs 0) "inputSchema"))
         (annotated-ev (json-get
                        (json-get
                         (json-get
                          (json-get (json-get annotated-schema "properties") "decisions")
                          "items")
                         "properties")
                        "evidence")))
    ;; Original schema is not mutated, while exposed MCP schema carries bare-ID guidance.
    (assert (null (json-get evidence "description")))
    (assert (stringp (json-get annotated-ev "description")))
    (assert (stringp (json-get (json-get annotated-ev "items") "description")))
    ;; Normalization strips trailing commentary and deduplicates while preserving valid IDs.
    (assert (string= (claude-cli--normalize-annealing-evidence-entry
                      "m53d67c0be9d8194a3c01: seq 840 audit")
                     "m53d67c0be9d8194a3c01"))
    (assert (string= (claude-cli--normalize-annealing-evidence-entry
                      "  mc2bf11e2f5377f2c6c30 seq 891 shows cmd")
                     "mc2bf11e2f5377f2c6c30"))
    (assert (string= (claude-cli--normalize-annealing-evidence-entry
                      "m53d67c0be9d8194a3c01")
                     "m53d67c0be9d8194a3c01"))
    (assert (string= (claude-cli--normalize-annealing-evidence-entry "not-a-trace-id")
                     "not-a-trace-id"))
    (let* ((raw (json-encode
                 (json-object
                  "decisions"
                  (vector
                   (json-object
                    "id" "va-test"
                    "evidence" (vector "mc2bf11e2f5377f2c6c30: seq 891 first"
                                       "mc2bf11e2f5377f2c6c30: seq 1242 second"
                                       "m53d67c0be9d8194a3c01 seq 840"))))))
           (norm-doc (json-decode (claude-cli--normalize-annealing-submit-json raw)))
           (norm-ev (json-get (aref (json-get norm-doc "decisions") 0) "evidence")))
      (assert (equalp norm-ev #("mc2bf11e2f5377f2c6c30" "m53d67c0be9d8194a3c01"))))
    ;; SSE stream buffers annealing__submit deltas and emits normalized JSON on stop.
    (let* ((rev (claude-cli--build-tool-reverse-map tools))
           (stream (make-instance 'claude-cli-sse-stream
                                  :provider nil :proc nil :reverse-map rev))
           (start (json-object
                   "type" "content_block_start"
                   "index" 1
                   "content_block" (json-object
                                    "type" "tool_use"
                                    "id" "toolu_ann1"
                                    "name" (claude-cli--claude-tool-name "annealing__submit")
                                    "input" (json-object))))
           (d1 (json-object
                "type" "content_block_delta"
                "index" 1
                "delta" (json-object "type" "input_json_delta"
                                     "partial_json" "{\"decisions\":[{\"evidence\":[\"m53d67c0be9d8194a3c01: note")))
           (d2 (json-object
                "type" "content_block_delta"
                "index" 1
                "delta" (json-object "type" "input_json_delta"
                                     "partial_json" " here\"]}]}")))
           (stop (json-object "type" "content_block_stop" "index" 1)))
      (multiple-value-bind (f0 e0) (claude-cli--rewrite-stream-event stream start)
        (assert e0)
        (assert (search "\"annealing__submit\"" f0)))
      (multiple-value-bind (f1 e1) (claude-cli--rewrite-stream-event stream d1)
        (declare (ignore f1))
        (assert (not e1)))
      (multiple-value-bind (f2 e2) (claude-cli--rewrite-stream-event stream d2)
        (declare (ignore f2))
        (assert (not e2)))
      (multiple-value-bind (f3 e3) (claude-cli--rewrite-stream-event stream stop)
        (assert e3)
        (assert (search "m53d67c0be9d8194a3c01" f3))
        (assert (not (search "note here" f3)))
        (assert (search "content_block_stop" f3)))))

  ;; 6. Dynamic warm pool scaling with live subagent channels + eviction preference.
  (let ((*claude-cli-max-parked-processes* 4)
        (*claude-cli-pool-headroom* 2)
        (*claude-cli-pool-hard-cap* 32))
    (assert (= 4 (claude-cli--effective-pool-cap nil 0)))
    (assert (= 4 (claude-cli--effective-pool-cap '("c1" "c2") 0)))
    (assert (= 5 (claude-cli--effective-pool-cap '("c1" "c2" "c3") 0)))
    (assert (= 7 (claude-cli--effective-pool-cap '("c1" "c2" "c3" "c4" "c5") 0)))
    (assert (= 8 (claude-cli--effective-pool-cap '("c1") 6)))
    (assert (= 32 (claude-cli--effective-pool-cap
                   (loop for i below 40 collect (format nil "c~D" i)) 0)))
    ;; With 5 live channels (cap = 7), parking 6 channels keeps all 6 warm;
    ;; when an 8th parks, a non-live channel is evicted before any live channel.
    (let* ((live '("live-1" "live-2" "live-3" "live-4" "live-5"))
           (*claude-cli-live-channel-ids-function* (lambda () live))
           (make-fake-proc (lambda () (%make-claude-cli-process :alive-p t :turn-active-p nil))))
      (claude-cli-retire-all)
      (unwind-protect
           (progn
             ;; Park 5 live channels + 2 dead/closed channels = 7 total (fits cap 7).
             (dolist (id (list "live-1" "dead-1" "live-2" "live-3" "live-4" "dead-2" "live-5"))
               (multiple-value-bind (prev tok) (claude-cli--pool-take id)
                 (declare (ignore prev))
                 (assert (claude-cli--pool-park id tok (funcall make-fake-proc) 3600))))
             (assert (= 7 (hash-table-count *claude-cli-parked*)))
             ;; Park an 8th channel: must evict dead-1 (oldest non-live), keeping all 5 live channels.
             (multiple-value-bind (prev tok) (claude-cli--pool-take "extra-1")
               (declare (ignore prev))
               (assert (claude-cli--pool-park "extra-1" tok (funcall make-fake-proc) 3600)))
             (assert (= 7 (hash-table-count *claude-cli-parked*)))
             (assert (null (gethash "dead-1" *claude-cli-parked*)))
             (dolist (id live)
               (assert (not (null (gethash id *claude-cli-parked*)))))
             ;; When subagents finish and close (live shrinks from 5 to 1 -> cap drops to 4),
             ;; claude-cli--pool-sweep proactively shrinks the pool down to 4 while keeping
             ;; the remaining live channel warm.
             (setf live '("live-1"))
             (assert (= 3 (claude-cli--pool-sweep)))
             (assert (= 4 (hash-table-count *claude-cli-parked*)))
             (assert (not (null (gethash "live-1" *claude-cli-parked*)))))
        (claude-cli-retire-all))))

  ;; Idle-compaction retention estimate fires ahead of Autolith's 30m channel unload
  ;; while keeping the declared cache lifetime at the full 1h warm process TTL.
  (let ((provider (make-instance 'claude-cli-provider)))
    (assert (= 3600 (provider-prompt-cache-lifetime provider)))
    (assert (= 1500 (provider-prompt-cache-retention-estimate provider)))
    (assert (> (provider-prompt-cache-retention-estimate provider)
               *idle-compaction-lead-seconds*))
    (assert (< (- (provider-prompt-cache-retention-estimate provider)
                  *idle-compaction-lead-seconds*)
               (* 30 60)))
    (let ((*claude-cli-idle-timeout-seconds* 600))
      (assert (= 600 (provider-prompt-cache-retention-estimate provider)))))

  (format t "~&All claude-cli plugin tests passed.~%"))
