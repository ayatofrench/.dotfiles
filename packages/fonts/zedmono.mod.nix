{
  perSystem =
    { pkgs, ... }:
    {
      packages.zedmono = pkgs.callPackage (
        {
          fetchzip,
          lib,
          stdenvNoCC,
        }:
        stdenvNoCC.mkDerivation (finalAttrs: {
          pname = "ZedMono";
          version = "1.2.0";

          src = fetchzip {
            url = "https://github.com/zed-industries/zed-fonts/releases/download/${finalAttrs.version}/zed-mono-${finalAttrs.version}.zip";
            hash = "sha256-k9N9kWK2JvdDlGWgIKbRTcRLMyDfYdf3d3QTlA1iIEQ=";
            stripRoot = false;
          };

          installPhase = /* bash */ ''
            install --directory $out/share/fonts/truetype
            find "$src" -type f -name '*.ttf' -exec install --mode=0644 --target-directory="$out/share/fonts/truetype" {} +
          '';

          meta = {
            homepage = "https://zed.dev/";
            description = "Custom build of Iosevka built for Zed";
            license = lib.licenses.ofl;
            platforms = lib.platforms.all;
          };
        })
      ) { };
    };
}
