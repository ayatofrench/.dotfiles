{
  perSystem =
    { pkgs, ... }:
    {
      packages.fanctl = pkgs.callPackage ./default.nix { };
    };
}
