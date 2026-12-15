{
  description = "Home Manager configuration";

  inputs = {
    nixpkgs.url = "github:nixos/nixpkgs/nixos-unstable";

    autolith.url = "github:lambda-symbolics/autolith";
    herdr.url = "github:ogulcancelik/herdr";

    home-manager = {
      url = "github:nix-community/home-manager";
      inputs.nixpkgs.follows = "nixpkgs";
    };

    hjem = {
      url = "github:feel-co/hjem";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = { self, nixpkgs, home-manager, hjem, ... } @ inputs:
    # TODO: make this more modular
    let
      inherit (self) outputs;
      system = "x86_64-linux";
      pkgs = nixpkgs.legacyPackages.${system};
      darwinPkgs = nixpkgs.legacyPackages."aarch64-darwin";
      darwinHome = "/Users/ayato.french";

      paperWm = darwinPkgs.fetchFromGitHub {
        owner = "mogenson";
        repo = "PaperWM.spoon";
        rev = "34787bf38ce429a84f94ae00a73418e32cc1abb8";
        hash = "sha256-hffz5Ae/INkYXRgZVX4FNejCbqC1l1aTigFRDFe8cYM=";
      };
      hammerspoonConfig = darwinPkgs.runCommand "hammerspoon-config" { } /* bash */ ''
        mkdir -p $out/share/hammerspoon/Spoons
        cp ${./hammerspoon/init.lua} $out/share/hammerspoon/init.lua
        cp -R ${paperWm} $out/share/hammerspoon/Spoons/PaperWM.spoon
      '';
    in {
      # formatter = forAllSystems (system: nixpkgs.legacyPackages.${system}.alejandra);
      overlays = import ./overlays {inherit inputs;};
      homeConfigurations."aj" = home-manager.lib.homeManagerConfiguration {
        inherit pkgs;
        extraSpecialArgs = {inherit inputs outputs;};
        modules = [ 
          ./home.nix
          {
            home = {
              username = "aj";
              homeDirectory = "/home/aj";
            };
          }
        ];
      };

      packages."aarch64-darwin" = {
        hjem = hjem.packages."aarch64-darwin".hjem;
        hammerspoon-config = hammerspoonConfig;
      };

      hjemConfigurations."ayato.french" = {
        manifest = {
          version = 3;
          files = [
            {
              type = "directory";
              target = "${darwinHome}/.config/hammerspoon";
            }
            {
              type = "directory";
              target = "${darwinHome}/.config/hammerspoon/Spoons";
            }
            {
              type = "symlink";
              source = "${hammerspoonConfig}/share/hammerspoon/init.lua";
              target = "${darwinHome}/.config/hammerspoon/init.lua";
            }
            {
              type = "symlink";
              source = "${hammerspoonConfig}/share/hammerspoon/Spoons/PaperWM.spoon";
              target = "${darwinHome}/.config/hammerspoon/Spoons/PaperWM.spoon";
            }
          ];
        };

        packages = [
          darwinPkgs.fastfetch
          hammerspoonConfig
        ];
      };

      homeConfigurations."ayato.french" = home-manager.lib.homeManagerConfiguration {
        #inherit system;
        #inherit pkgs;

        pkgs = darwinPkgs;
        extraSpecialArgs = {inherit inputs outputs;};
        modules = [ 
          ./home.nix
          # ./darwin.nix
          {
            # nixpkgs.overlays = outputs.overlays.additions
            home = {
              username = "ayato.french";
              homeDirectory = "/Users/ayato.french";
            };

            programs.zsh.initContent = /* zsh */ ''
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
    };
}
