(asdf:defsystem "autolith-rex"
  :description          "Rex terminal Lisp API lode for Autolith."
  :version              "0.1.0"
  :defsystem-depends-on ("autolith-asdf")
  :class                "autolith-asdf:system"
  :activate             "rex::lode-activate"
  :serial               t
  :depends-on           ("autolith"
                         "yason")
  :components           ((:file "plugin")))
