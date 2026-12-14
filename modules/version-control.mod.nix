{ self, ... }:
{
  flake.homeModules.dev-tools = self.homeModules.version-control;
  flake.homeModules.version-control =
    { pkgs, ... }:
    {
      # PACKAGES
      packages = [
        pkgs.gh
        pkgs.git
        pkgs.jjui
        pkgs.jujutsu
      ];
    };
}
