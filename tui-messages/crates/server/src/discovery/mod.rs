//! mDNS / LAN discovery and Tailscale helpers.

mod advertise;
mod bind;
mod link;
mod tailscale;

pub use advertise::{advertise, AdvertiseHandle};
pub use bind::{decide_binds, discovery_lan_ip, BindPlan, LinkHostKind};
pub use link::{link_host, link_port};
pub use tailscale::{parse_tailscale_status, tailscale_info, TailscaleInfo};
