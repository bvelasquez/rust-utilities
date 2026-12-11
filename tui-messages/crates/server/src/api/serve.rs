//! `tmd serve` entry (API agent).

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use tokio::net::TcpListener;
use tokio::signal;
use tracing::info;

use crate::auth::AuthStore;
use crate::cache::SqliteStore;
use crate::cli::ServeArgs;
use crate::config;
use crate::ingest::{self, IngestOptions};
use crate::sender::{self, AppleScriptSender, Sender};

use super::router::router;
use super::state::ApiState;

const TAILSCALE_TIMEOUT: Duration = Duration::from_secs(2);
const SHUTDOWN_JOIN_TIMEOUT: Duration = Duration::from_secs(5);

/// Default listen addresses when `--bind` is not passed.
pub fn default_binds(port: u16, tailscale_ip: Option<IpAddr>) -> Vec<SocketAddr> {
    let mut out = vec![SocketAddr::from(([127, 0, 0, 1], port))];
    if let Some(ip) = tailscale_ip {
        if ip != IpAddr::V4(Ipv4Addr::LOCALHOST) {
            out.push(SocketAddr::new(ip, port));
        }
    }
    out
}

/// Parse `--bind` entries (`host` or `host:port`); missing port uses `default_port`.
pub fn parse_bind_entries(
    entries: &[String],
    default_port: u16,
) -> anyhow::Result<Vec<SocketAddr>> {
    let mut addrs = Vec::with_capacity(entries.len());
    for entry in entries {
        let addr = if entry.contains(':') {
            entry.parse::<SocketAddr>()?
        } else {
            format!("{entry}:{default_port}").parse()?
        };
        addrs.push(addr);
    }
    Ok(addrs)
}

pub fn resolve_binds(
    args: &ServeArgs,
    tailscale_ip: Option<IpAddr>,
) -> anyhow::Result<Vec<SocketAddr>> {
    if args.bind.is_empty() {
        Ok(default_binds(args.port, tailscale_ip))
    } else {
        parse_bind_entries(&args.bind, args.port)
    }
}

/// Best-effort Tailscale IPv4 (`tailscale ip -4`).
pub fn tailscale_ipv4() -> Option<IpAddr> {
    let candidates = [
        "tailscale",
        "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
    ];
    for bin in candidates {
        let mut child = Command::new(bin);
        child
            .args(["ip", "-4"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let output = match child.output() {
            Ok(o) if o.status.success() => o,
            _ => continue,
        };
        let text = String::from_utf8_lossy(&output.stdout);
        let line = text.lines().next()?.trim();
        if let Ok(ip) = line.parse::<IpAddr>() {
            return Some(ip);
        }
    }
    None
}

fn tailscale_ipv4_timed() -> Option<IpAddr> {
    std::thread::spawn(|| {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let _ = tx.send(tailscale_ipv4());
        });
        rx.recv_timeout(TAILSCALE_TIMEOUT).ok().flatten()
    })
    .join()
    .ok()
    .flatten()
}

