// SPDX-License-Identifier: GPL-3.0-or-later
//! Faithful port of GNU coreutils `ptx` (src/ptx.c, coreutils 9.4):
//! permuted index generator with kwic-style context fields, roff/TeX/
//! dumb output formats, break/ignore/only word files, and a BRE regex
//! engine (`bre` module) matching glibc `re_*` semantics.
#![forbid(unsafe_code)]

pub mod bre;

use std::io::{self, Read, Write};
use std::sync::OnceLock;

// quotearg: faithful port of gnulib quotearg (quotef/quoteaf/quote_locale)
// ------------------------------------------------------------------

/// Whether the locale codeset is UTF-8 (single-byte locales get ''
/// quotes and per-byte isprint checks, like MB_CUR_MAX == 1).
pub fn is_utf8_locale() -> bool {
    static UTF8: OnceLock<bool> = OnceLock::new();
    *UTF8.get_or_init(|| {
        if let Ok(out) = std::process::Command::new("locale")
            .arg("charmap")
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
        {
            if out.status.success() {
                let cs = String::from_utf8_lossy(&out.stdout).to_ascii_uppercase();
                let cs = cs.trim();
                if cs.contains("UTF-8") || cs.contains("UTF8") {
                    return true;
                }
                if !cs.is_empty() {
                    return false;
                }
            }
        }
        for var in ["LC_ALL", "LC_CTYPE", "LANG"] {
            if let Ok(v) = std::env::var(var) {
                if v.is_empty() {
                    continue;
                }
                let u = v.to_ascii_uppercase();
                return u.contains("UTF-8") || u.contains("UTF8");
            }
        }
        false
    })
}

fn unibyte_locale() -> bool {
    !is_utf8_locale()
}

#[derive(Clone, Copy, PartialEq)]
enum QStyle {
    ShellAlways,
    CQuote,
    Locale,
}

struct QState {
    out: Vec<u8>,
    elide: bool,
    style: QStyle,
    escaping: bool,
    pending_shell_escape_end: bool,
    encountered_single_quote: bool,
    all_compat: bool,
    unibyte: bool,
    qtt_colon: bool,
}

impl QState {
    #[inline]
    fn store(&mut self, c: u8) {
        self.out.push(c);
    }

    fn start_esc(&mut self) -> Result<(), ()> {
        if self.elide {
            return Err(());
        }
        self.escaping = true;
        if self.style == QStyle::ShellAlways && !self.pending_shell_escape_end {
            self.store(b'\'');
            self.store(b'$');
            self.store(b'\'');
            self.pending_shell_escape_end = true;
        }
        self.store(b'\\');
        Ok(())
    }

    fn end_esc(&mut self) {
        if self.pending_shell_escape_end && !self.escaping {
            self.store(b'\'');
            self.store(b'\'');
            self.pending_shell_escape_end = false;
        }
    }
}

fn locale_quotes() -> (&'static [u8], &'static [u8]) {
    if is_utf8_locale() {
        ("\u{2018}".as_bytes(), "\u{2019}".as_bytes())
    } else {
        (b"'", b"'")
    }
}

fn scan_mb(arg: &[u8], i: usize, unibyte: bool) -> (usize, bool) {
    if unibyte {
        let c = arg[i];
        return (1, (0x20..=0x7e).contains(&c));
    }
    let rest = &arg[i..];
    match std::str::from_utf8(rest) {
        Ok(s) => {
            let ch = s.chars().next().unwrap();
            (ch.len_utf8(), is_c32print(ch))
        }
        Err(e) => {
            let v = e.valid_up_to();
            if v > 0 {
                let ch = std::str::from_utf8(&rest[..v])
                    .unwrap()
                    .chars()
                    .next()
                    .unwrap();
                (ch.len_utf8(), is_c32print(ch))
            } else {
                (1, false)
            }
        }
    }
}

fn is_c32print(ch: char) -> bool {
    !ch.is_control()
}

#[derive(Default)]
pub struct QResult {
    out: Vec<u8>,
    pending_end: bool,
    all_compat: bool,
    encountered_sq: bool,
}

