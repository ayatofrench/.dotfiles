{ inputs, ... }:
{
  flake.homeModules.rex-rune =
    { lib, pkgs, ... }:
    let
      inherit (lib.lists) optionals singleton;
      inherit (pkgs.stdenv.hostPlatform) isLinux system;
    in
    {
      # PACKAGES
      packages = optionals isLinux <| singleton inputs.rex-rune.packages.${system}.default;
    };
}