async fn wait_for_shutdown() {
    let ctrl_c = async {
        let _ = signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        use signal::unix::{signal, SignalKind};
        if let Ok(mut sig) = signal(SignalKind::terminate()) {
            let _ = sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}

fn bind_error(addr: SocketAddr, err: std::io::Error) -> anyhow::Error {
    if err.kind() == std::io::ErrorKind::AddrInUse {
        anyhow::anyhow!(
            "port {} is already in use on {} (try `tmd status` to see if the server is already running)",
            addr.port(),
            addr.ip()
        )
    } else {
        err.into()
    }
}

fn announce_listen(addrs: &[SocketAddr], json: bool, server_name: &str) {
    if json {
        let line = serde_json::json!({
            "listening": addrs.iter().map(|a| a.to_string()).collect::<Vec<_>>(),
            "name": server_name,
        });
        println!("{}", line);
    } else {
        for a in addrs {
            println!("Listening on http://{a}/");
        }
        println!("Server: {server_name}");
    }
}

pub async fn run(args: &ServeArgs, json: bool) -> anyhow::Result<()> {
    let data_dir = args
        .data_dir
        .clone()
        .unwrap_or_else(config::default_data_dir);
    let sqlite = SqliteStore::open(&data_dir)?;
    let store: Arc<dyn crate::store::Store> = Arc::new(sqlite);
    let auth = AuthStore::open(&data_dir)?;
    let ingest = ingest::spawn(Arc::clone(&store), IngestOptions::default());

    // `TMD_SENDER=dry-run` swaps in a recording mock so end-to-end tests never
    // send real messages. Anything else (the default) uses Messages.app.
    let sender_impl: Arc<dyn Sender> = if std::env::var("TMD_SENDER").as_deref() == Ok("dry-run") {
        tracing::warn!("TMD_SENDER=dry-run: messages will NOT be sent");
        Arc::new(crate::sender::MockSender::new())
    } else {
        Arc::new(AppleScriptSender::new())
    };
    let send = sender::spawn_worker(Arc::clone(&store), Arc::clone(&sender_impl));
    let pending = sender::recover(store.as_ref())?;
    for id in pending {
        send.enqueue(id);
    }

    let state = ApiState {
        store,
        auth: auth.clone(),
        send,
        health: Some(Arc::clone(&ingest.health)),
        version: concat!(env!("CARGO_PKG_VERSION"), "+", env!("TMD_GIT_SHA")),
        chat_db_path: crate::config::default_chat_db_path(),
        attachments_root: crate::config::default_attachments_root(),
    };

    let tailscale = tailscale_ipv4_timed();
    let binds = resolve_binds(args, tailscale)?;
    let app: Router = router(state);
    let make_svc = app.into_make_service_with_connect_info::<SocketAddr>();

    let mut listen_addrs = Vec::with_capacity(binds.len());
    let mut servers = Vec::with_capacity(binds.len());
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);

    for addr in binds {
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|e| bind_error(addr, e))?;
        let local = listener.local_addr()?;
        listen_addrs.push(local);
        let svc = make_svc.clone();
        let mut stop = stop_rx.clone();
        servers.push(tokio::spawn(async move {
            let shutdown = async move {
                let _ = stop.changed().await;
            };
            if let Err(e) = axum::serve(listener, svc)
                .with_graceful_shutdown(shutdown)
                .await
            {
                tracing::error!("server error on {local}: {e}");
            }
        }));
    }

    let server_name = auth.server_name();
    announce_listen(&listen_addrs, json, &server_name);
    for a in &listen_addrs {
        info!(%a, name = %server_name, "listening");
    }

    // Health file for `tmd setup/status/doctor` (they cannot probe permissions
    // from their own process: TCC grants belong to this daemon's identity).
    let health_writer = crate::checks::spawn_writer(
        Arc::clone(&ingest.health),
        listen_addrs.iter().map(|a| a.to_string()).collect(),
        data_dir.clone(),
    );

    // LAN discovery (best effort; never fatal).
    let _mdns = match listen_addrs.first() {
        Some(addr) if crate::discovery::should_advertise(&listen_addrs) => {
            match crate::discovery::advertise(&server_name, &auth.server_id(), addr.port()) {
                Ok(handle) => Some(handle),
                Err(e) => {
                    tracing::warn!("mDNS advertisement unavailable: {e:#}");
                    None
                }
            }
        }
        _ => None,
    };

    wait_for_shutdown().await;
    health_writer.abort();
    stop_tx.send_replace(true);
    for handle in servers {
        let _ = handle.await;
    }
    ingest.shutdown();
    tokio::time::timeout(SHUTDOWN_JOIN_TIMEOUT, ingest.join())
        .await
        .ok();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_binds_localhost_and_tailscale() {
        let ip: IpAddr = "100.64.0.1".parse().unwrap();
        let binds = default_binds(7878, Some(ip));
        assert_eq!(binds.len(), 2);
        assert_eq!(binds[0], "127.0.0.1:7878".parse().unwrap());
        assert_eq!(binds[1], SocketAddr::new(ip, 7878));
    }

    #[test]
    fn parse_bind_host_or_host_port() {
        let entries = vec!["127.0.0.1".into(), "0.0.0.0:9090".into()];
        let addrs = super::parse_bind_entries(&entries, 7878).unwrap();
        assert_eq!(addrs[0], "127.0.0.1:7878".parse().unwrap());
        assert_eq!(addrs[1], "0.0.0.0:9090".parse().unwrap());
    }
}
