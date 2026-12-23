//! The text a sender gives a recipient so their computer knows where to dial.
//!
//! A handoff code is only an address hint. It grants nothing: the sender still
//! demands proof of an enrolled device key and checks revocation and expiry on
//! every pull. It carries no keys, clip details or relay URL. Whoever pastes a
//! code may have received it from anyone, so decoding treats it as hostile.

use super::journal::RemoteReleaseJournal;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use iroh::EndpointId;
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, SocketAddr};
use thiserror::Error;

const PREFIX: &str = "RFDP1:";
pub const MAX_HANDOFF_CODE_BYTES: usize = 2048;
pub const MAX_HANDOFF_ADDRESSES: usize = 16;

#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum HandoffError {
    #[error("This handoff code is incomplete or damaged. Copy the whole code from the sender and try again.")]
    Malformed,
    #[error("This handoff code was made by a different version of RetakeForge. Update both computers and ask for a new code.")]
    UnsupportedVersion,
    #[error("This handoff code contains a network address that cannot be used. Ask the sender for a new code.")]
    UnusableAddress,
    #[error("This handoff code is from a different sender than the Node ID you entered.")]
    WrongSender,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    node: String,
    release: String,
    epoch: u64,
    endpoint: String,
    addrs: Vec<SocketAddr>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectHandoff {
    pub node_id: String,
    pub release_id: String,
    pub revocation_epoch: u64,
    pub endpoint_id: EndpointId,
    /// Empty when the peers can only meet through a relay they both configured.
    pub addresses: Vec<SocketAddr>,
}

/// Whether an address in a handoff code may be dialled.
///
/// Loopback always means "this computer". On a recipient it would aim traffic at
/// their own local services, so it is allowed only when our own endpoint is bound
/// to loopback, which is how two processes are tested on one machine.
/// IPv4 link-local stays allowed because two laptops joined by a cable without
/// DHCP use it. IPv6 link-local needs an interface number that means nothing on
/// another computer, so it is refused.
pub fn is_dialable(addr: &SocketAddr, allow_loopback: bool) -> bool {
    if addr.port() == 0 {
        return false;
    }
    if addr.ip().is_loopback() {
        return allow_loopback;
    }
    match addr {
        // 0/8 is "this network". 224/3 covers multicast, reserved and broadcast.
        SocketAddr::V4(v4) => (1..224).contains(&v4.ip().octets()[0]),
        SocketAddr::V6(v6) => {
            let ip = v6.ip();
            // `to_ipv4` also catches `::` and mapped addresses, which could
            // otherwise smuggle a refused IPv4 address past the checks above.
            ip.to_ipv4().is_none()
                && !ip.is_multicast()
                && (ip.segments()[0] & 0xffc0) != 0xfe80
                && v6.scope_id() == 0
                && v6.flowinfo() == 0
        }
    }
}

/// Whether an address belongs to a network the user can reasonably call local.
///
/// With no relay in use, settings promise local network transfers only, so both the
/// addresses a sender offers and those a recipient dials are held to this.
/// 100.64/10 is never routed on the public internet. Private overlay networks use it.
pub fn is_local_network(addr: &SocketAddr) -> bool {
    match addr.ip() {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            ip.is_private()
                || ip.is_link_local()
                || ip.is_loopback()
                || (a == 100 && (64..128).contains(&b))
        }
        IpAddr::V6(ip) => ip.is_loopback() || (ip.segments()[0] & 0xfe00) == 0xfc00,
    }
}

/// Keep the addresses a recipient can dial, nearest networks first, within the cap.
pub fn select_addresses(
    addrs: impl IntoIterator<Item = SocketAddr>,
    allow_loopback: bool,
) -> Vec<SocketAddr> {
    let mut addrs: Vec<_> = addrs
        .into_iter()
        .filter(|addr| is_dialable(addr, allow_loopback))
        .collect();
    addrs.sort_by_key(|addr| (!is_local_network(addr), *addr));
    addrs.dedup();
    addrs.truncate(MAX_HANDOFF_ADDRESSES);
    addrs
}

