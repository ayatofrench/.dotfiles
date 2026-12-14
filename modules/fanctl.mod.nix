{ self, ... }:
{
  flake.homeModules.fanctl =
    { lib, pkgs, ... }:
    let
      inherit (lib.lists) optionals singleton;
      inherit (pkgs.stdenv.hostPlatform) isLinux system;
    in
    {
      # PACKAGES
      packages = optionals isLinux <| singleton self.packages.${system}.fanctl;
    };

  flake.nixosModules.fanctl =
    { config, lib, pkgs, ... }:
    let
      inherit (lib.lists) singleton;
      inherit (lib.meta) getExe';
      inherit (lib.modules) mkIf;
      inherit (lib.options) mkEnableOption;
      inherit (pkgs.stdenv.hostPlatform) system;

      fanctlPackage = self.packages.${system}.fanctl;
    in
    {
      options.services.fanctl.enableNct6687d = mkEnableOption "nct6687d kernel module for Nuvoton NCT6686D/NCT6687D motherboard PWM control";

      config = {
        boot.extraModulePackages = mkIf config.services.fanctl.enableNct6687d <| singleton config.boot.kernelPackages.nct6687d;
        boot.blacklistedKernelModules = mkIf config.services.fanctl.enableNct6687d <| singleton "nct6683";
        boot.kernelModules = mkIf config.services.fanctl.enableNct6687d <| singleton "nct6687";

        systemd.services.fanctld = {
          description = "Multi-channel GPU and motherboard PWM fan controller daemon";

          after = [
            "multi-user.target"
            "systemd-modules-load.service"
          ];

          wantedBy = singleton "multi-user.target";

          serviceConfig = {
            ExecStart = "${getExe' fanctlPackage "fanctld"} --socket /run/fanctl/daemon.sock --config /var/lib/fanctl/config.toml";
            User = "root";
            Group = "wheel";
            RuntimeDirectory = "fanctl";
            RuntimeDirectoryMode = "0750";
            StateDirectory = "fanctl";
            StateDirectoryMode = "0750";
            Restart = "on-failure";
            RestartSec = 3;
            KillSignal = "SIGTERM";
            TimeoutStopSec = 10;
          };
        };
      };
    };
}
