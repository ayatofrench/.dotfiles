{ inputs, self, ... }:
{
  flake.homeModules.dev-tools = self.homeModules.autolith;
  flake.homeModules.autolith =
    { lib, pkgs, ... }:
    let
      inherit (lib.lists) singleton;
      inherit (lib.strings) optionalString;
      inherit (pkgs.stdenv.hostPlatform) isDarwin system;
    in
    {
      # PACKAGES
      packages = singleton inputs.autolith.packages.${system}.autolith;

      # XDG FILES
      xdg.config.files."autolith/emacs/autolith.el".source = "${inputs.autolith}/lodes/emacs/autolith.el";

      xdg.config.files."autolith/tui.lisp" = {
        clobber = true;
        text = /* lisp */ ''
          ;;; Managed by Nix (modules/autolith.mod.nix)
          ;; Accept trailing semicolons in Primary DA replies (e.g. Tern's CSI ?62;52;c)
          ;; so TUI capability probing and mouse reporting initialize cleanly in Tern.
          (when (and (find-package "CLINEDI")
                     (find-class 'autolith::stream-terminal nil)
                     (fboundp (find-symbol "TERMINAL--HANDLE-STATE-REPORT" "CLINEDI")))
            (eval
             `(defmethod ,(find-symbol "TERMINAL--HANDLE-STATE-REPORT" "CLINEDI") :around
                  ((terminal autolith::stream-terminal) body &key defer-barrier-p)
                (let* ((length     (if (stringp body) (length body) 0))
                       (normalized (if (and (>= length 3)
                                            (char= (char body 0) #\?)
                                            (char= (char body (1- length)) #\c)
                                            (char= (char body (- length 2)) #\;))
                                       (concatenate 'string
                                                    (string-right-trim ";" (subseq body 0 (1- length)))
                                                    "c")
                                       body)))
                  (call-next-method terminal normalized :defer-barrier-p defer-barrier-p)))))
        '';
      };

      xdg.config.files."autolith/init.lisp" = {
        clobber = true;
        text = /* lisp */ ''
          ;;; Managed by Nix (modules/autolith.mod.nix)
          ${optionalString isDarwin /* lisp */ ''
            ;; Use the macOS Keychain export for Dexador's TLS verification.
            (let ((bundle "/etc/nix/macos-keychain.crt"))
              (when (probe-file bundle)
                (setf dexador.backend.usocket:*ca-bundle* bundle)))
          ''}
          (when (fboundp 'autolith::declare-lode)
            (let ((autolith-root (namestring (asdf:system-source-directory "autolith")))
                  (home (user-homedir-pathname)))
              (flet ((declare-if-present (system relpath)
                       (let ((dir (merge-pathnames relpath home)))
                         (when (uiop:directory-exists-p dir)
                           (autolith::declare-lode :system system
                                                   :source (list :file (namestring dir))))))
                     (declare-with-dev-override (system relpath store-path)
                       (let ((dev-dir (merge-pathnames relpath home)))
                         (autolith::declare-lode
                          :system system
                          :source (list :file (if (uiop:directory-exists-p dev-dir)
                                                  (namestring dev-dir)
                                                  store-path))))))
                ;; Built-in lodes
                (autolith::declare-lode :system "autolith-emacs"
                                        :source (list :file autolith-root))
                (autolith::declare-lode :system "autolith-lsp"
                                        :source (list :file autolith-root))
                (autolith::declare-lode :system "autolith-structural"
                                        :source (list :file autolith-root))
                (autolith::declare-lode :system "autolith-debug"
                                        :source (list :file autolith-root))

                ;; Nix-managed lodes (prefer local ~/Developer checkout when present)
                (declare-with-dev-override "autolith-acp"
                                           "Developer/autolith-lode/autolith-acp/"
                                           "${inputs.autolith-acp}/")
                (autolith::declare-lode :system "autolith-claude-cli"
                                        :source '(:file "${self}/autolith/claude-cli/"))
                (autolith::declare-lode :system "autolith-rex"
                                        :source '(:file "${self}/autolith/rex/"))

                ;; Opportunistic local lodes (loaded when present under ~/Developer)
                (declare-if-present "autolith-mithril" "Developer/mithril/")
                (declare-if-present "autolith-channel-timers" "Developer/autolith-lode/autolith-channel-timers/")
                (declare-if-present "autolith-stencil" "Developer/autolith-lode/autolith-stencil/"))))
        '';
      };
    };
}
