// SPDX-License-Identifier: GPL-3.0-or-later
//! CLI for the SigmaOS `ptx` port — faithful to GNU coreutils ptx:
//! permuting getopt_long, -G traditional mode with optional OUTPUT
//! redirect, unescape_string for -F/-S/-W, --format argmatch, and
//! xstrtoimax validation for -g/-w.
#![forbid(unsafe_code)]
#![allow(non_upper_case_globals)]

use sigmaos_ptx::{unescape_string, xstrtoimax_base0, Format, Ptx, PtxError};
use std::env;
use std::fs::File;
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::process::ExitCode;

fn prog() -> Vec<u8> {
    env::args_os()
        .next()
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_else(|| b"ptx".to_vec())
}

// ---------------- getopt_long emulation ----------------

#[derive(Clone, Copy, PartialEq)]
enum ArgKind {
    None,
    Required,
}

struct LongOpt {
    name: &'static str,
    kind: ArgKind,
    val: i32,
}

const OPT_FORMAT: i32 = 10;
const OPT_HELP: i32 = 200;
const OPT_VERSION: i32 = 201;
const OPT_uG: i32 = b'G' as i32;
const OPT_uA: i32 = b'A' as i32;
const OPT_uF: i32 = b'F' as i32;
const OPT_uM: i32 = b'M' as i32;
const OPT_uO: i32 = b'O' as i32;
const OPT_uR: i32 = b'R' as i32;
const OPT_uS: i32 = b'S' as i32;
const OPT_uT: i32 = b'T' as i32;
const OPT_uW: i32 = b'W' as i32;
const OPT_b: i32 = b'b' as i32;
const OPT_f: i32 = b'f' as i32;
const OPT_g: i32 = b'g' as i32;
const OPT_i: i32 = b'i' as i32;
const OPT_o: i32 = b'o' as i32;
const OPT_r: i32 = b'r' as i32;
const OPT_t: i32 = b't' as i32;
const OPT_w: i32 = b'w' as i32;

// Order matches ptx.c's long_options[] (matters for ambiguous options).
const LONGOPTS: &[LongOpt] = &[
    LongOpt {
        name: "auto-reference",
        kind: ArgKind::None,
        val: OPT_uA,
    },
    LongOpt {
        name: "break-file",
        kind: ArgKind::Required,
        val: OPT_b,
    },
    LongOpt {
        name: "flag-truncation",
        kind: ArgKind::Required,
        val: OPT_uF,
    },
    LongOpt {
        name: "ignore-case",
        kind: ArgKind::None,
        val: OPT_f,
    },
    LongOpt {
        name: "gap-size",
        kind: ArgKind::Required,
        val: OPT_g,
    },
    LongOpt {
        name: "ignore-file",
        kind: ArgKind::Required,
        val: OPT_i,
    },
    LongOpt {
        name: "macro-name",
        kind: ArgKind::Required,
        val: OPT_uM,
    },
    LongOpt {
        name: "only-file",
        kind: ArgKind::Required,
        val: OPT_o,
    },
    LongOpt {
        name: "references",
        kind: ArgKind::None,
        val: OPT_r,
    },
    LongOpt {
        name: "right-side-refs",
        kind: ArgKind::None,
        val: OPT_uR,
    },
    LongOpt {
        name: "format",
        kind: ArgKind::Required,
        val: OPT_FORMAT,
    },
    LongOpt {
        name: "sentence-regexp",
        kind: ArgKind::Required,
        val: OPT_uS,
    },
    LongOpt {
        name: "traditional",
        kind: ArgKind::None,
        val: OPT_uG,
    },
    LongOpt {
        name: "typeset-mode",
        kind: ArgKind::None,
        val: OPT_t,
    },
    LongOpt {
        name: "width",
        kind: ArgKind::Required,
        val: OPT_w,
    },
    LongOpt {
        name: "word-regexp",
        kind: ArgKind::Required,
        val: OPT_uW,
    },
    LongOpt {
        name: "help",
        kind: ArgKind::None,
        val: OPT_HELP,
    },
    LongOpt {
        name: "version",
        kind: ArgKind::None,
        val: OPT_VERSION,
    },
];

const SHORTOPTS: &[u8] = b"AF:GM:ORS:TW:b:i:fg:o:trw:";

fn short_takes_arg(c: u8) -> bool {
    let mut i = 0;
    while i < SHORTOPTS.len() {
        if SHORTOPTS[i] == c {
            return SHORTOPTS.get(i + 1) == Some(&b':');
        }
        i += 1;
    }
    false
}

type Ev = (i32, Option<Vec<u8>>);

struct Parser<'a> {
    args: &'a [Vec<u8>],
    i: usize,
    prog: &'a [u8],
}

