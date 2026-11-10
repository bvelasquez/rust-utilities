//! Bridge `tm_client` sync into the TUI.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tm_client::{
    data_dir, Cache, Client, ClientError, Config, Outbox, SyncEngine, SyncHandle, SyncOpts,
    SyncStatus, SyncUpdate,
};
use tokio::sync::mpsc::UnboundedReceiver;

const INFO_TIMEOUT: Duration = Duration::from_secs(3);

/// Live connection to sync, cache, and outbound sends.
pub struct Bridge {
    pub cache: Arc<Mutex<Cache>>,
    pub sync: Arc<SyncHandle>,
    pub outbox: Outbox,
    pub client: Client,
    boot_status: Option<SyncStatus>,
}

impl Bridge {
    pub fn initial_status(&self) -> SyncStatus {
        self.boot_status
            .clone()
            .unwrap_or_else(|| self.sync.status())
    }

    pub fn shutdown(&self) {
        self.sync.shutdown();
    }
}

/// Resolve token, optionally probe the server, open cache, spawn sync, resume outbox.
pub async fn start(config: &Config) -> anyhow::Result<(Bridge, UnboundedReceiver<SyncUpdate>)> {
    let token = config.resolve_token().map_err(anyhow::Error::msg)?;
    let client = Client::new(&config.server_url, Some(token.clone()))?;

    let (boot_status, server_id) = match tokio::time::timeout(INFO_TIMEOUT, client.info()).await {
        Ok(Ok(info)) => {
            if let Err(e) = Client::check_protocol(&info) {
                (
                    SyncStatus::Offline {
                        error: e.user_message(),
                    },
                    resolve_server_id(config, Some(&info.server_id)),
                )
            } else {
                (
                    SyncStatus::Connecting,
                    resolve_server_id(config, Some(&info.server_id)),
                )
            }
        }
        Ok(Err(e))
            if matches!(
                e,
                ClientError::Unauthorized | ClientError::ProtocolMismatch { .. }
            ) =>
        {
            (
                SyncStatus::Offline {
                    error: e.user_message(),
                },
                resolve_server_id(config, None),
            )
        }
        Ok(Err(_)) | Err(_) => (SyncStatus::Connecting, resolve_server_id(config, None)),
    };

    let db_path = data_dir().join(format!("{server_id}.db"));
    let cache = open_cache(&db_path)?;
    let cache = Arc::new(Mutex::new(cache));

    let sync_client = Client::new(&config.server_url, Some(token))?;
    let mut sync = SyncEngine::spawn(sync_client.clone(), Arc::clone(&cache), SyncOpts::default());
    let updates = sync
        .updates()
        .ok_or_else(|| anyhow::anyhow!("sync updates channel missing"))?;

    let outbox = Outbox::new(sync_client, Arc::clone(&cache));
    outbox.resume();

    let bridge = Bridge {
        cache,
        sync: Arc::new(sync),
        outbox,
        client,
        boot_status: Some(boot_status),
    };

    Ok((bridge, updates))
}

fn resolve_server_id(config: &Config, from_info: Option<&str>) -> String {
    if let Some(ref id) = config.server_id {
        if !id.is_empty() {
            return id.clone();
        }
    }
    if let Some(id) = from_info {
        if !id.is_empty() {
            return id.to_string();
        }
    }
    let mut hasher = DefaultHasher::new();
    config.server_url.hash(&mut hasher);
    format!("{:x}", hasher.finish())
}

fn open_cache(path: &Path) -> anyhow::Result<Cache> {
    Cache::open(path).map_err(|e| anyhow::anyhow!("{e}"))
}
