//! HTTP client for the tm-proto API.

use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};
use reqwest::{Client as HttpClient, StatusCode};
use tm_proto::{
    ApiError, ChatsPage, DevicesResponse, Info, MessagesPage, PairRequest, PairResponse,
    SendRequest, SyncQuery, SyncResponse, PROTOCOL_VERSION,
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
        if let Some(ref token) = self.token {
            req = req.header(AUTHORIZATION, format!("Bearer {token}"));
        }
        req
    }

    async fn decode<T: serde::de::DeserializeOwned>(&self, resp: reqwest::Response) -> Result<T> {
        let status = resp.status();
        let bytes = resp.bytes().await.map_err(map_reqwest)?;
        if status.is_success() {
            serde_json::from_slice(&bytes).map_err(|e| ClientError::Decode(e.to_string()))
        } else {
            Err(self.api_error(status, &bytes))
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
        let url = self.v1("info")?;
        let req = self.authed(self.http.get(url));
        let resp = req.send().await.map_err(map_reqwest)?;
        self.decode(resp).await
    }

    pub async fn pair(&self, body: &PairRequest) -> Result<PairResponse> {
        let url = self.v1("pair")?;
        let req = self.http.post(url).json(body);
        let resp = req.send().await.map_err(map_reqwest)?;
        self.decode(resp).await
    }

    pub async fn chats(&self, limit: u32, before: Option<i64>) -> Result<ChatsPage> {
        let mut url = self.v1("chats")?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("limit", &limit.to_string());
            if let Some(b) = before {
                q.append_pair("before", &b.to_string());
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

    pub async fn send(&self, body: &SendRequest) -> Result<OutboxItem> {
        let url = self.v1("messages")?;
        let req = self.authed(self.http.post(url).json(body));
        let resp = req.send().await.map_err(map_reqwest)?;
        let status = resp.status();
        if status == StatusCode::OK || status == StatusCode::ACCEPTED {
            self.decode(resp).await
        } else {
            let bytes = resp.bytes().await.map_err(map_reqwest)?;
            Err(self.api_error(status, &bytes))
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

fn urlencoding_path_segment(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}
