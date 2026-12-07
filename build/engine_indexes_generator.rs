//! Build-time generator that renders the engine index table as Rust
//! source - the Rust port of `build/EngineIndexesGenerator.zig`. The
//! parsing rules, validation structure, classification order, duplicate
//! handling, and last-value-wins behavior below map 1:1 to the Zig
//! original; the emitted language and the generated-name convention are
//! the two deliberate changes:
//! - the output is Rust source instead of Zig source;
//! - generated constant names follow the Rust naming convention for
//!   constants (SCREAMING_SNAKE_CASE) instead of the Zig output's
//!   snake_case.
//!
//! The build script invokes it through
//! `crate::analyzers::analyzer_data_adapter::into_engine_indexes` after
//! the C++ analyzer reports its results; no intermediate TOML file is
//! involved. `generate_from_analysis` accepts typed analyzer rows and
//! renders them into the flat-key form parsed by `generate`. The caller
//! decides the destination path; the Rust runtime consumes the generated
//! module as `crate::codegen::indexes`.
//!
//! Supported TOML-like forms (unchanged from the Zig original):
//!
//!   ["class::IVEngineServer"]
//!   ChangeTeam = 97
//!
//! or flat keys:
//!
//!   "IVEngineServer::ChangeTeam" = 97
//!
//! Global constants use:
//!
//!   ["global::Variables"]
//!   CVAR_INTERFACE_VERSION = "VEngineCvar004"
//!
//! Enumerator tables use:
//!
//!   [enum::IN_BUTTONS]
//!   FIRST = 1
//!
//! and emit an `isize` associated constant inside a `pub struct`/`impl`
//! pair named after the enum. Class sections emit `usize` associated
//! constants the same way; global values are emitted as top-level Rust
//! constants, not as a type. The flat-key parser also accepts unquoted
//! keys, even though TOML keys containing ':' should be quoted by a TOML
//! parser.
//!
//! Rust-targeted deviations from the Zig original:
//! - Rust has no quoted-identifier syntax (`@"..."`), so member names
//!   that are not identifiers - the adapter's overload-disambiguated
//!   `Name@slot` names and quoted TOML keys carrying symbols - are
//!   sanitized: every character outside `[A-Za-z0-9_]` becomes `_`
//!   (`GetCommands@17` is emitted as `GET_COMMANDS_17`). The Zig
//!   original's rejected-character restriction on quoted names (`"`,
//!   `\`, LF, CR) is kept, so those names still fail instead of being
//!   sanitized. Because every member is now emitted under its generated
//!   name, the generated-name check applies to quoted members too (the
//!   Zig original's quoted emission bypassed it).
//! - Names are validated against Rust identifier rules and the keyword
//!   list rustc rejects (see `is_rust_keyword`), not Zig's.
//! - The Zig `Allocator` parameters have no Rust counterpart: inputs are
//!   borrowed `&str`s and results are owned `String`s/`Vec`s that release
//!   themselves on drop, so the Zig `defer`/`errdefer` cleanups disappear
//!   with ownership.
//! - Parsing deviations inherent to the Rust standard library (see
//!   `parse_usize_base0` and `classify_global_value`): Rust's integer and
//!   float parsers reject the digit-grouping underscores (`1_000`) and
//!   the hexadecimal-float spellings that Zig 0.16.0's `std.fmt`
//!   accepts, so such literals classify as unsupported instead of
//!   integer/float.

/// One generated associated constant inside a class or enum `impl`
/// block. `name` is the source member name; the emitted Rust identifier
/// is its sanitized SCREAMING_SNAKE_CASE form (computed in `generate`).
struct Method {
    /// Method or enumerator name, verbatim.
    name: String,
    /// Slot index for class methods (non-negative) or enumerator value
    /// (possibly negative).
    value: i64,
    /// Whether to emit `isize` (enum values) instead of `usize`
    /// (class vtable indices).
    is_signed: bool,
}

/// One emitted type: a Source class vtable or a C++ enum type, rendered
/// as a `pub struct` plus an `impl` block of associated constants.
/// Members accumulate in first-seen order; repeated names keep the last
/// value (see `put_method`). `ensure_class` keeps the list free of
/// duplicate class names.
struct Class {
    /// Type name, always a valid Rust identifier (emitted verbatim, so
    /// the PascalCase Source class name carries over unchanged).
    name: String,
    /// Members in insertion order.
    methods: Vec<Method>,
}

