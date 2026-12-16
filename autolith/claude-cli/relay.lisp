;;; Per-process request relay. Authentication belongs to Claude Code: credentials
;;; are forwarded in memory to the fixed official origin, never recorded.
(in-package #:autolith)

(defstruct (claude-cli--relay (:constructor claude-cli--make-relay))
  listener thread base-url path
  (lock (bt:make-lock "claude-cli relay"))
  (context #())
  (ephemeral-messages #())
  (clients nil)
  (upstream-fds nil)
  (active-workers 0)
  (stopped-p nil)
  (requests 0)
  last-error-kind)

(defparameter *claude-cli-relay-max-body-bytes* (* 64 1024 1024))
(defparameter *claude-cli-relay-max-workers* 32)
(defparameter *claude-cli-relay-header-deadline-seconds* 30)
(defparameter *claude-cli-relay-request-deadline-seconds* 600)

(defun claude-cli--relay-copy (value)
  "Copy JSON containers before adding transport-only context and cache markers."
  (cond ((hash-table-p value)
         (let ((copy (make-hash-table :test #'equal)))
           (maphash (lambda (k v) (setf (gethash k copy) (claude-cli--relay-copy v))) value)
           copy))
        ((and (vectorp value) (not (stringp value)))
         (map 'vector #'claude-cli--relay-copy value))
        (t value)))

(defun claude-cli--relay-ca-path ()
  "Honor configured CA bundles, including enterprise TLS interception roots."
  (or (loop for name in '("SSL_CERT_FILE" "REQUESTS_CA_BUNDLE")
            for value = (uiop:getenv name)
            when (and value (plusp (length value)))
              return (or (probe-file value) (error "Configured relay CA bundle is missing.")))
      (let* ((pkg (find-package "DEXADOR.BACKEND.USOCKET"))
             (sym (and pkg (find-symbol "*CA-BUNDLE*" pkg)))
             (bundle (and sym (boundp sym) (symbol-value sym))))
        (when (and bundle
                   (or (pathnamep bundle)
                       (and (stringp bundle) (plusp (length bundle)))))
          (probe-file bundle)))
      (let ((value (uiop:getenv "NIX_SSL_CERT_FILE")))
        (when (and value (plusp (length value)))
          (or (probe-file value) (error "Configured relay CA bundle is missing."))))))

(defparameter *claude-cli-relay-reminder-prefix*
  (format nil "<system-reminder>~%"))
(defparameter *claude-cli-relay-context-prefix*
  (format nil "<system-reminder>~%As you answer the user's questions, you can use the following context:~%"))
(defparameter *claude-cli-relay-date-prefix*
  (format nil "<system-reminder>~%Today's date is "))
(defparameter *claude-cli-relay-system-date-prefix*
  "Today's date is ")

(defun claude-cli--relay-block-text (block)
  "Return BLOCK's text string when BLOCK is a JSON text block, else NIL."
  (when (and (hash-table-p block)
             (equal (json-get block "type") "text")
             (stringp (json-get block "text")))
    (json-get block "text")))

(defun claude-cli--relay-reminder-p (block)
  (let ((text (claude-cli--relay-block-text block)))
    (and text (uiop:string-prefix-p *claude-cli-relay-reminder-prefix* text))))

(defun claude-cli--relay-context-p (block)
  (let ((text (claude-cli--relay-block-text block)))
    (and text (uiop:string-prefix-p *claude-cli-relay-context-prefix* text))))

(defun claude-cli--relay-date-p (block)
  (let ((text (claude-cli--relay-block-text block)))
    (and text (uiop:string-prefix-p *claude-cli-relay-date-prefix* text))))

(defun claude-cli--relay-without-one-newline (text)
  "Return TEXT without one trailing newline, or NIL if it does not end in newline."
  (when (and (stringp text)
             (plusp (length text))
             (char= (char text (1- (length text))) #\Newline))
    (subseq text 0 (1- (length text)))))

(defun claude-cli--relay-sole-text (message)
  "Return MESSAGE's sole text string (string content or 1-element text block vector), or NIL."
  (when (hash-table-p message)
    (let ((content (json-get message "content")))
      (cond
        ((stringp content) content)
        ((and (vectorp content) (= (length content) 1))
         (claude-cli--relay-block-text (aref content 0)))
        (t nil)))))

(defun claude-cli--relay-vector-remove-range (vec start count)
  "Return a new vector with COUNT elements removed starting at START."
  (concatenate 'vector (subseq vec 0 start) (subseq vec (+ start count))))

(defun claude-cli--relay-vector-insert (vec index items)
  "Return a new vector with ITEMS vector inserted at INDEX."
  (concatenate 'vector (subseq vec 0 index) items (subseq vec index)))

(defun claude-cli--relay-canonicalize-system-layout (request messages head)
  "Move Claude CLI session context and trailing system date message from an
imported turn back to messages[0] and messages[1] (the system-message layout
used by Claude 5.5 models). Mutates REQUEST only on :MOVED."
  (let* ((environment (aref messages 1))
         (env-text (claude-cli--relay-sole-text environment)))
    (unless (and (hash-table-p environment) env-text)
      (return-from claude-cli--relay-canonicalize-system-layout :unrecognized))
    (let ((at nil)
          (mode nil)
          (target-result nil)
          (before-restored nil))
      (loop for idx from 2 below (length messages)
            for msg = (aref messages idx)
            when (and (hash-table-p msg) (equal (json-get msg "role") "user"))
              do (let ((content (json-get msg "content")))
                   (when (and (vectorp content) (not (stringp content)) (plusp (length content)))
                     (let ((last-idx (1- (length content))))
                       (cond
                         ;; Prepended on a new user turn: [context, text, ...]
                         ((and (>= (length content) 2)
                               (claude-cli--relay-context-p (aref content 0)))
                          (setf at idx mode :head)
                          (return))
                         ;; Steering text after tool results: [tool_result..., text, context]
                         ((and (>= last-idx 2)
                               (claude-cli--relay-context-p (aref content last-idx))
                               (claude-cli--relay-block-text (aref content (1- last-idx)))
                               (not (claude-cli--relay-reminder-p (aref content (1- last-idx))))
                               (some (lambda (b)
                                       (and (hash-table-p b)
                                            (equal (json-get b "type") "tool_result")))
                                     content))
                          (setf at idx mode :tail)
                          (return))
                         ;; Appended inside a tool_result's content vector: [..., text+"\n", context]
                         (t
                          (let ((res (find-if
                                      (lambda (b)
                                        (and (hash-table-p b)
                                             (equal (json-get b "type") "tool_result")
                                             (let ((inner (json-get b "content")))
                                               (and (vectorp inner)
                                                    (not (stringp inner))
                                                    (>= (length inner) 2)
                                                    (claude-cli--relay-context-p
                                                     (aref inner (1- (length inner))))))))
                                      content)))
                            (when res
                              (let* ((inner (json-get res "content"))
                                     (before (aref inner (- (length inner) 2)))
                                     (restored (claude-cli--relay-without-one-newline
                                                (claude-cli--relay-block-text before))))
                                (unless restored
                                  (return-from claude-cli--relay-canonicalize-system-layout
                                    :unrecognized))
                                (setf at idx
                                      mode :tool-result
                                      target-result res
                                      before-restored restored)
                                (return))))))))))
      (unless at
        (return-from claude-cli--relay-canonicalize-system-layout :unchanged))
      (let* ((date-idx (1+ at))
             (date-msg (and (< date-idx (length messages)) (aref messages date-idx)))
             (date-text (claude-cli--relay-sole-text date-msg)))
        (unless (and (hash-table-p date-msg)
                     (equal (json-get date-msg "role") "system")
                     date-text
                     (uiop:string-prefix-p *claude-cli-relay-system-date-prefix* date-text)
                     (not (search *claude-cli-relay-system-date-prefix* env-text)))
          (return-from claude-cli--relay-canonicalize-system-layout :unrecognized))
        (let* ((holder (aref messages at))
               (holder-content (json-get holder "content"))
               (context-block
                 (ecase mode
                   (:head
                    (let ((blk (aref holder-content 0)))
                      (setf (gethash "content" holder)
                            (claude-cli--relay-vector-remove-range holder-content 0 1))
                      blk))
                   (:tail
                    (let* ((last-idx (1- (length holder-content)))
                           (blk (aref holder-content last-idx)))
                      (setf (gethash "content" holder)
                            (claude-cli--relay-vector-remove-range holder-content last-idx 1))
                      blk))
                   (:tool-result
                    (let* ((inner (json-get target-result "content"))
                           (last-idx (1- (length inner)))
                           (blk (aref inner last-idx))
                           (trimmed (claude-cli--relay-vector-remove-range inner last-idx 1)))
                      (setf (gethash "text" (aref trimmed (1- (length trimmed)))) before-restored
                            (gethash "content" target-result) trimmed)
                      blk))))
               (ctx-copy (claude-cli--relay-copy context-block))
               (ctx-text (or (claude-cli--relay-block-text ctx-copy) ""))
               (joined-env (format nil "~A~%~%~A" env-text date-text))
               (env-content (json-get environment "content")))
          (remhash "cache_control" ctx-copy)
          (unless (and (plusp (length ctx-text))
                       (char= (char ctx-text (1- (length ctx-text))) #\Newline))
            (setf (gethash "text" ctx-copy) (format nil "~A~%" ctx-text)))
          (setf (gethash "content" (aref messages 0))
                (claude-cli--relay-vector-insert head 0 (vector ctx-copy)))
          (cond
            ((stringp env-content)
             (setf (gethash "content" environment) joined-env))
            ((and (vectorp env-content) (plusp (length env-content))
                  (hash-table-p (aref env-content 0)))
             (setf (gethash "text" (aref env-content 0)) joined-env)))
          (setf (gethash "messages" request)
                (claude-cli--relay-vector-remove-range messages date-idx 1))
          :moved)))))

(defun claude-cli--relay-canonicalize-session-context (request)
  "Move Claude Code CLI session context reminders from an imported process's
last message back to message 0 (and message 1 in system-message layout) so
structured history imports match a live process's prompt-cache prefix byte for
byte. Mutates REQUEST (which must already be a copy) only when recognized.
Returns :MOVED, :UNCHANGED, or :UNRECOGNIZED."
  (let ((messages (and (hash-table-p request) (json-get request "messages"))))
    (unless (and (vectorp messages) (not (stringp messages)) (plusp (length messages)))
      (return-from claude-cli--relay-canonicalize-session-context :unchanged))
    (let* ((first-msg (aref messages 0))
           (head (and (hash-table-p first-msg)
                      (equal (json-get first-msg "role") "user")
                      (json-get first-msg "content"))))
      (unless (and (vectorp head) (not (stringp head)))
        (return-from claude-cli--relay-canonicalize-session-context :unchanged))
      (when (some #'claude-cli--relay-context-p head)
        (return-from claude-cli--relay-canonicalize-session-context :unchanged))
      (when (and (> (length messages) 1)
                 (hash-table-p (aref messages 1))
                 (equal (json-get (aref messages 1) "role") "system"))
        (return-from claude-cli--relay-canonicalize-session-context
          (claude-cli--relay-canonicalize-system-layout request messages head)))
      ;; Inline <system-reminder> layout: find context in messages[1..].
      (let ((owner nil)
            (blocks nil)
            (is-message-content-p nil)
            (start nil))
        (loop for idx from 1 below (length messages)
              for msg = (aref messages idx)
              when (and (hash-table-p msg) (equal (json-get msg "role") "user"))
                do (let ((content (json-get msg "content")))
                     (when (and (vectorp content) (not (stringp content)))
                       (let ((pos (position-if #'claude-cli--relay-context-p content)))
                         (if pos
                             (progn
                               (setf owner msg
                                     blocks content
                                     is-message-content-p t
                                     start pos)
                               (return))
                             (loop for b across content
                                   when (and (hash-table-p b)
                                             (equal (json-get b "type") "tool_result"))
                                     do (let* ((inner (json-get b "content"))
                                               (npos (and (vectorp inner)
                                                          (not (stringp inner))
                                                          (position-if #'claude-cli--relay-context-p
                                                                       inner))))
                                          (when npos
                                            (setf owner b
                                                  blocks inner
                                                  is-message-content-p nil
                                                  start npos)
                                            (return)))))))
                     (when start (return))))
        (unless start
          (return-from claude-cli--relay-canonicalize-session-context :unchanged))
        (let* ((run (if (and (< (1+ start) (length blocks))
                             (claude-cli--relay-date-p (aref blocks (1+ start))))
                        2
                        1))
               (appended-p (and (plusp start) (= (+ start run) (length blocks))))
               (prepended-p (and (zerop start)
                                 is-message-content-p
                                 (< run (length blocks))
                                 (not (claude-cli--relay-reminder-p (aref blocks run)))
                                 (claude-cli--relay-without-one-newline
                                  (claude-cli--relay-block-text (aref blocks (1- run))))))
               (before (when appended-p (aref blocks (1- start))))
               (before-restored (when appended-p
                                  (claude-cli--relay-without-one-newline
                                   (claude-cli--relay-block-text before))))
               (prompt-idx (position-if-not #'claude-cli--relay-reminder-p head))
               (last-rem (when (and prompt-idx (>= prompt-idx 1))
                           (aref head (1- prompt-idx))))
               (last-rem-restored (when last-rem
                                    (claude-cli--relay-without-one-newline
                                     (claude-cli--relay-block-text last-rem)))))
          (unless (and (or appended-p prepended-p)
                       (or (not appended-p) (and (hash-table-p before) before-restored))
                       prompt-idx (>= prompt-idx 1)
                       (hash-table-p last-rem) last-rem-restored)
            (return-from claude-cli--relay-canonicalize-session-context :unrecognized))
          (let ((moved (make-array run)))
            (dotimes (i run)
              (let* ((blk (claude-cli--relay-copy (aref blocks (+ start i))))
                     (txt (or (claude-cli--relay-block-text blk) ""))
                     (bare (or (claude-cli--relay-without-one-newline txt) txt)))
                (remhash "cache_control" blk)
                (setf (gethash "text" blk)
                      (if (= i (1- run))
                          (format nil "~A~%" bare)
                          bare)
                      (aref moved i) blk)))
            (let ((trimmed (claude-cli--relay-vector-remove-range blocks start run)))
              (when appended-p
                (setf (gethash "text" (aref trimmed (1- start))) before-restored))
              (setf (gethash "content" owner) trimmed))
            (setf (gethash "text" (aref head (1- prompt-idx))) last-rem-restored
                  (gethash "content" first-msg)
                  (claude-cli--relay-vector-insert head prompt-idx moved))
            :moved))))))

(defun claude-cli--relay-rewrite (request context &optional (ephemeral-messages #()))
  "Put a cache boundary before request-local CONTEXT and EPHEMERAL-MESSAGES, outside CLI history.
Only message cache markers are replaced. Retain up to three system/tool markers,
normalizing their TTL to 1h so longer TTLs always precede the 1h durable user
marker (Anthropic's TTL ordering rule). Signed assistant content is never
changed. CONTEXT contains user content blocks, not messages; EPHEMERAL-MESSAGES
contains complete alternating assistant/user exchanges appended after the durable
user message."
  (let* ((copy (claude-cli--relay-copy request))
         (kept 0))
    (claude-cli--relay-canonicalize-session-context copy)
    (let ((messages (json-get copy "messages")))
      (unless (and (vectorp messages) (not (stringp messages)) (plusp (length messages)))
        (error "Claude CLI relay expected a nonempty messages vector."))
      ;; The final durable user block is the last reusable prefix when temporary
      ;; context disappears on the next request. Caching after it is insufficient.
      (dolist (field '("system" "tools"))
        (let ((blocks (json-get copy field)))
          (when (and (vectorp blocks) (not (stringp blocks)))
            (loop for block across blocks when (hash-table-p block) do
              (let ((marker (gethash "cache_control" block)))
                (when marker
                  (if (< kept 3)
                      (progn
                        (incf kept)
                        ;; Ensure retained prefix markers are at least 1h so the
                        ;; subsequent 1h user marker never violates TTL ordering.
                        (when (and (hash-table-p marker)
                                   (let ((ttl (gethash "ttl" marker)))
                                     (or (null ttl) (equal ttl "5m"))))
                          (setf (gethash "ttl" marker) "1h")))
                      (remhash "cache_control" block))))))))
      (loop for message across messages do
        (let ((blocks (json-get message "content")))
          (when (and (vectorp blocks) (not (stringp blocks)))
            (loop for block across blocks when (hash-table-p block)
                  do (remhash "cache_control" block)))))
      (let* ((last-pos (position "user" messages :from-end t
                                 :key (lambda (m) (json-get m "role"))
                                 :test #'equal))
             (last (and last-pos (aref messages last-pos)))
             (content (and last (json-get last "content")))
             (blocks (if (stringp content)
                         (vector (json-object "type" "text" "text" content))
                         content)))
        ;; Current CLI versions may append a system/environment message after the
        ;; user turn. Insert context into the latest user and any ephemeral
        ;; exchanges right after it without moving that trailing data.
        (unless (and last (vectorp blocks) (plusp (length blocks)))
          (error "Claude CLI relay requires a durable user message."))
        (setf (gethash "cache_control" (aref blocks (1- (length blocks))))
              (json-object "type" "ephemeral" "ttl" "1h")
              (gethash "content" last)
              (concatenate 'vector blocks (claude-cli--relay-copy context)))
        (when (and (vectorp ephemeral-messages)
                   (not (stringp ephemeral-messages))
                   (plusp (length ephemeral-messages)))
          (setf (gethash "messages" copy)
                (concatenate 'vector
                             (subseq messages 0 (1+ last-pos))
                             (claude-cli--relay-copy ephemeral-messages)
                             (subseq messages (1+ last-pos)))))))
    copy))

(defun claude-cli--relay-line (stream &optional (limit 16384))
  "Read a bounded HTTP CRLF line from a binary socket."
  (let ((bytes (make-array 128 :element-type '(unsigned-byte 8)
                               :adjustable t :fill-pointer 0)))
    (loop for byte = (read-byte stream nil nil) do
      (unless byte (error "Unexpected EOF in relay HTTP headers."))
      (when (= byte 10) (return))
      (unless (= byte 13) (vector-push-extend byte bytes))
      (when (> (length bytes) limit) (error "Relay HTTP header too long.")))
    (babel:octets-to-string bytes :encoding :latin-1)))

(defun claude-cli--relay-write (stream text)
  (write-sequence (babel:string-to-octets text :encoding :utf-8) stream))

(defun claude-cli--relay-write-chunk (stream buffer end)
  "Write one HTTP/1.1 chunk from BUFFER[0..END) to STREAM."
  (when (plusp end)
    (claude-cli--relay-write stream (format nil "~X~C~C" end #\Return #\Newline))
    (write-sequence buffer stream :end end)
    (claude-cli--relay-write stream (format nil "~C~C" #\Return #\Newline))))

(defun claude-cli--inner-stream (stream)
  "Return the next wrapped stream underneath STREAM, or NIL."
  (let ((slot (cond
                ((typep stream 'chipz::decompressing-stream) 'chipz::wrapped-stream)
                ((typep stream 'chunga:chunked-stream) 'chunga::real-stream)
                ((typep stream 'dexador.decoding-stream:decoding-stream) 'dexador.decoding-stream::stream)
                ((typep stream 'dexador.keep-alive-stream:keep-alive-stream) 'dexador.keep-alive-stream::stream)
                ((typep stream 'cl+ssl::ssl-stream) 'cl+ssl::ssl-stream-socket)
                (t nil))))
    (when (and slot (slot-boundp stream slot))
      (let ((inner (slot-value stream slot)))
        (when (and (streamp inner) (not (eq inner stream)))
          inner)))))

(defun claude-cli--unwrap-stream-chain (stream)
  "Return STREAM and all wrapped underlying streams from outermost to innermost."
  (loop with seen = nil
        for cur = stream then (claude-cli--inner-stream cur)
        while (and cur (streamp cur) (not (member cur seen :test #'eq)))
        do (push cur seen)
        finally (return (nreverse seen))))

(defun claude-cli--stream-fd (stream)
  "Return the integer OS file descriptor backing STREAM, or NIL."
  (loop for s in (reverse (claude-cli--unwrap-stream-chain stream))
        when (typep s 'sb-sys:fd-stream)
          do (let ((fd (ignore-errors (sb-sys:fd-stream-fd s))))
               (when (and (integerp fd) (>= fd 0))
                 (return fd)))))

(defun claude-cli--shutdown-fd (fd)
  "Thread-safely interrupt blocking I/O on socket FD with POSIX shutdown(SHUT_RDWR)."
  (when (and (integerp fd) (>= fd 0))
    (ignore-errors
      (sb-alien:alien-funcall
       (sb-alien:extern-alien "shutdown" (function sb-alien:int sb-alien:int sb-alien:int))
       fd 2))))

(defun claude-cli--close-upstream (upstream &key abort-p)
  "Close UPSTREAM and every underlying wrapped stream so SSL handles and FDs never leak.
Must be called exclusively by the worker thread owning UPSTREAM."
  (when upstream
    (let ((chain (claude-cli--unwrap-stream-chain upstream)))
      (if abort-p
          (ignore-errors (close upstream :abort t))
          (handler-case
              (close upstream)
            (error ()
              (ignore-errors (close upstream :abort t)))))
      ;; Ensure wrappers that do not propagate CLOSE (e.g. Chipz) cannot leak
      ;; underlying cl+ssl handles or socket FDs.
      (dolist (inner (rest chain))
        (when (ignore-errors (open-stream-p inner))
          (ignore-errors (close inner :abort t)))))))

(defun claude-cli--relay-upstream-listen-p (upstream)
  "Return T when UPSTREAM has immediately buffered bytes without blocking."
  (handler-case
      (if (and (typep upstream 'chunga:chunked-input-stream)
               (chunga:chunked-stream-input-chunking-p upstream))
          (chunga::chunked-input-available-p upstream)
          (listen upstream))
    (error () nil)))

(defun claude-cli--relay-read-byte (upstream)
  "Read one octet from UPSTREAM.
Returns NIL on clean EOF. Treats OpenSSL 3 unexpected-EOF as EOF only on
non-chunked streams so mid-chunk SSE truncations still surface as errors."
  (handler-case
      (read-byte upstream nil nil)
    (cl+ssl::ssl-error-zero-return () nil)
    (cl+ssl::ssl-error-ssl (condition)
      (let ((chunked-active-p (and (typep upstream 'chunga:chunked-input-stream)
                                   (chunga:chunked-stream-input-chunking-p upstream))))
        (if (and (not chunked-active-p)
                 (search "unexpected eof" (princ-to-string condition) :test #'char-equal))
            nil
            (error condition))))))

(defun claude-cli--relay-error-response (stream status &optional json-body)
  ;; Never include upstream exceptions, headers, or request data in errors.
  (ignore-errors
    (if json-body
        (let ((octets (babel:string-to-octets json-body :encoding :utf-8)))
          (claude-cli--relay-write stream
            (format nil "HTTP/1.1 ~A~C~CConnection: close~C~CContent-Type: application/json~C~CContent-Length: ~D~C~C~C~C"
                    status #\Return #\Newline #\Return #\Newline
                    #\Return #\Newline (length octets)
                    #\Return #\Newline #\Return #\Newline))
          (write-sequence octets stream))
        (claude-cli--relay-write stream
          (format nil "HTTP/1.1 ~A~C~CConnection: close~C~CContent-Length: 0~C~C~C~C"
                  status #\Return #\Newline #\Return #\Newline
                  #\Return #\Newline #\Return #\Newline)))
    (finish-output stream)))

(defun claude-cli--relay-502-json (stage condition-type)
  "Return a safe Anthropic-shaped JSON error body naming only STAGE and CONDITION-TYPE."
  (json-encode
   (json-object
    "type" "error"
    "error" (json-object
             "type" "api_error"
             "message" (format nil "The autolith claude-cli relay failed at stage ~(~A~) (~A)."
                               stage condition-type)))))

(defun claude-cli--relay-body (stream headers)
  "Accept bounded content-length or chunked request framing."
  (let* ((length-text (cdr (assoc "content-length" headers :test #'equal)))
         (transfer (cdr (assoc "transfer-encoding" headers :test #'equal))))
    (when (and length-text transfer) (error "Ambiguous relay HTTP framing."))
    (labels ((read-exact (size)
               (when (or (minusp size) (> size *claude-cli-relay-max-body-bytes*))
                 (error "Relay body exceeds limit."))
               (let ((bytes (make-array size :element-type '(unsigned-byte 8))))
                 (unless (= size (read-sequence bytes stream)) (error "Truncated relay body."))
                 bytes)))
      (cond (length-text (read-exact (parse-integer length-text :junk-allowed nil)))
            ((and transfer (string-equal transfer "chunked"))
             (let ((bytes (make-array 0 :element-type '(unsigned-byte 8)
                                       :adjustable t :fill-pointer 0)))
               (loop for line = (claude-cli--relay-line stream)
                     for size = (parse-integer line :end (position #\; line) :radix 16) do
                 (when (zerop size)
                   (loop until (zerop (length (claude-cli--relay-line stream))))
                   (return bytes))
                 (when (> (+ (length bytes) size) *claude-cli-relay-max-body-bytes*)
                   (error "Relay body exceeds limit."))
                 (loop for byte across (read-exact size) do (vector-push-extend byte bytes))
                 (unless (zerop (length (claude-cli--relay-line stream)))
                   (error "Malformed relay chunk terminator.")))))
            (t (error "Missing relay request framing."))))))

(defun claude-cli--relay-proxy (relay socket)
  "Forward one authenticated route to the fixed API. Never log credentials."
  (let ((stream (usocket:socket-stream socket)) (response-started-p nil) (stage :headers))
    (unwind-protect
         (handler-case
             (let (parts headers body)
               (sb-sys:with-deadline (:seconds *claude-cli-relay-header-deadline-seconds*)
                 (let ((line (claude-cli--relay-line stream)))
                   (setf parts (uiop:split-string line :separator " "))
                   (loop for hline = (claude-cli--relay-line stream)
                         for count from 0 until (zerop (length hline)) do
                     (when (> count 100) (error "Too many relay headers."))
                     (let ((colon (position #\: hline)))
                       (unless colon (error "Malformed relay header."))
                       (push (cons (string-downcase (subseq hline 0 colon))
                                   (string-trim '(#\Space #\Tab) (subseq hline (1+ colon)))) headers))))
                 (when (or (assoc "origin" headers :test #'equal)
                           (not (and (= (length parts) 3) (equal (first parts) "POST")
                                     (member (second parts)
                                             (list (concatenate 'string (claude-cli--relay-path relay) "/v1/messages")
                                                   (concatenate 'string (claude-cli--relay-path relay) "/v1/messages?beta=true"))
                                             :test #'equal))))
                   (claude-cli--relay-error-response stream "404 Not Found")
                   (return-from claude-cli--relay-proxy nil))
                 (setf stage :decode
                       body (claude-cli--relay-body stream headers)))
               (sb-sys:with-deadline (:seconds *claude-cli-relay-request-deadline-seconds*)
                 (let* ((request (json-decode (babel:octets-to-string body :encoding :utf-8)))
                        (snapshot (bt:with-lock-held ((claude-cli--relay-lock relay))
                                    (incf (claude-cli--relay-requests relay))
                                    (cons (claude-cli--relay-context relay)
                                          (claude-cli--relay-ephemeral-messages relay))))
                        (context (car snapshot))
                        (ephemeral-messages (cdr snapshot))
                        (rewritten (progn (setf stage :rewrite)
                                          (claude-cli--relay-rewrite request context ephemeral-messages)))
                        (outgoing (babel:string-to-octets (json-encode rewritten) :encoding :utf-8))
                        (forward-headers
                          (cons (cons "accept-encoding" "identity")
                                (remove-if (lambda (h) (member (car h)
                                             '("host" "connection" "content-length" "transfer-encoding"
                                               "proxy-authorization" "proxy-connection" "accept-encoding"
                                               "keep-alive" "expect" "trailer" "upgrade") :test #'equal)) headers))))
                   (setf stage :upstream)
                   (multiple-value-bind (upstream status response-headers)
                       (handler-bind ((dex:http-request-failed
                                        #'dex:ignore-and-continue))
                         (dex:request (if (find #\? (second parts))
                                          "https://api.anthropic.com/v1/messages?beta=true"
                                          "https://api.anthropic.com/v1/messages")
                                      :method :post :content outgoing :headers forward-headers
                                      :want-stream t :force-binary t :max-redirects 0
                                      :ca-path (claude-cli--relay-ca-path) :insecure nil
                                      :connect-timeout 30 :read-timeout 300
                                      :keep-alive nil :use-connection-pool nil))
                     (setf stage :response)
                     (let ((upstream-fd (claude-cli--stream-fd upstream))
                           (abort-upstream-p t)
                           (registered-fd nil))
                       (unwind-protect
                            (progn
                              (bt:with-lock-held ((claude-cli--relay-lock relay))
                                (when (claude-cli--relay-stopped-p relay)
                                  (error "Relay was retired during request startup."))
                                (when upstream-fd
                                  (push upstream-fd (claude-cli--relay-upstream-fds relay))
                                  (setf registered-fd upstream-fd)))
                              (setf response-started-p t)
                              (claude-cli--relay-write stream
                                (format nil "HTTP/1.1 ~D Upstream~C~CConnection: close~C~CTransfer-Encoding: chunked~C~C"
                                        status #\Return #\Newline #\Return #\Newline #\Return #\Newline))
                              (maphash (lambda (name value)
                                         (unless (member (string-downcase name)
                                                   '("connection" "transfer-encoding" "content-length" "keep-alive" "content-encoding") :test #'equal)
                                           (claude-cli--relay-write stream (format nil "~A: ~A~C~C" name value #\Return #\Newline)))) response-headers)
                              (claude-cli--relay-write stream (format nil "~C~C" #\Return #\Newline))
                              (finish-output stream)
                              ;; Drain only currently available bytes so SSE frames are not
                              ;; delayed waiting for a fixed-size buffer to fill.
                              (let ((buffer (make-array 16384 :element-type '(unsigned-byte 8))))
                                (loop for first = (claude-cli--relay-read-byte upstream) while first do
                                  (setf (aref buffer 0) first)
                                  (let ((n 1))
                                    (loop while (and (< n (length buffer))
                                                     (claude-cli--relay-upstream-listen-p upstream))
                                          for byte = (claude-cli--relay-read-byte upstream) while byte do
                                            (setf (aref buffer n) byte) (incf n))
                                    (claude-cli--relay-write-chunk stream buffer n)
                                    (finish-output stream))))
                              (when (bt:with-lock-held ((claude-cli--relay-lock relay))
                                      (claude-cli--relay-stopped-p relay))
                                (error "Relay was retired mid-stream."))
                              ;; Emit terminating 0-chunk only after clean upstream completion
                              ;; so downstream HTTP clients detect any mid-stream truncation.
                              (claude-cli--relay-write stream (format nil "0~C~C~C~C" #\Return #\Newline #\Return #\Newline))
                              (finish-output stream)
                              (setf abort-upstream-p nil))
                         ;; Remove FD under lock BEFORE closing so retirement never calls
                         ;; shutdown() on a closed/reused FD, and only this worker frees TLS.
                         (when registered-fd
                           (bt:with-lock-held ((claude-cli--relay-lock relay))
                             (setf (claude-cli--relay-upstream-fds relay)
                                   (cl:delete registered-fd (claude-cli--relay-upstream-fds relay) :count 1))))
                         (claude-cli--close-upstream upstream :abort-p abort-upstream-p)))))))
           (#+sbcl (or error sb-sys:deadline-timeout) #-sbcl error (condition)
             (let ((kind (type-of condition)))
               (bt:with-lock-held ((claude-cli--relay-lock relay))
                 (setf (claude-cli--relay-last-error-kind relay) (list stage kind)))
               (unless response-started-p
                 (claude-cli--relay-error-response
                  stream
                  #+sbcl (if (typep condition 'sb-sys:deadline-timeout)
                             "504 Gateway Timeout"
                             "502 Bad Gateway")
                  #-sbcl "502 Bad Gateway"
                  (claude-cli--relay-502-json stage kind))))))
      (ignore-errors (usocket:socket-close socket))
      (bt:with-lock-held ((claude-cli--relay-lock relay))
        (setf (claude-cli--relay-clients relay) (cl:delete socket (claude-cli--relay-clients relay) :count 1))
        (when (plusp (claude-cli--relay-active-workers relay))
          (decf (claude-cli--relay-active-workers relay)))))))

(defun claude-cli--start-relay (context &optional (ephemeral-messages #()))
  "Start an isolated loopback relay for one CLI process."
  (let* ((listener (usocket:socket-listen "127.0.0.1" 0 :reuse-address t
                                             :element-type '(unsigned-byte 8)))
         (token (ironclad:byte-array-to-hex-string (ironclad:random-data 32)))
         (path (concatenate 'string "/relay/" token))
         (relay (claude-cli--make-relay
                  :listener listener
                  :context (claude-cli--relay-copy context)
                  :ephemeral-messages (claude-cli--relay-copy ephemeral-messages)
                  :path path
                  :base-url (format nil "http://127.0.0.1:~D~A" (usocket:get-local-port listener) path))))
    (setf (claude-cli--relay-thread relay)
          (bt:make-thread
            (lambda ()
              (loop
                (let ((socket (handler-case (usocket:socket-accept listener)
                                (error () (return)))))
                  (let ((admit-p nil))
                    (bt:with-lock-held ((claude-cli--relay-lock relay))
                      (cond
                        ((claude-cli--relay-stopped-p relay)
                         (ignore-errors (usocket:socket-close socket))
                         (return))
                        ((>= (claude-cli--relay-active-workers relay) *claude-cli-relay-max-workers*)
                         nil)
                        (t
                         (push socket (claude-cli--relay-clients relay))
                         (incf (claude-cli--relay-active-workers relay))
                         (setf admit-p t))))
                    (cond
                      ((not admit-p)
                       (ignore-errors
                         (claude-cli--relay-error-response (usocket:socket-stream socket)
                                                           "503 Service Unavailable"))
                       (ignore-errors (usocket:socket-close socket)))
                      (t
                       (handler-case
                           (bt:make-thread (lambda ()
                                             (claude-cli--relay-proxy relay socket))
                                           :name "claude-cli relay request")
                         (error ()
                           (ignore-errors (usocket:socket-close socket))
                           (bt:with-lock-held ((claude-cli--relay-lock relay))
                             (setf (claude-cli--relay-clients relay)
                                   (cl:delete socket (claude-cli--relay-clients relay) :count 1))
                             (when (plusp (claude-cli--relay-active-workers relay))
                               (decf (claude-cli--relay-active-workers relay))))))))))))
            :name "claude-cli relay listener"))
    relay))

(defun claude-cli--update-relay (relay context &optional (ephemeral-messages #()))
  "Atomically replace request-local context and ephemeral messages, including removal with #()."
  (bt:with-lock-held ((claude-cli--relay-lock relay))
    (setf (claude-cli--relay-context relay) (claude-cli--relay-copy context)
          (claude-cli--relay-ephemeral-messages relay) (claude-cli--relay-copy ephemeral-messages)))
  relay)

(defun claude-cli--stop-relay (relay)
  "Close listener, client sockets, and wake active upstream sockets on retirement.
Upstream TLS handles are freed exclusively by their owning request worker."
  (when relay
    (multiple-value-bind (clients upstream-fds)
        (bt:with-lock-held ((claude-cli--relay-lock relay))
          (setf (claude-cli--relay-stopped-p relay) t)
          (values (copy-list (claude-cli--relay-clients relay))
                  (copy-list (claude-cli--relay-upstream-fds relay))))
      (ignore-errors (usocket:socket-close (claude-cli--relay-listener relay)))
      (dolist (fd upstream-fds) (claude-cli--shutdown-fd fd))
      (dolist (socket clients) (ignore-errors (usocket:socket-close socket)))))
  nil)
