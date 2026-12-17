//! Token bucket that refills lazily when somebody asks.

use std::time::{Duration, Instant};

pub struct TokenBucket {
    capacity: u32,
    tokens: f64,
    refill_per_sec: f64,
    last_refill: Instant,
}

impl TokenBucket {
    pub fn new(capacity: u32, refill_per_sec: f64) -> Self {
        Self { capacity, tokens: f64::from(capacity), refill_per_sec, last_refill: Instant::now() }
    }

    /// Takes `cost` tokens, or says how long the caller has to wait.
    pub fn try_acquire(&mut self, cost: u32, now: Instant) -> Result<(), Duration> {
        let elapsed = now.duration_since(self.last_refill).as_secs_f64();
        self.tokens = (self.tokens + elapsed * self.refill_per_sec).min(f64::from(self.capacity));
        self.last_refill = now;
        let missing = f64::from(cost) - self.tokens;
        if missing <= 0.0 {
            self.tokens -= f64::from(cost);
            return Ok(());
        }
        Err(Duration::from_secs_f64(missing / self.refill_per_sec))
    }
}
