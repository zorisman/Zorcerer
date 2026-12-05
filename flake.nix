{
  description = "The new way of creating plugins for Source games";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      system = "x86_64-linux";
      pkgs = nixpkgs.legacyPackages.${system};
    in
    {
      packages.${system}.default = pkgs.stdenv.mkDerivation {
        pname = "zorcerer";
        version = "0.1.0";
        src = ./.;

        nativeBuildInputs = [ pkgs.zig_0_16 ];

        buildPhase = ''
          zig build
        '';
      };
      devShells.${system}.default = pkgs.mkShell {
        packages = [
          pkgs.zig_0_16
          pkgs.zls_0_16
        ];
      };
    };
}
