{ ... }:
{
  perSystem =
    {
      lib,
      pkgs,
      system,
      ...
    }:
    let
      version = "0.118.0";

      sources = {
        aarch64-darwin = {
          target = "aarch64-apple-darwin";
          hash = "sha256-xQaMnrT014UErIrPWJllWWTbQu5qpEMlaXC/AuiaBGw=";
        };
        x86_64-linux = {
          target = "x86_64-unknown-linux-musl";
          hash = "sha256-4JLF5s6ZQBhQsSzH6Of/ZCxfl22xMTDioq3X5PK4e1Y=";
        };
      };

      spec = sources.${system} or null;
    in
    lib.optionalAttrs (spec != null) {
      packages.nushell = pkgs.stdenvNoCC.mkDerivation {
        pname = "nushell";
        inherit version;

        src = pkgs.fetchurl {
          url = "https://github.com/nushell/nushell/releases/download/${version}/nu-${version}-${spec.target}.tar.gz";
          inherit (spec) hash;
        };

        dontConfigure = true;
        dontBuild = true;

        installPhase = /* bash */ ''
          runHook preInstall

          install --directory "$out/bin"
          install --mode=0755 nu "$out/bin/nu"
          for plugin in nu_plugin_*; do
            if [ -f "$plugin" ]; then
              install --mode=0755 "$plugin" "$out/bin/$plugin"
            fi
          done

          runHook postInstall
        '';

        passthru.shellPath = "/bin/nu";

        meta = {
          description = "A modern shell written in Rust";
          homepage = "https://www.nushell.sh/";
          license = lib.licenses.mit;
          mainProgram = "nu";
          platforms = builtins.attrNames sources;
        };
      };
    };
}
