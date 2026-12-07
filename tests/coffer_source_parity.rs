//! Source-parity guard for the Coffer contract port (`src/coffer/**`, contract
//! release `v6.1-rc9`, the build live on mainnet).
//!
//! The contract source is read from `COFFER_CONTRACT_SRC` or a sibling
//! checkout (`../contracts-v6.1/programs/coffer-pool/src`,
//! `../contracts/programs/coffer-pool/src`). Every test SKIPs with a message
//! when it is absent. With the source present the tests assert:
//!
//! 1. every verbatim module (`constants.rs`, `math/*.rs`) is byte-identical to
//!    the contract file after the normalisation `scripts/port_coffer_math.py`
//!    applies (reproduced here; the two MUST stay in lockstep);
//! 2. `ErrorCode` matches the contract variant for variant, in order, with the
//!    `#[msg]` text, and the contract's frozen code table holds for the mirror;
//! 3. the account layout: every struct in `src/coffer/state.rs` matches the
//!    contract's field names and types in order, the contract's on-chain
//!    deserializer reads them in that order, the size constants agree, and
//!    the `@offset`s documented on the contract struct equal the mirror's
//!    serialized offsets;
//! 4. the handler the hand-written swap mirror reproduces (and the hook and
//!    transfer-fee modules it depends on) are pinned by digest;
//! 5. the `Swap` / `InitializePool` account contexts and argument lists have
//!    the shape the instruction builder and the creation parser assume, and
//!    the hook-interface flag bits equal the contract's;
//! 6. the pool helpers mirrored in `state.rs` have the contract's bodies.

use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use solana_program::hash::hash;
use titan_integration_template::coffer::constants::{
    HOOK_MAX_ACCOUNTS, HOOK_MIN_ACCOUNTS, MAX_TOKENS, MIN_TOKENS,
};
use titan_integration_template::coffer::errors::{ALL, ANCHOR_ERROR_OFFSET, ErrorCode};
use titan_integration_template::coffer::state::{
    AssetConfig, AssetDynamics, COFFER_POOL_DISCRIMINATOR, CofferPool, PendingLock,
    PendingSetCreatorFeeBps, PendingSetDelay, PendingSetLiquidityFees, PendingSetLpTransferFee,
    PendingSetMaxSelloff, PendingSetRangeManager, PendingSetRangeManagerConfig,
    PendingSetSwapFeeRate, PendingSetTokenActive, RESERVED_V61_LEN, TokenSlot, hook_flags,
};
use titan_integration_template::coffer_venue::instruction::{
    INIT_POOL_ACCOUNT_INDEX, INIT_POOL_FIXED_ACCOUNTS, SWAP_DATA_LEN,
};

/// The contract release the port tracks; identical to `CONTRACT_TAG` in
/// `scripts/port_coffer_math.py`.
const CONTRACT_TAG: &str = "v6.1-rc9";

/// Modules copied verbatim (same list and order as the port script).
const VERBATIM: [&str; 8] = [
    "math/udiv.rs",
    "math/fixed_point.rs",
    "math/log_exp_math.rs",
    "math/pool_math.rs",
    "math/max_selloff.rs",
    "math/surge_fee.rs",
    "math/fee_split.rs",
    "constants.rs",
];

/// sha256 of the contract files the hand-written `src/coffer/swap.rs` mirrors
/// or depends on, at `v6.1-rc9`. A changed digest means the handler changed:
/// re-review the mirror against it before moving the pin.
const PINNED_SOURCES: [(&str, &str); 3] = [
    (
        "instructions/user/swap.rs",
        "95ecd10ce3412fccbb63fff8c49cf45494999eda2dc94ef7473afaa177b52ad2",
    ),
    (
        "hooks.rs",
        "f2172677f11e4a9826b644c872688bd12b0819fea3772c0b22c2514dfca381dc",
    ),
    (
        "util/transfer_fee.rs",
        "462e78cfbf773695d0d98d928a7df5b0a8f7b95f5057372ec22234763f1646e8",
    ),
];

// ---------------------------------------------------------------------------
// Locating and reading the contract
// ---------------------------------------------------------------------------

fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn test_name() -> String {
    std::thread::current()
        .name()
        .unwrap_or("coffer_source_parity")
        .to_string()
}