fn quotearg_pass(
    arg: &[u8],
    elide: bool,
    style: QStyle,
    qtt_colon: bool,
    pending0: bool,
) -> Result<QResult, ()> {
    let n = arg.len();
    let (left_quote, right_quote) = if style == QStyle::Locale {
        locale_quotes()
    } else {
        (&b"'"[..], &b"'"[..])
    };
    let quote_string: &[u8] = match style {
        QStyle::CQuote => b"\"",
        QStyle::Locale => right_quote,
        _ => b"'",
    };
    let is_shell = style == QStyle::ShellAlways;

    let mut q = QState {
        out: Vec::new(),
        elide,
        style,
        escaping: false,
        pending_shell_escape_end: pending0,
        encountered_single_quote: false,
        all_compat: true,
        unibyte: unibyte_locale(),
        qtt_colon,
    };

    match style {
        QStyle::CQuote => {
            if !elide {
                q.store(b'"');
            }
        }
        QStyle::Locale => {
            if !elide {
                for &b in left_quote {
                    q.store(b);
                }
            }
        }
        QStyle::ShellAlways => {
            if !elide {
                q.store(b'\'');
            }
        }
    }

    let mut i = 0usize;
    while i < n {
        q.escaping = false;
        let mut is_right_quote = false;
        if style != QStyle::ShellAlways
            && !quote_string.is_empty()
            && arg[i..].starts_with(quote_string)
        {
            if elide {
                return Err(());
            }
            is_right_quote = true;
        }

        let c = arg[i];
        let mut compat = false;
        let mut esc: Option<u8> = None;
        let mut mb: Option<(usize, bool)> = None;
        let mut pre: Option<&'static [u8]> = None;

        match c {
            0 => {
                q.start_esc()?;
                if style != QStyle::ShellAlways && i + 1 < n && arg[i + 1].is_ascii_digit() {
                    q.store(b'0');
                    q.store(b'0');
                }
                q.end_esc();
                q.store(b'0');
                if !compat {
                    q.all_compat = false;
                }
                i += 1;
                continue;
            }
            b'?' => {
                if is_shell && elide {
                    return Err(());
                }
            }
            0x07 => esc = Some(b'a'),
            0x08 => esc = Some(b'b'),
            0x0c => esc = Some(b'f'),
            b'\n' => {
                if is_shell && elide {
                    return Err(());
                }
                esc = Some(b'n');
            }
            b'\r' => {
                if is_shell && elide {
                    return Err(());
                }
                esc = Some(b'r');
            }
            b'\t' => {
                if is_shell && elide {
                    return Err(());
                }
                esc = Some(b't');
            }
            0x0b => esc = Some(b'v'),
            b'\\' => {
                if is_shell {
                    if elide {
                        return Err(());
                    }
                } else {
                    esc = Some(b'\\');
                }
            }
            b'{' | b'}' => {
                if n == 1 {
                    compat = true;
                    if is_shell && elide {
                        return Err(());
                    }
                }
            }
            b'#' | b'~' => {
                if i == 0 {
                    compat = true;
                    if is_shell && elide {
                        return Err(());
                    }
                }
            }
            b' ' => {
                compat = true;
                if is_shell && elide {
                    return Err(());
                }
            }
            b'!' | b'"' | b'$' | b'&' | b'(' | b')' | b'*' | b';' | b'<' | b'=' | b'>' | b'['
            | b'^' | b'`' | b'|' => {
                if is_shell && elide {
                    return Err(());
                }
            }
            b'\'' => {
                q.encountered_single_quote = true;
                compat = true;
                if is_shell {
                    if elide {
                        return Err(());
                    }
                    pre = Some(b"'\\'");
                    q.pending_shell_escape_end = false;
                }
            }
            b'%'
            | b'+'
            | b','
            | b'-'
            | b'.'
            | b'/'
            | b'0'..=b'9'
            | b'A'..=b'Z'
            | b']'
            | b'_'
            | b'a'..=b'z'
            | b':' => {
                compat = true;
            }
            _ => {
                mb = Some(scan_mb(arg, i, q.unibyte));
            }
        }

        if let Some((m, printable)) = mb {
            compat = printable;
            if 1 < m || (!printable) {
                let ilim = i + m;
                let mut j = i;
                let mut cc = arg[j];
                loop {
                    if !printable {
                        q.start_esc()?;
                        q.store(b'0' + (cc >> 6));
                        q.store(b'0' + ((cc >> 3) & 7));
                        cc = b'0' + (cc & 7);
                    } else if is_right_quote {
                        q.store(b'\\');
                        is_right_quote = false;
                    }
                    if ilim <= j + 1 {
                        break;
                    }
                    q.end_esc();
                    q.store(cc);
                    j += 1;
                    cc = arg[j];
                }
                q.end_esc();
                q.store(cc);
                if !compat {
                    q.all_compat = false;
                }
                i = j + 1;
                continue;
            }
        }

        if !is_right_quote && (!is_shell || elide) && q.qtt_colon && c == b':' {
            q.start_esc()?;
            q.end_esc();
            q.store(b':');
            if !compat {
                q.all_compat = false;
            }
            i += 1;
            continue;
        }

        if let Some(p) = pre {
            for &b in p {
                q.store(b);
            }
        }
        if esc.is_some() {
            q.start_esc()?;
        }
        q.end_esc();
        q.store(esc.unwrap_or(c));
        if !compat {
            q.all_compat = false;
        }
        i += 1;
    }

    if q.out.is_empty() && is_shell && elide {
        return Err(());
    }

    if !elide {
        for &b in quote_string {
            q.store(b);
        }
    }
    Ok(QResult {
        out: q.out,
        pending_end: q.pending_shell_escape_end,
        all_compat: q.all_compat,
        encountered_sq: q.encountered_single_quote,
    })
}

fn quotearg_shell_full(arg: &[u8], qtt_colon: bool) -> Vec<u8> {
    let r = quotearg_pass(arg, false, QStyle::ShellAlways, qtt_colon, false).unwrap_or_default();
    if !r.encountered_sq {
        return r.out;
    }
    if r.all_compat {
        return quotearg_pass(arg, false, QStyle::CQuote, qtt_colon, false)
            .map(|x| x.out)
            .unwrap_or_default();
    }
    quotearg_pass(arg, false, QStyle::ShellAlways, qtt_colon, r.pending_end)
        .map(|x| x.out)
        .unwrap_or_default()
}

/// quotef(): shell-escape quoting with ':' in quote_these_too.
pub fn quotef(name: &[u8]) -> Vec<u8> {
    match quotearg_pass(name, true, QStyle::ShellAlways, true, false) {
        Ok(v) => v.out,
        Err(()) => quotearg_shell_full(name, false),
    }
}

/// quoteaf(): shell_escape_always_quoting_style.
pub fn quoteaf(name: &[u8]) -> Vec<u8> {
    quotearg_shell_full(name, false)
}

/// quote(): locale_quoting_style — always quoted, C-style escapes.
pub fn quote_locale(name: &[u8]) -> Vec<u8> {
    quotearg_pass(name, false, QStyle::Locale, false, false)
        .map(|x| x.out)
        .unwrap_or_default()
}

pub fn errno_text(e: &io::Error) -> Vec<u8> {
    let s = e.to_string();
    match s.rfind(" (os error") {
        Some(i) => s.as_bytes()[..i].to_vec(),
        None => s.into_bytes(),
    }
}

// =====================================================================
// ptx engine — faithful port of src/ptx.c (coreutils 9.4)
// =====================================================================

/// Output format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// Not yet selected.
    Unknown,
    /// Plain terminal output (GNU default).
    Dumb,
    /// roff/nroff directives (`-O`).
    Roff,
    /// TeX directives (`-T`).
    Tex,
}

/// Fatal error carrying optional errno, mirroring `error(status, errno, ...)`.
#[derive(Debug)]
pub struct PtxError {
    /// Message bytes (already formatted, may contain UTF-8 quotes).
    pub msg: Vec<u8>,
    /// errno value, 0 when none.
    pub errno: i32,
}

impl PtxError {
    pub fn plain(msg: Vec<u8>) -> Self {
        PtxError { msg, errno: 0 }
    }
    pub fn with_errno(msg: Vec<u8>, e: &io::Error) -> Self {
        PtxError {
            msg,
            errno: e.raw_os_error().unwrap_or(0),
        }
    }
}

impl std::fmt::Display for PtxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&String::from_utf8_lossy(&self.msg))
    }
}
impl std::error::Error for PtxError {}

/// A word: (offset, length) into a byte buffer.
type Word = (usize, usize);

/// Sorted table of words read from a file (ignore/only lists).  Keeps
/// the file bytes alive so offsets stay valid.
struct WordTable {
    data: Vec<u8>,
    words: Vec<Word>,
}

/// One keyword occurrence under construction.
#[derive(Clone, Copy)]
struct Occurs {
    key_start: usize,
    key_size: usize,
    left: i64,
    right: i64,
    reference: i64,
    file_index: usize,
}

/// A BLOCK: byte range [start, end) into the current file buffer.
/// `start == usize::MAX` marks the C nullptr case.
#[derive(Clone, Copy)]
struct Block {
    start: usize,
    end: usize,
}