/// Zig type used for one generated global constant, mapped to its Rust
/// counterpart.
#[derive(Clone, Copy, PartialEq, Eq)]
enum GlobalKind {
    /// A quoted literal, emitted as `&'static str`.
    String,
    /// An unsigned decimal, emitted as `usize`.
    Integer,
    /// A negative decimal, emitted as `isize`.
    SignedInteger,
    /// `true` or `false`, emitted as `bool`.
    Boolean,
    /// Any other float literal, emitted as `f64`.
    Float,
}

/// One generated top-level constant. `value` holds the literal text that
/// is emitted inside a Rust string constant when the kind is `String`
/// (already unquoted); the other kinds emit it verbatim.
struct GlobalVariable {
    /// Source name of the constant; emitted as its sanitized
    /// SCREAMING_SNAKE_CASE form.
    name: String,
    /// Literal to emit after the type annotation.
    value: String,
    /// Rust type and escaping to apply to `value`.
    kind: GlobalKind,
}

/// Zig: `const whitespace = " \t\r\n";` used with `std.mem.trim`.
fn trim(text: &str) -> &str {
    text.trim_matches(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
}

/// Parses the supported index-file format and returns Rust source code.
///
/// `source` is the complete index-file text: TOML-like section tables
/// (`["class::Name"]`, `[enum::Name]`, `[global::Table]`, or a bare
/// `[Name]`) plus `key = value` assignments, or flat composite keys
/// (`"Class::Method" = 9`, `"global::Const" = "value"`); see the module
/// documentation for the supported forms. The returned `String` is a Rust
/// module body - top-level `pub const` items for globals and a
/// `pub struct`/`impl` pair with associated constants per class or enum -
/// owned by the caller; on `Err` nothing is produced. Generated names
/// follow the Rust constant-naming convention (SCREAMING_SNAKE_CASE),
/// and member names that cannot be Rust identifiers are sanitized (see
/// the module documentation).
///
/// Fails with the named variants of `Error` (the Zig `error.*` values):
/// invalid class/enum names (`InvalidClassName`), malformed assignments
/// (`InvalidAssignment`), members without an owning class
/// (`MethodWithoutClass`), member names rejected by the Rust validation
/// rules (`InvalidMethodName`, `InvalidQuotedMethodName`,
/// `InvalidGeneratedMethodName`, `InvalidGeneratedGlobalName`), global
/// literals that cannot be typed (`InvalidGlobalValue`), non-decimal
/// member values or out-of-range vtable indices (`InvalidIndex`), and
/// generated-name conflicts within globals or one class
/// (`DuplicateGeneratedGlobalName`, `DuplicateGeneratedMethodName`).
pub fn generate(source: &str) -> Result<String, Error> {
    let mut classes: Vec<Class> = Vec::new();
    // Zig: `defer` releases the class method lists and the vector; here
    // dropping `classes` releases everything with it.
    let mut global_variables: Vec<GlobalVariable> = Vec::new();

    let mut current_class: Option<&str> = None;
    let mut current_section_is_global = false;
    let mut current_section_is_enum = false;

    for raw_line in source.split('\n') {
        let mut line = trim(raw_line);
        if line.is_empty() {
            continue;
        }

        // The input format only uses '#' for comments, not inside names/values.
        if let Some(comment_at) = line.find('#') {
            line = trim(&line[..comment_at]);
            if line.is_empty() {
                continue;
            }
        }

        if line.starts_with('[') && line.ends_with(']') {
            let mut section = trim(&line[1..line.len() - 1]);
            section = unquote(section);
            if let Some(class_name) = section.strip_prefix("class::") {
                if !is_rust_identifier(class_name) {
                    return Err(Error::InvalidClassName);
                }
                current_class = Some(class_name);
                current_section_is_global = false;
                current_section_is_enum = false;
                ensure_class(&mut classes, class_name);
            } else if let Some(enum_name) = section.strip_prefix("enum::") {
                if !is_rust_identifier(enum_name) {
                    return Err(Error::InvalidClassName);
                }
                current_class = Some(enum_name);
                current_section_is_global = false;
                current_section_is_enum = true;
                ensure_class(&mut classes, enum_name);
            } else if section.starts_with("global::") {
                current_class = None;
                current_section_is_global = true;
                current_section_is_enum = false;
            } else {
                if !is_rust_identifier(section) {
                    return Err(Error::InvalidClassName);
                }
                current_class = Some(section);
                current_section_is_global = false;
                current_section_is_enum = false;
                ensure_class(&mut classes, section);
            }
            continue;
        }

        let Some(equals_at) = line.find('=') else {
            return Err(Error::InvalidAssignment);
        };
        let mut key = trim(&line[..equals_at]);
        let key_was_quoted = is_quoted_toml_key(key);
        let value_text = trim(&line[equals_at + 1..]);
        key = unquote(key);
        if key.is_empty() || value_text.is_empty() {
            return Err(Error::InvalidAssignment);
        }

        let mut class_name: Option<&str> = None;
        let member_name: &str;
        // Zig: `var member_name_is_quoted = false;` - the initializer is
        // never read because both branches below assign it.
        let member_name_is_quoted: bool;
        let mut is_global = current_section_is_global;
        if let Some(separator) = key.find("::") {
            // A composite key names its own owner, so it is never part of
            // an enum section that may still be active.
            current_section_is_enum = false;
            let raw_class_name = trim(&key[..separator]);
            let raw_member_name = trim(&key[separator + 2..]);
            let owner = unquote(raw_class_name);
            member_name = unquote(raw_member_name);
            // Composite keys are quoted in TOML because they contain ':'.
            // Track the quoting exactly like the Zig original: it routes
            // the member-name validation below.
            member_name_is_quoted = key_was_quoted && !is_rust_identifier(member_name);
            is_global = owner == "global";
            class_name = Some(owner);
        } else {
            member_name = key;
            member_name_is_quoted = key_was_quoted;
            if !is_global {
                class_name = Some(current_class.ok_or(Error::MethodWithoutClass)?);
            }
        }

        if is_global || !member_name_is_quoted {
            if !is_rust_identifier(member_name) {
                return Err(Error::InvalidMethodName);
            }
        } else if !is_valid_quoted_identifier(member_name) {
            return Err(Error::InvalidQuotedMethodName);
        }
        // Rust carries no quoted identifiers, so non-identifier characters
        // become '_' before the SCREAMING_SNAKE_CASE conversion the Rust
        // naming convention uses. Every member is emitted under this
        // generated name (the Zig original's quoted emission bypassed the
        // snake name), so the generated-name checks below apply to quoted
        // members too.
        let sanitized_name = sanitize_identifier(member_name);
        let generated_name = to_screaming_snake_case(&sanitized_name);
        if !is_global && !is_rust_identifier(&generated_name) {
            return Err(Error::InvalidGeneratedMethodName);
        }
        if is_global && !is_rust_identifier(&generated_name) {
            return Err(Error::InvalidGeneratedGlobalName);
        }

        if is_global {
            let kind = classify_global_value(value_text).ok_or(Error::InvalidGlobalValue)?;
            let value = if kind == GlobalKind::String {
                unquote(value_text)
            } else {
                value_text
            };
            put_global_variable(&mut global_variables, member_name, value, kind);
            continue;
        }

        let actual_class_name = class_name.ok_or(Error::MethodWithoutClass)?;
        if !is_rust_identifier(actual_class_name) {
            return Err(Error::InvalidClassName);
        }

        if current_section_is_enum {
            let value = value_text.parse::<i64>().map_err(|_| Error::InvalidIndex)?;
            put_method(&mut classes, actual_class_name, member_name, value, true);
        } else {
            let index = value_text
                .parse::<usize>()
                .map_err(|_| Error::InvalidIndex)?;
            let value = i64::try_from(index).map_err(|_| Error::InvalidIndex)?;
            put_method(&mut classes, actual_class_name, member_name, value, false);
        }
    }

    let mut output = String::new();
    output.push_str("// Generated by engine_indexes_generator.rs. Do not edit manually.\n\n");

    for (variable_index, variable) in global_variables.iter().enumerate() {
        let sanitized_name = sanitize_identifier(&variable.name);
        let generated_name = to_screaming_snake_case(&sanitized_name);

        for previous in &global_variables[..variable_index] {
            let previous_sanitized = sanitize_identifier(&previous.name);
            let previous_generated = to_screaming_snake_case(&previous_sanitized);
            if generated_name == previous_generated {
                return Err(Error::DuplicateGeneratedGlobalName);
            }
        }

        match variable.kind {
            GlobalKind::String => {
                append_fmt(
                    &mut output,
                    format!("pub const {}: &'static str = \"", generated_name),
                );
                append_escaped_string(&mut output, &variable.value);
                output.push_str("\";\n");
            }
            GlobalKind::Integer => append_fmt(
                &mut output,
                format!(
                    "pub const {}: usize = {};\n",
                    generated_name, variable.value
                ),
            ),
            GlobalKind::SignedInteger => append_fmt(
                &mut output,
                format!(
                    "pub const {}: isize = {};\n",
                    generated_name, variable.value
                ),
            ),
            GlobalKind::Boolean => append_fmt(
                &mut output,
                format!("pub const {}: bool = {};\n", generated_name, variable.value),
            ),
            GlobalKind::Float => append_fmt(
                &mut output,
                format!("pub const {}: f64 = {};\n", generated_name, variable.value),
            ),
        }
    }
    if !global_variables.is_empty() {
        output.push('\n');
    }

    for class in &classes {
        // Zig: `pub const {name} = struct {` - the Rust counterpart of a
        // struct of constants is a type with associated constants in an
        // `impl` block. The class name is emitted verbatim (a valid Rust
        // identifier), keeping the PascalCase Source class name.
        append_fmt(&mut output, format!("pub struct {};\n", class.name));
        append_fmt(&mut output, format!("impl {} {{\n", class.name));

        for (method_index, method) in class.methods.iter().enumerate() {
            let sanitized_name = sanitize_identifier(&method.name);
            let generated_name = to_screaming_snake_case(&sanitized_name);

            // Compare the actual generated names: sanitization can map two
            // distinct source names onto one emitted identifier, and the
            // duplicate check rejects that just like the Zig original's
            // generated-name collisions.
            for previous in &class.methods[..method_index] {
                let previous_sanitized = sanitize_identifier(&previous.name);
                let previous_generated = to_screaming_snake_case(&previous_sanitized);
                if generated_name == previous_generated {
                    return Err(Error::DuplicateGeneratedMethodName);
                }
            }

            let type_name = if method.is_signed { "isize" } else { "usize" };
            append_fmt(
                &mut output,
                format!(
                    "    pub const {}: {} = {};\n",
                    generated_name, type_name, method.value
                ),
            );
        }

        output.push_str("}\n\n");
    }

    Ok(output)
}

/// What one analysis row represents, which decides the flat-key prefix
/// `generate_from_analysis` gives it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AnalysisKind {
    /// A virtual-method vtable slot index; `owner` is the class name.
    Method,
    /// A namespace-scope or macro constant emitted at file scope.
    Global,
    /// An enum enumerator; `owner` is the enum type name. Enumerator
    /// values are emitted as `isize` because C++ enums may be negative.
    Enumerator,
}

