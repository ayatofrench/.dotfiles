{ inputs, self, ... }:
{
  flake.homeModules.default = self.homeModules.home;
  flake.homeModules.home =
    {
      config,
      lib,
      pkgs,
      ...
    }:
    let
      inherit (lib.meta) getExe;
      inherit (lib.options) mkOption;
      inherit (lib.types) nullOr str;
    in
    {
      options.dotfiles.machine = mkOption {
        type = nullOr str;
        default = null;
        description = "Machine identifier in keys.nix used to derive per-host peer configs and secrets.";
      };

      config = {
        # ENVIRONMENT
        # Force XDG env vars because Hjem only exports them when overridden from defaults.
        environment.sessionVariables = {
          XDG_CACHE_HOME = "${config.directory}/.cache";
          XDG_CONFIG_HOME = "${config.directory}/.config";
          XDG_DATA_HOME = "${config.directory}/.local/share";
          XDG_STATE_HOME = "${config.directory}/.local/state";

          LANG = "en_US.UTF-8";
          LC_CTYPE = "en_US.UTF-8";
          LC_ALL = "en_US.UTF-8";

          EDITOR = "nvim";
          SHELL = getExe self.packages.${pkgs.stdenv.hostPlatform.system}.nushell;
        };
      };
    };

  flake.nixosModules.default = self.nixosModules.home;
  flake.nixosModules.home =
    { config, lib, ... }:
    let
      inherit (lib.lists) singleton;
      inherit (lib.modules) mkDefault;
    in
    {
      imports = singleton inputs.hjem.nixosModules.default;

      hjem.clobberByDefault = false;

      hjem.specialArgs = {
        inherit inputs self;
      };

      hjem.extraModules = singleton {
        dotfiles.machine = mkDefault config.networking.hostName;
      };
    };
}
