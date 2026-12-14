{
  perSystem =
    { lib, pkgs, ... }:
    let
      inherit (lib.attrsets) optionalAttrs;
    in
    {
      packages = optionalAttrs pkgs.stdenv.hostPlatform.isDarwin {
        hammerspoon-config = pkgs.callPackage (
          {
            fetchFromGitHub,
            runCommand,
          }:
          let
            paperWm = fetchFromGitHub {
              owner = "mogenson";
              repo = "PaperWM.spoon";
              rev = "34787bf38ce429a84f94ae00a73418e32cc1abb8";
              hash = "sha256-hffz5Ae/INkYXRgZVX4FNejCbqC1l1aTigFRDFe8cYM=";
            };
          in
          runCommand "hammerspoon-config" { } /* bash */ ''
            mkdir --parents "$out/share/hammerspoon/Spoons"
            cp "${../hammerspoon/init.lua}" "$out/share/hammerspoon/init.lua"
            cp --recursive "${paperWm}" "$out/share/hammerspoon/Spoons/PaperWM.spoon"
          ''
        ) { };
      };
    };
}
