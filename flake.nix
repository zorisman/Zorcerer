{
  description = "The new way of creating plugins for Source games";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  inputs.self.submodules = true;

  outputs =
    { self, nixpkgs }:
    let
      system = "x86_64-linux";
      pkgs = nixpkgs.legacyPackages.${system};
    in
    {
      packages.${system} = {
        default = pkgs.rustPlatform.buildRustPackage {
          pname = "zorcerer";
          version = "0.1.0";
          src = ./.;

          # Needs a Cargo.lock in the repo root, tracked by git
          # (`cargo generate-lockfile && git add Cargo.lock`).
          cargoLock.lockFile = ./Cargo.lock;
        };

        # TEMPORARY(zig): the old Zig build, kept only while the Rust rewrite
        # is in progress. Build it with `nix build .#zig-legacy`.
        # Delete this whole attribute once the rewrite is done.
        zig-legacy = pkgs.stdenv.mkDerivation {
          pname = "zorcerer-zig";
          version = "0.1.0";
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

          installPhase = ''
            runHook preInstall
            mkdir -p "$out"
            runHook postInstall
          '';
        };
      };

      devShells.${system}.default = pkgs.mkShell {
        packages = with pkgs; [
          rustc
          cargo
          clippy
          rustfmt
          rust-analyzer
          libllvm
          clang

          # TEMPORARY(zig): Zig toolchain and language server, only needed
          # while the old Zig code is still around. Remove both when done.
          zig_0_16
          zls_0_16
        ];

        # Lets rust-analyzer find the standard library sources.
        RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";
      };
    };
}
