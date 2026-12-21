{
  perSystem =
    { lib, pkgs, ... }:
    let
      inherit (lib.lists) optionals singleton;
      inherit (lib.strings) makeLibraryPath optionalString;
      inherit (pkgs.stdenv.hostPlatform) isDarwin isLinux;

      odinRuntimeLibs = optionals isLinux [
        pkgs.wayland
        pkgs.libxkbcommon
        pkgs.libGL
        pkgs.libglvnd
        pkgs.libx11
        pkgs.libxcursor
        pkgs.libxrandr
        pkgs.alsa-lib
        pkgs.dbus
        pkgs.systemd
      ];

      odinLibPath = "${makeLibraryPath odinRuntimeLibs}:/run/opengl-driver/lib";
    in
    {
      packages.c = pkgs.buildEnv {
        name = "c";
        paths = [
          pkgs.clang
          pkgs.clang-tools
          pkgs.lld
          pkgs.pkg-config
        ];
      };

      packages.go = pkgs.buildEnv {
        name = "go";
        paths = [
          pkgs.go
          pkgs.gopls
        ];
      };

      packages.odin = pkgs.buildEnv {
        name = "odin";
        paths = [
          pkgs.odin
          pkgs.ols
          pkgs.pkg-config
        ]
        ++ odinRuntimeLibs;

        nativeBuildInputs = singleton pkgs.makeWrapper;
        postBuild = optionalString isLinux ''
          wrapProgram $out/bin/odin \
            --prefix LD_LIBRARY_PATH : "${odinLibPath}" \
            --set SEKKA_ODIN_RPATH "${odinLibPath}"
        '';
      };

      packages.python = pkgs.buildEnv {
        name = "python";
        paths = [
          pkgs.python3
          pkgs.uv
        ];

        nativeBuildInputs = singleton pkgs.makeWrapper;
        postBuild = ''
          wrapProgram $out/bin/uv \
            --set UV_PYTHON_PREFERENCE system \
            --set UV_PYTHON ${pkgs.python3}
        '';
      };

      packages.rust = pkgs.buildEnv {
        name = "rust";
        paths = [
          pkgs.cargo-deny
          pkgs.cargo-expand
          pkgs.cargo-fuzz
          pkgs.cargo-nextest

          pkgs.evcxr

          pkgs.taplo

          pkgs.cargo
          pkgs.clippy
          pkgs.rust-analyzer
          pkgs.rustc
          pkgs.rustfmt
        ];

        nativeBuildInputs = singleton pkgs.makeWrapper;
        postBuild = ''
          wrapProgram $out/bin/cargo \
            --set CARGO_NET_GIT_FETCH_WITH_CLI true \
            ${optionalString isDarwin "--set LIBRARY_PATH ${makeLibraryPath <| singleton pkgs.libiconv}"}
        '';
      };
    };
}
