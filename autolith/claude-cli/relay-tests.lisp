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
(let* ((old-request (symbol-function 'dex:request))
       (seen nil)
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
                 (push (json-decode (babel:octets-to-string content :encoding :utf-8)) seen)
                 (values (flexi-streams:make-in-memory-input-stream
                           (babel:string-to-octets payload :encoding :utf-8))
                         200 (json-object "content-type" "text/event-stream"))))
         (labels ((call (path &key chunked)
                    (let* ((socket (usocket:socket-connect "127.0.0.1"
                                      (usocket:get-local-port (claude-cli--relay-listener relay))
                                      :element-type '(unsigned-byte 8)))
                           (stream (usocket:socket-stream socket))
                           (body (json-encode (json-object "messages"
                                      (vector (json-object "role" "user" "content" "hello"))))))
                      (unwind-protect
                           (progn
                             (claude-cli--relay-write stream
                               (format nil "POST ~A HTTP/1.1~C~CHost: 127.0.0.1~C~CAuthorization: synthetic-test-value~C~C~A~C~C~C~C"
                                       path #\Return #\Newline #\Return #\Newline #\Return #\Newline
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
                             (let ((status (claude-cli--relay-line stream)))
                               (loop until (zerop (length (claude-cli--relay-line stream))))
                               (values status
                                       (babel:octets-to-string
                                         (let ((v (make-array 0 :element-type '(unsigned-byte 8)
                                                                :adjustable t :fill-pointer 0)))
                                           (loop for b = (read-byte stream nil nil) while b do (vector-push-extend b v)) v)
                                         :encoding :utf-8))))
                        (usocket:socket-close socket)))))
           (multiple-value-bind (status body)
               (call (concatenate 'string (claude-cli--relay-path relay) "/v1/messages"))
             (assert (search "200" status))
             (assert (equal payload body)))
           (assert (equal "first" (json-get (aref (json-get (aref (json-get (first seen) "messages") 0) "content") 1) "text")))
           (claude-cli--update-relay relay (vector (json-object "type" "text" "text" "replacement")))
           (assert (search "200" (call (concatenate 'string (claude-cli--relay-path relay) "/v1/messages?beta=true") :chunked t)))
           (assert (equal "replacement" (json-get (aref (json-get (aref (json-get (first seen) "messages") 0) "content") 1) "text")))
           (claude-cli--update-relay relay #())
           (assert (search "200" (call (concatenate 'string (claude-cli--relay-path relay) "/v1/messages"))))
           (assert (= 1 (length (json-get (aref (json-get (first seen) "messages") 0) "content"))))
           (assert (search "404" (call "/wrong/v1/messages")))
           (assert (search "404" (call (concatenate 'string (claude-cli--relay-path relay) "/v1/other"))))
           (assert (= 3 (length seen)))))
    (setf (symbol-function 'dex:request) old-request)
    (claude-cli--stop-relay relay))
  (sleep 0.05)
  (assert (not (bt:thread-alive-p thread))))
(format t "~&Relay offline tests passed.~%")
