{ inputs, self, ... }:
let
  cacheUrl = "https://nixcache-nixcacheworker-live-ajfwabhrn6b3kceqpf5coxbyx.a-922.workers.dev";
  cachePublicKey = "nix-cache.ayato.local-1:tkC7b7K/GKQ4O/sL17HSCuhFbXsAhnbxszusIRcq/Uk=";
in
{
  flake.homeModules.default = self.homeModules.nix;
  flake.homeModules.nix =
    {
      config,
      lib,
      pkgs,
      ...
    }:
    let
      inherit (builtins) attrNames toJSON;
      inherit (lib.lists) singleton;
      inherit (lib.meta) getExe getExe';
      inherit (lib.modules) mkAfter mkIf;
      inherit (lib.strings) concatMapStringsSep escapeShellArg;
      inherit (pkgs.stdenv.hostPlatform) isDarwin system;

      localPackages = self.packages.${system} or { };

      ageBin = getExe config.age.package;
      chmodBin = getExe' pkgs.coreutils "chmod";
      mktempBin = getExe' pkgs.coreutils "mktemp";
      nixBin = getExe pkgs.nix;
      rmBin = getExe' pkgs.coreutils "rm";

      nixCachePush = pkgs.writeShellApplication {
        name = "nix-cache-push";
        text = /* bash */ ''
          if [[ "$#" -eq 0 ]]; then
            echo "usage: nix-cache-push [--file] <path-or-installable> [...]" >&2
            exit 1
          fi

          file_mode=0
          if [[ "$1" == "--file" ]]; then
            file_mode=1
            shift
          fi

          if [[ "$#" -eq 0 ]]; then
            echo "usage: nix-cache-push [--file] <path-or-installable> [...]" >&2
            exit 1
          fi

          identities=()
          for identity in ${concatMapStringsSep " " escapeShellArg config.age.identityPaths}; do
            if [[ -r "$identity" ]]; then
              identities+=(--identity "$identity")
            fi
          done

          if [[ "''${#identities[@]}" -eq 0 ]]; then
            echo "nix-cache-push: no readable age identity found in age.identityPaths" >&2
            exit 1
          fi

          tmp_dir="$(${mktempBin} --directory)"
          cleanup() {
            ${rmBin} --recursive --force "$tmp_dir"
          }
          trap cleanup EXIT
          ${chmodBin} 0700 "$tmp_dir"

          push_env="$tmp_dir/push.env"
          signing_key="$tmp_dir/signing.sec"

          (
            umask 0077
            ${ageBin} --decrypt "''${identities[@]}" --output "$push_env" ${escapeShellArg "${./nix/cache-push.admin.age}"}
            ${ageBin} --decrypt "''${identities[@]}" --output "$signing_key" ${escapeShellArg "${./nix/cache-signing-key.admin.age}"}
          )

          set -a
          # shellcheck source=/dev/null
          source "$push_env"
          set +a

          targets=()
          if [[ "$file_mode" -eq 1 ]]; then
            for local_file in "$@"; do
              store_path="$(${nixBin} store add-file "$local_file")"
              sri_hash="$(${nixBin} hash file --sri "$local_file")"
              echo "registered $local_file -> $store_path ($sri_hash)"
              targets+=("$store_path")
            done
          else
            targets=("$@")
          fi

          store_uri="s3://''${NIX_CACHE_BUCKET}?endpoint=''${NIX_CACHE_ENDPOINT}&region=auto&compression=zstd&secret-key=''${signing_key}"
          ${nixBin} copy --to "$store_uri" "''${targets[@]}"
        '';
      };
    in
    {
      # PACKAGES
      packages = singleton nixCachePush;

      # XDG FILES
      # Modeled on RGBCube/ncc: `> odin` opens a nix shell for local environments/packages,
      # `* pkg` runs a package directly without cluttering the global profile.
      xdg.config.files."nushell/config.nu".text = mkAfter ''
        source ${
          pkgs.writeText "nix-run-shortcuts.nu" /* nu */ ''
            def >? []: string -> string {
              if ($in | str contains "#") or ($in | str contains ":") {
                $in
              } else if $in in ${toJSON <| attrNames localPackages} {
                "path:${self}#" + $in
              } else {
                "path:${inputs.nixpkgs}#" + $in
              }
            }

            def --wrapped * [program: string = "", ...arguments] {
              nix run --extra-experimental-features pipe-operators ($program | >?) -- ...$arguments
            }

            def --wrapped > [...arguments: string] {
              nix shell --extra-experimental-features pipe-operators ...($arguments | each { >? })
            }
          ''
        }
      '';

      # SECRETS
      secrets.nix-cache-netrc = mkIf isDarwin {
        file = ./nix/cache-netrc.age;
      };
    };

  flake.nixosModules.default = self.nixosModules.nix;
  flake.nixosModules.nix =
    { config, lib, ... }:
    let
      inherit (builtins) toJSON;
      inherit (lib.attrsets) filterAttrs mapAttrs mapAttrsToList;
      inherit (lib.lists) singleton;
      inherit (lib.trivial) const;
    in
    {
      secrets.nix-cache-netrc = {
        file = ./nix/cache-netrc.age;
        owner = "root";
        group = "wheel";
        mode = "0440";
      };

      # Determinate Nixd overwrites netrc-file in /etc/nix/nix.conf after !include nix.custom.conf;
      # register the agenix netrc as an additionalNetrcSources entry so determinate-nixd merges it
      # into /nix/var/determinate/netrc.
      environment.etc."determinate/config.json".text = toJSON {
        authentication.additionalNetrcSources = singleton config.secrets.nix-cache-netrc.path;
      };

      systemd.services.nix-daemon.restartTriggers =
        singleton config.environment.etc."determinate/config.json".source;

      nix.settings.extra-experimental-features = singleton "pipe-operators";

      nix.settings.trusted-users = singleton "@wheel";

      nix.settings.extra-substituters = singleton "${cacheUrl}?priority=50";

      nix.settings.extra-trusted-public-keys = singleton cachePublicKey;

      nix.settings.netrc-file = config.secrets.nix-cache-netrc.path;

      nix.settings.connect-timeout = 3;

      nix.settings.fallback = true;

      nix.registry =
        filterAttrs (_: value: (value._type or null) == "flake") inputs // { default = inputs.nixpkgs; }
        |> mapAttrs (_: flake: { inherit flake; });

      nix.nixPath = config.nix.registry |> mapAttrsToList (name: const "${name}=flake:${name}");

      programs.nh.enable = true;
    };
}
