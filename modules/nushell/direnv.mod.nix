{ self, ... }:
{
  flake.homeModules.shell = self.homeModules.direnv;
  flake.homeModules.direnv =
    { lib, pkgs, ... }:
    let
      inherit (lib.lists) optionals;
      inherit (lib.meta) getExe;
      inherit (lib.modules) mkAfter mkIf;

      direnvExe = getExe pkgs.direnv;
    in
    {
      # PACKAGES
      packages = optionals pkgs.stdenv.hostPlatform.isLinux [
        pkgs.direnv
        pkgs.nix-direnv
      ];

      # XDG FILES
      xdg.config.files."direnv/lib/nix-direnv.sh" = mkIf pkgs.stdenv.hostPlatform.isLinux {
        source = "${pkgs.nix-direnv}/share/nix-direnv/direnvrc";
      };

      xdg.config.files."nushell/config.nu".text = mkAfter (
        if pkgs.stdenv.hostPlatform.isLinux then
          /* nu */ ''
            $env.config.hooks.pre_prompt = ($env.config.hooks.pre_prompt? | default []) | append {||
              ^${direnvExe} export json | from json | default {} | load-env
              if 'ENV_CONVERSIONS' in $env and 'PATH' in $env.ENV_CONVERSIONS {
                $env.PATH = do $env.ENV_CONVERSIONS.PATH.from_string $env.PATH
              }
            }
          ''
        else
          /* nu */ ''
            $env.config.hooks.pre_prompt = ($env.config.hooks.pre_prompt? | default []) | append {||
              if (which direnv | is-empty) {
                return
              }

              direnv export json | from json | default {} | load-env
              if 'ENV_CONVERSIONS' in $env and 'PATH' in $env.ENV_CONVERSIONS {
                $env.PATH = do $env.ENV_CONVERSIONS.PATH.from_string $env.PATH
              }
            }
          ''
      );
    };
}
