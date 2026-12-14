{ self, ... }:
{
  flake.homeModules.hammerspoon =
    { lib, pkgs, ... }:
    let
      inherit (lib.lists) optionals;
      inherit (lib.modules) mkIf;
      inherit (pkgs.stdenv.hostPlatform) isDarwin system;

      hammerspoonConfig = self.packages.${system}.hammerspoon-config;
    in
    {
      # PACKAGES
      packages = optionals isDarwin [
        self.packages.${system}.fast-workspace-switch
        hammerspoonConfig
      ];

      # XDG FILES
      xdg.config.files."hammerspoon" = mkIf isDarwin {
        type = "directory";
      };

      xdg.config.files."hammerspoon/Spoons" = mkIf isDarwin {
        type = "directory";
      };

      xdg.config.files."hammerspoon/init.lua" = mkIf isDarwin {
        source = "${hammerspoonConfig}/share/hammerspoon/init.lua";
      };

      xdg.config.files."hammerspoon/Spoons/PaperWM.spoon" = mkIf isDarwin {
        source = "${hammerspoonConfig}/share/hammerspoon/Spoons/PaperWM.spoon";
      };
    };
}
