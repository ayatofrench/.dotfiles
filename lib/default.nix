lib:
let
  inherit (builtins) baseNameOf;
  inherit (lib.attrsets) recursiveUpdate;
  inherit (lib.filesystem) listFilesRecursive;
  inherit (lib.lists) filter foldl';
  inherit (lib.strings) hasSuffix;
in
lib.extend (
  final: prev:
  listFilesRecursive ./.
  |> filter (file: file != ./default.nix)
  |> filter (file: hasSuffix ".nix" <| baseNameOf file)
  |> map (file: import file { self = final; })
  |> foldl' recursiveUpdate prev
)
