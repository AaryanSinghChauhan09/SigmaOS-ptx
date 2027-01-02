# SigmaOS-ptx

ptx(1)-compatible permuted index generator

**Status:** Implemented · stability `beta` · rust · GPL-3.0-or-later

## Component Contract

- **Provides:** `ptx`
- **Depends on:** none declared
- **Test evidence:** `cargo test (17 tests) + differential vs GNU ptx 9.x: 120/120 fuzz + full option surface byte-identical`
- **Next milestone:** Maintained

## Modules

- `bre`

## Overview

`ptx(1)`-compatible permuted index generator — a faithful Rust port of
the GNU coreutils `ptx` engine.

## What it does

Reads text files (or standard input) and produces a permuted index:
one output line per keyword occurrence, showing the keyword in context
with the left and right context wrapped into fixed-width fields.

## Option surface

```
-A, --auto-reference           output automatically generated references
-G, --traditional              behave more like System V 'ptx'
-F, --flag-truncation=STRING   truncation mark (default '/')
-M, --macro-name=STRING        macro name instead of 'xx'
-O, --format=roff              roff output
-R, --right-side-refs          references at right, excluded from -w
-S, --sentence-regexp=REGEXP   end-of-line/sentence separator
-T, --format=tex               TeX output
-W, --word-regexp=REGEXP       keyword matcher
-b, --break-file=FILE          word break characters
-f, --ignore-case              fold case for sorting/matching
-g, --gap-size=NUMBER          gap between output fields
-i, --ignore-file=FILE         suppress listed keywords
-o, --only-file=FILE           keep only listed keywords
-r, --references               first field of each line is a reference
-t, --typeset-mode             accepted, not implemented (as in C)
-w, --width=NUMBER             output width in columns
```

- Without `-G`, all operands are input files (`-` or empty = stdin) and
  output goes to stdout.
- With `-G`, at most one input plus an optional OUTPUT file redirect.
- Default output format is the dumb terminal layout; `-G` defaults to
  `roff`. `--format=roff|tex` selects explicitly.

## Regex engine

`src/bre.rs` implements the glibc `re_*` BRE dialect used by ptx
(`re_syntax_options == 0`): `\(...\)` groups, `\|` alternation,
`\1`–`\9` backreferences, `*`/`+`/`?` postfix repetition, `^`/`$`
line anchors, `.` (no newline), bracket expressions without POSIX
classes, and GNU operators `\<` `\>` `\b` `\B` `\w` `\W` `\s` `\S`
`` \` `` `\'`. Matching is leftmost-longest via a tagged NFA; patterns
containing backreferences fall back to a capture-carrying backtracker.

## Fidelity

Verified byte-identical against GNU coreutils `ptx` 9.x across the
full option surface: all three output formats, `-G` mode with output
redirect, auto/input references, ignore/only/break files, custom
word/sentence regexps (including backrefs and GNU operators), width/
gap/truncation edge cases (down to `-w 1`), stdin, NUL bytes, and
getopt error paths. Differential fuzz: 120/120 randomized cases
identical.

## Build & Test

```sh
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

## License

GPL-3.0-or-later — see [LICENSE](../LICENSE).

## What's next

- Harden edge cases, extend differential tests against the reference behavior, and wire the component into the ISO image / dependent suites.
- Agent entry points: `AGENTS.md` (rules), `STATUS.md` (current state + fleet connections), `COMPONENT.toml` (contract), `wiki/` (full docs).

## See Also

- [SigmaOS](https://github.com/AaryanSinghChauhan09/SigmaOS) — fleet connector & registry
- [SigmaOS-meta](https://github.com/AaryanSinghChauhan09/SigmaOS-meta) — fleet status & agent guide
- [SigmaOS-ISO](https://github.com/AaryanSinghChauhan09/SigmaOS-ISO) — bootable images + installers

## Links

- [Repository](https://github.com/AaryanSinghChauhan09/SigmaOS-ptx)
- [README](../README.md) · [AGENTS](../AGENTS.md) · [COMPONENT.toml](../COMPONENT.toml)
- [SigmaOS Fleet Registry](https://github.com/AaryanSinghChauhan09/SigmaOS)
- [SigmaOS Documentation](https://github.com/AaryanSinghChauhan09/SigmaOS/wiki)
