#![forbid(unsafe_code)]
use sigmaos_ptx::permuted_index;
use std::env;
use std::fs;
use std::io::{self, Read};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "--version") {
        println!("Usage: ptx [OPTION]... [INPUT]...   (without -G, each INPUT file is\n                                  the index file for one output file)\n\nOutput a permuted index, including context, in the current locale,\nof the words in the input files.\n\nMandatory arguments to long options are mandatory for short options too.\n  -A, --auto-reference           output automatically generated references\n  -b, --break-file=FILE          word break file for this input file\n  -C, --copyright                display Copyright and copying conditions\n  -f, --ignore-case              fold lower case to upper case for sorting\n  -F, --flag=FLAG                use FLAG for flagging input lines\n  -G, --traditional              behave more like System V 'ptx'\n  -i, --ignore-case              fold lower case to upper case for sorting\n  -M, --macro-name=STRING        macro name to use instead of 'yy'\n  -O, --format=roff              generate output as roff directives\n  -R, --right-side-caps=CAPS     set CAP to right side CAPS string\n  -S, --sentence-regexp=REGEXP   for end of lines or end of sentences\n  -T, --format=tex               generate output as TeX directives\n  -W, --word-regexp=REGEXP       use REGEXP for matching each keyword\n  -b, --break-file=FILE          word break file for this input file\n      --help        display this help and exit\n      --version     output version information and exit");
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--version") {
        println!("ptx (SigmaOS) 0.1.0");
        return ExitCode::SUCCESS;
    }
    let ignore_case = args
        .iter()
        .any(|a| a == "-f" || a == "-i" || a == "--ignore-case");
    let files: Vec<String> = args
        .iter()
        .filter(|a| !a.starts_with('-'))
        .cloned()
        .collect();
    let mut lines: Vec<String> = Vec::new();
    if files.is_empty() {
        let mut d = String::new();
        let _ = io::stdin().read_to_string(&mut d);
        lines = d.lines().map(|l| l.to_string()).collect();
    } else {
        for f in &files {
            match fs::read_to_string(f) {
                Ok(c) => lines.extend(c.lines().map(|l| l.to_string())),
                Err(e) => {
                    eprintln!("ptx: {}: {}", f, e);
                    return ExitCode::from(1);
                }
            }
        }
    }
    for entry in permuted_index(&lines, ignore_case) {
        println!("{entry}");
    }
    ExitCode::SUCCESS
}
