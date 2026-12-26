use super::interlock::{InterlockBlocker, InterlockSnapshot};
use super::manifest::{
    assert_safe_filename, filename_from_url, normalize_mirror_base_url, parse_sha256sums,
    validate_endpoint_url, ChannelManifest,
};
use super::semver::{evaluate_candidate, SemVer, VersionDecision};
use super::state::{StagedUpdate, UpdateSourceKind, UpdaterLedger};
use super::verify::{
    key_id_fingerprint, parse_public_key, sha256_hex, verify_and_stage_local_bundle,
    verify_artifact_bytes, ClaimedRelease,
};
use super::UpdaterError;
use crate::settings::{AppSettings, UpdateChannel, UpdateSettings};
use std::fs;
use tempfile::TempDir;

// Real test-only Tauri signer public key and signature over `TEST_PAYLOAD` (no private key stored).
const TEST_PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEJERDI3ODVFRTc3OEM1MDcKUldRSHhYam5YbmpTdmQ4Y1dmVDJyeXllUEVDdDJmcGNHNWR5Q0tGelB0NDJWZkRLZ3pHZFJYWXcK";
const TEST_SIG: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVRSHhYam5YbmpTdlZTOHUySGtGU3JiSVU5bzB3dW1zUXhjTlB0Ky95RUhNMTBORHd2eE9nTGN4RzRsNG9jVjRRK0R0RWVBOS93aU9iY1NQMG9mRTdWOEc1YS90T2NVZEFBPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk3ODE5MTQzCWZpbGU6UmV0YWtlRm9yZ2VfMC4yLjAtYWxwaGEuMV9hbWQ2NC5BcHBJbWFnZQpxSkdzQmtWZWdsU2paaGg4ZUdwenl5L3FFTVN1bzZBeXdibWlRU1diUlNOZWJsV1FlOTVIQ0oyOU04UE1nbmJNQjQrZ3I3MkNUbUNPSSs4OGR5RktBdz09Cg==";
const TEST_PAYLOAD: &[u8] = b"retakeforge-test-payload-v0.2.0-alpha.1\n";
const TEST_FILENAME: &str = "RetakeForge_0.2.0-alpha.1_amd64.AppImage";

// Second throwaway Tauri signer key (private half discarded) covering the other release names.
// Every signature is over `TEST_PAYLOAD`; the signed trusted comment names the file.
const NAMES_PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDQ5QTA1OENGQzFCRDhEMTkKUldRWmpiM0J6MWlnU2ZXamhBS3dRNXlYSlc4U3Mwa3pHdTkrUC9CVEppOTVtZ2dTZmRxK2Q2WmMK";
const WINDOWS_FILENAME: &str = "RetakeForge_0.2.0-alpha.1_x64-setup.exe";
const WINDOWS_SIG: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVRWmpiM0J6MWlnU2MvY2ZHWXZPdE5MSTdQMUozT2Y5MU95dzY4SHBIRVM4STBockJvZGV6bTB2bk8vZktYdTRzQUFLZ0NJY2hKMjRDQUtDN09ORFg4WDZoTkZycER6bVFvPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk4MDI1ODE4CWZpbGU6UmV0YWtlRm9yZ2VfMC4yLjAtYWxwaGEuMV94NjQtc2V0dXAuZXhlCnduQitVa0tCL2wxK3NmOU5mWVFDeHlTSlJsZ0N3UUpIUldTSnRKc2IwUU9DQmNFRjdBb1Y4OFE1bUdDZ1RESkFZcDY0UUwwU1hEODFNSUxNeEpHWkJBPT0K";
const MACOS_FILENAME: &str = "RetakeForge_0.2.0-alpha.1_aarch64.app.tar.gz";
const MACOS_SIG: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVRWmpiM0J6MWlnU1QzejlJWExISWw3NkVyd3dRcC9KV2tiN2c5RFlDZzY3MFRyVWRSTk80T25pc3Jxd2tvQ2NNdkZqRjViSExUQ2xUK1ovbDFOUXI2T3lOZE1SQmxXRlFJPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk4MDI1ODE4CWZpbGU6UmV0YWtlRm9yZ2VfMC4yLjAtYWxwaGEuMV9hYXJjaDY0LmFwcC50YXIuZ3oKa0hNRzRQYjBmVXRJeko3RzFORERlem8xSHp3NDdTREFZVXhvNC92Y1FPalpSaFB3Vm9aU2tDS3lQdkMvR1lNMERRS29uTHFmRnlYQUlUNVNNbGRyQlE9PQo=";
const MACOS_UNVERSIONED_FILENAME: &str = "RetakeForge.app.tar.gz";
const MACOS_UNVERSIONED_SIG: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVRWmpiM0J6MWlnU2FFUEIyWHVrSWVnWkNrYzlNSEwreVBhcW5MZ3lnZlBqVFJGaU02bzVVdXVuaWNMYms0N1BRSk1lSHZ2SklPMWd3TlY2S1ZuN2V2aDhpemJGdEtHTHdzPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk4MDI1ODE4CWZpbGU6UmV0YWtlRm9yZ2UuYXBwLnRhci5negpOdDNqL21HUUdHZUc2cDBESVBCVVY0R0h1QTVZVVdVZzRXeXRRaG5SbE9aWXErb1NYdUNlMnZlblJ2YkV3Sll5S0orQ0NhbnRDK0hmQ0c1NUpmbm5BUT09Cg==";
const DEB_FILENAME: &str = "RetakeForge_0.2.0-alpha.1_amd64.deb";
const DEB_SIG: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVRWmpiM0J6MWlnU2ZPV3FPQWhaems4NzN0UEE2U3ltZm9SZEl3SCswQ2xUV1VDU2NiSDVVQXRVQ2pUbW82M2laU0JuSnVUNTVZaDdrYzhxdU0xWFFRS2RMZW1VOGs3cmc4PQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk4MDI1ODE4CWZpbGU6UmV0YWtlRm9yZ2VfMC4yLjAtYWxwaGEuMV9hbWQ2NC5kZWIKeVkyZXdNNkV4dDFxR1BTMTN3OUtlTXUwN2RuUzJzS0twN3ExTmlRSHlwdm40T21IYWFRejU4WWx6SE5LcW5PMExBSjlLaWFtNEZwN2NYWjVJc0h5QkE9PQo=";