impl Block {
    const NULL: Block = Block {
        start: usize::MAX,
        end: usize::MAX,
    };
}

/// Locale-ish ASCII ctype helpers (C locale semantics for single bytes).
fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}
fn is_alpha(b: u8) -> bool {
    b.is_ascii_alphabetic()
}
fn is_xdigit(b: u8) -> bool {
    b.is_ascii_hexdigit()
}
fn is_odigit(b: u8) -> bool {
    (b'0'..=b'7').contains(&b)
}

/// Engine state — mirrors the file-scope statics of ptx.c.
pub struct Ptx {
    // options
    pub gnu_extensions: bool,
    pub auto_reference: bool,
    pub input_reference: bool,
    pub right_reference: bool,
    pub line_width: i64,
    pub gap_size: i64,
    pub truncation_string: Vec<u8>,
    pub macro_name: Vec<u8>,
    pub output_format: Format,
    pub ignore_case: bool,
    pub break_file: Option<Vec<u8>>,
    pub only_file: Option<Vec<u8>>,
    pub ignore_file: Option<Vec<u8>>,
    /// Word regexp pattern bytes (already unescaped); empty → None.
    pub word_regex: Option<Vec<u8>>,
    /// Context/sentence regexp pattern bytes (unescaped).
    pub context_regex: Option<Vec<u8>>,

    // compiled state
    folded: [u8; 256],
    context_re: Option<bre::Regex>,
    context_re_pattern: Option<Vec<u8>>,
    word_re: Option<bre::Regex>,
    word_fastmap: [bool; 256],
    ignore_table: Option<WordTable>,
    only_table: Option<WordTable>,

    // input
    pub input_names: Vec<Option<Vec<u8>>>, // None = stdin/"-"
    texts: Vec<Vec<u8>>,
    occurs: Vec<Occurs>,
    total_line_count: i64,
    file_line_count: Vec<i64>,
    maximum_word_length: usize,
    reference_max_width: usize,

    // output parameters
    half_line_width: i64,
    before_max_width: i64,
    keyafter_max_width: i64,
    truncation_string_length: usize,
    edited_flag: [bool; 256],
    reference_buf: Vec<u8>,

    // current output line fields (offsets into texts[occurs.file_index])
    tail: Block,
    tail_trunc: bool,
    before: Block,
    before_trunc: bool,
    keyafter: Block,
    keyafter_trunc: bool,
    head: Block,
    head_trunc: bool,
    reference: Block,
    reference_data: Vec<u8>,
    cur_file_index: usize,
}

impl Default for Ptx {
    fn default() -> Self {
        Ptx {
            gnu_extensions: true,
            auto_reference: false,
            input_reference: false,
            right_reference: false,
            line_width: 72,
            gap_size: 3,
            truncation_string: b"/".to_vec(),
            macro_name: b"xx".to_vec(),
            output_format: Format::Unknown,
            ignore_case: false,
            break_file: None,
            only_file: None,
            ignore_file: None,
            word_regex: None,
            context_regex: None,
            folded: [0; 256],
            context_re: None,
            context_re_pattern: None,
            word_re: None,
            word_fastmap: [false; 256],
            ignore_table: None,
            only_table: None,
            input_names: Vec::new(),
            texts: Vec::new(),
            occurs: Vec::new(),
            total_line_count: 0,
            file_line_count: Vec::new(),
            maximum_word_length: 0,
            reference_max_width: 0,
            half_line_width: 0,
            before_max_width: 0,
            keyafter_max_width: 0,
            truncation_string_length: 0,
            edited_flag: [false; 256],
            reference_buf: Vec::new(),
            tail: Block::NULL,
            tail_trunc: false,
            before: Block::NULL,
            before_trunc: false,
            keyafter: Block::NULL,
            keyafter_trunc: false,
            head: Block::NULL,
            head_trunc: false,
            reference: Block::NULL,
            reference_data: Vec::new(),
            cur_file_index: 0,
        }
    }
}

// ------------------------------------------------------------------
// comparison / tables
// ------------------------------------------------------------------

/// C-locale toupper for a single byte (folded_chars table).
fn fold_byte(b: u8) -> u8 {
    if b.is_ascii_lowercase() {
        b - b'a' + b'A'
    } else {
        b
    }
}

/// compare_words: byte-wise; with ignore_case each byte is folded
/// first.  Returns <0 / 0 / >0.
fn compare_words(a: &[u8], b: &[u8], ignore_case: bool) -> i32 {
    let n = a.len().min(b.len());
    for i in 0..n {
        let (x, y) = if ignore_case {
            (fold_byte(a[i]), fold_byte(b[i]))
        } else {
            (a[i], b[i])
        };
        let v = x as i32 - y as i32;
        if v != 0 {
            return v;
        }
    }
    (a.len() > b.len()) as i32 - (a.len() < b.len()) as i32
}

/// search_table: binary search for word in sorted table.
fn search_table(words: &[(usize, usize)], data: &[u8], word: &[u8], ignore_case: bool) -> bool {
    if words.is_empty() {
        return false;
    }
    let (mut lo, mut hi) = (0i64, words.len() as i64 - 1);
    while lo <= hi {
        let mid = ((lo + hi) / 2) as usize;
        let w = words[mid];
        // C: compare_words(word, table->start + middle)
        let v = compare_words(word, &data[w.0..w.0 + w.1], ignore_case);
        if v < 0 {
            hi = mid as i64 - 1;
        } else if v > 0 {
            lo = mid as i64 + 1;
        } else {
            return true;
        }
    }
    false
}

// ------------------------------------------------------------------
// file reading
// ------------------------------------------------------------------

/// swallow_file_in_memory: read whole file (or stdin for None/"-")
/// into memory.
fn swallow_file(
    name: Option<&[u8]>,
    stdin_data: &mut Option<Vec<u8>>,
) -> Result<Vec<u8>, PtxError> {
    let using_stdin = name.map(|n| n.is_empty() || n == b"-").unwrap_or(true);
    if using_stdin {
        if let Some(d) = stdin_data.take() {
            return Ok(d);
        }
        let mut buf = Vec::new();
        io::stdin()
            .lock()
            .read_to_end(&mut buf)
            .map_err(|e| PtxError::with_errno(quotef(b"-"), &e))?;
        Ok(buf)
    } else {
        let path = std::ffi::OsStr::from_bytes(name.unwrap());
        std::fs::read(path).map_err(|e| PtxError::with_errno(quotef(name.unwrap()), &e))
    }
}

use std::os::unix::ffi::OsStrExt;

// ------------------------------------------------------------------
// parameter files
// ------------------------------------------------------------------

