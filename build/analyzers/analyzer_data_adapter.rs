//! Rust port of `build/analyzers/AnalyzerDataAdapter.zig`, kept 1:1: every
//! config table, validation rule, domain bucket, analyzer argument, and
//! stdout-line routing rule below maps to its Zig original.
//!
//! Interaction with the analyzer (VTableIndexAnalyzer.cpp), preserved
//! verbatim by this port:
//! - The analyzer is spawned as `<analyzer> -- <compiler args...>` with no
//!   positional query arguments, so the C++ `parseCommandLine` falls through
//!   to reading queries from standard input.
//! - The brace-set query text `{{<header> <target> <selector...>}, ...}`
//!   (built by `make_analyzer_run`) is written to the analyzer's stdin. The
//!   C++ `readStdinQueries` drains stdin to EOF before doing any AST work,
//!   so writing all of stdin before reading stdout cannot deadlock.
//! - The analyzer's stdout is read until EOF (bounded per run by
//!   `MAX_ANALYZER_OUTPUT_BYTES`); its stderr is inherited, so diagnostics
//!   land directly in the build output.
//! - Exit status: 0 on success, 1 on parse/resolution failure, 2 when a
//!   header could not be opened or the invocation was invalid. Any
//!   non-success status (or signal) becomes `Error::AnalyzerFailed`.
//! - The C++ tool resolves each query's header path relative to the current
//!   working directory (it probes with std::ifstream); the spawned child
//!   inherits this process's CWD, exactly like the Zig original, so a
//!   relative SDK root in the TOML keeps working.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use serde::Deserialize;

// Zig: `const EngineIndexesGenerator = @import("../EngineIndexesGenerator.zig");`
// `crate::engine_indexes_generator` is the Rust port of that module; it
// provides (shapes from build/EngineIndexesGenerator.zig:302-344):
//   pub enum AnalysisKind { Method, Global, Enumerator }
//   pub struct AnalysisRow {
//       pub kind: AnalysisKind,
//       pub owner: String, // Zig: `owner: []const u8 = ""`
//       pub name: String,
//       pub value: String,
//   }
//   pub fn generate_from_analysis(rows: &[AnalysisRow]) -> Result<String, E>
//   // Zig: `generateFromAnalysis(allocator, rows) ![]u8`
use crate::engine_indexes_generator::{AnalysisKind, AnalysisRow, generate_from_analysis};

/// Zig: `const max_analyzer_output_bytes = 64 * 1024 * 1024;` - the per-run
/// stdout cap of the `appendRemaining(.limited(...))` read.
const MAX_ANALYZER_OUTPUT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Deserialize)]
struct RootConfig {
    path: String,
}

#[derive(Deserialize)]
struct ClassConfig {
    header: String,
    name: String,
    methods: Vec<String>,
}

/// One `[[const]]` query: resolves selector constants from one header.
/// Each entry in `names` names either an object-like `#define` macro or a
/// namespace-scope const/constexpr variable whose definition lives in
/// `header` itself; a lone `"*"` selects every constant of the header.
#[derive(Deserialize)]
struct ConstConfig {
    header: String,
    names: Vec<String>,
}

/// One `[[enum]]` query: resolves enumerator values of one enum type
/// found under `header` (possibly nested; `name` may be a qualified
/// name like `Outer::Kind`). Each entry in `enumerators` names one
/// enumerator of that enum; a lone `"*"` selects all of them.
#[derive(Deserialize)]
struct EnumConfig {
    header: String,
    /// Plain enum type name, without the `enum::` target decoration
    /// (the adapter adds it when building the analyzer target token).
    name: String,
    enumerators: Vec<String>,
}

#[derive(Deserialize)]
struct AnalyzerConfig {
    root: RootConfig,
    #[serde(default)]
    class: Vec<ClassConfig>,
    #[serde(rename = "const", default)]
    r#const: Vec<ConstConfig>,
    #[serde(rename = "enum", default)]
    r#enum: Vec<EnumConfig>,
}

#[derive(Debug, Clone)]
pub struct QueryInfo {
    pub header_path: String,
    /// Analyzer target token, verbatim: a class name, `"enum::<Enum>"`,
    /// or the bare `"const::"`.
    pub name: String,
    /// Selector tokens (methods or enumerator names, macro names, or a
    /// lone `*`), passed to the analyzer verbatim.
    pub methods: Vec<String>,
    /// Whether the query is a `const::` constants query (its selectors
    /// are macro/constant names, not methods or enumerators).
    pub is_const: bool,
}