/// One analyzer result handed directly to the generator, without an
/// intermediate TOML document.
pub struct AnalysisRow {
    /// Interpretation of `owner` and `value`.
    pub kind: AnalysisKind,
    /// Class name for `AnalysisKind::Method`, enum type name for
    /// `AnalysisKind::Enumerator`. Ignored for `AnalysisKind::Global`,
    /// which always emits at file scope (the Zig original defaults it to
    /// an empty string).
    pub owner: String,
    /// Method, enumerator, or constant name, verbatim.
    pub name: String,
    /// Decimal slot/enumerator value for `AnalysisKind::Method` and
    /// `AnalysisKind::Enumerator`; a literal (quoted string, integer,
    /// boolean, or float) for `AnalysisKind::Global`.
    pub value: String,
}

/// Renders analyzer result rows as the flat-key format accepted by
/// `generate` and returns the generated Rust source.
///
/// Rows are rendered in input order; classes accumulate into `pub
/// struct`/`impl` pairs of `usize` vtable indices, enum types into pairs
/// of `isize` values, and global constants stay top-level. Duplicate
/// names keep the last value, matching `generate`'s regular behavior. The
/// returned `String` is owned by the caller.
///
/// Errors are those of `generate`, including invalid names, non-decimal
/// method values, and unsupported global literals.
pub fn generate_from_analysis(rows: &[AnalysisRow]) -> Result<String, Error> {
    let mut source = String::new();

    for row in rows {
        match row.kind {
            AnalysisKind::Method => source.push_str(&format!(
                "\"{}::{}\" = {}\n",
                row.owner, row.name, row.value
            )),
            AnalysisKind::Enumerator => source.push_str(&format!(
                "[enum::{}]\n{} = {}\n",
                row.owner, row.name, row.value
            )),
            AnalysisKind::Global => {
                source.push_str(&format!("\"global::{}\" = {}\n", row.name, row.value))
            }
        }
    }

    generate(&source)
}

