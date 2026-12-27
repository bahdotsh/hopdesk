//! Finding devices on this network by DNS-SD, and being found.
//!
//! A record is an unsigned answer from anyone on the network. It says only
//! where to connect, and what the device there calls itself; the stream's
//! preamble proves who is there.

use std::net::SocketAddr;
use std::sync::Arc;

use hopdesk_core::wire::Os;
use mdns_sd::{ScopedIp, ServiceDaemon, ServiceEvent, ServiceInfo};
use sha2::{Digest, Sha256};

use crate::lan::{Card, Inner, PeerEntry, FOUND};

const SERVICE_TYPE: &str = "_offlineprotocol._tcp.local.";
/// What hopdesk adds to the record, which other apps on the SDK have too. A
/// record without a name is not hopdesk's, or is from 0.3.0 or before.
const NAME: &str = "hopname";
const OS: &str = "hopos";

pub(crate) struct Discovery {
    daemon: ServiceDaemon,
    name: String,
}

/// A short digest, not the address itself, which the record already carries.
fn instance(address: &str) -> String {
    let digest = Sha256::digest(address.as_bytes());
    let hex: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    format!("op-{hex}")
}

/// Addresses in the order to try them: this network's IPv4, then IPv6 that
/// needs no router, then the rest.
fn entries(
    port: u16,
    expected: &str,
    ips: impl IntoIterator<Item = (SocketAddr, u32)>,
) -> Vec<PeerEntry> {
    let mut found: Vec<(u8, SocketAddr)> = Vec::new();
    for (at, scope) in ips {
        let at = match at {
            SocketAddr::V4(v4) => {
                let ip = *v4.ip();
                if ip.is_loopback() || ip.is_unspecified() {
                    continue;
                }
                let rank = if ip.is_private() { 0 } else { 2 };
                (rank, SocketAddr::new(ip.into(), port))
            }
            SocketAddr::V6(v6) => {
                let ip = *v6.ip();
                if ip.is_loopback() || ip.is_unspecified() {
                    continue;
                }
                let local = ip.is_unicast_link_local();
                if local && scope == 0 {
                    continue; // there is no telling which interface it is on
                }
                let mut at = v6;
                at.set_port(port);
                at.set_scope_id(if local { scope } else { 0 });
                (if local { 1 } else { 3 }, at.into())
            }
        };
        if !found.contains(&at) {
            found.push(at);
        }
    }
    found.sort_by_key(|(rank, at)| (*rank, *at));
    found.into_iter().map(|(_, at)| PeerEntry { at, expected: Some(expected.to_owned()) }).collect()
}

impl Discovery {
    pub(crate) fn start(
        me: &str,
        card: &Card,
        port: u16,
        lan: Arc<Inner>,
    ) -> mdns_sd::Result<Discovery> {
        let daemon = ServiceDaemon::new()?;
        let label = instance(me);
        // The daemon follows this computer's addresses as they change.
        let info = ServiceInfo::new(
            SERVICE_TYPE,
            &label,
            &format!("{label}.local."),
            "",
            port,
            &[("txtvers", "1"), ("addr", me), (NAME, &card.name), (OS, card.os.name())][..],
        )?
        .enable_addr_auto();
        let name = info.get_fullname().to_owned();
        daemon.register(info)?;
        let found = daemon.browse(SERVICE_TYPE)?;
        std::thread::Builder::new()
            .name("discovery".into())
            .spawn(move || {
                while let Ok(event) = found.recv() {
                    match event {
                        ServiceEvent::ServiceResolved(info) => {
                            // `sid` marks a service on the device, not the device.
                            if info.get_property("sid").is_some() {
                                continue;
                            }
                            let Some(address) =
                                info.get_property_val_str("addr").filter(|a| a.starts_with("off1"))
                            else {
                                continue;
                            };
                            if let Some(name) = info.get_property_val_str(NAME) {
                                let os = info.get_property_val_str(OS).and_then(Os::from_name);
                                lan.named(address, name, os);
                            }
                            let ips = info.get_addresses().iter().map(|ip| {
                                let scope = match ip {
                                    ScopedIp::V6(v6) => v6.scope_id().index,
                                    _ => 0,
                                };
                                (SocketAddr::new(ip.to_ip_addr(), 0), scope)
                            });
                            lan.connect_to(
                                format!("{FOUND}{}", info.get_fullname()),
                                entries(info.get_port(), address, ips),
                            );
                        }
                        ServiceEvent::ServiceRemoved(_, name) => {
                            lan.retire(&format!("{FOUND}{name}"));
                        }
                        _ => {}
                    }
                }
            })
            .map_err(|e| mdns_sd::Error::Msg(e.to_string()))?;
        Ok(Discovery { daemon, name })
    }

    /// Says goodbye, so other devices stop looking here at once.
    pub(crate) fn stop(self) {
        let wait = std::time::Duration::from_millis(300);
        if let Ok(gone) = self.daemon.unregister(&self.name) {
            let _ = gone.recv_timeout(wait);
        }
        if let Ok(down) = self.daemon.shutdown() {
            let _ = down.recv_timeout(wait);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_names_the_same_instance_as_the_python_version() {
        // hashlib.sha256(b"off1test").hexdigest()[:16]
        assert_eq!(instance("off1test"), format!("op-{}", OFF1TEST));
    }
    const OFF1TEST: &str = include_str!("../tests/instance.txt").trim_ascii();

    #[test]
    fn this_networks_addresses_come_first_and_unusable_ones_are_left_out() {
        let at = |text: &str| SocketAddr::new(text.parse().unwrap(), 0);
        let ips = [
            (at("2001:db8::1"), 0),
            (at("fe80::1"), 0),
            (at("fe80::1"), 7),
            (at("8.8.8.8"), 0),
            (at("127.0.0.1"), 0),
            (at("192.168.1.5"), 0),
        ];
        let got: Vec<String> = entries(9, "off1x", ips).iter().map(|e| e.at.to_string()).collect();
        assert_eq!(got, ["192.168.1.5:9", "[fe80::1%7]:9", "8.8.8.8:9", "[2001:db8::1]:9"]);
    }
}