/// Content domain of an SDK query header, deciding which preamble header and
/// domain define the analyzer parses that query under. Determined empirically
/// by running the analyzer on every header listed in `config/raw_data.toml`
/// and mapping each analyzer error to its defining header:
///
/// - `server`: headers under `game/server/`, plus anything under `game/`
///   that is written from the server's point of view (`game/shared/`).
///   The SDK's entity headers form an include cycle (`baseentity.h`
///   <-> `entitylist.h`), so whichever side is wrapped while the other
///   side's guard is already set parses without any preamble at all,
///   producing errors like `unknown type name 'abstract_class'` (defined
///   in `public/tier0/platform.h`), `NULL` (`public/tier0/basetypes.h`),
///   `CUtlVector` (`public/tier1/utlvector.h`), and
///   `edict_t`/`CBaseHandle`/`IServerNetworkable` (`public/edict.h`,
///   `public/eiface.h`, `game/shared/ehandle.h`). In the real engine
///   build, a server translation unit starts with the prelude
///   `game/server/cbase.h`, which includes that tier0/tier1/tier2
///   preamble plus `const.h`/`edict.h`/`eiface.h` before any entity
///   header - so the analyzer force-includes the same prelude with
///   `-include`, together with `-DGAME_DLL`. `GAME_DLL` (or
///   `CLIENT_DLL`) is required because `public/networkvar.h` only
///   defines the `CNetworkVar`/`CNetworkHandle` member macros under
///   `#if defined( CLIENT_DLL ) || defined( GAME_DLL )`.
/// - `client`: headers under `game/client/`, parsed with the prelude
///   `game/client/cbase.h` and `-DCLIENT_DLL`. The client domain also
///   selects the `RecvTable`/`EXTERN_SEND_TABLE` variants in
///   `public/dt_common.h` instead of the server's `SendTable` ones.
/// - `interface`: self-contained interface/global headers (`public/`,
///   `common/`, `utils/`, ...) that need no prelude or domain define.
///
/// Declaration order is load-bearing: the domain buckets in
/// `prepare_analyzer_args` are indexed by the discriminant
/// (`Server` = 0, `Client` = 1, `Interface` = 2), mirroring the Zig
/// `@intFromEnum`/`@enumFromInt` usage.
pub enum AnalyzerDomain {
    Server,
    Client,
    Interface,
}

/// Zig: `fn domainForHeaderPath(header: []const u8) AnalyzerDomain`.
fn domain_for_header_path(header: &str) -> AnalyzerDomain {
    if header.starts_with("game/client/") {
        return AnalyzerDomain::Client;
    }
    // `game/server/` and `game/shared/` headers parse under the server
    // domain (verified for gamerules.h, usercmd.h, recipientfilter.h's
    // class family).
    if header.starts_with("game/") {
        return AnalyzerDomain::Server;
    }
    AnalyzerDomain::Interface
}

/// Owns the prepared invocation data and query metadata for the analyzer.
/// The analyzer parses each query as a separate translation unit but shares
/// the compiler arguments between them, while the domains above need
/// different preludes/defines - so queries are grouped into one invocation
/// (run) per domain.
///
/// Zig: the struct owns an `ArenaAllocator` and must be released with
/// `deinit()`; here the runs own their `String`/`Vec` allocations, so
/// dropping the value releases them.
pub struct PreparedAnalyzerArgs {
    /// One entry per domain that has at least one query, in the fixed
    /// order: server, client, interface.
    pub runs: Vec<AnalyzerRun>,
}

pub struct AnalyzerRun {
    /// Compiler arguments after `--`; the query text travels on stdin.
    pub args: Vec<String>,
    /// Brace-set query payload written to the analyzer's standard input.
    pub query_text: String,
    pub queries: Vec<QueryInfo>,
}

/// Owns one analyzer run's stdout and query metadata.
/// (Zig: arena + `deinit()`; owned `String`/`Vec` here.)
pub struct AnalyzerOutput {
    pub stdout: String,
    pub queries: Vec<QueryInfo>,
}

/// Zig: `std.mem.indexOfAny(u8, value, " \t\r\n{},") != null`.
fn contains_unsupported_query_char(value: &str) -> bool {
    value
        .bytes()
        .any(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'{' | b'}' | b','))
}

/// Zig: `std.Io.Dir.path.join(alloc, &.{ base, child })`.
fn make_joined_path(base: &str, child: &str) -> String {
    Path::new(base).join(child).display().to_string()
}

fn append_include_arg(args: &mut Vec<String>, root_path: &str, subdir: &str) {
    let include_path = if subdir.is_empty() {
        root_path.to_owned()
    } else {
        make_joined_path(root_path, subdir)
    };
    args.push(format!("-I{include_path}"));
}

