;;; Offline relay tests. No account, credentials, or paid requests required.
(in-package #:autolith)
(load (merge-pathnames "relay.lisp" *load-truename*))

(let* ((durable (json-object "type" "text" "text" "durable"))
       (assistant (json-object "role" "assistant" "content"
                              (vector (json-object "type" "thinking" "thinking" "signed" "signature" "sig"))))
       (request (json-object "model" "test" "messages"
                            (vector (json-object "role" "user" "content" (vector durable))
                                    assistant
                                    (json-object "role" "user" "content"
                                                 (vector (json-object "type" "tool_result" "tool_use_id" "t" "content" "ok"))))))
       (context (vector (json-object "type" "text" "text" "temporary")))
       (original (json-encode request))
       (rewritten (claude-cli--relay-rewrite request context))
       (tail (json-get (aref (json-get rewritten "messages") 2) "content")))
  (assert (equal original (json-encode request)))
  (assert (equal (json-encode assistant) (json-encode (aref (json-get rewritten "messages") 1))))
  (assert (= 2 (length tail)))
  (assert (equal "temporary" (json-get (aref tail 1) "text")))
  (assert (equal "1h" (json-get (json-get (aref tail 0) "cache_control") "ttl")))
  (assert (null (json-get (aref tail 1) "cache_control")))
  (assert (= 1 (length (json-get (aref (json-get (claude-cli--relay-rewrite request #()) "messages") 2) "content")))))

;; Retained system/tool 5m/default cache markers must normalize to 1h so they
;; satisfy Anthropic's TTL ordering rule before the 1h durable user marker.
(let* ((request (json-object
                 "system" (vector (json-object "type" "text" "text" "sys1"
                                               "cache_control" (json-object "type" "ephemeral"))
                                  (json-object "type" "text" "text" "sys2"
                                               "cache_control" (json-object "type" "ephemeral" "ttl" "5m")))
                 "tools" (vector (json-object "name" "t1"
                                              "cache_control" (json-object "type" "ephemeral" "ttl" "5m"))
                                 (json-object "name" "t2"
                                              "cache_control" (json-object "type" "ephemeral" "ttl" "5m")))
                 "messages" (vector (json-object "role" "user" "content" "hello"))))
       (rewritten (claude-cli--relay-rewrite request #()))
       (sys (json-get rewritten "system"))
       (tools (json-get rewritten "tools")))
  (assert (equal "1h" (json-get (json-get (aref sys 0) "cache_control") "ttl")))
  (assert (equal "1h" (json-get (json-get (aref sys 1) "cache_control") "ttl")))
  (assert (equal "1h" (json-get (json-get (aref tools 0) "cache_control") "ttl")))
  ;; 4th prefix marker is dropped to preserve Anthropic's 4-breakpoint budget.
  (assert (null (json-get (aref tools 1) "cache_control"))))

;; CLI may put environment/system data after the newest user turn.
(let* ((system (json-object "role" "system" "content" "environment"))
       (request (json-object "messages"
                            (vector (json-object "role" "user" "content" "earlier")
                                    (json-object "role" "assistant" "content" "reply")
                                    (json-object "role" "user" "content" "latest")
                                    system)))
       (original (json-encode request)))
  (dolist (text '("first" "replacement" nil))
    (let* ((context (if text (vector (json-object "type" "text" "text" text)) #()))
           (rewritten (claude-cli--relay-rewrite request context))
           (messages (json-get rewritten "messages"))
           (blocks (json-get (aref messages 2) "content")))
      (assert (= 4 (length messages)))
      (assert (equal "earlier" (json-get (aref messages 0) "content")))
      (assert (equal "latest" (json-get (aref blocks 0) "text")))
      (assert (equal "1h" (json-get (json-get (aref blocks 0) "cache_control") "ttl")))
      (assert (= (if text 2 1) (length blocks)))
      (when text
        (assert (equal text (json-get (aref blocks 1) "text")))
        (assert (null (json-get (aref blocks 1) "cache_control"))))
      (assert (equal (json-encode system) (json-encode (aref messages 3))))
      (assert (equal original (json-encode request))))))

;; Mock only the upstream request inside this disposable test process. The
;; loopback listener, framing, routing, context updates and SSE copying are real.
(defclass claude-cli--midstream-error-stream (trivial-gray-streams:fundamental-binary-input-stream)
  ((emitted :initform nil :accessor claude-cli--midstream-emitted-p)))

(defmethod trivial-gray-streams:stream-read-byte ((stream claude-cli--midstream-error-stream))
  (if (claude-cli--midstream-emitted-p stream)
      (error "Simulated upstream drop mid-stream")
      (progn
        (setf (claude-cli--midstream-emitted-p stream) t)
        (char-code #\x))))

(let* ((old-request (symbol-function 'dex:request))
       (seen nil)
       (seen-headers nil)
       (mode :ok)
       (payload (format nil "event: ping~%data: {}~%~%"))
       (relay (claude-cli--start-relay (vector (json-object "type" "text" "text" "first"))))
       (thread (claude-cli--relay-thread relay)))
  (unwind-protect
       (progn
         (setf (symbol-function 'dex:request)
               (lambda (url &rest args &key content headers &allow-other-keys)
                 (declare (ignore args))
                 (assert (member url '("https://api.anthropic.com/v1/messages"
                                       "https://api.anthropic.com/v1/messages?beta=true") :test #'equal))
                 (assert (equal "synthetic-test-value" (cdr (assoc "authorization" headers :test #'equal))))
                 (assert (null (assoc "host" headers :test #'equal)))
                 (assert (equal "identity" (cdr (assoc "accept-encoding" headers :test #'equal))))
                 (push headers seen-headers)
                 (push (json-decode (babel:octets-to-string content :encoding :utf-8)) seen)
                 (ecase mode
                   (:ok
                    (values (flexi-streams:make-in-memory-input-stream
                              (babel:string-to-octets payload :encoding :utf-8))
                            200 (json-object "content-type" "text/event-stream")))
                   (:fail-upstream
                    (error "SECRET-UPSTREAM-TOKEN-SHOULD-NOT-LEAK"))
                   #+sbcl
                   (:fail-deadline
                    (error 'sb-sys:deadline-timeout :seconds 600))
                   (:fail-midstream
                    (values (make-instance 'claude-cli--midstream-error-stream)
                            200 (json-object "content-type" "text/event-stream"))))))
         (labels ((call (path &key chunked origin raw-p)
                    (let* ((socket (usocket:socket-connect "127.0.0.1"
                                      (usocket:get-local-port (claude-cli--relay-listener relay))
                                      :element-type '(unsigned-byte 8)))
                           (stream (usocket:socket-stream socket))
                           (body (json-encode (json-object "messages"
                                      (vector (json-object "role" "user" "content" "hello"))))))
                      (unwind-protect
                           (progn
                             (claude-cli--relay-write stream
                               (format nil "POST ~A HTTP/1.1~C~CHost: 127.0.0.1~C~CAuthorization: synthetic-test-value~C~C~A~A~C~C~C~C"
                                       path #\Return #\Newline #\Return #\Newline #\Return #\Newline
                                       (if origin (format nil "Origin: ~A~C~C" origin #\Return #\Newline) "")
                                       (if chunked "Transfer-Encoding: chunked"
                                           (format nil "Content-Length: ~D" (length body)))
                                       #\Return #\Newline #\Return #\Newline))
                             (if chunked
                                 (claude-cli--relay-write stream
                                   (format nil "~X~C~C~A~C~C0~C~C~C~C" (length body)
                                           #\Return #\Newline body #\Return #\Newline
                                           #\Return #\Newline #\Return #\Newline))
                                 (claude-cli--relay-write stream body))
                             (finish-output stream)
                             (let ((status (claude-cli--relay-line stream))
                                   (resp-headers nil))
                               (loop for h = (claude-cli--relay-line stream)
                                     until (zerop (length h))
                                     do (let ((c (position #\: h)))
                                          (when c
                                            (push (cons (string-downcase (subseq h 0 c))
                                                        (string-trim '(#\Space #\Tab) (subseq h (1+ c))))
                                                  resp-headers))))
                               (let* ((is-chunked (equalp "chunked"
                                                          (cdr (assoc "transfer-encoding" resp-headers :test #'equal))))
                                      (bytes (if (and is-chunked (not raw-p))
                                                 (claude-cli--relay-body stream resp-headers)
                                                 (let ((v (make-array 0 :element-type '(unsigned-byte 8)
                                                                        :adjustable t :fill-pointer 0)))
                                                   (loop for b = (read-byte stream nil nil) while b do (vector-push-extend b v))
                                                   v))))
                                 (values status
                                         (babel:octets-to-string bytes :encoding :utf-8)
                                         resp-headers))))
                        (usocket:socket-close socket)))))
           (multiple-value-bind (status body resp-headers)
               (call (concatenate 'string (claude-cli--relay-path relay) "/v1/messages"))
             (assert (search "200" status))
             (assert (equal "chunked" (cdr (assoc "transfer-encoding" resp-headers :test #'equal))))
             (assert (equal payload body)))
           (assert (equal "first" (json-get (aref (json-get (aref (json-get (first seen) "messages") 0) "content") 1) "text")))
           (claude-cli--update-relay relay (vector (json-object "type" "text" "text" "replacement")))
           (assert (search "200" (call (concatenate 'string (claude-cli--relay-path relay) "/v1/messages?beta=true") :chunked t)))
           (assert (equal "replacement" (json-get (aref (json-get (aref (json-get (first seen) "messages") 0) "content") 1) "text")))
           (claude-cli--update-relay relay #())
           (assert (search "200" (call (concatenate 'string (claude-cli--relay-path relay) "/v1/messages"))))
           (assert (= 1 (length (json-get (aref (json-get (first seen) "messages") 0) "content"))))
           ;; Reject wrong paths and browser Origin headers.
           (assert (search "404" (call "/wrong/v1/messages")))
           (assert (search "404" (call (concatenate 'string (claude-cli--relay-path relay) "/v1/other"))))
           (assert (search "404" (call (concatenate 'string (claude-cli--relay-path relay) "/v1/messages")
                                       :origin "http://evil.example")))
           (assert (= 3 (length seen)))
           ;; Safe JSON 502 error body: names stage + condition type, never leaks secret text.
           (setf mode :fail-upstream)
           (multiple-value-bind (status body resp-headers)
               (call (concatenate 'string (claude-cli--relay-path relay) "/v1/messages"))
             (assert (search "502" status))
             (assert (equal "application/json" (cdr (assoc "content-type" resp-headers :test #'equal))))
             (assert (search "upstream" body))
             (assert (null (search "SECRET-UPSTREAM-TOKEN" body))))
           ;; SB-SYS:DEADLINE-TIMEOUT is a serious-condition (not ERROR) in SBCL;
           ;; relay must catch it and return 504 instead of crashing autolithd.
           #+sbcl
           (progn
             (setf mode :fail-deadline)
             (multiple-value-bind (status body resp-headers)
                 (call (concatenate 'string (claude-cli--relay-path relay) "/v1/messages"))
               (assert (search "504" status))
               (assert (equal "application/json" (cdr (assoc "content-type" resp-headers :test #'equal))))
               (assert (search "upstream" body))))
           ;; Mid-stream failure must omit the terminating 0-chunk so HTTP clients detect truncation.
           (setf mode :fail-midstream)
           (multiple-value-bind (status raw-body)
               (call (concatenate 'string (claude-cli--relay-path relay) "/v1/messages") :raw-p t)
             (assert (search "200" status))
             (assert (search "1" raw-body))
             (assert (null (search (format nil "0~C~C~C~C" #\Return #\Newline #\Return #\Newline) raw-body))))))
    (setf (symbol-function 'dex:request) old-request)
    (claude-cli--stop-relay relay))
  (sleep 0.05)
  (assert (not (bt:thread-alive-p thread))))

;; Regression: if normal (close upstream) fails (e.g., OpenSSL 3 SSL_shutdown
;; "shutdown while in init"), claude-cli--close-upstream must retry with :abort t
;; so underlying SSL handles and socket FDs never leak in CLOSE_WAIT.
(defclass claude-cli--failing-close-stream (trivial-gray-streams:fundamental-binary-input-stream)
  ((abort-closed-p :initform nil :accessor claude-cli--failing-close-abort-p)
   (open-p :initform t :accessor claude-cli--failing-close-open-p)))

(defmethod open-stream-p ((stream claude-cli--failing-close-stream))
  (claude-cli--failing-close-open-p stream))

(defmethod close ((stream claude-cli--failing-close-stream) &key abort)
  (if abort
      (progn
        (setf (claude-cli--failing-close-abort-p stream) t
              (claude-cli--failing-close-open-p stream) nil)
        t)
      (error "Simulated SSL_shutdown failure")))

(let ((s (make-instance 'claude-cli--failing-close-stream)))
  (claude-cli--close-upstream s)
  (assert (claude-cli--failing-close-abort-p s))
  (assert (not (open-stream-p s))))

;; Regression: Chipz decompressing-stream does not propagate CLOSE to its wrapped
;; stream; claude-cli--close-upstream must still unwrap and close the underlying stream.
(let* ((inner (make-instance 'claude-cli--failing-close-stream))
       (wrapped (chipz:make-decompressing-stream 'chipz:gzip inner)))
  (claude-cli--close-upstream wrapped)
  (assert (claude-cli--failing-close-abort-p inner))
  (assert (not (open-stream-p inner))))

;; Ephemeral assistant/user exchanges (e.g. barrier-blocked tool calls after skill.load)
;; are inserted right after the latest durable user message (after the 1h cache marker)
;; and before any trailing CLI system/environment message.
(let* ((system (json-object "role" "system" "content" "environment"))
       (request (json-object "messages"
                             (vector (json-object "role" "user" "content" "earlier")
                                     (json-object "role" "assistant" "content"
                                                  (vector (json-object "type" "tool_use"
                                                                       "id" "t1"
                                                                       "name" "mcp__custom-tools__skill__load"
                                                                       "input" (json-object "name" "orchestrate"))))
                                     (json-object "role" "user" "content"
                                                  (vector (json-object "type" "tool_result"
                                                                       "tool_use_id" "t1"
                                                                       "content" "Selected skill orchestrate")))
                                     system)))
       (ephemeral (vector (json-object "role" "assistant" "content"
                                       (vector (json-object "type" "tool_use"
                                                            "id" "t2"
                                                            "name" "mcp__custom-tools__fs__read"
                                                            "input" (json-object "path" "a"))))
                          (json-object "role" "user" "content"
                                       (vector (json-object "type" "tool_result"
                                                            "tool_use_id" "t2"
                                                            "content" "Not executed due to barrier")
                                               (json-object "type" "text"
                                                            "text" "Skill instructions")))))
       (original (json-encode request))
       (rewritten (claude-cli--relay-rewrite request #() ephemeral))
       (msgs (json-get rewritten "messages")))
  (assert (equal original (json-encode request)))
  (assert (= 6 (length msgs)))
  (assert (equal "1h" (json-get (json-get (aref (json-get (aref msgs 2) "content") 0) "cache_control") "ttl")))
  (assert (equal "assistant" (json-get (aref msgs 3) "role")))
  (assert (equal "t2" (json-get (aref (json-get (aref msgs 3) "content") 0) "id")))
  (assert (equal "user" (json-get (aref msgs 4) "role")))
  (assert (equal "Skill instructions" (json-get (aref (json-get (aref msgs 4) "content") 1) "text")))
  (assert (equal (json-encode system) (json-encode (aref msgs 5)))))

;; Canonical session-context relocation (matches live first-turn prefix across
;; structured imports: steering after tool_result, tool_result, new user turn,
;; and both system-message and inline <system-reminder> layouts).
(let* ((env-rem (format nil "<system-reminder>~%# Environment~%ok~%</system-reminder>"))
       (model-rem (format nil "<system-reminder>~%You are powered by Haiku.~%</system-reminder>"))
       (ctx (format nil "<system-reminder>~%As you answer the user's questions, you can use the following context:~%# userEmail~%test@example.com~%</system-reminder>"))
       (ctx-nl (format nil "~A~%" ctx))
       (date-rem (format nil "<system-reminder>~%Today's date is 2026-12-18.~%</system-reminder>"))
       (sys-env (format nil "# Environment~%ok~%~%You are powered by Opus 5.5."))
       (sys-date "Today's date is 2026-12-18.")
       (tool-use (json-object "role" "assistant" "content"
                              (vector (json-object "type" "tool_use" "id" "t1" "name" "x" "input" (json-object)))))
       (tool-res (json-object "type" "tool_result" "tool_use_id" "t1"
                              "content" (vector (json-object "type" "text" "text" (format nil "out~%"))))))
  ;; 1) System-message layout: steering text after tool_result (Claude 5.5).
  (let* ((req (json-object
               "messages"
               (vector (json-object "role" "user" "content" (vector (json-object "type" "text" "text" "prompt")))
                       (json-object "role" "system" "content" sys-env)
                       tool-use
                       (json-object "role" "user" "content"
                                    (vector tool-res
                                            (json-object "type" "text" "text" "steering update")
                                            (json-object "type" "text" "text" ctx)))
                       (json-object "role" "system" "content"
                                    (vector (json-object "type" "text" "text" sys-date))))))
         (rewritten (claude-cli--relay-rewrite req (vector (json-object "type" "text" "text" "ephemeral ctx"))))
         (msgs (json-get rewritten "messages"))
         (m0-content (json-get (aref msgs 0) "content"))
         (m3-content (json-get (aref msgs 3) "content")))
    (assert (= 4 (length msgs)))
    (assert (= 2 (length m0-content)))
    (assert (equal ctx-nl (json-get (aref m0-content 0) "text")))
    (assert (equal "prompt" (json-get (aref m0-content 1) "text")))
    (assert (equal (format nil "~A~%~%~A" sys-env sys-date) (json-get (aref msgs 1) "content")))
    (assert (= 3 (length m3-content)))
    (assert (equal "steering update" (json-get (aref m3-content 1) "text")))
    (assert (equal "1h" (json-get (json-get (aref m3-content 1) "cache_control") "ttl")))
    (assert (equal "ephemeral ctx" (json-get (aref m3-content 2) "text")))
    ;; Idempotent on already-canonical request.
    (assert (eq :unchanged (claude-cli--relay-canonicalize-session-context
                            (claude-cli--relay-copy rewritten)))))
  ;; 2) System-message layout: imported tool_result with nested context.
  (let* ((req (json-object
               "messages"
               (vector (json-object "role" "user" "content" (vector (json-object "type" "text" "text" "prompt")))
                       (json-object "role" "system" "content" (vector (json-object "type" "text" "text" sys-env)))
                       tool-use
                       (json-object "role" "user" "content"
                                    (vector (json-object "type" "tool_result" "tool_use_id" "t1"
                                                         "content" (vector (json-object "type" "text" "text" (format nil "out~%~%"))
                                                                           (json-object "type" "text" "text" ctx)))))
                       (json-object "role" "system" "content" (vector (json-object "type" "text" "text" sys-date))))))
         (copy (claude-cli--relay-copy req)))
    (assert (eq :moved (claude-cli--relay-canonicalize-session-context copy)))
    (let ((msgs (json-get copy "messages")))
      (assert (= 4 (length msgs)))
      (assert (equal ctx-nl (json-get (aref (json-get (aref msgs 0) "content") 0) "text")))
      (assert (equal (format nil "~A~%~%~A" sys-env sys-date)
                     (json-get (aref (json-get (aref msgs 1) "content") 0) "text")))
      (let ((inner (json-get (aref (json-get (aref msgs 3) "content") 0) "content")))
        (assert (= 1 (length inner)))
        (assert (equal (format nil "out~%") (json-get (aref inner 0) "text"))))))
  ;; 3) Inline <system-reminder> layout: imported tool_result moves context + date into messages[0].
  (let* ((req (json-object
               "messages"
               (vector (json-object "role" "user" "content"
                                    (vector (json-object "type" "text" "text" env-rem)
                                            (json-object "type" "text" "text" (format nil "~A~%" model-rem))
                                            (json-object "type" "text" "text" "prompt")))
                       tool-use
                       (json-object "role" "user" "content"
                                    (vector (json-object "type" "tool_result" "tool_use_id" "t1"
                                                         "content" (vector (json-object "type" "text" "text" (format nil "one~%~%"))
                                                                           (json-object "type" "text" "text" ctx-nl)
                                                                           (json-object "type" "text" "text" date-rem))))))))
         (copy (claude-cli--relay-copy req)))
    (assert (eq :moved (claude-cli--relay-canonicalize-session-context copy)))
    (let* ((msgs (json-get copy "messages"))
           (head (json-get (aref msgs 0) "content"))
           (inner (json-get (aref (json-get (aref msgs 2) "content") 0) "content")))
      (assert (= 5 (length head)))
      (assert (equal model-rem (json-get (aref head 1) "text")))
      (assert (equal ctx (json-get (aref head 2) "text")))
      (assert (equal (format nil "~A~%" date-rem) (json-get (aref head 3) "text")))
      (assert (equal "prompt" (json-get (aref head 4) "text")))
      (assert (= 1 (length inner)))
      (assert (equal (format nil "one~%") (json-get (aref inner 0) "text"))))))

(format t "~&Relay offline tests passed.~%")
