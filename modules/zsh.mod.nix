{ self, ... }:
{
  flake.homeModules.shell = self.homeModules.zsh;
  flake.homeModules.zsh =
    {
      config,
      lib,
      pkgs,
      ...
    }:
    let
      inherit (builtins) readFile;
      inherit (lib.lists) singleton;
      inherit (lib.meta) getExe;
      inherit (lib.options) mkOption;
      inherit (lib.types) lines;

      ezaExe = getExe pkgs.eza;
    in
    {
      options.dotfiles.zsh.extraInit = mkOption {
        type = lines;
        default = "";
        description = "Host-specific extra shell initialization appended to ~/.zshrc.";
      };

      config = {
        # ENVIRONMENT
        environment.sessionVariables = {
          ZSH_AUTOSUGGEST_HIGHLIGHT_STYLE = "underline";
        };

        # PACKAGES
        packages = singleton pkgs.zsh;

        # FILES
        files.".zshrc".text = /* zsh */ ''
          source "${config.environment.loadEnv}"

          if [ -r "${pkgs.zsh-autosuggestions}/share/zsh-autosuggestions/zsh-autosuggestions.zsh" ]; then
            source "${pkgs.zsh-autosuggestions}/share/zsh-autosuggestions/zsh-autosuggestions.zsh"
          fi

          if [ -r "${pkgs.zsh-history-substring-search}/share/zsh-history-substring-search/zsh-history-substring-search.zsh" ]; then
            source "${pkgs.zsh-history-substring-search}/share/zsh-history-substring-search/zsh-history-substring-search.zsh"
          fi

          alias ls='echo; ${ezaExe}'

          ${readFile ../.zshrc}

          ${config.dotfiles.zsh.extraInit}
        '';
      };
    };
}
