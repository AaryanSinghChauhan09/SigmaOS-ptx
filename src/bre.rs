//! BRE regex engine matching glibc `re_*` semantics with
//! `re_syntax_options == 0` (the default used by ptx):
//!
//! - `\(...\)` groups, `\|` alternation, `\1`-`\9` backrefs
//! - `*`, `+`, `?` postfix repetition (literal when no repeatable atom
//!   precedes them)
//! - `^`/`$` anchors only at expression edges
//! - `.` matches any byte except `\n` (including NUL)
//! - bracket expressions without POSIX character classes
//!   (`[:alpha:]` is *not* special); backslash is literal inside `[]`
//! - GNU operators `\<` `\>` `\b` `\B` `\w` `\W` `\s` `\S` `` \` `` `\'`
//! - `\{n,m\}` intervals are NOT recognised
//! - leftmost-longest match semantics, like glibc `re_search`
//!
//! Case folding uses a caller-supplied 256-entry translate table applied
//! to both pattern atoms and subject bytes (ptx's `folded_chars`).

#![forbid(unsafe_code)]

use std::collections::HashMap;

/// Zero-width assertions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Assert {
    /// `^` — start of range or after `\n`.
    Bol,
    /// `$` — end of range or before `\n`.
    Eol,
    /// `` \` `` — start of the searched range only.
    BufStart,
    /// `\'` — end of the searched range only.
    BufEnd,
    /// `\<` — beginning of word.
    WordStart,
    /// `\>` — end of word.
    WordEnd,
    /// `\b` — word boundary.
    WordBoundary,
    /// `\B` — not a word boundary.
    NotWordBoundary,
}

/// One item inside a bracket expression.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClassItem {
    /// Single byte (already case-folded when folding is active).
    Ch(u8),
    /// Inclusive byte range (already folded endpoints).
    Range(u8, u8),
}

/// AST node.
#[derive(Clone, Debug)]
pub enum Node {
    /// Empty branch.
    Empty,
    /// Literal byte.
    Ch(u8),
    /// `.` — any byte except `\n`.
    Any,
    /// Bracket expression.
    Class {
        /// Negated when true.
        neg: bool,
        /// Items.
        items: Vec<ClassItem>,
    },
    /// `\w`/`\W`/`\s`/`\S` shorthand.
    Shorthand {
        /// 'w', 'W', 's' or 'S'.
        kind: u8,
    },
    /// Sequence.
    Seq(Vec<Node>),
    /// Alternation (`\|`).
    Alt(Vec<Node>),
    /// Postfix repetition.
    Rep {
        /// Repeated node.
        node: Box<Node>,
        /// Minimum repetitions.
        min: u32,
        /// Maximum repetitions (`None` = unbounded).
        max: Option<u32>,
    },
    /// Numbered group `\(...\)`.
    Group {
        /// 1-based group index.
        index: usize,
        /// Body.
        node: Box<Node>,
    },
    /// Back reference `\1`..`\9`.
    Backref(usize),
    /// Zero-width assertion.
    Assert(Assert),
}

/// Compiled pattern.
pub struct Regex {
    ast: Node,
    has_backref: bool,
    translate: Option<[u8; 256]>,
    nfa: Option<Nfa>,
}

struct Nfa {
    insts: Vec<IInst>,
    classes: Vec<(bool, Vec<ClassItem>)>,
    start: usize,
    match_idx: usize,
}

/// glibc-style compile error text.
#[derive(Debug)]
pub struct CompileError(pub String);

impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for CompileError {}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_space_byte(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

fn contains_backref(n: &Node) -> bool {
    match n {
        Node::Backref(_) => true,
        Node::Seq(v) | Node::Alt(v) => v.iter().any(contains_backref),
        Node::Rep { node, .. } | Node::Group { node, .. } => contains_backref(node),
        _ => false,
    }
}

/// Parse and compile a BRE pattern.
/// `translate` folds literal/class bytes at parse time and subject bytes
/// at match time.
pub fn compile(pattern: &[u8], translate: Option<[u8; 256]>) -> Result<Regex, CompileError> {
    let mut p = Parser {
        pat: pattern,
        pos: 0,
        translate,
        groups: 0,
    };
    let ast = p.parse_alt(false)?;
    if p.pos != pattern.len() {
        return Err(CompileError("Unmatched ) or \\)".into()));
    }
    // Validate backref indices against group count.
    fn check_backrefs(n: &Node, groups: usize) -> Result<(), CompileError> {
        match n {
            Node::Backref(i) => {
                if *i == 0 || *i > groups {
                    return Err(CompileError("Invalid back reference".into()));
                }
                Ok(())
            }
            Node::Seq(v) | Node::Alt(v) => {
                for x in v {
                    check_backrefs(x, groups)?;
                }
                Ok(())
            }
            Node::Rep { node, .. } | Node::Group { node, .. } => check_backrefs(node, groups),
            _ => Ok(()),
        }
    }
    check_backrefs(&ast, p.groups)?;
    let has_backref = contains_backref(&ast);
    let nfa = if has_backref {
        None
    } else {
        Some(build_nfa(&ast))
    };
    Ok(Regex {
        ast,
        has_backref,
        translate,
        nfa,
    })
}

struct Parser<'a> {
    pat: &'a [u8],
    pos: usize,
    translate: Option<[u8; 256]>,
    groups: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<u8> {
        self.pat.get(self.pos).copied()
    }
    fn peek2(&self) -> Option<u8> {
        self.pat.get(self.pos + 1).copied()
    }
    fn bump(&mut self) -> Option<u8> {
        let c = self.peek();
        if c.is_some() {
            self.pos += 1;
        }
        c
    }
    fn lit(&self, b: u8) -> u8 {
        match self.translate {
            Some(t) => t[b as usize],
            None => b,
        }
    }

    fn parse_alt(&mut self, in_group: bool) -> Result<Node, CompileError> {
        let mut branches = vec![self.parse_seq(in_group)?];
        loop {
            if self.peek() == Some(b'\\') && self.peek2() == Some(b'|') {
                self.pos += 2;
                branches.push(self.parse_seq(in_group)?);
            } else {
                break;
            }
        }
        if branches.len() == 1 {
            Ok(branches.pop().unwrap())
        } else {
            Ok(Node::Alt(branches))
        }
    }

    fn parse_seq(&mut self, in_group: bool) -> Result<Node, CompileError> {
        let mut items: Vec<Node> = Vec::new();
        let mut can_repeat = false;
        let mut at_start = true;
        while let Some(c) = self.peek() {
            if c == b'\\' {
                let Some(n) = self.peek2() else {
                    return Err(CompileError("Trailing backslash".into()));
                };
                match n {
                    b'(' => {
                        self.pos += 2;
                        self.groups += 1;
                        let index = self.groups;
                        let body = self.parse_alt(true)?;
                        if self.peek() == Some(b'\\') && self.peek2() == Some(b')') {
                            self.pos += 2;
                        } else {
                            return Err(CompileError("Unmatched ( or \\(".into()));
                        }
                        items.push(Node::Group {
                            index,
                            node: Box::new(body),
                        });
                        can_repeat = true;
                        at_start = false;
                    }
                    b')' => {
                        if in_group {
                            break;
                        }
                        return Err(CompileError("Unmatched ) or \\)".into()));
                    }
                    b'|' => {
                        // \| is alternation: stop this sequence so
                        // parse_alt can start the next branch.
                        break;
                    }
                    b'1'..=b'9' => {
                        self.pos += 2;
                        items.push(Node::Backref((n - b'0') as usize));
                        can_repeat = true;
                        at_start = false;
                    }
                    b'w' | b'W' | b's' | b'S' => {
                        self.pos += 2;
                        items.push(Node::Shorthand { kind: n });
                        can_repeat = true;
                        at_start = false;
                    }
                    b'`' => {
                        self.pos += 2;
                        items.push(Node::Assert(Assert::BufStart));
                        can_repeat = false;
                        at_start = false;
                    }
                    b'\'' => {
                        self.pos += 2;
                        items.push(Node::Assert(Assert::BufEnd));
                        can_repeat = false;
                        at_start = false;
                    }
                    b'b' => {
                        self.pos += 2;
                        items.push(Node::Assert(Assert::WordBoundary));
                        can_repeat = false;
                        at_start = false;
                    }
                    b'B' => {
                        self.pos += 2;
                        items.push(Node::Assert(Assert::NotWordBoundary));
                        can_repeat = false;
                        at_start = false;
                    }
                    b'<' => {
                        self.pos += 2;
                        items.push(Node::Assert(Assert::WordStart));
                        can_repeat = false;
                        at_start = false;
                    }
                    b'>' => {
                        self.pos += 2;
                        items.push(Node::Assert(Assert::WordEnd));
                        can_repeat = false;
                        at_start = false;
                    }
                    _ => {
                        self.pos += 2;
                        items.push(Node::Ch(self.lit(n)));
                        can_repeat = true;
                        at_start = false;
                    }
                }
                continue;
            }

            match c {
                b'*' | b'+' | b'?' => {
                    if !can_repeat {
                        self.pos += 1;
                        items.push(Node::Ch(self.lit(c)));
                        can_repeat = true;
                        at_start = false;
                        continue;
                    }
                    self.pos += 1;
                    let (min, max) = match c {
                        b'*' => (0, None),
                        b'+' => (1, None),
                        _ => (0, Some(1)),
                    };
                    let last = items.pop().unwrap();
                    items.push(Node::Rep {
                        node: Box::new(last),
                        min,
                        max,
                    });
                    can_repeat = true;
                    at_start = false;
                }
                b'^' => {
                    if at_start {
                        self.pos += 1;
                        items.push(Node::Assert(Assert::Bol));
                        can_repeat = false;
                        at_start = false;
                    } else {
                        self.pos += 1;
                        items.push(Node::Ch(self.lit(c)));
                        can_repeat = true;
                        at_start = false;
                    }
                }
                b'$' => {
                    let rest = &self.pat[self.pos + 1..];
                    let is_anchor = rest.is_empty()
                        || (rest.len() >= 2
                            && rest[0] == b'\\'
                            && (rest[1] == b')' || rest[1] == b'|'));
                    if is_anchor {
                        self.pos += 1;
                        items.push(Node::Assert(Assert::Eol));
                        can_repeat = false;
                    } else {
                        self.pos += 1;
                        items.push(Node::Ch(self.lit(c)));
                        can_repeat = true;
                    }
                    at_start = false;
                }
                b'.' => {
                    self.pos += 1;
                    items.push(Node::Any);
                    can_repeat = true;
                    at_start = false;
                }
                b'[' => {
                    let (neg, cls_items) = self.parse_class()?;
                    items.push(Node::Class {
                        neg,
                        items: cls_items,
                    });
                    can_repeat = true;
                    at_start = false;
                }
                _ => {
                    self.pos += 1;
                    items.push(Node::Ch(self.lit(c)));
                    can_repeat = true;
                    at_start = false;
                }
            }
        }
        Ok(match items.len() {
            0 => Node::Empty,
            1 => items.pop().unwrap(),
            _ => Node::Seq(items),
        })
    }

    /// Parse `[...]` starting at self.pos == '['.  Backslash is literal
    /// inside brackets; `[:class:]` is not special.
    fn parse_class(&mut self) -> Result<(bool, Vec<ClassItem>), CompileError> {
        self.pos += 1;
        let mut neg = false;
        if self.peek() == Some(b'^') {
            neg = true;
            self.pos += 1;
        }
        let mut items: Vec<ClassItem> = Vec::new();
        let mut first = true;
        let mut prev_was_range = false;
        loop {
            let Some(c) = self.peek() else {
                // glibc: EOF before the first class char → generic
                // "Invalid regular expression"; later → "Unmatched [...]".
                return Err(if first {
                    CompileError("Invalid regular expression".into())
                } else {
                    CompileError("Unmatched [, [^, [:, [., or [=".into())
                });
            };
            if c == b']' && !first {
                self.pos += 1;
                break;
            }
            first = false;
            let lo = self.bump().unwrap();
            // Range?  '-' followed by a non-']' char.
            if self.peek() == Some(b'-')
                && self.pat.get(self.pos + 1).is_some()
                && self.pat[self.pos + 1] != b']'
            {
                if prev_was_range {
                    return Err(CompileError("Invalid range end".into()));
                }
                self.pos += 1; // consume '-'
                let hi = self.bump().unwrap();
                items.push(ClassItem::Range(self.lit(lo), self.lit(hi)));
                prev_was_range = true;
            } else {
                items.push(ClassItem::Ch(self.lit(lo)));
                prev_was_range = false;
            }
        }
        Ok((neg, items))
    }
}

