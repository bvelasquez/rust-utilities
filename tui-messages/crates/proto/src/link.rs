//! `tm://` connect links: `tm://host[:port][?code=XXXX-XXXX]`.
//!
//! `tms://` is the same with TLS. For convenience [`TmLink::parse`] also
//! accepts bare `host[:port]`, `http://host:port` and `https://host[:port]`.

use std::fmt;

use crate::DEFAULT_PORT;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TmLink {
    pub host: String,
    pub port: u16,
    /// Use https instead of http.
    pub tls: bool,
    /// Pairing code, canonicalized (`XXXX-XXXX`) when present.
    pub code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    #[error("empty address")]
    Empty,
    #[error("invalid host")]
    InvalidHost,
    #[error("invalid port")]
    InvalidPort,
    #[error("invalid pairing code")]
    InvalidCode,
}

impl TmLink {
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
            tls: false,
            code: None,
        }
    }

    pub fn with_code(mut self, code: &str) -> Result<Self, LinkError> {
        self.code = Some(crate::pair::normalize_code(code).ok_or(LinkError::InvalidCode)?);
        Ok(self)
    }

    /// Base URL for HTTP calls, e.g. `http://my-mac.tailnet.ts.net:7878`.
    pub fn base_url(&self) -> String {
        let scheme = if self.tls { "https" } else { "http" };
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        format!("{scheme}://{host}:{}", self.port)
    }

    pub fn parse(input: &str) -> Result<Self, LinkError> {
        let s = input.trim();
        if s.is_empty() {
            return Err(LinkError::Empty);
        }
        let (tls, default_port, rest) = if let Some(r) = s.strip_prefix("tm://") {
            (false, DEFAULT_PORT, r)
        } else if let Some(r) = s.strip_prefix("tms://") {
            (true, DEFAULT_PORT, r)
        } else if let Some(r) = s.strip_prefix("http://") {
            (false, DEFAULT_PORT, r)
        } else if let Some(r) = s.strip_prefix("https://") {
            (true, 443, r)
        } else {
            (false, DEFAULT_PORT, s)
        };

        let (authority, query) = match rest.split_once('?') {
            Some((a, q)) => (a, Some(q)),
            None => (rest, None),
        };
        let authority = authority.trim_end_matches('/');
        if authority.is_empty() {
            return Err(LinkError::InvalidHost);
        }

        let (host, port) = split_host_port(authority, default_port)?;

        let mut code = None;
        if let Some(q) = query {
            for pair in q.split('&') {
                if let Some(v) = pair.strip_prefix("code=") {
                    code = Some(crate::pair::normalize_code(v).ok_or(LinkError::InvalidCode)?);
                }
            }
        }

        Ok(Self {
            host,
            port,
            tls,
            code,
        })
    }
}

fn split_host_port(authority: &str, default_port: u16) -> Result<(String, u16), LinkError> {
    if let Some(rest) = authority.strip_prefix('[') {
        // [v6]:port
        let (host, after) = rest.split_once(']').ok_or(LinkError::InvalidHost)?;
        if host.is_empty() {
            return Err(LinkError::InvalidHost);
        }
        let port = match after.strip_prefix(':') {
            Some(p) => p.parse().map_err(|_| LinkError::InvalidPort)?,
            None if after.is_empty() => default_port,
            None => return Err(LinkError::InvalidHost),
        };
        return Ok((host.to_string(), port));
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => {
            if host.is_empty() {
                return Err(LinkError::InvalidHost);
            }
            let port = port.parse().map_err(|_| LinkError::InvalidPort)?;
            Ok((host.to_string(), port))
        }
        Some(_) => Err(LinkError::InvalidHost), // bare v6 without brackets
        None => Ok((authority.to_string(), default_port)),
    }
}

impl fmt::Display for TmLink {
    /// Canonical link form, e.g. `tm://host:7878?code=K7QX-92MF`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scheme = if self.tls { "tms" } else { "tm" };
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        write!(f, "{scheme}://{host}:{}", self.port)?;
        if let Some(code) = &self.code {
            write!(f, "?code={code}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_full_link() {
        let l = TmLink::parse("tm://my-mac.tailnet.ts.net:7878?code=k7qx-92mf").unwrap();
        assert_eq!(l.host, "my-mac.tailnet.ts.net");
        assert_eq!(l.port, 7878);
        assert!(!l.tls);
        assert_eq!(l.code.as_deref(), Some("K7QX-92MF"));
        assert_eq!(
            l.to_string(),
            "tm://my-mac.tailnet.ts.net:7878?code=K7QX-92MF"
        );
        assert_eq!(l.base_url(), "http://my-mac.tailnet.ts.net:7878");
    }

    #[test]
    fn bare_host_uses_default_port() {
        let l = TmLink::parse("my-mac").unwrap();
        assert_eq!((l.host.as_str(), l.port), ("my-mac", DEFAULT_PORT));
        let l = TmLink::parse("100.64.0.1:9000").unwrap();
        assert_eq!((l.host.as_str(), l.port), ("100.64.0.1", 9000));
    }

    #[test]
    fn ipv6_and_tls() {
        let l = TmLink::parse("tms://[fd7a::1]:8443").unwrap();
        assert_eq!(l.host, "fd7a::1");
        assert!(l.tls);
        assert_eq!(l.base_url(), "https://[fd7a::1]:8443");
        assert_eq!(l.to_string(), "tms://[fd7a::1]:8443");
        assert_eq!(TmLink::parse("https://host.ts.net").unwrap().port, 443);
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(TmLink::parse(""), Err(LinkError::Empty));
        assert_eq!(TmLink::parse("tm://"), Err(LinkError::InvalidHost));
        assert_eq!(TmLink::parse("host:notaport"), Err(LinkError::InvalidPort));
        assert_eq!(
            TmLink::parse("tm://h:1?code=zzz"),
            Err(LinkError::InvalidCode)
        );
        assert_eq!(TmLink::parse("fd7a::1"), Err(LinkError::InvalidHost));
    }

    #[test]
    fn display_roundtrip() {
        let l = TmLink::new("h", 7878).with_code("0000 0000").unwrap();
        assert_eq!(TmLink::parse(&l.to_string()).unwrap(), l);
    }
}
