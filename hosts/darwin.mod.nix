{
  inputs,
  lib,
  self,
  ...
}:
let
  pkgs = import inputs.nixpkgs {
    system = "aarch64-darwin";
    config.allowUnfree = true;
  };
in
{
  flake.hjemConfigurations."ayato.french" = lib.hjem.mkStandaloneConfiguration {
    inherit (inputs) hjem;
    inherit pkgs;

    user = "ayato.french";
    directory = "/Users/ayato.french";

    specialArgs = {
      inherit inputs self;
    };

    modules = [
      self.homeModules.workstation
      self.homeModules.doom-emacs
      self.homeModules.hammerspoon
      {
        # MACHINE IDENTITY
        dotfiles.machine = "work";

        # PACKAGES
        packages = [
          pkgs.cachix
          pkgs.fastfetch
        ];

        # NUSHELL
        xdg.config.files."nushell/env.nu".text = lib.mkAfter /* nu */ ''
          let hjem_bin = ($env.HOME | path join '.local' 'state' 'hjem' 'standalone' 'current-profile' 'bin')
          if ($hjem_bin | path exists) {
            $env.PATH = ($env.PATH | prepend $hjem_bin)
          }
        '';

        # ZSH
        dotfiles.zsh.extraInit = /* zsh */ ''
          export PATH="$HOME/.local/state/hjem/standalone/current-profile/bin:$PATH"
          _cargo_work_mac_ca() {
            [[ -z "$CARGO_HTTP_CAINFO" ]] || return 0
            [[ "$(/usr/sbin/scutil --get LocalHostName 2>/dev/null)" == MAC-246004 ]] || return 0

            local base_ca="$NIX_SSL_CERT_FILE"
            local work_ca="$HOME/.local/share/ca-certificates/zscaler-root-ca.pem"
            local ca_dir="''${XDG_CACHE_HOME:-$HOME/.cache}/cargo"
            local bundle="$ca_dir/work-mac-ca.pem" tmp
            [[ -r "$base_ca" && -r "$work_ca" ]] || return 0

            if ! /usr/bin/cmp -s "$bundle" <(/bin/cat "$base_ca"; printf '\n'; /bin/cat "$work_ca"); then
              /bin/mkdir -p "$ca_dir" || return 0
              tmp=$(/usr/bin/mktemp "$ca_dir/.work-mac-ca.XXXXXX") || return 0
              if ! { /bin/cat "$base_ca" && printf '\n' && /bin/cat "$work_ca"; } > "$tmp" ||
                 ! /bin/mv -f "$tmp" "$bundle"; then
                /bin/rm -f "$tmp"
                return 0
              fi
            fi
            export CARGO_HTTP_CAINFO="$bundle"
          }
          _cargo_work_mac_ca
          unfunction _cargo_work_mac_ca
        '';
      }
    ];
  };
}
