//! ptx — produce a permuted index of file contents.
#![forbid(unsafe_code)]

/// Build a permuted index: for each word position, emit "keyword rest-of-line".
pub fn permuted_index(lines: &[String], ignore_case: bool) -> Vec<String> {
    let mut out = Vec::new();
    for line in lines {
        let words: Vec<&str> = line.split_whitespace().collect();
        for (i, w) in words.iter().enumerate() {
            if w.len() < 2 {
                continue;
            }
            let keyword = if ignore_case {
                w.to_lowercase()
            } else {
                w.to_string()
            };
            let rest = words[i + 1..].join(" ");
            let prefix = words[..i].join(" ");
            let tail = if rest.is_empty() {
                String::new()
            } else {
                format!(" {rest}")
            };
            let head = if prefix.is_empty() {
                String::new()
            } else {
                format!("{prefix} ")
            };
            out.push(format!("{keyword}\t{head}{tail}\t{line}"));
        }
    }
    out.sort();
    out
}
