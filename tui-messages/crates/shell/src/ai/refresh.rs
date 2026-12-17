//! Debounce + rate-limit for AI strip auto-refresh vs manual requests.

use std::time::{Duration, Instant};

/// How a pending AI/Feel analysis was requested.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiRefreshKind {
    /// User pressed `a` / `e` (or opened a chat that needs a fresh reading).
    Manual,
    /// New messages arrived while the strip is open (`ai.auto_refresh`).
    Auto,
}

#[derive(Debug, Clone)]
struct Pending {
    guid: String,
    kind: AiRefreshKind,
    /// Earliest Instant the request may fire.
    fire_at: Instant,
}

/// Trailing settle for auto bursts + min gap between successful auto runs.
/// Manual requests use a short debounce and ignore the min interval.
#[derive(Debug, Default)]
pub struct AiRefreshScheduler {
    pending: Option<Pending>,
    last_success_at: Option<Instant>,
}

/// Result of [`AiRefreshScheduler::poll`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiRefreshReady {
    pub guid: String,
    pub kind: AiRefreshKind,
}

impl AiRefreshScheduler {
    pub fn clear(&mut self) {
        self.pending = None;
    }

    pub fn request_manual(&mut self, guid: String, now: Instant, debounce: Duration) {
        self.pending = Some(Pending {
            guid,
            kind: AiRefreshKind::Manual,
            fire_at: now + debounce,
        });
    }

    /// Reset trailing settle on each message in a burst.
    pub fn request_auto(&mut self, guid: String, now: Instant, settle: Duration) {
        self.pending = Some(Pending {
            guid,
            kind: AiRefreshKind::Auto,
            fire_at: now + settle,
        });
    }

    pub fn mark_success(&mut self, now: Instant) {
        self.last_success_at = Some(now);
    }

    /// Returns a ready request, or keeps/reschedules auto when min-interval blocks.
    pub fn poll(&mut self, now: Instant, min_interval: Duration) -> Option<AiRefreshReady> {
        let pending = self.pending.as_ref()?;
        if now < pending.fire_at {
            return None;
        }

        if pending.kind == AiRefreshKind::Auto {
            if let Some(last) = self.last_success_at {
                if now < last + min_interval {
                    // Hold the guid; fire as soon as the min gap elapses.
                    let guid = pending.guid.clone();
                    self.pending = Some(Pending {
                        guid,
                        kind: AiRefreshKind::Auto,
                        fire_at: last + min_interval,
                    });
                    return None;
                }
            }
        }

        let Pending { guid, kind, .. } = self.pending.take()?;
        Some(AiRefreshReady { guid, kind })
    }
}

/// Defaults used when config is missing (match `AiConfig` defaults).
pub const DEFAULT_AUTO_SETTLE: Duration = Duration::from_millis(4_000);
pub const DEFAULT_AUTO_MIN_INTERVAL: Duration = Duration::from_millis(20_000);
pub const MANUAL_DEBOUNCE: Duration = Duration::from_millis(300);
/// UI watchdog for Brief/Feel, including a few image caption calls first.
/// Longer than one HTTP timeout so a dropped result cannot spin forever.
pub const AI_LOADING_WATCHDOG: Duration = Duration::from_secs(240);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_trailing_settle_coalesces_burst() {
        let mut s = AiRefreshScheduler::default();
        let t0 = Instant::now();
        s.request_auto("c1".into(), t0, Duration::from_millis(4_000));
        s.request_auto(
            "c1".into(),
            t0 + Duration::from_millis(500),
            Duration::from_millis(4_000),
        );
        s.request_auto(
            "c1".into(),
            t0 + Duration::from_millis(1_000),
            Duration::from_millis(4_000),
        );

        assert!(s
            .poll(t0 + Duration::from_millis(3_000), Duration::from_secs(20))
            .is_none());
        let ready = s
            .poll(t0 + Duration::from_millis(5_100), Duration::from_secs(20))
            .expect("after settle");
        assert_eq!(ready.guid, "c1");
        assert_eq!(ready.kind, AiRefreshKind::Auto);
    }

    #[test]
    fn auto_respects_min_interval_then_fires() {
        let mut s = AiRefreshScheduler::default();
        let t0 = Instant::now();
        s.mark_success(t0);
        s.request_auto(
            "c1".into(),
            t0 + Duration::from_secs(1),
            Duration::from_millis(100),
        );

        // Settled, but only 1.1s since last success (min 20s).
        assert!(s
            .poll(t0 + Duration::from_millis(1_200), Duration::from_secs(20))
            .is_none());

        let ready = s
            .poll(t0 + Duration::from_secs(20), Duration::from_secs(20))
            .expect("after min interval");
        assert_eq!(ready.kind, AiRefreshKind::Auto);
    }

    #[test]
    fn manual_bypasses_min_interval() {
        let mut s = AiRefreshScheduler::default();
        let t0 = Instant::now();
        s.mark_success(t0);
        s.request_manual(
            "c1".into(),
            t0 + Duration::from_millis(50),
            Duration::from_millis(300),
        );

        let ready = s
            .poll(t0 + Duration::from_millis(400), Duration::from_secs(20))
            .expect("manual ready");
        assert_eq!(ready.kind, AiRefreshKind::Manual);
    }

    #[test]
    fn manual_overrides_pending_auto() {
        let mut s = AiRefreshScheduler::default();
        let t0 = Instant::now();
        s.request_auto("c1".into(), t0, Duration::from_secs(4));
        s.request_manual(
            "c1".into(),
            t0 + Duration::from_millis(10),
            Duration::from_millis(300),
        );
        let ready = s
            .poll(t0 + Duration::from_millis(400), Duration::from_secs(20))
            .expect("manual wins");
        assert_eq!(ready.kind, AiRefreshKind::Manual);
    }
}

#[cfg(test)]
mod watchdog_tests {
    use super::super::AiSession;
    use std::time::Duration;

    #[test]
    fn watchdog_clears_stuck_loading() {
        let mut ai = AiSession::default();
        ai.begin_loading();
        assert!(ai.loading);
        // Force the clock into the past so the watchdog trips immediately.
        ai.loading_started = Some(std::time::Instant::now() - Duration::from_secs(120));
        assert!(ai.watchdog_loading(Duration::from_secs(65)));
        assert!(!ai.loading);
        assert!(ai.error.as_deref().is_some_and(|e| e.contains("timed out")));
    }

    #[test]
    fn watchdog_ignores_fresh_loading() {
        let mut ai = AiSession::default();
        ai.begin_loading();
        assert!(!ai.watchdog_loading(Duration::from_secs(65)));
        assert!(ai.loading);
    }
}
