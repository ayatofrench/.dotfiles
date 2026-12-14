{
  config,
  inputs,
  lib,
  moduleLocation,
  ...
}:
let
  inherit (lib.attrsets) mapAttrs;
  inherit (lib.fixedPoints) fix;
  inherit (lib.lists) singleton;
  inherit (lib.options) mkOption;
  inherit (lib.trivial) const mapNullable;
  inherit (lib.types) anything attrsOf deferredModule lazyAttrsOf;

  wrap =
    {
      kind,
      class ? null,
    }:
    name: value:
    fix (module: {
      _file = "${toString moduleLocation}#${kind}.${name}";
      key = module._file;

      ${class |> mapNullable (const "_class")} = class;

      imports = singleton value;
    });
in
{
  # Re-declare nixosModules with `key` so repeated imports deduplicate cleanly.
  disabledModules = singleton "${inputs.flake-parts}/modules/nixosModules.nix";

  options.flake.nixosModules = mkOption {
    type = lazyAttrsOf deferredModule;
    default = { };
    apply =
      mapAttrs
      <| wrap {
        kind = "nixosModules";
        class = "nixos";
      };
    description = "NixOS modules.";
  };

  options.flake.homeModules = mkOption {
    type = lazyAttrsOf deferredModule;
    default = { };
    apply =
      mapAttrs
      <| wrap {
        kind = "homeModules";
        class = "hjem";
      };
    description = "Hjem home modules.";
  };

  options.flake.hjemConfigurations = mkOption {
    type = attrsOf anything;
    default = { };
    description = "Standalone Hjem configurations evaluated for `hjem standalone`.";
  };

  config.flake.nixosModules =
    config.flake.homeModules
    |> mapAttrs (_: module: {
      hjem.extraModules = singleton module;
    });
}