/// Classifies a global constant literal from the flat-key format.
///
/// Quoted text is a string, `true`/`false` is a boolean, an unsigned
/// decimal is an integer, a negative decimal is a signed integer, and
/// any other float-parsable text is a float.
///
/// Returns the kind, or `None` when the literal is not supported.
///
/// The integer checks reproduce this project's Zig 0.16.0 toolchain
/// behavior for `std.fmt.parseInt` base 0 (see `parse_usize_base0`); the
/// float check uses Rust's `f64` parser, which - unlike Zig's
/// `std.fmt.parseFloat` - rejects digit-grouping underscores and
/// hexadecimal-float spellings.
fn classify_global_value(value_text: &str) -> Option<GlobalKind> {
    if value_text.len() >= 2 && value_text.starts_with('"') && value_text.ends_with('"') {
        return Some(GlobalKind::String);
    }
    if value_text == "true" || value_text == "false" {
        return Some(GlobalKind::Boolean);
    }
    if parse_usize_base0(value_text).is_some() {
        return Some(GlobalKind::Integer);
    }
    if parse_isize_base0(value_text).is_some() {
        return Some(GlobalKind::SignedInteger);
    }
    if value_text.parse::<f64>().is_ok() {
        return Some(GlobalKind::Float);
    }
    None
}

