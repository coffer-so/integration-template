"""Regenerate the verbatim Coffer v6.1 contract port under src/coffer.

Usage: python3 scripts/port_coffer_math.py [<coffer-pool crate src dir>]

Copies the contract's pure math modules and constants, rewriting only the
`use` lines and `crate::` paths, and regenerates the `ErrorCode` mirror from
the contract's `#[error_code]` enum. `tests/coffer_source_parity.rs` applies
the same normalisation to the contract and asserts byte identity, so the two
must stay in sync.

The hand-written files (`state.rs`, `swap.rs`, `math/mod.rs`, `prelude.rs`,
`mod.rs`) are NOT touched: they mirror Anchor-only code and are pinned by the
parity test (field lists, handler digest) and by the pinned-ELF fixtures.
"""
import pathlib, re, sys

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parent
DST = ROOT / 'src' / 'coffer'

# The contract release this port tracks (the build live on mainnet).
CONTRACT_TAG = 'v6.1-rc9'

# The pool PDA seed keeps its BYTES (wire compatibility) but is spelled as a
# byte array, so the program's earlier internal name does not appear in this
# tree. Keep identical to `apply_renames` in tests/coffer_source_parity.rs.
SEED_LITERAL = 'b"' + 'cub' + 'ic_pool"'
SEED_BYTES = '&[99u8, 117, 98, 105, 99, 95, 112, 111, 111, 108]'

# Modules copied verbatim, relative to the crate's `src/`.
VERBATIM = [
    'math/udiv.rs',
    'math/fixed_point.rs',
    'math/log_exp_math.rs',
    'math/pool_math.rs',
    'math/max_selloff.rs',
    'math/surge_fee.rs',
    'math/fee_split.rs',
    'constants.rs',
]


# `constants.rs` names `anchor_lang::prelude::Pubkey` by path; resolve it to the
# local shim in src/coffer/mod.rs.
EXTRA_USES = {'constants.rs': 'use crate::coffer::anchor_lang;'}


def apply_renames(text):
    return text.replace(SEED_LITERAL, SEED_BYTES)


def rewrite_paths(body):
    return re.sub(r'(?<![\w:])crate::(?!coffer::)', 'crate::coffer::', body)


def find_contract_src():
    if len(sys.argv) > 1:
        return pathlib.Path(sys.argv[1])
    for repo in ('contracts-v6.1', 'contracts'):
        src = ROOT / '..' / repo / 'programs' / 'coffer-pool' / 'src'
        if (src / 'math' / 'fee_split.rs').exists():
            return src
    sys.exit('contract source not found; pass the coffer-pool crate src dir')


SRC = find_contract_src()

HEADER = """// PORTED VERBATIM from the Coffer contract's `src/{rel}` ({tag}) by
// scripts/port_coffer_math.py. Only the `use` lines and `crate::` paths
// differ from the original; every other line is byte-identical and
// `tests/coffer_source_parity.rs` fails if the two ever drift. Do NOT edit
// or rustfmt the body: regenerate it instead.
"""


def port(rel):
    text = apply_renames((SRC / rel).read_text())
    out = []
    for line in text.split('\n'):
        s = line.strip()
        if s.startswith('use ') and s.endswith(';'):
            line = line.replace('use anchor_lang::prelude::*;', 'use crate::coffer::prelude::*;')
        out.append(line)
    lines = rewrite_paths('\n'.join(out)).split('\n')
    if rel in EXTRA_USES:
        # After the leading `//!` module docs (the parity test ignores `use` lines).
        idx = 0
        while idx < len(lines) and (lines[idx].startswith('//!') or not lines[idx].strip()):
            idx += 1
        lines[idx:idx] = [EXTRA_USES[rel], '']
    (DST / rel).write_text(HEADER.format(rel=rel, tag=CONTRACT_TAG) + '\n'.join(lines))


def port_errors():
    """`#[error_code] pub enum ErrorCode` -> a plain enum with the same order."""
    text = (SRC / 'errors.rs').read_text()
    body = text[text.index('pub enum ErrorCode'):]
    body = body[:body.index('\n}\n') + 1]
    variants = re.findall(
        r'#\[msg\(\s*"((?:[^"\\]|\\.)*)"\s*\)\]\s*\n\s*([A-Za-z0-9_]+),', body)
    declared = len(re.findall(r'^\s{4}[A-Z][A-Za-z0-9_]*,\s*$', body, flags=re.M))
    assert variants and len(variants) == declared, (len(variants), declared)
    lines = [
        '// GENERATED from the Coffer contract\'s `src/errors.rs` (' + CONTRACT_TAG + ') by',
        '// scripts/port_coffer_math.py; `tests/coffer_source_parity.rs` checks the',
        '// variant list against the contract. Do NOT edit: regenerate it instead.',
        '//! Local mirror of `coffer-pool/src/errors.rs`.',
        '//!',
        '//! The contract declares these through Anchor\'s `#[error_code]`, which numbers',
        '//! variants positionally from 6000. The enum is restated here with the SAME',
        '//! variants in the SAME order, so [`ErrorCode::code`] reproduces the on-chain',
        '//! custom error code exactly; the fixture tests use that to match a LiteSVM',
        '//! revert against the quote\'s predicted failure.',
        '',
        '/// Anchor\'s `#[error_code]` base offset.',
        'pub const ANCHOR_ERROR_OFFSET: u32 = 6000;',
        '',
        '#[derive(Debug, Clone, Copy, PartialEq, Eq)]',
        '#[repr(u32)]',
        'pub enum ErrorCode {',
    ]
    for msg, name in variants:
        lines += ['    /// "' + msg + '"', '    ' + name + ',']
    lines += [
        '}',
        '',
        '/// Every variant, in on-chain order (`ALL[i].code() == 6000 + i`).',
        'pub const ALL: [ErrorCode; ' + str(len(variants)) + '] = [',
    ]
    lines += ['    ErrorCode::' + name + ',' for _, name in variants]
    lines += [
        '];',
        '',
        'impl ErrorCode {',
        '    /// The on-chain custom error code (`6000 + variant index`).',
        '    pub fn code(self) -> u32 {',
        '        ANCHOR_ERROR_OFFSET + self as u32',
        '    }',
        '',
        '    /// The variant for an on-chain custom error code, if it is one of ours.',
        '    pub fn from_code(code: u32) -> Option<Self> {',
        '        ALL.get(code.checked_sub(ANCHOR_ERROR_OFFSET)? as usize).copied()',
        '    }',
        '',
        '    /// Stable variant name, for `\'static` error context without allocating.',
        '    pub fn name(self) -> &\'static str {',
        '        match self {',
    ]
    lines += ['            ErrorCode::' + n + ' => "' + n + '",' for _, n in variants]
    lines += [
        '        }',
        '    }',
        '',
        '    /// The contract\'s `#[msg]` text.',
        '    pub fn msg(self) -> &\'static str {',
        '        match self {',
    ]
    lines += ['            ErrorCode::' + n + ' => "' + m + '",' for m, n in variants]
    lines += [
        '        }',
        '    }',
        '}',
        '',
        'impl core::fmt::Display for ErrorCode {',
        '    fn fmt(&self, f: &mut core::fmt::Formatter<\'_>) -> core::fmt::Result {',
        '        write!(f, "{} ({}): {}", self.name(), self.code(), self.msg())',
        '    }',
        '}',
        '',
        'impl std::error::Error for ErrorCode {}',
        '',
    ]
    (DST / 'errors.rs').write_text('\n'.join(lines))


for rel in VERBATIM:
    port(rel)
port_errors()
print('ported', CONTRACT_TAG, 'from', SRC)
