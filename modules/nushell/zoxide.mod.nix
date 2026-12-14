{ self, ... }:
{
  flake.homeModules.shell = self.homeModules.zoxide;
  flake.homeModules.zoxide =
    {
      config,
      lib,
      pkgs,
      ...
    }:
    let
      inherit (lib.lists) singleton;
      inherit (lib.meta) getExe;
      inherit (lib.modules) mkAfter;

      zoxideInit = pkgs.runCommand "zoxide.nu" { } /* bash */ ''
        ${getExe pkgs.zoxide} init nushell --cmd cd > "$out"
      '';
    in
    {
      # PACKAGES
      packages = singleton pkgs.zoxide;

      # XDG FILES
      xdg.config.files."nushell/zoxide.nu".source = zoxideInit;

      xdg.config.files."nushell/config.nu".text = mkAfter /* nu */ ''
        source ${config.xdg.config.directory}/nushell/zoxide.nu
      '';
    };
}