/// Splits one optional leading sign from a numeric literal. Returns the
/// negation flag and the remaining digit text.
fn split_sign(text: &str) -> (bool, &str) {
    match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    }
}

/// Splits a radix-0 numeric tail into its `0x`/`0o`/`0b` prefix (both
/// letter cases, as accepted by this project's Zig 0.16.0 toolchain) and
/// the digits that follow, or `(10, text)` when there is no prefix. A
/// two-character tail like `"0x"` is treated as prefix-less, so it fails
/// to parse as a decimal, matching Zig's error.
fn radix_prefix_and_digits(text: &str) -> (u32, &str) {
    if text.len() <= 2 {
        return (10, text);
    }
    match &text[..2] {
        "0x" | "0X" => (16, &text[2..]),
        "0o" | "0O" => (8, &text[2..]),
        "0b" | "0B" => (2, &text[2..]),
        _ => (10, text),
    }
}

/// Parses digits in the given radix into `i128` so the full signed 64-bit
/// range (including `isize::MIN`) is covered before the caller narrows.
/// Like Rust's other parsers, this rejects the underscores that Zig 0.16.0
/// accepts.
fn parse_digits_with_radix(digits: &str, radix: u32) -> Option<i128> {
    i128::from_str_radix(digits, radix).ok()
}

/// Zig: `std.fmt.parseInt(usize, text, 0)` - optional sign,
/// `0x`/`0o`/`0b` prefixes (both letter cases), plain decimal otherwise
/// (a leading `0` no longer selects octal in this toolchain). A negative
/// literal only fits when its magnitude is zero, mirroring Zig's `-0`.
/// Rust rejects the digit-grouping underscores Zig accepts (documented at
/// module level).
fn parse_usize_base0(text: &str) -> Option<usize> {
    let (negative, digits) = split_sign(text);
    let (radix, digits) = radix_prefix_and_digits(digits);
    let magnitude = parse_digits_with_radix(digits, radix)?;
    if negative && magnitude != 0 {
        return None;
    }
    usize::try_from(magnitude).ok()
}

/// Zig: `std.fmt.parseInt(isize, text, 0)` with the same grammar as
/// `parse_usize_base0`, including `isize::MIN` and prefix forms such as
/// `-0x1F`.
fn parse_isize_base0(text: &str) -> Option<isize> {
    let (negative, digits) = split_sign(text);
    let (radix, digits) = radix_prefix_and_digits(digits);
    let magnitude = parse_digits_with_radix(digits, radix)?;
    let value = if negative { -magnitude } else { magnitude };
    isize::try_from(value).ok()
}

/// Ensures `classes` contains a class named `class_name`, appending an
/// empty one when absent. Called with names already validated as Rust
/// identifiers. Infallible (unlike the Zig original, whose only failure
/// mode is allocator exhaustion).
fn ensure_class(classes: &mut Vec<Class>, class_name: &str) {
    for class in classes.iter() {
        if class.name == class_name {
            return;
        }
    }
    classes.push(Class {
        name: class_name.to_owned(),
        methods: Vec::new(),
    });
}

