//! Cargo builder entry point (`build = "build/main.rs"` in `Cargo.toml`).
//!
//! Hosts the Rust port of `build/build_index_analyzer.zig`'s
//! `addIndexAnalyzer` step: it compiles `build/analyzers/VTableIndexAnalyzer.cpp`
//! with the system C++ compiler against the system Clang/LLVM packages,
//! driven by the include directory, library directory, version, and flag
//! strings `llvm-config` reports. The compiled analyzer is the binary the
//! analyzer adapter's `begin_analyze` runs (that wiring is a later step);
//! this port reproduces the compilation only.
//!
//! Differences forced by the Cargo build-script model (the Zig step used
//! `std.Build`'s declarative build graph):
//! - The `-Dllvm-config`/`-Dindex-cxx` build options have no build-script
//!   counterpart; the overrides come from the `LLVM_CONFIG` and `INDEX_CXX`
//!   environment variables, with the same defaults as the Zig options.
//! - The compiled binary lands in `OUT_DIR/vtable-index-analyzer` instead of
//!   an install step to `zig-out/bin/vtable-index-analyzer`: build scripts
//!   cannot register install steps, so the install dependency is dropped.
//! - Rebuild tracking comes from the `cargo:rerun-if-changed` directive on
//!   the analyzer source (the Zig step's `addFileArg` input).
//! - The `skip-analyze` gating lives in `build.zig` around the step rather
//!   than in the step itself, so it is not part of this port; without it a
//!   Cargo build of this package needs working `llvm-config`/C++ compiler/
//!   libclang-cpp/LLVM development packages on the machine.
//! - The Zig step captured the step's stderr only to work around a Zig 0.16
//!   Run-step quirk (any stderr from a step producing output files counted
//!   as a failure diagnostic); build scripts need no workaround, so the
//!   diagnostics go to stderr directly.
//!
//! The shell script's `set -eu` maps to failing the build (nonzero exit) on
//! the first unsuccessful command; its unquoted, intentionally
//! space-split flag expansions map to `split_whitespace` (no globbing is
//! ever involved without a shell, matching the script's `set -f`).

use std::path::Path;
use std::process::Command;

mod analyzers;
mod engine_indexes_generator;

/// Default of the Zig `llvm-config` build option.
const DEFAULT_LLVM_CONFIG: &str = "llvm-config";
/// Default of the Zig `index-cxx` build option.
const DEFAULT_INDEX_CXX: &str = "clang++";
/// The analyzer source this step compiles - the Zig step's only tracked
/// input (`addFileArg`).
const ANALYZER_SOURCE: &str = "build/analyzers/VTableIndexAnalyzer.cpp";
/// File name of the compiled analyzer inside `OUT_DIR`; the Zig step
/// installed the same binary as `bin/vtable-index-analyzer`.
const ANALYZER_BINARY_NAME: &str = "vtable-index-analyzer";
/// Prefix of every diagnostic this step prints, as in the ported script.
const DIAGNOSTIC_PREFIX: &str = "vtable-index-analyzer";

