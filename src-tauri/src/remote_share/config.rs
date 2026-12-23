//! Persistent transport configuration for Remote Sharing.
//!
//! Stored strictly under `<data_dir>/remote_share/transport_config.json` (never
//! inside `<library_root>`) with `0600` permissions on Unix. Session bearer tokens
//! are never represented or persisted here.

use super::adapter::RelayConfig;
use super::identity::write_private_json_atomic;
use super::mailbox_adapter::validate_mailbox_base_url;
use super::RemoteShareError;
use crate::updater::manifest::validate_endpoint_url;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

const TRANSPORT_CONFIG_FILENAME: &str = "transport_config.json";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteShareTransportMode {
    #[default]
    LocalOnly,
    Iroh,
    HttpMailbox,
}

impl RemoteShareTransportMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LocalOnly => "local_only",
            Self::Iroh => "iroh",
            Self::HttpMailbox => "http_mailbox",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PersistedTransportConfig {
    #[serde(default)]
    pub mode: RemoteShareTransportMode,
    #[serde(default)]
    pub relay: RelayConfig,
}

fn normalize_optional_url(raw: Option<String>) -> Option<String> {
    raw.and_then(|value| {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

fn validate_iroh_relay_url(raw: &str) -> Result<String, RemoteShareError> {
    let url = validate_endpoint_url(raw).map_err(|_| {
        RemoteShareError::InvalidInput(
            "Use an HTTPS relay URL without credentials, query parameters, or fragments.".into(),
        )
    })?;
    if url.scheme() != "https" {
        return Err(RemoteShareError::InvalidInput(
            "Use an HTTPS relay URL (https://...) without credentials, query parameters, or fragments."
                .into(),
        ));
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

fn validate_mailbox_url(raw: &str) -> Result<String, RemoteShareError> {
    let url = validate_mailbox_base_url(raw)?;
    Ok(url.as_str().trim_end_matches('/').to_string())
}

impl PersistedTransportConfig {
    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir
            .join("remote_share")
            .join(TRANSPORT_CONFIG_FILENAME)
    }

    pub fn load(data_dir: &Path) -> Result<Self, RemoteShareError> {
        let path = Self::path(data_dir);
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(&path).map_err(|e| RemoteShareError::Io(e.to_string()))?;
        serde_json::from_str(&raw).map_err(|e| RemoteShareError::CorruptState(e.to_string()))
    }

    pub fn validate_and_normalize(self) -> Result<Self, RemoteShareError> {
        self.validate_for_build(
            cfg!(feature = "remote-share-iroh"),
            cfg!(feature = "remote-updates"),
        )
    }

    pub(crate) fn validate_for_build(
        self,
        iroh_compiled: bool,
        mailbox_compiled: bool,
    ) -> Result<Self, RemoteShareError> {
        let iroh_relay_url = match normalize_optional_url(self.relay.iroh_relay_url) {
            Some(raw) => Some(validate_iroh_relay_url(&raw)?),
            None => None,
        };
        let mailbox_url = match normalize_optional_url(self.relay.mailbox_url) {
            Some(raw) => Some(validate_mailbox_url(&raw)?),
            None => None,
        };

        match self.mode {
            RemoteShareTransportMode::LocalOnly => {}
            RemoteShareTransportMode::Iroh => {
                if !iroh_compiled {
                    return Err(RemoteShareError::InvalidInput(
                        "Direct peer-to-peer iroh transport is not compiled into this build."
                            .into(),
                    ));
                }
            }
            RemoteShareTransportMode::HttpMailbox => {
                if !mailbox_compiled {
                    return Err(RemoteShareError::InvalidInput(
                        "HTTPS mailbox transport is not compiled into this build.".into(),
                    ));
                }
                if mailbox_url.is_none() {
                    return Err(RemoteShareError::InvalidInput(
                        "Enter a mailbox URL before enabling HTTPS mailbox transport.".into(),
                    ));
                }
            }
        }

        Ok(Self {
            mode: self.mode,
            relay: RelayConfig {
                iroh_relay_url,
                mailbox_url,
            },
        })
    }

    pub fn save(&self, data_dir: &Path) -> Result<(), RemoteShareError> {
        let normalized = self.clone().validate_and_normalize()?;
        let dir = data_dir.join("remote_share");
        write_private_json_atomic(&dir, TRANSPORT_CONFIG_FILENAME, &normalized)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn missing_config_loads_as_local_only_with_empty_urls() {
        let tmp = TempDir::new().unwrap();
        let cfg = PersistedTransportConfig::load(tmp.path()).unwrap();
        assert_eq!(cfg.mode, RemoteShareTransportMode::LocalOnly);
        assert_eq!(cfg.relay.iroh_relay_url, None);
        assert_eq!(cfg.relay.mailbox_url, None);
    }

    #[test]
    fn save_and_reload_persists_under_data_dir_with_0600_permissions() {
        let tmp = TempDir::new().unwrap();
        let cfg = PersistedTransportConfig {
            mode: RemoteShareTransportMode::LocalOnly,
            relay: RelayConfig {
                iroh_relay_url: Some("  https://relay.example.com/  ".into()),
                mailbox_url: Some("  https://mailbox.example.com/team/  ".into()),
            },
        };
        cfg.save(tmp.path()).unwrap();

        let path = PersistedTransportConfig::path(tmp.path());
        assert_eq!(
            path,
            tmp.path()
                .join("remote_share")
                .join("transport_config.json")
        );
        assert!(path.is_file());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file_mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(file_mode, 0o600);
            let dir_mode = fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
        }

        let loaded = PersistedTransportConfig::load(tmp.path()).unwrap();
        assert_eq!(loaded.mode, RemoteShareTransportMode::LocalOnly);
        assert_eq!(
            loaded.relay.iroh_relay_url.as_deref(),
            Some("https://relay.example.com")
        );
        assert_eq!(
            loaded.relay.mailbox_url.as_deref(),
            Some("https://mailbox.example.com/team")
        );
    }

    #[test]
    fn blank_urls_normalize_to_none_and_unknown_fields_are_rejected() {
        let normalized = PersistedTransportConfig {
            mode: RemoteShareTransportMode::LocalOnly,
            relay: RelayConfig {
                iroh_relay_url: Some("   \t ".into()),
                mailbox_url: Some("".into()),
            },
        }
        .validate_for_build(false, false)
        .unwrap();
        assert_eq!(normalized.relay.iroh_relay_url, None);
        assert_eq!(normalized.relay.mailbox_url, None);

        let err = serde_json::from_str::<PersistedTransportConfig>(
            r#"{"mode":"local_only","relay":{},"mailboxBearerToken":"secret"}"#,
        )
        .unwrap_err();
        assert!(err.to_string().contains("unknown field"));
    }

    #[test]
    fn iroh_relay_url_requires_https_and_rejects_unsafe_components() {
        for bad in [
            "http://127.0.0.1:8080",
            "http://192.168.1.5:8080",
            "http://relay.example.com",
            "https://user:pass@relay.example.com",
            "https://relay.example.com/path?token=1",
            "https://relay.example.com/path#frag",
            "ftp://relay.example.com",
            "not a url",
        ] {
            let cfg = PersistedTransportConfig {
                mode: RemoteShareTransportMode::LocalOnly,
                relay: RelayConfig {
                    iroh_relay_url: Some(bad.into()),
                    mailbox_url: None,
                },
            };
            let err = cfg.validate_for_build(true, true).unwrap_err();
            assert!(
                matches!(err, RemoteShareError::InvalidInput(_)),
                "expected InvalidInput for {bad}, got {err:?}"
            );
            assert!(
                !err.to_string().contains("pass"),
                "error must never echo credentials"
            );
        }

        let ok = PersistedTransportConfig {
            mode: RemoteShareTransportMode::Iroh,
            relay: RelayConfig {
                iroh_relay_url: Some("https://relay.example.com:8443/".into()),
                mailbox_url: None,
            },
        }
        .validate_for_build(true, false)
        .unwrap();
        assert_eq!(
            ok.relay.iroh_relay_url.as_deref(),
            Some("https://relay.example.com:8443")
        );
    }

    #[test]
    fn mailbox_url_validation_matches_mailbox_adapter_policy() {
        for bad in [
            "http://mailbox.example.com",
            "http://1.1.1.1:8080",
            "https://user:pass@mailbox.example.com",
            "https://mailbox.example.com?key=abc",
            "https://mailbox.example.com#secret",
            "ws://127.0.0.1:8080",
        ] {
            let cfg = PersistedTransportConfig {
                mode: RemoteShareTransportMode::HttpMailbox,
                relay: RelayConfig {
                    iroh_relay_url: None,
                    mailbox_url: Some(bad.into()),
                },
            };
            assert!(
                matches!(
                    cfg.validate_for_build(true, true),
                    Err(RemoteShareError::InvalidInput(_))
                ),
                "expected InvalidInput for {bad}"
            );
        }

        for good in [
            "https://mailbox.example.com/rf",
            "http://127.0.0.1:8092",
            "http://192.168.1.42:8092",
            "http://100.64.12.34:8092",
        ] {
            let cfg = PersistedTransportConfig {
                mode: RemoteShareTransportMode::HttpMailbox,
                relay: RelayConfig {
                    iroh_relay_url: None,
                    mailbox_url: Some(good.into()),
                },
            };
            assert!(
                cfg.validate_for_build(false, true).is_ok(),
                "expected Ok for {good}"
            );
        }
    }

    #[test]
    fn feature_gated_modes_and_missing_mailbox_url_fail_closed() {
        let iroh_no_feature = PersistedTransportConfig {
            mode: RemoteShareTransportMode::Iroh,
            relay: RelayConfig::default(),
        }
        .validate_for_build(false, true)
        .unwrap_err();
        assert!(matches!(iroh_no_feature, RemoteShareError::InvalidInput(_)));
        assert!(iroh_no_feature.to_string().contains("iroh"));

        let iroh_lan_only = PersistedTransportConfig {
            mode: RemoteShareTransportMode::Iroh,
            relay: RelayConfig::default(),
        }
        .validate_for_build(true, false)
        .unwrap();
        assert_eq!(iroh_lan_only.mode, RemoteShareTransportMode::Iroh);
        assert_eq!(iroh_lan_only.relay.iroh_relay_url, None);

        let mailbox_no_feature = PersistedTransportConfig {
            mode: RemoteShareTransportMode::HttpMailbox,
            relay: RelayConfig {
                iroh_relay_url: None,
                mailbox_url: Some("https://mailbox.example.com".into()),
            },
        }
        .validate_for_build(true, false)
        .unwrap_err();
        assert!(matches!(
            mailbox_no_feature,
            RemoteShareError::InvalidInput(_)
        ));
        assert!(mailbox_no_feature.to_string().contains("mailbox"));

        let mailbox_missing_url = PersistedTransportConfig {
            mode: RemoteShareTransportMode::HttpMailbox,
            relay: RelayConfig {
                iroh_relay_url: None,
                mailbox_url: Some("   ".into()),
            },
        }
        .validate_for_build(true, true)
        .unwrap_err();
        assert!(matches!(
            mailbox_missing_url,
            RemoteShareError::InvalidInput(_)
        ));
        assert!(mailbox_missing_url.to_string().contains("mailbox URL"));
    }

    #[test]
    fn validate_and_normalize_honors_compiled_cargo_features() {
        let iroh_res = PersistedTransportConfig {
            mode: RemoteShareTransportMode::Iroh,
            relay: RelayConfig::default(),
        }
        .validate_and_normalize();
        assert_eq!(iroh_res.is_ok(), cfg!(feature = "remote-share-iroh"));

        let mailbox_res = PersistedTransportConfig {
            mode: RemoteShareTransportMode::HttpMailbox,
            relay: RelayConfig {
                iroh_relay_url: None,
                mailbox_url: Some("https://mailbox.example.com".into()),
            },
        }
        .validate_and_normalize();
        assert_eq!(mailbox_res.is_ok(), cfg!(feature = "remote-updates"));
    }
}
