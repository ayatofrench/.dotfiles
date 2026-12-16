{ inputs, ... }:
{
  flake.homeModules.monstar =
    { lib, pkgs, ... }:
    let
      inherit (lib.lists) optionals;
      inherit (pkgs.stdenv.hostPlatform) isLinux system;

      monstarPackage = inputs.monstar.packages.${system}.default;
    in
    {
      # PACKAGES
      packages = optionals isLinux [
        monstarPackage
        monstarPackage.terminfo
      ];
    };
}
