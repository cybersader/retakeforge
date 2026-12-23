use super::*;
use crate::remote_share::{
    authority::Action,
    config::{PersistedTransportConfig, RemoteShareTransportMode},
    identity::{random_hex_id, NodeIdentity, RecipientRegistry},
    journal::*,
    publish::{
        confirm_and_stage_release, mark_iroh_release_published, PendingRemoteShareStore,
        PrepareRemoteReleaseRequest, RecipientGrantRequest, ShareClipSummary,
    },
    seal::*,
};
use crate::{stitcher::fmp4, video::MediaFrame};
use chrono::Utc;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

fn movie() -> Vec<u8> {
    // One synthetic 16x16 black OpenH264 IDR, repeated in fMP4 fragments.
    let mut out = fmp4::create_init_segment(&[
        23, 0, 0, 0, 0, 1, 66, 192, 20, 255, 225, 0, 12, 103, 66, 192, 20, 140, 105, 204, 4, 7,
        132, 66, 53, 1, 0, 4, 104, 206, 60, 128,
    ])
    .unwrap();
    let frames: Vec<_> = (0..120)
        .map(|i| MediaFrame {
            is_video: true,
            timestamp_ms: i * 1000 / 30,
            data: vec![
                23, 1, 0, 0, 0, 0, 0, 0, 11, 101, 184, 0, 4, 9, 228, 197, 0, 1, 25, 252,
            ],
        })
        .collect();
    for n in 0..44 {
        out.extend(fmp4::create_media_segment(&frames, n + 1, u64::from(n) * 360000).unwrap());
    }
    assert!(out.len() > 2 * CHUNK_PLAINTEXT_BYTES);
    out
}

struct Setup {
    dir: TempDir,
    node: NodeIdentity,
    device: RecipientDeviceKeypair,
    record: RemoteReleaseRecord,
    journal: RemoteReleaseJournal,
    authority: ReleaseAuthority,
    sealed: Arc<SealedCiphertext>,
    request: PullRequest,
    server: ShareEndpoint,
    client: ShareEndpoint,
    practice: watch::Sender<InterlockSnapshot>,
    _client_signal: watch::Sender<InterlockSnapshot>,
}

async fn endpoint() -> (watch::Sender<InterlockSnapshot>, ShareEndpoint) {
    let (tx, rx) = watch::channel(InterlockSnapshot::default());
    let endpoint = ShareEndpoint::bind(
        &RelayConfig::default(),
        "127.0.0.1:0".parse().unwrap(),
        BackgroundGovernor::new(),
        rx,
    )
    .await
    .unwrap();
    (tx, endpoint)
}

