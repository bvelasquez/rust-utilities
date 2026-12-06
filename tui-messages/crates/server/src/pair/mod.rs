//! Pairing and device registry CLI.

mod devices;
pub mod output;

use devices::{format_devices_table, resolve_device_id};
use output::{build_pairing_options, print_pairing_block};

use crate::auth::AuthStore;
use crate::checks::health::{self, pairing_endpoint};
use crate::cli::{DevicesArgs, DevicesCommand, PairArgs};
use crate::config::default_data_dir;
use crate::discovery::{link_host, link_port};

pub async fn run_pair(args: &PairArgs, json: bool) -> anyhow::Result<()> {
    let data_dir = default_data_dir();
    let store = AuthStore::open(&data_dir)?;
    let _name = args.name.as_deref();
    let code = store.create_pairing_code()?;
    let health = health::read(&data_dir);
    let display = build_pairing_options(health.as_ref(), &code.code, code.expires_ms);
    // Keep a single primary endpoint for JSON consumers that expect host/port/tls.
    let (host, port, tls) = health
        .as_ref()
        .and_then(pairing_endpoint)
        .map(|ep| (ep.host, ep.port, ep.tls))
        .unwrap_or_else(|| (link_host(), link_port(), false));
    if json {
        println!(
            "{}",
            serde_json::json!({
                "code": code.code,
                "expires_ms": code.expires_ms,
                "link": display.link,
                "host": host,
                "port": port,
                "tls": tls,
                "links": display.options.iter().map(|o| serde_json::json!({
                    "label": o.label,
                    "link": o.link,
                })).collect::<Vec<_>>(),
            })
        );
    } else {
        if let Some(label) = &args.name {
            println!("Pairing session label: {label}");
        }
        print_pairing_block(&display, json);
    }
    Ok(())
}

pub async fn run_devices(args: &DevicesArgs, json: bool) -> anyhow::Result<()> {
    let data_dir = default_data_dir();
    let store = AuthStore::open(&data_dir)?;
    match &args.cmd {
        Some(DevicesCommand::Revoke { id }) => {
            let devices = store.list_devices(None)?;
            let full = if devices.iter().any(|d| d.id == *id) {
                id.clone()
            } else if let Some(resolved) = resolve_device_id(&devices, id) {
                resolved.to_string()
            } else {
                anyhow::bail!("device id not found or ambiguous: {id}");
            };
            let removed = store.revoke(&full)?;
            if json {
                println!("{}", serde_json::json!({ "revoked": removed, "id": full }));
            } else if removed {
                println!("Revoked device {full}");
            } else {
                println!("No device with id {full}");
            }
        }
        Some(DevicesCommand::List) | None => {
            let devices = store.list_devices(None)?;
            if json {
                println!("{}", serde_json::to_string(&devices)?);
            } else {
                print!("{}", format_devices_table(&devices));
            }
        }
    }
    Ok(())
}