impl<'a> Parser<'a> {
    fn next_arg(&mut self) -> Option<Vec<u8>> {
        let a = self.args.get(self.i).cloned();
        if a.is_some() {
            self.i += 1;
        }
        a
    }

    fn getopt_err(&self, msg: Vec<u8>) -> ExitCode {
        let mut e = io::stderr();
        let _ = e.write_all(self.prog);
        let _ = e.write_all(b": ");
        let _ = e.write_all(&msg);
        let _ = e.write_all(b"\nTry '");
        let _ = e.write_all(self.prog);
        let _ = e.write_all(b" --help' for more information.\n");
        ExitCode::from(1)
    }

    fn parse_long(&mut self, arg: &[u8]) -> Result<Ev, ExitCode> {
        let body = &arg[2..];
        let eq = body.iter().position(|&b| b == b'=');
        let (name, inline_val) = match eq {
            Some(p) => (&body[..p], Some(body[p + 1..].to_vec())),
            None => (body, None),
        };

        let mut matches: Vec<&LongOpt> = LONGOPTS
            .iter()
            .filter(|o| o.name.as_bytes() == name)
            .collect();
        if matches.is_empty() && !name.is_empty() {
            matches = LONGOPTS
                .iter()
                .filter(|o| o.name.as_bytes().starts_with(name))
                .collect();
        }
        if matches.is_empty() {
            let mut m = b"unrecognized option '--".to_vec();
            m.extend_from_slice(name);
            m.push(b'\'');
            return Err(self.getopt_err(m));
        }
        if matches.len() > 1 {
            let mut m = b"option '--".to_vec();
            m.extend_from_slice(name);
            m.extend_from_slice(b"' is ambiguous; possibilities:");
            for o in &matches {
                m.push(b' ');
                m.extend_from_slice(b"'--");
                m.extend_from_slice(o.name.as_bytes());
                m.push(b'\'');
            }
            return Err(self.getopt_err(m));
        }
        let opt = matches[0];
        match opt.kind {
            ArgKind::None => {
                if inline_val.is_some() {
                    let mut m = b"option '--".to_vec();
                    m.extend_from_slice(opt.name.as_bytes());
                    m.extend_from_slice(b"' doesn't allow an argument");
                    return Err(self.getopt_err(m));
                }
                Ok((opt.val, None))
            }
            ArgKind::Required => {
                if let Some(v) = inline_val {
                    Ok((opt.val, Some(v)))
                } else {
                    match self.next_arg() {
                        Some(v) => Ok((opt.val, Some(v))),
                        None => {
                            let mut m = b"option '--".to_vec();
                            m.extend_from_slice(opt.name.as_bytes());
                            m.extend_from_slice(b"' requires an argument");
                            Err(self.getopt_err(m))
                        }
                    }
                }
            }
        }
    }

    fn parse_shorts(&mut self, arg: &[u8]) -> Result<Vec<Ev>, ExitCode> {
        let mut out = Vec::new();
        let mut j = 1;
        while j < arg.len() {
            let c = arg[j];
            if !SHORTOPTS.contains(&c) {
                let mut m = b"invalid option -- '".to_vec();
                m.push(c);
                m.push(b'\'');
                return Err(self.getopt_err(m));
            }
            if short_takes_arg(c) {
                let val = if j + 1 < arg.len() {
                    arg[j + 1..].to_vec()
                } else {
                    match self.next_arg() {
                        Some(v) => v,
                        None => {
                            let mut m = b"option requires an argument -- '".to_vec();
                            m.push(c);
                            m.push(b'\'');
                            return Err(self.getopt_err(m));
                        }
                    }
                };
                out.push((c as i32, Some(val)));
                return Ok(out);
            }
            out.push((c as i32, None));
            j += 1;
        }
        Ok(out)
    }

    /// GNU getopt permutation: options may follow operands.
    fn parse_all(&mut self) -> Result<(Vec<Ev>, Vec<Vec<u8>>), ExitCode> {
        let mut events = Vec::new();
        let mut operands: Vec<Vec<u8>> = Vec::new();
        let mut end_opts = false;
        while self.i < self.args.len() {
            let arg = self.args[self.i].clone();
            self.i += 1;
            if end_opts {
                operands.push(arg);
                continue;
            }
            if arg == b"--" {
                end_opts = true;
                continue;
            }
            if arg.len() > 2 && arg.starts_with(b"--") {
                events.push(self.parse_long(&arg)?);
            } else if arg.len() > 1 && arg[0] == b'-' {
                events.extend(self.parse_shorts(&arg)?);
            } else {
                operands.push(arg);
            }
        }
        Ok((events, operands))
    }
}