/// Stores one member under `class_name`, appending the class (empty) and
/// then the member when absent. When the member name already exists, its
/// value and signedness are overwritten: last value wins if the same
/// method appears more than once. Infallible (see `ensure_class`).
fn put_method(
    classes: &mut Vec<Class>,
    class_name: &str,
    method_name: &str,
    value: i64,
    is_signed: bool,
) {
    let mut class_index: Option<usize> = None;
    for (index, class) in classes.iter().enumerate() {
        if class.name == class_name {
            class_index = Some(index);
            break;
        }
    }

    let class_index = match class_index {
        Some(index) => index,
        None => {
            classes.push(Class {
                name: class_name.to_owned(),
                methods: Vec::new(),
            });
            classes.len() - 1
        }
    };

    let class = &mut classes[class_index];
    for method in &mut class.methods {
        if method.name == method_name {
            // Last value wins if the same method appears more than once.
            method.value = value;
            method.is_signed = is_signed;
            return;
        }
    }

    class.methods.push(Method {
        name: method_name.to_owned(),
        value,
        is_signed,
    });
}

/// Stores one global constant: updates the value and kind of an existing
/// entry (the original name is kept), or appends a new entry. Infallible
/// (see `ensure_class`).
fn put_global_variable(
    variables: &mut Vec<GlobalVariable>,
    name: &str,
    value: &str,
    kind: GlobalKind,
) {
    for variable in variables.iter_mut() {
        if variable.name == name {
            variable.value = value.to_owned();
            variable.kind = kind;
            return;
        }
    }
    variables.push(GlobalVariable {
        name: name.to_owned(),
        value: value.to_owned(),
        kind,
    });
}

/// Maps every character outside `[A-Za-z0-9_]` to `_` so a member name can
/// be carried as a Rust identifier. Rust has no quoted-identifier syntax
/// like Zig's `@"..."`, so the names the Zig generator emitted as quoted
/// identifiers - the adapter's overload-disambiguated `Name@slot` names
/// and quoted TOML keys carrying symbols - are sanitized instead: each
/// non-identifier character becomes one `_` (`GetCommands@17` becomes
/// `GetCommands_17` before the case conversion). The characters the Zig
/// original rejected outright on quoted names (`"`, `\`, LF, CR) never
/// reach this function - `generate` fails them earlier with
/// `InvalidQuotedMethodName`.
fn sanitize_identifier(name: &str) -> String {
    name.chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '_' {
                character
            } else {
                '_'
            }
        })
        .collect()
}

/// Appends `value` to `output` with the characters that must not appear
/// raw in a double-quoted string literal escaped: `\` as `\\`, `"` as
/// `\"`, and the control characters `\n`, `\r`, `\t` as their
/// two-character escapes. The escape set is the Zig original's and is
/// valid in Rust string literals too; every other character (including
/// non-ASCII) is copied verbatim, byte-for-byte like the Zig original.
fn append_escaped_string(output: &mut String, value: &str) {
    for character in value.chars() {
        match character {
            '\\' => output.push_str("\\\\"),
            '"' => output.push_str("\\\""),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            _ => output.push(character),
        }
    }
}

/// Whether `text` is a double-quoted TOML key.
fn is_quoted_toml_key(text: &str) -> bool {
    text.len() >= 2 && text.starts_with('"') && text.ends_with('"')
}

/// The character restriction the Zig original applied to quoted member
/// names, kept verbatim: a quoted TOML key's member portion may not be
/// empty and may not contain `"`, `\`, newline, or carriage return. The
/// Zig version used it to guard its quoted-identifier emission; the Rust
/// generator keeps the rejection so the original error path survives,
/// while other non-identifier characters are sanitized (see
/// `sanitize_identifier`).
fn is_valid_quoted_identifier(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    for character in name.chars() {
        if character == '"' || character == '\\' || character == '\n' || character == '\r' {
            return false;
        }
    }
    true
}

/// Strips one layer of surrounding double quotes, if present, and returns
/// the inner text; otherwise returns `text` unchanged. The quotes are
/// plain delimiters - no escape processing happens, matching the Zig
/// original's substring slice.
fn unquote(text: &str) -> &str {
    if text.len() >= 2 && text.starts_with('"') && text.ends_with('"') {
        &text[1..text.len() - 1]
    } else {
        text
    }
}

/// Whether `name` can be written as a plain Rust identifier: non-empty,
/// not the lone `_` (kept from the Zig original, which rejects it even
/// though rustc accepts the anonymous-const spelling), starting with an
/// ASCII letter or `_`, continuing with ASCII letters, digits, or `_`,
/// and not rejected by rustc as a keyword or reserved word (see
/// `is_rust_keyword`). The ASCII charset mirrors the Zig original's
/// byte-wise checks; non-ASCII characters fail those checks here too.
fn is_rust_identifier(name: &str) -> bool {
    if name.is_empty() || name == "_" {
        return false;
    }

    for (index, character) in name.chars().enumerate() {
        let is_alpha = character.is_ascii_alphabetic() || character == '_';
        let is_digit = character.is_ascii_digit();
        if index == 0 {
            if !is_alpha {
                return false;
            }
        } else if !is_alpha && !is_digit {
            return false;
        }
    }

    !is_rust_keyword(name)
}

