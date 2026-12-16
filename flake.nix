{
  description = "Dendritic Hjem and Sekka NixOS dotfiles configuration";

  nixConfig = {
    experimental-features = [
      "flakes"
      "nix-command"
      "pipe-operators"
    ];
  };

  inputs.sekka.url = "git+https://github.com/bitemyapp/sekka?ref=nightly&shallow=1";
  inputs.nixpkgs.follows = "sekka/nixpkgs";
  inputs.determinate.follows = "sekka/determinate";
  inputs.fh.follows = "sekka/fh";
  inputs.applications.follows = "sekka/applications";
  inputs.ai-apps.follows = "sekka/ai-apps";
  inputs.omp.follows = "sekka/omp";

  inputs.flake-parts.url = "github:hercules-ci/flake-parts";
  inputs.flake-parts.inputs.nixpkgs-lib.follows = "nixpkgs";

  inputs.hjem.url = "github:feel-co/hjem";
  inputs.hjem.inputs.nixpkgs.follows = "nixpkgs";

  inputs.agenix.url = "github:ryantm/agenix";
  inputs.agenix.inputs.nixpkgs.follows = "nixpkgs";

  inputs.autolith.url = "github:lambda-symbolics/autolith";
  inputs.autolith.inputs.flake-parts.follows = "flake-parts";

  inputs.rex.url = "https://pkgs.superlogical.com/rex/nix/stable.tar.gz";

  inputs.monstar.url = "github:rockorager/monstar";
  inputs.monstar.inputs.nixpkgs.follows = "nixpkgs";

  inputs.rex-rune.url = "github:shuv1337/rex-rune";
  inputs.rex-rune.inputs.nixpkgs.follows = "nixpkgs";

  inputs.helium.url = "github:amaanq/helium-flake";
  inputs.helium.inputs.nixpkgs.follows = "nixpkgs";

  inputs.herdr.url = "github:ogulcancelik/herdr";

  # Kept out-of-line so Nix can parse flake.nix and apply nixConfig
  # before evaluating pipe-operators in flake.output.nix and *.mod.nix.
  outputs = inputs: import ./flake.output.nix inputs;
}
