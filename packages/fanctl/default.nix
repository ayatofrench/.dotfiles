{
  copyDesktopItems,
  fontconfig,
  lib,
  libGL,
  libX11,
  libXcursor,
  libXi,
  libXrandr,
  libxkbcommon,
  makeDesktopItem,
  makeWrapper,
  rustPlatform,
  stdenv,
  vulkan-loader,
  wayland,
}:
let
  inherit (lib.attrsets) optionalAttrs;
  inherit (lib.fileset) toSource unions;
  inherit (lib.lists) optionals singleton;
  inherit (lib.strings) makeLibraryPath optionalString;
  inherit (stdenv.hostPlatform) isLinux;

  runtimeLibs = [
    fontconfig.lib
    libGL
    libxkbcommon
    vulkan-loader
    wayland
    libX11
    libXcursor
    libXi
    libXrandr
  ];
in
rustPlatform.buildRustPackage {
  pname = "fanctl";
  version = "0.1.0";

  src = toSource {
    root = ./.;
    fileset = unions [
      ./Cargo.toml
      ./Cargo.lock
      ./crates
    ];
  };

  cargoLock = {
    lockFile = ./Cargo.lock;
    outputHashes = {
      "rune-0.0.1" = "sha256-OaJ4qr3naVBFFUP6sp4dCjaiWtXfKQB1T7XUZhZcuUY=";
    };
  };

  env = optionalAttrs isLinux {
    RUST_FONTCONFIG_DLOPEN = "1";
  };

  nativeBuildInputs = optionals isLinux [
    copyDesktopItems
    makeWrapper
  ];

  desktopItems = optionals isLinux <| singleton (makeDesktopItem {
    name = "fanctl";
    desktopName = "fanctl";
    genericName = "Fan Curve Controller";
    comment = "Interactive NVIDIA GPU and motherboard PWM fan curve controller";
    exec = "fanctl";
    icon = "utilities-system-monitor";
    categories = [
      "System"
      "HardwareSettings"
      "Utility"
    ];
    terminal = false;
  });

  postFixup = optionalString isLinux /* bash */ ''
    wrapProgram "$out/bin/fanctl" \
      --suffix LD_LIBRARY_PATH : "${makeLibraryPath runtimeLibs}"
  '';

  meta = {
    description = "Interactive NVIDIA GPU and motherboard PWM fan curve controller";
    license = lib.licenses.mit;
    mainProgram = "fanctl";
  };
}
