// AAA integration tests for the SigmaOS ptx port.
// Golden outputs were verified byte-identical against the reference ptx.

use pretty_assertions::assert_eq;
use sigmaos_ptx::bre::{compile, CompileError};
use std::io::Write;
use std::process::{Command, Stdio};

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_ptx"))
}

fn tmpdir(tag: &str) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "ptx_{}_{}_{}",
        tag,
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run(args: &[&str], stdin: &[u8]) -> (Vec<u8>, Vec<u8>, i32) {
    let mut c = bin();
    c.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = c.spawn().unwrap();
    child.stdin.take().unwrap().write_all(stdin).unwrap();
    let out = child.wait_with_output().unwrap();
    (out.stdout, out.stderr, out.status.code().unwrap_or(-1))
}

const T1: &str = "The quick brown fox.\nJumps over the lazy dog!\n";

// ---------- bre engine ----------

#[test]
fn bre_literal_and_class() {
    // Arrange
    let re = compile(b"fox", None).unwrap();
    // Act / Assert
    assert_eq!(re.search(b"the fox jumps", 0, 13), Some((4, 7)));
    let re = compile(b"[a-c]+", None).unwrap();
    assert_eq!(re.search(b"xxabcdy", 0, 7), Some((2, 5)));
    // negated class
    let re = compile(b"[^ ]+", None).unwrap();
    assert_eq!(re.search(b"hi there", 0, 8), Some((0, 2)));
    // '.' excludes newline but matches NUL
    let re = compile(b"a.c", None).unwrap();
    assert_eq!(re.search(b"a\nc", 0, 3), None);
    assert_eq!(re.search(b"a\x00c", 0, 3), Some((0, 3)));
}

#[test]
fn bre_alternation_and_groups() {
    // Arrange: \| alternation, \(...\) groups
    let re = compile(b"\\(cat\\|dog\\)", None).unwrap();
    // Act / Assert: leftmost-longest
    assert_eq!(re.search(b"a dog here", 0, 10), Some((2, 5)));
    assert_eq!(re.search(b"a cat here", 0, 10), Some((2, 5)));
    assert_eq!(re.search(b"a bird here", 0, 11), None);
    // top-level alternation
    let re = compile(b"ab\\|cd", None).unwrap();
    assert_eq!(re.search(b"xxcdyy", 0, 6), Some((2, 4)));
}

#[test]
fn bre_repetition_and_anchors() {
    // Arrange
    let re = compile(b"ab*c", None).unwrap();
    // Act / Assert
    assert_eq!(re.search(b"ac", 0, 2), Some((0, 2)));
    assert_eq!(re.search(b"abbbc", 0, 5), Some((0, 5)));
    // ^ $ anchors (line anchors: match after/before \n)
    let re = compile(b"^fox$", None).unwrap();
    assert_eq!(re.search(b"a fox\nfox\nb", 0, 11), Some((6, 9)));
    // \< \> word anchors, \w \s shorthands
    let re = compile(b"\\<the\\>", None).unwrap();
    assert_eq!(re.search(b"other the!", 0, 10), Some((6, 9)));
    let re = compile(b"\\w+", None).unwrap();
    assert_eq!(re.search(b"-- hi --", 0, 8), Some((3, 5)));
}

#[test]
fn bre_backrefs_and_errors() {
    // Arrange: backreference
    let re = compile(b"\\(ab\\)\\1", None).unwrap();
    // Act / Assert
    assert_eq!(re.search(b"xxababyy", 0, 8), Some((2, 6)));
    assert_eq!(re.search(b"xxabayz", 0, 7), None);
    // compile errors
    assert!(matches!(compile(b"[", None), Err(CompileError(_))));
    assert!(compile(b"\\1", None).is_err());
}

#[test]
fn bre_leftmost_longest() {
    // Arrange: POSIX leftmost-longest, not PCRE first-match
    let re = compile(b"a\\|ab", None).unwrap();
    // Act / Assert: "ab" wins over "a" at same start
    assert_eq!(re.search(b"zab", 0, 3), Some((1, 3)));
}