impl Setup {
    async fn new(download: bool) -> Self {
        let dir = TempDir::new().unwrap();
        let node = NodeIdentity::load_or_create(dir.path()).unwrap();
        let device = RecipientDeviceKeypair::generate().unwrap();
        let mut registry = RecipientRegistry::default();
        let enrolled = registry
            .enroll_device(
                "recipient".into(),
                "phone".into(),
                device.public_key_b64(),
                true,
            )
            .unwrap();
        registry.save(dir.path()).unwrap();
        let media = movie();
        let hash = format!("{:x}", Sha256::digest(&media));
        let release_id = random_hex_id(16).unwrap();
        let meta = EncryptedClipMetadata {
            release_id: release_id.clone(),
            take_id: "take".into(),
            trim_revision: 1,
            trim_start_ms: 0,
            trim_end_ms: 176000,
            exported_duration_ms: 176000,
            exported_sha256: hash.clone(),
            exported_bytes: media.len() as u64,
            stem: "private".into(),
            pack_attachment: None,
        };
        let expiry = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
        let grant = RecipientGrantSpec {
            device: enrolled.clone(),
            allow_download: download,
            not_after_utc: expiry.clone(),
        };
        // A second device was sealed in the same batch. Its wrap must stay private.
        let other = registry
            .enroll_device(
                "another-recipient".into(),
                "tablet".into(),
                RecipientDeviceKeypair::generate().unwrap().public_key_b64(),
                false,
            )
            .unwrap();
        let other_grant = RecipientGrantSpec {
            device: other,
            allow_download: false,
            not_after_utc: expiry.clone(),
        };
        let sealed =
            Arc::new(seal_release(&node, &meta, &media, &[grant, other_grant], 1).unwrap());
        let body = &sealed.manifest().body;
        let record = RemoteReleaseRecord {
            schema_version: REMOTE_RELEASE_SCHEMA_VERSION,
            release_id: release_id.clone(),
            node_id: node.node_id.clone(),
            take_id: meta.take_id,
            object_sha256: hash.clone(),
            trim_revision: 1,
            trim_start_ms: 0,
            trim_end_ms: meta.trim_end_ms,
            exported_sha256: hash.clone(),
            exported_bytes: media.len() as u64,
            exported_duration_ms: meta.exported_duration_ms,
            approver: ReleaseApprover {
                actor_id: "owner".into(),
                device_id: "desk".into(),
            },
            consent: ReleaseConsentRecord {
                basis: ConsentBasis::SelfSubject,
                subject_ids: vec!["owner".into()],
                confirmed_at_utc: Utc::now().to_rfc3339(),
                reviewed_exported_sha256: hash,
            },
            pack_attachment: None,
            recipients: vec![ReleaseRecipientEntry {
                recipient_id: enrolled.recipient_id,
                device_id: enrolled.device_id.clone(),
                device_key_fp: enrolled.device_key_fp,
                view: true,
                download,
                not_after_utc: expiry,
            }],
            seal: Some(ReleaseSealSummary {
                suite: body.suite.clone(),
                object_name: body.object_name.clone(),
                ciphertext_sha256: body.ciphertext_sha256.clone(),
                ciphertext_bytes: body.ciphertext_bytes,
                wrap_ids: vec![body.wraps[0].wrap_id.clone()],
            }),
            adapter_id: "iroh".into(),
            destination_sha256: None,
            revocation_epoch: 1,
            state: RemoteReleaseState::Published,
            revoked_at_utc: None,
            revocation_note: None,
        };
        let library = dir.path().join("library");
        let journal = RemoteReleaseJournal::open(&library).unwrap();
        journal.save_record(&record).unwrap();
        let authority = ReleaseAuthority::new(node.clone(), dir.path().into(), library, Utc::now());
        let request = PullRequest {
            release_id,
            device_id: enrolled.device_id,
            revocation_epoch: 1,
            action: Action::View,
        };
        let (practice, server) = endpoint().await;
        let (_client_signal, client) = endpoint().await;
        Self {
            dir,
            node,
            device,
            record,
            journal,
            authority,
            sealed,
            request,
            server,
            client,
            practice,
            _client_signal,
        }
    }

    fn addr(&self) -> EndpointAddr {
        let addr = self.server.addr();
        assert!(addr.ip_addrs().any(|a| a.ip().is_loopback()));
        addr
    }

    async fn serve(&self) -> Result<()> {
        self.server
            .serve_one(&self.authority, self.sealed.clone())
            .await
    }

    async fn open(
        &self,
        device: &RecipientDeviceKeypair,
        request: PullRequest,
    ) -> (Connection, SendStream, RecvStream) {
        let conn = self
            .client
            .endpoint
            .connect(self.addr(), ALPN)
            .await
            .unwrap();
        let (mut tx, mut rx) = conn.open_bi().await.unwrap();
        tx.write_all(&[1]).await.unwrap();
        let challenge: Challenge = read_json(&mut rx, CONTROL_LIMIT).await.unwrap();
        let proof = challenge
            .answer(
                &binding(&conn).unwrap(),
                &self.node.node_id,
                self.client.endpoint.secret_key(),
                device,
                request,
            )
            .unwrap();
        write_json(&mut tx, &proof, CONTROL_LIMIT).await.unwrap();
        (conn, tx, rx)
    }