impl Regex {
    /// `re_search`: leftmost-longest match in `text[lo..hi]`.
    /// Returns absolute (start, end), or None.
    pub fn search(&self, text: &[u8], lo: usize, hi: usize) -> Option<(usize, usize)> {
        debug_assert!(lo <= hi && hi <= text.len());
        if self.has_backref {
            self.search_backtrack(text, lo, hi)
        } else {
            self.search_nfa(text, lo, hi)
        }
    }

    /// `re_match`: anchored at `lo`; returns match length or None.
    pub fn anchored_len(&self, text: &[u8], lo: usize, hi: usize) -> Option<usize> {
        if self.has_backref {
            self.anchored_backtrack(text, lo, hi)
        } else {
            self.anchored_nfa(text, lo, hi)
        }
    }

    fn fold_byte(&self, b: u8) -> u8 {
        match self.translate {
            Some(t) => t[b as usize],
            None => b,
        }
    }

    // ---------------- NFA (tagged, leftmost-longest) ----------------

    fn search_nfa(&self, text: &[u8], lo: usize, hi: usize) -> Option<(usize, usize)> {
        let nfa = self.nfa.as_ref().unwrap();
        let n = nfa.insts.len();
        const NONE: usize = usize::MAX;
        // tag[i] = minimum start position among live paths reaching
        // inst i at the current position.
        let mut tag = vec![NONE; n];
        // pending seeds for next position: (inst, tag)
        let mut pending: Vec<(usize, usize)> = Vec::new();
        // best end per start position
        let mut best_end: HashMap<usize, usize> = HashMap::new();
        let mut stack: Vec<(usize, usize)> = Vec::new();
        let mut pos = lo;

        // Seed the first position.
        pending.push((nfa.start, lo));

        loop {
            // Epsilon-close pending into consume/match frontier.
            tag.fill(NONE);
            while let Some((i, t)) = pending.pop() {
                stack.push((i, t));
            }
            while let Some((i, t)) = stack.pop() {
                if t >= tag[i] {
                    continue;
                }
                tag[i] = t;
                match nfa.insts[i] {
                    IInst::Jmp(t2) => stack.push((t2, t)),
                    IInst::Split(a, b) => {
                        stack.push((a, t));
                        stack.push((b, t));
                    }
                    IInst::Assert(a) if assert_holds(a, text, lo, hi, pos) => {
                        stack.push((i + 1, t));
                    }
                    _ => {} // consume insts and Match stay in tag[]
                }
            }
            // Wait: tag[i]=t marks ALL reached insts including epsilon
            // ones; consume successors read tag of consume insts only.
            // Record accepts.
            let mt = tag[nfa.match_idx];
            if mt != NONE {
                let e = best_end.entry(mt).or_insert(pos);
                if pos > *e {
                    *e = pos;
                }
            }
            if pos >= hi {
                break;
            }
            // Consume step.
            pending.clear();
            let b = text[pos];
            let fb = self.fold_byte(b);
            for i in 0..n {
                let t = tag[i];
                if t == NONE {
                    continue;
                }
                let hit = match nfa.insts[i] {
                    IInst::Ch(c) => c == fb,
                    IInst::ClassRef(ci) => {
                        let (neg, items) = &nfa.classes[ci as usize];
                        let m = class_match(items, fb);
                        m != *neg
                    }
                    IInst::Short(k) => shorthand_match(k, fb),
                    IInst::Any => b != b'\n',
                    _ => false,
                };
                if hit {
                    pending.push((i + 1, t));
                }
            }
            pos += 1;
            // Fresh seed: a match may start at this position.
            pending.push((nfa.start, pos));
        }

        // Smallest start, then longest end.
        let mut best: Option<(usize, usize)> = None;
        for (s, e) in best_end {
            match best {
                None => best = Some((s, e)),
                Some((bs, be)) => {
                    if s < bs || (s == bs && e > be) {
                        best = Some((s, e));
                    }
                }
            }
        }
        best
    }

