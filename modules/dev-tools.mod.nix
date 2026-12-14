{ self, ... }:
{
  flake.homeModules.dev-tools =
    { lib, pkgs, ... }:
    let
      inherit (lib.lists) optionals;
    in
    {
      # PACKAGES
      packages = [
        # CLI TOOLS
        pkgs.bat
        pkgs.btop
        pkgs.eza
        pkgs.fd
        pkgs.fzf
        pkgs.htop
        pkgs.hyperfine
        pkgs.pipx
        pkgs.ripgrep
        pkgs.sqlite
        pkgs.tree
        pkgs.watch
        pkgs.yazi

        # LANGUAGES AND LSPS
        pkgs.clang-tools
        pkgs.go
        pkgs.lua-language-server
        pkgs.opam
        pkgs.oxlint
        pkgs.rustup
        pkgs.typst
        pkgs.vscode-langservers-extracted
        pkgs.vtsls
        pkgs.zls

        # FORMATTERS
        pkgs.alejandra
        pkgs.stylua
      ]
      ++ optionals pkgs.stdenv.hostPlatform.isLinux [
        pkgs.distrobox
        pkgs.nodejs
        pkgs.pnpm
        pkgs.tree-sitter
        pkgs.valgrind
      ];
    };
}