/// digest_break_file: every byte in the file is a break char.
fn digest_break_file(data: &[u8], fastmap: &mut [bool; 256], gnu: bool) {
    fastmap.fill(true);
    for &c in data {
        fastmap[c as usize] = false;
    }
    if !gnu {
        fastmap[b' ' as usize] = false;
        fastmap[b'\t' as usize] = false;
        fastmap[b'\n' as usize] = false;
    }
}

/// digest_word_file: one word per line, sorted.
fn digest_word_file(data: &[u8], ignore_case: bool) -> WordTable {
    let mut words = Vec::new();
    let mut cur = 0usize;
    while cur < data.len() {
        let start = cur;
        while cur < data.len() && data[cur] != b'\n' {
            cur += 1;
        }
        if cur > start {
            words.push((start, cur - start));
        }
        if cur < data.len() {
            cur += 1;
        }
    }
    let owned = data.to_vec();
    words.sort_by(|a, b| {
        compare_words(&owned[a.0..a.0 + a.1], &owned[b.0..b.0 + b.1], ignore_case).cmp(&0)
    });
    WordTable { data: owned, words }
}

// ------------------------------------------------------------------
// regex init
// ------------------------------------------------------------------

/// initialize_regex: case folding table, context/word regexps,
/// word fastmap.
fn initialize_regex(p: &mut Ptx) -> Result<(), PtxError> {
    if p.ignore_case {
        for (c, slot) in p.folded.iter_mut().enumerate() {
            *slot = if (c as u8).is_ascii_lowercase() {
                (c as u8) - b'a' + b'A'
            } else {
                c as u8
            };
        }
    } else {
        for (c, slot) in p.folded.iter_mut().enumerate() {
            *slot = c as u8;
        }
    }
    let translate = if p.ignore_case { Some(p.folded) } else { None };

    // context regex selection
    let ctx: Option<Vec<u8>> = match &p.context_regex {
        Some(s) => {
            if s.is_empty() {
                None
            } else {
                Some(s.clone())
            }
        }
        None => {
            if p.gnu_extensions && !p.input_reference {
                Some(b"[.?!][]\"')}]*\\($\\|\t\\|  \\)[ \t\n]*".to_vec())
            } else {
                Some(b"\n".to_vec())
            }
        }
    };
    p.context_re_pattern = ctx.clone();
    if let Some(s) = &ctx {
        p.context_re = Some(bre::compile(s, translate).map_err(|e| {
            PtxError::plain([e.0.as_bytes(), b" (for regexp ", &quote_locale(s), b")"].concat())
        })?);
    } else {
        p.context_re = None;
    }

    if let Some(s) = &p.word_regex {
        p.word_re = Some(bre::compile(s, translate).map_err(|e| {
            PtxError::plain([e.0.as_bytes(), b" (for regexp ", &quote_locale(s), b")"].concat())
        })?);
    } else if p.break_file.is_none() {
        if p.gnu_extensions {
            for (c, slot) in p.word_fastmap.iter_mut().enumerate() {
                *slot = is_alpha(c as u8);
            }
        } else {
            p.word_fastmap.fill(true);
            p.word_fastmap[b' ' as usize] = false;
            p.word_fastmap[b'\t' as usize] = false;
            p.word_fastmap[b'\n' as usize] = false;
        }
    }
    Ok(())
}

// ------------------------------------------------------------------
// scanning macros → functions
// ------------------------------------------------------------------

fn skip_non_white(buf: &[u8], cur: &mut usize, limit: usize) {
    while *cur < limit && !is_space(buf[*cur]) {
        *cur += 1;
    }
}
fn skip_white(buf: &[u8], cur: &mut usize, limit: usize) {
    while *cur < limit && is_space(buf[*cur]) {
        *cur += 1;
    }
}
fn skip_white_back(buf: &[u8], cur: &mut usize, start: usize) {
    while *cur > start && is_space(buf[*cur - 1]) {
        *cur -= 1;
    }
}

/// SKIP_SOMETHING: advance cursor past one word or one non-word char.
fn skip_something(p: &Ptx, buf: &[u8], cur: &mut usize, limit: usize) {
    if let Some(re) = &p.word_re {
        match re.anchored_len(buf, *cur, limit) {
            Some(n) => *cur += n,
            // -1 → advance 1; -2 (matcher error) can't happen
            None => *cur += 1,
        }
    } else if *cur < buf.len() && p.word_fastmap[buf[*cur] as usize] {
        while *cur < limit && p.word_fastmap[buf[*cur] as usize] {
            *cur += 1;
        }
    } else {
        *cur += 1;
    }
}

// ------------------------------------------------------------------
// find_occurs_in_text
// ------------------------------------------------------------------

