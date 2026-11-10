//! Minimal HTTP/1.1 client for localhost probes.

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

/// `GET http://127.0.0.1:<port><path>` with a deadline.
pub async fn http_get(
    host: &str,
    port: u16,
    path: &str,
    limit: Duration,
) -> anyhow::Result<(u16, String)> {
    let addr = format!("{host}:{port}");
    let connect = timeout(limit, TcpStream::connect(&addr)).await??;
    let mut stream = connect;
    let req = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    timeout(limit, stream.write_all(req.as_bytes())).await??;
    let mut buf = Vec::new();
    timeout(limit, stream.read_to_end(&mut buf)).await??;
    if buf.len() > 64 * 1024 {
        buf.truncate(64 * 1024);
    }
    let text = String::from_utf8_lossy(&buf);
    parse_http_response(&text)
}

fn parse_http_response(raw: &str) -> anyhow::Result<(u16, String)> {
    let (head, body) = raw
        .split_once("\r\n\r\n")
        .or_else(|| raw.split_once("\n\n"))
        .ok_or_else(|| anyhow::anyhow!("malformed HTTP response"))?;
    let status_line = head
        .lines()
        .next()
        .ok_or_else(|| anyhow::anyhow!("empty response"))?;
    let code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .ok_or_else(|| anyhow::anyhow!("bad status line"))?;
    Ok((code, body.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_status_and_body() {
        let raw = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}";
        let (code, body) = parse_http_response(raw).unwrap();
        assert_eq!(code, 200);
        assert_eq!(body, "{}");
    }
}
