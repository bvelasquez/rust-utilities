//! HTTP client for the tm-proto API.

use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, RETRY_AFTER};
use reqwest::{Client as HttpClient, StatusCode};
use tm_proto::{
    ApiError, ChatsPage, ContactMark, DevicesResponse, Info, MarkStatus, MarksPage, MessagesPage,
    PairRequest, PairResponse, PutMarkRequest, SearchPage, SendRequest, SyncQuery, SyncResponse,
    PROTOCOL_VERSION,
};
use tm_proto::{ErrorCode, OutboxItem};
use url::Url;

use crate::error::{ClientError, Result};

const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

#[derive(Clone)]
pub struct Client {
    http: HttpClient,
    base: Url,
    token: Option<String>,
}

impl Client {
    pub fn new(base_url: &str, token: Option<String>) -> Result<Self> {
        let base = Url::parse(base_url.trim_end_matches('/'))
            .map_err(|e| ClientError::Network(format!("invalid base URL: {e}")))?;
        let http = HttpClient::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .gzip(true)
            .build()
            .map_err(|e| ClientError::Network(e.to_string()))?;
        Ok(Self { http, base, token })
    }

    fn v1(&self, path: &str) -> Result<Url> {
        self.base
            .join(&format!("v1/{path}"))
            .map_err(|e| ClientError::Network(e.to_string()))
    }

    fn authed(&self, mut req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        req = req.header(CONTENT_TYPE, "application/json");
        self.with_bearer(req)
    }

    fn with_bearer(&self, mut req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(ref token) = self.token {
            req = req.header(AUTHORIZATION, format!("Bearer {token}"));
        }
        req
    }

    async fn decode<T: serde::de::DeserializeOwned>(&self, resp: reqwest::Response) -> Result<T> {
        let status = resp.status();
        let retry_after = retry_after_ms(resp.headers());
        let bytes = resp.bytes().await.map_err(map_reqwest)?;
        if status.is_success() {
            serde_json::from_slice(&bytes).map_err(|e| ClientError::Decode(e.to_string()))
        } else {
            Err(apply_retry_after(
                self.api_error(status, &bytes),
                retry_after,
            ))
        }
    }

    fn api_error(&self, status: StatusCode, bytes: &[u8]) -> ClientError {
        if status == StatusCode::UNAUTHORIZED {
            if let Ok(api) = serde_json::from_slice::<ApiError>(bytes) {
                if api.code() == ErrorCode::Unauthorized {
                    return ClientError::Unauthorized;
                }
                return ClientError::Api(api);
            }
            return ClientError::Unauthorized;
        }
        if let Ok(api) = serde_json::from_slice::<ApiError>(bytes) {
            return ClientError::Api(api);
        }
        ClientError::Network(format!("HTTP {}", status.as_u16()))
    }

    pub async fn info(&self) -> Result<Info> {
        Ok(self.info_with_readiness().await?.0)
    }

    /// `GET /v1/info` plus whether the server says it can serve traffic.
    ///
    /// Only an explicit `ready: false` means the server is still starting; a
    /// missing field (servers without a startup gate) counts as ready. Callers that only need discovery
    /// should use [`Self::info`].
    pub async fn info_with_readiness(&self) -> Result<(Info, bool)> {
        let url = self.v1("info")?;
        let req = self.authed(self.http.get(url));
        let resp = req.send().await.map_err(map_reqwest)?;
        let status = resp.status();
        let retry_after = retry_after_ms(resp.headers());
        let bytes = resp.bytes().await.map_err(map_reqwest)?;
        if !status.is_success() {
            return Err(apply_retry_after(
                self.api_error(status, &bytes),
                retry_after,
            ));
        }
        let info: Info =
            serde_json::from_slice(&bytes).map_err(|e| ClientError::Decode(e.to_string()))?;
        Ok((info, info_body_ready(&bytes)))
    }

    pub async fn pair(&self, body: &PairRequest) -> Result<PairResponse> {
        let url = self.v1("pair")?;
        let req = self.http.post(url).json(body);
        let resp = req.send().await.map_err(map_reqwest)?;
        self.decode(resp).await
    }

