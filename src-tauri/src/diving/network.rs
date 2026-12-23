//! Offline forever: a backbone can add reach, never replace the core LAN path.
//! This registry does not start a server, contact a relay or enroll a peer.
use super::ExtraFields;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NetworkBackendKind {
    #[default]
    LocalLan,
    Iroh,
    Tailscale,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NetworkBackendConfig {
    /// Advanced preference, not authority to route the replay loop off the LAN.
    pub kind: NetworkBackendKind,
    pub local_lan_fallback: bool,
    #[serde(flatten)]
    pub extra: ExtraFields,
}

impl Default for NetworkBackendConfig {
    fn default() -> Self {
        Self {
            kind: NetworkBackendKind::LocalLan,
            local_lan_fallback: true,
            extra: ExtraFields::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PeerRole {
    ApplianceHost,
    PoolTvKiosk,
    CoachTablet,
    CameraNode,
}

/// Display metadata, not proof of reachability, authorization or offline safety.
/// A peer's claims never participate in registry selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingOffer {
    pub role: PeerRole,
    pub lan_url: String,
    pub relay_hint: Option<String>,
    pub tailnet_hint: Option<String>,
    pub offline_capable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RelayPolicy {
    None,
    Optional,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkDescriptor {
    pub kind: NetworkBackendKind,
    pub available: bool,
    pub relay: RelayPolicy,
    pub requires_coordination_server: bool,
    pub requires_local_lan_fallback: bool,
    pub reason: Option<&'static str>,
}

pub trait DivingNetworkBackend: Sync {
    fn descriptor(&self) -> NetworkDescriptor;
    fn kind(&self) -> NetworkBackendKind {
        self.descriptor().kind
    }
    fn requires_coordination_server(&self) -> bool {
        self.descriptor().requires_coordination_server
    }
}

// Metadata is the whole contract until there is a transport to drive.
impl DivingNetworkBackend for NetworkDescriptor {
    fn descriptor(&self) -> NetworkDescriptor {
        *self
    }
}

pub struct NetworkRegistry;

impl NetworkRegistry {
    const ALL: [NetworkBackendKind; 3] = [
        NetworkBackendKind::LocalLan,
        NetworkBackendKind::Iroh,
        NetworkBackendKind::Tailscale,
    ];

    pub fn get(kind: NetworkBackendKind) -> &'static dyn DivingNetworkBackend {
        use NetworkBackendKind::*;
        match kind {
            LocalLan => &NetworkDescriptor {
                kind: LocalLan,
                available: true,
                relay: RelayPolicy::None,
                requires_coordination_server: false,
                requires_local_lan_fallback: false,
                reason: None,
            },
            Iroh => &NetworkDescriptor {
                kind: Iroh,
                available: false,
                relay: RelayPolicy::Optional,
                requires_coordination_server: false,
                requires_local_lan_fallback: true,
                reason: Some("iroh is not implemented. Use local LAN without a relay."),
            },
            Tailscale => &NetworkDescriptor {
                kind: Tailscale,
                available: false,
                relay: RelayPolicy::Optional,
                requires_coordination_server: true,
                requires_local_lan_fallback: true,
                reason: Some("Tailscale is not implemented. Coordination would require Tailscale or Headscale. Use local LAN."),
            },
        }
    }

    pub fn descriptors() -> Vec<NetworkDescriptor> {
        Self::ALL
            .into_iter()
            .map(|kind| Self::get(kind).descriptor())
            .collect()
    }

    /// Resolve independently of advanced-backend availability. Even a future
    /// working backbone must not be on the critical path for local replay.
    pub fn core_backend(
        config: &NetworkBackendConfig,
    ) -> Result<&'static dyn DivingNetworkBackend, &'static str> {
        let selected = Self::get(config.kind).descriptor();
        if selected.requires_local_lan_fallback && !config.local_lan_fallback {
            return Err("Keep the local LAN fallback enabled for offline replay");
        }
        Ok(Self::get(NetworkBackendKind::LocalLan))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use NetworkBackendKind::*;

    #[test]
    fn core_stays_local_with_every_preference() {
        for kind in [LocalLan, Iroh, Tailscale] {
            let config = NetworkBackendConfig {
                kind,
                ..Default::default()
            };
            let core = NetworkRegistry::core_backend(&config).unwrap();
            assert_eq!(core.kind(), LocalLan);
            assert!(core.descriptor().available);
            assert_eq!(core.descriptor().relay, RelayPolicy::None);
            assert!(!core.requires_coordination_server());
            assert!(!core.descriptor().requires_local_lan_fallback);
        }
    }

    #[test]
    fn advanced_candidates_cannot_disable_lan_even_if_they_can_connect_directly() {
        let mut config = NetworkBackendConfig {
            local_lan_fallback: false,
            ..Default::default()
        };
        assert!(NetworkRegistry::core_backend(&config).is_ok());
        for kind in [Iroh, Tailscale] {
            config.kind = kind;
            assert!(NetworkRegistry::core_backend(&config).is_err());
        }
    }

    #[test]
    fn candidates_distinguish_optional_relay_from_required_coordination() {
        let descriptors = NetworkRegistry::descriptors();
        assert_eq!(
            descriptors.iter().map(|d| d.kind).collect::<Vec<_>>(),
            [LocalLan, Iroh, Tailscale]
        );
        for d in &descriptors[1..] {
            assert!(!d.available);
            assert!(d.reason.is_some());
            assert!(d.requires_local_lan_fallback);
            assert_eq!(d.relay, RelayPolicy::Optional);
            assert_eq!(d.requires_coordination_server, d.kind == Tailscale);
        }
    }

    #[test]
    fn local_pairing_needs_no_external_hints() {
        let offer: PairingOffer = serde_json::from_str(
            r#"{
            "role":"coach-tablet", "lanUrl":"http://192.168.1.2:8080", "offlineCapable":true
        }"#,
        )
        .unwrap();
        assert!(offer.offline_capable);
        assert_eq!(offer.role, PeerRole::CoachTablet);
        assert_eq!((offer.relay_hint, offer.tailnet_hint), (None, None));
    }
}
