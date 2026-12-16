{ inputs, ... }:
{
  perSystem =
    { lib, system, ... }:
    let
      inherit (builtins) elem;
      inherit (lib.attrsets) optionalAttrs;
      inherit (lib.strings) getName;

      pkgs = import inputs.nixpkgs {
        inherit system;
        config.allowUnfreePredicate =
          package:
          elem (getName package) [
            "Tern"
            "tern"
          ];
      };
    in
    {
      packages = optionalAttrs (system == "x86_64-linux") {
        tern = pkgs.callPackage (
          {
            addDriverRunpath,
            alsa-lib,
            autoPatchelfHook,
            copyDesktopItems,
            lib,
            libGL,
            libglvnd,
            libpulseaudio,
            libxcb,
            libxkbcommon,
            makeDesktopItem,
            pam,
            requireFile,
            stdenv,
            vulkan-loader,
            wayland,
          }:
          let
            inherit (lib.lists) singleton;
            inherit (lib.licenses) unfree;

            version = "0.9.60";
            archiveName = "Tern-${version}-linux-x86_64.tar.gz";
          in
          stdenv.mkDerivation {
            pname = "tern";
            inherit version;

            src = requireFile {
              name = archiveName;
              hash = "sha256-Jzs1ZJH9xisy/3FwinHS3EpyoiSDLVa58CcD3A0+pVM=";
              url = "https://stencil.so/tern";
              message = ''
                Tern tarballs are behind Stencil authentication and must be seeded into
                the Nix store or private R2 binary cache:

                  nix-cache-push --file ~/Downloads/${archiveName}

                Or add locally without pushing:

                  nix store add-file ~/Downloads/${archiveName}
              '';
            };

            nativeBuildInputs = [
              addDriverRunpath
              autoPatchelfHook
              copyDesktopItems
            ];

            desktopItems = singleton (
              makeDesktopItem {
                name = "tern";
                desktopName = "Tern";
                genericName = "Terminal Emulator";
                comment = "Rust-native terminal workspace and developer environment";
                exec = "tern";
                tryExec = "tern";
                terminal = false;
                categories = [
                  "System"
                  "TerminalEmulator"
                ];
                startupWMClass = "tern";
              }
            );

            buildInputs = singleton stdenv.cc.cc.lib;

            runtimeDependencies = [
              alsa-lib
              libGL
              libglvnd
              libpulseaudio
              libxcb
              libxkbcommon
              pam
              vulkan-loader
              wayland
            ];

            dontConfigure = true;
            dontBuild = true;

            installPhase = /* bash */ ''
              runHook preInstall

              install --directory "$out/bin" "$out/share/licenses/tern"
              install --mode=0755 tern "$out/bin/tern"
              install --mode=0644 LICENSE THIRD-PARTY-NOTICES.txt "$out/share/licenses/tern/"

              runHook postInstall
            '';

            postFixup = /* bash */ ''
              addDriverRunpath "$out/bin/tern"
            '';

            meta = {
              description = "Rust-native terminal workspace and developer environment by Stencil";
              homepage = "https://stencil.so/tern";
              license = unfree;
              mainProgram = "tern";
              platforms = singleton "x86_64-linux";
            };
          }
        ) { };
      };
    };
}
