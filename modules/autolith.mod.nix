{ inputs, self, ... }:
{
  flake.homeModules.dev-tools = self.homeModules.autolith;
  flake.homeModules.autolith =
    { lib, pkgs, ... }:
    let
      inherit (lib.lists) singleton;
      inherit (pkgs.stdenv.hostPlatform) system;
    in
    {
      # PACKAGES
      packages = singleton inputs.ai-apps.packages.${system}.autolith;
    };
}