/// The contract crate's `src/` directory, or `None` with a SKIP line.
fn contract_src() -> Option<PathBuf> {
    let candidates: Vec<PathBuf> = match env::var("COFFER_CONTRACT_SRC") {
        Ok(p) => vec![PathBuf::from(p)],
        Err(_) => ["../contracts-v6.1", "../contracts"]
            .iter()
            .map(|repo| manifest().join(repo).join("programs/coffer-pool/src"))
            .collect(),
    };
    for c in &candidates {
        if c.join("instructions/user/swap.rs").is_file() && c.join("math/fee_split.rs").is_file() {
            return Some(c.clone());
        }
    }
    eprintln!(
        "SKIP {}: contract source not found (tried {}) — set COFFER_CONTRACT_SRC to the \
         coffer-pool crate's `src` directory to run the parity check",
        test_name(),
        candidates
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );
    None
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn read_bytes(path: &Path) -> Vec<u8> {
    fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn ported(rel: &str) -> String {
    read(&manifest().join("src/coffer").join(rel))
}

fn sha256_hex(bytes: &[u8]) -> String {
    hash(bytes)
        .to_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Drop all whitespace: Rust tokens never depend on the whitespace between
/// them, and rustfmt re-wraps the hand-written mirror.
fn squash(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().concat()
}

// ---------------------------------------------------------------------------
// The port script's normalisation, reproduced
// ---------------------------------------------------------------------------

/// The pool PDA seed literal keeps its bytes but is spelled as a byte array
/// (`SEED_LITERAL` / `SEED_BYTES` in the script).
fn seed_literal() -> String {
    format!("b\"{}{}_pool\"", "cub", "ic")
}

const SEED_BYTES: &str = "&[99u8, 117, 98, 105, 99, 95, 112, 111, 111, 108]";

fn apply_renames(text: &str) -> String {
    text.replace(&seed_literal(), SEED_BYTES)
}

/// `crate::` not preceded by a word character or `:` and not already
/// followed by `coffer::` becomes `crate::coffer::` (the script's
/// `rewrite_paths`).
fn rewrite_paths(body: &str) -> String {
    let bytes = body.as_bytes();
    let mut out = String::with_capacity(body.len() + 256);
    let mut i = 0;
    while i < body.len() {
        if body[i..].starts_with("crate::") {
            let prev_ok = i == 0 || {
                let c = bytes[i - 1];
                !(c.is_ascii_alphanumeric() || c == b'_' || c == b':')
            };
            let next_ok = !body[i + 7..].starts_with("coffer::");
            if prev_ok && next_ok {
                out.push_str("crate::coffer::");
                i += 7;
                continue;
            }
        }
        let ch = body[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// The banner the script writes in front of every verbatim module.
fn header(rel: &str) -> String {
    format!(
        "// PORTED VERBATIM from the Coffer contract's `src/{rel}` ({CONTRACT_TAG}) by\n\
         // scripts/port_coffer_math.py. Only the `use` lines and `crate::` paths\n\
         // differ from the original; every other line is byte-identical and\n\
         // `tests/coffer_source_parity.rs` fails if the two ever drift. Do NOT edit\n\
         // or rustfmt the body: regenerate it instead.\n"
    )
}

/// What the script writes to `src/coffer/<rel>` for the contract file
/// `<src>/<rel>` (its `port` function).
fn port(src: &Path, rel: &str) -> String {
    let text = apply_renames(&read(&src.join(rel)));
    let mut out: Vec<String> = Vec::new();
    for line in text.split('\n') {
        let s = line.trim();
        let mut line = line.to_string();
        if s.starts_with("use ") && s.ends_with(';') {
            line = line.replace(
                "use anchor_lang::prelude::*;",
                "use crate::coffer::prelude::*;",
            );
        }
        out.push(line);
    }
    let joined = rewrite_paths(&out.join("\n"));
    let mut lines: Vec<String> = joined.split('\n').map(str::to_string).collect();
    if rel == "constants.rs" {
        // `anchor_lang::prelude::Pubkey` resolves to the local shim; the
        // `use` goes after the leading `//!` module docs.
        let mut idx = 0;
        while idx < lines.len() && (lines[idx].starts_with("//!") || lines[idx].trim().is_empty()) {
            idx += 1;
        }
        lines.insert(idx, String::new());
        lines.insert(idx, "use crate::coffer::anchor_lang;".to_string());
    }
    format!("{}{}", header(rel), lines.join("\n"))
}

// ---------------------------------------------------------------------------
// Source parsing helpers
// ---------------------------------------------------------------------------

/// Field lines (`name: Type`, `pub` stripped, whitespace normalised) of
/// `pub struct <name>`, in declaration order.
fn struct_fields(text: &str, name: &str) -> Vec<String> {
    let header = format!("pub struct {name}");
    let start = text
        .find(&format!("{header} "))
        .or_else(|| text.find(&format!("{header}{{")))
        .or_else(|| text.find(&format!("{header}<")))
        .unwrap_or_else(|| panic!("struct {name} not found"));
    let body = &text[start..];
    let open = body.find('{').unwrap();
    let mut depth = 0;
    let mut close = open;
    for (i, c) in body[open..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    close = open + i;
                    break;
                }
            }
            _ => {}
        }
    }
    body[open..=close]
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("pub ") && l.contains(':') && !l.starts_with("pub fn"))
        .map(|l| {
            l.trim_start_matches("pub ")
                .trim_end_matches(',')
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

fn field_name(field: &str) -> &str {
    field.split(':').next().unwrap().trim()
}

fn field_type(field: &str) -> &str {
    field.split_once(':').unwrap().1.trim()
}

fn names(fields: &[String]) -> Vec<String> {
    fields.iter().map(|f| field_name(f).to_string()).collect()
}

/// Lines from the first line containing `sig` through the first following
/// line that is exactly `    }` (a method body at impl indentation).
fn method_body(text: &str, sig: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let s = lines
        .iter()
        .position(|l| l.contains(sig))
        .unwrap_or_else(|| panic!("method not found: {sig}"));
    let e = lines[s..]
        .iter()
        .position(|l| *l == "    }")
        .map(|i| s + i)
        .unwrap_or_else(|| panic!("method end not found: {sig}"));
    lines[s..=e].join("\n")
}

/// Argument list of the function whose signature starts with `sig_start`
/// (up to the `) -> ` return arrow), whitespace normalised.
fn fn_args(text: &str, sig_start: &str) -> Vec<String> {
    let s = text
        .find(sig_start)
        .unwrap_or_else(|| panic!("function not found: {sig_start}"));
    let body = &text[s..];
    let open = body.find('(').unwrap();
    let close = body.find(") -> ").unwrap();
    // Split on the commas outside `<...>` / `(...)`.
    let mut args = Vec::new();
    let mut depth = 0i32;
    let mut current = String::new();
    for c in body[open + 1..close].chars() {
        match c {
            '<' | '(' => depth += 1,
            '>' | ')' => depth -= 1,
            ',' if depth == 0 => {
                args.push(std::mem::take(&mut current));
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    args.push(current);
    args.into_iter()
        .map(|a| a.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|a| !a.is_empty())
        .collect()
}

/// `(variant, #[msg] text)` pairs of the contract's `pub enum ErrorCode`.
fn contract_error_variants(text: &str) -> Vec<(String, String)> {
    let start = text.find("pub enum ErrorCode").expect("ErrorCode enum");
    let body = &text[start..];
    let end = body.find("\n}\n").expect("enum end");
    let mut out = Vec::new();
    let mut attr: Option<String> = None;
    let mut msg: Option<String> = None;
    for line in body[..end].lines() {
        let t = line.trim();
        if let Some(a) = attr.as_mut() {
            a.push_str(t);
            if t.ends_with(")]") {
                msg = Some(msg_text(a));
                attr = None;
            }
            continue;
        }
        if t.starts_with("#[msg(") {
            if t.ends_with(")]") {
                msg = Some(msg_text(t));
            } else {
                attr = Some(t.to_string());
            }
        } else if t.ends_with(',')
            && t.chars().next().is_some_and(|c| c.is_ascii_uppercase())
            && let Some(m) = msg.take()
        {
            out.push((t.trim_end_matches(',').to_string(), m));
        }
    }
    out
}

/// The string literal inside `#[msg("...")]`.
fn msg_text(attr: &str) -> String {
    let first = attr.find('"').expect("msg string");
    let last = attr.rfind('"').expect("msg string");
    attr[first + 1..last].to_string()
}

/// `(variant, documented #[msg] text)` pairs of the mirror's enum.
fn mirror_error_variants(text: &str) -> Vec<(String, String)> {
    let start = text.find("pub enum ErrorCode").expect("ErrorCode enum");
    let body = &text[start..];
    let end = body.find("\n}\n").expect("enum end");
    let mut out = Vec::new();
    let mut msg: Option<String> = None;
    for line in body[..end].lines() {
        let t = line.trim();
        if let Some(doc) = t.strip_prefix("/// ") {
            msg = Some(doc.trim_matches('"').to_string());
        } else if t.ends_with(',')
            && t.chars().next().is_some_and(|c| c.is_ascii_uppercase())
            && let Some(m) = msg.take()
        {
            out.push((t.trim_end_matches(',').to_string(), m));
        }
    }
    out
}

/// `(variant, code)` pairs of the contract's frozen error-code table.
fn frozen_codes(text: &str) -> Vec<(String, u32)> {
    let start = text
        .find("fn deployed_error_codes_never_move")
        .expect("frozen code table");
    let body = &text[start..];
    let end = body.find("];").expect("table end");
    body[..end]
        .lines()
        .filter_map(|l| {
            let t = l.trim().strip_prefix("(ErrorCode::")?;
            let (name, code) = t.split_once(',')?;
            let code = code.trim().trim_end_matches("),").trim().parse().ok()?;
            Some((name.trim().to_string(), code))
        })
        .collect()
}

/// Integer constants of a source file, keyed `Scope::NAME` inside
/// `impl`/`mod` blocks and `NAME` at the top level, with the scope each one
/// was declared in (for `Self::`).
fn collect_consts(text: &str) -> HashMap<String, (Option<String>, String)> {
    let mut out = HashMap::new();
    let mut scope: Option<String> = None;
    let mut depth = 0i32;
    let mut pending: Option<(String, Option<String>, String)> = None;
    for line in text.lines() {
        let t = line.trim();
        if let Some((key, sc, expr)) = pending.as_mut() {
            expr.push(' ');
            expr.push_str(t);
            if t.ends_with(';') {
                let e = expr.trim_end_matches(';').trim().to_string();
                out.insert(key.clone(), (sc.clone(), e));
                pending = None;
            }
            continue;
        }
        if t.starts_with("//") {
            continue;
        }
        if depth == 0 {
            if let Some(rest) = t.strip_prefix("impl")
                && rest.starts_with([' ', '<'])
            {
                // `impl X {`, `impl<'a> X<'a> {`, `impl Trait for X {`
                let mut decl = rest.trim_end_matches('{').trim();
                if decl.starts_with('<') {
                    decl = decl[decl.find('>').unwrap() + 1..].trim();
                }
                let target = decl.rsplit(" for ").next().unwrap_or(decl).trim();
                let name: String = target
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                scope = (!name.is_empty()).then_some(name);
            } else if let Some(rest) = t
                .strip_prefix("pub mod ")
                .or_else(|| t.strip_prefix("mod "))
            {
                scope = Some(rest.trim_end_matches('{').trim().to_string());
            }
        }
        if let Some(rest) = t
            .strip_prefix("pub const ")
            .or_else(|| t.strip_prefix("pub(crate) const "))
            .or_else(|| t.strip_prefix("const "))
            && let Some((name, after)) = rest.split_once(':')
            && let Some((ty, expr)) = after.split_once('=')
            && matches!(
                ty.trim(),
                "usize" | "u8" | "u16" | "u32" | "u64" | "i64" | "u128"
            )
        {
            let key = match (&scope, depth) {
                (Some(s), d) if d > 0 => format!("{s}::{name}"),
                _ => name.to_string(),
            };
            let expr = expr.trim();
            if expr.ends_with(';') {
                out.insert(
                    key,
                    (scope.clone(), expr.trim_end_matches(';').trim().to_string()),
                );
            } else {
                pending = Some((key, scope.clone(), expr.to_string()));
            }
        }
        depth += t.matches('{').count() as i32;
        depth -= t.matches('}').count() as i32;
        if depth == 0 && (t.contains('}')) {
            scope = None;
        }
    }
    out
}

/// Evaluate an integer constant expression (`+ - * /`, parentheses, integer
/// literals, `NAME`, `Type::NAME`, `Self::NAME`) against collected constants.
struct ConstEval<'a> {
    consts: &'a HashMap<String, (Option<String>, String)>,
    externals: HashMap<&'static str, usize>,
}

impl ConstEval<'_> {
    fn get(&self, key: &str) -> usize {
        let (scope, expr) = self
            .consts
            .get(key)
            .unwrap_or_else(|| panic!("constant {key} not found in the contract"));
        let tokens = tokenize(expr);
        let mut pos = 0;
        let v = self.expr(&tokens, &mut pos, scope.as_deref());
        assert_eq!(pos, tokens.len(), "trailing tokens in {key} = {expr}");
        v
    }

    fn ident(&self, name: &str, scope: Option<&str>) -> usize {
        if let Some(rest) = name.strip_prefix("Self::") {
            return self.get(&format!("{}::{rest}", scope.expect("Self outside impl")));
        }
        if self.consts.contains_key(name) {
            return self.get(name);
        }
        if let Some(v) = self.externals.get(name) {
            return *v;
        }
        panic!("unresolved constant {name}");
    }

    fn expr(&self, tokens: &[String], pos: &mut usize, scope: Option<&str>) -> usize {
        let mut acc = self.term(tokens, pos, scope);
        while *pos < tokens.len() && (tokens[*pos] == "+" || tokens[*pos] == "-") {
            let op = tokens[*pos].clone();
            *pos += 1;
            let rhs = self.term(tokens, pos, scope);
            acc = if op == "+" { acc + rhs } else { acc - rhs };
        }
        acc
    }

    fn term(&self, tokens: &[String], pos: &mut usize, scope: Option<&str>) -> usize {
        let mut acc = self.atom(tokens, pos, scope);
        while *pos < tokens.len() && (tokens[*pos] == "*" || tokens[*pos] == "/") {
            let op = tokens[*pos].clone();
            *pos += 1;
            let rhs = self.atom(tokens, pos, scope);
            acc = if op == "*" { acc * rhs } else { acc / rhs };
        }
        acc
    }

    fn atom(&self, tokens: &[String], pos: &mut usize, scope: Option<&str>) -> usize {
        let t = tokens[*pos].clone();
        *pos += 1;
        if t == "(" {
            let v = self.expr(tokens, pos, scope);
            assert_eq!(tokens[*pos], ")");
            *pos += 1;
            return v;
        }
        if t.chars().next().unwrap().is_ascii_digit() {
            let digits: String = t
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '_')
                .collect();
            return digits.replace('_', "").parse().unwrap();
        }
        self.ident(&t, scope)
    }
}

fn tokenize(expr: &str) -> Vec<String> {
    let mut out = Vec::new();
    let chars: Vec<char> = expr.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if "+-*/()".contains(c) {
            out.push(c.to_string());
            i += 1;
        } else {
            let start = i;
            while i < chars.len()
                && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == ':')
            {
                i += 1;
            }
            assert!(i > start, "unexpected character {c:?} in {expr}");
            out.push(chars[start..i].iter().collect());
        }
    }
    out
}

/// Serialized size of a mirror type by name (`Pubkey`, integers, arrays,
/// nested structs of `src/coffer/state.rs`).
fn type_size(ty: &str, mirror: &str) -> usize {
    match ty {
        "Pubkey" => 32,
        "u8" | "i8" | "bool" => 1,
        "u16" | "i16" => 2,
        "u32" | "i32" => 4,
        "u64" | "i64" => 8,
        "u128" | "i128" => 16,
        t if t.starts_with('[') => {
            let inner = &t[1..t.len() - 1];
            let (elem, n) = inner.rsplit_once(';').unwrap();
            let n = match n.trim() {
                "MAX_TOKENS" => MAX_TOKENS,
                "RESERVED_V61_LEN" => RESERVED_V61_LEN,
                lit => lit.parse().unwrap(),
            };
            n * type_size(elem.trim(), mirror)
        }
        name => struct_fields(mirror, name)
            .iter()
            .map(|f| type_size(field_type(f), mirror))
            .sum(),
    }
}

/// `field -> byte offset` of the mirror's `CofferPool`, discriminator
/// included, and the total account size.
fn mirror_offsets(mirror: &str) -> (Vec<(String, usize)>, usize) {
    let mut offset = 8;
    let mut out = Vec::new();
    for f in struct_fields(mirror, "CofferPool") {
        out.push((field_name(&f).to_string(), offset));
        offset += type_size(field_type(&f), mirror);
    }
    (out, offset)
}

/// `field -> @offset` documented on the contract's `CofferPool` struct (the
/// `@NNNN` tag at the end of the field's doc comment).
fn documented_offsets(contract_state: &str) -> Vec<(String, usize)> {
    let start = contract_state.find("pub struct CofferPool").unwrap();
    let body = &contract_state[start..];
    let end = body.find("\n}\n").unwrap();
    let mut out = Vec::new();
    let mut doc_offset: Option<usize> = None;
    for line in body[..end].lines() {
        let t = line.trim();
        if t.starts_with("///") {
            if let Some(at) = t.rfind('@') {
                let digits: String = t[at + 1..]
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                if !digits.is_empty() {
                    doc_offset = Some(digits.parse().unwrap());
                }
            }
        } else if t.starts_with("pub ") && t.contains(':') {
            if let Some(off) = doc_offset.take() {
                out.push((field_name(t.trim_start_matches("pub ")).to_string(), off));
            }
        } else if t.is_empty() {
            doc_offset = None;
        }
    }
    out
}

/// Field names in the order the contract's `read_fields_into` reads them
/// (`p.<field>` occurrences, consecutive duplicates removed).
fn deserializer_order(contract_state: &str) -> Vec<String> {
    let start = contract_state
        .find("fn read_fields_into")
        .expect("read_fields_into");
    let body = &contract_state[start..];
    let end = body.find("\n    }\n").unwrap();
    let mut out: Vec<String> = Vec::new();
    let text = &body[..end];
    let mut rest = text;
    while let Some(i) = rest.find("p.") {
        let after = &rest[i + 2..];
        let name: String = after
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        let preceded_by_word = i > 0 && {
            let c = rest.as_bytes()[i - 1];
            c.is_ascii_alphanumeric() || c == b'_'
        };
        if !name.is_empty() && !preceded_by_word && out.last() != Some(&name) {
            out.push(name);
        }
        rest = after;
    }
    out
}

fn hook_interface(src: &Path) -> Option<String> {
    let path = src.join("../hook-interface/src/lib.rs");
    if path.is_file() {
        Some(read(&path))
    } else {
        eprintln!(
            "SKIP {}: hook-interface crate not found at {}",
            test_name(),
            path.display()
        );
        None
    }
}

// ---------------------------------------------------------------------------

#[test]
fn ported_modules_are_byte_identical() {
    let Some(src) = contract_src() else { return };
    let mut drift = Vec::new();
    for rel in VERBATIM {
        let expected = port(&src, rel);
        let actual = ported(rel);
        if expected != actual {
            let first = expected
                .lines()
                .zip(actual.lines())
                .enumerate()
                .find(|(_, (a, b))| a != b)
                .map(|(i, (a, b))| format!("line {}: contract {a:?} vs port {b:?}", i + 1))
                .unwrap_or_else(|| "one file is a prefix of the other".to_string());
            drift.push(format!("{rel}: {first}"));
        }
    }
    assert!(
        drift.is_empty(),
        "verbatim modules drifted from the contract source; regenerate with \
         `python3 scripts/port_coffer_math.py <contract src>`:\n  {}",
        drift.join("\n  ")
    );

    // The contract still declares every ported math module under that name.
    let math_mod = read(&src.join("math/mod.rs"));
    for rel in VERBATIM.iter().filter(|r| r.starts_with("math/")) {
        let name = rel.trim_start_matches("math/").trim_end_matches(".rs");
        assert!(
            math_mod.contains(&format!("pub mod {name};")),
            "contract math/mod.rs no longer declares `{name}`"
        );
    }
}

#[test]
fn error_codes_match_variant_for_variant_with_messages() {
    let Some(src) = contract_src() else { return };
    let contract = read(&src.join("errors.rs"));
    let original = contract_error_variants(&contract);
    let copy = mirror_error_variants(&ported("errors.rs"));
    assert!(
        original.len() > 100,
        "parsed only {} contract variants",
        original.len()
    );
    assert_eq!(
        original, copy,
        "ErrorCode variants or #[msg] texts differ from the contract; regenerate \
         src/coffer/errors.rs with scripts/port_coffer_math.py"
    );

    // The enum the quote path actually uses agrees with the generated text.
    assert_eq!(ALL.len(), original.len());
    assert_eq!(ANCHOR_ERROR_OFFSET, 6000);
    for (i, (name, msg)) in original.iter().enumerate() {
        let v = ALL[i];
        assert_eq!(v.name(), name, "variant {i}");
        assert_eq!(v.msg(), msg, "variant {i} message");
        assert_eq!(v.code(), 6000 + i as u32, "variant {name}");
        assert_eq!(ErrorCode::from_code(v.code()), Some(v));
    }

    // The contract's frozen code table (codes already relied on by deployed
    // clients) holds for the mirror.
    let frozen = frozen_codes(&contract);
    assert!(
        frozen.len() >= 20,
        "parsed only {} frozen codes",
        frozen.len()
    );
    for (name, code) in frozen {
        let v = ALL
            .iter()
            .find(|v| v.name() == name)
            .unwrap_or_else(|| panic!("frozen variant {name} missing from the mirror"));
        assert_eq!(v.code(), code, "{name} moved");
    }
}

#[test]
fn account_layout_matches_field_for_field() {
    let Some(src) = contract_src() else { return };
    let contract = read(&src.join("state/coffer_pool.rs"));
    let mirror = ported("state.rs");

    let structs = [
        "AssetConfig",
        "AssetDynamics",
        "TokenSlot",
        "PendingSetDelay",
        "PendingSetSwapFeeRate",
        "PendingSetCreatorFeeBps",
        "PendingSetLiquidityFees",
        "PendingLock",
        "PendingSetRangeManager",
        "PendingSetRangeManagerConfig",
        "PendingSetLpTransferFee",
        "PendingSetMaxSelloff",
        "PendingSetTokenActive",
        "CofferPool",
    ];
    for name in structs {
        let a = struct_fields(&contract, name);
        let b = struct_fields(&mirror, name);
        assert!(!a.is_empty(), "{name}: no fields parsed from the contract");
        assert_eq!(a, b, "{name}: field list differs from the contract");
    }

    // The on-chain deserializer reads the fields in declaration order (the
    // mirror's Borsh derive relies on exactly that).
    let fields = names(&struct_fields(&contract, "CofferPool"));
    assert_eq!(
        deserializer_order(&contract),
        fields,
        "the contract's read_fields_into order differs from its struct order"
    );

    // The pool account discriminator.
    let disc_line = contract
        .lines()
        .find(|l| l.contains("pub const POOL_ACCOUNT_DISCRIMINATOR"))
        .expect("discriminator constant");
    let bytes: Vec<u8> = disc_line
        [disc_line.rfind('[').unwrap() + 1..disc_line.rfind(']').unwrap()]
        .split(',')
        .map(|b| u8::from_str_radix(b.trim().trim_start_matches("0x"), 16).unwrap())
        .collect();
    assert_eq!(bytes, COFFER_POOL_DISCRIMINATOR);
}

#[test]
fn size_constants_and_documented_offsets_match() {
    let Some(src) = contract_src() else { return };
    let contract = read(&src.join("state/coffer_pool.rs"));
    let mirror = ported("state.rs");
    let consts = collect_consts(&contract);
    let eval = ConstEval {
        consts: &consts,
        externals: HashMap::from([("MAX_TOKENS", MAX_TOKENS)]),
    };

    // Size constants the contract computes from its block lengths.
    assert_eq!(eval.get("RESERVED_V61_LEN"), RESERVED_V61_LEN);
    assert_eq!(eval.get("CofferPool::RESERVED_V61_LEN"), RESERVED_V61_LEN);
    assert_eq!(eval.get("CofferPool::INIT_SPACE"), CofferPool::INIT_SPACE);
    assert_eq!(eval.get("CofferPool::LEN"), CofferPool::LEN);
    assert_eq!(eval.get("CofferPool::LEN"), 2304);
    assert_eq!(eval.get("CofferPool::LEN_V5"), CofferPool::LEN_V5);
    assert_eq!(
        eval.get("CofferPool::LAYOUT_VERSION_V61"),
        CofferPool::LAYOUT_VERSION_V61 as usize
    );
    assert_eq!(eval.get("AssetConfig::LEN"), AssetConfig::LEN);
    assert_eq!(eval.get("AssetDynamics::LEN"), AssetDynamics::LEN);
    assert_eq!(eval.get("TokenSlot::LEN"), TokenSlot::LEN);
    let pending_sizes: [(&str, usize); 10] = [
        (
            "PendingSetDelay",
            borsh::to_vec(&PendingSetDelay::default()).unwrap().len(),
        ),
        (
            "PendingSetSwapFeeRate",
            borsh::to_vec(&PendingSetSwapFeeRate::default())
                .unwrap()
                .len(),
        ),
        (
            "PendingSetCreatorFeeBps",
            borsh::to_vec(&PendingSetCreatorFeeBps::default())
                .unwrap()
                .len(),
        ),
        (
            "PendingSetLiquidityFees",
            borsh::to_vec(&PendingSetLiquidityFees::default())
                .unwrap()
                .len(),
        ),
        (
            "PendingLock",
            borsh::to_vec(&PendingLock::default()).unwrap().len(),
        ),
        (
            "PendingSetRangeManager",
            borsh::to_vec(&PendingSetRangeManager::default())
                .unwrap()
                .len(),
        ),
        (
            "PendingSetRangeManagerConfig",
            borsh::to_vec(&PendingSetRangeManagerConfig::default())
                .unwrap()
                .len(),
        ),
        (
            "PendingSetLpTransferFee",
            borsh::to_vec(&PendingSetLpTransferFee::default())
                .unwrap()
                .len(),
        ),
        (
            "PendingSetMaxSelloff",
            borsh::to_vec(&PendingSetMaxSelloff::default())
                .unwrap()
                .len(),
        ),
        (
            "PendingSetTokenActive",
            borsh::to_vec(&PendingSetTokenActive::default())
                .unwrap()
                .len(),
        ),
    ];
    for (name, size) in pending_sizes {
        assert_eq!(eval.get(&format!("{name}::LEN")), size, "{name}::LEN");
    }

    // The mirror's serialized layout: every struct size and the total.
    assert_eq!(type_size("AssetConfig", &mirror), AssetConfig::LEN);
    assert_eq!(type_size("AssetDynamics", &mirror), AssetDynamics::LEN);
    assert_eq!(type_size("TokenSlot", &mirror), TokenSlot::LEN);
    let (offsets, total) = mirror_offsets(&mirror);
    assert_eq!(total, CofferPool::LEN);
    assert_eq!(CofferPool::default().to_account_data().len(), total);
    let offset_of = |field: &str| -> usize {
        offsets
            .iter()
            .find(|(f, _)| f == field)
            .unwrap_or_else(|| panic!("mirror has no field {field}"))
            .1
    };

    // Every `@offset` documented on the contract struct.
    let documented = documented_offsets(&contract);
    assert!(
        documented.len() >= 40,
        "parsed only {} documented offsets",
        documented.len()
    );
    for (field, off) in &documented {
        assert_eq!(offset_of(field), *off, "offset of {field}");
    }
    for (field, off) in [
        ("layout_version", 1683),
        ("creator_fee_bps", 1694),
        ("hook_program", 2054),
        ("vault_bump_cache", 2168),
        ("hook_caller_bump", 2178),
        ("reserved_v61", 2179),
    ] {
        assert!(
            documented.contains(&(field.to_string(), off)),
            "{field} @{off}"
        );
    }

    // Every `<FIELD>_OFFSET` constant on the contract's `impl CofferPool`.
    let mut checked = 0;
    for key in consts.keys() {
        if let Some(upper) = key
            .strip_prefix("CofferPool::")
            .and_then(|k| k.strip_suffix("_OFFSET"))
        {
            let field = upper.to_lowercase();
            if offsets.iter().any(|(f, _)| *f == field) {
                assert_eq!(eval.get(key), offset_of(&field), "{key}");
                checked += 1;
            }
        }
    }
    assert!(checked >= 20, "checked only {checked} *_OFFSET constants");

    // The hook interface pins the hook-caller bump offset for hook programs.
    if let Some(hook_interface) = hook_interface(&src) {
        let hi = collect_consts(&hook_interface);
        let hi_eval = ConstEval {
            consts: &hi,
            externals: HashMap::new(),
        };
        assert_eq!(
            hi_eval.get("POOL_HOOK_CALLER_BUMP_OFFSET"),
            offset_of("hook_caller_bump")
        );
    }
}

#[test]
fn swap_handler_sources_are_pinned() {
    let Some(src) = contract_src() else { return };
    let mut moved = Vec::new();
    for (rel, pinned) in PINNED_SOURCES {
        let actual = sha256_hex(&read_bytes(&src.join(rel)));
        if actual != pinned {
            moved.push(format!("{rel}: sha256 {actual} (pinned {pinned})"));
        }
    }
    assert!(
        moved.is_empty(),
        "contract sources the swap mirror reproduces have changed:\n  {}\n\
         Re-review src/coffer/swap.rs against instructions/user/swap.rs (guard order, \
         fee cascade, surge fee, payout checks, state update), hooks.rs (hook gates and \
         the account-slice split) and util/transfer_fee.rs (fee netting) line by line, \
         run the pinned-ELF fixtures, then update the pins.",
        moved.join("\n  ")
    );
}

#[test]
fn instruction_contexts_and_arguments_match() {
    let Some(src) = contract_src() else { return };
    let lib = read(&src.join("lib.rs"));

    // `swap`: the account context and the Borsh argument list.
    let swap = read(&src.join("instructions/user/swap.rs"));
    let context = names(&struct_fields(&swap, "Swap<'info>"));
    assert_eq!(
        context,
        [
            "pool",
            "token_mint_in",
            "token_mint_out",
            "user_token_account_in",
            "user_token_account_out",
            "vault_in",
            "vault_out",
            "user",
            "token_program_in",
            "token_program_out",
        ]
    );
    let builder = read(&manifest().join("src/coffer_venue/instruction.rs"));
    assert_eq!(
        names(&struct_fields(&builder, "SwapAccounts")),
        context,
        "SwapAccounts field order must match the Swap context"
    );
    let args = fn_args(&lib, "pub fn swap<'info>(");
    assert!(args[0].contains("Swap<'info>"), "{}", args[0]);
    assert_eq!(
        args[1..],
        [
            "amount_in: u64",
            "minimum_amount_out: u64",
            "token_in_index: u8",
            "token_out_index: u8",
        ]
    );
    assert_eq!(SWAP_DATA_LEN, 8 + 8 + 8 + 1 + 1);

    // `initialize_pool`: the seven fixed accounts, the mints as
    // `remaining_accounts`, the hook slice as the TAIL of the remaining
    // accounts, and the full argument list the creation parser decodes.
    let init = read(&src.join("instructions/user/initialize_pool.rs"));
    let context = names(&struct_fields(&init, "InitializePool<'info>"));
    assert_eq!(
        context,
        [
            "config",
            "pool",
            "lp_mint",
            "payer",
            "lp_token_program",
            "associated_token_program",
            "system_program",
        ],
        "pool-initialisation fixed accounts changed; update parse_initialize_pool"
    );
    assert_eq!(context.len(), INIT_POOL_FIXED_ACCOUNTS);
    assert_eq!(context[INIT_POOL_ACCOUNT_INDEX], "pool");
    assert!(init.contains("let token_count = remaining_accounts.len();"));
    let hooks = read(&src.join("hooks.rs"));
    assert!(hooks.contains("let (mints, slice) = remaining.split_at(remaining.len() - n);"));
    let args = fn_args(&lib, "pub fn initialize_pool<'info>(");
    assert!(args[0].contains("InitializePool<'info>"), "{}", args[0]);
    assert_eq!(
        args[1..],
        [
            "normalized_weights: Vec<u64>",
            "initial_virtual_balances: Vec<u64>",
            "swap_fee_rate: u32",
            "pool_id: u64",
            "lp_metadata: LpMetadataArgs",
            "creator_fee_bps: u16",
            "deposit_fee_bps: u16",
            "withdraw_fee_bps: u16",
            "hook_config: Option<HookConfig>",
            "lp_transfer_fee_bps: u16",
        ],
        "initialize_pool arguments changed; update parse_initialize_pool"
    );
    assert_eq!(
        struct_fields(&read(&src.join("util/lp_metadata.rs")), "LpMetadataArgs"),
        ["name: String", "symbol: String", "uri: String"]
    );
    assert_eq!(
        struct_fields(&hooks, "HookConfig"),
        [
            "program: Pubkey",
            "flags: u16",
            "fee_min: u32",
            "fee_max: u32",
            "max_cu: u32",
            "accounts_len: u8",
        ]
    );
    assert_eq!((MIN_TOKENS, MAX_TOKENS), (2, 10));
    assert_eq!((HOOK_MIN_ACCOUNTS, HOOK_MAX_ACCOUNTS), (2, 12));

    // Hook-interface flag bits.
    if let Some(hook_interface) = hook_interface(&src) {
        let flags: HashMap<String, u16> = hook_interface
            .lines()
            .filter_map(|l| {
                let t = l.trim().strip_prefix("pub const ")?;
                let (name, rest) = t.split_once(": u16 = 1 << ")?;
                let shift: u32 = rest.trim_end_matches(';').trim().parse().ok()?;
                Some((name.to_string(), 1u16 << shift))
            })
            .collect();
        assert_eq!(flags.len(), 8, "{flags:?}");
        assert_eq!(flags["BEFORE_SWAP"], hook_flags::BEFORE_SWAP);
        assert_eq!(flags["AFTER_SWAP"], hook_flags::AFTER_SWAP);
        assert_eq!(flags["DYNAMIC_FEE"], hook_flags::DYNAMIC_FEE);
        assert_eq!(
            flags["PAUSE_WHEN_DISABLED"],
            hook_flags::PAUSE_WHEN_DISABLED
        );
    }
}

#[test]
fn state_helpers_mirror_the_contract() {
    let Some(src) = contract_src() else { return };
    let contract = read(&src.join("state/coffer_pool.rs"));
    let mirror = squash(&ported("state.rs"));

    // Bodies the mirror restates token for token (error paths spelled
    // `ErrorCode::X` instead of `crate::errors::ErrorCode::X`).
    let contained = [
        "cached_vault_bump",
        "has_hook",
        "hook_active",
        "hook_flag",
        "pinned_decimals",
        "add_protocol_fees",
        "add_creator_fees",
        "add_surge_fees",
        "derive_vault",
    ];
    let mut missing = Vec::new();
    for name in contained {
        let body = method_body(&contract, &format!("pub fn {name}("))
            .replace("crate::errors::ErrorCode::", "ErrorCode::");
        if !mirror.contains(&squash(&body)) {
            missing.push(name);
        }
    }
    assert!(
        missing.is_empty(),
        "CofferPool helpers drifted from the contract: {missing:?}"
    );

    // Bodies the mirror restates in another form (let chains, `ok_or`):
    // pinned by digest of the contract body with whitespace removed.
    let pinned = [
        (
            "vault_address",
            "3fd6dbc4e925492442d56c38c4c698d49fe413166828ae85016d9d243eeb20e9",
        ),
        (
            "fees_owed_total",
            "7c895533b71e322a2625edce6030ccade5334f2bef7b62e51efd203e66d532f5",
        ),
        (
            "derive_vault_with_bump",
            "6464cd3ea2ab6597c63fcc99caeebc9c1ad4b0ebb91f44a8f55452c61c193d5f",
        ),
        (
            "vault_at_bump",
            "4f56336e0a0477c4aba6303df687d62b84c36927830e6a5588ed3810a47bd9ef",
        ),
    ];
    let mut moved = Vec::new();
    for (name, digest) in pinned {
        let body = method_body(&contract, &format!("pub fn {name}("))
            .replace("crate::errors::ErrorCode::", "ErrorCode::");
        let actual = sha256_hex(squash(&body).as_bytes());
        if actual != digest {
            moved.push(format!("{name}: {actual} (pinned {digest})"));
        }
    }
    assert!(
        moved.is_empty(),
        "contract helper bodies changed:\n  {}\nRe-review the same methods in \
         src/coffer/state.rs against the contract, then update the pins.",
        moved.join("\n  ")
    );
}
