use super::*;

#[test]
fn head_truncation_keeps_whole_lines_within_the_byte_budget() {
    let short = vec!["a".to_owned(), "b".to_owned()];
    assert_eq!(truncate_head(&short), ("a\nb".to_owned(), false));

    let line = "x".repeat(1000);
    let lines = vec![line.clone(); 60];
    let (output, truncated) = truncate_head(&lines);
    assert!(truncated);
    assert!(output.len() <= MAX_BYTES);
    assert_eq!(output.split('\n').count(), MAX_BYTES / 1001);
    assert!(output.split('\n').all(|kept| kept == line));
}

#[test]
fn sizes_limits_and_notices_follow_pi() {
    assert_eq!(format_size(512), "512B");
    assert_eq!(format_size(MAX_BYTES), "50.0KB");
    assert_eq!(format_size(3 * 1024 * 1024 / 2), "1.5MB");

    assert_eq!(effective_limit(None, 100), 100);
    assert_eq!(effective_limit(Some(0.0), 100), 1);
    assert_eq!(effective_limit(Some(-3.0), 100), 1);
    assert_eq!(effective_limit(Some(2.9), 100), 2);
    assert_eq!(effective_limit(Some(f64::INFINITY), 100), 1_000_000_000);

    let mut output = "body".to_owned();
    append_notices(&mut output, &[]);
    assert_eq!(output, "body");
    append_notices(&mut output, &["one".into(), "two".into()]);
    assert_eq!(output, "body\n\n[one. two]");
}
