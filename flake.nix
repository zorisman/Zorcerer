{
  description = "The new way of creating plugins for Source games";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  # The default flake source copy carries only the `extern/` gitlinks, not the
  # checked-out dependency files that `zig build` needs.
  inputs.self.submodules = true;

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

        # The flake source must include the contents of the `extern/` git
        # submodules; a plain git-tree copy that only carries the gitlinks
        # leaves zig-hooks, zig-toml, zigjr, zig-luajit and LuaJIT missing.
        src = ./.;

        nativeBuildInputs = [ pkgs.zig_0_16 ];

        buildPhase = ''
          runHook preBuild
          export ZIG_GLOBAL_CACHE_DIR="$TMPDIR/zig-global-cache"
          export ZIG_LOCAL_CACHE_DIR="$TMPDIR/zig-local-cache"
          mkdir -p "$ZIG_GLOBAL_CACHE_DIR" "$ZIG_LOCAL_CACHE_DIR" "$out"

          # The C++ index analyzer is optional and needs system Clang/LLVM
          # development packages, which this derivation does not provide.
          # Use the native target so Zig picks up Nix's glibc dynamic linker;
          # the project's default gnu target embeds /lib64, which Zig refuses
          # to run inside the sandbox.
          zig build \
            -Dskip-analyze=true \
            -Dtarget=native \
            --prefix "$out"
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

      devShells.${system}.default = pkgs.mkShell {
        packages = [
          pkgs.zig_0_16
          pkgs.zls_0_16
        ];
      };
    };
}