/// Zig: `appendArgsFrom` - appends every argument of `source` to `args`.
/// (The Zig helper exists for its allocator parameter; the Rust port keeps
/// it so the call sites below read the same.)
fn append_args_from(args: &mut Vec<String>, source: impl IntoIterator<Item = String>) {
    for arg in source {
        args.push(arg);
    }
}

/// Reads an analyzer TOML configuration and prepares one invocation per
/// query domain (see `AnalyzerDomain`): stdin query text plus compiler
/// arguments. The configuration carries a `[root]` table with the SDK path
/// plus `[[class]]`, `[[const]]`, and `[[enum]]` query tables; all of them
/// are optional but at least one query must be present.
///
/// Zig: `prepareAnalyzerArgs(io, toml_path)` takes the process I/O
/// implementation and an arena; the Rust port uses `std` directly and
/// returns owned values. TOML errors map to `Error::Toml`, filesystem
/// errors to `Error::Io`.
pub fn prepare_analyzer_args(toml_path: &str) -> Result<PreparedAnalyzerArgs, Error> {
    let toml_text = std::fs::read_to_string(toml_path)?;
    let config: AnalyzerConfig = toml::from_str(&toml_text)?;

    if config.root.path.is_empty() {
        return Err(Error::EmptySdkRootPath);
    }
    if config.class.is_empty() && config.r#const.is_empty() && config.r#enum.is_empty() {
        return Err(Error::NoAnalyzerQueries);
    }

    // Zig: `var domain_indices: [domain_count]std.ArrayList(QueryInfo) =
    // .{ .empty, .empty, .empty };` - one bucket per `AnalyzerDomain`
    // value, filled in `@intFromEnum` order.
    let mut domain_indices: [Vec<QueryInfo>; 3] = [Vec::new(), Vec::new(), Vec::new()];

    // First pass: validate every query and bucket it into its domain.
    // `[[class]]` targets are taken verbatim; `[[const]]` queries share
    // the bare `const::` target whose selectors each name their own
    // constant; `[[enum]]` target names get the `enum::` decoration here.
    for query in &config.class {
        if query.name == "*" {
            return Err(Error::InvalidClassName);
        }
        // The pre-enum-grammar sentinel; sending it would now make the
        // analyzer parse it as a literal class name.
        if query.name == "const!" {
            return Err(Error::InvalidClassName);
        }
        bucket_query(
            &mut domain_indices,
            &config.root.path,
            &query.header,
            &query.name,
            &query.methods,
            false,
        )?;
    }

    for query in &config.r#const {
        bucket_query(
            &mut domain_indices,
            &config.root.path,
            &query.header,
            "const::",
            &query.names,
            true,
        )?;
    }

    for query in &config.r#enum {
        // `enum::` is added by this adapter; a name that already carries
        // it would double-decorate the analyzer target token.
        if query.name.starts_with("enum::") || query.name == "*" {
            return Err(Error::InvalidEnumName);
        }
        let target = format!("enum::{}", query.name);
        bucket_query(
            &mut domain_indices,
            &config.root.path,
            &query.header,
            &target,
            &query.enumerators,
            false,
        )?;
    }

    // Fixed order: server, client, interface (the Zig original iterates the
    // buckets by domain index, skips empty ones, and `@enumFromInt`s the
    // index back into the domain).
    let mut domain_runs: Vec<AnalyzerRun> = Vec::new();
    let domain_order = [
        AnalyzerDomain::Server,
        AnalyzerDomain::Client,
        AnalyzerDomain::Interface,
    ];
    for (domain, queries) in domain_order.into_iter().zip(domain_indices) {
        if queries.is_empty() {
            continue;
        }
        domain_runs.push(make_analyzer_run(&config.root.path, domain, queries));
    }

    if domain_runs.is_empty() {
        return Err(Error::NoAnalyzerQueries);
    }

    Ok(PreparedAnalyzerArgs { runs: domain_runs })
}

