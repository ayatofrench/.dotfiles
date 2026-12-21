{
  inputs,
  lib,
  self,
  ...
}:
let
  inherit (lib.lists) singleton;

  pkgs = import inputs.nixpkgs {
    system = "x86_64-linux";
    config.allowUnfree = true;
  };
in
{
  flake.nixosConfigurations."aj" = lib.sekka.mkHost {
    inherit inputs;

    configuration = ./configuration.nix;

    modules = [
      self.nixosModules.default
      self.nixosModules.fonts
      self.nixosModules.nushell
      self.nixosModules.helium
      self.nixosModules.firefox
      self.nixosModules.moonlight
      self.nixosModules.orfeus
      self.nixosModules.steam
      self.nixosModules.fanctl
      self.nixosModules.ai
      self.nixosModules.direnv
      self.nixosModules.version-control
      self.nixosModules.neovim
      self.nixosModules.helix
      self.nixosModules.doom-emacs
      self.nixosModules.rex
      self.nixosModules.monstar
      self.nixosModules.rex-rune
      self.nixosModules.communications
      self.nixosModules.tern
      {
        calamares.fish.enable = false;

        programs.nh.flake = "/home/aj/.dotfiles";
        programs.yukimi.configuration = "/home/aj/.dotfiles";

        hjem.users.aj = {
          enable = true;
        };

        services.fanctl.enableNct6687d = true;

        # Desktop power stability: disable laptop-style sleep on Wi-Fi, USB, audio, and PCIe.
        networking.networkmanager.wifi.powersave = false;

        boot.kernelParams = [
          "pcie_aspm.policy=performance"
          "usbcore.autosuspend=-1"
        ];

        boot.extraModprobeConfig = ''
          options iwlwifi power_save=0
          options iwlmvm power_scheme=1
          options snd_hda_intel power_save=0 power_save_controller=N
        '';
      }
    ];
  };

  # Standalone Hjem configuration for `aj` on x86_64-linux (for bootstrapping
  # any Linux machine before wiring a full NixOS host).
  flake.hjemConfigurations."aj" = lib.hjem.mkStandaloneConfiguration {
    inherit (inputs) hjem;
    inherit pkgs;

    user = "aj";
    directory = "/home/aj";

    specialArgs = {
      inherit inputs self;
    };

    modules = [
      self.homeModules.workstation
      {
        dotfiles.machine = "aj";
      }
    ];
  };
}
