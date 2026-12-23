use super::adapter::{LocalRfshareAdapter, RelayConfig, TransferAdapter};
use super::governor::{BackgroundGovernor, GovernorRejection};
use super::identity::{
    compute_pairing_safety_code, random_hex_id, NodeIdentity, PendingPairingStore,
    RecipientDeviceKeypair, RecipientRegistry,
};
use super::journal::{
    ConsentBasis, PackAttachmentReceipt, ReleaseApprover, ReleaseConsentRecord,
    ReleaseRecipientEntry, ReleaseSealSummary, RemoteReleaseJournal, RemoteReleaseRecord,
    RemoteReleaseState, REMOTE_RELEASE_SCHEMA_VERSION,
};
use super::seal::{
    open_sealed_release, seal_release, EncryptedClipMetadata, PackAttachmentPayload,
    RecipientGrantSpec, SealedCiphertext, CHUNK_PLAINTEXT_BYTES,
};
use super::RemoteShareError;
use crate::updater::interlock::{InterlockBlocker, InterlockSnapshot};
use sha2::{Digest, Sha256};
use std::fs;
use tempfile::TempDir;

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

fn sample_media() -> Vec<u8> {
    // 3.5 chunks (>224 KiB) to exercise multi-chunk streaming AEAD + final-chunk flag.
    let len = CHUNK_PLAINTEXT_BYTES * 3 + 12_345;
    (0..len).map(|i| ((i * 31 + 7) % 251) as u8).collect()
}

fn future_utc() -> String {
    (chrono::Utc::now() + chrono::Duration::days(7)).to_rfc3339()
}

#[test]
fn multi_chunk_e2ee_round_trip_hides_metadata_and_blocks_unenrolled_devices() {
    let tmp = TempDir::new().unwrap();
    let node = NodeIdentity::load_or_create(tmp.path()).unwrap();
    let mut reg = RecipientRegistry::load(tmp.path()).unwrap();

    let parent_kp = RecipientDeviceKeypair::generate().unwrap();
    let stranger_kp = RecipientDeviceKeypair::generate().unwrap();
    let parent_dev = reg
        .enroll_device(
            "rec_parent_1".into(),
            "Maya Parent Phone".into(),
            parent_kp.public_key_b64(),
            false,
        )
        .unwrap();
    reg.save(tmp.path()).unwrap();

    let media = sample_media();
    let media_sha = sha256_hex(&media);
    let release_id = random_hex_id(16).unwrap();
    let meta = EncryptedClipMetadata {
        release_id: release_id.clone(),
        take_id: "take_001".into(),
        trim_revision: 2,
        trim_start_ms: 1000,
        trim_end_ms: 5000,
        exported_duration_ms: 4000,
        exported_sha256: media_sha.clone(),
        exported_bytes: media.len() as u64,
        stem: "retakeforge-20261221-095500-take001".into(),
        pack_attachment: Some(PackAttachmentPayload {
            pack_id: "diving-forge".into(),
            pack_revision: 3,
            snapshot_sha256: "a".repeat(64),
            summary_json: r#"{"diveCode":"105B","board":"3m","note":"Clean entry"}"#.into(),
        }),
    };

    let grant = RecipientGrantSpec {
        device: parent_dev.clone(),
        allow_download: false,
        not_after_utc: future_utc(),
    };
    let sealed = seal_release(&node, &meta, &media, &[grant], reg.revocation_epoch).unwrap();

    // Object name must be random, never derived from content hash.
    assert!(!sealed.object_name().contains(&media_sha[..8]));
    // Unencrypted manifest JSON must NOT leak private clip notes, dive codes, or filename stem.
    let manifest_text = serde_json::to_string(sealed.manifest()).unwrap();
    assert!(!manifest_text.contains("Clean entry"));
    assert!(!manifest_text.contains("105B"));
    assert!(!manifest_text.contains("retakeforge-20261221"));

    // Persist through fail-closed local adapter and read back.
    let adapter = LocalRfshareAdapter::new(tmp.path().join("bundles"));
    let receipt = adapter.put_sealed(&sealed).unwrap();
    assert_eq!(receipt.object_name, sealed.object_name());
    // Conditional no-clobber: second put with same object_name fails.
    assert!(matches!(
        adapter.put_sealed(&sealed),
        Err(RemoteShareError::AlreadyExists(_))
    ));
    let fetched = adapter
        .get_sealed(&receipt.object_name, &node.node_id)
        .unwrap();

    // Enrolled device decrypts exact bytes + Diving Forge note + Watch-only capability.
    let opened =
        open_sealed_release(&fetched, &parent_kp, &node.node_id, chrono::Utc::now()).unwrap();
    assert_eq!(opened.media_bytes, media);
    assert_eq!(opened.metadata, meta);
    assert!(!opened.allow_download);

    // Forged/unpaired node identity is flatly rejected even with a valid self-consistent signature.
    let forged_node = NodeIdentity::generate().unwrap();
    let forged_sealed = seal_release(
        &forged_node,
        &meta,
        &media,
        &[RecipientGrantSpec {
            device: parent_dev.clone(),
            allow_download: false,
            not_after_utc: future_utc(),
        }],
        1,
    )
    .unwrap();
    assert!(matches!(
        open_sealed_release(
            &forged_sealed,
            &parent_kp,
            &node.node_id,
            chrono::Utc::now()
        ),
        Err(RemoteShareError::Unauthorized(_))
    ));
    assert!(matches!(
        adapter.get_sealed(&receipt.object_name, &forged_node.node_id),
        Err(RemoteShareError::Unauthorized(_))
    ));

    // Unenrolled device (forwarded link / copied bundle) is flatly denied.
    let err =
        open_sealed_release(&fetched, &stranger_kp, &node.node_id, chrono::Utc::now()).unwrap_err();
    assert!(matches!(err, RemoteShareError::Unauthorized(_)));

    // Expired grant is denied using anchored time.
    let far_future = chrono::Utc::now() + chrono::Duration::days(30);
    let err = open_sealed_release(&fetched, &parent_kp, &node.node_id, far_future).unwrap_err();
    assert!(matches!(err, RemoteShareError::Expired(_)));
}

