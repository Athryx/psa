use super::*;

#[test]
fn backoff_doubles_with_bounded_jitter_and_caps() {
    for (failures, base) in [(1, 1), (2, 2), (3, 4), (4, 8), (5, 16), (6, 30), (40, 30)] {
        let delay = retry_delay(failures, None).unwrap();
        let base = Duration::from_secs(base);
        assert!(
            delay >= base && delay <= base.mul_f64(1.25),
            "{failures}: {delay:?}"
        );
    }
}

#[test]
fn honours_short_retry_after_and_rejects_long_ones() {
    assert_eq!(
        retry_delay(1, Some(Duration::from_secs(7))),
        Some(Duration::from_secs(7))
    );
    assert_eq!(retry_delay(1, Some(Duration::from_secs(3600))), None);
}
