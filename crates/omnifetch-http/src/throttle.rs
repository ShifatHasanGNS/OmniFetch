use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::Mutex;

/// Simple async token-bucket rate limiter for global or per-task bandwidth caps.
#[derive(Clone)]
pub struct RateLimiter {
    inner: Arc<Mutex<BucketState>>,
    bytes_per_second: u64,
}

struct BucketState {
    tokens: f64,
    last_refill: Instant,
}

impl RateLimiter {
    /// Creates a limiter allowing `bytes_per_second` (must be > 0).
    pub fn new(bytes_per_second: u64) -> Self {
        let rate = bytes_per_second.max(1);
        Self {
            inner: Arc::new(Mutex::new(BucketState {
                tokens: rate as f64,
                last_refill: Instant::now(),
            })),
            bytes_per_second: rate,
        }
    }

    /// Acquires permission to transfer `byte_count` bytes, sleeping if the bucket is empty.
    pub async fn acquire(&self, byte_count: usize) {
        if byte_count == 0 {
            return;
        }
        let needed = byte_count as f64;
        loop {
            let wait_duration = {
                let mut state = self.inner.lock().await;
                let elapsed = state.last_refill.elapsed().as_secs_f64();
                let capacity = self.bytes_per_second as f64;
                state.tokens = (state.tokens + elapsed * capacity).min(capacity);
                state.last_refill = Instant::now();

                if state.tokens >= needed {
                    state.tokens -= needed;
                    return;
                }
                let deficit = needed - state.tokens;
                Duration::from_secs_f64((deficit / capacity).max(0.005))
            };
            tokio::time::sleep(wait_duration).await;
        }
    }
}
