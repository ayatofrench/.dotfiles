{ self, ... }:
{
  flake.homeModules.shell = self.homeModules.tmux;
  flake.homeModules.tmux =
    { lib, pkgs, ... }:
    let
      inherit (builtins) readFile;
      inherit (lib.lists) singleton;
    in
    {
      # PACKAGES
      packages = singleton pkgs.tmux;

      # XDG FILES
      xdg.config.files."tmux/tmux.conf".text = /* tmux */ ''
        set -g default-terminal "tmux-256color"

        ${readFile ../tmux/.tmux.conf}
      '';
    };
}