/// Builder entry point: compiles the vtable index analyzer.
///
/// Queries `llvm-config` for the include directory, library directory,
/// version, compiler flags, linker flags, and system library flags, prints
/// the same diagnostics on stderr as the ported shell script, then invokes
/// the system C++ compiler to produce
/// `OUT_DIR/vtable-index-analyzer`. Fails the build (nonzero exit) when any
/// `llvm-config` query, the compiler version probe, or the compilation
/// itself fails - the behaviour of the ported script's `set -eu` and of its
/// final `exec` of the compiler.
fn main() {
    // Zig: `command.addFileArg(...)` made the source the step's input; this
    // directive is the build-script counterpart for rebuild tracking.
    println!("cargo:rerun-if-changed={ANALYZER_SOURCE}");

    let llvm_config =
        std::env::var("LLVM_CONFIG").unwrap_or_else(|_| DEFAULT_LLVM_CONFIG.to_owned());
    let cxx = std::env::var("INDEX_CXX").unwrap_or_else(|_| DEFAULT_INDEX_CXX.to_owned());

    let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR is always set for build scripts");
    let analyzer_output = Path::new(&out_dir).join(ANALYZER_BINARY_NAME);

    // The script queries llvm-config up front; `set -eu` aborts the build
    // when any query fails. llvm-config returns space-separated
    // compiler/linker flags; splitting these strings into arguments
    // intentionally happens at the compiler invocation below.
    let includedir = llvm_config_query(&llvm_config, &["--includedir"]);
    let libdir = llvm_config_query(&llvm_config, &["--libdir"]);
    let llvm_version = llvm_config_query(&llvm_config, &["--version"]);
    let cxxflags = llvm_config_query(&llvm_config, &["--cxxflags"]);
    let ldflags = llvm_config_query(&llvm_config, &["--ldflags"]);
    let llvm_libs = llvm_config_query(&llvm_config, &["--libs", "--system-libs"]);

    // Informational diagnostics with the same text and order as the
    // script's printf calls. `"$cxx" --version >&2` sent the compiler's
    // version banner to stderr.
    eprintln!("{DIAGNOSTIC_PREFIX}: compiler: {cxx}");
    print_compiler_version(&cxx);
    eprintln!("{DIAGNOSTIC_PREFIX}: LLVM: {llvm_version}");
    eprintln!("{DIAGNOSTIC_PREFIX}: headers: {includedir}");
    eprintln!("{DIAGNOSTIC_PREFIX}: libraries: {libdir}");
    eprintln!("{DIAGNOSTIC_PREFIX}: output: {}", analyzer_output.display());

    // Zig: `exec "$cxx" $cxxflags -stdlib=libstdc++ "$src" $ldflags
    // -Wl,-rpath,"$libdir" -o "$out" -lclang-cpp $llvm_libs`.
    let status = Command::new(&cxx)
        .args(cxxflags.split_whitespace())
        .arg("-stdlib=libstdc++")
        .arg(ANALYZER_SOURCE)
        .args(ldflags.split_whitespace())
        .arg(format!("-Wl,-rpath,{libdir}"))
        .arg("-o")
        .arg(&analyzer_output)
        .arg("-lclang-cpp")
        .args(llvm_libs.split_whitespace())
        .status();

    match status {
        Ok(status) if status.success() => {}
        Ok(status) => fail_build(&format!("the compiler exited with {status}")),
        Err(error) => fail_build(&format!("failed to run the compiler `{cxx}`: {error}")),
    }
}

/// Runs `llvm_config` with `args` and returns its standard output with the
/// trailing newline stripped (the `$()` semantics of the ported shell
/// script). Returns the empty string when the program produces no output.
///
/// Fails the build (nonzero exit via `fail_build`) when the program cannot
/// be spawned or exits unsuccessfully - the `set -e` abort of the ported
/// script.
fn llvm_config_query(llvm_config: &str, args: &[&str]) -> String {
    let output = match Command::new(llvm_config).args(args).output() {
        Ok(output) => output,
        Err(error) => fail_build(&format!("failed to run `{llvm_config}`: {error}")),
    };
    if !output.status.success() {
        fail_build(&format!(
            "`{llvm_config} {}` exited unsuccessfully",
            args.join(" ")
        ));
    }
    String::from_utf8_lossy(&output.stdout)
        .trim_end_matches('\n')
        .to_owned()
}

/// Prints the compiler's version banner to stderr (Zig: `"$cxx" --version
/// >&2`) so the build log shows which compiler produced the analyzer.
///
/// Fails the build (nonzero exit via `fail_build`) when the compiler cannot
/// be spawned or exits unsuccessfully, matching `set -e`.
fn print_compiler_version(cxx: &str) {
    let output = match Command::new(cxx).arg("--version").output() {
        Ok(output) => output,
        Err(error) => fail_build(&format!("failed to run `{cxx} --version`: {error}")),
    };
    if !output.status.success() {
        fail_build(&format!("`{cxx} --version` exited unsuccessfully"));
    }
    eprint!("{}", String::from_utf8_lossy(&output.stdout));
}

/// Prints `message` with this step's diagnostic prefix and exits nonzero,
/// failing the build - the abort path of the ported script's `set -e`.
/// Never returns.
fn fail_build(message: &str) -> ! {
    eprintln!("{DIAGNOSTIC_PREFIX}: {message}");
    std::process::exit(1);
}
