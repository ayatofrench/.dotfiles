{ self, ... }:
{
  flake.homeModules.dev-tools = self.homeModules.neovim;
  flake.homeModules.neovim =
    { lib, pkgs, ... }:
    let
      inherit (builtins) path;
      inherit (lib.lists) singleton;

      nvimConfig = path {
        name = "nvim-config";
        path = ../nvim;
      };

      treesitter = pkgs.vimPlugins.nvim-treesitter.withPlugins (
        p: [
          p.astro
          p.bash
          p.c
          p.comment
          p.css
          p.gitcommit
          p.html
          p.javascript
          p.json
          p.lua
          p.markdown
          p.markdown_inline
          p.nix
          p.nu
          p.odin
          p.python
          p.query
          p.regex
          p.rust
          p.toml
          p.tsx
          p.typescript
          p.vim
          p.vimdoc
          p.yaml
          p.zig
        ]
      );

      neovim = pkgs.wrapNeovimUnstable pkgs.neovim-unwrapped {
        plugins = singleton treesitter;
        wrapRc = false;
      };
    in
    {
      # PACKAGES
      # Keep project LSPs/formatters project-local (direnv / devShells);
      # only bundle baseline tools for Nix & Lua dotfiles editing.
      packages = [
        neovim
        pkgs.lua-language-server
        pkgs.nil
        pkgs.nixfmt
        pkgs.stylua
      ];

      # XDG FILES
      # Link subpaths individually so ~/.config/nvim remains writable for
      # Neovim 0.13's built-in `vim.pack` lockfile (nvim-pack-lock.json).
      xdg.config.files."nvim/init.lua".source = "${nvimConfig}/init.lua";
      xdg.config.files."nvim/lua".source = "${nvimConfig}/lua";
      xdg.config.files."nvim/lsp".source = "${nvimConfig}/lsp";
    };
}
