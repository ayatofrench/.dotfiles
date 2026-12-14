{
  perSystem =
    { pkgs, ... }:
    {
      packages.commitmono = pkgs.callPackage (
        {
          fetchzip,
          lib,
          stdenvNoCC,
        }:
        stdenvNoCC.mkDerivation (finalAttrs: {
          pname = "CommitMono";
          version = "1.143";

          src = fetchzip {
            url = "https://github.com/eigilnikolajsen/commit-mono/releases/download/v${finalAttrs.version}/CommitMono-${finalAttrs.version}.zip";
            hash = "sha256-JTyPgWfbWq+lXQU/rgnyvPG6+V3f+FB5QUkd+I1oFKE=";
            stripRoot = false;
          };

          installPhase = /* bash */ ''
            install --directory $out/share/fonts/opentype
            find "$src" -type f -name '*.otf' -exec install --mode=0644 --target-directory="$out/share/fonts/opentype" {} +
          '';

          meta = {
            homepage = "https://commitmono.com/";
            description = "Anonymous and neutral programming typeface";
            license = lib.licenses.ofl;
            platforms = lib.platforms.all;
          };
        })
      ) { };
    };
}
