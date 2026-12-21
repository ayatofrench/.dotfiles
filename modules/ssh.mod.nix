{ self, ... }:
let
  keys = import ../keys.nix;
in
{
  flake.homeModules.default = self.homeModules.ssh;
  flake.homeModules.ssh =
    {
      config,
      lib,
      pkgs,
      ...
    }:
    let
      inherit (lib.attrsets) filterAttrs mapAttrsToList;
      inherit (lib.options) mkOption;
      inherit (lib.strings) concatStringsSep optionalString;
      inherit (lib.types) lines;
      inherit (pkgs.stdenv.hostPlatform) isDarwin;

      peers = filterAttrs (name: _: name != config.dotfiles.machine) keys.machines;

      peerHostBlocks =
        peers
        |> mapAttrsToList (
          name: machine: /* sshconfig */ ''
            Host ${name}
              HostName ${machine.address}
              User ${machine.user}
              Port ${toString (machine.sshPort or 22)}
          ''
        )
        |> concatStringsSep "\n";

      darwinHostBlocks = optionalString isDarwin /* sshconfig */ ''
        Host github.com
          AddKeysToAgent yes
          UseKeychain yes
          IdentityFile ~/.ssh/aj_ssh

        Host bitbucket.org
          AddKeysToAgent yes
          UseKeychain yes
          IdentityFile ~/.ssh/aj_ssh
      '';

      wildcardBlock = /* sshconfig */ ''
        Host *
          ControlMaster auto
          ControlPath ~/.ssh/cm-%C
          ControlPersist 60m
          ServerAliveCountMax 2
          ServerAliveInterval 60
        ${optionalString isDarwin "  IdentityAgent ~/.bitwarden-ssh-agent.sock\n"}'';

      sshConfigText = concatStringsSep "\n" (
        lib.lists.filter (s: s != "") [
          "# Managed by Nix (modules/ssh.mod.nix)"
          peerHostBlocks
          darwinHostBlocks
          config.dotfiles.ssh.extraConfig
          wildcardBlock
        ]
      );
    in
    {
      options.dotfiles.ssh.extraConfig = mkOption {
        type = lines;
        default = "";
        description = "Additional host blocks appended to ~/.ssh/config before Host *.";
      };

      config = {
        files.".ssh/config".text = sshConfigText;
      };
    };

  flake.nixosModules.default = self.nixosModules.ssh;
  flake.nixosModules.ssh =
    { config, lib, ... }:
    let
      inherit (lib.modules) mkIf;

      machine = keys.machines.${config.networking.hostName} or null;
    in
    mkIf (machine != null) {
      users.users.${machine.user}.openssh.authorizedKeys.keys = keys.allAuthorizedKeys;
    };
}
