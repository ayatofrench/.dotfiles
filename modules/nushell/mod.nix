{ self, ... }:
{
  flake.nixosModules.shell = self.nixosModules.nushell;
  flake.nixosModules.nushell =
    { lib, pkgs, ... }:
    let
      inherit (lib.lists) singleton;
      nuPkg = self.packages.${pkgs.stdenv.hostPlatform.system}.nushell;
    in
    {
      environment.shells = singleton nuPkg;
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
      inherit (lib.modules) mkAfter mkBefore mkIf;
      inherit (lib.strings) concatLines concatStringsSep optionalString;

      fishExe = getExe pkgs.fish;
      nuPkg = self.packages.${pkgs.stdenv.hostPlatform.system}.nushell;
      nuExe = getExe nuPkg;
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
      packages = singleton nuPkg;

      # ZSH -> NUSHELL HANDOFF (DARWIN)
      dotfiles.zsh.extraInit = mkIf isDarwin (
        mkAfter /* zsh */ ''
          if [[ -o login && -o interactive && -t 0 && -z "$TERN_ENV_CAPTURE" && -z "$ZSH_EXECUTION_STRING" && -z "$STAY_IN_ZSH" ]]; then
            if [[ "''${ZDOTDIR:-}" == *"/stencil-term/shell-integration/"* ]]; then
              if [[ -n "''${KITTY_ORIG_ZDOTDIR+x}" ]]; then
                export ZDOTDIR="$KITTY_ORIG_ZDOTDIR"
              else
                unset ZDOTDIR
              fi
              unset KITTY_ORIG_ZDOTDIR
            fi

            _tern_nu_dir="$HOME/Library/Caches/stencil-term/shell-integration/nu"
            if [[ "$TERM_PROGRAM" == "tern" && -r "$_tern_nu_dir/tern-integration.nu" ]]; then
              _tern_nu_init="source '$_tern_nu_dir/tern-integration.nu'"
              [[ -r "$_tern_nu_dir/ssh.nu" ]] && _tern_nu_init="$_tern_nu_init; source '$_tern_nu_dir/ssh.nu'"
              [[ -n "$TERN_ACP" && -r "$_tern_nu_dir/acp.nu" ]] && _tern_nu_init="$_tern_nu_init; source '$_tern_nu_dir/acp.nu'"
              SHELL="${nuExe}" KITTY_SHELL_INTEGRATION="''${KITTY_SHELL_INTEGRATION:-enabled}" \
                exec "${nuExe}" --login -e "$_tern_nu_init"
            else
              SHELL="${nuExe}" exec "${nuExe}" --login
            fi
          fi
        ''
      );

      # XDG FILES
      xdg.config.files."nushell/env.nu".text = /* nu */ ''
        ${sessionVarsNu}
        ${readFile ../../nushell/environment.nu}
      '';

      xdg.config.files."nushell/config.nu".text = mkBefore /* nu */ ''
        $env.config.auto_pairs.enable = true
        $env.config.max_last_result_size = 10mb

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
              | from tsv --flexible
            }
          }
        }

        source ${config.xdg.config.directory}/nushell/tmux-sessionizer.nu
        source ${config.xdg.config.directory}/nushell/rex-sessionizer.nu
        ${optionalString isDarwin "source ${config.xdg.config.directory}/nushell/mise.nu"}
        source ${config.xdg.config.directory}/nushell/opam.nu
      '';

      xdg.config.files."nushell/tmux-sessionizer.nu".text = readFile ../../nushell/tmux-sessionizer.nu;
      xdg.config.files."nushell/rex-sessionizer.nu".text =
        readFile ../../nushell/rex-sessionizer.nu
        |> replaceStrings (singleton "/Users/ayato.french/.nix-profile/bin/nu") (singleton nuExe);
      xdg.config.files."nushell/mise.nu" = mkIf isDarwin {
        text = readFile ../../nushell/mise.nu;
      };
      xdg.config.files."nushell/opam.nu".text = readFile ../../nushell/opam.nu;
    };
}
