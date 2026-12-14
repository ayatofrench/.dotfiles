{ self, ... }:
{
  flake.homeModules.desktop = self.homeModules.ghostty;
  flake.homeModules.ghostty =
    { lib, pkgs, ... }:
    let
      inherit (lib.generators) mkKeyValueDefault toKeyValue;
      inherit (lib.lists) optionals singleton;
    in
    {
      # PACKAGES
      packages = optionals pkgs.stdenv.hostPlatform.isLinux <| singleton pkgs.ghostty;

      # XDG FILES
      xdg.config.files."ghostty/config" = {
        generator = toKeyValue {
          mkKeyValue = mkKeyValueDefault { } " = ";
          listsAsDuplicateKeys = true;
        };
        value = {
          command = "bash -l -c nu";
          theme = "Gruvbox Dark Hard";
          cursor-style = "block";
          font-size = 16;
          font-family = "TX-02";
          adjust-underline-thickness = "-50%";
          gtk-titlebar = false;
          window-padding-balance = true;
          window-padding-x = 1;
          confirm-close-surface = false;
          copy-on-select = "clipboard";
          auto-update-channel = "tip";
        };
      };
    };
}