    async fn assert_denied(&self, device: &RecipientDeviceKeypair, request: PullRequest) {
        let receive = async {
            let (_conn, _tx, mut rx) = self.open(device, request).await;
            // Check the raw response through FIN, not just a client error.
            assert_eq!(rx.read_to_end(4).await.unwrap(), [0; 4]);
        };
        let (sent, ()) = tokio::join!(self.serve(), receive);
        assert_eq!(sent, Err(denied()));
        assert_eq!(self.server.governor.available_permits(), 1);
    }

    fn revoke_device(&self) {
        let mut reg = RecipientRegistry::load(self.dir.path()).unwrap();
        reg.revoke_device(&self.request.device_id).unwrap();
        reg.save(self.dir.path()).unwrap();
    }
}

#[tokio::test]
async fn offline_pull_pins_node_ignores_forwarded_relay_and_opens_exact_fmp4() {
    for download in [false, true] {
        let s = Setup::new(download).await;
        let forwarded = s
            .addr()
            .with_relay_url("https://never.invalid".parse().unwrap());
        for ep in [&s.server, &s.client] {
            assert!(ep.endpoint.address_lookup().unwrap().is_empty());
            assert!(ep.addr().relay_urls().next().is_none());
            assert_eq!(ep.destination(&forwarded), s.addr());
        }
        let mut request = s.request.clone();
        if download {
            request.action = Action::Download;
        }
        let (server, result) = tokio::join!(
            s.serve(),
            s.client
                .pull(&forwarded, &s.node.node_id, &s.device, request)
        );
        server.unwrap();
        let received = result.unwrap();
        assert_eq!(received.ciphertext_bytes(), s.sealed.ciphertext_bytes());
        assert_eq!(s.sealed.manifest().body.wraps.len(), 2);
        assert_eq!(received.manifest().body.wraps.len(), 1);
        assert_eq!(
            received.manifest().body.wraps[0].device_id,
            s.request.device_id
        );
        let opened =
            open_sealed_release(&received, &s.device, &s.node.node_id, Utc::now()).unwrap();
        assert_eq!(opened.media_bytes, movie());
        assert_eq!(opened.allow_download, download);
        assert_eq!(s.journal.verify_audit_chain().unwrap(), 1);
        let (_, wrong_pin) = tokio::join!(
            s.serve(),
            s.client
                .pull(&forwarded, "different-node", &s.device, s.request.clone())
        );
        assert_eq!(wrong_pin.unwrap_err(), PullError::Denied);
        assert_eq!(s.journal.verify_audit_chain().unwrap(), 1);
    }
}

#[tokio::test]
async fn no_manifest_or_ciphertext_for_wrong_device_action_epoch_or_practice() {
    let s = Setup::new(false).await;
    s.assert_denied(
        &RecipientDeviceKeypair::generate().unwrap(),
        s.request.clone(),
    )
    .await;
    s.assert_denied(
        &s.device,
        PullRequest {
            device_id: "unknown".into(),
            ..s.request.clone()
        },
    )
    .await;
    s.assert_denied(
        &s.device,
        PullRequest {
            action: Action::Download,
            ..s.request.clone()
        },
    )
    .await;
    s.assert_denied(
        &s.device,
        PullRequest {
            revocation_epoch: 0,
            ..s.request.clone()
        },
    )
    .await;
    s.practice
        .send(InterlockSnapshot {
            live_delay_playback_active: true,
            ..Default::default()
        })
        .unwrap();
    s.assert_denied(&s.device, s.request.clone()).await;
    s.practice.send(Default::default()).unwrap();
    s.revoke_device();
    s.assert_denied(&s.device, s.request.clone()).await;
    assert_eq!(s.journal.verify_audit_chain().unwrap(), 0);
}

