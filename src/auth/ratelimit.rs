use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

const MAX_TRACKED_IPS: usize = 1024;

#[derive(Clone, Debug)]
struct TokenBucket {
    tokens: f64,
    last_refill: Instant,
}

impl TokenBucket {
    fn new(capacity: f64, now: Instant) -> Self {
        Self {
            tokens: capacity,
            last_refill: now,
        }
    }

    fn refill(&mut self, capacity: f64, refill_per_sec: f64, now: Instant) {
        let elapsed = now.saturating_duration_since(self.last_refill).as_secs_f64();
        if elapsed > 0.0 {
            self.tokens = (self.tokens + elapsed * refill_per_sec).min(capacity);
            self.last_refill = now;
        }
    }

    fn retry_after_secs(&self, refill_per_sec: f64) -> u64 {
        if self.tokens >= 1.0 || refill_per_sec <= 0.0 {
            return 0;
        }
        let needed = 1.0 - self.tokens;
        (needed / refill_per_sec).ceil().max(1.0) as u64
    }
}

struct RateLimiterState {
    global: TokenBucket,
    per_ip: HashMap<IpAddr, TokenBucket>,
}

#[derive(Clone)]
pub struct RateLimiter {
    inner: Arc<Mutex<RateLimiterState>>,
    per_ip_capacity: f64,
    per_ip_refill_per_sec: f64,
    global_capacity: f64,
    global_refill_per_sec: f64,
}

impl RateLimiter {
    pub fn new(
        per_ip_capacity: f64,
        per_ip_refill_per_sec: f64,
        global_capacity: f64,
        global_refill_per_sec: f64,
    ) -> Self {
        let now = Instant::now();
        Self {
            inner: Arc::new(Mutex::new(RateLimiterState {
                global: TokenBucket::new(global_capacity, now),
                per_ip: HashMap::new(),
            })),
            per_ip_capacity,
            per_ip_refill_per_sec,
            global_capacity,
            global_refill_per_sec,
        }
    }

    pub fn check(&self, ip: IpAddr) -> Result<(), u64> {
        let now = Instant::now();
        let mut st = self.inner.lock().unwrap_or_else(PoisonError::into_inner);

        st.global
            .refill(self.global_capacity, self.global_refill_per_sec, now);
        let global_wait = st.global.retry_after_secs(self.global_refill_per_sec);

        let ip_wait = if let Some(bucket) = st.per_ip.get_mut(&ip) {
            bucket.refill(self.per_ip_capacity, self.per_ip_refill_per_sec, now);
            let wait = bucket.retry_after_secs(self.per_ip_refill_per_sec);
            if bucket.tokens >= self.per_ip_capacity {
                st.per_ip.remove(&ip);
            }
            wait
        } else {
            0
        };

        let wait = global_wait.max(ip_wait);
        if wait > 0 { Err(wait) } else { Ok(()) }
    }

    pub fn record_failure(&self, ip: IpAddr) {
        let now = Instant::now();
        let mut st = self.inner.lock().unwrap_or_else(PoisonError::into_inner);

        st.global
            .refill(self.global_capacity, self.global_refill_per_sec, now);
        st.global.tokens = (st.global.tokens - 1.0).max(0.0);

        if !st.per_ip.contains_key(&ip) && st.per_ip.len() >= MAX_TRACKED_IPS {
            // Opportunistically prune refilled buckets first to bound idle/attack RAM.
            let cap = self.per_ip_capacity;
            let rate = self.per_ip_refill_per_sec;
            st.per_ip.retain(|_, b| {
                b.refill(cap, rate, now);
                b.tokens < cap
            });
            if st.per_ip.len() >= MAX_TRACKED_IPS
                && let Some(evict_ip) = st
                    .per_ip
                    .iter()
                    .max_by(|a, b| {
                        a.1.tokens
                            .total_cmp(&b.1.tokens)
                            .then_with(|| b.1.last_refill.cmp(&a.1.last_refill))
                    })
                    .map(|(k, _)| *k)
            {
                st.per_ip.remove(&evict_ip);
            }
        }

        let bucket = st
            .per_ip
            .entry(ip)
            .or_insert_with(|| TokenBucket::new(self.per_ip_capacity, now));
        bucket.refill(self.per_ip_capacity, self.per_ip_refill_per_sec, now);
        bucket.tokens = (bucket.tokens - 1.0).max(0.0);
    }

    pub fn record_success(&self, ip: IpAddr) {
        let mut st = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        st.per_ip.remove(&ip);
    }
}