#[test]
fn tamper_capability_escalation_truncation_and_reorder_all_fail_closed() {
    let tmp = TempDir::new().unwrap();
    let node = NodeIdentity::load_or_create(tmp.path()).unwrap();
    let kp = RecipientDeviceKeypair::generate().unwrap();
    let mut reg = RecipientRegistry::default();
    let dev = reg
        .enroll_device(
            "rec_1".into(),
            "Device 1".into(),
            kp.public_key_b64(),
            false,
        )
        .unwrap();

    let media = sample_media();
    let meta = EncryptedClipMetadata {
        release_id: random_hex_id(16).unwrap(),
        take_id: "take_002".into(),
        trim_revision: 1,
        trim_start_ms: 0,
        trim_end_ms: 6000,
        exported_duration_ms: 6000,
        exported_sha256: sha256_hex(&media),
        exported_bytes: media.len() as u64,
        stem: "retakeforge-20261221-095600-take002".into(),
        pack_attachment: None,
    };
    let sealed = seal_release(
        &node,
        &meta,
        &media,
        &[RecipientGrantSpec {
            device: dev,
            allow_download: false,
            not_after_utc: future_utc(),
        }],
        1,
    )
    .unwrap();

    // 1. Flip 1 bit in ciphertext: manifest digest + chunk AEAD must reject.
    let mut bad_blob = sealed.ciphertext_bytes().to_vec();
    bad_blob[20] ^= 0x01;
    assert!(SealedCiphertext::from_verified_storage(
        sealed.manifest().clone(),
        bad_blob,
        &node.node_id
    )
    .is_err());

    // 2. Attempt capability escalation (allow_download false -> true) in manifest:
    // fails both node signature verification AND wrap AAD binding.
    let mut escalated = sealed.manifest().clone();
    escalated.body.wraps[0].allow_download = true;
    assert!(SealedCiphertext::from_verified_storage(
        escalated,
        sealed.ciphertext_bytes().to_vec(),
        &node.node_id
    )
    .is_err());

    // 3. Truncate final chunk: manifest digest + chunk framing must reject.
    let mut truncated_blob = sealed.ciphertext_bytes().to_vec();
    truncated_blob.truncate(truncated_blob.len() - 32);
    assert!(SealedCiphertext::from_verified_storage(
        sealed.manifest().clone(),
        truncated_blob,
        &node.node_id
    )
    .is_err());

    // 4. Low-order Curve25519 point (order 4) produces non-contributory DH and must be rejected.
    use base64::Engine;
    let low_order_bytes: [u8; 32] = [
        0xe0, 0xeb, 0x7a, 0x7c, 0x3b, 0x41, 0xb8, 0xae, 0x16, 0x56, 0xe3, 0xfa, 0xf1, 0x9f, 0xc4,
        0x6a, 0xda, 0x09, 0x8d, 0xeb, 0x9c, 0x32, 0xb1, 0xfd, 0x86, 0x62, 0x05, 0x16, 0x5f, 0x49,
        0xb8, 0x00,
    ];
    let low_order_b64 = base64::engine::general_purpose::STANDARD.encode(low_order_bytes);
    let mut reg_weak = RecipientRegistry::default();
    let weak_dev = reg_weak
        .enroll_device("rec_weak".into(), "Weak Point".into(), low_order_b64, false)
        .unwrap();
    let err = seal_release(
        &node,
        &meta,
        &media,
        &[RecipientGrantSpec {
            device: weak_dev,
            allow_download: false,
            not_after_utc: future_utc(),
        }],
        1,
    )
    .unwrap_err();
    assert!(matches!(err, RemoteShareError::Crypto(_)));
}

