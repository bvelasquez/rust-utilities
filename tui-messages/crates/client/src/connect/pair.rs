use std::process::Command;

use tm_proto::pair::normalize_code;
use tm_proto::{PairRequest, TmLink};

use crate::config::Config;
use crate::error::{ClientError, Result};
use crate::http::Client;

use super::probe;

pub fn default_device_name() -> String {
    if let Ok(name) = std::env::var("HOSTNAME") {
        let t = name.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    if let Ok(output) = Command::new("hostname").output() {
        if output.status.success() {
            let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !name.is_empty() {
                return name;
            }
        }
    }
    "tm client".into()
}

pub async fn pair(link: &TmLink, code: &str, device_name: &str) -> Result<Config> {
    super::warn_plaintext_http_once(&link.base_url());
    let _probe = probe::probe(link).await?;
    let normalized = normalize_code(code)
        .ok_or_else(|| ClientError::Network("Enter a pairing code like XXXX-XXXX.".into()))?;

    let client = Client::new(&link.base_url(), None)?;
    let resp = client
        .pair(&PairRequest {
            code: normalized,
            device_name: device_name.to_string(),
            full_trust: true,
        })
        .await?;

    let cfg = Config {
        server_url: link.base_url(),
        token: Some(resp.token),
        token_cmd: None,
        server_id: Some(resp.server_id),
        server_name: Some(resp.server_name),
        device_name: Some(device_name.to_string()),
        theme: None,
        ui_scale: 125,
        font_size: None,
        noise_filter: crate::NoiseFilterMode::default(),
        favorite_guids: Vec::new(),
        noise_guids: Vec::new(),
        needs_you: crate::NeedsYouConfig::default(),
        ai: None,
    };
    cfg.save()?;
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_device_name_nonempty() {
        let name = default_device_name();
        assert!(!name.trim().is_empty());
    }
}