/// Validates one query table and appends it to the bucket of the domain
/// its header belongs to (see `AnalyzerDomain`).
///
/// The same validation applies to every query kind: non-empty header and
/// target, at least one selector, no selector/target/header token that
/// the analyzer's brace-set grammar cannot carry (`QueryInfo.methods`
/// holds the selectors regardless of kind), and `"*"` accepted only as
/// the sole selector.
///
/// - `domain_indices`: one bucket per `AnalyzerDomain` value, filled in
///   discriminant order.
/// - `root_path`: SDK root the `header` is resolved against.
/// - `header`: SDK-relative header path of the query.
/// - `target`: analyzer target token, already decorated (`enum::<Name>`
///   or bare `const::`) where applicable.
/// - `selectors`: method/constant/enumerator selectors, verbatim.
/// - `is_const`: true for `const::` queries.
///
/// Returns the query errors (`EmptyQueryField`, `QueryHasNoMethods`,
/// `UnsupportedQueryToken`, `InvalidWildcardUsage`) on invalid input.
/// (Zig's allocator failures cannot happen here.)
fn bucket_query(
    domain_indices: &mut [Vec<QueryInfo>; 3],
    root_path: &str,
    header: &str,
    target: &str,
    selectors: &[String],
    is_const: bool,
) -> Result<(), Error> {
    if header.is_empty() || target.is_empty() {
        return Err(Error::EmptyQueryField);
    }
    if selectors.is_empty() {
        return Err(Error::QueryHasNoMethods);
    }

    let full_header_path = make_joined_path(root_path, header);
    if contains_unsupported_query_char(&full_header_path) || contains_unsupported_query_char(target)
    {
        return Err(Error::UnsupportedQueryToken);
    }

    for selector in selectors {
        if selector.is_empty() || contains_unsupported_query_char(selector) {
            return Err(Error::UnsupportedQueryToken);
        }
    }

    let mut has_wildcard = false;
    for selector in selectors {
        if selector == "*" {
            has_wildcard = true;
        }
    }
    if has_wildcard && selectors.len() != 1 {
        return Err(Error::InvalidWildcardUsage);
    }

    domain_indices[domain_for_header_path(header) as usize].push(QueryInfo {
        header_path: full_header_path,
        name: target.to_owned(),
        methods: selectors.to_vec(),
        is_const,
    });
    Ok(())
}

/// Builds one domain's analyzer invocation: the query text for standard
/// input, plus the shared include dirs and defines, clang's
/// built-in-header resource dir, and the domain's prelude header and
/// define after `--`.
///
/// The clang resource dir must be passed explicitly: `clang::tooling`'s
/// builtin-header lookup normally derives it from the executable's own
/// path, which never matches for a custom-named tool (zig-out/bin/
/// vtable-index-analyzer), causing `stddef.h file not found` as soon as a
/// query touches system headers. It is resolved up front by asking
/// `clang -print-resource-dir`; when clang is not available the args are
/// still built (the analyzer will report missing basic headers itself).
///
/// Zig: `makeAnalyzerRun(alloc, io, ...)` is fallible on allocation and
/// the resource-dir probe; Rust needs neither, so the run is returned
/// directly. The `queries` bucket moves into the run - the Zig version
/// borrows the same data from the arena.
fn make_analyzer_run(
    root_path: &str,
    domain: AnalyzerDomain,
    queries: Vec<QueryInfo>,
) -> AnalyzerRun {
    let mut query_text = String::new();
    let mut args: Vec<String> = Vec::new();

    query_text.push('{');
    for (query_index, query) in queries.iter().enumerate() {
        if query_index != 0 {
            query_text.push_str(", ");
        }
        query_text.push('{');
        query_text.push_str(&query.header_path);
        query_text.push(' ');
        query_text.push_str(&query.name);
        for method in &query.methods {
            query_text.push(' ');
            query_text.push_str(method);
        }
        query_text.push('}');
    }
    query_text.push('}');
    args.push("--".to_owned());

    let include_dirs = [
        "",
        "public",
        "public/engine",
        "public/tier0",
        "public/tier1",
        "public/mathlib",
        "game/server",
        "game/shared",
        "game/client",
        "common",
        "utils",
    ];

    for subdir in include_dirs {
        append_include_arg(&mut args, root_path, subdir);
    }

    args.push("-resource-dir".to_owned());
    if let Some(resource_dir) = detect_clang_resource_dir() {
        args.push(resource_dir);
    }

    // These defines match the Source SDK 2013 Linux setup used by the
    // analyzer. Keep them here rather than embedding SDK policy in C++.
    //
    // `-DLINUX` is required alongside `-D_LINUX`: `platform.h`'s platform
    // chain checks `defined(LINUX)` and hits its "Define a platform dir
    // for me!" `#error` otherwise.
    //
    // `-m32` was dropped: the analyzer only reads vtable slot indices, which
    // (for the single inheritance these SDK interfaces use) are identical
    // between 32- and 64-bit Itanium layouts, and `-m32` requires 32-bit
    // glibc headers (`gnu/stubs-32.h`) that not every host has.
    let compiler_args = [
        "-DCOMPILER_GCC",
        "-DPOSIX",
        "-D_LINUX",
        "-DLINUX",
        "-DGNUC",
        "-std=gnu++14",
    ];
    append_args_from(&mut args, compiler_args.into_iter().map(String::from));

    // Domain extras. Paths must stay relative to the SDK root (they are
    // probed with std::ifstream in the C++ tool) but separate argv elements,
    // so nothing here needs the UnsupportedQueryToken restrictions.
    match domain {
        AnalyzerDomain::Server => append_args_from(
            &mut args,
            [
                "-DGAME_DLL".to_owned(),
                "-include".to_owned(),
                make_joined_path(root_path, "game/server/cbase.h"),
            ],
        ),
        AnalyzerDomain::Client => append_args_from(
            &mut args,
            [
                "-DCLIENT_DLL".to_owned(),
                "-include".to_owned(),
                make_joined_path(root_path, "game/client/cbase.h"),
            ],
        ),
        AnalyzerDomain::Interface => {} // Self-contained headers need no prelude.
    }

    AnalyzerRun {
        args,
        query_text,
        queries,
    }
}

