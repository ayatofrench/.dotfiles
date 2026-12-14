{ inputs, ... }:
{
  perSystem =
    { system, ... }:
    {
      packages.hjem = inputs.hjem.packages.${system}.hjem;
    };
}
