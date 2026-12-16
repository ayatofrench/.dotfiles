{ self, ... }:
{
  flake.homeModules.desktop = self.homeModules.communications;
  flake.homeModules.communications = self.homeModules.vesktop;

  flake.homeModules.vesktop =
    { lib, pkgs, ... }:
    let
      inherit (lib.lists) optionals singleton;
    in
    {
      # PACKAGES
      packages = optionals pkgs.stdenv.hostPlatform.isLinux <| singleton pkgs.vesktop;
    };
}