    pub async fn chats(
        &self,
        limit: u32,
        before: Option<i64>,
        before_guid: Option<&str>,
    ) -> Result<ChatsPage> {
        let mut url = self.v1("chats")?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("limit", &limit.to_string());
            if let Some(b) = before {
                q.append_pair("before", &b.to_string());
            }
            if let Some(guid) = before_guid {
                q.append_pair("before_guid", guid);
            }
        }
        let req = self.authed(self.http.get(url));
        let resp = req.send().await.map_err(map_reqwest)?;
        self.decode(resp).await
    }

    pub async fn messages(
        &self,
        chat_guid: &str,
        limit: u32,
        before: Option<&str>,
    ) -> Result<MessagesPage> {
        let encoded = urlencoding_path_segment(chat_guid);
        let mut url = self
            .v1(&format!("chats/{encoded}/messages"))
            .map_err(|e| ClientError::Network(e.to_string()))?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("limit", &limit.to_string());
            if let Some(b) = before {
                q.append_pair("before", b);
            }
        }
        let req = self.authed(self.http.get(url));
        let resp = req.send().await.map_err(map_reqwest)?;
        self.decode(resp).await
    }

    /// `GET /v1/search?q=&limit=` — fuzzy/substring message search on the server.
    pub async fn search(&self, query: &str, limit: u32) -> Result<SearchPage> {
        let mut url = self.v1("search")?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("q", query);
            q.append_pair("limit", &limit.to_string());
        }
        // Search may scan a large corpus.
        let req = self
            .authed(self.http.get(url))
            .timeout(std::time::Duration::from_secs(60));
        let resp = req.send().await.map_err(map_reqwest)?;
        self.decode(resp).await
    }

    /// `GET /v1/marks`. A 404/501 from an older server is an empty list.
    pub async fn marks_snapshot(&self) -> Result<Vec<ContactMark>> {
        match self.marks().await {
            Ok(page) => Ok(page.marks),
            Err(ClientError::Api(api))
                if matches!(api.code(), ErrorCode::NotFound | ErrorCode::NotImplemented) =>
            {
                Ok(Vec::new())
            }
            Err(ClientError::Network(msg)) if msg.contains("404") || msg.contains("501") => {
                Ok(Vec::new())
            }
            Err(err) => Err(err),
        }
    }

    pub async fn marks(&self) -> Result<MarksPage> {
        let url = self.v1("marks")?;
        let resp = self
            .authed(self.http.get(url))
            .send()
            .await
            .map_err(map_reqwest)?;
        self.decode(resp).await
    }

    /// `PUT /v1/marks`.
    pub async fn put_mark(&self, handle: &str, status: MarkStatus) -> Result<ContactMark> {
        let url = self.v1("marks")?;
        let body = PutMarkRequest {
            handle: handle.to_string(),
            status,
        };
        let resp = self
            .authed(self.http.put(url).json(&body))
            .send()
            .await
            .map_err(map_reqwest)?;
        self.decode(resp).await
    }

    pub async fn sync(&self, query: &SyncQuery) -> Result<SyncResponse> {
        let wait = query.effective_wait_secs();
        let timeout = std::time::Duration::from_secs(u64::from(wait) + 10);
        let mut url = self.v1("sync")?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("cursor", &query.cursor.to_string());
            if let Some(ref epoch) = query.epoch {
                q.append_pair("epoch", epoch);
            }
            if let Some(w) = query.wait {
                q.append_pair("wait", &w.to_string());
            }
            if let Some(limit) = query.limit {
                q.append_pair("limit", &limit.to_string());
            }
        }
        let req = self.authed(self.http.get(url)).timeout(timeout);
        let resp = req.send().await.map_err(map_reqwest)?;
        self.decode(resp).await
    }

    /// Download an attachment by id into a temp file; returns the local path.
    ///
    /// `message_guid` helps resolve stale attachment UUIDs: the server may accept
    /// `?message=`, and if that still 404s (old tmd / tmd.db drift), this client
    /// retries `at_0_{message_guid}`… which modern macOS Messages uses.
    pub async fn download_attachment(
        &self,
        id: &str,
        message_guid: Option<&str>,
    ) -> Result<std::path::PathBuf> {
        match self.download_attachment_once(id, message_guid).await {
            Ok(path) => Ok(path),
            Err(err) if is_not_found(&err) => {
                let Some(msg) = message_guid.map(str::trim).filter(|s| !s.is_empty()) else {
                    return Err(err);
                };
                for index in 0..8 {
                    let alt = format!("at_{index}_{msg}");
                    if alt == id {
                        continue;
                    }
                    if let Ok(path) = self.download_attachment_once(&alt, None).await {
                        return Ok(path);
                    }
                }
                Err(err)
            }
            Err(err) => Err(err),
        }
    }

    async fn download_attachment_once(
        &self,
        id: &str,
        message_guid: Option<&str>,
    ) -> Result<std::path::PathBuf> {
        let encoded = urlencoding_path_segment(id);
        let mut url = self.v1(&format!("attachments/{encoded}"))?;
        if let Some(msg) = message_guid.map(str::trim).filter(|s| !s.is_empty()) {
            url.query_pairs_mut().append_pair("message", msg);
        }
        let req = self
            .with_bearer(self.http.get(url))
            .timeout(std::time::Duration::from_secs(120));
        let resp = req.send().await.map_err(map_reqwest)?;
        let status = resp.status();
        if !status.is_success() {
            let bytes = resp.bytes().await.map_err(map_reqwest)?;
            return Err(self.api_error(status, &bytes));
        }
        let headers = resp.headers().clone();
        let bytes = resp.bytes().await.map_err(map_reqwest)?;
        let name = content_disposition_filename(&headers).unwrap_or_else(|| {
            let safe: String = id
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect();
            format!("tm-{safe}")
        });
        let path = std::env::temp_dir().join(format!("tm-att-{name}"));
        std::fs::write(&path, &bytes)
            .map_err(|e| ClientError::Network(format!("write attachment: {e}")))?;
        Ok(path)
    }

    /// Upload a local file to the Mac staging area; returns staging `id`.
    pub async fn upload_attachment(&self, path: &std::path::Path) -> Result<String> {
        let bytes =
            std::fs::read(path).map_err(|e| ClientError::Network(format!("read file: {e}")))?;
        if bytes.len() > tm_proto::MAX_ATTACHMENT_BYTES {
            return Err(ClientError::Network("file too large (max 25 MiB)".into()));
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "upload.bin".into());
        tracing::info!(
            path = %path.display(),
            name = %name,
            bytes = bytes.len(),
            "upload_attachment: posting"
        );
        let url = self.v1("attachments")?;
        let req = self
            .with_bearer(self.http.post(url))
            .header("x-filename", &name)
            .header(CONTENT_TYPE, "application/octet-stream")
            .timeout(std::time::Duration::from_secs(120))
            .body(bytes);
        let resp = req.send().await.map_err(map_reqwest)?;
        let status = resp.status();
        #[derive(serde::Deserialize)]
        struct Uploaded {
            id: String,
        }
        let uploaded: Uploaded = self.decode(resp).await.map_err(|e| {
            tracing::warn!(%status, error = %e, "upload_attachment: decode/HTTP failed");
            e
        })?;
        tracing::info!(id = %uploaded.id, %status, "upload_attachment: ok");
        Ok(uploaded.id)
    }

    /// Upload then enqueue a file send to an existing chat.
    pub async fn upload_and_send_file(
        &self,
        chat_guid: &str,
        path: &std::path::Path,
    ) -> Result<OutboxItem> {
        tracing::info!(
            chat_guid = %chat_guid,
            path = %path.display(),
            exists = path.is_file(),
            "upload_and_send_file: start"
        );
        if let Ok(info) = self.info().await {
            tracing::info!(
                server = %info.name,
                version = %info.version,
                protocol = info.protocol,
                "upload_and_send_file: server info"
            );
        }
        let attachment_id = self.upload_attachment(path).await.map_err(|e| {
            tracing::warn!(error = %e, "upload_and_send_file: upload failed");
            e
        })?;
        let client_id = uuid_v4_simple();
        let body = SendRequest {
            client_id: client_id.clone(),
            chat_guid: Some(chat_guid.to_string()),
            to: None,
            text: String::new(),
            attachment_id: Some(attachment_id.clone()),
            require_approval: false,
            send_at_ms: None,
        };
        tracing::info!(
            %client_id,
            %attachment_id,
            chat_guid = %chat_guid,
            "upload_and_send_file: enqueueing send"
        );
        let queued = self.send(&body).await.map_err(|e| {
            tracing::warn!(%client_id, error = %e, "upload_and_send_file: enqueue failed");
            e
        })?;
        tracing::info!(
            %client_id,
            state = ?queued.state,
            error = ?queued.error,
            "upload_and_send_file: queued; awaiting outbox"
        );
        // Wait briefly for AppleScript so callers don't toast "sent" on a silent fail.
        self.await_outbox_outcome(&client_id, queued).await
    }

    async fn await_outbox_outcome(
        &self,
        client_id: &str,
        initial: OutboxItem,
    ) -> Result<OutboxItem> {
        use tm_proto::OutboxState;
        let mut item = initial;
        for attempt in 0..50 {
            tracing::debug!(
                %client_id,
                attempt,
                state = ?item.state,
                error = ?item.error,
                chat_guid = ?item.chat_guid,
                attachment_path = ?item.attachment_path,
                "await_outbox_outcome: poll"
            );
            match item.state {
                OutboxState::Sent | OutboxState::Confirmed => {
                    tracing::info!(%client_id, state = ?item.state, "await_outbox_outcome: success");
                    return Ok(item);
                }
                OutboxState::Failed => {
                    let reason = item
                        .error
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "Messages did not accept the attachment".into());
                    tracing::warn!(
                        %client_id,
                        %reason,
                        chat_guid = ?item.chat_guid,
                        attachment_path = ?item.attachment_path,
                        "await_outbox_outcome: failed"
                    );
                    // Not a transport failure — keep the Messages reason intact for the toast.
                    return Err(ClientError::Api(tm_proto::ApiError::new(
                        tm_proto::ErrorCode::BadRequest,
                        reason,
                    )));
                }
                OutboxState::Queued | OutboxState::Sending | OutboxState::AgentPending => {}
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            // Poll errors are soft: the send is already queued on the Mac.
            match self.outbox(client_id).await {
                Ok(Some(next)) => item = next,
                Ok(None) => {
                    tracing::warn!(%client_id, "await_outbox_outcome: outbox item disappeared");
                    break;
                }
                Err(err) => {
                    tracing::debug!(%client_id, error = %err, "await_outbox_outcome: poll err");
                    continue;
                }
            }
        }
        tracing::warn!(
            %client_id,
            state = ?item.state,
            error = ?item.error,
            "await_outbox_outcome: timed out still pending"
        );
        Ok(item)
    }

    pub async fn send(&self, body: &SendRequest) -> Result<OutboxItem> {
        let url = self.v1("messages")?;
        let req = self.authed(self.http.post(url).json(body));
        let resp = req.send().await.map_err(map_reqwest)?;
        let status = resp.status();
        let retry_after = retry_after_ms(resp.headers());
        if status == StatusCode::OK || status == StatusCode::ACCEPTED {
            self.decode(resp).await
        } else {
            let bytes = resp.bytes().await.map_err(map_reqwest)?;
            Err(apply_retry_after(
                self.api_error(status, &bytes),
                retry_after,
            ))
        }
    }

    pub async fn outbox(&self, client_id: &str) -> Result<Option<OutboxItem>> {
        let encoded = urlencoding_path_segment(client_id);
        let url = self.v1(&format!("outbox/{encoded}"))?;
        let req = self.authed(self.http.get(url));
        let resp = req.send().await.map_err(map_reqwest)?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        Ok(Some(self.decode(resp).await?))
    }

    /// List `agent_pending` outbox items awaiting human approval.
    pub async fn agent_pending(&self) -> Result<Vec<OutboxItem>> {
        let url = self.v1("agent/pending")?;
        let req = self.authed(self.http.get(url));
        let resp = req.send().await.map_err(map_reqwest)?;
        #[derive(serde::Deserialize)]
        struct PendingPage {
            pending: Vec<OutboxItem>,
        }
        let page: PendingPage = self.decode(resp).await?;
        Ok(page.pending)
    }

    pub async fn approve_agent_pending(&self, client_id: &str) -> Result<OutboxItem> {
        let encoded = urlencoding_path_segment(client_id);
        let url = self.v1(&format!("agent/pending/{encoded}/approve"))?;
        let req = self.authed(self.http.post(url));
        let resp = req.send().await.map_err(map_reqwest)?;
        self.decode(resp).await
    }

    pub async fn reject_agent_pending(&self, client_id: &str) -> Result<OutboxItem> {
        let encoded = urlencoding_path_segment(client_id);
        let url = self.v1(&format!("agent/pending/{encoded}/reject"))?;
        let req = self.authed(self.http.post(url));
        let resp = req.send().await.map_err(map_reqwest)?;
        self.decode(resp).await
    }

    pub async fn capabilities_doc(&self) -> Result<serde_json::Value> {
        let url = self.v1("capabilities")?;
        let req = self.authed(self.http.get(url));
        let resp = req.send().await.map_err(map_reqwest)?;
        self.decode(resp).await
    }

    pub async fn help_doc(&self) -> Result<serde_json::Value> {
        let url = self.v1("help")?;
        // Public, but still fine with bearer.
        let req = self.http.get(url);
        let resp = req.send().await.map_err(map_reqwest)?;
        self.decode(resp).await
    }

    pub async fn devices(&self) -> Result<DevicesResponse> {
        let url = self.v1("devices")?;
        let req = self.authed(self.http.get(url));
        let resp = req.send().await.map_err(map_reqwest)?;
        self.decode(resp).await
    }

    pub async fn revoke_device(&self, id: &str) -> Result<()> {
        let encoded = urlencoding_path_segment(id);
        let url = self.v1(&format!("devices/{encoded}"))?;
        let req = self.authed(self.http.delete(url));
        let resp = req.send().await.map_err(map_reqwest)?;
        let status = resp.status();
        if status.is_success() {
            Ok(())
        } else {
            let bytes = resp.bytes().await.map_err(map_reqwest)?;
            Err(self.api_error(status, &bytes))
        }
    }

    pub fn check_protocol(info: &Info) -> Result<()> {
        if info.protocol != PROTOCOL_VERSION {
            return Err(ClientError::ProtocolMismatch {
                server: info.protocol,
                client: PROTOCOL_VERSION,
            });
        }
        Ok(())
    }

    pub fn base_url(&self) -> &Url {
        &self.base
    }
}

