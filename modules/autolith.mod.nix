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
      packages = singleton inputs.autolith.packages.${system}.autolith;

      # XDG FILES
      xdg.config.files."autolith/emacs/autolith.el".source = "${inputs.autolith}/emacs/autolith.el";
    };
}
