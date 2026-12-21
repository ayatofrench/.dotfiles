let
  admins = [
    # Darwin admin key (~/.config/age/key.txt)
    "age17t3wwzsvre8veuse2dnfyt7qey5klgnvhpttd2lyzlay5sxamesq0wz6u2"
  ];

  # Per-host public keys keyed by directory name under hosts/.
  # For NixOS hosts, read /etc/ssh/ssh_host_ed25519_key.pub.
  hosts = {
    aj = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFkWTvgJusuhu8P1vzclm2TfPqxltBA9mQWxJ5PG+v72 root@aj";
  };

  # Non-machine / personal client SSH public keys (phones, hardware/password-manager keys).
  clients = {
    github = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAINJhRGqPmJcoUoN/cy4D5fVlkl22OCPsZhWhOZzmZEGS github";
    personal = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAINLktWzTZIbvaF1o1+ZOPHe0QjkmW2V3MNbE/H7X3Jnk a@ayatofrench.com";
    githubExtra = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIEa0lzBLrYbjzPo5wCGbyubIAAwm/el3kt2Qpt4GfA1B";
    ternPhone = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAICrpMfqpOo8BFo3DeyMgYS2x4HSx+dMaWhaBaAZP6p3A tern-paired 2026-12-19";
  };

  # Unified machine registry (NixOS + standalone Hjem Darwin hosts) modeled on RGBCube/ncc.
  machines = {
    aj = {
      user = "aj";
      address = "192.168.1.119";
      sshPort = 22;
      sshUserKeys = [
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAID9ZyLbMbdwrEc0AuwWJOf3EixE27tkXLkhYHLE2zv7Y aj@sekka"
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOh3i3I7glS8Mn+TY0pofORQrnCC5R3TDNQGE+X9x8Yx tern@aj"
      ];
      tern = {
        label = "aj";
        port = 8376;
        endpointId = "01f4153da35d527d8f194830405cd66e6d1e94af413d2fbcd4d8c91da4fc0599b0";
        fingerprint = "SHA256:9BU9o11SfY8ZSDBAXNZubR6Ur0E9L7zU2MkdpPwFmbA";
        hostKeyFile = ./hosts/aj/tern-host-key.age;
      };
    };

    work = {
      user = "ayato.french";
      address = "192.168.1.100";
      sshPort = 22;
      sshUserKeys = [
        clients.personal
        clients.github
      ];
      tern = {
        label = "work";
        port = 8376;
        endpointId = "01232be6c4e7601c48d1650d504149f04fee880c9e5cb8d3d0509d7ee8e5d6ddfa";
        fingerprint = "SHA256:IyvmxOdgHEjRZQ1QQUnwT+6IDJ5cuNPQUJ1+6OXW3fo";
        hostKeyFile = ./hosts/work/tern-host-key.age;
      };
    };
  };

  uniq = builtins.foldl' (acc: item: if builtins.elem item acc then acc else acc ++ [ item ]) [ ];

  allAuthorizedKeys = uniq (
    builtins.concatMap (m: m.sshUserKeys) (builtins.attrValues machines)
    ++ builtins.attrValues clients
  );
in
{
  inherit
    admins
    allAuthorizedKeys
    clients
    hosts
    machines
    ;
}
