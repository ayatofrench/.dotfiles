{ self }:
let
  inherit (self.lists) singleton;
in
{
  # Build a Sekka NixOS system using Sekka's followed inputs so Yukimi and
  # `sekka-update` move inputs atomically and stay on Sekka's binary cache.
  sekka.mkHost =
    {
      inputs,
      configuration,
      modules ? [ ],
      system ? "x86_64-linux",
    }:
    inputs.nixpkgs.lib.nixosSystem {
      inherit system;

      specialArgs = {
        applicationPkgs = import inputs.applications {
          inherit system;
          config.allowUnfree = true;
        };
        aiPackages = inputs.ai-apps.packages.${system};
        ompPackage = inputs.omp.packages.${system}.omp;
      };

      modules = [
        inputs.determinate.nixosModules.default
        inputs.sekka.nixosModules.default
        configuration
        (
          { pkgs, ... }:
          {
            environment.systemPackages = singleton inputs.fh.packages.${pkgs.stdenv.hostPlatform.system}.default;
          }
        )
      ]
      ++ modules;
    };
}
