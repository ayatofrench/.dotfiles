{ self, ... }:
{
  flake.nixosModules.gaming = self.nixosModules.steam;
  flake.nixosModules.steam =
    { lib, pkgs, ... }:
    let
      inherit (lib.lists) singleton;
    in
    {
      nixpkgs.allowedUnfreePackages = [
        "steam"
        "steam-original"
        "steam-run"
        "steam-unwrapped"
      ];

      programs.steam = {
        enable = true;

        protontricks.enable = true;

        extraCompatPackages = singleton pkgs.proton-ge-bin;
      };
    };
}