#[tokio::test]
async fn only_published_current_grants_can_disclose() {
    let mut s = Setup::new(false).await;
    for state in [
        RemoteReleaseState::SuspendedByRestore,
        RemoteReleaseState::Expired,
        RemoteReleaseState::Revoked,
        RemoteReleaseState::AwaitingRelease,
        RemoteReleaseState::OutcomeUnknown,
    ] {
        s.journal
            .save_record(&RemoteReleaseRecord {
                state,
                ..s.record.clone()
            })
            .unwrap();
        s.assert_denied(&s.device, s.request.clone()).await;
    }
    let mut changed = s.record.clone();
    changed.seal.as_mut().unwrap().ciphertext_sha256 = "0".repeat(64);
    s.journal.save_record(&changed).unwrap();
    s.assert_denied(&s.device, s.request.clone()).await;
    s.journal.save_record(&s.record).unwrap();
    s.authority = ReleaseAuthority::new(
        s.node.clone(),
        s.dir.path().into(),
        s.dir.path().join("library"),
        Utc::now() + chrono::Duration::days(1),
    );
    s.assert_denied(&s.device, s.request.clone()).await;
}

#[tokio::test]
async fn revocation_and_practice_interrupt_blocked_streams_without_another_read() {
    for reason in ["device", "device_by_key", "release", "practice"] {
        let s = Setup::new(false).await;
        let receive = async {
            let mut request = s.request.clone();
            if reason == "device_by_key" {
                request.device_id = s.device.device_key_fp();
            }
            let (conn, mut tx, mut rx) = s.open(&s.device, request).await;
            let _: SignedSealedManifest = read_json(&mut rx, MANIFEST_LIMIT).await.unwrap();
            tx.write_all(&[1]).await.unwrap();
            let mut frame = vec![0; SEALED_FRAME_BYTES];
            rx.read_exact(&mut frame).await.unwrap();
            assert_eq!(&frame, &s.sealed.ciphertext_bytes()[..SEALED_FRAME_BYTES]);
            assert_eq!(s.server.governor.available_permits(), 0);
            match reason {
                "device" | "device_by_key" => s.revoke_device(),
                "release" => {
                    s.journal
                        .revoke_release(&s.record.release_id, &s.node.node_id, 2, "stop")
                        .unwrap();
                }
                _ => s
                    .practice
                    .send(InterlockSnapshot {
                        live_delay_playback_active: true,
                        ..Default::default()
                    })
                    .unwrap(),
            }
            timeout(Duration::from_secs(2), conn.closed())
                .await
                .expect("server must abort without waiting for a chunk request");
            assert!(rx.read_to_end(SEALED_FRAME_BYTES).await.is_err());
        };
        let (result, ()) = tokio::join!(s.serve(), receive);
        assert_eq!(result, Err(denied()));
        assert_eq!(s.server.governor.available_permits(), 1);
    }
}

#[tokio::test]
async fn naming_an_enrolled_key_without_holding_it_is_denied() {
    let s = Setup::new(false).await;
    let by_key = PullRequest {
        device_id: s.device.device_key_fp(),
        ..s.request.clone()
    };
    let stranger = RecipientDeviceKeypair::generate().unwrap();
    s.assert_denied(&stranger, by_key.clone()).await;
    let own_key = PullRequest {
        device_id: stranger.device_key_fp(),
        ..s.request.clone()
    };
    s.assert_denied(&stranger, own_key).await;
    s.revoke_device();
    s.assert_denied(&s.device, by_key).await;
    assert_eq!(s.journal.verify_audit_chain().unwrap(), 0);
}

