//! In-memory sliding-window rate limits for pairing failures.
//!
//! Check and reserve happen under one mutex. A burst of concurrent requests
//! cannot all pass `pre_check` and then record afterwards: each attempt
//! reserves a slot, and a successful pairing refunds it.
//!
//! The global cap (20 failures / 60s across every client) is intentional.
//! One client key can contribute to it, and enough clients can exhaust it, but
//! only for the window: timestamps older than [`WINDOW_MS`] are pruned, so a
//! single key cannot lock everyone else out for longer than that. Per-client
//! keys are dropped once they are an hour old, and when the map grows past
//! 1,024 entries the oldest keys are evicted.

use std::collections::HashMap;
use std::sync::Mutex;

use tm_proto::{ApiError, ErrorCode};

const WINDOW_MS: i64 = 60_000;
const PER_CLIENT_LIMIT: usize = 5;
const GLOBAL_LIMIT: usize = 20;
const MAX_CLIENTS: usize = 1024;
const STALE_MS: i64 = 60 * 60 * 1000;

struct Bucket {
    hits: Vec<i64>,
    last_ms: i64,
}

struct Inner {
    per_client: HashMap<String, Bucket>,
    global: Vec<i64>,
}

pub(crate) struct RateLimiter {
    inner: Mutex<Inner>,
}

impl RateLimiter {
    pub(crate) fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                per_client: HashMap::new(),
                global: Vec::new(),
            }),
        }
    }

    /// Atomically reserve one failure slot, or return a rate-limit error.
    /// Call [`Self::refund`] if the attempt was not a pairing failure.
    pub(crate) fn reserve(&self, client_key: &str, now_ms: i64) -> Option<ApiError> {
        let mut guard = lock(&self.inner);
        evict_clients(&mut guard.per_client, now_ms);
        prune(&mut guard.global, now_ms);

        if let Some(bucket) = guard.per_client.get(client_key) {
            let mut hits = bucket.hits.clone();
            prune(&mut hits, now_ms);
            if let Some(wait) = retry_after_from_times(&hits, now_ms, PER_CLIENT_LIMIT) {
                return Some(rate_limited(wait));
            }
        }
        if let Some(wait) = retry_after_from_times(&guard.global, now_ms, GLOBAL_LIMIT) {
            return Some(rate_limited(wait));
        }

        let bucket = guard
            .per_client
            .entry(client_key.to_string())
            .or_insert(Bucket {
                hits: Vec::new(),
                last_ms: now_ms,
            });
        prune(&mut bucket.hits, now_ms);
        bucket.hits.push(now_ms);
        bucket.last_ms = now_ms;
        guard.global.push(now_ms);
        None
    }

    /// Remove one reservation made at `now_ms` (successful pairing).
    pub(crate) fn refund(&self, client_key: &str, now_ms: i64) {
        let mut guard = lock(&self.inner);
        if let Some(bucket) = guard.per_client.get_mut(client_key) {
            if let Some(index) = bucket.hits.iter().rposition(|&t| t == now_ms) {
                bucket.hits.remove(index);
            }
        }
        if let Some(index) = guard.global.iter().rposition(|&t| t == now_ms) {
            guard.global.remove(index);
        }
    }
}

fn lock(inner: &Mutex<Inner>) -> std::sync::MutexGuard<'_, Inner> {
    inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn prune(times: &mut Vec<i64>, now_ms: i64) {
    let floor = now_ms - WINDOW_MS;
    times.retain(|&t| t > floor);
}

fn evict_clients(map: &mut HashMap<String, Bucket>, now_ms: i64) {
    map.retain(|_, bucket| now_ms.saturating_sub(bucket.last_ms) <= STALE_MS);
    if map.len() <= MAX_CLIENTS {
        return;
    }
    let mut keys: Vec<(String, i64)> = map
        .iter()
        .map(|(key, bucket)| (key.clone(), bucket.last_ms))
        .collect();
    keys.sort_by_key(|(_, last)| *last);
    let extra = map.len() - MAX_CLIENTS;
    for (key, _) in keys.into_iter().take(extra) {
        map.remove(&key);
    }
}

fn retry_after_from_times(times: &[i64], now_ms: i64, limit: usize) -> Option<u64> {
    let floor = now_ms - WINDOW_MS;
    let recent: Vec<i64> = times.iter().copied().filter(|&t| t > floor).collect();
    if recent.len() < limit {
        return None;
    }
    let oldest = recent.iter().copied().min().unwrap_or(now_ms);
    let wait = oldest + WINDOW_MS - now_ms;
    Some(wait.max(0) as u64)
}

fn rate_limited(retry_after_ms: u64) -> ApiError {
    ApiError::new(
        ErrorCode::RateLimited,
        "too many pairing attempts; try again later",
    )
    .with_retry_after_ms(retry_after_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn reserve_burst_allows_only_the_per_client_limit() {
        let limiter = Arc::new(RateLimiter::new());
        let now = 1_000_000_i64;
        let mut handles = Vec::new();
        for _ in 0..32 {
            let limiter = Arc::clone(&limiter);
            handles.push(std::thread::spawn(move || {
                limiter.reserve("same-client", now).is_none()
            }));
        }
        let mut allowed = 0;
        for handle in handles {
            if handle.join().unwrap_or(false) {
                allowed += 1;
            }
        }
        assert_eq!(allowed, PER_CLIENT_LIMIT);
    }

    #[test]
    fn refund_frees_the_reserved_slot() {
        let limiter = RateLimiter::new();
        let now = 50_000_i64;
        for _ in 0..PER_CLIENT_LIMIT {
            assert!(limiter.reserve("c", now).is_none());
        }
        assert!(limiter.reserve("c", now).is_some());
        limiter.refund("c", now);
        assert!(limiter.reserve("c", now).is_none());
    }

    #[test]
    fn global_lockout_ends_when_the_window_elapses() {
        let limiter = RateLimiter::new();
        for i in 0..GLOBAL_LIMIT {
            assert!(
                limiter.reserve(&format!("peer-{i}"), 0).is_none(),
                "slot {i}"
            );
        }
        assert_eq!(
            limiter.reserve("other", 0).unwrap().code(),
            ErrorCode::RateLimited
        );
        assert!(limiter.reserve("other", WINDOW_MS + 1).is_none());
    }

    #[test]
    fn evicts_stale_keys_and_caps_the_map() {
        let mut map = HashMap::new();
        let now = 10_000_000_i64;
        for i in 0..1_100 {
            let last = now - STALE_MS - 1 - i64::from(i);
            map.insert(
                format!("old-{i}"),
                Bucket {
                    hits: vec![last],
                    last_ms: last,
                },
            );
        }
        map.insert(
            "fresh".into(),
            Bucket {
                hits: vec![now],
                last_ms: now,
            },
        );
        evict_clients(&mut map, now);
        assert!(map.contains_key("fresh"));
        assert!(map.len() <= MAX_CLIENTS);
        assert!(map
            .keys()
            .all(|key| key == "fresh" || !key.starts_with("old-")));
    }
}