    fn anchored_nfa(&self, text: &[u8], lo: usize, hi: usize) -> Option<usize> {
        let nfa = self.nfa.as_ref().unwrap();
        let n = nfa.insts.len();
        const NONE: usize = usize::MAX;
        let mut tag = vec![NONE; n];
        let mut pending = vec![(nfa.start, 0usize)];
        let mut stack: Vec<(usize, usize)> = Vec::new();
        let mut best_end: Option<usize> = None;
        let mut pos = lo;
        loop {
            tag.fill(NONE);
            while let Some((i, t)) = pending.pop() {
                stack.push((i, t));
            }
            while let Some((i, t)) = stack.pop() {
                if t >= tag[i] {
                    continue;
                }
                tag[i] = t;
                match nfa.insts[i] {
                    IInst::Jmp(t2) => stack.push((t2, t)),
                    IInst::Split(a, b) => {
                        stack.push((a, t));
                        stack.push((b, t));
                    }
                    IInst::Assert(a) if assert_holds(a, text, lo, hi, pos) => {
                        stack.push((i + 1, t));
                    }
                    _ => {}
                }
            }
            if tag[nfa.match_idx] != NONE {
                best_end = Some(pos);
            }
            if pos >= hi {
                break;
            }
            pending.clear();
            let b = text[pos];
            let fb = self.fold_byte(b);
            for i in 0..n {
                if tag[i] == NONE {
                    continue;
                }
                let hit = match nfa.insts[i] {
                    IInst::Ch(c) => c == fb,
                    IInst::ClassRef(ci) => {
                        let (neg, items) = &nfa.classes[ci as usize];
                        class_match(items, fb) != *neg
                    }
                    IInst::Short(k) => shorthand_match(k, fb),
                    IInst::Any => b != b'\n',
                    _ => false,
                };
                if hit {
                    pending.push((i + 1, 0));
                }
            }
            pos += 1;
        }
        best_end.map(|e| e - lo)
    }

