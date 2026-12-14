{ inputs, self, ... }:
{
  flake.homeModules.desktop = self.homeModules.helium;
  flake.homeModules.helium =
    { lib, pkgs, ... }:
    let
      inherit (lib.lists) singleton;
      inherit (pkgs.stdenv.hostPlatform) system;
    in
    {
      # PACKAGES
      packages = singleton inputs.helium.packages.${system}.default;
    };
}
