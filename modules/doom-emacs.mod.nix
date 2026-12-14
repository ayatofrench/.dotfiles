{ self, ... }:
{
  flake.homeModules.doom-emacs =
    {
      config,
      lib,
      pkgs,
      ...
    }:
    let
      inherit (lib.modules) mkAfter;
      inherit (pkgs.stdenv.hostPlatform) isLinux;

      emacsPackage = if isLinux then pkgs.emacs-pgtk else pkgs.emacs;
    in
    {
      # ENVIRONMENT
      environment.sessionVariables = {
        DOOMDIR = "${config.xdg.config.directory}/doom";
        EMACSDIR = "${config.xdg.config.directory}/emacs";
      };

      # PACKAGES
      packages = [
        emacsPackage
        pkgs.fd
        pkgs.git
        pkgs.ripgrep
      ];

      # XDG FILES
      xdg.config.files."nushell/env.nu".text = mkAfter /* nu */ ''
        let doom_bin = ($env.EMACSDIR? | default ($env.HOME | path join '.config' 'emacs') | path join 'bin')
        if ($doom_bin | path exists) {
          $env.PATH = ($env.PATH | prepend $doom_bin)
        }
      '';
    };
}
