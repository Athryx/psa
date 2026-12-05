//! Backoff policy for transient provider failures and probe disconnects.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Inference attempts before a transient provider failure interrupts the agent.
pub(crate) const MAX_INFERENCE_ATTEMPTS: u32 = 5;

/// How long a running agent waits for its session probe to reconnect.
pub(crate) const PROBE_RECONNECT_TIMEOUT: Duration = Duration::from_secs(120);

const BASE_DELAY: Duration = Duration::from_secs(1);
const MAX_DELAY: Duration = Duration::from_secs(30);

/// Longer server-requested delays usually mean an exhausted quota rather
/// than momentary throttling, so they are reported instead of waited out.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);

/// The delay before retrying after `failed_attempts` failures, or `None`
/// when the server asked for a longer wait than is worth blocking on.
pub(crate) fn retry_delay(failed_attempts: u32, retry_after: Option<Duration>) -> Option<Duration> {
    if let Some(requested) = retry_after {
        return (requested <= MAX_RETRY_AFTER).then_some(requested);
    }

    let exponent = failed_attempts.saturating_sub(1).min(16);
    let base = BASE_DELAY.saturating_mul(1 << exponent).min(MAX_DELAY);
    // Up to 25% jitter spreads out agents that failed together.
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos();
    let jitter = base.mul_f64(f64::from(nanos % 1000) / 4000.0);
    Some(base + jitter)
}

#[cfg(test)]
#[path = "../tests/agent_manager/retry_tests.rs"]
mod retry_tests;
