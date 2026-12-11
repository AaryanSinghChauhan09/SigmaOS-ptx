use sigmaos_ptx::permuted_index;

#[test]
fn builds_index() {
    let lines = vec!["the quick brown fox".to_string()];
    let idx = permuted_index(&lines, false);
    assert!(idx.iter().any(|e| e.starts_with("brown")));
    assert!(idx.iter().any(|e| e.starts_with("fox")));
}