/// Whether `name` is a word rustc rejects in an identifier position. The
/// list was verified empirically against this project's rustc toolchain
/// (edition 2024) by compiling `pub const <name>: usize = 1;` for every
/// candidate: the strict keywords (including `Self`, `async`, and
/// `await`), the reserved words (`abstract` through `yield`), and
/// edition 2024's reserved `gen`. Words the toolchain accepts as
/// identifiers - `catch`, `macro_rules`, `union`, and all the Zig-only
/// keywords of the original list (`defer`, `error`, `switch`, `var`,
/// ...) - are deliberately absent, so names like those stay valid.
fn is_rust_keyword(name: &str) -> bool {
    const KEYWORDS: &[&str] = &[
        "as", "abstract", "async", "await", "become", "box", "break", "const", "continue", "crate",
        "dyn", "else", "enum", "extern", "false", "final", "fn", "for", "gen", "if", "impl", "in",
        "let", "loop", "macro", "match", "mod", "move", "mut", "override", "priv", "pub", "ref",
        "return", "self", "Self", "static", "struct", "super", "trait", "true", "try", "type",
        "typeof", "unsafe", "unsized", "use", "virtual", "where", "while", "yield",
    ];

    for keyword in KEYWORDS.iter() {
        if *keyword == name {
            return true;
        }
    }
    false
}

/// Converts a sanitized member name to the SCREAMING_SNAKE_CASE name the
/// Rust constant-naming convention uses: the same boundary rules as the
/// Zig original's snake_case conversion (an `_` is inserted before each
/// uppercase letter that follows a lowercase letter or digit
/// (`GetURL` -> `GET_URL`) or that starts the last letter of an acronym
/// (`HTTPServer` -> `HTTP_SERVER`)), but every letter is uppercased.
/// Input is expected pre-sanitized `[A-Za-z0-9_]` text (see
/// `sanitize_identifier`); any other characters pass their non-letter
/// bytes through unchanged.
fn to_screaming_snake_case(name: &str) -> String {
    let mut result = String::new();
    let characters: Vec<char> = name.chars().collect();

    for (index, &character) in characters.iter().enumerate() {
        let previous = if index == 0 {
            '\0'
        } else {
            characters[index - 1]
        };
        let next = if index + 1 == characters.len() {
            '\0'
        } else {
            characters[index + 1]
        };
        let is_upper = character.is_ascii_uppercase();
        let previous_is_lower_or_digit = previous.is_ascii_lowercase() || previous.is_ascii_digit();
        let acronym_boundary = previous.is_ascii_uppercase() && next.is_ascii_lowercase();

        if index != 0 && is_upper && (previous_is_lower_or_digit || acronym_boundary) {
            result.push('_');
        }

        result.push(character.to_ascii_uppercase());
    }

    result
}

/// Zig: `appendFmt(allocator, output, format, args)` - formats `formatted`
/// (produced by `format!` at the call site, replacing
/// `std.fmt.allocPrint`) and appends it to `output`. The helper keeps the
/// call sites shaped like the Zig original.
fn append_fmt(output: &mut String, formatted: String) {
    output.push_str(&formatted);
}

