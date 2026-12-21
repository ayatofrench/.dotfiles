{ inputs, ... }:
{
  perSystem =
    {
      lib,
      pkgs,
      system,
      ...
    }:
    let
      inherit (lib.attrsets) optionalAttrs;
      inherit (lib.strings) makeLibraryPath;
      inherit (pkgs.stdenv.hostPlatform) isLinux;

      orfeusPackages = inputs.orfeus.packages.${system} or null;

      linuxOrfeusGui = pkgs.callPackage (
        {
          exiftool,
          fltk_1_4,
          fontconfig,
          gnumake,
          lensfun,
          libjpeg_turbo,
          pango,
          pkg-config,
          runtimeShell,
          sbcl,
          stdenv,
          vulkan-loader,
          zlib,
        }:
        let
          lisp = sbcl.withPackages (packages: [
            packages.cffi
            packages.ironclad
          ]);

          native = orfeusPackages.orfeus-native;

          guiLibraryPath = makeLibraryPath [
            lensfun
            zlib
            vulkan-loader
            fltk_1_4
            libjpeg_turbo
            pango
            fontconfig
          ];

          # Upstream orfeus's lightfastNative omits pkg-config, pango, and
          # fontconfig, which lightfast's Linux Makefile requires.
          lightfastNative = stdenv.mkDerivation {
            pname = "lightfast";
            version = "unstable";
            src = inputs.orfeus.inputs.lightfast;
            dontConfigure = true;

            nativeBuildInputs = [
              fltk_1_4
              gnumake
              pkg-config
            ];

            buildInputs = [
              fltk_1_4
              pango
              fontconfig
            ];

            buildPhase = /* bash */ ''
              runHook preBuild
              make native FLTK_CONFIG=${fltk_1_4}/bin/fltk-config CXX=${stdenv.cc}/bin/c++
              runHook postBuild
            '';

            installPhase = /* bash */ ''
              runHook preInstall
              mkdir --parents "$out/share/lightfast" "$out/lib"
              cp --recursive . "$out/share/lightfast"
              cp build/liblightfast.so "$out/lib/"
              runHook postInstall
            '';
          };
        in
        stdenv.mkDerivation {
          pname = "orfeus-gui";
          version = "1.0.0";
          src = inputs.orfeus;
          dontConfigure = true;

          nativeBuildInputs = [
            fltk_1_4
            gnumake
          ];

          buildInputs = [
            native
            lightfastNative
            fltk_1_4
            libjpeg_turbo
            exiftool
            zlib
            vulkan-loader
          ];

          buildPhase = /* bash */ ''
            runHook preBuild
            mkdir --parents native/build
            ${stdenv.cc}/bin/c++ -std=c++17 -fPIC -O2 -Wall -Wextra \
              $(${fltk_1_4}/bin/fltk-config --use-images --cxxflags) \
              -I${libjpeg_turbo}/include \
              native/gui-preview.cpp -o native/build/liborfeus_gui_preview.so \
              -shared $(${fltk_1_4}/bin/fltk-config --use-images --ldflags) \
              -L${libjpeg_turbo}/lib -ljpeg \
              -L${lightfastNative}/share/lightfast/build -llightfast \
              -Wl,-rpath,${lightfastNative}/share/lightfast/build
            runHook postBuild
          '';

          installPhase = /* bash */ ''
            runHook preInstall
            mkdir --parents "$out/bin" "$out/share"
            cp --recursive ${inputs.orfeus} "$out/share/orfeus"
            chmod --recursive u+w "$out/share/orfeus"
            cp --recursive ${lightfastNative}/share/lightfast "$out/share/lightfast"
            mkdir --parents "$out/share/orfeus/native/build"
            cp native/build/liborfeus_gui_preview.so "$out/share/orfeus/native/build/"
            cat > "$out/bin/orfeus-gui" <<'EOF'
#!${runtimeShell}
export ORFEUS_NATIVE_LIBRARY='${native}/lib/liborfeus_native.so'
export PATH='${exiftool}/bin':"$PATH"
export LD_LIBRARY_PATH='${guiLibraryPath}':'@out@/share/lightfast/build':"''${LD_LIBRARY_PATH:-}"
exec '${lisp}/bin/sbcl' --no-userinit --non-interactive \
  --eval '(require :asdf)' \
  --eval '(asdf:load-asd (truename "@out@/share/orfeus/orfeus.asd"))' \
  --eval '(asdf:load-asd (truename "@out@/share/lightfast/lightfast.asd"))' \
  --eval '(asdf:load-system "orfeus/gui")' \
  --eval '(orfeus/gui:main)' \
  --end-toplevel-options "$@"
EOF
            substituteInPlace "$out/bin/orfeus-gui" --subst-var out
            chmod +x "$out/bin/orfeus-gui"
            runHook postInstall
          '';
        }
      ) { };
    in
    optionalAttrs (orfeusPackages != null) {
      packages.orfeus-gui = if isLinux then linuxOrfeusGui else orfeusPackages.orfeus-gui;
    };
}