#[test]
fn embedded_release_pubkey_is_valid_minisign_key() {
    let pk = parse_public_key(super::EMBEDDED_UPDATER_PUBKEY);
    assert!(pk.is_ok(), "embedded release pubkey must parse cleanly");
    assert_eq!(
        key_id_fingerprint(super::EMBEDDED_UPDATER_PUBKEY).as_deref(),
        Some("RWS1tqYk2thk")
    );
}

#[test]
fn semver_ordering_and_channel_gates_match_release_assets() {
    let a1 = SemVer::parse("0.1.0-alpha.1").unwrap();
    let a2 = SemVer::parse("0.1.0-alpha.2").unwrap();
    let b1 = SemVer::parse("0.1.0-beta.1").unwrap();
    let s1 = SemVer::parse("0.1.0").unwrap();
    let next = SemVer::parse("0.2.0-alpha.1").unwrap();

    assert!(a1 < a2);
    assert!(a2 < b1);
    assert!(b1 < s1);
    assert!(s1 < next);

    assert!(!a1.allowed_on_channel(UpdateChannel::Stable));
    assert!(!a1.allowed_on_channel(UpdateChannel::Beta));
    assert!(a1.allowed_on_channel(UpdateChannel::Alpha));
    assert!(!b1.allowed_on_channel(UpdateChannel::Stable));
    assert!(b1.allowed_on_channel(UpdateChannel::Beta));
    assert!(s1.allowed_on_channel(UpdateChannel::Stable));
    assert!(s1.allowed_on_channel(UpdateChannel::Beta));
    assert!(s1.allowed_on_channel(UpdateChannel::Alpha));
    assert!(!s1.allowed_on_channel(UpdateChannel::Off));

    assert_eq!(
        evaluate_candidate(a1, a2, None),
        VersionDecision::UpdateAvailable
    );
    assert_eq!(evaluate_candidate(a2, a2, None), VersionDecision::UpToDate);
    assert_eq!(
        evaluate_candidate(a2, a1, None),
        VersionDecision::RefusedDowngrade
    );
    assert_eq!(
        evaluate_candidate(a1, a2, Some(b1)),
        VersionDecision::RefusedDowngrade
    );
}

#[test]
fn endpoint_url_allows_https_and_private_venue_http_only() {
    assert!(validate_endpoint_url("https://github.com/cybersader/retakeforge/releases/download/channel-alpha/latest-alpha.json").is_ok());
    assert!(validate_endpoint_url("https://coach-box.tail1234.ts.net/rf-alpha").is_ok());
    assert!(validate_endpoint_url("http://127.0.0.1:8092").is_ok());
    assert!(validate_endpoint_url("http://localhost:8092").is_ok());
    assert!(validate_endpoint_url("http://192.168.1.42:8092").is_ok());
    assert!(validate_endpoint_url("http://10.0.0.5:8092").is_ok());
    assert!(validate_endpoint_url("http://172.16.4.9:8092").is_ok());
    assert!(validate_endpoint_url("http://100.64.12.34:8092").is_ok());

    // Public plaintext HTTP is strictly rejected.
    assert!(validate_endpoint_url("http://example.com/latest-alpha.json").is_err());
    assert!(validate_endpoint_url("http://1.1.1.1:8092").is_err());
    assert!(validate_endpoint_url("http://100.63.0.1:8092").is_err());
    // Credentials, query strings, and fragments are rejected.
    assert!(validate_endpoint_url("https://user:pass@example.com/a").is_err());
    assert!(validate_endpoint_url("https://example.com/latest-alpha.json?id=123").is_err());
    assert!(validate_endpoint_url("https://example.com/latest-alpha.json#frag").is_err());
    assert_eq!(
        normalize_mirror_base_url("http://192.168.1.42:8092///").unwrap(),
        "http://192.168.1.42:8092"
    );
    assert!(assert_safe_filename(TEST_FILENAME).is_ok());
    assert!(assert_safe_filename("../evil.AppImage").is_err());
    assert_eq!(
        filename_from_url("http://192.168.1.42:8092/RetakeForge_0.2.0-alpha.1_amd64.AppImage")
            .unwrap(),
        TEST_FILENAME
    );
}

