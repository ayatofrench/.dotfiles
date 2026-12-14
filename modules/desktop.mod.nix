{ self, ... }:
{
  flake.homeModules.desktop =
    { lib, pkgs, ... }:
    let
      inherit (lib.lists) optionals singleton;
    in
    {
      # PACKAGES
      packages = optionals pkgs.stdenv.hostPlatform.isLinux [
        pkgs.asciinema
        pkgs.asciinema-agg
        pkgs.brave
        pkgs.discord
        pkgs.kooha
        pkgs.pear-desktop
        pkgs.syncthing
        pkgs.telegram-desktop
        pkgs.zathura
      ];

      nixpkgs.allowedUnfreePackages = optionals pkgs.stdenv.hostPlatform.isLinux <| singleton "discord";
    };
}
