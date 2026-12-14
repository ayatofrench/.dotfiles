{ self, ... }:
{
  flake.homeModules.desktop = self.homeModules.moonlight;
  flake.homeModules.moonlight =
    { lib, pkgs, ... }:
    let
      inherit (lib.lists) optionals singleton;
    in
    {
      # PACKAGES
      packages = optionals pkgs.stdenv.hostPlatform.isLinux <| singleton pkgs.moonlight-qt;
    };
}
