{ inputs, self, ... }:
{
  flake.homeModules.ai =
    { lib, pkgs, ... }:
    let
      inherit (lib.lists) optionals singleton;
      inherit (pkgs.stdenv.hostPlatform) isLinux system;

      aiPackages = inputs.ai-apps.packages.${system};
    in
    {
      imports = singleton self.homeModules.autolith;

      # PACKAGES
      packages = [
        aiPackages.antigravity-cli
        aiPackages.opencode
        aiPackages.pi
        aiPackages.t3code
      ]
      ++ optionals isLinux (singleton aiPackages.t3code-desktop);
    };
}