impl Ptx {
    /// Port of find_occurs_in_text(file_index).
    fn find_occurs_in_text(
        &mut self,
        file_index: usize,
        stdin_data: &mut Option<Vec<u8>>,
    ) -> Result<(), PtxError> {
        // Read the file into memory first (swallow_file_in_memory).
        let name = self.input_names[file_index].clone();
        let data = swallow_file(name.as_deref(), stdin_data)?;
        self.texts.push(data);
        let buf = &self.texts[file_index];
        let text_start = 0usize;
        let text_end = buf.len();

        let mut line_start = text_start;
        let mut line_scan = text_start;
        let mut reference_length: i64 = 0;

        if self.input_reference {
            skip_non_white(buf, &mut line_scan, text_end);
            reference_length = (line_scan - line_start) as i64;
            skip_white(buf, &mut line_scan, text_end);
        }

        let mut cursor = text_start;
        while cursor < text_end {
            let mut context_start = cursor;
            let mut next_context_start = text_end;

            if let Some(cre) = &self.context_re {
                if let Some((ms, _me)) = cre.search(buf, cursor, text_end) {
                    if ms == cursor {
                        // re_search returned 0 → "match of length
                        // zero" fatal in C.
                        return Err(PtxError::plain(
                            [
                                b"error: regular expression has a match of length zero: "
                                    .as_slice(),
                                &quote_locale(&self.context_pattern_bytes()),
                            ]
                            .concat(),
                        ));
                    }
                    // next_context_start = cursor + regs.end[0]
                    next_context_start = _me;
                }
            }

            let mut context_end = next_context_start;
            skip_white_back(buf, &mut context_end, context_start);

            // word scan loop
            loop {
                // C passes context_end - cursor as the search range; a
                // negative range yields no match (-1) → break.
                if cursor > context_end {
                    break;
                }
                let (word_start, word_end) = if let Some(wre) = &self.word_re {
                    match wre.search(buf, cursor, context_end) {
                        Some((s, e)) => (s, e),
                        None => break,
                    }
                } else {
                    let mut scan = cursor;
                    while scan < context_end && !self.word_fastmap[buf[scan] as usize] {
                        scan += 1;
                    }
                    if scan == context_end {
                        break;
                    }
                    let ws = scan;
                    while scan < context_end && self.word_fastmap[buf[scan] as usize] {
                        scan += 1;
                    }
                    (ws, scan)
                };

                cursor = word_start;
                if word_end == word_start {
                    cursor += 1;
                    continue;
                }

                let key = (word_start, word_end - word_start);
                cursor = word_end;

                if key.1 > self.maximum_word_length {
                    self.maximum_word_length = key.1;
                }

                // input reference bookkeeping
                if self.input_reference {
                    while line_scan < word_start {
                        if buf[line_scan] == b'\n' {
                            self.total_line_count += 1;
                            line_scan += 1;
                            line_start = line_scan;
                            skip_non_white(buf, &mut line_scan, text_end);
                            reference_length = (line_scan - line_start) as i64;
                        } else {
                            line_scan += 1;
                        }
                    }
                    if line_scan > word_start {
                        continue;
                    }
                }

                // ignore / only tables
                let key_bytes = &buf[key.0..key.0 + key.1];
                if let Some(t) = &self.ignore_table {
                    if search_table(&t.words, &t.data, key_bytes, self.ignore_case) {
                        continue;
                    }
                }
                if let Some(t) = &self.only_table {
                    if !search_table(&t.words, &t.data, key_bytes, self.ignore_case) {
                        continue;
                    }
                }

                // reference field
                let mut reference: i64 = 0;
                if self.auto_reference {
                    while line_scan < word_start {
                        if buf[line_scan] == b'\n' {
                            self.total_line_count += 1;
                            line_scan += 1;
                            line_start = line_scan;
                            skip_non_white(buf, &mut line_scan, text_end);
                        } else {
                            line_scan += 1;
                        }
                    }
                    reference = self.total_line_count;
                } else if self.input_reference {
                    reference = (line_start as i64) - (word_start as i64);
                    if reference_length > self.reference_max_width as i64 {
                        self.reference_max_width = reference_length as usize;
                    }
                }

                // exclude reference from context
                if self.input_reference && line_start == context_start {
                    skip_non_white(buf, &mut context_start, context_end);
                    skip_white(buf, &mut context_start, context_end);
                }

                self.occurs.push(Occurs {
                    key_start: word_start,
                    key_size: key.1,
                    left: (context_start as i64) - (word_start as i64),
                    right: (context_end as i64) - (word_start as i64),
                    reference,
                    file_index,
                });
            }

            cursor = next_context_start;
        }
        Ok(())
    }

    fn context_pattern_bytes(&self) -> Vec<u8> {
        // The pattern string used for the error message: the compiled
        // context regex source (post-default-selection).
        self.context_re_pattern.clone().unwrap_or_default()
    }
}

// ------------------------------------------------------------------
// output planning
// ------------------------------------------------------------------

impl Ptx {
    /// fix_output_parameters.
    fn fix_output_parameters(&mut self) {
        // auto reference width
        if self.auto_reference {
            self.reference_max_width = 0;
            for fi in 0..self.input_names.len() {
                let mut line_ordinal = self.file_line_count[fi] + 1;
                if fi > 0 {
                    line_ordinal -= self.file_line_count[fi - 1];
                }
                let mut w = line_ordinal.to_string().len();
                if let Some(name) = &self.input_names[fi] {
                    if !name.is_empty() && name != b"-" {
                        w += name.len();
                    }
                }
                // C adds strlen(input_file_name) unconditionally when
                // non-null; "-" maps to nullptr already in input_names.
                if w > self.reference_max_width {
                    self.reference_max_width = w;
                }
            }
            self.reference_max_width += 1;
            self.reference_buf = vec![0u8; self.reference_max_width + 1];
        }

        let mut line_width = self.line_width;
        if (self.auto_reference || self.input_reference) && !self.right_reference {
            line_width -= (self.reference_max_width as i64) + self.gap_size;
        }
        if line_width < 0 {
            line_width = 0;
        }

        self.half_line_width = line_width / 2;
        self.before_max_width = self.half_line_width - self.gap_size;
        self.keyafter_max_width = self.half_line_width;

        if !self.truncation_string.is_empty() {
            self.truncation_string_length = self.truncation_string.len();
        } else {
            // truncation_string = nullptr
        }
        let has_trunc = !self.truncation_string.is_empty();
        let tsl = if has_trunc {
            self.truncation_string_length as i64
        } else {
            0
        };

        if self.gnu_extensions {
            self.before_max_width -= 2 * tsl;
            if self.before_max_width < 0 {
                self.before_max_width = 0;
            }
            self.keyafter_max_width -= 2 * tsl;
        } else {
            self.keyafter_max_width -= 2 * tsl + 1;
        }

        // edited_flag
        for (c, slot) in self.edited_flag.iter_mut().enumerate() {
            *slot = is_space(c as u8);
        }
        self.edited_flag[0x0c] = true; // form feed
        match self.output_format {
            Format::Roff => self.edited_flag[b'"' as usize] = true,
            Format::Tex => {
                for &c in b"$%&#_{}\\" {
                    self.edited_flag[c as usize] = true;
                }
            }
            _ => {}
        }
    }

    /// print_field into `out`.
    fn print_field(&self, field: Block, buf: &[u8], out: &mut Vec<u8>) {
        let end = field.end.min(buf.len());
        let start = field.start.min(end);
        for &c in &buf[start..end] {
            if self.edited_flag[c as usize] {
                match c {
                    b'"' if self.output_format == Format::Roff => out.extend_from_slice(b"\"\""),
                    b'$' | b'%' | b'&' | b'#' | b'_' if self.output_format == Format::Tex => {
                        out.push(b'\\');
                        out.push(c);
                    }
                    b'{' | b'}' if self.output_format == Format::Tex => {
                        out.extend_from_slice(b"$\\");
                        out.push(c);
                        out.extend_from_slice(b"$");
                    }
                    b'\\' if self.output_format == Format::Tex => {
                        out.extend_from_slice(b"\\backslash{}");
                    }
                    _ => out.push(b' '),
                }
            } else {
                out.push(c);
            }
        }
    }

    fn print_spaces(&self, n: i64, out: &mut Vec<u8>) {
        for _ in 0..n.max(0) {
            out.push(b' ');
        }
    }

