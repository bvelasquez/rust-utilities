use std::time::Duration;

use reqwest::Client as HttpClient;
use tm_proto::Info;

use crate::error::{ClientError, Result};
use crate::http::Client;
use tm_proto::TmLink;

const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeResult {
    pub info: Info,
}

pub async fn probe(link: &TmLink) -> Result<ProbeResult> {
    let base = link.base_url();
    let http = HttpClient::builder()
        .connect_timeout(PROBE_TIMEOUT)
        .timeout(PROBE_TIMEOUT)
        .gzip(true)
        .build()
        .map_err(|e| ClientError::Network(e.to_string()))?;
    let url = format!("{base}/v1/info");
    let resp = http.get(&url).send().await.map_err(map_reqwest)?;
    let status = resp.status();
    let bytes = resp.bytes().await.map_err(map_reqwest)?;
    if !status.is_success() {
        return Err(ClientError::Network(format!("HTTP {}", status.as_u16())));
    }
    let info: Info =
        serde_json::from_slice(&bytes).map_err(|e| ClientError::Decode(e.to_string()))?;
    Client::check_protocol(&info)?;
    Ok(ProbeResult { info })
}

fn map_reqwest(err: reqwest::Error) -> ClientError {
    if err.is_timeout() {
        ClientError::Timeout
    } else {
        ClientError::Network(err.to_string())
    }
}
