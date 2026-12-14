{
  perSystem =
    { lib, pkgs, ... }:
    let
      inherit (lib.attrsets) optionalAttrs;
    in
    {
      packages = optionalAttrs pkgs.stdenv.hostPlatform.isDarwin {
        fast-workspace-switch = pkgs.callPackage ./default.nix { };
      };
    };
}
