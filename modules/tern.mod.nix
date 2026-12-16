{ self, ... }:
{
  flake.homeModules.desktop = self.homeModules.tern;
  flake.homeModules.tern =
    { lib, pkgs, ... }:
    let
      inherit (lib.lists) optionals singleton;
      inherit (pkgs.stdenv.hostPlatform) system;
    in
    {
      # PACKAGES
      packages = optionals (system == "x86_64-linux") <| singleton self.packages.${system}.tern;
    };
}
