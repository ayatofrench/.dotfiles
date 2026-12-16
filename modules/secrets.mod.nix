{ inputs, self, ... }:
{
  flake.homeModules.default = self.homeModules.secrets;
  flake.homeModules.secrets =
    {
      config,
      lib,
      pkgs,
      ...
    }:
    let
      inherit (builtins) attrValues;
      inherit (lib.generators) toPlist;
      inherit (lib.lists) filter optionals singleton;
      inherit (lib.meta) getExe getExe';
      inherit (lib.modules) mkAliasOptionModule mkIf;
      inherit (lib.options) mkEnableOption mkOption mkPackageOption;
      inherit (lib.strings) concatMapStringsSep escapeShellArg optionalString;
      inherit (lib.types)
        attrsOf
        bool
        listOf
        path
        str
        submodule
        ;
      inherit (pkgs.stdenv.hostPlatform) isDarwin;

      secretType = submodule (
        { name, ... }@secretArgs:
        {
          options = {
            enable = mkOption {
              type = bool;
              default = true;
              description = "Whether to decrypt and install this secret.";
            };

            name = mkOption {
              type = str;
              default = name;
              description = "Relative name of the decrypted secret inside age.secretsDir.";
            };

            file = mkOption {
              type = path;
              description = "Encrypted .age file to decrypt.";
            };

            path = mkOption {
              type = str;
              default = "${config.age.secretsDir}/${secretArgs.config.name}";
              description = "Destination path for the decrypted secret.";
            };

            mode = mkOption {
              type = str;
              default = "0400";
              description = "File permission mode applied to the decrypted secret.";
            };

            symlink = mkEnableOption "symlinking the secret to its destination path" // {
              default = true;
            };
          };
        }
      );

      enabledSecrets = config.age.secrets |> attrValues |> filter ({ enable, ... }: enable);

      hasDarwinSecrets = isDarwin && enabledSecrets != [ ];

      ageBin = getExe config.age.package;
      basenameBin = getExe' pkgs.coreutils "basename";
      chmodBin = getExe' pkgs.coreutils "chmod";
      dirnameBin = getExe' pkgs.coreutils "dirname";
      lnBin = getExe' pkgs.coreutils "ln";
      mkdirBin = getExe' pkgs.coreutils "mkdir";
      mvBin = getExe' pkgs.coreutils "mv";
      readlinkBin = getExe' pkgs.coreutils "readlink";
      rmBin = getExe' pkgs.coreutils "rm";

      installSecret =
        secret:
        let
          defaultPath = "${config.age.secretsDir}/${secret.name}";
          needsCustomSymlink = secret.symlink && secret.path != defaultPath;
          targetExpr =
            if secret.symlink then
              ''"$generation_dir"/${escapeShellArg secret.name}''
            else
              escapeShellArg secret.path;
        in
        /* bash */ ''
          true_path=${targetExpr}
          true_dir="$(${dirnameBin} "$true_path")"
          tmp_file="$true_path.tmp"
          ${mkdirBin} --parents "$true_dir"
          ${chmodBin} 0700 "$true_dir"
          (
            umask 0077
            ${ageBin} --decrypt "''${identities[@]}" --output "$tmp_file" ${escapeShellArg "${secret.file}"}
          )
          ${chmodBin} ${escapeShellArg secret.mode} "$tmp_file"
          ${mvBin} --force "$tmp_file" "$true_path"
          ${optionalString needsCustomSymlink /* bash */ ''
            ${mkdirBin} --parents "$(${dirnameBin} ${escapeShellArg secret.path})"
            ${lnBin} --symbolic --force --no-target-directory ${escapeShellArg defaultPath} ${escapeShellArg secret.path}
          ''}
        '';

      agenixActivate = pkgs.writeShellApplication {
        name = "agenix-activate";
        text =
          if enabledSecrets == [ ] then
            /* bash */ ''
              echo "[agenix] no secrets configured"
            ''
          else
            /* bash */ ''
              identities=()
              for identity in ${concatMapStringsSep " " escapeShellArg config.age.identityPaths}; do
                if [[ -r "$identity" ]]; then
                  identities+=(--identity "$identity")
                fi
              done

              if [[ "''${#identities[@]}" -eq 0 ]]; then
                echo "[agenix] error: no readable identity files found in age.identityPaths" >&2
                exit 1
              fi

              secrets_parent_dir="$(${dirnameBin} ${escapeShellArg config.age.secretsDir})"
              ${mkdirBin} --parents ${escapeShellArg config.age.secretsMountPoint} "$secrets_parent_dir"
              ${chmodBin} 0700 ${escapeShellArg config.age.secretsMountPoint} "$secrets_parent_dir"

              current_generation=0
              if [[ -L ${escapeShellArg config.age.secretsDir} ]]; then
                target="$(${basenameBin} "$(${readlinkBin} ${escapeShellArg config.age.secretsDir})")"
                if [[ "$target" =~ ^[0-9]+$ ]]; then
                  current_generation="$target"
                fi
              fi

              next_generation=$((current_generation + 1))
              generation_dir=${escapeShellArg config.age.secretsMountPoint}/"$next_generation"
              swapped=0

              cleanup() {
                if [[ "$swapped" -eq 0 && -n "''${generation_dir:-}" ]]; then
                  ${rmBin} --recursive --force "$generation_dir"
                fi
              }
              trap cleanup EXIT

              ${mkdirBin} --parents "$generation_dir"
              ${chmodBin} 0700 "$generation_dir"

              ${concatMapStringsSep "\n" installSecret enabledSecrets}

              ${lnBin} --symbolic --force --no-target-directory "$generation_dir" ${escapeShellArg config.age.secretsDir}
              swapped=1

              shopt -s nullglob
              for entry in ${escapeShellArg config.age.secretsMountPoint}/*; do
                if [[ "$entry" != "$generation_dir" ]]; then
                  ${rmBin} --recursive --force "$entry"
                fi
              done
            '';
      };
    in
    {
      imports = singleton <| mkAliasOptionModule [ "secrets" ] [ "age" "secrets" ];

      options.age = {
        package = mkPackageOption pkgs "age" { };

        identityPaths = mkOption {
          type = listOf str;
          default = [
            "${config.directory}/.config/age/key.txt"
            "${config.directory}/.ssh/id_ed25519"
          ];
          description = "Runtime paths to private identity files used for age decryption.";
        };

        secretsDir = mkOption {
          type = str;
          default = "${config.directory}/.local/state/agenix/secrets";
          description = "Directory symlink pointing to the active decrypted secret generation.";
        };

        secretsMountPoint = mkOption {
          type = str;
          default = "${config.directory}/.local/state/agenix/generations";
          description = "Directory storing versioned decrypted secret generations.";
        };

        secrets = mkOption {
          type = attrsOf secretType;
          default = { };
          description = "Age-encrypted user secrets managed by Hjem.";
        };
      };

      config = {
        # PACKAGES
        packages = [
          config.age.package
          pkgs.ragenix
        ]
        ++ (optionals (isDarwin || enabledSecrets != [ ]) <| singleton agenixActivate);

        # XDG FILES
        xdg.state.files."agenix/activation-script" = mkIf hasDarwinSecrets {
          source = getExe agenixActivate;
        };

        # DARWIN LAUNCH AGENT
        files."Library/Logs/agenix" = mkIf hasDarwinSecrets {
          type = "directory";
        };

        files."Library/LaunchAgents/org.agenix.activate.plist" = mkIf hasDarwinSecrets {
          text = toPlist { escape = true; } {
            Label = "org.agenix.activate";
            ProgramArguments = singleton <| getExe agenixActivate;
            RunAtLoad = true;
            WatchPaths = singleton "${config.directory}/.local/state/agenix/activation-script";
            ProcessType = "Background";
            StandardOutPath = "${config.directory}/Library/Logs/agenix/stdout.log";
            StandardErrorPath = "${config.directory}/Library/Logs/agenix/stderr.log";
          };
        };
      };
    };

  flake.nixosModules.default = self.nixosModules.secrets;
  flake.nixosModules.secrets =
    { lib, ... }:
    let
      inherit (lib.modules) mkAliasOptionModule;
    in
    {
      imports = [
        inputs.agenix.nixosModules.age
        (mkAliasOptionModule [ "secrets" ] [ "age" "secrets" ])
      ];
    };
}
