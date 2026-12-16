{ inputs, self, ... }:
{
  flake.homeModules.dev-tools = self.homeModules.herdr;
  flake.homeModules.herdr =
    { lib, pkgs, ... }:
    let
      inherit (lib.lists) singleton;
    in
    {
      # PACKAGES
      packages = singleton inputs.herdr.packages.${pkgs.stdenv.hostPlatform.system}.default;

      # XDG FILES
      xdg.config.files."herdr/config.toml".text = builtins.readFile ../herdr/config.toml;
    };
}
