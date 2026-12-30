//! Finding devices on this network by DNS-SD, and being found.
//!
//! A record is an answer from anyone on the network. It says only where to
//! connect; the stream's preamble proves who is there. What the device there
//! calls itself is signed, so that no other device can rename it.

use std::net::SocketAddr;
use std::sync::Arc;

use base64::prelude::{Engine, BASE64_URL_SAFE_NO_PAD};
use hopdesk_core::wire::Os;
use mdns_sd::{ResolvedService, ScopedIp, ServiceDaemon, ServiceEvent, ServiceInfo};
use offline_protocol_mls::verify_identity_assertion;
use sha2::{Digest, Sha256};

use crate::lan::{Card, Inner, PeerEntry, FOUND};

const SERVICE_TYPE: &str = "_offlineprotocol._tcp.local.";
/// What hopdesk adds to the record, which other apps on the SDK have too. A
/// record without a name is not hopdesk's, or is from 0.3.0 or before.
const NAME: &str = "hopname";
const OS: &str = "hopos";
const PROOF: &str = "hopproof";
/// A key and a signature, with which the proof starts. What was signed follows,
/// and is left out of the record, which says it already.
const KEY_AND_SIGNATURE: usize = 96;
/// So many addresses of one device are tried. A record may have any number of
/// them, and each can take seconds.
const MAX_ADDRESSES: usize = 8;

pub(crate) struct Discovery {
    daemon: ServiceDaemon,
    name: String,
}

/// The words that a device signs. They start with what they are for, as the
/// same key signs other things. The length says where the system ends, for a
/// name may have any character in it.
fn words(name: &str, os: &str) -> Vec<u8> {
    format!("hopdesk name 1\n{}\n{os}\n{name}", os.len()).into_bytes()
}

/// What proves that this device calls itself `name`. `proof` signs.
pub(crate) fn sign(
    name: &str,
    os: Os,
    proof: impl FnOnce(&[u8]) -> Option<Vec<u8>>,
) -> Option<String> {
    let proof = proof(&words(name, os.name()))?;
    Some(BASE64_URL_SAFE_NO_PAD.encode(proof.get(..KEY_AND_SIGNATURE)?))
}

/// Whether the device at `address` says that this is its name and system.
pub(crate) fn is_signed(address: &str, name: &str, os: &str, proof: &str) -> bool {
    let Ok(mut proof) = BASE64_URL_SAFE_NO_PAD.decode(proof) else { return false };
    if proof.len() != KEY_AND_SIGNATURE {
        return false;
    }
    proof.extend(words(name, os));
    verify_identity_assertion(&proof).is_ok_and(|proven| proven.to_string() == address)
}

/// A short digest, not the address itself, which the record already carries.
fn instance(address: &str) -> String {
    let digest = Sha256::digest(address.as_bytes());
    let hex: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    format!("op-{hex}")
}

/// Addresses in the order to try them: this network's IPv4, then IPv6 that
/// needs no router, then the rest. The first few only.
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
    found.truncate(MAX_ADDRESSES);
    found.into_iter().map(|(_, at)| PeerEntry { at, expected: Some(expected.to_owned()) }).collect()
}

/// What this device publishes.
fn record(me: &str, card: &Card, port: u16) -> mdns_sd::Result<ServiceInfo> {
    let label = instance(me);
    // The daemon follows this computer's addresses as they change.
    let info = ServiceInfo::new(
        SERVICE_TYPE,
        &label,
        &format!("{label}.local."),
        "",
        port,
        &[
            ("txtvers", "1"),
            ("addr", me),
            (NAME, &card.name),
            (OS, card.os.name()),
            (PROOF, &card.proof),
        ][..],
    )?;
    Ok(info.enable_addr_auto())
}

/// The name and system in a record, if the device at `address` signed them.
fn named<'a>(info: &'a ResolvedService, address: &str) -> Option<(&'a str, Option<Os>)> {
    let said = |key| info.get_property_val_str(key).unwrap_or_default();
    let (name, os) = (said(NAME), said(OS));
    is_signed(address, name, os, said(PROOF)).then(|| (name, Os::from_name(os)))
}

impl Discovery {
    pub(crate) fn start(
        me: &str,
        card: &Card,
        port: u16,
        lan: Arc<Inner>,
    ) -> mdns_sd::Result<Discovery> {
        let daemon = ServiceDaemon::new()?;
        let info = record(me, card, port)?;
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
                            if let Some((name, os)) = named(&info, address) {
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

/// What another device reads in the record of the one at `me`.
#[cfg(test)]
pub(crate) fn read_back(me: &str, card: &Card) -> Option<(String, Option<Os>)> {
    let info = record(me, card, 1).unwrap().as_resolved_service();
    let address = info.get_property_val_str("addr").unwrap();
    // Longer ones do not fit in a record, and would be cut.
    for property in info.txt_properties.iter() {
        assert!(property.key().len() + 1 + property.val_str().len() <= 255, "{property}");
    }
    named(&info, address).map(|(name, os)| (name.to_owned(), os))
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

    #[test]
    fn of_many_addresses_only_the_first_few_are_tried() {
        let far = (0..200).map(|n| SocketAddr::from(([8, 8, 8, n], 0)));
        let ips = far.chain([SocketAddr::from(([192, 168, 1, 5], 0))]).map(|at| (at, 0));
        let got = entries(9, "off1x", ips);
        assert_eq!(got.len(), MAX_ADDRESSES);
        assert_eq!(got[0].at, SocketAddr::from(([192, 168, 1, 5], 9)));
    }
}