fn is_node_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl DirectHandoff {
    fn validate(&self, allow_loopback: bool) -> Result<(), HandoffError> {
        if !is_node_id(&self.node_id)
            || self.release_id.len() > 64
            || RemoteReleaseJournal::validate_release_id(&self.release_id).is_err()
            || self.revocation_epoch == 0
            || self.addresses.len() > MAX_HANDOFF_ADDRESSES
        {
            return Err(HandoffError::Malformed);
        }
        if !self
            .addresses
            .iter()
            .all(|addr| is_dialable(addr, allow_loopback))
        {
            return Err(HandoffError::UnusableAddress);
        }
        Ok(())
    }

    fn to_code(&self) -> Result<String, HandoffError> {
        let json = serde_json::to_vec(&Wire {
            node: self.node_id.clone(),
            release: self.release_id.clone(),
            epoch: self.revocation_epoch,
            endpoint: self.endpoint_id.to_string(),
            addrs: self.addresses.clone(),
        })
        .map_err(|_| HandoffError::Malformed)?;
        Ok(format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(json)))
    }

    pub fn encode(&self, allow_loopback: bool) -> Result<String, HandoffError> {
        self.validate(allow_loopback)?;
        self.to_code()
    }

    /// `expected_node_id` is what the recipient entered separately when pairing.
    /// The code itself never gets to choose which sender is trusted.
    pub fn decode(
        code: &str,
        expected_node_id: &str,
        allow_loopback: bool,
    ) -> Result<Self, HandoffError> {
        let code = code.trim();
        if code.len() > MAX_HANDOFF_CODE_BYTES {
            return Err(HandoffError::Malformed);
        }
        let Some(body) = code.strip_prefix(PREFIX) else {
            let other_version = code
                .strip_prefix("RFDP")
                .and_then(|rest| rest.split_once(':'))
                .is_some_and(|(v, _)| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()));
            return Err(if other_version {
                HandoffError::UnsupportedVersion
            } else {
                HandoffError::Malformed
            });
        };
        let json = URL_SAFE_NO_PAD
            .decode(body)
            .map_err(|_| HandoffError::Malformed)?;
        let wire: Wire = serde_json::from_slice(&json).map_err(|_| HandoffError::Malformed)?;
        let handoff = Self {
            node_id: wire.node,
            release_id: wire.release,
            revocation_epoch: wire.epoch,
            endpoint_id: wire.endpoint.parse().map_err(|_| HandoffError::Malformed)?,
            addresses: wire.addrs,
        };
        handoff.validate(allow_loopback)?;
        // Every handoff has exactly one spelling, so there is nothing to interpret.
        if handoff.to_code()? != code {
            return Err(HandoffError::Malformed);
        }
        if handoff.node_id != expected_node_id.trim() {
            return Err(HandoffError::WrongSender);
        }
        Ok(handoff)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;
    use serde_json::{json, Value};

    const NODE: &str = "0123456789abcdef0123456789abcdef";

    fn sample() -> DirectHandoff {
        DirectHandoff {
            node_id: NODE.into(),
            release_id: "ab".repeat(16),
            revocation_epoch: 3,
            endpoint_id: SecretKey::from_bytes(&[7; 32]).public(),
            addresses: vec![
                "192.168.50.20:50123".parse().unwrap(),
                "169.254.10.2:50123".parse().unwrap(),
                "[fd00::5]:50123".parse().unwrap(),
            ],
        }
    }

    fn wire(handoff: &DirectHandoff) -> Value {
        let code = handoff.encode(false).unwrap();
        let json = URL_SAFE_NO_PAD.decode(&code[PREFIX.len()..]).unwrap();
        serde_json::from_slice(&json).unwrap()
    }

    fn code_for(json: &str) -> String {
        format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(json))
    }

    fn decode(code: &str) -> Result<DirectHandoff, HandoffError> {
        DirectHandoff::decode(code, NODE, false)
    }

    #[test]
    fn round_trip_carries_only_the_address_hint() {
        let handoff = sample();
        let code = handoff.encode(false).unwrap();
        assert!(code.starts_with(PREFIX) && !code.contains('='));
        assert_eq!(decode(&format!("  {code}\n")).unwrap(), handoff);
        let wire = wire(&handoff);
        let mut keys: Vec<_> = wire.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(keys, ["addrs", "endpoint", "epoch", "node", "release"]);

        let relay_only = DirectHandoff {
            addresses: vec![],
            ..handoff.clone()
        };
        assert_eq!(
            decode(&relay_only.encode(false).unwrap()).unwrap(),
            relay_only
        );
        // The largest code a sender can produce must fit under the length cap.
        let largest = DirectHandoff {
            release_id: "r".repeat(64),
            revocation_epoch: u64::MAX,
            addresses: (0..MAX_HANDOFF_ADDRESSES as u16)
                .map(|i| {
                    format!(
                        "[2001:aaaa:bbbb:cccc:dddd:eeee:ffff:{:x}]:65535",
                        0xf000 + i
                    )
                    .parse()
                    .unwrap()
                })
                .collect(),
            ..handoff
        };
        assert_eq!(decode(&largest.encode(false).unwrap()).unwrap(), largest);
    }

    #[test]
    fn a_code_for_another_sender_is_refused() {
        let code = sample().encode(false).unwrap();
        assert_eq!(
            DirectHandoff::decode(&code, &"f".repeat(32), false),
            Err(HandoffError::WrongSender)
        );
        assert_eq!(
            DirectHandoff::decode(&code, "", false),
            Err(HandoffError::WrongSender)
        );
    }

    #[test]
    fn hostile_text_is_refused() {
        let valid = sample().encode(false).unwrap();
        for code in [
            String::new(),
            PREFIX.into(),
            valid[PREFIX.len()..].into(),
            valid[..valid.len() - 5].into(),
            format!("{valid}="),
            format!("{valid}\u{e9}"),
            valid.to_lowercase(),
            code_for("null"),
            code_for("{}"),
            format!("{PREFIX}{}", "A".repeat(MAX_HANDOFF_CODE_BYTES)),
            "x".repeat(10 << 20),
        ] {
            assert_eq!(decode(&code), Err(HandoffError::Malformed));
        }
        for code in ["RFDP2:abc", "RFDP10:"] {
            assert_eq!(decode(code), Err(HandoffError::UnsupportedVersion));
        }
    }

    #[test]
    fn hostile_fields_are_refused() {
        let base = wire(&sample());
        let with = |field: &str, value: Value| {
            let mut changed = base.clone();
            changed[field] = value;
            decode(&code_for(&changed.to_string()))
        };
        for (field, value) in [
            ("relay", json!("https://relay.example.com")),
            ("node", json!("../../etc/passwd")),
            ("node", json!(NODE.to_uppercase())),
            ("release", json!("../escape")),
            ("release", json!("")),
            ("release", json!("r".repeat(65))),
            ("epoch", json!(0)),
            ("epoch", json!(-1)),
            ("epoch", json!("3")),
            ("endpoint", json!("not a key")),
            ("addrs", json!(["example.com:443"])),
            ("addrs", json!("192.168.50.20:1")),
            (
                "addrs",
                json!((1..=17)
                    .map(|p| format!("10.0.0.1:{p}"))
                    .collect::<Vec<_>>()),
            ),
        ] {
            assert_eq!(
                with(field, value.clone()),
                Err(HandoffError::Malformed),
                "{field}: {value}"
            );
        }
        // Alternative spellings of an otherwise valid code.
        let ordered = String::from_utf8(
            URL_SAFE_NO_PAD
                .decode(&sample().encode(false).unwrap()[PREFIX.len()..])
                .unwrap(),
        )
        .unwrap();
        assert!(decode(&code_for(&ordered)).is_ok());
        for json in [
            ordered.replacen(':', ": ", 1),
            ordered.replacen('{', "{\"epoch\":3,", 1),
            format!("{ordered}{ordered}"),
        ] {
            assert_eq!(decode(&code_for(&json)), Err(HandoffError::Malformed));
        }
    }

    #[test]
    fn unusable_addresses_are_refused_on_both_sides() {
        for addr in [
            "192.168.50.20:0",
            "0.0.0.0:5000",
            "0.1.2.3:5000",
            "224.0.0.1:5000",
            "239.255.255.250:1900",
            "240.0.0.1:5000",
            "255.255.255.255:5000",
            "127.0.0.1:5000",
            "127.9.9.9:5000",
            "[::]:5000",
            "[::1]:5000",
            "[ff02::1]:5000",
            "[fe80::1]:5000",
            "[fd00::1%4]:5000",
            "[::ffff:127.0.0.1]:5000",
            "[::ffff:255.255.255.255]:5000",
        ] {
            let mut handoff = sample();
            let parsed: SocketAddr = addr.parse().unwrap();
            handoff.addresses.push(parsed);
            assert_eq!(
                handoff.encode(false),
                Err(HandoffError::UnusableAddress),
                "{addr}"
            );
            let forged = handoff.to_code().unwrap();
            assert_eq!(decode(&forged), Err(HandoffError::UnusableAddress));
            assert!(select_addresses([parsed], false).is_empty());
        }
        let mut local = sample();
        local.addresses = vec!["127.0.0.1:5000".parse().unwrap()];
        let code = local.encode(true).unwrap();
        assert_eq!(DirectHandoff::decode(&code, NODE, true).unwrap(), local);
    }

    /// The browser fixture encodes the same handoff, so both sides must match this file.
    #[test]
    fn code_matches_the_vector_shared_with_the_browser_fixture() {
        let vector = include_str!("testdata/direct_handoff_v1.txt").trim();
        assert_eq!(sample().encode(false).unwrap(), vector);
        assert_eq!(decode(vector).unwrap(), sample());
    }

    #[test]
    fn local_networks_exclude_every_public_address() {
        let local = |addr: &str| is_local_network(&addr.parse().unwrap());
        for addr in [
            "10.1.2.3:1",
            "172.16.0.1:1",
            "172.31.255.255:1",
            "192.168.50.20:1",
            "169.254.10.2:1",
            "100.64.0.1:1",
            "100.127.255.255:1",
            "[fd00::5]:1",
        ] {
            assert!(local(addr), "{addr}");
        }
        for addr in [
            "1.1.1.1:1",
            "172.15.0.1:1",
            "172.32.0.1:1",
            "192.169.0.1:1",
            "100.63.0.1:1",
            "100.128.0.1:1",
            "[2001:db8::1]:1",
            "[2606:4700::1]:1",
        ] {
            assert!(!local(addr), "{addr}");
        }
    }

    #[test]
    fn senders_offer_nearby_addresses_first_within_the_cap() {
        let lan: SocketAddr = "192.168.50.20:5000".parse().unwrap();
        let public = (1..=30).map(|i| SocketAddr::from(([1, 1, 1, i], 5000)));
        let selected = select_addresses(public.chain([lan, lan]), false);
        assert_eq!(selected.len(), MAX_HANDOFF_ADDRESSES);
        assert_eq!(selected[0], lan);
        assert_ne!(selected[1], lan);
    }
}
