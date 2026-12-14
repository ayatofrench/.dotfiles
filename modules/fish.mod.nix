{ self, ... }:
{
  flake.homeModules.shell = self.homeModules.fish;
  flake.homeModules.fish =
    {
      config,
      lib,
      pkgs,
      ...
    }:
    let
      inherit (builtins) readFile;
      inherit (lib.lists) singleton;

      fzfFish = pkgs.fishPlugins.fzf-fish.src;
      foreignEnv = pkgs.fishPlugins.foreign-env.src;
    in
    {
      # PACKAGES
      packages = singleton pkgs.fish;

      # XDG FILES
      xdg.config.files."fish/config.fish".text = /* fish */ ''
        # PLUGINS
        set --prepend fish_function_path "${foreignEnv}/functions" "${fzfFish}/functions"
        set --prepend fish_complete_path "${fzfFish}/completions"

        for conf in "${fzfFish}/conf.d"/*.fish
          source "$conf"
        end

        # SESSION ENVIRONMENT
        if test -r "${config.environment.loadEnv}"
          fenv source "${config.environment.loadEnv}"
        end

        # ALIASES
        abbr --add ga "git add"
        abbr --add gc "git commit"
        abbr --add gco "git checkout"
        abbr --add gcp "git cherry-pick"
        abbr --add gdiff "git diff"
        abbr --add gl "git prettylog"
        abbr --add gp "git push"
        abbr --add gs "git status"
        abbr --add gt "git tag"

        # NIX PROFILE
        if test -e /nix/var/nix/profiles/default/etc/profile.d/nix-daemon.fish
          source /nix/var/nix/profiles/default/etc/profile.d/nix-daemon.fish
        end

        if test -e /nix/var/nix/profiles/default/etc/profile.d/nix.fish
          source /nix/var/nix/profiles/default/etc/profile.d/nix.fish
        end

        ${readFile ../fish/config.fish}
      '';
    };
}