/// Zig: `detectClangResourceDir(io, alloc) !?[]const u8` - any failure
/// (clang missing, nonzero exit, oversized or multi-token output) maps to
/// `None`, exactly like the Zig `catch return null` chain. The Zig
/// `.limited(4096)` stdout cap becomes a read of at most 4097 bytes
/// whose overflow is rejected below.
fn detect_clang_resource_dir() -> Option<String> {
    let mut child = Command::new("clang")
        .arg("-print-resource-dir")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .ok()?;

    let mut stdout_bytes = Vec::new();
    child
        .stdout
        .take()?
        .take(4097)
        .read_to_end(&mut stdout_bytes)
        .ok()?;
    if stdout_bytes.len() > 4096 {
        return None;
    }
    let stdout = String::from_utf8(stdout_bytes).ok()?;

    let status = child.wait().ok()?;
    if !status.success() {
        return None;
    }

    let trimmed = stdout.trim_matches(|c| matches!(c, ' ' | '\t' | '\r' | '\n'));
    if trimmed.is_empty()
        || trimmed
            .chars()
            .any(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
    {
        return None;
    }
    Some(trimmed.to_owned())
}

/// Runs the analyzer once per domain run, writing each run's query text
/// to its standard input and aggregating the analyzer's standard output
/// and query metadata into one result. The analyzer's diagnostics inherit
/// this process's standard error so they appear directly in build output.
///
/// Zig: `beginAnalyze(io, analyzer_path, prepared)` takes the process I/O
/// implementation; the Rust port uses `std` directly, and the returned
/// output owns its data where the Zig version required
/// `AnalyzerOutput.deinit()`.
///
/// Returns `Err(Error::AnalyzerArgumentsNotPrepared)` when `prepared` has
/// no runs, `Err(Error::AnalyzerFailed)` when any analyzer invocation
/// exits unsuccessfully (the child's stderr was forwarded to this
/// process's stderr), and `Err(Error::AnalyzerOutputTooLarge)` when a
/// run's stdout exceeds `MAX_ANALYZER_OUTPUT_BYTES` (the Zig
/// `.limited(max_analyzer_output_bytes)` stream failure). Spawn and
/// pipe errors map to `Error::Io`.
pub fn begin_analyze(
    analyzer_path: &str,
    prepared: &PreparedAnalyzerArgs,
) -> Result<AnalyzerOutput, Error> {
    if prepared.runs.is_empty() {
        return Err(Error::AnalyzerArgumentsNotPrepared);
    }

    let mut stdout_list: Vec<u8> = Vec::new();
    let mut queries: Vec<QueryInfo> = Vec::new();

    for run in &prepared.runs {
        // Zig: `argv[0] = analyzer_path; @memcpy(argv[1..], run.args);`
        let mut child = Command::new(analyzer_path)
            .args(&run.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;

        {
            let mut stdin = child.stdin.take().unwrap();
            stdin.write_all(run.query_text.as_bytes())?;
            // Dropping `stdin` closes the pipe (Zig: `stdin_file.close(io)`).
        }

        {
            let stdout_file = child.stdout.take().unwrap();
            // Read the child's pipe into the aggregation list (Zig:
            // `reader.interface.appendRemaining(alloc, &stdout_list,
            // .limited(max_analyzer_output_bytes))`). Reading one byte past
            // the limit lets this port detect the capped read's failure.
            let start = stdout_list.len();
            stdout_file
                .take((MAX_ANALYZER_OUTPUT_BYTES + 1) as u64)
                .read_to_end(&mut stdout_list)?;
            if stdout_list.len() - start > MAX_ANALYZER_OUTPUT_BYTES {
                return Err(Error::AnalyzerOutputTooLarge);
            }
        }

        let status = child.wait()?;
        if !status.success() {
            return Err(Error::AnalyzerFailed);
        }
        for query in &run.queries {
            queries.push(query.clone());
        }
    }

    Ok(AnalyzerOutput {
        // Zig treats stdout as raw bytes; the analyzer emits ASCII report
        // lines, so a lossy conversion is a no-op in practice (and any
        // mangled line simply fails to route, like an unrecognized Zig
        // byte slice would).
        stdout: String::from_utf8_lossy(&stdout_list).into_owned(),
        queries,
    })
}

/// Representative data types of constant values, used to validate that
/// the analyzer reported a literal the generator can classify.
enum ConstantKind {
    Integer,
    Boolean,
    Float,
    String,
}

/// Zig: `std.fmt.parseInt(i128, literal, 0)` - signed decimal, plus the
/// base-prefixed forms `0x` (hex), `0o` (octal), and `0b` (binary) with
/// at least one digit after the prefix.
fn parse_i128_base0(literal: &str) -> Option<i128> {
    let (negative, unsigned) = match literal.as_bytes().first() {
        Some(b'-') => (true, &literal[1..]),
        Some(b'+') => (false, &literal[1..]),
        _ => (false, literal),
    };
    if unsigned.len() > 2 {
        let radix = match &unsigned[..2] {
            "0x" => Some(16),
            "0o" => Some(8),
            "0b" => Some(2),
            _ => None,
        };
        if let Some(radix) = radix {
            let magnitude = i128::from_str_radix(&unsigned[2..], radix).ok()?;
            return Some(if negative { -magnitude } else { magnitude });
        }
    }
    literal.parse::<i128>().ok()
}

/// Classifies one analyzer-reported constant literal (`macroValueAsToml`
/// or `apValueAsToml` output) into its representative data type.
///
/// Quoted text is a `string`, `true`/`false` is `boolean`, anything that
/// parses as an integer (including TOML-style `0x`/`0o`/`0b` prefixes)
/// is `integer`, anything else that parses as a float is `float`.
///
/// Returns the kind, or `None` when the literal is not a recognisable
/// value (the caller must fail with `Error::UnexpectedAnalyzerOutput`).
///
/// Limitation: a whole-number float (e.g. `4.0` printed as `4` by
/// `apValueAsToml`) is indistinguishable from an integer constant once
/// printed, and is reported as `integer`.
fn constant_literal_kind(literal: &str) -> Option<ConstantKind> {
    if literal.len() >= 2 && literal.starts_with('"') && literal.ends_with('"') {
        return Some(ConstantKind::String);
    }
    if literal == "true" || literal == "false" {
        return Some(ConstantKind::Boolean);
    }
    if parse_i128_base0(literal).is_some() {
        return Some(ConstantKind::Integer);
    }
    if literal.parse::<f64>().is_ok() {
        return Some(ConstantKind::Float);
    }
    None
}

fn strip_method_annotation(value: &str) -> &str {
    if value.starts_with('"') {
        return value;
    }

    const SIMPLE_ANNOTATIONS: [&str; 2] = ["  (complete destructor)", "  (deleting destructor)"];
    for annotation in SIMPLE_ANNOTATIONS {
        if let Some(stripped) = value.strip_suffix(annotation) {
            return stripped;
        }
    }

    const VIRTUAL_ANNOTATION: &str = "  (virtual destructor: also reserves the next slot, ";
    if let Some(start) = value.find(VIRTUAL_ANNOTATION) {
        if value.ends_with(')') {
            return &value[..start];
        }
    }
    value
}

/// Whether an earlier method row uses the same owner and name for a
/// different slot index.
///
/// Wildcard class queries report every vtable slot, including overloads
/// that share a method name. The previous TOML writer kept those apart by
/// suffixing repeated keys with `@<slot index>`; the adapter reproduces
/// that convention so overloads do not collapse under the generator's
/// last-value-wins handling. A repeated query that reports the same name
/// at the same index is not treated as an overload, so it keeps its
/// original name.
fn method_name_conflicts(rows: &[AnalysisRow], owner: &str, name: &str, value: &str) -> bool {
    for row in rows {
        if row.kind != AnalysisKind::Method || row.owner != owner || row.name != name {
            continue;
        }
        return row.value != value;
    }
    false
}

/// Converts one analyzer stdout report line into a generator analysis row
/// and appends it to `rows`.
///
/// Routing, first matching query wins:
/// 1. `const::` queries (`is_const`): `<header-path>::<Name> = <literal>`
///    becomes a `.global` row named after the constant. The literal is
///    validated with `constant_literal_kind`; the generator repeats that
///    classification to pick the Zig type.
/// 2. `enum::<Enum>` queries: `<Enum>::<Enumerator> = <value>` becomes
///    one `.enumerator` row owned by the enum type; the value must be a
///    signed decimal.
/// 3. class queries: `<Class>::<Method> = <index>` becomes a `.method`
///    row; destructor report annotations are stripped and the index must
///    be an unsigned decimal.
///
/// `queries` holds the metadata of the queries the analyzed output
/// belongs to; a line is routed by the `::`-prefixed forms above.
/// `line` is one trimmed non-empty analyzer stdout line.
///
/// Returns `Err(Error::UnrecognizedAnalyzerOutput)` when no query owns
/// the line and `Err(Error::UnexpectedAnalyzerOutput)` when the owner's
/// value is not classifiable or a report word is empty.
fn add_analyzer_line(
    queries: &[QueryInfo],
    rows: &mut Vec<AnalysisRow>,
    line: &str,
) -> Result<(), Error> {
    let Some(separator) = line.find(" = ") else {
        return Err(Error::UnexpectedAnalyzerOutput);
    };
    let lhs = &line[..separator];
    let raw_value = line[separator + 3..].trim_matches(|c| matches!(c, ' ' | '\t' | '\r'));
    if lhs.is_empty() || raw_value.is_empty() {
        return Err(Error::UnexpectedAnalyzerOutput);
    }

    // 1. Constants: "<header-path>::<Name> = <literal>".
    for query in queries {
        if !query.is_const {
            continue;
        }
        let prefix = format!("{}::", query.header_path);
        if !lhs.starts_with(prefix.as_str()) {
            continue;
        }

        let name = &lhs[prefix.len()..];
        if name.is_empty() {
            return Err(Error::UnexpectedAnalyzerOutput);
        }
        if constant_literal_kind(raw_value).is_none() {
            return Err(Error::UnexpectedAnalyzerOutput);
        }
        rows.push(AnalysisRow {
            kind: AnalysisKind::Global,
            owner: String::new(), // Zig: `owner` defaults to "".
            name: name.to_owned(),
            value: raw_value.to_owned(),
        });
        return Ok(());
    }

    // 2. Enumerators: "<Enum>::<Enumerator> = <value>".
    for query in queries {
        if query.is_const || !query.name.starts_with("enum::") {
            continue;
        }
        let enum_name = &query.name["enum::".len()..];
        if enum_name.is_empty() {
            return Err(Error::UnexpectedAnalyzerOutput);
        }
        let prefix = format!("{}::", enum_name);
        if !lhs.starts_with(prefix.as_str()) {
            continue;
        }

        let enumerator = &lhs[prefix.len()..];
        if enumerator.is_empty() {
            return Err(Error::UnexpectedAnalyzerOutput);
        }
        // The analyzer prints enumerator values as signed decimals.
        if raw_value.parse::<i128>().is_err() {
            return Err(Error::UnexpectedAnalyzerOutput);
        }
        rows.push(AnalysisRow {
            kind: AnalysisKind::Enumerator,
            owner: enum_name.to_owned(),
            name: enumerator.to_owned(),
            value: raw_value.to_owned(),
        });
        return Ok(());
    }

    // 3. Vtable indexes: "<Class>::<Method> = <slot index>".
    for query in queries {
        if query.is_const || query.name.starts_with("enum::") {
            continue;
        }
        let prefix = format!("{}::", query.name);
        if !lhs.starts_with(prefix.as_str()) {
            continue;
        }

        let method = &lhs[prefix.len()..];
        if method.is_empty() {
            return Err(Error::UnexpectedAnalyzerOutput);
        }
        let index = strip_method_annotation(raw_value);
        // Slot indices are plain decimals.
        if index.parse::<u64>().is_err() {
            return Err(Error::UnexpectedAnalyzerOutput);
        }

        let is_wildcard = query.methods.len() == 1 && query.methods[0] == "*";
        let generated_name =
            if is_wildcard && method_name_conflicts(rows, &query.name, method, index) {
                format!("{method}@{index}")
            } else {
                method.to_owned()
            };
        rows.push(AnalysisRow {
            kind: AnalysisKind::Method,
            owner: query.name.to_owned(),
            name: generated_name,
            value: index.to_owned(),
        });
        return Ok(());
    }

    Err(Error::UnrecognizedAnalyzerOutput)
}

/// Converts one analyzer result into `engine_indexes.zig` at
/// `output_path`.
///
/// Every non-empty stdout line becomes an `AnalysisRow` (see
/// `add_analyzer_line`);
/// `engine_indexes_generator::generate_from_analysis` renders those rows
/// and `generate` emits the final Zig source. The result and its query
/// metadata are passed explicitly; no global state is used and no
/// intermediate TOML file is written.
///
/// Returns `Err(Error::EmptyAnalyzerOutput)` when stdout contains no
/// rows, or an analyzer-routing/generator error for malformed output.
/// Filesystem errors from writing `output_path` map to `Error::Io`.
pub fn into_engine_indexes(output_path: &str, analysis: &AnalyzerOutput) -> Result<(), Error> {
    if analysis.stdout.is_empty() {
        return Err(Error::EmptyAnalyzerOutput);
    }

    let mut rows: Vec<AnalysisRow> = Vec::new();
    for raw_line in analysis.stdout.split('\n') {
        let line = raw_line.trim_matches(|c| matches!(c, ' ' | '\t' | '\r'));
        if line.is_empty() {
            continue;
        }
        add_analyzer_line(&analysis.queries, &mut rows, line)?;
    }

    if rows.is_empty() {
        return Err(Error::EmptyAnalyzerOutput);
    }

    let generated =
        generate_from_analysis(&rows).map_err(|error| Error::Generator(Box::new(error)))?;
    std::fs::write(output_path, generated)?;
    Ok(())
}

/// Error set of this adapter. The plain variants map 1:1 to the Zig
/// `error.*` values; `Io`, `Toml`, and `Generator` carry the failure kinds
/// that Zig's open error set propagated (`std.Io`/allocator failures, TOML
/// parse failures, and `EngineIndexesGenerator.generateFromAnalysis`
/// failures respectively). `AnalyzerOutputTooLarge` is the named form of
/// the `appendRemaining(.limited(max_analyzer_output_bytes))` stream
/// failure.
#[derive(Debug)]
pub enum Error {
    EmptySdkRootPath,
    NoAnalyzerQueries,
    InvalidClassName,
    InvalidEnumName,
    EmptyQueryField,
    QueryHasNoMethods,
    UnsupportedQueryToken,
    InvalidWildcardUsage,
    AnalyzerArgumentsNotPrepared,
    AnalyzerFailed,
    AnalyzerOutputTooLarge,
    UnrecognizedAnalyzerOutput,
    UnexpectedAnalyzerOutput,
    EmptyAnalyzerOutput,
    Io(std::io::Error),
    Toml(toml::de::Error),
    Generator(Box<dyn std::error::Error + Send + Sync>),
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Error::Io(error)
    }
}

impl From<toml::de::Error> for Error {
    fn from(error: toml::de::Error) -> Self {
        Error::Toml(error)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::EmptySdkRootPath => write!(f, "the SDK root path is empty"),
            Error::NoAnalyzerQueries => write!(f, "no analyzer queries in the configuration"),
            Error::InvalidClassName => write!(f, "invalid class query name"),
            Error::InvalidEnumName => write!(f, "invalid enum query name"),
            Error::EmptyQueryField => write!(f, "a query field is empty"),
            Error::QueryHasNoMethods => write!(f, "a query has no selectors"),
            Error::UnsupportedQueryToken => {
                write!(
                    f,
                    "a query token carries characters the brace-set grammar cannot"
                )
            }
            Error::InvalidWildcardUsage => write!(f, "'*' must be the only selector of a query"),
            Error::AnalyzerArgumentsNotPrepared => {
                write!(f, "the analyzer arguments were not prepared")
            }
            Error::AnalyzerFailed => write!(f, "the analyzer exited unsuccessfully"),
            Error::AnalyzerOutputTooLarge => {
                write!(f, "the analyzer stdout exceeded the output limit")
            }
            Error::UnrecognizedAnalyzerOutput => {
                write!(f, "an analyzer output line matched no query")
            }
            Error::UnexpectedAnalyzerOutput => {
                write!(f, "an analyzer output line was malformed")
            }
            Error::EmptyAnalyzerOutput => write!(f, "the analyzer produced no rows"),
            Error::Io(error) => write!(f, "I/O error: {error}"),
            Error::Toml(error) => write!(f, "TOML error: {error}"),
            Error::Generator(error) => write!(f, "engine indexes generator error: {error}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(error) => Some(error),
            Error::Toml(error) => Some(error),
            Error::Generator(error) => Some(error.as_ref()),
            _ => None,
        }
    }
}
