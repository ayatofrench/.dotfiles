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
    in
    {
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

  flake.nixosModules.default = self.nixosModules.home;
  flake.nixosModules.home =
    { lib, ... }:
    let
      inherit (lib.lists) singleton;
    in
    {
      imports = singleton inputs.hjem.nixosModules.default;

      hjem.clobberByDefault = false;

      hjem.specialArgs = {
        inherit inputs self;
      };
    };
}
