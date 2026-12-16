{ inputs, self, ... }:
{
  flake.homeModules.rex =
    { lib, pkgs, ... }:
    let
      inherit (lib.lists) singleton;
      inherit (pkgs.stdenv.hostPlatform) system;

      rexPackage = inputs.rex.packages.${system}.rex;
    in
    {
      # ENVIRONMENT
      environment.sessionVariables = {
        TERMINFO_DIRS = "${rexPackage}/share/terminfo:";
      };

      # PACKAGES
      packages = singleton rexPackage;
    };

  flake.nixosModules.rex =
    { lib, pkgs, ... }:
    let
      inherit (lib.lists) singleton;
      inherit (lib.meta) getExe;
      inherit (pkgs.stdenv.hostPlatform) system;

      rexPackage = inputs.rex.packages.${system}.rex;
    in
    {
      # PACKAGES
      environment.systemPackages = singleton rexPackage;

      # ENVIRONMENT
      environment.interactiveShellInit = /* sh */ ''
        if [ -n "$REX_BIN_DIR" ]; then
          export PATH="$REX_BIN_DIR:$PATH"
        fi
      '';

      # SERVICES
      systemd.user.services.rex = {
        description = "Rex terminal multiplexer server";
        after = singleton "network.target";
        wantedBy = singleton "default.target";

        serviceConfig = {
          ExecStart = "${getExe rexPackage} server run --exit-empty=false";
          Environment = [
            "TERMINFO_DIRS=${rexPackage}/share/terminfo:"
            "PATH=/etc/profiles/per-user/%u/bin:/run/current-system/sw/bin:/run/wrappers/bin"
          ];
          Restart = "on-failure";
          RestartSec = "5s";
          KillMode = "mixed";
          OOMPolicy = "continue";
          OOMScoreAdjust = 0;
          Delegate = true;
          DelegateSubgroup = "server";
        };
      };
    };
}
