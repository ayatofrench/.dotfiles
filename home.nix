{
  config,
  pkgs,
  lib,
  outputs,
  inputs,
  ...
}: let
  inherit (lib) getExe readFile;
  inherit (pkgs.stdenv.hostPlatform) isDarwin isLinux system;
in {
  nixpkgs.overlays = [
    outputs.overlays.additions
  ];

  nixpkgs.config.allowUnfree = true;

  home.stateVersion = "23.05"; # Please read the comment before changing.

  home.packages = with pkgs;
    [
      # Tools
      bat
      btop
      eza
      fd
      fzf
      gh
      htop
      jujutsu
      pipx
      ripgrep
      sqlite
      tree
      watch
      yazi
      zoxide
      fish
      hyperfine
      oxlint
      lua-language-server
      vtsls
      rustup
      typst
      zls
      clang-tools
      jjui
      vscode-langservers-extracted
      opam

      # UPSTREAM FLAKES
      inputs.autolith.packages.${system}.autolith
      inputs.herdr.packages.${system}.default

      # Formatters
      alejandra
      stylua

      # Fonts
      pkgs.nerd-fonts.jetbrains-mono
      pkgs.nerd-fonts.iosevka
      pkgs.nerd-fonts.iosevka-term
      pixelcode
    ]
    ++ (lib.optionals isDarwin [
      cachix
    ])
    ++ (lib.optionals isLinux [
      # Global dev tools
      asdf-vm
      distrobox
      nodejs_20
      nodejs_20.pkgs.pnpm
      tree-sitter
      valgrind
      xfce.xfce4-terminal

      # Apps
      asciinema
      asciinema-agg
      brave
      discord
      flameshot
      kooha
      telegram-desktop
      youtube-music
      zathura
      syncthing
      # mullvad
      # mullvad-vpn

      # Desktop setup
      bspwm
      sxhkd
      picom
      rofi
      dmenu
      feh
      polybar
    ]);

  programs = {
    home-manager.enable = true;

    direnv = {
      enable = isLinux;
      enableBashIntegration = true; # see note on other shells below
      nix-direnv.enable = true;
    };

    go.enable = true;

    tmux = {
      enable = true;
      terminal = "tmux-256color";
      extraConfig = ''
        ${builtins.readFile ./tmux/.tmux.conf}
      '';
    };

    zsh = {
      enable = true;
      autosuggestion.enable = true;
      plugins = [
        {
          name = "zsh-history-substring-search";
          file = "zsh-history-substring-search.zsh";
          src = pkgs.fetchFromGitHub {
            owner = "zsh-users";
            repo = "zsh-history-substring-search";
            rev = "v1.0.2";
            sha256 = "0y8va5kc2ram38hbk2cibkk64ffrabfv1sh4xm7pjspsba9n5p1y";
          };
        }
      ];
      sessionVariables = {ZSH_AUTOSUGGEST_HIGHLIGHT_STYLE = "underline";};
      initContent = ''
        alias ls='echo; ${pkgs.eza}/bin/eza'
        ${builtins.readFile ./.zshrc}
      '';
    };

    fish = {
      enable = true;
      interactiveShellInit = lib.strings.concatStrings (lib.strings.intersperse "\n" [
        (builtins.readFile ./fish/config.fish)
        "
            if test -e /nix/var/nix/profiles/default/etc/profile.d/nix-daemon.fish
              source /nix/var/nix/profiles/default/etc/profile.d/nix-daemon.fish
            end

            if test -e /nix/var/nix/profiles/default/etc/profile.d/nix.fish
              source /nix/var/nix/profiles/default/etc/profile.d/nix.fish
            end
          "
      ]);

      shellAliases =
        {
          ga = "git add";
          gc = "git commit";
          gco = "git checkout";
          gcp = "git cherry-pick";
          gdiff = "git diff";
          gl = "git prettylog";
          gp = "git push";
          gs = "git status";
          gt = "git tag";
        }
        // (
          if isLinux
          then {
            # Two decades of using a Mac has made this such a strong memory
            # that I'm just going to keep it consistent.
            # pbcopy = "xclip";
            # pbpaste = "xclip -o";
          }
          else {}
        );

      plugins =
        map (n: {
          name = n;
          src = pkgs.fishPlugins.${n}.src;
        }) [
          "fzf-fish"
        ]
        ++ [
          {
            name = "foreign-env";
            src = pkgs.fetchFromGitHub {
              owner = "oh-my-fish";
              repo = "plugin-foreign-env";
              rev = "dddd9213272a0ab848d474d0cbde12ad034e65bc";
              sha256 = "00xqlyl3lffc5l0viin1nyp819wf81fncqyz87jx8ljjdhilmgbs";
            };
          }
        ];
    };

    starship = {
      enable = true;
      # No because we are doing it at build time instead of the way
      # this retarded module does it. Why the hell do you generate
      # the config every time the shell is launched?
      enableNushellIntegration = false;

      settings = {
        # vcs.disabled = false;

        command_timeout = 100;
        scan_timeout = 20;

        cmd_duration.show_notifications = true;

        # package.disabled = config.isServer;

        character.error_symbol = "";
        character.success_symbol = "";
      };
    };

    nushell = {
      enable = true;
      configFile.text = readFile ./nushell/config.nu;
      envFile.text = readFile ./nushell/environment.nu;
    };
  };

  home.file = {
    ".xinitrc" = {
      executable = true;
      source = ./bspwm/xinitrc;
    };
  };

  fonts.fontconfig.enable = true;

  xdg.configFile = {
    "herdr/config.toml".source = ./herdr/config.toml;
    "ghostty/config".text = builtins.readFile ./ghostty.linux;
    "tmux/tmux.conf".text = builtins.readFile ./tmux/.tmux.conf;
    "bspwm/bspwmrc" = {
      executable = true;
      source = ./bspwm/bspwmrc;
    };
    "sxhkd/sxhkdrc" = {
      executable = true;
      source = ./bspwm/sxhkdrc;
    };
    "polybar/config.ini" = {
      source = ./polybar/config.ini;
    };
    "polybar/launch.sh" = {
      executable = true;
      source = ./polybar/launch.sh;
    };
    "nushell/zoxide.nu".source = pkgs.runCommand "zoxide.nu" {} ''
      ${getExe pkgs.zoxide} init nushell --cmd cd > $out
    '';
    "nushell/starship.nu".source = pkgs.runCommand "starship.nu" {} ''
      ${getExe pkgs.starship} init nu > $out
    '';
    "nushell/tmux-sessionizer.nu".text = builtins.readFile ./nushell/tmux-sessionizer.nu;
    "nushell/rex-sessionizer.nu".text = builtins.readFile ./nushell/rex-sessionizer.nu;
    "nushell/mise.nu".text = builtins.readFile ./nushell/mise.nu;
    "nushell/opam.nu".text = readFile ./nushell/opam.nu;
  };

  home.sessionVariables = {
    LANG = "en_US.UTF-8";
    LC_CTYPE = "en_US.UTF-8";
    LC_ALL = "en_US.UTF-8";
    EDITOR = "nvim";
    TERM = "ghostty";
    SHELL = "${pkgs.nushell}/bin/nu";
  };

  home.language.base = "en_US.UTF-8";
}