#[test]
fn minisign_verifies_real_tauri_signature_and_rejects_tampering() {
    let pk = parse_public_key(TEST_PUBKEY).unwrap();
    assert!(key_id_fingerprint(TEST_PUBKEY).is_some());

    let claim = ClaimedRelease {
        version: SemVer::parse("0.2.0-alpha.1").unwrap(),
        platform: "linux-x86_64",
        filename: TEST_FILENAME,
    };
    let expected_sha = sha256_hex(TEST_PAYLOAD);
    let verified_sha =
        verify_artifact_bytes(&pk, TEST_SIG, TEST_PAYLOAD, Some(&expected_sha), claim).unwrap();
    assert_eq!(verified_sha, expected_sha);

    // 1-byte tamper must fail signature verification.
    let mut tampered = TEST_PAYLOAD.to_vec();
    tampered[0] ^= 0x01;
    let err = verify_artifact_bytes(&pk, TEST_SIG, &tampered, None, claim).unwrap_err();
    assert!(matches!(err, UpdaterError::SignatureInvalid(_)));

    // Mismatched SHA256SUMS digest must fail even if signature is valid.
    let wrong_sha = "0".repeat(64);
    let err =
        verify_artifact_bytes(&pk, TEST_SIG, TEST_PAYLOAD, Some(&wrong_sha), claim).unwrap_err();
    assert!(matches!(err, UpdaterError::ChecksumMismatch { .. }));
}