    /// define_all_fields(occurs).
    fn define_all_fields(&mut self, occ_idx: usize) {
        let occ = self.occurs[occ_idx];
        let buf = &self.texts[occ.file_index];
        let buf_end = buf.len();

        let keyafter_start = occ.key_start;
        let mut keyafter_end = keyafter_start + occ.key_size;
        let left_context_start = (keyafter_start as i64 + occ.left).max(0) as usize;
        let right_context_end = (keyafter_start as i64 + occ.right).max(0) as usize;
        let ka_width = keyafter_start as i64 + self.keyafter_max_width;

        // keyafter
        let mut cursor = keyafter_end;
        while (cursor as i64) < right_context_end as i64 && (cursor as i64) <= ka_width {
            keyafter_end = cursor;
            skip_something(self, buf, &mut cursor, right_context_end);
        }
        if (cursor as i64) <= ka_width {
            keyafter_end = cursor;
        }
        let mut keyafter_trunc =
            !self.truncation_string.is_empty() && keyafter_end < right_context_end;
        skip_white_back(buf, &mut keyafter_end, keyafter_start);

        // left_field_start (secure backward jump)
        let mut left_field_start;
        if -(occ.left as i128) > self.half_line_width as i128 + self.maximum_word_length as i128 {
            let back = self.half_line_width as usize + self.maximum_word_length;
            left_field_start = keyafter_start.saturating_sub(back);
            skip_something(self, buf, &mut left_field_start, keyafter_start);
        } else {
            left_field_start = left_context_start;
        }

        // before
        let mut before_start = left_field_start;
        let mut before_end = keyafter_start;
        skip_white_back(buf, &mut before_end, before_start);
        while (before_start as i64 + self.before_max_width) < before_end as i64 {
            skip_something(self, buf, &mut before_start, before_end);
        }
        let mut before_trunc = false;
        if !self.truncation_string.is_empty() {
            let mut c = before_start;
            skip_white_back(buf, &mut c, 0);
            before_trunc = c > left_context_start;
        }
        skip_white(buf, &mut before_start, buf_end);

        // tail
        let tail_max_width =
            self.before_max_width - (before_end as i64 - before_start as i64) - self.gap_size;
        let mut tail = Block::NULL;
        let mut tail_trunc = false;
        if tail_max_width > 0 {
            let mut tstart = keyafter_end;
            skip_white(buf, &mut tstart, buf_end);
            let tlimit = tstart + tail_max_width as usize;
            let mut tend = tstart;
            let mut cursor = tend;
            while cursor < right_context_end && cursor < tlimit {
                tend = cursor;
                skip_something(self, buf, &mut cursor, right_context_end);
            }
            if cursor < tlimit {
                tend = cursor;
            }
            if tend > tstart {
                keyafter_trunc = false;
                tail_trunc = !self.truncation_string.is_empty() && tend < right_context_end;
            } else {
                tail_trunc = false;
            }
            skip_white_back(buf, &mut tend, tstart);
            tail = Block {
                start: tstart,
                end: tend,
            };
        }

        // head
        let head_max_width =
            self.keyafter_max_width - (keyafter_end as i64 - keyafter_start as i64) - self.gap_size;
        let mut head = Block::NULL;
        let mut head_trunc = false;
        if head_max_width > 0 {
            let mut hend = before_start;
            skip_white_back(buf, &mut hend, 0);
            let mut hstart = left_field_start;
            while (hstart as i64 + head_max_width) < hend as i64 {
                skip_something(self, buf, &mut hstart, hend);
            }
            if hend > hstart {
                before_trunc = false;
                head_trunc = !self.truncation_string.is_empty() && hstart > left_context_start;
            } else {
                head_trunc = false;
            }
            skip_white(buf, &mut hstart, hend);
            head = Block {
                start: hstart,
                end: hend,
            };
        }

        // reference → copied into reference_data
        self.reference_data.clear();
        let reference = if self.auto_reference {
            let file_name = self.input_names[occ.file_index]
                .as_ref()
                .filter(|n| !n.is_empty() && *n != b"-")
                .cloned()
                .unwrap_or_default();
            let mut line_ordinal = occ.reference + 1;
            if occ.file_index > 0 {
                line_ordinal -= self.file_line_count[occ.file_index - 1];
            }
            let mut s = file_name;
            s.push(b':');
            s.extend_from_slice(line_ordinal.to_string().as_bytes());
            self.reference_data = s;
            Block {
                start: 0,
                end: self.reference_data.len(),
            }
        } else if self.input_reference {
            let rstart = (keyafter_start as i64 + occ.reference).max(0) as usize;
            let mut rend = rstart;
            skip_non_white(buf, &mut rend, right_context_end);
            self.reference_data = buf[rstart.min(buf.len())..rend.min(buf.len())].to_vec();
            Block {
                start: 0,
                end: self.reference_data.len(),
            }
        } else {
            Block::NULL
        };

        self.tail = tail;
        self.tail_trunc = tail_trunc;
        self.before = Block {
            start: before_start,
            end: before_end,
        };
        self.before_trunc = before_trunc;
        self.keyafter = Block {
            start: keyafter_start,
            end: keyafter_end,
        };
        self.keyafter_trunc = keyafter_trunc;
        self.head = head;
        self.head_trunc = head_trunc;
        self.reference = reference;
        self.cur_file_index = occ.file_index;
    }

    // ---------------- output ----------------

    fn output_one_roff_line(&self, out: &mut Vec<u8>) {
        let buf = &self.texts[self.cur_file_index];
        out.extend_from_slice(b".");
        out.extend_from_slice(&self.macro_name);
        out.extend_from_slice(b" \"");
        self.print_field(self.tail, buf, out);
        if self.tail_trunc {
            out.extend_from_slice(&self.truncation_string);
        }
        out.extend_from_slice(b"\" \"");
        if self.before_trunc {
            out.extend_from_slice(&self.truncation_string);
        }
        self.print_field(self.before, buf, out);
        out.push(b'"');
        out.extend_from_slice(b" \"");
        self.print_field(self.keyafter, buf, out);
        if self.keyafter_trunc {
            out.extend_from_slice(&self.truncation_string);
        }
        out.push(b'"');
        out.extend_from_slice(b" \"");
        if self.head_trunc {
            out.extend_from_slice(&self.truncation_string);
        }
        self.print_field(self.head, buf, out);
        out.push(b'"');
        if self.auto_reference || self.input_reference {
            out.extend_from_slice(b" \"");
            self.print_field(self.reference, &self.reference_data, out);
            out.push(b'"');
        }
        out.push(b'\n');
    }

