//! mDNS advertisement for the sync server.

use std::collections::HashMap;

use mdns_sd::{ServiceDaemon, ServiceInfo};
use tm_proto::MDNS_SERVICE_TYPE;

/// Keeps the mDNS daemon alive; shuts down on drop.
pub struct AdvertiseHandle {
    daemon: ServiceDaemon,
}

impl Drop for AdvertiseHandle {
    fn drop(&mut self) {
        let _ = self.daemon.shutdown();
    }
}

/// Advertise `_tmd._tcp` with TXT `v=1`, `name`, `id`. Failures are non-fatal.
pub fn advertise(name: &str, server_id: &str, port: u16) -> anyhow::Result<AdvertiseHandle> {
    let daemon = ServiceDaemon::new()?;
    let host = hostname_short();
    let mut properties = HashMap::new();
    properties.insert("v".to_string(), "1".to_string());
    properties.insert("name".to_string(), name.to_string());
    properties.insert("id".to_string(), server_id.to_string());

    let instance = format!("tmd-{server_id}");
    let service = ServiceInfo::new(
        MDNS_SERVICE_TYPE,
        &instance,
        &host,
        "",
        port,
        Some(properties),
    )?
    .enable_addr_auto();

    daemon.register(service)?;
    Ok(AdvertiseHandle { daemon })
}

fn hostname_short() -> String {
    if let Ok(host) = hostname::get() {
        let s = host.to_string_lossy();
        if !s.is_empty() {
            return s.into_owned();
        }
    }
    "tmd".to_string()
}

mod hostname {
    pub(crate) fn get() -> std::io::Result<std::ffi::OsString> {
        #[cfg(unix)]
        {
            let mut buf = vec![0_u8; 256];
            let rc = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut _, buf.len()) };
            if rc != 0 {
                return Err(std::io::Error::last_os_error());
            }
            let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            Ok(std::ffi::OsString::from(
                String::from_utf8_lossy(&buf[..len]).into_owned(),
            ))
        }
        #[cfg(not(unix))]
        {
            Ok(std::ffi::OsString::from("tmd"))
        }
    }
}
