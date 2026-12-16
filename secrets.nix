# Evaluated directly by agenix/ragenix outside the flake, so avoid experimental
# syntax such as pipe-operators here.
let
  inherit (builtins)
    attrNames
    attrValues
    concatLists
    concatMap
    elem
    filter
    foldl'
    listToAttrs
    mapAttrs
    match
    pathExists
    readDir
    readFileType
    ;

  keys = import ./keys.nix;
  admins = keys.admins;
  hosts = keys.hosts;

  uniq = foldl' (acc: item: if elem item acc then acc else acc ++ [ item ]) [ ];
  allKeys = uniq (attrValues hosts ++ admins);

  listFilesRecursive =
    base: directory:
    let
      fileType = readFileType directory;
    in
    if fileType == "regular" then
      [ base ]
    else if fileType == "directory" then
      concatLists (
        attrValues (
          mapAttrs (
            name: type:
            if type == "directory" then
              listFilesRecursive "${base}/${name}" (directory + "/${name}")
            else if type == "regular" then
              [ "${base}/${name}" ]
            else
              [ ]
          ) (readDir directory)
        )
      )
    else
      [ ];

  isAge = name: match ".*\\.age$" name != null;
  isAdminAge = name: match ".*\\.admin\\.age$" name != null;

  hostSecrets = concatMap (
    host:
    map (path: {
      name = path;
      value.publicKeys = uniq ((if hosts ? ${host} then [ hosts.${host} ] else [ ]) ++ admins);
    }) (filter isAge (listFilesRecursive "hosts/${host}" (./hosts + "/${host}")))
  ) (attrNames (readDir ./hosts));

  sharedSecretRoots = filter ({ path, ... }: pathExists path) [
    {
      prefix = "modules";
      path = ./modules;
    }
    {
      prefix = "secrets";
      path = ./secrets;
    }
  ];

  sharedSecrets = concatMap (
    { prefix, path }:
    map (secretPath: {
      name = secretPath;
      value.publicKeys = if isAdminAge secretPath then uniq admins else allKeys;
    }) (filter isAge (listFilesRecursive prefix path))
  ) sharedSecretRoots;
in
listToAttrs (hostSecrets ++ sharedSecrets)
// {
  "bootstrap.age".publicKeys = allKeys;
  "bootstrap.admin.age".publicKeys = uniq admins;
}
