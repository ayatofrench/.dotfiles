# Hosts

All reusable workstation configuration lives under `modules/` (`homeModules.workstation` and `nixosModules.sekka-workstation`). Host directories only hold machine-specific hardware, identity, and thin composition.

## Current Hosts

- `hosts/darwin.mod.nix` — Standalone Darwin Hjem (`hjemConfigurations."ayato.french"`).
- `hosts/aj/` — Sekka NixOS desktop (`nixosConfigurations."aj"` + standalone `hjemConfigurations."aj"`).

## Day-to-Day Commands on Sekka (`aj`)

- Rebuild & switch (pretty output + package diffs via `nh`):
  ```sh
  nh os switch
  ```
- Test without adding a boot entry:
  ```sh
  nh os test
  ```
- Update Sekka + followed inputs (stays on `cache.sekka.computer`):
  ```sh
  sekka-update
  ```
  *(Or use Yukimi's **Updates → Update Sekka** — `programs.yukimi.configuration` points directly at `/home/aj/.dotfiles`, and Yukimi writes GUI-installed apps to `hosts/<hostname>/yukimi.nix`.)*

## Replicating on a New Sekka Laptop

1. Install Sekka normally with Genkan (password hashes stay in `/etc/nixos-secrets/`, never in this repo).
2. Clone `~/.dotfiles` onto the laptop.
3. Copy `/etc/nixos/configuration.nix` and `/etc/nixos/hardware-configuration.nix` into `hosts/<hostname>/`.
4. Add `hosts/<hostname>/<hostname>.mod.nix`:
   ```nix
   { inputs, lib, self, ... }:
   {
     flake.nixosConfigurations."<hostname>" = lib.sekka.mkHost {
       inherit inputs;
       configuration = ./configuration.nix;
       modules = [
         self.nixosModules.sekka-workstation
         {
           calamares.fish.enable = false;
           programs.nh.flake = "/home/aj/.dotfiles";
           programs.yukimi.configuration = "/home/aj/.dotfiles";
           hjem.users.aj.enable = true;
         }
       ];
     };
   }
   ```
5. Track the new files (`jj file track`) and run the first switch:
   ```sh
   sudo nixos-rebuild switch --option extra-experimental-features pipe-operators --flake ~/.dotfiles
   ```
   After the first switch, `pipe-operators` and `nh` are enabled system-wide, so future switches are just `nh os switch`.
