;;; Load from Autolith's init.lisp, or LOAD directly at the prompt.
(require :asdf)
(eval-when (:compile-toplevel :load-toplevel :execute)
  (unless (find-package :yason)
    (asdf:load-system :yason)))

(defpackage #:rex
  (:use #:cl)
  (:shadow #:write-line)
  (:export #:*executable* #:*server* #:*timeout*
           #:rex-error #:rex-error-operation #:rex-error-kind #:rex-error-exit-code
           #:list-sessions #:session #:session-id #:session-label #:session-view
           #:terminal-target #:make-terminal-target #:terminal-session-id #:terminal-block-id
           #:current-terminal #:open-window #:close-window
           #:read-terminal #:write-terminal #:write-line
           #:lode-activate))

(in-package #:rex)

(defvar *executable* "rex" "Rex CLI executable name or absolute path.")
(defvar *server* nil "Rex server address or label, or NIL for CLI defaults.")
(defvar *timeout* "10s" "CLI timeout for each connection and nonstreaming request.")

(define-condition rex-error (error)
  ((operation :initarg :operation :reader rex-error-operation)
   (kind :initarg :kind :reader rex-error-kind)
   (exit-code :initarg :exit-code :initform nil :reader rex-error-exit-code))
  (:report (lambda (condition stream)
             (format stream "Rex ~A: ~A~@[ (exit ~D)~]"
                     (rex-error-operation condition) (rex-error-kind condition)
                     (rex-error-exit-code condition)))))

(defun fail (operation kind &optional exit-code)
  (error 'rex-error :operation operation :kind kind :exit-code exit-code))

(defun object (&rest pairs)
  (let ((object (make-hash-table :test #'equal)))
    (loop for (key value) on pairs by #'cddr do (setf (gethash key object) value))
    object))

(defun decode-reply (operation output)
  (handler-case
      (with-input-from-string (stream output)
        (let ((object (yason:parse stream :object-as :hash-table
                                         :json-arrays-as-vectors t
                                         :json-booleans-as-symbols t
                                         :json-nulls-as-keyword t)))
          (unless (and (hash-table-p object)
                       (loop for char = (read-char stream nil)
                             while char always (find char '(#\Space #\Tab #\Newline #\Return))))
            (fail operation :invalid-reply))
          object))
    (rex-error (condition) (error condition))
    (error () (fail operation :invalid-reply))))

(defun request (operation &optional args)
  (let ((argv (append (list *executable* "api" "call" "--autostart=false"
                            (concatenate 'string "--timeout=" *timeout*))
                      (when *server* (list (concatenate 'string "--server=" *server*)))
                      (list operation)
                      (when args (list "-")))))
    (multiple-value-bind (stdout stderr status)
        (handler-case
            (uiop:run-program argv :input (and args (make-string-input-stream
                                                     (with-output-to-string (stream)
                                                       (yason:encode args stream))))
                                   :output :string :error-output nil
                                   :ignore-error-status t)
          (error () (fail operation :process-error)))
      (declare (ignore stderr))
      (unless (eql status 0) (fail operation :cli-error status))
      (decode-reply operation stdout))))

(defun field (operation object key type)
  (unless (hash-table-p object) (fail operation :invalid-reply))
  (multiple-value-bind (value present-p) (gethash key object)
    (unless (and present-p (typep value type)) (fail operation :invalid-reply))
    value))

(deftype nonempty-string () '(and string (not (string 0))))
(defstruct (session (:constructor make-session (id label)))
  (id "" :type string :read-only t)
  (label nil :type (or null string) :read-only t))

(defun list-sessions ()
  "Return a list of sessions visible on the configured Rex server."
  (let* ((operation "session.list")
         (rows (field operation (request operation) "sessions" '(and vector (not string)))))
    (loop for row across rows
          collect (make-session (field operation row "session_id" 'nonempty-string)
                                (let ((label (gethash "label" row)))
                                  (unless (typep label '(or null (eql :null) string))
                                    (fail operation :invalid-reply))
                                  (unless (eq label :null) label))))))

(defun session-designator-id (session)
  (etypecase session
    (session (session-id session))
    (nonempty-string session)))

(defun session-view (session)
  "Return the Rex view as a hash table with string keys and vector arrays."
  (request "session.view" (object "session_id" (session-designator-id session))))

(defstruct (terminal-target
            (:constructor %make-terminal-target (session-id block-id))
            (:conc-name terminal-))
  (session-id "" :type string :read-only t)
  (block-id "" :type string :read-only t))

(defun make-terminal-target (session block-id)
  "Target BLOCK-ID in SESSION, a session object or ID."
  (check-type block-id nonempty-string)
  (%make-terminal-target (session-designator-id session) block-id))

(defun current-terminal ()
  "Return this process's Rex target, or NIL outside a Rex terminal."
  (let ((session (uiop:getenvp "REX_SESSION")) (block (uiop:getenvp "REX_BLOCK")))
    (when (and session block) (make-terminal-target session block))))

(defun open-window (session &key label cwd (focus t))
  "Open one shell terminal. Return the window ID and terminal target."
  (check-type label (or null string))
  (check-type cwd (or null string))
  (check-type focus boolean)
  (let* ((operation "session.new_window")
         (session-id (session-designator-id session))
         (block (object "flavor" "com.superlogical.terminal.shell"))
         (args (object "session_id" session-id "layout" (object "block" block)
                       "focus" (if focus yason:true yason:false))))
    (when label (setf (gethash "window_label" args) label))
    (when cwd (setf (gethash "options" block) (object "cwd" cwd)))
    (let* ((reply (request operation args))
           (window-id (field operation reply "window_id" 'nonempty-string))
           (blocks (field operation reply "block_ids" '(and vector (not string)))))
      (unless (and (= (length blocks) 1) (typep (aref blocks 0) 'nonempty-string))
        (fail operation :invalid-reply))
      (values window-id (make-terminal-target session-id (aref blocks 0))))))

(defun close-window (session window-id)
  "Close WINDOW-ID and its programs. Return the new session revision."
  (check-type window-id nonempty-string)
  (let ((operation "session.close_window"))
    (field operation (request operation (object "session_id" (session-designator-id session)
                                                "window_id" window-id))
           "revision" '(integer 0))))

(defun terminal-request (operation target args)
  (request operation (object "session_id" (terminal-session-id target)
                             "block_id" (terminal-block-id target) "args" args)))

(defun read-terminal (target &key (trim t) (max-bytes 65536))
  "Return plain text and a second value indicating whether it is complete."
  (check-type trim boolean)
  (check-type max-bytes (integer 1 983040))
  (let* ((operation "com.superlogical.terminal.format")
         (reply (terminal-request operation target
                                  (object "format" "text" "max_bytes" max-bytes
                                          "trim" (if trim yason:true yason:false)))))
    (values (field operation reply "content" 'string)
            (and (not (nth-value 1 (gethash "id" reply)))
                 (not (eq (gethash "eof" reply) yason:false))))))

(defun write-terminal (target text)
  "Queue TEXT as terminal input. Return the number of bytes queued."
  (check-type text string)
  (let ((operation "com.superlogical.terminal.write"))
    (field operation (terminal-request operation target (object "data" text))
           "bytes_written" '(integer 0))))

(defun write-line (target text)
  "Queue TEXT followed by a newline. Return the number of bytes queued."
  (check-type text string)
  (write-terminal target (concatenate 'string text (string #\Newline))))


(defun lode-activate (context)
  "Activate autolith-rex as an Autolith lode."
  (declare (ignore context))
  (lambda () nil))