    // ---------------- backtracking (backrefs) ----------------

    fn search_backtrack(&self, text: &[u8], lo: usize, hi: usize) -> Option<(usize, usize)> {
        for s in lo..=hi {
            let ends = self.bt_node(&self.ast, text, lo, hi, s);
            if let Some((e, _)) = ends.iter().max_by_key(|(e, _)| *e) {
                return Some((s, *e));
            }
        }
        None
    }

    fn anchored_backtrack(&self, text: &[u8], lo: usize, hi: usize) -> Option<usize> {
        let ends = self.bt_node(&self.ast, text, lo, hi, lo);
        ends.iter().max_by_key(|(e, _)| *e).map(|(e, _)| e - lo)
    }

    fn bt_node(&self, node: &Node, text: &[u8], lo: usize, hi: usize, pos: usize) -> BtOut {
        let caps = vec![CAP_NONE; 2 * 16];
        let mut out = Vec::new();
        self.bt_rec(node, text, lo, hi, pos, caps, &mut out);
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn bt_rec(
        &self,
        node: &Node,
        text: &[u8],
        lo: usize,
        hi: usize,
        pos: usize,
        caps: Vec<i64>,
        out: &mut BtOut,
    ) {
        match node {
            Node::Empty => out.push((pos, caps)),
            Node::Ch(c) => {
                if pos < hi && self.fold_byte(text[pos]) == *c {
                    out.push((pos + 1, caps));
                }
            }
            Node::Any => {
                if pos < hi && text[pos] != b'\n' {
                    out.push((pos + 1, caps));
                }
            }
            Node::Class { neg, items } => {
                if pos < hi {
                    let m = class_match(items, self.fold_byte(text[pos]));
                    if m != *neg {
                        out.push((pos + 1, caps));
                    }
                }
            }
            Node::Shorthand { kind } => {
                if pos < hi && shorthand_match(*kind, self.fold_byte(text[pos])) {
                    out.push((pos + 1, caps));
                }
            }
            Node::Assert(a) => {
                if assert_holds(*a, text, lo, hi, pos) {
                    out.push((pos, caps));
                }
            }
            Node::Seq(nodes) => {
                let mut positions: Vec<(usize, Vec<i64>)> = vec![(pos, caps)];
                for n in nodes {
                    let mut next: BtOut = Vec::new();
                    for (p, c) in positions {
                        self.bt_rec(n, text, lo, hi, p, c, &mut next);
                    }
                    next.sort_by_key(|(e, _)| *e);
                    next.dedup_by_key(|(e, _)| *e);
                    positions = next;
                    if positions.is_empty() {
                        break;
                    }
                }
                out.extend(positions);
            }
            Node::Alt(branches) => {
                for b in branches {
                    self.bt_rec(b, text, lo, hi, pos, caps.clone(), out);
                }
            }
            Node::Rep { node, min, max } => {
                self.bt_rep(node, *min, *max, text, lo, hi, pos, caps, 0, out);
            }
            Node::Group { index, node } => {
                let mut ends = Vec::new();
                self.bt_rec(node, text, lo, hi, pos, caps, &mut ends);
                for (e, mut c) in ends {
                    if *index * 2 < c.len() {
                        c[*index * 2] = pos as i64;
                    }
                    if *index * 2 + 1 < c.len() {
                        c[*index * 2 + 1] = e as i64;
                    }
                    out.push((e, c));
                }
            }
            Node::Backref(idx) => {
                let (s, e) = if *idx * 2 + 1 < caps.len() {
                    (caps[*idx * 2], caps[*idx * 2 + 1])
                } else {
                    (CAP_NONE, CAP_NONE)
                };
                if s >= 0 && e >= s {
                    let len = (e - s) as usize;
                    if pos + len <= hi && text[pos..pos + len] == text[s as usize..e as usize] {
                        out.push((pos + len, caps));
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn bt_rep(
        &self,
        node: &Node,
        min: u32,
        max: Option<u32>,
        text: &[u8],
        lo: usize,
        hi: usize,
        pos: usize,
        caps: Vec<i64>,
        count: u32,
        out: &mut BtOut,
    ) {
        if count >= min {
            out.push((pos, caps.clone()));
        }
        if max.map(|m| count >= m).unwrap_or(false) {
            return;
        }
        let mut ends = Vec::new();
        self.bt_rec(node, text, lo, hi, pos, caps, &mut ends);
        ends.sort_by_key(|(e, _)| *e);
        ends.dedup_by_key(|(e, _)| *e);
        for (e, c) in ends {
            if e == pos {
                continue; // empty iteration would loop forever
            }
            self.bt_rep(node, min, max, text, lo, hi, e, c, count + 1, out);
        }
    }
}

const CAP_NONE: i64 = -1;

/// (end position, capture slots) pairs — caps travel with each path so
/// backreferences see the right group spans.
type BtOut = Vec<(usize, Vec<i64>)>;

// ---------------- NFA compilation ----------------

#[derive(Clone, Copy, Debug)]
enum IInst {
    /// Consume byte equal to (folded) pattern byte.
    Ch(u8),
    /// Consume byte matching class table entry.
    ClassRef(u32),
    /// `\w`/`\W`/`\s`/`\S`.
    Short(u8),
    /// `.` — any except `\n`.
    Any,
    /// Accept.
    Match,
    /// Unconditional epsilon jump.
    Jmp(usize),
    /// Epsilon split.
    Split(usize, usize),
    /// Zero-width assertion (epsilon when predicate holds).
    Assert(Assert),
}

fn atom(code: &mut Vec<IInst>, inst: IInst) -> (usize, Vec<usize>) {
    let i = code.len();
    code.push(inst);
    (i, vec![i])
}

/// Compile node → (start, outs).  `outs` are inst indices whose
/// "next" must be patched: for consume/assert insts the out is the
/// inst itself meaning "falls through to next emitted inst" EXCEPT we
/// model fallthrough explicitly: every non-epsilon inst is followed by
/// nothing; sequencing relies on physical adjacency, so `outs` contains
/// Jmp inst indices only for constructs needing explicit jumps.
///
/// To keep it uniform we emit every atom as [inst] and treat "fall
/// through to next index" as the continuation; fragments that must
/// jump (alt branches, rep loops) emit explicit Jmp/Split insts and
/// report them in `outs`.
fn compile_node(
    node: &Node,
    code: &mut Vec<IInst>,
    classes: &mut Vec<(bool, Vec<ClassItem>)>,
) -> (usize, Vec<usize>) {
    match node {
        Node::Empty => {
            // epsilon jump patched by caller
            let i = code.len();
            code.push(IInst::Jmp(usize::MAX));
            (i, vec![i])
        }
        Node::Ch(c) => atom(code, IInst::Ch(*c)),
        Node::Any => atom(code, IInst::Any),
        Node::Class { neg, items } => {
            classes.push((*neg, items.clone()));
            atom(code, IInst::ClassRef((classes.len() - 1) as u32))
        }
        Node::Shorthand { kind } => atom(code, IInst::Short(*kind)),
        Node::Assert(a) => atom(code, IInst::Assert(*a)),
        Node::Seq(nodes) => {
            // Concatenate: each child's outs are patched to the next
            // child's start.  For atoms (Ch etc.) "out" is the inst
            // itself — meaning it falls through to the next emitted
            // inst, which IS the next child.  So only Jmp-type outs
            // need patching; atom outs are implicit.
            let mut start = usize::MAX;
            let mut pending_outs: Vec<usize> = Vec::new();
            for n in nodes {
                let (s, o) = compile_node(n, code, classes);
                if start == usize::MAX {
                    start = s;
                } else {
                    for &x in &pending_outs {
                        patch_out(code, x, s);
                    }
                }
                pending_outs = o;
            }
            if start == usize::MAX {
                let i = code.len();
                code.push(IInst::Jmp(usize::MAX));
                (i, vec![i])
            } else {
                (start, pending_outs)
            }
        }
        Node::Alt(branches) => {
            // split chain then bodies; each body falls through or has
            // explicit outs.  Layout:
            //   S1: Split(b1, S2)
            //   S2: Split(b2, S3)
            //   ...
            //   Sn-1: Split(b_{n-1}, b_n)
            //   b1 ... b2 ... bn
            // Each body must jump to continuation → append Jmp after
            // each body unless it's the last (which falls through).
            // Simpler uniform: after EVERY body emit Jmp->cont patch.
            let ns = branches.len();
            let split_positions: Vec<usize> = (0..ns.saturating_sub(1))
                .map(|_| {
                    let i = code.len();
                    code.push(IInst::Split(usize::MAX, usize::MAX));
                    i
                })
                .collect();
            let mut body_infos = Vec::new();
            for b in branches {
                let (s, o) = compile_node(b, code, classes);
                // append join jmp for this body
                let j = code.len();
                code.push(IInst::Jmp(usize::MAX));
                let mut outs = o;
                // outs that are Jmp-inst indices get retargeted to j;
                // atom outs (fallthrough) are fine — they fall into j.
                for &x in &outs {
                    if matches!(code[x], IInst::Jmp(_)) {
                        // will be patched to j below via patch_out?  No:
                        // these outs are the body's own dangling jumps —
                        // they should target j (the join).  Patch now.
                        patch_out(code, x, j);
                    }
                }
                // the join jmp itself is an out
                outs = vec![j];
                // but if body had fallthrough atom out, that atom now
                // falls into j automatically — good.
                body_infos.push((s, outs));
            }
            // patch splits
            for (i, sp) in split_positions.iter().enumerate() {
                let first = body_infos[i].0;
                let second = if i + 1 < split_positions.len() {
                    split_positions[i + 1]
                } else {
                    body_infos[i + 1].0
                };
                code[*sp] = IInst::Split(first, second);
            }
            let start = if split_positions.is_empty() {
                body_infos[0].0
            } else {
                split_positions[0]
            };
            let mut outs = Vec::new();
            for (_, o) in body_infos {
                outs.extend(o);
            }
            (start, outs)
        }
        Node::Rep { node, min, max } => compile_rep(node, *min, *max, code, classes),
        Node::Group { node, .. } => compile_node(node, code, classes),
        Node::Backref(_) => unreachable!("backrefs use the backtracker"),
    }
}

/// Patch an "out" location.  For Jmp insts set target; atom outs are
/// implicit fallthrough and need no patch (caller ensures physical
/// adjacency).
fn patch_out(code: &mut [IInst], at: usize, target: usize) {
    if let IInst::Jmp(_) = code[at] {
        code[at] = IInst::Jmp(target);
    }
    // Atom outs (Ch/Class/Short/Any/Assert) fall through to at+1 —
    // nothing to patch.
}

fn compile_rep(
    node: &Node,
    min: u32,
    max: Option<u32>,
    code: &mut Vec<IInst>,
    classes: &mut Vec<(bool, Vec<ClassItem>)>,
) -> (usize, Vec<usize>) {
    // min mandatory copies
    let mut start = usize::MAX;
    let mut outs: Vec<usize> = Vec::new();
    for _ in 0..min {
        let (s, o) = compile_node(node, code, classes);
        if start == usize::MAX {
            start = s;
        } else {
            for &x in &outs {
                patch_out(code, x, s);
            }
        }
        outs = o;
    }
    if start == usize::MAX {
        // min == 0
        start = code.len();
        // placeholder Jmp patched below if needed; for star the split
        // serves as start.
    }
    match max {
        Some(m) => {
            // (m - min) optional copies: split(body, skip)
            let mut exits: Vec<usize> = Vec::new();
            let mut cur = outs.clone();
            for _ in min..m {
                let sp = code.len();
                code.push(IInst::Split(usize::MAX, usize::MAX));
                // previous outs must jump to sp — but atom outs fall
                // through; since sp is next emitted, fallthrough works.
                for &x in &cur {
                    patch_out(code, x, sp);
                }
                let (bs, bo) = compile_node(node, code, classes);
                // skip target: jmp right after body
                let ej = code.len();
                code.push(IInst::Jmp(usize::MAX));
                code[sp] = IInst::Split(bs, ej);
                exits.push(ej);
                cur = bo;
            }
            let mut final_outs = cur;
            final_outs.extend(exits);
            (start, final_outs)
        }
        None => {
            // star loop
            let l = code.len();
            code.push(IInst::Split(usize::MAX, usize::MAX));
            if min == 0 {
                // start should be the split itself
                start = l;
            } else {
                for &x in &outs {
                    patch_out(code, x, l);
                }
            }
            let (bs, bo) = compile_node(node, code, classes);
            let back = code.len();
            code.push(IInst::Jmp(l));
            for &x in &bo {
                patch_out(code, x, back);
            }
            let exit = code.len();
            code.push(IInst::Jmp(usize::MAX));
            code[l] = IInst::Split(bs, exit);
            (start, vec![exit])
        }
    }
}

fn build_nfa(ast: &Node) -> Nfa {
    let mut code = Vec::new();
    let mut classes = Vec::new();
    let (start, outs) = compile_node(ast, &mut code, &mut classes);
    let match_idx = code.len();
    code.push(IInst::Match);
    for o in outs {
        patch_out(&mut code, o, match_idx);
    }
    // If start is usize::MAX can't happen (Empty emits a Jmp).
    Nfa {
        insts: code,
        classes,
        start,
        match_idx,
    }
}

// ---------------- helpers ----------------

fn class_match(items: &[ClassItem], b: u8) -> bool {
    for it in items {
        match *it {
            ClassItem::Ch(c) => {
                if c == b {
                    return true;
                }
            }
            ClassItem::Range(lo, hi) => {
                if lo <= b && b <= hi {
                    return true;
                }
            }
        }
    }
    false
}

fn shorthand_match(kind: u8, b: u8) -> bool {
    match kind {
        b'w' => is_word_byte(b),
        b'W' => !is_word_byte(b),
        b's' => is_space_byte(b),
        b'S' => !is_space_byte(b),
        _ => false,
    }
}

fn word_at(text: &[u8], pos: usize, lo: usize, hi: usize) -> bool {
    pos >= lo && pos < hi && is_word_byte(text[pos])
}

fn assert_holds(a: Assert, text: &[u8], lo: usize, hi: usize, pos: usize) -> bool {
    match a {
        Assert::Bol => pos == lo || (pos > lo && text[pos - 1] == b'\n'),
        Assert::Eol => pos == hi || (pos < hi && text[pos] == b'\n'),
        Assert::BufStart => pos == lo,
        Assert::BufEnd => pos == hi,
        Assert::WordStart => {
            !word_at(text, pos.wrapping_sub(1), lo, hi) && word_at(text, pos, lo, hi)
        }
        Assert::WordEnd => {
            word_at(text, pos.wrapping_sub(1), lo, hi) && !word_at(text, pos, lo, hi)
        }
        Assert::WordBoundary => {
            word_at(text, pos.wrapping_sub(1), lo, hi) != word_at(text, pos, lo, hi)
        }
        Assert::NotWordBoundary => {
            word_at(text, pos.wrapping_sub(1), lo, hi) == word_at(text, pos, lo, hi)
        }
    }
}
