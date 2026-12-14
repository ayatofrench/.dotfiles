inputs:
let
  extendedFlakeParts = (import "${inputs.flake-parts}/flake.nix").outputs (
    inputs.flake-parts.inputs
    // {
      self = inputs.flake-parts;

      nixpkgs-lib = inputs.flake-parts.inputs.nixpkgs-lib // {
        lib = import ./lib inputs.nixpkgs.lib;
      };
    }
  );
in
extendedFlakeParts.lib.mkFlake { inherit inputs; } (
  { lib, ... }:
  let
    inherit (builtins) baseNameOf concatMap;
    inherit (lib.filesystem) listFilesRecursive;
    inherit (lib.lists) filter;
    inherit (lib.strings) hasSuffix;

    moduleRoots = [
      ./options
      ./modules
      ./packages
      ./hosts
    ];
  in
  {
    systems = [
      "aarch64-darwin"
      "x86_64-linux"
    ];

    imports =
      moduleRoots
      |> concatMap listFilesRecursive
      |> filter (
        path:
        let
          name = baseNameOf path;
        in
        name == "mod.nix" || hasSuffix ".mod.nix" name
      );
  }
)
