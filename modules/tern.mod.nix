{ inputs, self, ... }:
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
      inherit (lib.attrsets) filterAttrs mapAttrs;
      inherit (lib.lists) singleton;
      inherit (lib.modules) mkIf;
      inherit (pkgs.stdenv.hostPlatform) isDarwin;

      machine =
        if config.dotfiles.machine != null then keys.machines.${config.dotfiles.machine} or null else null;
      peers = filterAttrs (name: _: name != config.dotfiles.machine) keys.machines;
      darwinStateDir = "${config.directory}/Library/Application Support/Tern";
    in
    {
      imports = singleton inputs.tern.hjemModules.default;

      programs.tern = {
        enable = true;

        settings = {
          theme = "Dark";
          share_sessions = true;
          reconnect_hosts = true;
        };

        darwin.syncApp = true;

        remote = {
          # On macOS, run the per-user LaunchAgent; on NixOS, services.tern-remote
          # owns the systemd user service below.
          enable = isDarwin;
          authorizedKeys = keys.allAuthorizedKeys;
          hosts = mapAttrs (name: peer: {
            inherit (peer) user address;
            port = peer.tern.port or 8376;
            label = peer.tern.label or name;
            inherit (peer.tern) endpointId fingerprint;
          }) peers;
        };
      };

      # DARWIN HOST KEY SECRET (via Hjem agenix LaunchAgent)
      secrets.tern-host-key = mkIf (isDarwin && machine != null && machine.tern.hostKeyFile != null) {
        file = machine.tern.hostKeyFile;
        path = "${darwinStateDir}/host_key_v2";
        mode = "0600";
        symlink = false;
      };
    };

  flake.nixosModules.tern =
    {
      config,
      lib,
      ...
    }:
    let
      inherit (lib.lists) optional singleton;
      inherit (lib.modules) mkIf;

      machine = keys.machines.${config.networking.hostName} or null;
      ternPort = if machine != null then machine.tern.port or 8376 else 8376;
    in
    {
      imports = singleton inputs.tern.nixosModules.default;

      # HOST KEY SECRET (decrypted by NixOS agenix using host SSH key)
      secrets.tern-host-key = mkIf (machine != null && machine.tern.hostKeyFile != null) {
        file = machine.tern.hostKeyFile;
        path = "/home/${machine.user}/.config/tern/host_key_v2";
        owner = machine.user;
        group = "users";
        mode = "0600";
        symlink = false;
      };

      services.tern-remote = {
        enable = true;
        mode = "user";
        port = ternPort;
        openFirewall = true;
        lingerUsers = optional (machine != null) machine.user;
        authorizedKeys = keys.allAuthorizedKeys;
      };
    };
}
