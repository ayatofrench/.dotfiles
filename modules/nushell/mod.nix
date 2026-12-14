{ self, ... }:
{
  flake.nixosModules.shell = self.nixosModules.nushell;
  flake.nixosModules.nushell =
    { lib, pkgs, ... }:
    let
      inherit (lib.lists) singleton;
    in
    {
      environment.shells = singleton pkgs.nushell;
    };

  flake.homeModules.shell = self.homeModules.nushell;
  flake.homeModules.nushell =
    {
      config,
      lib,
      pkgs,
      ...
    }:
    let
      inherit (builtins)
        isList
        readFile
        replaceStrings
        toJSON
        ;
      inherit (lib.attrsets) filterAttrs mapAttrsToList;
      inherit (lib.lists) singleton;
      inherit (lib.meta) getExe;
      inherit (lib.modules) mkBefore mkIf;
      inherit (lib.strings) concatLines concatStringsSep optionalString;

      fishExe = getExe pkgs.fish;
      nuExe = getExe pkgs.nushell;
      inherit (pkgs.stdenv.hostPlatform) isDarwin;

      sessionVarsNu =
        config.environment.sessionVariables
        |> filterAttrs (name: value: name != "PATH" && value != null)
        |> mapAttrsToList (
          name: value:
          let
            rendered = if isList value then concatStringsSep ":" (map (v: "${v}") value) else "${value}";
          in
          "$env.${name} = ${toJSON rendered}"
        )
        |> concatLines;
    in
    {
      # PACKAGES
      packages = singleton pkgs.nushell;

      # XDG FILES
      xdg.config.files."nushell/env.nu".text = /* nu */ ''
        ${sessionVarsNu}
        ${readFile ../../nushell/environment.nu}
      '';

      xdg.config.files."nushell/config.nu".text = mkBefore /* nu */ ''
        $env.config.completions = {
          algorithm: prefix
          case_sensitive: false
          partial: true
          quick: true
          external: {
            enable: true
            max_results: 100
            completer: {|tokens: list<string>|
              let expanded = scope aliases | where name == $tokens.0 | get --optional expansion.0

              mut expanded_tokens = if $expanded != null and $tokens.0 != "cd" {
                $expanded | split row " " | append ($tokens | skip 1)
              } else {
                $tokens
              }

              $expanded_tokens.0 = ($expanded_tokens.0 | str trim --left --char "^")

              ^${fishExe} --command $"complete '--do-complete=($expanded_tokens | str join ' ')'"
              | $"value(char tab)description(char newline)" + $in
              | from tsv --flexible --no-infer
            }
          }
        }

        source ${config.xdg.config.directory}/nushell/tmux-sessionizer.nu
        source ${config.xdg.config.directory}/nushell/rex-sessionizer.nu
        ${optionalString isDarwin "source ${config.xdg.config.directory}/nushell/mise.nu"}
        source ${config.xdg.config.directory}/nushell/opam.nu
      '';

      xdg.config.files."nushell/tmux-sessionizer.nu".source = ../../nushell/tmux-sessionizer.nu;
      xdg.config.files."nushell/rex-sessionizer.nu".text =
        readFile ../../nushell/rex-sessionizer.nu
        |> replaceStrings (singleton "/Users/ayato.french/.nix-profile/bin/nu") (singleton nuExe);
      xdg.config.files."nushell/mise.nu" = mkIf isDarwin {
        source = ../../nushell/mise.nu;
      };
      xdg.config.files."nushell/opam.nu".source = ../../nushell/opam.nu;
    };
}
