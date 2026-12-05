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
<<<<<<< HEAD
=======

        # The flake source must include the contents of the `extern/` git
        # submodules; a plain git-tree copy that only carries the gitlinks
        # leaves zig-hooks, zig-toml, zigjr, zig-luajit and LuaJIT missing.
>>>>>>> agent/fix-ipc-compile-flake
        src = ./.;

        nativeBuildInputs = [ pkgs.zig_0_16 ];

        buildPhase = ''
<<<<<<< HEAD;
=======
          runHook preBuild
          export ZIG_GLOBAL_CACHE_DIR="$TMPDIR/zig-global-cache"
          export ZIG_LOCAL_CACHE_DIR="$TMPDIR/zig-local-cache"
          mkdir -p "$ZIG_GLOBAL_CACHE_DIR" "$ZIG_LOCAL_CACHE_DIR" "$out"

          # The C++ index analyzer is optional and needs system Clang/LLVM
          # development packages, which this derivation does not provide.
          zig build -Dskip-analyze=true --prefix "$out"
          runHook postBuild
        '';

        # `zig build --prefix` installs straight into $out; stdenv's default
        # installPhase would try `make install` and fail.
        installPhase = ''
          runHook preInstall
          mkdir -p "$out"
          runHook postInstall
        '';
      };

>>>>>>> agent/fix-ipc-compile-flake
      devShells.${system}.default = pkgs.mkShell {
        packages = [
          pkgs.zig_0_16
          pkgs.zls_0_16
        ];
      };
    };
}