// ---------------- diagnostics ----------------

fn error_exit(p: &[u8], msg: &[u8], errno: i32) -> ExitCode {
    let mut e = io::stderr();
    let _ = e.write_all(p);
    let _ = e.write_all(b": ");
    let _ = e.write_all(msg);
    if errno != 0 {
        let _ = e.write_all(b": ");
        let _ =
            e.write_all(sigmaos_ptx::errno_text(&io::Error::from_raw_os_error(errno)).as_slice());
    }
    let _ = e.write_all(b"\n");
    ExitCode::from(1)
}

fn usage_error(p: &[u8], msg: &[u8]) -> ExitCode {
    let mut e = io::stderr();
    let _ = e.write_all(p);
    let _ = e.write_all(b": ");
    let _ = e.write_all(msg);
    let _ = e.write_all(b"\nTry '");
    let _ = e.write_all(p);
    let _ = e.write_all(b" --help' for more information.\n");
    ExitCode::from(1)
}

fn print_help(p: &[u8]) {
    let prog = String::from_utf8_lossy(p);
    let mut help = format!("Usage: {} [OPTION]... [INPUT]...   (without -G)\n  or:  {} -G [OPTION]... [INPUT [OUTPUT]]\nOutput a permuted index, including context, of the words in the input files.\n\nWith no FILE, or when FILE is -, read standard input.\n\nMandatory arguments to long options are mandatory for short options too.\n  -A, --auto-reference           output automatically generated references\n  -G, --traditional              behave more like System V \'ptx\'\n  -F, --flag-truncation=STRING   use STRING for flagging line truncations.\n                                 The default is \'/\'\n  -M, --macro-name=STRING        macro name to use instead of \'xx\'\n  -O, --format=roff              generate output as roff directives\n  -R, --right-side-refs          put references at right, not counted in -w\n  -S, --sentence-regexp=REGEXP   for end of lines or end of sentences\n  -T, --format=tex               generate output as TeX directives\n  -W, --word-regexp=REGEXP       use REGEXP to match each keyword\n  -b, --break-file=FILE          word break characters in this FILE\n  -f, --ignore-case              fold lower case to upper case for sorting\n  -g, --gap-size=NUMBER          gap size in columns between output fields\n  -i, --ignore-file=FILE         read ignore word list from FILE\n  -o, --only-file=FILE           read only word list from this FILE\n  -r, --references               first field of each line is a reference\n  -t, --typeset-mode               - not implemented -\n  -w, --width=NUMBER             output width in columns, reference excluded\n      --help        display this help and exit\n      --version     output version information and exit\n\nGNU coreutils online help: <https://www.gnu.org/software/coreutils/>\nFull documentation <https://www.gnu.org/software/coreutils/ptx>\nor available locally via: info \'(coreutils) ptx invocation\'\n", prog, prog);
    if !sigmaos_ptx::lc_messages_is_en() {
        if let Some(i) = help.find("\nFull documentation") {
            let tail = help.split_off(i + 1);
            help.push_str(
                "Report any translation bugs to <https://translationproject.org/team/>\n",
            );
            help.push_str(&tail);
        }
    }
    print!("{}", help);
    let _ = io::stdout().flush();
}