fn map_reqwest(err: reqwest::Error) -> ClientError {
    if err.is_timeout() {
        ClientError::Timeout
    } else {
        ClientError::Network(err.to_string())
    }
}

/// Percent-encode one URL path segment. Space is `%20` (never `+`).
fn urlencoding_path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                out.push('%');
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0x0f) as usize] as char);
            }
        }
    }
    out
}

fn uuid_v4_simple() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("tm-att-{nanos:x}")
}

fn content_disposition_filename(headers: &reqwest::header::HeaderMap) -> Option<String> {
    let value = headers
        .get(reqwest::header::CONTENT_DISPOSITION)?
        .to_str()
        .ok()?;
    // attachment; filename="foo.jpg"
    for part in value.split(';') {
        let part = part.trim();
        if let Some(rest) = part.strip_prefix("filename=") {
            let name = rest.trim().trim_matches('"');
            if !name.is_empty() {
                return Some(name.to_string());
            }
        }
    }
    None
}

fn retry_after_ms(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    let secs: u64 = value.parse().ok()?;
    Some(secs.saturating_mul(1000))
}

fn apply_retry_after(mut err: ClientError, retry_after: Option<u64>) -> ClientError {
    if let (ClientError::Api(api), Some(ms)) = (&mut err, retry_after) {
        if api.error.retry_after_ms.is_none() {
            api.error.retry_after_ms = Some(ms);
        }
    }
    err
}