// ---------- CLI ----------

#[test]
fn cli_default_dumb_output() {
    // Arrange
    let dir = tmpdir("cli_default_dumb_output");
    let f = dir.join("in.txt");
    std::fs::write(&f, T1).unwrap();
    // Act
    let (out, err, rc) = run(&[f.to_str().unwrap()], b"");
    // Assert: golden captured from reference ptx (filename-independent)
    let expected = b"                                       Jumps over the lazy dog!\n                                       The quick brown fox.\n                           The quick   brown fox.\n                 Jumps over the lazy   dog!\n                     The quick brown   fox.\n                      Jumps over the   lazy dog!\n                               Jumps   over the lazy dog!\n                                 The   quick brown fox.\n                          Jumps over   the lazy dog!\n";
    assert_eq!(rc, 0);
    assert!(err.is_empty());
    assert_eq!(out, expected);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_roff_and_tex_formats() {
    // Arrange
    let dir = tmpdir("cli_roff_and_tex_formats");
    let f = dir.join("in.txt");
    std::fs::write(&f, T1).unwrap();
    // Act
    let (roff, _, rc1) = run(&["-O", f.to_str().unwrap()], b"");
    let (tex, _, rc2) = run(&["-T", f.to_str().unwrap()], b"");
    // Assert
    assert_eq!(rc1, 0);
    assert_eq!(rc2, 0);
    assert!(roff.starts_with(b".xx \"\" \"\" \"Jumps over the lazy dog!\" \"\"\n"));
    assert!(tex.starts_with(b"\\xx {}{}{Jumps}{ over the lazy dog!}{}\n"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_g_traditional_mode() {
    // Arrange
    let dir = tmpdir("cli_g_traditional_mode");
    let f = dir.join("in.txt");
    std::fs::write(&f, T1).unwrap();
    // Act: -G defaults to roff output
    let (out, _, rc) = run(&["-G", f.to_str().unwrap()], b"");
    // Assert
    assert_eq!(rc, 0);
    assert!(out.starts_with(b".xx \"\" \"\" \"Jumps over the lazy dog!\" \"\"\n"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_auto_reference() {
    // Arrange
    let dir = tmpdir("cli_auto_reference");
    let f = dir.join("in.txt");
    std::fs::write(&f, T1).unwrap();
    // Act
    let (out, _, rc) = run(&["-A", f.to_str().unwrap()], b"");
    // Assert: references are "<path>:<line>:"
    assert_eq!(rc, 0);
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains(":1:") || text.contains(":2:"));
    assert!(text.contains("Jumps"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_width_gap_truncation_macro() {
    // Arrange
    let dir = tmpdir("cli_width_gap_truncation_macro");
    let f = dir.join("in.txt");
    std::fs::write(&f, T1).unwrap();
    // Act
    let (w30, _, _) = run(&["-w", "30", f.to_str().unwrap()], b"");
    let (roff, _, _) = run(
        &["-O", "-M", "yy", "-F", "//", "-g", "5", f.to_str().unwrap()],
        b"",
    );
    // Assert
    assert!(w30.starts_with(b"   the/           Jumps over\n"));
    assert!(roff.starts_with(b".yy \"\" \"\" \"Jumps over the lazy dog!\" \"\"\n"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_ignore_only_break_files() {
    // Arrange
    let dir = tmpdir("cli_ignore_only_break_files");
    let f = dir.join("in.txt");
    let ign = dir.join("ign.txt");
    let brk = dir.join("brk.txt");
    std::fs::write(&f, T1).unwrap();
    std::fs::write(&ign, "The\nJumps\n").unwrap();
    std::fs::write(&brk, "aeiou").unwrap();
    // Act
    let (ign_out, _, _) = run(&["-i", ign.to_str().unwrap(), f.to_str().unwrap()], b"");
    let (brk_out, _, _) = run(&["-b", brk.to_str().unwrap(), f.to_str().unwrap()], b"");
    // Assert (golden from reference): 7 lines — keyword "The"/"Jumps" rows gone
    let expected = b"                           The quick   brown fox.\n                 Jumps over the lazy   dog!\n                     The quick brown   fox.\n                      Jumps over the   lazy dog!\n                               Jumps   over the lazy dog!\n                                 The   quick brown fox.\n                          Jumps over   the lazy dog!\n";
    assert_eq!(ign_out, expected);
    assert_ne!(brk_out, ign_out); // different word splitting
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_input_reference_mode() {
    // Arrange: -r treats first field of each line as reference
    let input = b"ref1 word here.\nref2 other there.\n";
    // Act
    let (out, _, rc) = run(&["-r"], input);
    // Assert (golden from reference)
    assert_eq!(rc, 0);
    assert_eq!(
        out,
        b"ref1                            word   here.\nref2                                   other there.\nref2                           other   there.\nref1                                   word here.\n"
    );
}

#[test]
fn cli_stdin_default() {
    // Arrange / Act
    let (out, _, rc) = run(&[], b"hello world foo. bar baz here.\n");
    // Assert: produces permuted index lines
    assert_eq!(rc, 0);
    assert!(!out.is_empty());
    assert!(String::from_utf8_lossy(&out).contains("hello"));
}

#[test]
fn cli_word_and_sentence_regexps() {
    // Arrange
    let dir = tmpdir("cli_word_and_sentence_regexps");
    let f = dir.join("in.txt");
    std::fs::write(&f, T1).unwrap();
    // Act
    let (wout, _, _) = run(&["-W", "[a-z]+", f.to_str().unwrap()], b"");
    let (sout, _, _) = run(&["-S", "[.!?]", f.to_str().unwrap()], b"");
    // Assert: both produce output, word regexp changes keywords
    assert!(!wout.is_empty());
    assert!(!sout.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_error_paths() {
    // invalid width
    let (_, err, rc) = run(&["-w", "abc", "/tmp/nonexistent"], b"");
    assert_eq!(rc, 1);
    assert!(String::from_utf8_lossy(&err).contains("invalid line width"));
    // invalid gap
    let (_, err, rc) = run(&["-g", "0", "/tmp/nonexistent"], b"");
    assert_eq!(rc, 1);
    assert!(String::from_utf8_lossy(&err).contains("invalid gap width"));
    // bad regex
    let (_, err, rc) = run(&["-W", "[", "/tmp/nonexistent"], b"");
    assert_eq!(rc, 1);
    assert!(String::from_utf8_lossy(&err).contains("Invalid regular expression"));
    // unrecognized option
    let (_, err, rc) = run(&["--bogus"], b"");
    assert_eq!(rc, 1);
    assert!(String::from_utf8_lossy(&err).contains("unrecognized option"));
    // missing file
    let (_, err, rc) = run(&["/definitely/not/here"], b"");
    assert_eq!(rc, 1);
    assert!(String::from_utf8_lossy(&err).contains("No such file"));
}

#[test]
fn cli_g_extra_operand() {
    // Arrange
    let dir = tmpdir("cli_g_extra_operand");
    let f = dir.join("in.txt");
    std::fs::write(&f, T1).unwrap();
    // Act: -G allows INPUT [OUTPUT] only
    let (_, err, rc) = run(&["-G", f.to_str().unwrap(), "/tmp/o1", "/tmp/o2"], b"");
    // Assert
    assert_eq!(rc, 1);
    assert!(String::from_utf8_lossy(&err).contains("extra operand"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_format_argmatch() {
    // Arrange
    let dir = tmpdir("cli_format_argmatch");
    let f = dir.join("in.txt");
    std::fs::write(&f, T1).unwrap();
    // Act
    let (_, err, rc) = run(&["--format", "bogus", f.to_str().unwrap()], b"");
    // Assert
    assert_eq!(rc, 1);
    assert!(String::from_utf8_lossy(&err).contains("invalid argument"));
    assert!(String::from_utf8_lossy(&err).contains("roff"));
    let _ = std::fs::remove_dir_all(&dir);
}
