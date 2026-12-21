(asdf:defsystem "autolith-claude-cli"
  :description          "Claude Code CLI subscription provider lode for Autolith."
  :version              "0.1.0"
  :defsystem-depends-on ("autolith-asdf")
  :class                "autolith-asdf:system"
  :activate             "autolith::claude-cli--lode-activate"
  :serial               t
  :depends-on           ("autolith"
                         "bordeaux-threads"
                         "uiop")
  :components           ((:file "relay")
                         (:file "plugin")))
