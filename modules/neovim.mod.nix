{ self, ... }:
{
  flake.homeModules.dev-tools = self.homeModules.neovim;
  flake.homeModules.neovim =
    { lib, pkgs, ... }:
    let
      inherit (lib.lists) singleton;
    in
    {
      # PACKAGES
      packages = singleton pkgs.neovim;
    };
}
