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
      inherit (builtins) attrNames fromJSON readFile;
      inherit (lib.attrsets) optionalAttrs;
      inherit (lib.lists) singleton;
      inherit (lib.licenses) mit;

      manifest = fromJSON <| readFile ./tern/sources.json;
      spec = manifest.platforms.${system} or null;

      linuxPackage = pkgs.callPackage (
        {
          addDriverRunpath,
          alsa-lib,
          autoPatchelfHook,
          copyDesktopItems,
          fetchurl,
          libGL,
          libglvnd,
          libpulseaudio,
          libxcb,
          libxkbcommon,
          makeDesktopItem,
          pam,
          stdenv,
          vulkan-loader,
          wayland,
        }:
        stdenv.mkDerivation {
          pname = "tern";
          inherit (manifest) version;

          src = fetchurl {
            inherit (spec) url hash;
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
            for doc in LICENSE THIRD-PARTY-NOTICES.txt; do
              if [ -f "$doc" ]; then
                install --mode=0644 "$doc" "$out/share/licenses/tern/"
              fi
            done

            runHook postInstall
          '';

          postFixup = /* bash */ ''
            addDriverRunpath "$out/bin/tern"
          '';

          meta = {
            description = "Rust-native terminal workspace and developer environment by Stencil";
            homepage = "https://stencil.so/tern";
            license = mit;
            mainProgram = "tern";
            platforms = attrNames manifest.platforms;
          };
        }
      ) { };

      darwinPackage = pkgs.stdenvNoCC.mkDerivation {
        pname = "tern";
        inherit (manifest) version;

        src = pkgs.fetchurl {
          inherit (spec) url hash;
        };

        nativeBuildInputs = singleton pkgs.unzip;

        sourceRoot = ".";
        dontConfigure = true;
        dontBuild = true;
        dontStrip = true;
        dontPatchShebangs = true;
        dontFixup = true;

        installPhase = /* bash */ ''
          runHook preInstall

          app_bundle="$(find . -maxdepth 2 -name 'Tern.app' -type d | head -n 1)"
          if [ -z "$app_bundle" ]; then
            echo "error: Tern.app not found in archive" >&2
            exit 1
          fi

          mkdir -p "$out/Applications" "$out/bin"
          cp -R "$app_bundle" "$out/Applications/Tern.app"
          ln -s "$out/Applications/Tern.app/Contents/MacOS/tern" "$out/bin/tern"

          runHook postInstall
        '';

        meta = {
          description = "Rust-native terminal workspace and developer environment by Stencil";
          homepage = "https://stencil.so/tern";
          license = mit;
          mainProgram = "tern";
          platforms = attrNames manifest.platforms;
        };
      };

      updateTern = pkgs.writeShellApplication {
        name = "update-tern";
        runtimeInputs = [
          pkgs.curl
          pkgs.jq
          pkgs.nix
        ];
        text = /* bash */ ''
          sources_file="''${1:-$HOME/.dotfiles/packages/tern/sources.json}"
          channel="''${TERN_CHANNEL:-stable}"

          linux_json="$(curl -fsSL "https://build.stencil.so/api/products/tern/latest/linux-x86_64?channel=$channel")"
          darwin_json="$(curl -fsSL "https://build.stencil.so/api/products/tern/latest/macos-arm64?channel=$channel")"

          version="$(printf '%s' "$linux_json" | jq -er '.build.version')"
          darwin_version="$(printf '%s' "$darwin_json" | jq -er '.build.version')"
          if [[ "$version" != "$darwin_version" ]]; then
            echo "warning: linux version ($version) != darwin version ($darwin_version)" >&2
          fi

          linux_url="$(printf '%s' "$linux_json" | jq -er '.download')"
          linux_hex="$(printf '%s' "$linux_json" | jq -er '.file.sha256')"
          linux_sri="$(nix hash convert --hash-algo sha256 --to sri "$linux_hex")"

          darwin_url="$(printf '%s' "$darwin_json" | jq -er '.download')"
          darwin_hex="$(printf '%s' "$darwin_json" | jq -er '.file.sha256')"
          darwin_sri="$(nix hash convert --hash-algo sha256 --to sri "$darwin_hex")"

          jq -n \
            --arg version "$version" \
            --arg linux_url "$linux_url" \
            --arg linux_sri "$linux_sri" \
            --arg darwin_url "$darwin_url" \
            --arg darwin_sri "$darwin_sri" \
            '{
              version: $version,
              platforms: {
                "x86_64-linux": {
                  target: "linux-x86_64",
                  url: $linux_url,
                  hash: $linux_sri
                },
                "aarch64-darwin": {
                  target: "macos-arm64",
                  url: $darwin_url,
                  hash: $darwin_sri
                }
              }
            }' > "$sources_file"

          echo "Updated $sources_file to Tern $version"
        '';
      };
    in
    optionalAttrs (spec != null) {
      packages = {
        tern = if pkgs.stdenv.hostPlatform.isDarwin then darwinPackage else linuxPackage;
        update-tern = updateTern;
      };
    };
}
