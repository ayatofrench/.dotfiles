{ self }:
let
  inherit (builtins)
    attrValues
    concatMap
    filter
    map
    ;
  inherit (self.lists) singleton;
  inherit (self.modules) evalModules mkDefault;
  inherit (self.strings) concatMapStringsSep;
  inherit (self.trivial) showWarnings;
in
{
  # Evaluate Hjem homeModules standalone into the { manifest, packages } shape
  # expected by `hjem standalone build/switch --flake`.
  hjem.mkStandaloneConfiguration =
    {
      hjem,
      pkgs,
      user,
      directory,
      modules ? [ ],
      specialArgs ? { },
      clobberFiles ? false,
    }:
    let
      hjem-lib = import "${hjem}/lib.nix" {
        inherit pkgs;
        lib = self;
      };

      evaluated = evalModules {
        class = "hjem";
        specialArgs = specialArgs // {
          inherit hjem-lib pkgs;
        };
        modules = [
          "${hjem}/modules/common/user.nix"
          {
            _module.args.name = user;
            user = mkDefault user;
            directory = mkDefault directory;
            clobberFiles = mkDefault clobberFiles;
          }
        ]
        ++ modules;
      };

      cfg = evaluated.config;

      failedAssertions =
        cfg.assertions
        |> filter (item: !item.assertion)
        |> map (item: item.message);

      checkedConfig =
        if failedAssertions != [ ] then
          throw ''
            Failed Hjem assertions for ${user}:
            ${concatMapStringsSep "\n" (msg: "- ${msg}") failedAssertions}
          ''
        else
          showWarnings cfg.warnings cfg;

      fileSets = [
        checkedConfig.files
        checkedConfig.xdg.cache.files
        checkedConfig.xdg.config.files
        checkedConfig.xdg.data.files
        checkedConfig.xdg.state.files
      ];

      manifestFiles =
        fileSets
        |> concatMap (
          files:
          files
          |> attrValues
          |> filter (file: file.enable)
          |> map hjem-lib.fileToJson
        );
    in
    {
      manifest = {
        version = 3;
        files = manifestFiles;
      };

      packages = checkedConfig.packages;
    };
}
