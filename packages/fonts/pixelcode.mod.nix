{
  perSystem =
    { pkgs, ... }:
    {
      packages.pixelcode = pkgs.callPackage (
        {
          fetchzip,
          lib,
          stdenvNoCC,
        }:
        stdenvNoCC.mkDerivation (finalAttrs: {
          pname = "PixelCode";
          version = "1.1.1";

          src = fetchzip {
            url = "https://github.com/qwerasd205/PixelCode/releases/download/v${finalAttrs.version}/Pixel_Code_v${finalAttrs.version}.zip";
            hash = "sha256-4FYCESbYQeolM+8ugEALCS24yjeMMec4tJH1OaLTmAQ=";
            stripRoot = false;
          };

          installPhase = /* bash */ ''
            install --directory $out/share/fonts/opentype
            find "$src" -type f -name '*.otf' -exec install --mode=0644 --target-directory="$out/share/fonts/opentype" {} +
          '';

          meta = {
            homepage = "https://qwerasd205.github.io/PixelCode/examples/specimen.html";
            description = "Pixel font designed for programming";
            license = lib.licenses.ofl;
            platforms = lib.platforms.all;
          };
        })
      ) { };
    };
}
