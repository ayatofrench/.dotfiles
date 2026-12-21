{ self, ... }:
{
  flake.homeModules.desktop = self.homeModules.firefox;
  flake.homeModules.firefox =
    { lib, pkgs, ... }:
    let
      inherit (lib.lists) optionals singleton;
    in
    {
      # PACKAGES
      packages = optionals pkgs.stdenv.hostPlatform.isLinux <| singleton pkgs.firefox;
    };
}
