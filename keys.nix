{
  # Admin public keys that can decrypt and edit all secrets (for example, macOS).
  # Use `-pq=false` so admin keys can be mixed with NixOS ssh-ed25519 host keys:
  #   mkdir --parents ~/.config/age && age-keygen -pq=false --output ~/.config/age/key.txt
  admins = [
    # Darwin admin key (~/.config/age/key.txt)
    "age17t3wwzsvre8veuse2dnfyt7qey5klgnvhpttd2lyzlay5sxamesq0wz6u2"
  ];

  # Per-host public keys keyed by directory name under hosts/.
  # For NixOS hosts, read /etc/ssh/ssh_host_ed25519_key.pub.
  hosts = {
    aj = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFkWTvgJusuhu8P1vzclm2TfPqxltBA9mQWxJ5PG+v72 root@aj";
  };
}
