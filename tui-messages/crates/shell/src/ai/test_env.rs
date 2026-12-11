//! Shared TM_DATA_DIR lock for AI unit tests (avoids cross-test races).

use std::path::Path;
use std::sync::{Mutex, MutexGuard, OnceLock};

pub struct TmDataDirGuard {
    _guard: MutexGuard<'static, ()>,
}

impl TmDataDirGuard {
    pub fn set(path: &Path) -> Self {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        let guard = LOCK.get_or_init(|| Mutex::new(())).lock().unwrap();
        std::env::set_var("TM_DATA_DIR", path);
        Self { _guard: guard }
    }
}

impl Drop for TmDataDirGuard {
    fn drop(&mut self) {
        std::env::remove_var("TM_DATA_DIR");
    }
}
