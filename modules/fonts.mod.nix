{ self, ... }:
{
  flake.homeModules.fonts =
    { pkgs, ... }:
    let
      inherit (pkgs.stdenv.hostPlatform) system;
    in
    {
      # PACKAGES
      packages = [
        pkgs.nerd-fonts.jetbrains-mono
        pkgs.nerd-fonts.iosevka
        pkgs.nerd-fonts.iosevka-term
        self.packages.${system}.pixelcode
      ];
    };

  flake.nixosModules.fonts =
    { pkgs, ... }:
    let
      inherit (pkgs.stdenv.hostPlatform) system;
    in
    {
      fonts.fontconfig.enable = true;

      fonts.packages = [
        pkgs.nerd-fonts.jetbrains-mono
        pkgs.nerd-fonts.iosevka
        pkgs.nerd-fonts.iosevka-term
        self.packages.${system}.pixelcode
      ];
    };
}
