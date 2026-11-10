//! Pairing link and QR output.

use chrono::{TimeZone, Utc};
use qrcode::render::unicode;
use qrcode::QrCode;
use tm_proto::TmLink;

pub struct PairingDisplay {
    pub link: String,
    pub connect_cmd: String,
    pub expires_ms: i64,
}

pub fn build_pairing_display(
    host: &str,
    port: u16,
    tls: bool,
    code: &str,
    expires_ms: i64,
) -> PairingDisplay {
    let mut link = TmLink::new(host, port);
    link.tls = tls;
    let link = link.with_code(code).ok();
    let link_str = link
        .as_ref()
        .map(|l| l.to_string())
        .unwrap_or_else(|| format!("tm://{host}:{port}?code={code}"));
    PairingDisplay {
        connect_cmd: format!("tm connect '{link_str}'"),
        link: link_str,
        expires_ms,
    }
}

pub fn print_pairing_block(display: &PairingDisplay, json: bool) {
    if json {
        return;
    }
    let exp = Utc
        .timestamp_millis_opt(display.expires_ms)
        .single()
        .map(|t| t.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|| display.expires_ms.to_string());
    println!();
    println!("Copy on the client:");
    println!("  {}", display.connect_cmd);
    println!("Expires: {exp}");
    println!();
    print_qr(&display.link);
    println!();
    println!("More devices: tmd pair");
}

pub fn print_qr(data: &str) {
    let Ok(code) = QrCode::new(data.as_bytes()) else {
        return;
    };
    let image = code
        .render::<unicode::Dense1x2>()
        .dark_color(unicode::Dense1x2::Dark)
        .light_color(unicode::Dense1x2::Light)
        .build();
    println!("{image}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_and_connect_command() {
        let d = build_pairing_display("host.ts.net", 7878, false, "ABCD-EFGH", 1_700_000_000_000);
        assert!(d.link.contains("ABCD-EFGH"));
        assert!(d.connect_cmd.starts_with("tm connect "));
    }

    #[test]
    fn tls_link_uses_tms() {
        let d = build_pairing_display("h", 443, true, "0000-1111", 0);
        assert!(d.link.starts_with("tms://"));
    }
}
