;;; sbcl --script autolith/rex/tests.lisp
(require :asdf)
(load (merge-pathnames "plugin.lisp" *load-truename*))

(let ((rex:*executable* (namestring (merge-pathnames "fixture.sh" *load-truename*))))
  (let ((sessions (rex:list-sessions)))
    (assert (equal (mapcar #'rex:session-id sessions) '("session:test")))
    (assert (equal (mapcar #'rex:session-label sessions) '("Test")))))

(let ((rex:*executable* (namestring (merge-pathnames "fixture.sh" *load-truename*))))
  (let ((session (first (rex:list-sessions))))
    (assert (= 7 (gethash "revision" (rex:session-view session))))
    (multiple-value-bind (window terminal)
        (rex:open-window session :label "Logs" :cwd "/tmp/a b" :focus nil)
      (assert (equal window "window:test"))
      (assert (equal (rex:terminal-block-id terminal) "block:test"))
      (multiple-value-bind (content complete-p) (rex:read-terminal terminal :max-bytes 128)
        (assert (equal content "hello"))
        (assert (not complete-p)))
      (assert (= 5 (rex:write-line terminal "ping")))
      (assert (= 9 (rex:close-window session window))))))

(let ((rex:*executable* "/nonexistent/rex"))
  (handler-case (progn (rex:list-sessions) (error "Expected process failure"))
    (rex:rex-error (condition)
      (assert (eq :process-error (rex:rex-error-kind condition))))))

(let ((rex:*executable* (namestring (merge-pathnames "fixture.sh" *load-truename*))))
  (dolist (scenario '(("malformed" :invalid-reply nil) ("failed" :cli-error 3)))
    (destructuring-bind (server kind code) scenario
      (let ((rex:*server* server))
        (handler-case (progn (rex:list-sessions) (error "Expected failure"))
          (rex:rex-error (condition)
            (assert (eq kind (rex:rex-error-kind condition)))
            (assert (eql code (rex:rex-error-exit-code condition)))))))))

(format t "Rex plugin tests passed.~%")
