//! In-memory sliding-window rate limits for pairing failures.

use std::collections::HashMap;
use std::sync::Mutex;

use tm_proto::{ApiError, ErrorCode};

const WINDOW_MS: i64 = 60_000;
const PER_CLIENT_LIMIT: usize = 5;
const GLOBAL_LIMIT: usize = 20;

pub(crate) struct RateLimiter {
    per_client: Mutex<HashMap<String, Vec<i64>>>,
    global: Mutex<Vec<i64>>,
}

impl RateLimiter {
    pub(crate) fn new() -> Self {
        Self {
            per_client: Mutex::new(HashMap::new()),
            global: Mutex::new(Vec::new()),
        }
    }

    /// Returns `Some(retry_after_ms)` when the caller must wait before trying again.
    pub(crate) fn pre_check(&self, client_key: &str, now_ms: i64) -> Option<ApiError> {
        if let Some(wait) = self.client_retry_after(client_key, now_ms, PER_CLIENT_LIMIT) {
            return Some(rate_limited(wait));
        }
        if let Some(wait) = self.global_retry_after(now_ms, GLOBAL_LIMIT) {
            return Some(rate_limited(wait));
        }
        None
    }

    pub(crate) fn record_failure(&self, client_key: &str, now_ms: i64) {
        let mut map = Self::lock_map(&self.per_client);
        let entry = map.entry(client_key.to_string()).or_default();
        prune(entry, now_ms);
        entry.push(now_ms);
        drop(map);

        let mut global = Self::lock_vec(&self.global);
        prune(&mut global, now_ms);
        global.push(now_ms);
    }

    fn client_retry_after(&self, client_key: &str, now_ms: i64, limit: usize) -> Option<u64> {
        let map = Self::lock_map(&self.per_client);
        let times = map.get(client_key)?;
        retry_after_from_times(times, now_ms, limit)
    }

    fn global_retry_after(&self, now_ms: i64, limit: usize) -> Option<u64> {
        let times = Self::lock_vec(&self.global);
        retry_after_from_times(&times, now_ms, limit)
    }

    fn lock_map(
        map: &Mutex<HashMap<String, Vec<i64>>>,
    ) -> std::sync::MutexGuard<'_, HashMap<String, Vec<i64>>> {
        map.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_vec(vec: &Mutex<Vec<i64>>) -> std::sync::MutexGuard<'_, Vec<i64>> {
        vec.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn prune(times: &mut Vec<i64>, now_ms: i64) {
    let floor = now_ms - WINDOW_MS;
    times.retain(|&t| t > floor);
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
