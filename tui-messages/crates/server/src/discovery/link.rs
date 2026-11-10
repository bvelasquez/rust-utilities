//! Pairing link hostname selection.

use std::path::PathBuf;

use tm_proto::DEFAULT_PORT;

use crate::agent_install::plist_args_port;
use crate::config::LAUNCH_AGENT_LABEL;

use super::{discovery_lan_ip, tailscale_info};

/// Hostname for `tm://` links: Tailscale DNS, else tailnet IP, else LAN, else `.local`.
pub fn link_host() -> String {
    if let Some(ts) = tailscale_info() {
        if let Some(dns) = ts.dns_name {
            return dns;
        }
        if let Some(ip) = ts.ip4 {
            return ip.to_string();
        }
    }
    if let Some(lan) = discovery_lan_ip() {
        return lan;
    }
    bonjour_hostname()
}

/// Port from the running LaunchAgent plist, else default.
pub fn link_port() -> u16 {
    plist_args_port(&launch_agent_plist_path()).unwrap_or(DEFAULT_PORT)
}

fn launch_agent_plist_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Library/LaunchAgents")
        .join(format!("{LAUNCH_AGENT_LABEL}.plist"))
}

fn bonjour_hostname() -> String {
    let host = hostname::get().unwrap_or_else(|_| "localhost".to_string());
    format!("{host}.local")
}

mod hostname {
    pub(crate) fn get() -> std::io::Result<String> {
        #[cfg(unix)]
        {
            let mut buf = vec![0_u8; 256];
            let rc = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut _, buf.len()) };
            if rc != 0 {
                return Err(std::io::Error::last_os_error());
            }
            let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            Ok(String::from_utf8_lossy(&buf[..len]).into_owned())
        }
        #[cfg(not(unix))]
        {
            Ok("localhost".to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_port_when_no_plist() {
        let p = plist_args_port(&PathBuf::from("/nonexistent/x.plist"));
        assert_eq!(p, None);
    }
}