#[test]
fn local_usb_bundle_verifies_stages_detects_tamper_and_blocks_downgrade() {
    let tmp = TempDir::new().unwrap();
    let usb_dir = tmp.path().join("usb");
    let data_dir = tmp.path().join("data");
    fs::create_dir_all(&usb_dir).unwrap();

    fs::write(usb_dir.join(TEST_FILENAME), TEST_PAYLOAD).unwrap();
    let sha = sha256_hex(TEST_PAYLOAD);
    fs::write(
        usb_dir.join("SHA256SUMS.txt"),
        format!("{sha}  {TEST_FILENAME}\n"),
    )
    .unwrap();
    let manifest = serde_json::json!({
        "version": "0.2.0-alpha.1",
        "notes": "Venue USB test build",
        "pub_date": "2026-12-20T18:00:00Z",
        "platforms": {
            "linux-x86_64": {
                "signature": TEST_SIG,
                "url": format!("http://127.0.0.1:8092/{TEST_FILENAME}")
            }
        }
    });
    fs::write(
        usb_dir.join("latest-alpha.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();

    let pk = parse_public_key(TEST_PUBKEY).unwrap();
    let mut ledger = UpdaterLedger::load(&data_dir);
    let staged = verify_and_stage_local_bundle(
        &usb_dir,
        &data_dir,
        "0.1.0-alpha.1",
        "linux-x86_64",
        &pk,
        UpdateChannel::Off,
        &mut ledger,
    )
    .unwrap();

    assert_eq!(staged.version, "0.2.0-alpha.1");
    assert_eq!(staged.source_kind, UpdateSourceKind::LocalBundle);
    assert_eq!(staged.sha256, sha);
    assert!(ledger
        .verify_staged_integrity("0.1.0-alpha.1", "linux-x86_64")
        .is_ok());

    // Re-verifying the same version once floor is recorded fails with downgrade/up-to-date.
    let err = verify_and_stage_local_bundle(
        &usb_dir,
        &data_dir,
        "0.2.0",
        "linux-x86_64",
        &pk,
        UpdateChannel::Off,
        &mut ledger,
    )
    .unwrap_err();
    assert!(matches!(err, UpdaterError::DowngradeRefused { .. }));

    // Post-staging disk tamper must be detected before apply.
    fs::write(&staged.staged_path, b"tampered-on-disk").unwrap();
    let err = ledger
        .verify_staged_integrity("0.1.0-alpha.1", "linux-x86_64")
        .unwrap_err();
    assert!(matches!(err, UpdaterError::ChecksumMismatch { .. }));
}

#[cfg(unix)]
#[test]
fn local_usb_bundle_refuses_symlinks() {
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new().unwrap();
    let usb_dir = tmp.path().join("usb");
    let data_dir = tmp.path().join("data");
    let outside = tmp.path().join("outside.bin");
    fs::create_dir_all(&usb_dir).unwrap();
    fs::write(&outside, TEST_PAYLOAD).unwrap();
    symlink(&outside, usb_dir.join(TEST_FILENAME)).unwrap();

    let manifest = serde_json::json!({
        "version": "0.2.0-alpha.1",
        "notes": "Symlink attack",
        "pub_date": "2026-12-20T18:00:00Z",
        "platforms": {
            "linux-x86_64": {
                "signature": TEST_SIG,
                "url": format!("http://127.0.0.1:8092/{TEST_FILENAME}")
            }
        }
    });
    fs::write(
        usb_dir.join("latest-alpha.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();

    let pk = parse_public_key(TEST_PUBKEY).unwrap();
    let mut ledger = UpdaterLedger::default();
    let err = verify_and_stage_local_bundle(
        &usb_dir,
        &data_dir,
        "0.1.0-alpha.1",
        "linux-x86_64",
        &pk,
        UpdateChannel::Off,
        &mut ledger,
    )
    .unwrap_err();
    assert!(matches!(err, UpdaterError::UnsafePath(_)));
}

#[test]
fn maintenance_interlock_blocks_every_live_activity_and_mirrored_tv() {
    let idle = InterlockSnapshot::default();
    assert!(idle.check_maintenance_safe().is_ok());

    let cases = [
        (
            InterlockSnapshot {
                rtmp_ingest_live: true,
                ..Default::default()
            },
            InterlockBlocker::RtmpIngestLive,
        ),
        (
            InterlockSnapshot {
                creator_recording_active: true,
                ..Default::default()
            },
            InterlockBlocker::CreatorRecordingActive,
        ),
        (
            InterlockSnapshot {
                delay_loop_active: true,
                ..Default::default()
            },
            InterlockBlocker::DelayLoopActive,
        ),
        (
            InterlockSnapshot {
                direct_capture_active: true,
                ..Default::default()
            },
            InterlockBlocker::DirectCaptureActive,
        ),
        (
            InterlockSnapshot {
                live_delay_playback_active: true,
                ..Default::default()
            },
            InterlockBlocker::LiveDelayPlaybackActive,
        ),
        (
            InterlockSnapshot {
                capture_hold_active: true,
                ..Default::default()
            },
            InterlockBlocker::CaptureHoldActive,
        ),
        (
            InterlockSnapshot {
                mirrored_room_tv: true,
                ..Default::default()
            },
            InterlockBlocker::MirroredRoomTv,
        ),
    ];

    for (snap, expected) in cases {
        let blockers = snap.check_maintenance_safe().unwrap_err();
        assert!(blockers.contains(&expected));
    }
}

#[test]
fn legacy_settings_json_defaults_updates_to_off_with_zero_egress() {
    let legacy = serde_json::json!({
        "default_rewind_seconds": 10.0,
        "max_buffer_seconds": 30,
        "show_thumbnails": true,
        "hotkey_rewind": "Ctrl+Shift+R",
        "hotkey_marker": "Ctrl+Shift+M",
        "auto_save_interval_seconds": 60,
        "onboarding_complete": true,
        "layout_orientation": "HV",
        "dismissed_tips": []
    });
    let parsed: AppSettings = serde_json::from_value(legacy).unwrap();
    assert_eq!(parsed.updates.channel, UpdateChannel::Off);
    assert_eq!(parsed.updates.custom_mirror_url, None);
    assert!(!parsed.updates.auto_check_on_idle);

    let sums =
        parse_sha256sums(&format!("{}  {TEST_FILENAME}\n", sha256_hex(TEST_PAYLOAD))).unwrap();
    assert_eq!(sums.len(), 1);
    let parsed_manifest = ChannelManifest::parse_json(
        br#"{"version":"0.2.0","platforms":{"linux-x86_64":{"signature":"abc","url":"https://example.com/a.AppImage"}}}"#,
    )
    .unwrap();
    assert_eq!(parsed_manifest.version, "0.2.0");
}

#[cfg(feature = "remote-updates")]
#[tokio::test]
async fn channel_off_makes_zero_network_calls() {
    let tmp = TempDir::new().unwrap();
    let settings = UpdateSettings {
        channel: UpdateChannel::Off,
        custom_mirror_url: Some("http://127.0.0.1:1".into()),
        auto_check_on_idle: false,
    };
    let mut ledger = UpdaterLedger::default();
    let err = super::fetch::check_for_updates(
        &settings,
        "0.1.0-alpha.1",
        "linux-x86_64",
        &mut ledger,
        tmp.path(),
    )
    .await
    .unwrap_err();
    assert_eq!(err, UpdaterError::UpdatesDisabled);
}

#[cfg(feature = "remote-updates")]
async fn spawn_mirror(
    version: &str,
    platform: &str,
    filename: &str,
    signature: &str,
) -> (String, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let manifest_body =
        manifest_json(version, platform, &base_url, filename, signature).to_string();
    let checksums_body = format!("{}  {filename}\n", sha256_hex(TEST_PAYLOAD));
    let artifact_path = format!("/{filename}");

    let server = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let mut req_buf = [0u8; 2048];
            let n = sock.read(&mut req_buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&req_buf[..n]);
            let path = req.split_whitespace().nth(1).unwrap_or("/");
            let (status, body): (&str, &[u8]) = if path == "/latest-alpha.json" {
                ("200 OK", manifest_body.as_bytes())
            } else if path == "/SHA256SUMS.txt" {
                ("200 OK", checksums_body.as_bytes())
            } else if path == artifact_path {
                ("200 OK", TEST_PAYLOAD)
            } else {
                ("404 Not Found", b"not found")
            };
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = sock.write_all(head.as_bytes()).await;
            let _ = sock.write_all(body).await;
            let _ = sock.shutdown().await;
        }
    });
    (base_url, server)
}

#[cfg(feature = "remote-updates")]
#[tokio::test]
async fn a_channel_without_a_release_is_reported_as_empty_and_other_failures_are_not() {
    // This mirror offers only an Alpha manifest and answers 404 for everything else.
    let (base_url, server) =
        spawn_mirror("0.2.0-alpha.1", "linux-x86_64", TEST_FILENAME, TEST_SIG).await;
    let tmp = TempDir::new().unwrap();
    let check = |channel, mirror: String| {
        let dir = tmp.path().to_path_buf();
        async move {
            let settings = UpdateSettings {
                channel,
                custom_mirror_url: Some(mirror),
                auto_check_on_idle: false,
            };
            let mut ledger = UpdaterLedger::default();
            super::fetch::check_for_updates(
                &settings,
                "0.1.0-alpha.1",
                "linux-x86_64",
                &mut ledger,
                &dir,
            )
            .await
        }
    };

    let err = check(UpdateChannel::Beta, base_url).await.unwrap_err();
    assert_eq!(err, UpdaterError::NothingOnChannel(UpdateChannel::Beta));
    server.abort();

    let err = check(UpdateChannel::Beta, "http://127.0.0.1:1".into())
        .await
        .unwrap_err();
    assert!(matches!(err, UpdaterError::Network(_)), "{err}");
}

#[cfg(feature = "remote-updates")]
#[tokio::test]
async fn venue_mirror_end_to_end_check_download_verify_and_stage() {
    let sha = sha256_hex(TEST_PAYLOAD);
    let (base_url, server) =
        spawn_mirror("0.2.0-alpha.1", "linux-x86_64", TEST_FILENAME, TEST_SIG).await;

    let tmp = TempDir::new().unwrap();
    let settings = UpdateSettings {
        channel: UpdateChannel::Alpha,
        custom_mirror_url: Some(base_url),
        auto_check_on_idle: false,
    };
    let pk = parse_public_key(TEST_PUBKEY).unwrap();
    let mut ledger = UpdaterLedger::load(tmp.path());

    let staged = super::fetch::download_and_stage_update(
        &settings,
        "0.1.0-alpha.1",
        "linux-x86_64",
        &pk,
        &mut ledger,
        tmp.path(),
    )
    .await
    .unwrap();

    assert_eq!(staged.version, "0.2.0-alpha.1");
    assert_eq!(staged.source_kind, UpdateSourceKind::VenueMirror);
    assert_eq!(staged.sha256, sha);
    assert!(ledger
        .verify_staged_integrity("0.1.0-alpha.1", "linux-x86_64")
        .is_ok());

    // Persisted ledger survives reload.
    let reloaded = UpdaterLedger::load(tmp.path());
    assert_eq!(
        reloaded.highest_seen_version.as_deref(),
        Some("0.2.0-alpha.1")
    );
    assert_eq!(
        reloaded.staged.as_ref().map(|s| s.version.as_str()),
        Some("0.2.0-alpha.1")
    );

    server.abort();
}

#[test]
fn asset_url_and_redirect_validation_enforce_source_origin_and_version_tag() {
    use super::manifest::{validate_asset_url_for_source, validate_redirect_target};
    use url::Url;

    let gh_manifest =
        "https://github.com/cybersader/retakeforge/releases/download/channel-alpha/latest-alpha.json";
    assert!(validate_asset_url_for_source(
        "https://github.com/cybersader/retakeforge/releases/download/v0.2.0-alpha.1/RetakeForge_0.2.0-alpha.1_amd64.AppImage",
        UpdateSourceKind::GitHubReleases,
        gh_manifest,
        "0.2.0-alpha.1",
    )
    .is_ok());

    // Mismatched version tag or foreign host must be rejected.
    assert!(validate_asset_url_for_source(
        "https://github.com/cybersader/retakeforge/releases/download/v0.0.1/RetakeForge_0.0.1_amd64.AppImage",
        UpdateSourceKind::GitHubReleases,
        gh_manifest,
        "9.9.9",
    )
    .is_err());
    assert!(validate_asset_url_for_source(
        "https://evil.example/cybersader/retakeforge/releases/download/v0.2.0-alpha.1/a.AppImage",
        UpdateSourceKind::GitHubReleases,
        gh_manifest,
        "0.2.0-alpha.1",
    )
    .is_err());

    // Venue mirror must stay on mirror's own origin.
    let mirror_manifest = "http://192.168.50.20:8080/latest-alpha.json";
    assert!(validate_asset_url_for_source(
        "http://192.168.50.20:8080/RetakeForge_0.2.0-alpha.1_amd64.AppImage",
        UpdateSourceKind::VenueMirror,
        mirror_manifest,
        "0.2.0-alpha.1",
    )
    .is_ok());
    assert!(validate_asset_url_for_source(
        "https://evil.example/RetakeForge_0.2.0-alpha.1_amd64.AppImage",
        UpdateSourceKind::VenueMirror,
        mirror_manifest,
        "0.2.0-alpha.1",
    )
    .is_err());

    // Redirect target checks: allow official GitHub CDN HTTPS, block HTTP downgrade and foreign hosts.
    assert!(validate_redirect_target(
        &Url::parse(
            "https://release-assets.githubusercontent.com/github-production-release-asset/123"
        )
        .unwrap(),
        true,
        UpdateSourceKind::GitHubReleases,
        gh_manifest,
    )
    .is_ok());
    assert!(validate_redirect_target(
        &Url::parse("http://objects.githubusercontent.com/a").unwrap(),
        true,
        UpdateSourceKind::GitHubReleases,
        gh_manifest,
    )
    .is_err());
    assert!(validate_redirect_target(
        &Url::parse("https://evil.example/a.AppImage").unwrap(),
        true,
        UpdateSourceKind::GitHubReleases,
        gh_manifest,
    )
    .is_err());
    assert!(validate_redirect_target(
        &Url::parse("http://192.168.1.99:8080/a.AppImage").unwrap(),
        false,
        UpdateSourceKind::VenueMirror,
        mirror_manifest,
    )
    .is_err());
}

fn manifest_json(
    version: &str,
    platform: &str,
    base_url: &str,
    filename: &str,
    signature: &str,
) -> serde_json::Value {
    serde_json::json!({
        "version": version,
        "notes": "test",
        "pub_date": "2026-12-20T18:00:00Z",
        "platforms": {
            platform: { "signature": signature, "url": format!("{base_url}/{filename}") }
        }
    })
}

/// Stages a one-platform USB bundle whose checksums always match, as a tampered stick's would.
/// On rejection, asserts that neither the ledger nor the staging folder changed.
fn stage_usb(
    pubkey: &str,
    version: &str,
    platform: &str,
    filename: &str,
    signature: &str,
) -> Result<StagedUpdate, UpdaterError> {
    let tmp = TempDir::new().unwrap();
    let usb_dir = tmp.path().join("usb");
    let data_dir = tmp.path().join("data");
    fs::create_dir_all(&usb_dir).unwrap();
    fs::write(usb_dir.join(filename), TEST_PAYLOAD).unwrap();
    fs::write(
        usb_dir.join("SHA256SUMS.txt"),
        format!("{}  {filename}\n", sha256_hex(TEST_PAYLOAD)),
    )
    .unwrap();
    let base_url = "http://127.0.0.1:8092";
    let manifest = manifest_json(version, platform, base_url, filename, signature);
    fs::write(usb_dir.join("latest-alpha.json"), manifest.to_string()).unwrap();

    let mut ledger = UpdaterLedger::default();
    ledger.bump_floor("0.1.0-alpha.4");
    ledger.save(&data_dir).unwrap();
    let before = ledger.clone();
    let result = verify_and_stage_local_bundle(
        &usb_dir,
        &data_dir,
        "0.1.0-alpha.4",
        platform,
        &parse_public_key(pubkey).unwrap(),
        UpdateChannel::Alpha,
        &mut ledger,
    );
    if result.is_err() {
        assert_eq!(ledger, before);
        assert_eq!(UpdaterLedger::load(&data_dir), before);
        assert!(!data_dir.join("updates").join("staging").exists());
    }
    result
}

fn assert_release_mismatch(result: Result<StagedUpdate, UpdaterError>) {
    match result {
        Err(err) => assert!(
            matches!(err, UpdaterError::ReleaseMismatch(_)),
            "unexpected error: {err}"
        ),
        Ok(staged) => panic!(
            "accepted {} as {}",
            staged.artifact_filename, staged.version
        ),
    }
}

/// (public key, platform, filename, signature) as each release build names its payload.
const RELEASE_PAYLOADS: [(&str, &str, &str, &str); 3] = [
    (TEST_PUBKEY, "linux-x86_64", TEST_FILENAME, TEST_SIG),
    (
        NAMES_PUBKEY,
        "windows-x86_64",
        WINDOWS_FILENAME,
        WINDOWS_SIG,
    ),
    (NAMES_PUBKEY, "darwin-aarch64", MACOS_FILENAME, MACOS_SIG),
];

#[test]
fn usb_accepts_genuine_release_name_for_every_platform() {
    for (pubkey, platform, filename, signature) in RELEASE_PAYLOADS {
        let staged = stage_usb(pubkey, "0.2.0-alpha.1", platform, filename, signature).unwrap();
        assert_eq!(staged.version, "0.2.0-alpha.1");
        assert_eq!(staged.artifact_filename, filename);
    }
}

#[test]
fn usb_refuses_old_signed_installer_with_forged_version() {
    for (pubkey, platform, filename, signature) in RELEASE_PAYLOADS {
        // "0.2.0" is a prefix of the signed "0.2.0-alpha.1" and must not match it either.
        for forged in ["9.9.9", "0.2.0", "0.2.0-alpha.10"] {
            assert_release_mismatch(stage_usb(pubkey, forged, platform, filename, signature));
        }
    }
}

#[test]
fn usb_refuses_renamed_installer() {
    // Renamed to match the forged version.
    assert_release_mismatch(stage_usb(
        TEST_PUBKEY,
        "9.9.9",
        "linux-x86_64",
        "RetakeForge_9.9.9_amd64.AppImage",
        TEST_SIG,
    ));
    // Correct version and signature, but not the signed name.
    assert_release_mismatch(stage_usb(
        TEST_PUBKEY,
        "0.2.0-alpha.1",
        "linux-x86_64",
        "renamed.AppImage",
        TEST_SIG,
    ));
}

#[test]
fn usb_refuses_signed_name_without_version_or_for_another_package() {
    for (platform, filename, signature) in [
        // alpha.4 and alpha.5 signed the macOS payload without a version, so either could be
        // replayed as any version.
        (
            "darwin-aarch64",
            MACOS_UNVERSIONED_FILENAME,
            MACOS_UNVERSIONED_SIG,
        ),
        // The .deb is signed by the same key but is not an updater payload.
        ("linux-x86_64", DEB_FILENAME, DEB_SIG),
        // A genuine installer for another platform.
        ("linux-x86_64", WINDOWS_FILENAME, WINDOWS_SIG),
    ] {
        assert_release_mismatch(stage_usb(
            NAMES_PUBKEY,
            "0.2.0-alpha.1",
            platform,
            filename,
            signature,
        ));
    }
}

#[test]
fn usb_refuses_altered_trusted_comment() {
    use base64::{engine::general_purpose::STANDARD, Engine};

    let text = String::from_utf8(STANDARD.decode(TEST_SIG).unwrap()).unwrap();
    let forged = text.replace("0.2.0-alpha.1", "9.9.9");
    assert_ne!(text, forged);
    let err = stage_usb(
        TEST_PUBKEY,
        "9.9.9",
        "linux-x86_64",
        "RetakeForge_9.9.9_amd64.AppImage",
        &STANDARD.encode(forged),
    )
    .unwrap_err();
    assert!(matches!(err, UpdaterError::SignatureInvalid(_)));
}

#[cfg(feature = "remote-updates")]
#[tokio::test]
async fn venue_mirror_refuses_old_signed_installer_with_forged_version() {
    let renamed = "RetakeForge_9.9.9_amd64.AppImage";
    let unversioned = (
        NAMES_PUBKEY,
        "darwin-aarch64",
        MACOS_UNVERSIONED_FILENAME,
        MACOS_UNVERSIONED_SIG,
    );
    for (pubkey, platform, filename, signature) in RELEASE_PAYLOADS.into_iter().chain([
        (TEST_PUBKEY, "linux-x86_64", renamed, TEST_SIG),
        unversioned,
    ]) {
        let (base_url, server) = spawn_mirror("9.9.9", platform, filename, signature).await;
        let tmp = TempDir::new().unwrap();
        let settings = UpdateSettings {
            channel: UpdateChannel::Alpha,
            custom_mirror_url: Some(base_url),
            auto_check_on_idle: false,
        };
        let mut ledger = UpdaterLedger::default();
        ledger.bump_floor("0.1.0-alpha.4");
        ledger.save(tmp.path()).unwrap();
        let result = super::fetch::download_and_stage_update(
            &settings,
            "0.1.0-alpha.4",
            platform,
            &parse_public_key(pubkey).unwrap(),
            &mut ledger,
            tmp.path(),
        )
        .await;
        server.abort();
        assert_release_mismatch(result);

        // The unverified check may be recorded, but the version floor and staging must not move.
        for state in [&ledger, &UpdaterLedger::load(tmp.path())] {
            assert_eq!(state.highest_seen_version.as_deref(), Some("0.1.0-alpha.4"));
            assert!(state.staged.is_none());
        }
        assert!(!tmp.path().join("updates").join("staging").exists());
    }
}

fn stage_genuine_linux(
    usb_dir: &std::path::Path,
    data_dir: &std::path::Path,
    ledger: &mut UpdaterLedger,
) -> Result<StagedUpdate, UpdaterError> {
    fs::write(usb_dir.join(TEST_FILENAME), TEST_PAYLOAD).unwrap();
    let manifest = manifest_json(
        "0.2.0-alpha.1",
        "linux-x86_64",
        "http://127.0.0.1:8092",
        TEST_FILENAME,
        TEST_SIG,
    );
    fs::write(usb_dir.join("latest-alpha.json"), manifest.to_string()).unwrap();
    verify_and_stage_local_bundle(
        usb_dir,
        data_dir,
        "0.1.0-alpha.4",
        "linux-x86_64",
        &parse_public_key(TEST_PUBKEY).unwrap(),
        UpdateChannel::Alpha,
        ledger,
    )
}
#[test]
fn records_from_apps_without_the_version_check_are_dropped() {
    let tmp = TempDir::new().unwrap();
    let bundle = TempDir::new().unwrap();
    let mut ledger = UpdaterLedger::default();
    stage_genuine_linux(bundle.path(), tmp.path(), &mut ledger).unwrap();
    let path = UpdaterLedger::state_path(tmp.path());
    let mut saved: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert!(!saved["staged"].is_null());
    // What 0.1.0-alpha.4 leaves behind after staging a relabelled installer.
    saved.as_object_mut().unwrap().remove("verificationPolicy");
    saved["highestSeenVersion"] = "9.9.9".into();
    fs::write(&path, saved.to_string()).unwrap();

    let migrated = UpdaterLedger::load(tmp.path());
    assert_eq!(migrated.staged, None);
    assert_eq!(migrated.highest_seen_version, None);
    stage_genuine_linux(bundle.path(), tmp.path(), &mut ledger).unwrap();
    assert!(UpdaterLedger::load(tmp.path()).staged.is_some());
}

#[test]
fn staged_installer_must_still_be_newer_when_applied() {
    let tmp = TempDir::new().unwrap();
    let bundle = TempDir::new().unwrap();
    let mut ledger = UpdaterLedger::default();
    stage_genuine_linux(bundle.path(), tmp.path(), &mut ledger).unwrap();
    assert!(ledger
        .verify_staged_integrity("0.1.0-alpha.4", "linux-x86_64")
        .is_ok());
    // The app was updated by hand while the installer was waiting.
    for current in ["0.2.0-alpha.1", "0.2.0-alpha.2"] {
        assert!(ledger
            .verify_staged_integrity(current, "linux-x86_64")
            .is_err());
    }
    assert!(ledger
        .verify_staged_integrity("0.1.0-alpha.4", "windows-x86_64")
        .is_err());
}

#[test]
fn slow_older_update_cannot_replace_a_newer_record() {
    let tmp = TempDir::new().unwrap();
    let bundle = TempDir::new().unwrap();
    // The slow download read the ledger before the USB update finished.
    let mut stale = UpdaterLedger::load(tmp.path());
    let mut usb = UpdaterLedger::default();
    let staged = stage_genuine_linux(bundle.path(), tmp.path(), &mut usb).unwrap();
    let mut older = staged.clone();
    older.version = "0.1.0-alpha.9".into();
    stale.highest_seen_version = None;

    let err = UpdaterLedger::commit_staged(tmp.path(), "0.1.0-alpha.4", &older).unwrap_err();
    assert!(matches!(err, UpdaterError::DowngradeRefused { .. }));
    let latest = UpdaterLedger::update(tmp.path(), |l| {
        l.previous_version = Some("0.1.0-alpha.4".into());
        Ok(())
    })
    .unwrap();
    assert_eq!(latest.staged, Some(staged));
    assert_eq!(
        latest.highest_seen_version.as_deref(),
        Some("0.2.0-alpha.1")
    );
}
