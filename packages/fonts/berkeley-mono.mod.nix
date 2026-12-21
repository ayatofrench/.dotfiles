{ inputs, ... }:
{
  perSystem =
    { system, ... }:
    let
      pkgs = import inputs.nixpkgs {
        inherit system;
        config.allowUnfree = true;
      };
    in
    {
      packages.berkeley-mono = pkgs.callPackage (
        {
          lib,
          requireFile,
          stdenvNoCC,
        }:
        stdenvNoCC.mkDerivation {
          pname = "berkeley-mono";
          version = "2.0";

          src = requireFile {
            name = "berkeley-mono-tx-02.tar.gz";
            hash = "sha256-qmOMdHOw2fp5keso0pGCqAnyFcJiOSr8nJ+5VOCaDyI=";
            message = ''
              Berkeley Mono / TX-02 is a commercial font distributed via your private Nix binary cache.
              Ensure nix-cache-netrc is configured, or add the archive manually with:
                nix store add-file berkeley-mono-tx-02.tar.gz
            '';
          };

          installPhase = /* bash */ ''
            runHook preInstall

            install --directory "$out/share/fonts/opentype"
            find . -type f -name '*.otf' ! -name '._*' -exec install --mode=0644 --target-directory="$out/share/fonts/opentype" {} +

            runHook postInstall
          '';

          meta = {
            homepage = "https://usgraphics.com/products/berkeley-mono";
            description = "Berkeley Mono / TX-02 commercial programming typeface";
            license = lib.licenses.unfree;
            platforms = lib.platforms.all;
          };
        }
      ) { };
    };
}
