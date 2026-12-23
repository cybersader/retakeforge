//! Diving Forge appliance contracts. These describe a setup without starting
//! capture, mutating application settings, or connecting any peers.
pub mod control;
pub mod ingest;
pub mod network;
pub mod pack;

use control::{default_coach_bindings, InputBinding, RemoteAction};
use ingest::{IngestRegistry, IngestSourceSpec};
use network::{NetworkBackendConfig, NetworkRegistry};
use serde::{Deserialize, Serialize};

pub const DEFAULT_DELAY_MS: u64 = 12_000;
pub const MAX_DELAY_MS: u64 = 360_000;

/// Preserve additive settings across a load/edit/save with an older appliance.
pub type ExtraFields = std::collections::BTreeMap<String, serde_json::Value>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DivingForgeConfig {
    pub default_delay_ms: u64,
    pub audio_muted: bool,
    pub kiosk_burn_in_dim_after_secs: u64,
    pub ingest: IngestSourceSpec,
    pub network: NetworkBackendConfig,
    pub remote_bindings: Vec<InputBinding>,
    pub appliance_name: String,
    #[serde(flatten)]
    pub extra: ExtraFields,
}

impl Default for DivingForgeConfig {
    fn default() -> Self {
        Self {
            default_delay_ms: DEFAULT_DELAY_MS,
            audio_muted: true,
            kiosk_burn_in_dim_after_secs: 600,
            ingest: IngestSourceSpec::default(),
            network: NetworkBackendConfig::default(),
            remote_bindings: default_coach_bindings(),
            appliance_name: "Diving Forge".into(),
            extra: ExtraFields::new(),
        }
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DivingConfigReport {
    pub required_buffer_seconds: u64,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

impl DivingConfigReport {
    pub fn is_valid(&self) -> bool {
        self.errors.is_empty()
    }
}

impl DivingForgeConfig {
    pub fn validate(&self, configured_max_buffer_seconds: u64) -> DivingConfigReport {
        // Mirror the binary-only delay.rs sizing contract. Widen before adding
        // so even a malformed u64::MAX setting can be reported without overflow.
        let delay = u128::from(self.default_delay_ms);
        let required_buffer_seconds = (delay + (delay / 5).max(10_000)).div_ceil(1_000) as u64;
        let mut report = DivingConfigReport {
            required_buffer_seconds,
            errors: vec![],
            warnings: vec![],
        };
        if self.default_delay_ms > MAX_DELAY_MS {
            report
                .errors
                .push(format!("Choose a delay between 0 and {MAX_DELAY_MS} ms"));
        }
        // N retained GOPs provide only N - 1 intervals back from the newest.
        if delay >= u128::from(configured_max_buffer_seconds) * 1_000 {
            report.warnings.push(format!(
                "Delay reaches or exceeds ring capacity. Allow {required_buffer_seconds} seconds including margin."
            ));
        } else if configured_max_buffer_seconds < required_buffer_seconds {
            report.warnings.push(format!(
                "Increase the buffer to {required_buffer_seconds} seconds for the safety margin."
            ));
        }
        if self.appliance_name.trim().is_empty() {
            report.errors.push("Enter an appliance name".into());
        }
        if let Err(reason) = IngestRegistry::get(self.ingest.kind).validate_spec(&self.ingest) {
            report.errors.push(reason.into());
        }
        if let Err(reason) = NetworkRegistry::core_backend(&self.network) {
            report.errors.push(reason.into());
        } else if let Some(reason) = NetworkRegistry::get(self.network.kind).descriptor().reason {
            // Preserve the advanced preference, but surface the LAN fallback.
            report.warnings.push(reason.into());
        }
        let mut buttons = std::collections::HashSet::new();
        for (i, binding) in self.remote_bindings.iter().enumerate() {
            if binding.button.trim().is_empty() {
                report
                    .errors
                    .push(format!("Binding {} needs a button", i + 1));
            } else if !buttons.insert((binding.source, &binding.button)) {
                report.errors.push(format!(
                    "Binding {} repeats a button on the same input",
                    i + 1
                ));
            }
            if matches!(
                binding.action.command(),
                RemoteAction::InstantReplay { back_ms: 0 }
                    | RemoteAction::StepFrame { delta: 0 }
                    | RemoteAction::AdjustDelayMs { delta_ms: 0 }
            ) {
                report
                    .errors
                    .push(format!("Binding {} needs a nonzero adjustment", i + 1));
            }
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use control::InputSource;
    use ingest::IngestSourceKind;
    use network::NetworkBackendKind;
    use serde_json::json;

    #[test]
    fn defaults_are_offline_muted_and_round_trip_with_coach_bindings() {
        let config: DivingForgeConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(config, DivingForgeConfig::default());
        assert_eq!(config.default_delay_ms, 12_000);
        assert!(config.audio_muted);
        assert_eq!(config.kiosk_burn_in_dim_after_secs, 600);
        assert_eq!(config.ingest.kind, IngestSourceKind::ObsRtmp);
        assert_eq!(config.network.kind, NetworkBackendKind::LocalLan);
        assert!(!config.remote_bindings.is_empty());
        let report = config.validate(30);
        assert!(report.is_valid() && report.warnings.is_empty());
        let encoded = serde_json::to_string(&config).unwrap();
        assert_eq!(
            serde_json::from_str::<DivingForgeConfig>(&encoded).unwrap(),
            config
        );
    }

    #[test]
    fn partial_config_preserves_coach_choices_and_additive_settings_on_save() {
        let mut config: DivingForgeConfig = serde_json::from_value(json!({
            "applianceName": "Deep end", "audioMuted": false, "future": {"teams": [1, 2]},
            "ingest": {"obsPort": 1937, "cameraLabel": "1m"},
            "network": {"kind": "iroh", "newOption": true},
            "remoteBindings": [{"source":"web-remote", "button":"Replay", "color":"blue",
                "action":{"type":"instant-replay", "backMs": 4500, "playbackRate": 0.5}}]
        }))
        .unwrap();
        assert_eq!(config.appliance_name, "Deep end");
        assert!(!config.audio_muted);
        assert_eq!(config.ingest.obs_port, 1937);
        assert!(config.network.local_lan_fallback);
        assert_eq!(config.remote_bindings.len(), 1);
        assert_eq!(config.remote_bindings[0].source, InputSource::WebRemote);
        assert_eq!(
            config.remote_bindings[0].action.command(),
            RemoteAction::InstantReplay { back_ms: 4500 }
        );
        config.default_delay_ms = 15_000;
        let saved = serde_json::to_value(&config).unwrap();
        assert_eq!(saved["future"]["teams"], json!([1, 2]));
        assert_eq!(saved["ingest"]["cameraLabel"], "1m");
        assert_eq!(saved["network"]["newOption"], true);
        assert_eq!(saved["remoteBindings"][0]["color"], "blue");
        assert_eq!(saved["remoteBindings"][0]["action"]["playbackRate"], 0.5);
        assert_eq!(
            serde_json::from_value::<DivingForgeConfig>(saved).unwrap(),
            config
        );
    }

    #[test]
    fn empty_bindings_are_intentional_and_invalid_bindings_are_reported() {
        let config: DivingForgeConfig = serde_json::from_str(r#"{"remoteBindings":[]}"#).unwrap();
        assert!(config.remote_bindings.is_empty());
        assert!(config.validate(30).is_valid());
        let mut config = DivingForgeConfig::default();
        config
            .remote_bindings
            .push(config.remote_bindings[0].clone());
        config.remote_bindings[1].button.clear();
        assert_eq!(config.validate(30).errors.len(), 2);
    }

    #[test]
    fn zero_distance_bindings_are_configuration_errors() {
        let mut config = DivingForgeConfig::default();
        for action in [
            RemoteAction::InstantReplay { back_ms: 0 },
            RemoteAction::StepFrame { delta: 0 },
            RemoteAction::AdjustDelayMs { delta_ms: 0 },
        ] {
            config.remote_bindings[0].action = action.into();
            let report = config.validate(30);
            assert_eq!(report.errors.len(), 1);
            assert!(report.errors[0].contains("nonzero"));
        }
    }

    #[test]
    fn sizing_rounds_up_and_switches_to_twenty_percent_above_fifty_seconds() {
        for (default_delay_ms, seconds) in [
            (0, 10),
            (12_000, 22),
            (50_000, 60),
            (50_001, 61),
            (60_000, 72),
            (360_000, 432),
        ] {
            let config = DivingForgeConfig {
                default_delay_ms,
                ..Default::default()
            };
            let exactly = config.validate(seconds);
            assert_eq!(exactly.required_buffer_seconds, seconds);
            assert!(exactly.is_valid() && exactly.warnings.is_empty());
            let short = config.validate(seconds - 1);
            assert!(short.is_valid());
            assert!(short.warnings[0].contains("safety margin"));
        }
        for capacity in [11, 12] {
            let short = DivingForgeConfig::default().validate(capacity);
            assert!(short.is_valid());
            assert!(short.warnings[0].contains("exceeds ring capacity"));
        }
    }

    #[test]
    fn oversized_delays_are_errors_not_silent_clamps_or_arithmetic_panics() {
        for default_delay_ms in [360_001, u64::MAX] {
            let config = DivingForgeConfig {
                default_delay_ms,
                ..Default::default()
            };
            let report = config.validate(u64::MAX);
            assert!(!report.is_valid());
            assert!(report.warnings.is_empty());
            assert!(report.required_buffer_seconds > 432);
        }
    }

    #[test]
    fn preflight_distinguishes_lan_fallback_from_a_missing_camera_or_offline_path() {
        let mut config = DivingForgeConfig::default();
        config.network.kind = NetworkBackendKind::Tailscale;
        let fallback = config.validate(30);
        assert!(fallback.is_valid());
        assert_eq!(fallback.warnings.len(), 1);
        config.network.local_lan_fallback = false;
        assert!(!config.validate(30).is_valid());
        config.ingest.kind = IngestSourceKind::UvcUsb;
        assert_eq!(config.validate(30).errors.len(), 2);
        config.network = NetworkBackendConfig::default();
        config.ingest = IngestSourceSpec {
            obs_port: 0,
            ..Default::default()
        };
        assert!(!config.validate(30).is_valid());
    }
}
