{ inputs, self, ... }:
{
  flake.homeModules.default = self.homeModules.nix;
  flake.homeModules.nix =
    { lib, pkgs, ... }:
    let
      inherit (builtins) attrNames toJSON;
      inherit (lib.modules) mkAfter;
      inherit (pkgs.stdenv.hostPlatform) system;

      localPackages = self.packages.${system} or { };
    in
    {
      # XDG FILES
      # Modeled on RGBCube/ncc: `> odin` opens a nix shell for local environments/packages,
      # `* pkg` runs a package directly without cluttering the global profile.
      xdg.config.files."nushell/config.nu".text = mkAfter ''
        source ${
          pkgs.writeText "nix-run-shortcuts.nu" /* nu */ ''
            def >? []: string -> string {
              if ($in | str contains "#") or ($in | str contains ":") {
                $in
              } else if $in in ${toJSON <| attrNames localPackages} {
                "path:${self}#" + $in
              } else {
                "path:${inputs.nixpkgs}#" + $in
              }
            }

            def --wrapped * [program: string = "", ...arguments] {
              nix run --extra-experimental-features pipe-operators ($program | >?) -- ...$arguments
            }

            def --wrapped > [...arguments: string] {
              nix shell --extra-experimental-features pipe-operators ...($arguments | each { >? })
            }
          ''
        }
      '';
    };

  flake.nixosModules.default = self.nixosModules.nix;
  flake.nixosModules.nix =
    { config, lib, ... }:
    let
      inherit (lib.attrsets) filterAttrs mapAttrs mapAttrsToList;
      inherit (lib.lists) singleton;
      inherit (lib.trivial) const;
    in
    {
      nix.settings.extra-experimental-features = singleton "pipe-operators";

      nix.settings.trusted-users = singleton "@wheel";

      nix.registry =
        filterAttrs (_: value: (value._type or null) == "flake") inputs // { default = inputs.nixpkgs; }
        |> mapAttrs (_: flake: { inherit flake; });

      nix.nixPath = config.nix.registry |> mapAttrsToList (name: const "${name}=flake:${name}");

      programs.nh.enable = true;
    };
}