/// Error set of the generator; the variants map 1:1 to the Zig
/// `error.*` values of `build/EngineIndexesGenerator.zig`, now targeting
/// the Rust names and literals the port emits. The Zig allocator
/// failures have no Rust counterpart (allocations there are infallible by
/// API), so they do not appear here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// A class or enum section (or a composite key's owner) is not a
    /// valid Rust identifier.
    InvalidClassName,
    /// An assignment line has no `=`, or its key or value is empty.
    InvalidAssignment,
    /// A member assignment has neither an owning class section nor a
    /// composite key naming its owner.
    MethodWithoutClass,
    /// A plain or global member name is not a valid Rust identifier.
    InvalidMethodName,
    /// A quoted member name contains the characters the original
    /// rejected on quoted identifiers (`"`, `\`, LF, CR) instead of
    /// having them sanitized.
    InvalidQuotedMethodName,
    /// The sanitized SCREAMING_SNAKE_CASE name generated for a member is
    /// not a valid Rust identifier (for example after sanitization it
    /// starts with a digit).
    InvalidGeneratedMethodName,
    /// The sanitized SCREAMING_SNAKE_CASE name generated for a global
    /// constant is not a valid Rust identifier.
    InvalidGeneratedGlobalName,
    /// A global constant literal is none of the supported forms (string,
    /// boolean, integer, signed integer, float).
    InvalidGlobalValue,
    /// A member or enumerator value is not a parseable decimal, or a
    /// vtable index does not fit into `i64`.
    InvalidIndex,
    /// Two global constants generate the same SCREAMING_SNAKE_CASE name.
    DuplicateGeneratedGlobalName,
    /// Two members of one class generate the same identifier - including
    /// two distinct source names that sanitize onto each other.
    DuplicateGeneratedMethodName,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::InvalidClassName => write!(f, "invalid class or enum name"),
            Error::InvalidAssignment => write!(f, "an assignment line is malformed"),
            Error::MethodWithoutClass => write!(f, "a member has no owning class"),
            Error::InvalidMethodName => write!(f, "invalid member name"),
            Error::InvalidQuotedMethodName => write!(f, "a quoted member name is invalid"),
            Error::InvalidGeneratedMethodName => {
                write!(
                    f,
                    "the generated SCREAMING_SNAKE_CASE member name is invalid"
                )
            }
            Error::InvalidGeneratedGlobalName => {
                write!(
                    f,
                    "the generated SCREAMING_SNAKE_CASE global name is invalid"
                )
            }
            Error::InvalidGlobalValue => write!(f, "unsupported global constant literal"),
            Error::InvalidIndex => write!(f, "a member value is not a valid index"),
            Error::DuplicateGeneratedGlobalName => {
                write!(f, "two global constants generate the same name")
            }
            Error::DuplicateGeneratedMethodName => {
                write!(f, "two members of one class generate the same name")
            }
        }
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests {
    use super::generate;

    /// Zig: `test "generate from a class table"` - the Rust output is a
    /// `pub struct`/`impl` pair with SCREAMING_SNAKE_CASE constants.
    #[test]
    fn generate_from_a_class_table() {
        let source = "[\"class::IVEngineServer\"]\nChangeTeam = 97\nGetURL = 12\n";

        let generated = generate(source).expect("the class table should parse");

        assert!(generated.contains("pub struct IVEngineServer;"));
        assert!(generated.contains("pub const CHANGE_TEAM: usize = 97;"));
        assert!(generated.contains("pub const GET_URL: usize = 12;"));
    }

    /// Zig: `test "generate from flat keys"`.
    #[test]
    fn generate_from_flat_keys() {
        let source = "\"IVEngineServer::ChangeTeam\" = 97\n";

        let generated = generate(source).expect("the flat key should parse");

        assert!(generated.contains("pub const CHANGE_TEAM: usize = 97;"));
    }

    /// Zig: `test "generate global string constants"` - the global section
    /// must not produce a type, and string constants are `&'static str`.
    #[test]
    fn generate_global_string_constants() {
        let source = "[\"global::Variables\"]\nCVAR_INTERFACE_VERSION = \"VEngineCvar004\"\n";

        let generated = generate(source).expect("the global table should parse");

        assert!(
            generated
                .contains("pub const CVAR_INTERFACE_VERSION: &'static str = \"VEngineCvar004\";")
        );
        assert!(!generated.contains("pub struct Variables;"));
    }

    /// Zig: `test "generate flat global keys"`.
    #[test]
    fn generate_flat_global_keys() {
        let source = "\"global::CVAR_INTERFACE_VERSION\" = \"VEngineCvar004\"\n";

        let generated = generate(source).expect("the global flat key should parse");

        assert!(
            generated
                .contains("pub const CVAR_INTERFACE_VERSION: &'static str = \"VEngineCvar004\";")
        );
    }

    /// Zig: `test "quoted TOML method key becomes escaped Zig identifier"`
    /// - the Rust port sanitizes instead: Rust has no quoted identifiers,
    /// so `GetCommands@17` becomes the identifier `GET_COMMANDS_17`.
    #[test]
    fn quoted_toml_method_key_becomes_sanitized_rust_identifier() {
        let source = "[\"class::ICvar\"]\n\"GetCommands@17\" = 17\n";

        let generated = generate(source).expect("the quoted key should parse");

        assert!(generated.contains("pub const GET_COMMANDS_17: usize = 17;"));
    }
}