    fn output_one_tex_line(&self, out: &mut Vec<u8>) {
        let buf = &self.texts[self.cur_file_index];
        out.push(b'\\');
        out.extend_from_slice(&self.macro_name);
        out.push(b' ');
        out.push(b'{');
        self.print_field(self.tail, buf, out);
        out.extend_from_slice(b"}{");
        self.print_field(self.before, buf, out);
        out.extend_from_slice(b"}{");
        // key field: first "something" of keyafter
        let mut kcursor = self.keyafter.start;
        skip_something(self, buf, &mut kcursor, self.keyafter.end);
        let key = Block {
            start: self.keyafter.start,
            end: kcursor,
        };
        let after = Block {
            start: kcursor,
            end: self.keyafter.end,
        };
        self.print_field(key, buf, out);
        out.extend_from_slice(b"}{");
        self.print_field(after, buf, out);
        out.extend_from_slice(b"}{");
        self.print_field(self.head, buf, out);
        out.push(b'}');
        if self.auto_reference || self.input_reference {
            out.push(b'{');
            self.print_field(self.reference, &self.reference_data, out);
            out.push(b'}');
        }
        out.push(b'\n');
    }

    fn output_one_dumb_line(&self, out: &mut Vec<u8>) {
        let buf = &self.texts[self.cur_file_index];
        if !self.right_reference {
            if self.auto_reference {
                self.print_field(self.reference, &self.reference_data, out);
                out.push(b':');
                let used = self.reference.end - self.reference.start;
                self.print_spaces(
                    self.reference_max_width as i64 + self.gap_size - used as i64 - 1,
                    out,
                );
            } else {
                self.print_field(self.reference, &self.reference_data, out);
                self.print_spaces(
                    self.reference_max_width as i64 + self.gap_size
                        - (self.reference.end as i64 - self.reference.start as i64),
                    out,
                );
            }
        }

        if self.tail.start < self.tail.end {
            self.print_field(self.tail, buf, out);
            if self.tail_trunc {
                out.extend_from_slice(&self.truncation_string);
            }
            let tsl = if self.tail_trunc {
                self.truncation_string_length as i64
            } else {
                0
            };
            let bsl = if self.before_trunc {
                self.truncation_string_length as i64
            } else {
                0
            };
            self.print_spaces(
                self.half_line_width
                    - self.gap_size
                    - (self.before.end as i64 - self.before.start as i64)
                    - bsl
                    - (self.tail.end as i64 - self.tail.start as i64)
                    - tsl,
                out,
            );
        } else {
            let bsl = if self.before_trunc {
                self.truncation_string_length as i64
            } else {
                0
            };
            self.print_spaces(
                self.half_line_width
                    - self.gap_size
                    - (self.before.end as i64 - self.before.start as i64)
                    - bsl,
                out,
            );
        }

        if self.before_trunc {
            out.extend_from_slice(&self.truncation_string);
        }
        self.print_field(self.before, buf, out);
        self.print_spaces(self.gap_size, out);
        self.print_field(self.keyafter, buf, out);
        if self.keyafter_trunc {
            out.extend_from_slice(&self.truncation_string);
        }

        if self.head.start < self.head.end {
            let ksl = if self.keyafter_trunc {
                self.truncation_string_length as i64
            } else {
                0
            };
            let hsl = if self.head_trunc {
                self.truncation_string_length as i64
            } else {
                0
            };
            self.print_spaces(
                self.half_line_width
                    - (self.keyafter.end as i64 - self.keyafter.start as i64)
                    - ksl
                    - (self.head.end as i64 - self.head.start as i64)
                    - hsl,
                out,
            );
            if self.head_trunc {
                out.extend_from_slice(&self.truncation_string);
            }
            self.print_field(self.head, buf, out);
        } else if (self.auto_reference || self.input_reference) && self.right_reference {
            let ksl = if self.keyafter_trunc {
                self.truncation_string_length as i64
            } else {
                0
            };
            self.print_spaces(
                self.half_line_width
                    - (self.keyafter.end as i64 - self.keyafter.start as i64)
                    - ksl,
                out,
            );
        }

        if (self.auto_reference || self.input_reference) && self.right_reference {
            self.print_spaces(self.gap_size, out);
            self.print_field(self.reference, &self.reference_data, out);
        }
        out.push(b'\n');
    }

    /// sort_found_occurs + fix_output_parameters + generate_all_output.
    /// Writes all output lines to `w`.
    pub fn generate_all_output(&mut self, w: &mut dyn Write) -> io::Result<()> {
        // sort_found_occurs: compare_occurs = compare_words then
        // key.start pointer order.
        let texts_ptr = &self.texts;
        let ic = self.ignore_case;
        self.occurs.sort_by(|a, b| {
            let ka = &texts_ptr[a.file_index][a.key_start..a.key_start + a.key_size];
            let kb = &texts_ptr[b.file_index][b.key_start..b.key_start + b.key_size];
            let v = compare_words(ka, kb, ic);
            if v != 0 {
                return v.cmp(&0);
            }
            // pointer comparison → file order then offset
            (a.file_index, a.key_start).cmp(&(b.file_index, b.key_start))
        });

        self.fix_output_parameters();

        let mut line = Vec::new();
        for i in 0..self.occurs.len() {
            self.define_all_fields(i);
            line.clear();
            match self.output_format {
                Format::Dumb => self.output_one_dumb_line(&mut line),
                Format::Roff => self.output_one_roff_line(&mut line),
                Format::Tex => self.output_one_tex_line(&mut line),
                Format::Unknown => {}
            }
            w.write_all(&line)?;
        }
        w.flush()
    }
}

// ------------------------------------------------------------------
// driver
// ------------------------------------------------------------------

