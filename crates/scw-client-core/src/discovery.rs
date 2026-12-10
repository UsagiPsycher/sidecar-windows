//! Finds hosts on the local network over mDNS / DNS-SD.

use std::net::IpAddr;

use mdns_sd::{ServiceDaemon, ServiceEvent};
use scw_proto::SERVICE_TYPE;

use serde::Serialize;
use tokio::sync::mpsc;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HostInfo {
    /// DNS-SD full name, unique on the network. Used as the key in the UI list.
    pub fullname: String,
    /// Human-readable name (the Mac's computer name).
    pub name: String,
    /// Stable host id from the TXT record, if present.
    pub host_id: Option<String>,
    pub addresses: Vec<IpAddr>,
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DiscoveryEvent {
    Found(HostInfo),
    Lost { fullname: String },
}

/// Browses until the returned daemon is shut down or dropped.
pub fn browse() -> Result<(ServiceDaemon, mpsc::UnboundedReceiver<DiscoveryEvent>), mdns_sd::Error> {
    let daemon = ServiceDaemon::new()?;
    let receiver = daemon.browse(SERVICE_TYPE)?;
    let (tx, rx) = mpsc::unbounded_channel();
    std::thread::Builder::new()
        .name("scw-mdns".into())
        .spawn(move || {
            while let Ok(event) = receiver.recv() {
                let out = match event {
                    ServiceEvent::ServiceResolved(info) => {
                        let fullname = info.get_fullname().to_string();
                        let name = mdns_sd::instance_name_unescaped(&fullname);
                        let mut addresses: Vec<IpAddr> = info.get_addresses().iter().map(|a| a.to_ip_addr()).collect();
                        // IPv4 first: link-local IPv6 needs a scope id that a plain IpAddr loses.
                        addresses.sort_by_key(|a| !a.is_ipv4());
                        DiscoveryEvent::Found(HostInfo {
                            fullname,
                            name,
                            host_id: info.get_property_val_str("id").map(str::to_string),
                            addresses,
                            port: info.get_port(),
                        })
                    }
                    ServiceEvent::ServiceRemoved(_, fullname) => DiscoveryEvent::Lost { fullname },
                    _ => continue,
                };
                if tx.send(out).is_err() {
                    break;
                }
            }
        })
        .expect("spawn mdns thread");
    Ok((daemon, rx))
}
