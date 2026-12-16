{
  flake.homeModules.helix =
    { lib, pkgs, ... }:
    let
      inherit (lib.attrsets)
        mapAttrsToList
        optionalAttrs
        unionOfDisjoint
        ;
      inherit (lib.lists) singleton;
    in
    {
      # PACKAGES
      packages = [
        pkgs.helix

        # LUA
        pkgs.lua-language-server

        # MARKDOWN
        pkgs.markdown-oxide

        # NIX
        pkgs.nil
        pkgs.nixfmt

        # ODIN
        pkgs.ols

        # PYTHON
        pkgs.ruff
        pkgs.ty

        # RUST
        pkgs.lldb
        pkgs.rust-analyzer
      ];

      # XDG FILES
      xdg.config.files."helix/config.toml".generator = pkgs.writers.writeTOML "helix-config.toml";
      xdg.config.files."helix/config.toml".value = {
        theme = "gruvbox_dark_hard";

        editor.shell = singleton "${
          pkgs.writers.writeNu "need-shelling-for-SHELL-nonrespecters" /* nu */ ''
            def main [...arguments] {
              exec $env.SHELL -c ($arguments | str join " ")
            }
          ''
        }";

        editor.auto-completion = false;

        editor.bufferline = "multiple";
        editor.color-modes = true;

        editor.insert-final-newline = true;
        editor.trim-final-newlines = true;
        editor.trim-trailing-whitespace = true;

        editor.jump-label-alphabet = "fdsrevcxwaqz";

        editor.file-picker = {
          hidden = false;
        };

        editor.end-of-line-diagnostics = "hint";
        editor.inline-diagnostics = {
          cursor-line = "disable";
          other-lines = "disable";
        };

        editor.cursorline = true;
        editor.cursor-shape = {
          insert = "bar";
          normal = "block";
          select = "underline";
        };

        editor.indent-guides = {
          character = "▏";
          render = true;
        };

        editor.whitespace = {
          characters.tab = "→";
          render.tab = "all";
        };

        keys.normal.D = "extend_to_line_end";
        keys.select.D = "extend_to_line_end";

        keys.insert.A-r = "reverse_selection_contents";
        keys.normal.A-r = "reverse_selection_contents";
        keys.select.A-r = "reverse_selection_contents";

        keys.normal.A-w = "move_next_sub_word_start";
        keys.normal.A-b = "move_prev_sub_word_start";
        keys.normal.A-e = "move_next_sub_word_end";

        keys.select.A-w = "extend_next_sub_word_start";
        keys.select.A-b = "extend_prev_sub_word_start";
        keys.select.A-e = "extend_next_sub_word_end";
      };

      xdg.config.files."helix/languages.toml".generator =
        value:
        value
        // optionalAttrs (value ? language) {
          language = value.language |> mapAttrsToList (name: unionOfDisjoint { inherit name; });
        }
        |> pkgs.writers.writeTOML "helix-languages.toml";
      xdg.config.files."helix/languages.toml".value = {
        language-server.rust-analyzer = {
          config = {
            cargo.features = "all";
            check.command = "clippy";
            completion.callable.snippets = "add_parentheses";
            diagnostics.disabled = [
              "inactive-code"
              "unlinked-file"
            ];
          };
        };

        language.lua = {
          language-servers = singleton "lua-language-server";
        };

        language.markdown = {
          language-servers = singleton "markdown-oxide";
        };

        language.nix = {
          auto-format = true;
          formatter.command = "nixfmt";
          language-servers = singleton "nil";
        };

        language.odin = {
          auto-format = true;
          language-servers = singleton "ols";
        };

        language.python = {
          auto-format = true;
          language-servers = [
            "ty"
            "ruff"
          ];
        };

        language.rust.auto-format = true;
      };
    };
}
