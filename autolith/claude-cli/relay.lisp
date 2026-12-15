;;; Per-process request relay. Authentication belongs to Claude Code: credentials
;;; are forwarded in memory to the fixed official origin, never recorded.
(in-package #:autolith)

(defstruct (claude-cli--relay (:constructor claude-cli--make-relay))
  listener thread base-url path
  (lock (bt:make-lock "claude-cli relay"))
  (context #())
  (clients nil)
  (upstreams nil)
  (stopped-p nil)
  (requests 0)
  last-error-kind)

(defparameter *claude-cli-relay-max-body-bytes* (* 64 1024 1024))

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
  (loop for name in '("SSL_CERT_FILE" "REQUESTS_CA_BUNDLE" "NIX_SSL_CERT_FILE")
        for value = (uiop:getenv name)
        when (and value (plusp (length value)))
          return (or (probe-file value) (error "Configured relay CA bundle is missing."))))
(defun claude-cli--relay-rewrite (request context)
  "Put a cache boundary before request-local CONTEXT, outside CLI history.
Only message cache markers are replaced. Retain up to three system/tool markers,
so the durable boundary fits Anthropic's four-breakpoint limit. Signed assistant
content is never changed. CONTEXT contains user content blocks, not messages."
  (let* ((copy (claude-cli--relay-copy request))
         (messages (json-get copy "messages"))
         (kept 0))
    (unless (and (vectorp messages) (not (stringp messages)) (plusp (length messages)))
      (error "Claude CLI relay expected a nonempty messages vector."))
    ;; The final durable user block is the last reusable prefix when temporary
    ;; context disappears on the next request. Caching after it is insufficient.
    (dolist (field '("system" "tools"))
      (let ((blocks (json-get copy field)))
        (when (and (vectorp blocks) (not (stringp blocks)))
          (loop for block across blocks when (hash-table-p block) do
            (when (gethash "cache_control" block)
              (if (< kept 3) (incf kept) (remhash "cache_control" block)))))))
    (loop for message across messages do
      (let ((blocks (json-get message "content")))
        (when (and (vectorp blocks) (not (stringp blocks)))
          (loop for block across blocks when (hash-table-p block)
                do (remhash "cache_control" block)))))
    (let* ((last (find "user" messages :from-end t :key (lambda (m) (json-get m "role")) :test #'equal))
           (content (and last (json-get last "content")))
           (blocks (if (stringp content)
                       (vector (json-object "type" "text" "text" content))
                       content)))
      ;; Current CLI versions may append a system/environment message after the
      ;; user turn. Insert context into the latest user without moving that data.
      (unless (and last (vectorp blocks) (plusp (length blocks)))
        (error "Claude CLI relay requires a durable user message."))
      (setf (gethash "cache_control" (aref blocks (1- (length blocks))))
            (json-object "type" "ephemeral" "ttl" "1h")
            (gethash "content" last)
            (concatenate 'vector blocks (claude-cli--relay-copy context))))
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

(defun claude-cli--relay-error-response (stream status)
  ;; Never include upstream exceptions, headers, or request data in errors.
  (ignore-errors
    (claude-cli--relay-write stream
      (format nil "HTTP/1.1 ~A~C~CConnection: close~C~CContent-Length: 0~C~C~C~C"
              status #\Return #\Newline #\Return #\Newline
              #\Return #\Newline #\Return #\Newline))
    (finish-output stream)))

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
             (let* ((line (claude-cli--relay-line stream))
                    (parts (uiop:split-string line :separator " "))
                    (headers nil))
               (loop for line = (claude-cli--relay-line stream)
                     for count from 0 until (zerop (length line)) do
                 (when (> count 100) (error "Too many relay headers."))
                 (let ((colon (position #\: line)))
                   (unless colon (error "Malformed relay header."))
                   (push (cons (string-downcase (subseq line 0 colon))
                               (string-trim '(#\Space #\Tab) (subseq line (1+ colon)))) headers)))
               (unless (and (= (length parts) 3) (equal (first parts) "POST")
                            (member (second parts)
                                    (list (concatenate 'string (claude-cli--relay-path relay) "/v1/messages")
                                          (concatenate 'string (claude-cli--relay-path relay) "/v1/messages?beta=true"))
                                    :test #'equal))
                 (claude-cli--relay-error-response stream "404 Not Found")
                 (return-from claude-cli--relay-proxy nil))
               (setf stage :decode)
               (let* ((body (claude-cli--relay-body stream headers))
                      (request (json-decode (babel:octets-to-string body :encoding :utf-8)))
                      (context (bt:with-lock-held ((claude-cli--relay-lock relay))
                                 (incf (claude-cli--relay-requests relay))
                                 (claude-cli--relay-context relay)))
                      (rewritten (progn (setf stage :rewrite) (claude-cli--relay-rewrite request context)))
                      (outgoing (babel:string-to-octets (json-encode rewritten) :encoding :utf-8))
                      (forward-headers
                        (remove-if (lambda (h) (member (car h)
                                     '("host" "connection" "content-length" "transfer-encoding"
                                       "proxy-authorization" "proxy-connection" "accept-encoding"
                                       "keep-alive" "expect" "trailer" "upgrade") :test #'equal)) headers)))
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
                   (unwind-protect
                        (progn
                          (bt:with-lock-held ((claude-cli--relay-lock relay))
                            (when (claude-cli--relay-stopped-p relay)
                              (error "Relay was retired during request startup."))
                            (push upstream (claude-cli--relay-upstreams relay)))
                          (setf response-started-p t)
                          (claude-cli--relay-write stream (format nil "HTTP/1.1 ~D Upstream~C~CConnection: close~C~C"
                                                                 status #\Return #\Newline #\Return #\Newline))
                          (maphash (lambda (name value)
                                     (unless (member (string-downcase name)
                                               '("connection" "transfer-encoding" "content-length" "keep-alive" "content-encoding") :test #'equal)
                                       (claude-cli--relay-write stream (format nil "~A: ~A~C~C" name value #\Return #\Newline)))) response-headers)
                          (claude-cli--relay-write stream (format nil "~C~C" #\Return #\Newline))
                          (finish-output stream)
                          ;; Drain only currently available bytes so SSE frames are not
                          ;; delayed waiting for a fixed-size buffer to fill.
                          (let ((buffer (make-array 16384 :element-type '(unsigned-byte 8))))
                            (loop for first = (read-byte upstream nil nil) while first do
                              (setf (aref buffer 0) first)
                              (let ((n 1))
                                (loop while (and (< n (length buffer)) (listen upstream))
                                      for byte = (read-byte upstream nil nil) while byte do
                                        (setf (aref buffer n) byte) (incf n))
                                (write-sequence buffer stream :end n)
                                (finish-output stream)))))
                     (ignore-errors (close upstream))
                     (bt:with-lock-held ((claude-cli--relay-lock relay))
                       (setf (claude-cli--relay-upstreams relay)
                             (cl:delete upstream (claude-cli--relay-upstreams relay))))))))
           (error (condition)
             (bt:with-lock-held ((claude-cli--relay-lock relay))
               (setf (claude-cli--relay-last-error-kind relay) (list stage (type-of condition))))
             (unless response-started-p (claude-cli--relay-error-response stream "502 Bad Gateway"))))
      (ignore-errors (usocket:socket-close socket))
      (bt:with-lock-held ((claude-cli--relay-lock relay))
        (setf (claude-cli--relay-clients relay) (cl:delete socket (claude-cli--relay-clients relay)))))))

(defun claude-cli--start-relay (context)
  "Start an isolated loopback relay for one CLI process."
  (let* ((listener (usocket:socket-listen "127.0.0.1" 0 :reuse-address t
                                             :element-type '(unsigned-byte 8)))
         (token (ironclad:byte-array-to-hex-string (ironclad:random-data 32)))
         (path (concatenate 'string "/relay/" token))
         (relay (claude-cli--make-relay
                  :listener listener :context (claude-cli--relay-copy context) :path path
                  :base-url (format nil "http://127.0.0.1:~D~A" (usocket:get-local-port listener) path))))
    (setf (claude-cli--relay-thread relay)
          (bt:make-thread
            (lambda ()
              (loop
                (let ((socket (handler-case (usocket:socket-accept listener)
                                (error () (return)))))
                  (bt:with-lock-held ((claude-cli--relay-lock relay))
                    (when (claude-cli--relay-stopped-p relay)
                      (ignore-errors (usocket:socket-close socket)) (return))
                    (push socket (claude-cli--relay-clients relay)))
                  (bt:make-thread (lambda ()
                                    (sb-sys:with-deadline (:seconds 600)
                                      (claude-cli--relay-proxy relay socket)))
                                  :name "claude-cli relay request"))))
            :name "claude-cli relay listener"))
    relay))

(defun claude-cli--update-relay (relay context)
  "Atomically replace request-local context, including removal with #()."
  (bt:with-lock-held ((claude-cli--relay-lock relay))
    (setf (claude-cli--relay-context relay) (claude-cli--relay-copy context)))
  relay)

(defun claude-cli--stop-relay (relay)
  "Close listener, client sockets, and upstream responses on retirement."
  (when relay
    (multiple-value-bind (clients upstreams)
        (bt:with-lock-held ((claude-cli--relay-lock relay))
          (setf (claude-cli--relay-stopped-p relay) t)
          (values (copy-list (claude-cli--relay-clients relay))
                  (copy-list (claude-cli--relay-upstreams relay))))
      (ignore-errors (usocket:socket-close (claude-cli--relay-listener relay)))
      (dolist (upstream upstreams) (ignore-errors (close upstream :abort t)))
      (dolist (socket clients) (ignore-errors (usocket:socket-close socket)))))
  nil)
