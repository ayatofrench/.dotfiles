{ inputs, self, ... }:
{
  flake.homeModules.desktop = self.homeModules.orfeus;
  flake.homeModules.orfeus =
    { pkgs, ... }:
    let
      inherit (pkgs.stdenv.hostPlatform) system;

      orfeusPackages = inputs.orfeus.packages.${system};
    in
    {
      # PACKAGES
      packages = [
        orfeusPackages.orfeus
        self.packages.${system}.orfeus-gui
      ];
    };
}
