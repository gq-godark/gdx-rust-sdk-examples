//! Full-jitter reconnect and login delay.
//!
//! Each delay is in `[0, min(cap, base * 2^attempt)]`. A `Retry-After` value
//! is a floor for reconnect and login. A place is never delayed here.

use std::io::Read;
use std::time::Duration;

pub(crate) const MAX_BACKOFF: Duration = Duration::from_secs(15);
const BASE_MS: u64 = 1_000;

pub(crate) fn backoff_cap_ms(attempt: u32) -> u64 {
    let shifted = BASE_MS << attempt.min(4);
    shifted.min(MAX_BACKOFF.as_millis() as u64)
}

/// `unit` is any integer. The delay is `unit` folded into `0..=cap`.
pub(crate) fn full_jitter_delay_from_unit(attempt: u32, unit: u64) -> Duration {
    let cap_ms = backoff_cap_ms(attempt);
    let span = cap_ms.saturating_add(1);
    let pick = if span == 0 { 0 } else { unit % span };
    Duration::from_millis(pick)
}

pub(crate) fn full_jitter_delay(attempt: u32) -> Duration {
    full_jitter_delay_from_unit(attempt, random_u64())
}

/// Jitter, then raise the delay to `retry_after` when the server sent one.
pub(crate) fn reconnect_delay(attempt: u32, retry_after: Duration, unit: u64) -> Duration {
    full_jitter_delay_from_unit(attempt, unit).max(retry_after)
}

pub(crate) fn random_u64() -> u64 {
    let mut buf = [0u8; 8];
    let filled = std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut buf))
        .is_ok();
    if filled {
        u64::from_le_bytes(buf)
    } else {
        0
    }
}

/// xorshift64*. `seed` 0 becomes 1 so the sequence is not stuck.
#[cfg(test)]
pub(crate) struct XorShift64(u64);

#[cfg(test)]
impl XorShift64 {
    pub(crate) fn new(seed: u64) -> Self {
        Self(if seed == 0 { 1 } else { seed })
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sequence(seed: u64) -> Vec<u64> {
        let mut rng = XorShift64::new(seed);
        (0..8)
            .map(|attempt| {
                let delay = full_jitter_delay_from_unit(attempt, rng.next_u64());
                let cap = backoff_cap_ms(attempt);
                assert!(
                    delay.as_millis() as u64 <= cap,
                    "attempt {attempt} delay {} cap {cap}",
                    delay.as_millis()
                );
                delay.as_millis() as u64
            })
            .collect()
    }

    #[test]
    fn reconnect_delay_has_full_jitter() {
        let a = sequence(1);
        let b = sequence(2);
        assert_ne!(a, b, "two seeds must differ");
        assert_eq!(backoff_cap_ms(0), 1_000);
        assert_eq!(backoff_cap_ms(1), 2_000);
        assert_eq!(backoff_cap_ms(3), 8_000);
        assert_eq!(backoff_cap_ms(4), 15_000);
        assert_eq!(backoff_cap_ms(100), 15_000);
        assert_eq!(full_jitter_delay_from_unit(0, 0), Duration::ZERO);
        assert_eq!(
            full_jitter_delay_from_unit(2, u64::MAX).as_millis() as u64,
            u64::MAX % (backoff_cap_ms(2) + 1)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn login_429_retry_after_waits_at_least_3s() {
        let retry_after = Duration::from_millis(
            crate::rest_transport::parse_retry_after_value("3").expect("delta seconds"),
        );
        assert_eq!(retry_after, Duration::from_secs(3));
        let delay = reconnect_delay(0, retry_after, 0);
        assert!(delay >= Duration::from_secs(3));

        let started = tokio::spawn(async move {
            tokio::time::sleep(delay).await;
        });
        tokio::time::advance(Duration::from_secs(3) - Duration::from_millis(1)).await;
        assert!(
            !started.is_finished(),
            "login must not run again before Retry-After"
        );
        tokio::time::advance(Duration::from_millis(1)).await;
        started.await.expect("wait task");
    }
}