#[tokio::test]
async fn practice_interrupts_a_recipient_that_is_still_waiting() {
    let s = Setup::new(false).await;
    // Nobody serves this connection, so the pull can only end through practice.
    let addr = s.addr();
    let pull = s
        .client
        .pull(&addr, &s.node.node_id, &s.device, s.request.clone());
    let practice = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(s.client.governor.available_permits(), 0);
        s._client_signal
            .send_modify(|p| p.creator_recording_active = true);
    };
    let (result, ()) = timeout(Duration::from_secs(5), async {
        tokio::join!(pull, practice)
    })
    .await
    .unwrap();
    assert_eq!(result.unwrap_err(), PullError::PausedForPractice);
    assert_eq!(s.client.governor.available_permits(), 1);
}

#[tokio::test]
async fn challenge_cannot_be_replayed_or_repurposed_by_the_same_peer() {
    let s = Setup::new(true).await;
    let peer = s.client.endpoint.secret_key();
    let issue = || s.authority.challenge([7; 32], peer.public()).unwrap();
    let pending = issue();
    let answer = || {
        pending
            .challenge
            .answer(
                &[7; 32],
                &s.node.node_id,
                peer,
                &s.device,
                s.request.clone(),
            )
            .unwrap()
    };
    assert!(s.authority.authorize(issue(), answer(), &s.sealed).is_err());
    let mut changed = answer();
    changed.request.action = Action::Download;
    assert!(s.authority.authorize(pending, changed, &s.sealed).is_err());
    assert_eq!(s.journal.verify_audit_chain().unwrap(), 0);
}

#[test]
fn relay_is_opt_in_https_only_and_not_vendor_locked() {
    assert!(relay(&RelayConfig::default()).unwrap().is_none());
    let config = |url: &str| RelayConfig {
        iroh_relay_url: Some(url.into()),
        mailbox_url: None,
    };
    for invalid in [
        "http://localhost:8080",
        "https://a:b@venue.invalid",
        "https://venue.invalid?secret",
        "bad",
    ] {
        assert!(relay(&config(invalid)).is_err());
    }
    assert_eq!(
        relay(&config("https://venue.invalid:8443"))
            .unwrap()
            .unwrap()
            .as_str(),
        "https://venue.invalid:8443/"
    );
}

async fn assert_staged_denied(
    server: &ShareEndpoint,
    client: &ShareEndpoint,
    authority: &ReleaseAuthority,
    node_id: &str,
    device: &RecipientDeviceKeypair,
    request: PullRequest,
) {
    let addr = server.addr();
    let receive = async {
        let conn = client.endpoint.connect(addr, ALPN).await.unwrap();
        let (mut tx, mut rx) = conn.open_bi().await.unwrap();
        tx.write_all(&[1]).await.unwrap();
        let challenge: Challenge = read_json(&mut rx, CONTROL_LIMIT).await.unwrap();
        let proof = challenge
            .answer(
                &binding(&conn).unwrap(),
                node_id,
                client.endpoint.secret_key(),
                device,
                request,
            )
            .unwrap();
        write_json(&mut tx, &proof, CONTROL_LIMIT).await.unwrap();
        assert_eq!(rx.read_to_end(4).await.unwrap(), [0; 4]);
    };
    let (sent, ()) = tokio::join!(server.serve_staged_one(authority), receive);
    assert_eq!(sent, Err(denied()));
    assert_eq!(server.governor.available_permits(), 1);
}

