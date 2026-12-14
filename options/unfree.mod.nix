{ self, ... }:
{
  flake.homeModules.default = self.homeModules.unfree;
  flake.homeModules.unfree =
    { lib, ... }:
    let
      inherit (lib.options) mkOption;
      inherit (lib.types) listOf str;
    in
    {
      options.nixpkgs.allowedUnfreePackages = mkOption {
        type = listOf str;
        default = [ ];
        description = "List of unfree package names to allow.";
      };
    };

  flake.nixosModules.default = self.nixosModules.unfree;
  flake.nixosModules.unfree =
    { config, lib, ... }:
    let
      inherit (builtins) attrValues concatMap elem filter;
      inherit (lib.attrsets) getAttr;
      inherit (lib.options) mkOption;
      inherit (lib.strings) getName;
      inherit (lib.types) listOf str;
    in
    {
      options.nixpkgs.allowedUnfreePackages = mkOption {
        type = listOf str;
        default = [ ];
        description = "List of unfree package names to allow.";
      };

      config.nixpkgs.allowedUnfreePackages =
        config.hjem.users
        |> attrValues
        |> filter (getAttr "enable")
        |> concatMap (user: user.nixpkgs.allowedUnfreePackages);

      config.nixpkgs.config.allowUnfreePredicate =
        package: elem (getName package) config.nixpkgs.allowedUnfreePackages;
    };
}
