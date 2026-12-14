{ self, ... }:
{
  flake.homeModules.shell = self.homeModules.starship;
  flake.homeModules.starship =
    { lib, pkgs, ... }:
    let
      inherit (lib.lists) singleton;
      inherit (lib.meta) getExe;

      tomlFormat = pkgs.formats.toml { };

      starshipInit = pkgs.runCommand "starship.nu" { } /* bash */ ''
        ${getExe pkgs.starship} init nu > "$out"
      '';
    in
    {
      # PACKAGES
      packages = singleton pkgs.starship;

      # XDG FILES
      xdg.config.files."starship.toml" = {
        generator = tomlFormat.generate "starship.toml";
        value = {
          command_timeout = 100;
          scan_timeout = 20;

          cmd_duration.show_notifications = true;

          character.error_symbol = "";
          character.success_symbol = "";
        };
      };

      xdg.config.files."nushell/starship.nu".source = starshipInit;
    };
}