impl Ptx {
    /// Full pipeline after option parsing: regex init, parameter
    /// files, input scan, output.
    pub fn run(&mut self, w: &mut dyn Write) -> Result<(), PtxError> {
        initialize_regex(self)?;

        if let Some(bf) = self.break_file.clone() {
            let data = swallow_file(Some(&bf), &mut None).map_err(|e| PtxError {
                msg: e.msg,
                errno: e.errno,
            })?;
            digest_break_file(&data, &mut self.word_fastmap, self.gnu_extensions);
        }

        if let Some(f) = self.ignore_file.clone() {
            let data = swallow_file(Some(&f), &mut None)?;
            let t = digest_word_file(&data, self.ignore_case);
            if t.words.is_empty() {
                self.ignore_file = None;
            } else {
                self.ignore_table = Some(t);
            }
        }
        if let Some(f) = self.only_file.clone() {
            let data = swallow_file(Some(&f), &mut None)?;
            let t = digest_word_file(&data, self.ignore_case);
            if t.words.is_empty() {
                self.only_file = None;
            } else {
                self.only_table = Some(t);
            }
        }

        self.occurs.clear();
        self.total_line_count = 0;
        self.maximum_word_length = 0;
        self.reference_max_width = 0;
        self.file_line_count.clear();

        // Read stdin once if needed (multiple "-" inputs share it).
        let mut stdin_data: Option<Vec<u8>> = None;
        let needs_stdin = self.input_names.iter().any(|n| {
            n.as_ref()
                .map(|b| b.is_empty() || b == b"-")
                .unwrap_or(true)
        });
        if needs_stdin {
            let mut buf = Vec::new();
            io::stdin()
                .lock()
                .read_to_end(&mut buf)
                .map_err(|e| PtxError::with_errno(quotef(b"-"), &e))?;
            stdin_data = Some(buf);
        }

        for fi in 0..self.input_names.len() {
            self.find_occurs_in_text(fi, &mut stdin_data)?;
            self.total_line_count += 1;
            self.file_line_count.push(self.total_line_count);
        }

        if self.output_format == Format::Unknown {
            self.output_format = if self.gnu_extensions {
                Format::Dumb
            } else {
                Format::Roff
            };
        }

        self.generate_all_output(w)
            .map_err(|e| PtxError::with_errno(b"write error".to_vec(), &e))
    }
}

/// unescape_string: in-place C-style unescaping for -F/-S/-W args.
pub fn unescape_string(s: &mut Vec<u8>) {
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'\\' {
            i += 1;
            if i >= s.len() {
                break; // lone trailing backslash ignored
            }
            match s[i] {
                b'x' => {
                    i += 1;
                    let mut value = 0u32;
                    let mut len = 0;
                    while len < 3 && i < s.len() && is_xdigit(s[i]) {
                        value = value * 16 + hexval(s[i]);
                        i += 1;
                        len += 1;
                    }
                    if len == 0 {
                        out.push(b'\\');
                        out.push(b'x');
                    } else {
                        out.push(value as u8);
                    }
                }
                b'0' => {
                    i += 1;
                    let mut value = 0u32;
                    let mut len = 0;
                    while len < 3 && i < s.len() && is_odigit(s[i]) {
                        value = value * 8 + (s[i] - b'0') as u32;
                        i += 1;
                        len += 1;
                    }
                    out.push(value as u8);
                }
                b'a' => {
                    out.push(0x07);
                    i += 1;
                }
                b'b' => {
                    out.push(0x08);
                    i += 1;
                }
                b'c' => {
                    // cancel the rest
                    i = s.len();
                }
                b'f' => {
                    out.push(0x0c);
                    i += 1;
                }
                b'n' => {
                    out.push(b'\n');
                    i += 1;
                }
                b'r' => {
                    out.push(b'\r');
                    i += 1;
                }
                b't' => {
                    out.push(b'\t');
                    i += 1;
                }
                b'v' => {
                    out.push(0x0b);
                    i += 1;
                }
                _ => {
                    out.push(b'\\');
                    out.push(s[i]);
                    i += 1;
                }
            }
        } else {
            out.push(s[i]);
            i += 1;
        }
    }
    *s = out;
}

fn hexval(b: u8) -> u32 {
    match b {
        b'0'..=b'9' => (b - b'0') as u32,
        b'a'..=b'f' => (b - b'a' + 10) as u32,
        b'A'..=b'F' => (b - b'A' + 10) as u32,
        _ => 0,
    }
}

// ------------------------------------------------------------------
// xstrtoimax (base 0, no suffixes) for -g/-w
// ------------------------------------------------------------------

/// Parse like xstrtoimax(s, NULL, 0, &v, "") — base auto-detect,
/// leading whitespace and sign allowed, no suffix chars.
/// Returns Some(value) on LONGINT_OK else None.
pub fn xstrtoimax_base0(s: &[u8]) -> Option<i64> {
    let mut i = 0;
    while i < s.len()
        && (s[i] == b' '
            || s[i] == 0x09
            || s[i] == 0x0a
            || s[i] == 0x0b
            || s[i] == 0x0c
            || s[i] == 0x0d)
    {
        i += 1;
    }
    let mut neg = false;
    if i < s.len() && (s[i] == b'+' || s[i] == b'-') {
        neg = s[i] == b'-';
        i += 1;
    }
    if i >= s.len() {
        return None;
    }
    // base detection
    let (base, digits_start) = if s[i] == b'0' {
        if i + 1 < s.len() && (s[i + 1] == b'x' || s[i + 1] == b'X') {
            // need at least one hex digit after 0x
            if i + 2 < s.len() && s[i + 2].is_ascii_hexdigit() {
                (16u32, i + 2)
            } else {
                (8, i + 1) // "0x" alone → parses "0" then junk "x" → invalid
            }
        } else {
            (8, i)
        }
    } else {
        (10, i)
    };
    let mut val: i128 = 0;
    let mut any = false;
    let mut j = digits_start;
    while j < s.len() {
        let d = match (s[j] as char).to_digit(base) {
            Some(d) => d as i128,
            None => break,
        };
        val = val * base as i128 + d;
        if val > i64::MAX as i128 + 1 {
            return None; // overflow
        }
        any = true;
        j += 1;
    }
    if !any {
        return None;
    }
    // trailing must be only whitespace (strtoimax endptr at whitespace ok?
    // xstrtoimax with suffixes="" requires *end=='\0' after skipping? —
    // gnulib xstrtol: after strtoimax, skips suffixes; trailing junk →
    // LONGINT_INVALID_SUFFIX_CHAR.  Trailing whitespace is NOT skipped
    // → "5 " is invalid (confirmed by shuf -n '5 ' behavior... actually
    // shuf used xstrtoumax too).  Require j == s.len().
    if j != s.len() {
        return None;
    }
    let v = if neg { -val } else { val };
    if v < i64::MIN as i128 || v > i64::MAX as i128 {
        return None;
    }
    Some(v as i64)
}

/// Whether LC_MESSAGES resolves to an English locale. GNU suppresses
/// the --help "Report any translation bugs" line for en_* locales only.
/// Uses `locale` so invalid locale names fall back to "C" exactly like
/// setlocale(LC_ALL, "").
pub fn lc_messages_is_en() -> bool {
    use std::sync::OnceLock;
    static EN: OnceLock<bool> = OnceLock::new();
    *EN.get_or_init(|| {
        let Ok(out) = std::process::Command::new("locale")
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
        else {
            return false;
        };
        if !out.status.success() {
            return false;
        }
        let s = String::from_utf8_lossy(&out.stdout);
        s.lines().any(|l| {
            l.strip_prefix("LC_MESSAGES=")
                .map(|v| v.trim().trim_matches('"').starts_with("en_"))
                .unwrap_or(false)
        })
    })
}
