use crate::config::{DEFAULT_BURST_LIMIT, DEFAULT_REFILL_PER_SEC};

pub struct RateLimiter {
    pub capacity: u32,
    pub refill_per_sec: u32,
    tokens: u32,
    last_ts: u64,
}

impl RateLimiter {
    pub fn with_defaults(now: u64) -> Self {
        Self {
            capacity: DEFAULT_BURST_LIMIT,
            refill_per_sec: DEFAULT_REFILL_PER_SEC,
            tokens: DEFAULT_BURST_LIMIT,
            last_ts: now,
        }
    }

    pub fn allow(&mut self, now: u64) -> bool {
        let elapsed = now.saturating_sub(self.last_ts) as u32;
        if elapsed > 0 {
            self.tokens = (self.tokens + elapsed * self.refill_per_sec).min(self.capacity);
            self.last_ts = now;
        }
        if self.tokens > 0 {
            self.tokens -= 1;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_burst() {
        let mut rl = RateLimiter::with_defaults(0);
        for _ in 0..5 {
            assert!(rl.allow(0));
        }
        assert!(!rl.allow(0));
    }
}
