{ self, ... }:
let
  keys = import ../keys.nix;
in
{
  flake.homeModules.desktop = self.homeModules.tern;
  flake.homeModules.tern =
    {
      config,
      lib,
      pkgs,
      ...
    }:
    let
      inherit (lib.attrsets) filterAttrs mapAttrsToList;
      inherit (lib.generators) toJSON toPlist;
      inherit (lib.lists) concatLists optionals singleton;
      inherit (lib.meta) getExe getExe';
      inherit (lib.modules) mkIf;
      inherit (lib.options) mkOption;
      inherit (lib.strings) concatLines escapeShellArg;
      inherit (pkgs.stdenv.hostPlatform) isDarwin system;

      ternPackage = self.packages.${system}.tern or null;
      updateTernPackage = self.packages.${system}.update-tern or null;
      hasTern = ternPackage != null;

      machine = if config.dotfiles.machine != null then keys.machines.${config.dotfiles.machine} or null else null;
      peers = filterAttrs (name: _: name != config.dotfiles.machine) keys.machines;

      ternAuthorizedKeysFile = pkgs.writeText "tern-authorized-keys" (concatLines keys.allAuthorizedKeys);

      hostsText = concatLines (
        [
          "# Managed by Nix (modules/tern.mod.nix)"
          "# Remote hosts Tern connects to: [user@]host[:port], optionally followed by a tab and display name."
        ]
        ++ mapAttrsToList (
          name: peer:
          let
            portSuffix = if (peer.tern.port or 8376) == 8376 then "" else ":${toString peer.tern.port}";
            label = peer.tern.label or name;
          in
          "${peer.user}@${peer.address}${portSuffix}\t${label}"
        ) peers
      );

      knownHostsText = concatLines (
        concatLists (
          mapAttrsToList (
            _: peer: [
              "${peer.tern.endpointId} ${peer.tern.fingerprint}"
              "${peer.address}:${toString (peer.tern.port or 8376)} ${peer.tern.fingerprint}"
            ]
          ) peers
        )
      );

      settingsText = toJSON { } config.dotfiles.tern.settings + "\n";

      jsonFormat = pkgs.formats.json { };

      # Sync Tern.app into ~/Applications/Tern.app on macOS so macOS TCC permissions
      # (Local Network, Full Disk Access) stay bound to a stable path across Nix updates.
      ternAppSync = pkgs.writeShellApplication {
        name = "tern-app-sync";
        text = /* bash */ ''
          src=${escapeShellArg "${ternPackage}/Applications/Tern.app/"}
          dst=${escapeShellArg "${config.directory}/Applications/Tern.app/"}
          ${getExe' pkgs.coreutils "mkdir"} -p ${escapeShellArg "${config.directory}/Applications"}
          ${getExe pkgs.rsync} --archive --delete --chmod=u+w "$src" "$dst"
        '';
      };

      darwinStateDir = "${config.directory}/Library/Application Support/Tern";
    in
    {
      options.dotfiles.tern.settings = mkOption {
        type = jsonFormat.type;
        default = {
          theme = "Dark";
          auto_update = false;
          update_tools = false;
          ask_to_move = false;
          desktop_integration = false;
          share_sessions = true;
          reconnect_hosts = true;
        };
        description = "Declarative Tern settings.json contents.";
      };

      config = mkIf hasTern {
        # PACKAGES
        packages =
          [ ternPackage ]
          ++ optionals (updateTernPackage != null) (singleton updateTernPackage)
          ++ optionals isDarwin (singleton ternAppSync);

        # LINUX CONFIG FILES (~/.config/tern/)
        xdg.config.files."tern/settings.json" = mkIf (!isDarwin) {
          text = settingsText;
        };
        xdg.config.files."tern/hosts" = mkIf (!isDarwin) {
          text = hostsText;
        };
        xdg.config.files."tern/known_hosts" = mkIf (!isDarwin) {
          type = "copy";
          permissions = "0600";
          clobber = true;
          text = knownHostsText;
        };

        # DARWIN CONFIG FILES (~/Library/Application Support/Tern/)
        files."Library/Application Support/Tern/settings.json" = mkIf isDarwin {
          text = settingsText;
        };
        files."Library/Application Support/Tern/hosts" = mkIf isDarwin {
          text = hostsText;
        };
        files."Library/Application Support/Tern/known_hosts" = mkIf isDarwin {
          type = "copy";
          permissions = "0600";
          clobber = true;
          text = knownHostsText;
        };

        # DARWIN HOST KEY SECRET (via Hjem agenix LaunchAgent)
        secrets.tern-host-key = mkIf (isDarwin && machine != null && machine.tern.hostKeyFile != null) {
          file = machine.tern.hostKeyFile;
          path = "${darwinStateDir}/host_key_v2";
          mode = "0600";
          symlink = false;
        };

        # DARWIN APP SYNC LAUNCH AGENT
        xdg.state.files."tern/app-source" = mkIf isDarwin {
          text = "${ternPackage}\n";
        };

        files."Library/LaunchAgents/org.nix.tern-app-sync.plist" = mkIf isDarwin {
          text = toPlist { escape = true; } {
            Label = "org.nix.tern-app-sync";
            ProgramArguments = singleton <| getExe ternAppSync;
            RunAtLoad = true;
            WatchPaths = singleton "${config.directory}/.local/state/tern/app-source";
            ProcessType = "Background";
            StandardOutPath = "${config.directory}/Library/Logs/tern-app-sync.log";
            StandardErrorPath = "${config.directory}/Library/Logs/tern-app-sync.log";
          };
        };

        # DARWIN REMOTE SERVICE LAUNCH AGENT
        files."Library/LaunchAgents/so.stencil.tern.remote.plist" = mkIf isDarwin {
          text = toPlist { escape = true; } {
            Label = "so.stencil.tern.remote";
            LimitLoadToSessionType = "Background";
            ProgramArguments = [
              (getExe ternPackage)
              "remote"
              "serve"
              "--user"
              "--state-dir"
              darwinStateDir
              "--authorized-keys"
              "${ternAuthorizedKeysFile}"
            ];
            MaterializeDatalessFiles = true;
            RunAtLoad = true;
            KeepAlive = true;
            StandardErrorPath = "${config.directory}/Library/Logs/tern-remote.log";
          };
        };
      };
    };

  flake.nixosModules.tern =
    {
      config,
      lib,
      pkgs,
      ...
    }:
    let
      inherit (lib.attrsets) optionalAttrs;
      inherit (lib.lists) singleton;
      inherit (lib.meta) getExe;
      inherit (lib.modules) mkIf;
      inherit (lib.strings) concatLines;
      inherit (pkgs.stdenv.hostPlatform) system;

      ternPackage = self.packages.${system}.tern or null;
      machine = keys.machines.${config.networking.hostName} or null;
      ternPort = if machine != null then machine.tern.port or 8376 else 8376;
      ternAuthorizedKeysFile = pkgs.writeText "tern-authorized-keys" (concatLines keys.allAuthorizedKeys);
    in
    mkIf (ternPackage != null) {
      # HOST KEY SECRET (decrypted by NixOS agenix using host SSH key)
      secrets.tern-host-key = mkIf (machine != null && machine.tern.hostKeyFile != null) {
        file = machine.tern.hostKeyFile;
        path = "/home/${machine.user}/.config/tern/host_key_v2";
        owner = machine.user;
        group = "users";
        mode = "0600";
        symlink = false;
      };

      # FIREWALL & LINGER
      networking.firewall.allowedUDPPorts = singleton ternPort;
      users.users = optionalAttrs (machine != null) {
        ${machine.user}.linger = true;
      };

      # SYSTEMD USER SERVICE
      systemd.user.services.tern-remote = {
        description = "Tern remote sessions (this user)";
        documentation = singleton "https://stencil.so";
        after = singleton "network.target";
        wantedBy = singleton "default.target";

        unitConfig = {
          StartLimitIntervalSec = 60;
          StartLimitBurst = 10;
        };

        serviceConfig = {
          Type = "exec";
          ExecStart = "${getExe ternPackage} remote serve --user --state-dir %h/.config/tern --authorized-keys ${ternAuthorizedKeysFile}";
          Environment = [
            "PATH=/etc/profiles/per-user/%u/bin:/run/current-system/sw/bin:/run/wrappers/bin"
          ];
          Restart = "on-failure";
          RestartSec = "2s";
          RestartPreventExitStatus = 2;
          KillMode = "process";
          TimeoutStopSec = "10s";
        };
      };
    };
}