fn main() -> ExitCode {
    let p = prog();
    let args: Vec<Vec<u8>> = env::args_os()
        .skip(1)
        .map(|s| s.as_bytes().to_vec())
        .collect();

    let mut parser = Parser {
        args: &args,
        i: 0,
        prog: &p,
    };
    let (events, operands) = match parser.parse_all() {
        Ok(v) => v,
        Err(code) => return code,
    };

    let mut ptx = Ptx::default();
    let mut output_file: Option<Vec<u8>> = None;

    for (val, arg) in events {
        match val {
            OPT_uG => ptx.gnu_extensions = false,
            OPT_b => ptx.break_file = arg,
            OPT_f => ptx.ignore_case = true,
            OPT_g => {
                let optarg = arg.unwrap_or_default();
                match xstrtoimax_base0(&optarg) {
                    Some(v) if v > 0 => ptx.gap_size = v,
                    _ => {
                        let mut m = b"invalid gap width: ".to_vec();
                        m.extend_from_slice(&sigmaos_ptx::quote_locale(&optarg));
                        return error_exit(&p, &m, 0);
                    }
                }
            }
            OPT_i => ptx.ignore_file = arg,
            OPT_o => ptx.only_file = arg,
            OPT_r => ptx.input_reference = true,
            OPT_t => {} // not implemented in C either
            OPT_w => {
                let optarg = arg.unwrap_or_default();
                match xstrtoimax_base0(&optarg) {
                    Some(v) if v > 0 => ptx.line_width = v,
                    _ => {
                        let mut m = b"invalid line width: ".to_vec();
                        m.extend_from_slice(&sigmaos_ptx::quote_locale(&optarg));
                        return error_exit(&p, &m, 0);
                    }
                }
            }
            OPT_uA => ptx.auto_reference = true,
            OPT_uF => {
                let mut v = arg.unwrap_or_default();
                unescape_string(&mut v);
                ptx.truncation_string = v;
            }
            OPT_uM => ptx.macro_name = arg.unwrap_or_default(),
            OPT_uO => ptx.output_format = Format::Roff,
            OPT_uR => ptx.right_reference = true,
            OPT_uS => {
                let mut v = arg.unwrap_or_default();
                unescape_string(&mut v);
                ptx.context_regex = Some(v);
            }
            OPT_uT => ptx.output_format = Format::Tex,
            OPT_uW => {
                let mut v = arg.unwrap_or_default();
                unescape_string(&mut v);
                ptx.word_regex = if v.is_empty() { None } else { Some(v) };
            }
            OPT_FORMAT => {
                let optarg = arg.unwrap_or_default();
                match optarg.as_slice() {
                    b"roff" => ptx.output_format = Format::Roff,
                    b"tex" => ptx.output_format = Format::Tex,
                    _ => {
                        // xargmatch diagnostic
                        let mut m = b"invalid argument ".to_vec();
                        m.extend_from_slice(&sigmaos_ptx::quote_locale(&optarg));
                        m.extend_from_slice(b" for ");
                        m.extend_from_slice(&sigmaos_ptx::quote_locale(b"--format"));
                        m.push(b'\n');
                        m.extend_from_slice(b"Valid arguments are:\n");
                        m.extend_from_slice(b"  - ");
                        m.extend_from_slice(&sigmaos_ptx::quote_locale(b"roff"));
                        m.push(b'\n');
                        m.extend_from_slice(b"  - ");
                        m.extend_from_slice(&sigmaos_ptx::quote_locale(b"tex"));
                        m.push(b'\n');
                        let mut e = io::stderr();
                        let _ = e.write_all(&p);
                        let _ = e.write_all(b": ");
                        let _ = e.write_all(&m);
                        let _ = e.write_all(b"Try '");
                        let _ = e.write_all(&p);
                        let _ = e.write_all(b" --help' for more information.\n");
                        return ExitCode::from(1);
                    }
                }
            }
            OPT_HELP => {
                print_help(&p);
                return ExitCode::SUCCESS;
            }
            OPT_VERSION => {
                println!("ptx (GNU coreutils) 9.4");
                println!("Copyright (C) 2023 Free Software Foundation, Inc.");
                println!("License GPLv3+: GNU GPL version 3 or later <https://gnu.org/licenses/gpl.html>.");
                println!("This is free software: you are free to change and redistribute it.");
                println!("There is NO WARRANTY, to the extent permitted by law.");
                println!();
                println!("Written by François Pinard.");
                return ExitCode::SUCCESS;
            }
            _ => unreachable!(),
        }
    }

    // Remaining arguments.
    if operands.is_empty() {
        ptx.input_names = vec![None];
    } else if ptx.gnu_extensions {
        ptx.input_names = operands
            .into_iter()
            .map(|n| {
                if n.is_empty() || n == b"-" {
                    None
                } else {
                    Some(n)
                }
            })
            .collect();
    } else {
        // -G: one input, optional output redirect, no more.
        let first = operands[0].clone();
        ptx.input_names = vec![if first.is_empty() || first == b"-" {
            None
        } else {
            Some(first)
        }];
        if operands.len() > 1 {
            output_file = Some(operands[1].clone());
        }
        if operands.len() > 2 {
            let mut m = b"extra operand ".to_vec();
            m.extend_from_slice(&sigmaos_ptx::quote_locale(&operands[2]));
            return usage_error(&p, &m);
        }
    }

    // Output destination.
    let mut out_file;
    let stdout = io::stdout();
    let mut lock = stdout.lock();
    let w: &mut dyn Write = if let Some(path) = output_file {
        match File::create(std::ffi::OsStr::from_bytes(&path)) {
            Ok(f) => {
                out_file = f;
                &mut out_file
            }
            Err(e) => {
                return error_exit(
                    &p,
                    &sigmaos_ptx::quotef(&path),
                    e.raw_os_error().unwrap_or(0),
                );
            }
        }
    } else {
        &mut lock
    };

    match ptx.run(w) {
        Ok(()) => ExitCode::SUCCESS,
        Err(PtxError { msg, errno }) => error_exit(&p, &msg, errno),
    }
}