fn is_not_found(err: &ClientError) -> bool {
    matches!(
        err,
        ClientError::Api(api) if api.code() == ErrorCode::NotFound
    )
}

/// `false` only when the info document says `"ready": false`.
/// A missing field means an older/third-party server that has no startup gate
/// (protocol: absent == ready), so it is treated as ready.
pub(crate) fn info_body_ready(bytes: &[u8]) -> bool {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return true;
    };
    !matches!(value.get("ready"), Some(serde_json::Value::Bool(false)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_segment_encodes_space_as_percent20() {
        let encoded = urlencoding_path_segment("a b/c+d");
        assert_eq!(encoded, "a%20b%2Fc%2Bd");
        assert!(!encoded.contains('+'));
        assert!(!encoded.contains(' '));
    }

    #[test]
    fn readiness_only_false_means_not_ready() {
        assert!(info_body_ready(br#"{"ready":true}"#));
        assert!(!info_body_ready(br#"{"ready":false}"#));
        assert!(info_body_ready(br#"{"name":"x"}"#));
        assert!(info_body_ready(br#"{"ready":null}"#));
    }

    #[test]
    fn retry_after_header_is_seconds() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(RETRY_AFTER, "2".parse().unwrap());
        assert_eq!(retry_after_ms(&headers), Some(2000));
    }
}