#[test]
fn pairing_safety_code_revocation_schema_floor_and_restore_fence() {
    let tmp = TempDir::new().unwrap();
    let node_a = NodeIdentity::load_or_create(tmp.path()).unwrap();
    let kp = RecipientDeviceKeypair::generate().unwrap();
    let mitm_kp = RecipientDeviceKeypair::generate().unwrap();

    // Safety code matches for same key and changes on MITM substitution.
    let code_ok = compute_pairing_safety_code(&node_a.node_id, &kp.public_key_b64(), "inv-123");
    let code_mitm =
        compute_pairing_safety_code(&node_a.node_id, &mitm_kp.public_key_b64(), "inv-123");
    assert_eq!(code_ok.len(), 6);
    assert_ne!(code_ok, code_mitm);

    // Commit-then-reveal pairing store: wrong code invalidates invite; valid code works once.
    let mut pairings = PendingPairingStore::default();
    let ch1 = pairings
        .begin(&node_a.node_id, &kp.public_key_b64())
        .unwrap();
    let wrong_code = if ch1.safety_code == "000000" {
        "111111"
    } else {
        "000000"
    };
    assert!(matches!(
        pairings.verify_and_consume(&ch1.invite_id, wrong_code),
        Err(RemoteShareError::Unauthorized(_))
    ));
    // Invite is single-use even after failure.
    assert!(matches!(
        pairings.verify_and_consume(&ch1.invite_id, &ch1.safety_code),
        Err(RemoteShareError::Unauthorized(_))
    ));
    let ch2 = pairings
        .begin(&node_a.node_id, &kp.public_key_b64())
        .unwrap();
    let committed = pairings
        .verify_and_consume(&ch2.invite_id, &ch2.safety_code)
        .unwrap();
    assert_eq!(committed, kp.public_key_b64());
    // Replay of consumed invite fails.
    assert!(matches!(
        pairings.verify_and_consume(&ch2.invite_id, &ch2.safety_code),
        Err(RemoteShareError::Unauthorized(_))
    ));

    // Revoking a device bumps revocation_epoch and blocks sealing.
    let mut reg = RecipientRegistry::default();
    let dev = reg
        .enroll_device(
            "rec_2".into(),
            "Coach iPad".into(),
            kp.public_key_b64(),
            true,
        )
        .unwrap();
    let revoked = reg.revoke_device(&dev.device_id).unwrap();
    assert!(!revoked.is_active());
    assert_eq!(reg.revocation_epoch, 2);

    let media = b"tiny-fmp4-clip";
    let meta = EncryptedClipMetadata {
        release_id: "rel_revoked_test".into(),
        take_id: "take_003".into(),
        trim_revision: 1,
        trim_start_ms: 0,
        trim_end_ms: 1000,
        exported_duration_ms: 1000,
        exported_sha256: sha256_hex(media),
        exported_bytes: media.len() as u64,
        stem: "retakeforge-20261221-095700-take003".into(),
        pack_attachment: None,
    };
    let err = seal_release(
        &node_a,
        &meta,
        media,
        &[RecipientGrantSpec {
            device: revoked,
            allow_download: false,
            not_after_utc: future_utc(),
        }],
        reg.revocation_epoch,
    )
    .unwrap_err();
    assert!(matches!(err, RemoteShareError::Unauthorized(_)));

    // Crash-safe journal + replacement-node SuspendedByRestore + audit hash chain.
    let lib_dir = tmp.path().join("library");
    let journal = RemoteReleaseJournal::open(&lib_dir).unwrap();
    let rec = RemoteReleaseRecord {
        schema_version: REMOTE_RELEASE_SCHEMA_VERSION,
        release_id: "rel_active_001".into(),
        node_id: node_a.node_id.clone(),
        take_id: "take_003".into(),
        object_sha256: sha256_hex(media),
        trim_revision: 1,
        trim_start_ms: 0,
        trim_end_ms: 1000,
        exported_sha256: sha256_hex(media),
        exported_bytes: media.len() as u64,
        exported_duration_ms: 1000,
        approver: ReleaseApprover {
            actor_id: "coach_1".into(),
            device_id: "desk_1".into(),
        },
        consent: ReleaseConsentRecord {
            basis: ConsentBasis::Guardian,
            subject_ids: vec!["athlete_1".into()],
            confirmed_at_utc: chrono::Utc::now().to_rfc3339(),
            reviewed_exported_sha256: sha256_hex(media),
        },
        pack_attachment: Some(PackAttachmentReceipt {
            pack_id: "diving-forge".into(),
            pack_revision: 1,
            snapshot_sha256: "b".repeat(64),
            consent_confirmed: true,
        }),
        recipients: vec![ReleaseRecipientEntry {
            recipient_id: "rec_2".into(),
            device_id: dev.device_id.clone(),
            device_key_fp: dev.device_key_fp.clone(),
            view: true,
            download: false,
            not_after_utc: future_utc(),
        }],
        seal: Some(ReleaseSealSummary {
            suite: super::seal::SEAL_SUITE_ID.into(),
            object_name: "abc123.rfblob".into(),
            ciphertext_sha256: "c".repeat(64),
            ciphertext_bytes: 128,
            wrap_ids: vec!["w1".into()],
        }),
        adapter_id: "local_rfshare_bundle".into(),
        destination_sha256: None,
        revocation_epoch: 1,
        state: RemoteReleaseState::Published,
        revoked_at_utc: None,
        revocation_note: None,
    };
    journal.save_record(&rec).unwrap();
    journal
        .append_audit(
            &node_a.node_id,
            "publish_release",
            &rec.release_id,
            "published",
        )
        .unwrap();
    assert_eq!(journal.verify_audit_chain().unwrap(), 1);

    // Simulate restoring the library onto a replacement node (new Ed25519 identity).
    let node_b = NodeIdentity::generate().unwrap();
    assert_ne!(node_a.node_id, node_b.node_id);
    let suspended = journal.suspend_foreign_node_releases(&node_b).unwrap();
    assert_eq!(suspended, 1);
    let reloaded = journal.load_record(&rec.release_id).unwrap();
    assert_eq!(reloaded.state, RemoteReleaseState::SuspendedByRestore);
    assert_eq!(journal.verify_audit_chain().unwrap(), 2);

    // Tampering with audit.ndjson breaks chain verification.
    let audit_path = lib_dir.join("remote_releases").join("audit.ndjson");
    let raw_audit = fs::read_to_string(&audit_path).unwrap();
    fs::write(&audit_path, raw_audit.replace("published", "tampered")).unwrap();
    assert!(journal.verify_audit_chain().is_err());

    // Path traversal in load_record is strictly rejected before touching disk.
    assert!(matches!(
        journal.load_record("../../remote_share/node_identity"),
        Err(RemoteShareError::InvalidInput(_))
    ));
    assert!(matches!(
        journal.load_record("/etc/passwd"),
        Err(RemoteShareError::InvalidInput(_))
    ));

    // Newer min_reader_schema refuses to open rather than silently skipping intents.
    let future_lib = tmp.path().join("future_lib");
    let future_rr = future_lib.join("remote_releases");
    fs::create_dir_all(&future_rr).unwrap();
    fs::write(
        future_rr.join("schema.json"),
        r#"{"minReaderSchema":99,"updatedAtUtc":"2027-01-01T00:00:00Z"}"#,
    )
    .unwrap();
    assert!(matches!(
        RemoteReleaseJournal::open(&future_lib),
        Err(RemoteShareError::UnsupportedSchema { required: 99, .. })
    ));
}

#[test]
fn background_governor_yields_to_live_practice_and_caps_concurrency() {
    let gov = BackgroundGovernor::new();
    let busy_practice = InterlockSnapshot {
        live_delay_playback_active: true,
        ..Default::default()
    };
    assert_eq!(
        gov.try_admit(&busy_practice).err(),
        Some(GovernorRejection::PausedForPractice(vec![
            InterlockBlocker::LiveDelayPlaybackActive
        ]))
    );

    let idle = InterlockSnapshot::default();
    let permit = gov.try_admit(&idle).unwrap();
    assert_eq!(gov.available_permits(), 0);
    assert_eq!(gov.try_admit(&idle).err(), Some(GovernorRejection::Busy));
    drop(permit);
    assert_eq!(gov.available_permits(), 1);

    let cfg = RelayConfig::default();
    assert_eq!(cfg.iroh_relay_url, None);
    assert_eq!(cfg.mailbox_url, None);
}
