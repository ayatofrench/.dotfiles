{ self, ... }:
{
  # Reusable workstation bundles so desktops, laptops, and Darwin machines
  # compose the same feature set without duplicating module lists.
  flake.homeModules.workstation.imports = [
    self.homeModules.default
    self.homeModules.shell
    self.homeModules.dev-tools
    self.homeModules.desktop
    self.homeModules.fonts
  ];

  flake.nixosModules.sekka-workstation.imports = [
    self.nixosModules.default
    self.nixosModules.shell
    self.nixosModules.dev-tools
    self.nixosModules.desktop
    self.nixosModules.fonts
  ];
}