#[tokio::test]
async fn staged_iroh_release_publishes_serves_from_disk_and_honors_revocation() {
    let dir = TempDir::new().unwrap();
    let library = dir.path().join("library");
    PersistedTransportConfig {
        mode: RemoteShareTransportMode::Iroh,
        relay: RelayConfig::default(),
    }
    .save(dir.path())
    .unwrap();

    let device = RecipientDeviceKeypair::generate().unwrap();
    let other_device_key = RecipientDeviceKeypair::generate().unwrap();
    let mut registry = RecipientRegistry::default();
    let enrolled = registry
        .enroll_device(
            "athlete-1".into(),
            "coach-phone".into(),
            device.public_key_b64(),
            false,
        )
        .unwrap();
    let other_enrolled = registry
        .enroll_device(
            "athlete-2".into(),
            "other-tablet".into(),
            other_device_key.public_key_b64(),
            true,
        )
        .unwrap();
    registry.save(dir.path()).unwrap();

    let media = movie();
    let hash = format!("{:x}", Sha256::digest(&media));
    let pack = PackAttachmentPayload {
        pack_id: "diving-forge".into(),
        pack_revision: 2,
        snapshot_sha256: "c".repeat(64),
        summary_json: r#"{"diveCode":"405C"}"#.into(),
    };
    let expiry = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    let mut store = PendingRemoteShareStore::default();
    let preview = store
        .prepare(
            dir.path(),
            PrepareRemoteReleaseRequest {
                clip: ShareClipSummary {
                    take_id: "take-staged-1".into(),
                    object_sha256: "d".repeat(64),
                    trim_revision: 4,
                    trim_start_ms: 500,
                    trim_end_ms: 176_500,
                    exported_duration_ms: 176_000,
                    exported_bytes: media.len() as u64,
                    exported_sha256: hash.clone(),
                    stem: "staged-iroh-clip".into(),
                    pack_attachment: Some(pack.clone()),
                },
                approver: ReleaseApprover {
                    actor_id: "owner".into(),
                    device_id: "desk".into(),
                },
                consent_basis: ConsentBasis::SelfSubject,
                subject_ids: vec!["athlete-1".into()],
                pack_consent_confirmed: true,
                recipients: vec![
                    RecipientGrantRequest {
                        device_id: enrolled.device_id.clone(),
                        allow_download: Some(false),
                        not_after_utc: expiry.clone(),
                    },
                    RecipientGrantRequest {
                        device_id: other_enrolled.device_id.clone(),
                        allow_download: Some(true),
                        not_after_utc: expiry,
                    },
                ],
            },
        )
        .unwrap();
    assert_eq!(preview.adapter_id, "iroh_direct");
    assert_eq!(preview.transport_mode, RemoteShareTransportMode::Iroh);

    let (record, sealed) = confirm_and_stage_release(
        &mut store,
        dir.path(),
        &library,
        &preview.intent_id,
        &preview.consent_snapshot_sha256,
        &media,
    )
    .unwrap();
    assert_eq!(record.state, RemoteReleaseState::StagedEncrypted);
    assert_eq!(record.adapter_id, "iroh_direct");
    drop(sealed);

    let node = NodeIdentity::load_or_create(dir.path()).unwrap();
    let authority =
        ReleaseAuthority::new(node.clone(), dir.path().into(), library.clone(), Utc::now());
    let (_server_practice, server) = endpoint().await;
    let (_client_practice, client) = endpoint().await;
    let addr = server.addr();

    let view_request = PullRequest {
        release_id: record.release_id.clone(),
        device_id: enrolled.device_id.clone(),
        revocation_epoch: record.revocation_epoch,
        action: Action::View,
    };
    // StagedEncrypted cannot be pulled before the listener marks the release Published.
    assert_staged_denied(
        &server,
        &client,
        &authority,
        &node.node_id,
        &device,
        view_request.clone(),
    )
    .await;

    let record = mark_iroh_release_published(dir.path(), &library, &record.release_id).unwrap();
    assert_eq!(record.state, RemoteReleaseState::Published);
    let journal = RemoteReleaseJournal::open(&library).unwrap();
    let audit = journal.read_audit_log().unwrap();
    assert_eq!(audit.len(), 2);
    assert_eq!(audit[0].action, "stage_release");
    assert_eq!(audit[0].outcome, "staged_encrypted");
    assert_eq!(audit[1].action, "publish_release");
    assert_eq!(audit[1].outcome, "iroh_direct:published");

    // Framed ciphertext size limit applies to iroh mode in prepare as well.
    let mut oversized_req = PrepareRemoteReleaseRequest {
        clip: ShareClipSummary {
            take_id: "take-oversized".into(),
            object_sha256: "d".repeat(64),
            trim_revision: 1,
            trim_start_ms: 0,
            trim_end_ms: 1000,
            exported_duration_ms: 1000,
            exported_bytes: PAYLOAD_LIMIT as u64,
            exported_sha256: hash.clone(),
            stem: "oversized-iroh-clip".into(),
            pack_attachment: None,
        },
        approver: ReleaseApprover {
            actor_id: "owner".into(),
            device_id: "desk".into(),
        },
        consent_basis: ConsentBasis::SelfSubject,
        subject_ids: vec![],
        pack_consent_confirmed: false,
        recipients: vec![RecipientGrantRequest {
            device_id: enrolled.device_id.clone(),
            allow_download: Some(false),
            not_after_utc: (Utc::now() + chrono::Duration::hours(1)).to_rfc3339(),
        }],
    };
    assert!(store.prepare(dir.path(), oversized_req.clone()).is_err());
    oversized_req.clip.exported_bytes = 1024;
    assert!(store.prepare(dir.path(), oversized_req).is_ok());
    let (served, pulled) = tokio::join!(
        server.serve_staged_one(&authority),
        client.pull(&addr, &node.node_id, &device, view_request.clone())
    );
    served.unwrap();
    let received = pulled.unwrap();
    assert_eq!(received.manifest().body.wraps.len(), 1);
    assert_eq!(
        received.manifest().body.wraps[0].device_id,
        enrolled.device_id
    );
    let opened = open_sealed_release(&received, &device, &node.node_id, Utc::now()).unwrap();
    assert_eq!(opened.media_bytes, media);
    assert!(!opened.allow_download);
    assert_eq!(
        opened.metadata,
        EncryptedClipMetadata {
            release_id: record.release_id.clone(),
            take_id: "take-staged-1".into(),
            trim_revision: 4,
            trim_start_ms: 500,
            trim_end_ms: 176_500,
            exported_duration_ms: 176_000,
            exported_sha256: hash,
            exported_bytes: media.len() as u64,
            stem: "staged-iroh-clip".into(),
            pack_attachment: Some(pack),
        }
    );
    assert_eq!(journal.verify_audit_chain().unwrap(), 3);

    // Unauthenticated key, unknown release, malformed release ID, and disallowed download
    // must all receive the exact same uniform denial without appending audit entries.
    let rogue_key = RecipientDeviceKeypair::generate().unwrap();
    assert_staged_denied(
        &server,
        &client,
        &authority,
        &node.node_id,
        &rogue_key,
        view_request.clone(),
    )
    .await;
    assert_staged_denied(
        &server,
        &client,
        &authority,
        &node.node_id,
        &device,
        PullRequest {
            release_id: random_hex_id(16).unwrap(),
            ..view_request.clone()
        },
    )
    .await;
    assert_staged_denied(
        &server,
        &client,
        &authority,
        &node.node_id,
        &device,
        PullRequest {
            release_id: "../escape".into(),
            ..view_request.clone()
        },
    )
    .await;
    assert_staged_denied(
        &server,
        &client,
        &authority,
        &node.node_id,
        &device,
        PullRequest {
            action: Action::Download,
            ..view_request.clone()
        },
    )
    .await;
    assert_eq!(journal.verify_audit_chain().unwrap(), 3);

    // Revoking the second device immediately blocks its pulls uniformly.
    let mut updated_reg = RecipientRegistry::load(dir.path()).unwrap();
    updated_reg
        .revoke_device(&other_enrolled.device_id)
        .unwrap();
    updated_reg.save(dir.path()).unwrap();
    assert_staged_denied(
        &server,
        &client,
        &authority,
        &node.node_id,
        &other_device_key,
        PullRequest {
            device_id: other_enrolled.device_id,
            action: Action::Download,
            ..view_request.clone()
        },
    )
    .await;

    // Revoking the release immediately blocks subsequent pulls from the original device.
    journal
        .revoke_release(
            &record.release_id,
            &node.node_id,
            record.revocation_epoch + 1,
            "stopped",
        )
        .unwrap();
    assert_staged_denied(
        &server,
        &client,
        &authority,
        &node.node_id,
        &device,
        view_request,
    )
    .await;
    assert_eq!(journal.verify_audit_chain().unwrap(), 4);
}

#[tokio::test]
async fn staged_serve_rejects_unauthenticated_before_touching_journal_and_blocks_local_only_releases(
) {
    let dir = TempDir::new().unwrap();
    let library = dir.path().join("library");
    let node = NodeIdentity::load_or_create(dir.path()).unwrap();
    let device = RecipientDeviceKeypair::generate().unwrap();
    let mut registry = RecipientRegistry::default();
    let enrolled = registry
        .enroll_device(
            "athlete-local".into(),
            "phone".into(),
            device.public_key_b64(),
            true,
        )
        .unwrap();
    registry.save(dir.path()).unwrap();

    let authority =
        ReleaseAuthority::new(node.clone(), dir.path().into(), library.clone(), Utc::now());
    let (_server_practice, server) = endpoint().await;
    let (_client_practice, client) = endpoint().await;

    // An unauthenticated peer must fail before RemoteReleaseJournal::open touches library_root.
    assert_staged_denied(
        &server,
        &client,
        &authority,
        &node.node_id,
        &RecipientDeviceKeypair::generate().unwrap(),
        PullRequest {
            release_id: random_hex_id(16).unwrap(),
            device_id: enrolled.device_id.clone(),
            revocation_epoch: 1,
            action: Action::View,
        },
    )
    .await;
    assert!(!library.exists());

    // A LocalOnly release committed to staged_root must never be served over iroh.
    let media = b"local-only bundle bytes";
    let mut store = PendingRemoteShareStore::default();
    let preview = store
        .prepare(
            dir.path(),
            PrepareRemoteReleaseRequest {
                clip: ShareClipSummary {
                    take_id: "take-local".into(),
                    object_sha256: "e".repeat(64),
                    trim_revision: 1,
                    trim_start_ms: 0,
                    trim_end_ms: 1000,
                    exported_duration_ms: 1000,
                    exported_bytes: media.len() as u64,
                    exported_sha256: format!("{:x}", Sha256::digest(media)),
                    stem: "local-only-clip".into(),
                    pack_attachment: None,
                },
                approver: ReleaseApprover {
                    actor_id: "owner".into(),
                    device_id: "desk".into(),
                },
                consent_basis: ConsentBasis::SelfSubject,
                subject_ids: vec!["athlete-local".into()],
                pack_consent_confirmed: false,
                recipients: vec![RecipientGrantRequest {
                    device_id: enrolled.device_id.clone(),
                    allow_download: Some(true),
                    not_after_utc: (Utc::now() + chrono::Duration::hours(1)).to_rfc3339(),
                }],
            },
        )
        .unwrap();
    let (local_record, _) = confirm_and_stage_release(
        &mut store,
        dir.path(),
        &library,
        &preview.intent_id,
        &preview.consent_snapshot_sha256,
        media,
    )
    .unwrap();
    assert_eq!(local_record.state, RemoteReleaseState::ReceiptCommitted);
    assert_eq!(local_record.adapter_id, "local_rfshare_bundle");

    assert_staged_denied(
        &server,
        &client,
        &authority,
        &node.node_id,
        &device,
        PullRequest {
            release_id: local_record.release_id,
            device_id: enrolled.device_id,
            revocation_epoch: local_record.revocation_epoch,
            action: Action::View,
        },
    )
    .await;
}
