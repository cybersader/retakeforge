use super::*;

#[test]
fn mailbox_urls_and_names_fail_closed() {
    for url in [
        "https://example.com/mailbox",
        "http://localhost:8181",
        "http://127.0.0.1/",
        "http://[::1]/",
        "http://10.0.0.7",
        "http://192.168.1.3",
        "http://172.31.10.1",
        "http://100.64.0.1",
        "http://100.127.255.254",
    ] {
        assert!(validate_mailbox_base_url(url).is_ok(), "{url}");
    }
    for url in [
        "",
        "http://example.com/mailbox",
        "http://localhost.example",
        "http://172.32.0.1",
        "http://100.128.0.1",
        "http://100.63.0.1",
        "https://user:pass@example.com/",
        "https://user@example.com/",
        "https://example.com/?token=value",
        "https://example.com/#key=value",
        "https://localhost?",
        "https://localhost#",
        "ftp://localhost",
        "file:///tmp/object",
    ] {
        assert!(validate_mailbox_base_url(url).is_err(), "{url}");
    }
    assert!(validate_object_name("A1_b-Z.rfblob").is_ok());
    for name in [
        "",
        ".",
        "..",
        ".hidden",
        "../secret",
        "a..b",
        "a/b",
        "a\\b",
        "%2e%2e",
        "id?",
        "id#",
        "x\n",
        "è",
    ] {
        assert!(validate_object_name(name).is_err(), "{name:?}");
    }
}

#[test]
fn redirects_require_the_same_scheme_host_and_effective_port() {
    let base = Url::parse("https://localhost/mailbox").unwrap();
    assert!(validate_redirect(&base, &Url::parse("https://localhost:443/next").unwrap()).is_ok());
    for target in [
        "http://localhost:443/next",
        "https://localhost:444/next",
        "https://evil.example/",
        "https://user@localhost/",
        "https://localhost/?key=1",
        "https://localhost/#key",
    ] {
        assert!(validate_redirect(&base, &Url::parse(target).unwrap()).is_err());
    }
}

#[cfg(feature = "remote-updates")]
mod http_tests {
    use super::*;
    use crate::remote_share::adapter::{RelayConfig, TransferAdapter};
    use crate::remote_share::governor::BackgroundGovernor;
    use crate::remote_share::identity::{NodeIdentity, RecipientDeviceKeypair, RecipientRegistry};
    use crate::remote_share::seal::{
        open_sealed_release, seal_release, EncryptedClipMetadata, RecipientGrantSpec,
    };
    use crate::updater::interlock::InterlockSnapshot;
    use sha2::{Digest, Sha256};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::{watch, Notify};

    const TOKEN: &str = "storage-secret-123";
    const MARKER: &str = "private-take-plaintext-payload";
    const FILENAME: &str = "private-clip-filename.mp4";

    #[test]
    fn bearer_requires_https_outside_loopback_and_tailscale_ranges() {
        let (_practice, rx) = watch::channel(InterlockSnapshot::default());
        let new = |url: &str, token| {
            let config = RelayConfig {
                mailbox_url: Some(url.into()),
                ..Default::default()
            };
            HttpMailboxAdapter::new(&config, token, BackgroundGovernor::new(), rx.clone())
        };
        for url in [
            "http://192.168.1.3",
            "http://10.0.0.7",
            "http://172.16.0.5",
            "http://[fd00::1]",
            "http://[fc00::1]",
            "http://[fd7a:115c:a1e1::1]",
            "http://[::ffff:192.168.1.3]",
        ] {
            let err = new(url, Some(TOKEN)).unwrap_err();
            assert!(matches!(err, RemoteShareError::InvalidInput(_)));
            let message = format!("{err:?} {err}");
            assert!(message.contains("HTTPS"));
            assert!(!message.contains(TOKEN) && !message.contains(url));
            new(url, None).unwrap();
        }
        for url in [
            "http://localhost",
            "http://127.0.0.1",
            "http://127.255.255.254",
            "http://[::1]",
            "http://[::ffff:127.0.0.1]",
            "http://100.64.0.1",
            "http://100.127.255.255",
            "http://[::ffff:100.64.0.1]",
            "http://[fd7a:115c:a1e0::1]",
            "https://192.168.1.3",
            "https://example.com/mailbox",
        ] {
            new(url, Some(TOKEN)).unwrap();
            new(url, None).unwrap();
        }
    }

    #[test]
    fn transfer_timeout_scales_with_size_and_stays_bounded() {
        use super::http::transfer_timeout;
        use std::time::Duration;

        for (bytes, seconds) in [
            (0, 30),
            (64 * 1024 - 1, 30),
            (64 * 1024, 31),
            (18 * 1024 * 1024, 318),
            (usize::MAX, 600),
        ] {
            assert_eq!(transfer_timeout(bytes), Duration::from_secs(seconds));
        }
    }

    fn fixture() -> (SealedCiphertext, RecipientDeviceKeypair, Vec<u8>) {
        let media = MARKER.repeat(3000).into_bytes();
        let node = NodeIdentity::generate().unwrap();
        let key = RecipientDeviceKeypair::generate().unwrap();
        let device = RecipientRegistry::default()
            .enroll_device(
                "rec_001".into(),
                "Test device".into(),
                key.public_key_b64(),
                false,
            )
            .unwrap();
        let metadata = EncryptedClipMetadata {
            release_id: "release_001".into(),
            take_id: "private-take-id".into(),
            trim_revision: 1,
            trim_start_ms: 0,
            trim_end_ms: 1000,
            exported_duration_ms: 1000,
            exported_sha256: format!("{:x}", Sha256::digest(&media)),
            exported_bytes: media.len() as u64,
            stem: FILENAME.into(),
            pack_attachment: None,
        };
        let grant = RecipientGrantSpec {
            device,
            allow_download: false,
            not_after_utc: "2030-01-01T00:00:00Z".into(),
        };
        let sealed = seal_release(&node, &metadata, &media, &[grant], 0).unwrap();
        (sealed, key, media)
    }

    #[derive(Default)]
    struct Store {
        requests: Vec<(String, Vec<u8>)>,
        files: HashMap<String, Vec<u8>>,
        // Raw HTTP overrides let tests omit a length, lie about it or redirect.
        overrides: HashMap<String, Vec<u8>>,
    }

    fn reply(status: &str, bytes: &[u8]) -> Vec<u8> {
        let mut response = format!(
            "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
            bytes.len()
        )
        .into_bytes();
        response.extend_from_slice(bytes);
        response
    }

    impl Store {
        fn handle(&mut self, headers: String, body: Vec<u8>) -> Vec<u8> {
            self.requests.push((headers, body));
            let (headers, body) = self.requests.last().unwrap();
            let mut line = headers.split_whitespace();
            let method = line.next().unwrap();
            let path = line.next().unwrap();
            let filename = path.rsplit('/').next().unwrap();
            if let Some(response) = self.overrides.get(&format!("{method} {filename}")) {
                return response.clone();
            }
            match method {
                "PUT" if self.files.contains_key(filename) => reply("412 Precondition Failed", &[]),
                "PUT" => {
                    self.files.insert(filename.into(), body.clone());
                    reply("201 Created", &[])
                }
                "GET" => match self.files.get(filename) {
                    Some(bytes) => reply("200 OK", bytes),
                    None => reply("404 Not Found", &[]),
                },
                "DELETE" => {
                    self.files.clear();
                    reply("204 No Content", &[])
                }
                _ => reply("400 Bad Request", &[]),
            }
        }
    }

    async fn receive(stream: &mut TcpStream) -> (String, Vec<u8>) {
        let mut reader = BufReader::new(stream);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert_ne!(reader.read_line(&mut headers).await.unwrap(), 0);
        }
        let length = headers
            .lines()
            .find_map(|s| {
                let (key, value) = s.split_once(':')?;
                key.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse().unwrap())
            })
            .unwrap_or(0);
        let mut body = vec![0; length];
        reader.read_exact(&mut body).await.unwrap();
        (headers, body)
    }

    struct Mailbox {
        adapter: HttpMailboxAdapter,
        store: Arc<Mutex<Store>>,
        practice: watch::Sender<InterlockSnapshot>,
        governor: BackgroundGovernor,
        received: Arc<Notify>,
        server: tokio::task::JoinHandle<()>,
    }

    impl Drop for Mailbox {
        fn drop(&mut self) {
            self.server.abort();
        }
    }

    impl Mailbox {
        async fn start(token: Option<&str>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let config = RelayConfig {
                mailbox_url: Some(format!("http://{}/box/", listener.local_addr().unwrap())),
                ..Default::default()
            };
            let (practice, rx) = watch::channel(InterlockSnapshot::default());
            let governor = BackgroundGovernor::new();
            let adapter = HttpMailboxAdapter::new(&config, token, governor.clone(), rx).unwrap();
            let store = Arc::new(Mutex::new(Store::default()));
            let state = store.clone();
            let received = Arc::new(Notify::new());
            let notify = received.clone();
            let server = tokio::spawn(async move {
                loop {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let (headers, body) = receive(&mut stream).await;
                    let response = state.lock().unwrap().handle(headers, body);
                    notify.notify_one();
                    if response.is_empty() {
                        std::future::pending::<()>().await;
                    }
                    // The client may already have rejected the response from its headers.
                    let _ = stream.write_all(&response).await;
                }
            });
            Self {
                adapter,
                store,
                practice,
                governor,
                received,
                server,
            }
        }

        fn respond(&self, route: &str, response: Vec<u8>) {
            self.store
                .lock()
                .unwrap()
                .overrides
                .insert(route.into(), response);
        }
    }

    #[tokio::test]
    async fn sealed_round_trip_checks_wire_privacy_order_and_conditional_storage() {
        let mailbox = Mailbox::start(Some(TOKEN)).await;
        let (sealed, key, media) = fixture();
        let name = sealed.object_name();
        let pin = &sealed.manifest().body.node_id;
        let receipt = mailbox.adapter.put_sealed(&sealed).await.unwrap();
        assert_eq!(
            receipt.verified_ciphertext_sha256,
            sealed.manifest().body.ciphertext_sha256
        );
        assert!(!receipt.location.contains(TOKEN));
        let downloaded = mailbox.adapter.get_sealed(name, pin).await.unwrap();
        let now = "2027-01-01T00:00:00Z".parse().unwrap();
        let opened = open_sealed_release(&downloaded, &key, pin, now).unwrap();
        assert_eq!(opened.media_bytes, media);
        assert_eq!(opened.metadata.stem, FILENAME);
        assert!(!opened.allow_download);
        assert!(matches!(
            mailbox.adapter.put_sealed(&sealed).await,
            Err(RemoteShareError::AlreadyExists(_))
        ));
        assert!(
            !mailbox
                .adapter
                .delete_sealed(name)
                .await
                .unwrap()
                .deleted_guaranteed
        );
        let store = mailbox.store.lock().unwrap();
        let expected = [
            "PUT payload.bin",
            "GET payload.bin",
            "PUT manifest.json",
            "GET manifest.json",
            "GET manifest.json",
            "GET payload.bin",
            "PUT payload.bin",
            "GET payload.bin",
            "PUT manifest.json",
            "DELETE ",
        ];
        assert_eq!(store.requests.len(), expected.len());
        for ((headers, body), route) in store.requests.iter().zip(expected) {
            let (method, file) = route.split_once(' ').unwrap();
            let path = format!("/box/v1/objects/{name}/{file}");
            assert_eq!(
                headers.lines().next().unwrap(),
                format!("{method} {} HTTP/1.1", path.trim_end_matches('/'))
            );
            let headers = headers.to_ascii_lowercase();
            assert!(headers.contains(&format!("authorization: bearer {TOKEN}\r\n")));
            assert_eq!(headers.matches(TOKEN).count(), 1);
            if method == "PUT" {
                assert!(headers.contains("if-none-match: *\r\n"));
            }
            for private in [MARKER, FILENAME, "private-take-id"] {
                assert!(!headers.contains(private));
                assert!(!body.windows(private.len()).any(|w| w == private.as_bytes()));
            }
        }
    }

    #[tokio::test]
    async fn rejects_tampering_wrong_node_and_signed_object_substitution() {
        let mailbox = Mailbox::start(None).await;
        let (sealed, _, _) = fixture();
        let pin = &sealed.manifest().body.node_id;
        let name = sealed.object_name();
        mailbox.adapter.put_sealed(&sealed).await.unwrap();
        assert!(matches!(
            mailbox.adapter.get_sealed(name, "wrong-node").await,
            Err(RemoteShareError::Unauthorized(_))
        ));
        assert!(matches!(
            mailbox.adapter.get_sealed("different.rfblob", pin).await,
            Err(RemoteShareError::Unauthorized(_))
        ));
        mailbox
            .store
            .lock()
            .unwrap()
            .files
            .get_mut("payload.bin")
            .unwrap()[42] ^= 1;
        let err = mailbox.adapter.get_sealed(name, pin).await.unwrap_err();
        assert!(matches!(err, RemoteShareError::Crypto(msg) if msg.contains("SHA-256")));
        let mut forged = sealed.manifest().clone();
        forged.body.revocation_epoch += 1;
        mailbox.respond(
            "GET manifest.json",
            reply("200 OK", &serde_json::to_vec(&forged).unwrap()),
        );
        let err = mailbox.adapter.get_sealed(name, pin).await.unwrap_err();
        assert!(matches!(err, RemoteShareError::Crypto(msg) if msg.contains("signature")));
        assert!(mailbox
            .store
            .lock()
            .unwrap()
            .requests
            .iter()
            .all(|(headers, _)| !headers.to_ascii_lowercase().contains("authorization:")));
    }

    #[tokio::test]
    async fn unsafe_requests_and_reflected_secrets_never_escape() {
        let mailbox = Mailbox::start(Some(TOKEN)).await;
        let adapter = &mailbox.adapter;
        assert!(!format!("{adapter:?}").contains(TOKEN));
        assert!(adapter.get_sealed("../x", "pin").await.is_err());
        assert!(adapter.delete_sealed("bad..name").await.is_err());
        assert!(mailbox.store.lock().unwrap().requests.is_empty());
        let redirect = format!("HTTP/1.1 302 Found\r\nLocation: https://evil.example/{TOKEN}\r\nContent-Length: 0\r\n\r\n").into_bytes();
        mailbox.respond("GET manifest.json", redirect.clone());
        mailbox.respond("DELETE object", redirect);
        let err = adapter.get_sealed("object", "pin").await.unwrap_err();
        assert!(matches!(err, RemoteShareError::InvalidInput(_)));
        let delete = adapter.delete_sealed("object").await.unwrap_err();
        mailbox.respond("GET manifest.json", reply("500 Failed", TOKEN.as_bytes()));
        let server = adapter.get_sealed("object", "pin").await.unwrap_err();
        mailbox.respond(
            "GET manifest.json",
            reply("200 OK", format!("{{\"{TOKEN}\":0}}").as_bytes()),
        );
        let json = adapter.get_sealed("object", "pin").await.unwrap_err();
        for error in [err, delete, server, json] {
            assert!(!format!("{error:?} {error}").contains(TOKEN));
        }
        assert_eq!(mailbox.store.lock().unwrap().requests.len(), 4);
    }

    #[tokio::test]
    async fn same_origin_redirects_can_relocate_reads_but_never_replay_writes() {
        let mailbox = Mailbox::start(Some(TOKEN)).await;
        let (sealed, _, _) = fixture();
        let redirect =
            b"HTTP/1.1 302 Found\r\nLocation: /new/manifest\r\nContent-Length: 0\r\n\r\n";
        mailbox.respond("PUT payload.bin", redirect.to_vec());
        assert!(mailbox.adapter.put_sealed(&sealed).await.is_err());
        assert_eq!(mailbox.store.lock().unwrap().requests.len(), 1);
        mailbox.respond("GET manifest.json", redirect.to_vec());
        mailbox.respond(
            "GET manifest",
            reply("200 OK", &serde_json::to_vec(sealed.manifest()).unwrap()),
        );
        mailbox.respond(
            "GET payload.bin",
            reply("200 OK", sealed.ciphertext_bytes()),
        );
        let fetched = mailbox
            .adapter
            .get_sealed(sealed.object_name(), &sealed.manifest().body.node_id)
            .await
            .unwrap();
        assert_eq!(fetched.ciphertext_bytes(), sealed.ciphertext_bytes());
        let store = mailbox.store.lock().unwrap();
        assert_eq!(store.requests.len(), 4);
        assert!(store.requests[2]
            .0
            .starts_with("GET /new/manifest HTTP/1.1\r\n"));
    }

    #[tokio::test]
    async fn enforces_declared_and_streamed_lengths_for_both_parts() {
        let mailbox = Mailbox::start(None).await;
        let (sealed, _, _) = fixture();
        let pin = &sealed.manifest().body.node_id;
        let name = sealed.object_name();
        let fetch = || mailbox.adapter.get_sealed(name, pin);
        let declared =
            |size| format!("HTTP/1.1 200 OK\r\nContent-Length: {size}\r\n\r\n").into_bytes();
        let chunked = |size| {
            let mut bytes =
                format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{size:x}\r\n")
                    .into_bytes();
            bytes.extend(vec![0; size]);
            bytes.extend_from_slice(b"\r\n0\r\n\r\n");
            bytes
        };
        for response in [
            declared(MAX_MAILBOX_MANIFEST_BYTES + 1),
            chunked(MAX_MAILBOX_MANIFEST_BYTES + 1),
        ] {
            mailbox.respond("GET manifest.json", response);
            assert_eq!(fetch().await.unwrap_err(), invalid_size());
        }
        let mut oversized = sealed.manifest().clone();
        oversized.body.ciphertext_bytes = MAX_MAILBOX_CIPHERTEXT_BYTES as u64 + 1;
        mailbox.respond(
            "GET manifest.json",
            reply("200 OK", &serde_json::to_vec(&oversized).unwrap()),
        );
        assert_eq!(fetch().await.unwrap_err(), invalid_size());
        assert_eq!(mailbox.store.lock().unwrap().requests.len(), 3);
        mailbox.respond(
            "GET manifest.json",
            reply("200 OK", &serde_json::to_vec(sealed.manifest()).unwrap()),
        );
        for response in [
            declared(MAX_MAILBOX_CIPHERTEXT_BYTES + 1),
            chunked(sealed.ciphertext_bytes().len() + 1),
        ] {
            mailbox.respond("GET payload.bin", response);
            assert_eq!(fetch().await.unwrap_err(), invalid_size());
        }
    }

    #[tokio::test]
    async fn interrupted_upload_resumes_only_after_verifying_the_existing_payload() {
        let (sealed, _, _) = fixture();
        for conflict in ["412 Precondition Failed", "409 Conflict"] {
            let mailbox = Mailbox::start(Some(TOKEN)).await;
            mailbox.respond("PUT manifest.json", reply("503 Unavailable", &[]));
            assert!(matches!(
                mailbox.adapter.put_sealed(&sealed).await,
                Err(RemoteShareError::Io(_))
            ));
            {
                let mut store = mailbox.store.lock().unwrap();
                assert_eq!(store.files["payload.bin"], sealed.ciphertext_bytes());
                assert!(!store.files.contains_key("manifest.json"));
                store.overrides.remove("PUT manifest.json");
            }
            mailbox.respond("PUT payload.bin", reply(conflict, &[]));
            let receipt = mailbox.adapter.put_sealed(&sealed).await.unwrap();
            assert_eq!(receipt.object_name, sealed.object_name());
            let store = mailbox.store.lock().unwrap();
            assert_eq!(store.requests.len(), 7);
            assert!(store.requests[4].0.starts_with("GET "));
            assert!(store.requests[4].0.contains("/payload.bin HTTP/1.1"));
            assert_eq!(
                store.files["manifest.json"],
                serde_json::to_vec(sealed.manifest()).unwrap()
            );
        }
    }

    #[tokio::test]
    async fn conflicting_payload_bytes_or_lengths_never_publish_the_manifest() {
        let (sealed, _, _) = fixture();
        let payload = sealed.ciphertext_bytes();
        let mut changed = payload.to_vec();
        changed[0] ^= 1;
        let mut longer = payload.to_vec();
        longer.push(0);
        for existing in [changed, payload[..payload.len() - 1].to_vec(), longer] {
            let mailbox = Mailbox::start(None).await;
            mailbox
                .store
                .lock()
                .unwrap()
                .files
                .insert("payload.bin".into(), existing);
            assert!(matches!(
                mailbox.adapter.put_sealed(&sealed).await,
                Err(RemoteShareError::AlreadyExists(_))
            ));
            let store = mailbox.store.lock().unwrap();
            assert_eq!(store.requests.len(), 2);
            assert!(store.requests[1].0.contains("/payload.bin HTTP/1.1"));
            assert!(!store.files.contains_key("manifest.json"));
        }
    }

    #[tokio::test]
    async fn resume_propagates_readback_errors_without_publishing() {
        let (sealed, _, _) = fixture();
        let mailbox = Mailbox::start(Some(TOKEN)).await;
        mailbox.respond("PUT payload.bin", reply("412 Precondition Failed", &[]));
        mailbox.respond("GET payload.bin", reply("403 Forbidden", &[]));
        assert!(matches!(
            mailbox.adapter.put_sealed(&sealed).await,
            Err(RemoteShareError::Unauthorized(_))
        ));
        mailbox.respond("GET payload.bin", reply("503 Unavailable", &[]));
        assert!(matches!(
            mailbox.adapter.put_sealed(&sealed).await,
            Err(RemoteShareError::Io(_))
        ));
        let store = mailbox.store.lock().unwrap();
        assert_eq!(store.requests.len(), 4);
        assert!(!store.files.contains_key("manifest.json"));
    }

    #[tokio::test]
    async fn failed_payload_readback_never_publishes_the_manifest() {
        let mailbox = Mailbox::start(None).await;
        let (sealed, _, _) = fixture();
        mailbox.respond("GET payload.bin", reply("200 OK", b"truncated"));
        assert!(matches!(
            mailbox.adapter.put_sealed(&sealed).await,
            Err(RemoteShareError::Crypto(_))
        ));
        let store = mailbox.store.lock().unwrap();
        assert_eq!(store.requests.len(), 2);
        assert!(!store.files.contains_key("manifest.json"));
    }

    #[tokio::test]
    async fn interlock_cancels_in_flight_upload_and_refuses_new_media_work() {
        let mailbox = Mailbox::start(None).await;
        let (sealed, _, _) = fixture();
        mailbox.respond("PUT payload.bin", Vec::new());
        let pause = async {
            mailbox.received.notified().await;
            assert_eq!(mailbox.governor.available_permits(), 0);
            mailbox
                .practice
                .send_modify(|s| s.live_delay_playback_active = true);
        };
        let (upload, ()) = tokio::join!(mailbox.adapter.put_sealed(&sealed), pause);
        assert!(upload.is_err());
        assert_eq!(mailbox.governor.available_permits(), 1);
        assert!(mailbox.adapter.get_sealed("object", "pin").await.is_err());
        assert_eq!(mailbox.store.lock().unwrap().requests.len(), 1);
    }

    #[tokio::test]
    async fn lost_practice_feed_refuses_transfers_even_if_last_snapshot_was_idle() {
        let mut mailbox = Mailbox::start(None).await;
        // Drop the sender paired with the adapter, leaving the last idle state stale.
        mailbox.practice = watch::channel(InterlockSnapshot::default()).0;
        assert!(matches!(
            mailbox.adapter.get_sealed("object", "pin").await,
            Err(RemoteShareError::Io(_))
        ));
        assert_eq!(mailbox.governor.available_permits(), 1);
        assert!(mailbox.store.lock().unwrap().requests.is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sync_adapter_runs_off_runtime_and_never_promises_remote_erasure() {
        let mailbox = Mailbox::start(None).await;
        mailbox.respond("DELETE object", reply("200 OK", &[]));
        let adapter: &dyn TransferAdapter = &mailbox.adapter;
        assert!(matches!(
            adapter.delete_sealed("object"),
            Err(RemoteShareError::InvalidInput(_))
        ));
        let result =
            std::thread::scope(|s| s.spawn(|| adapter.delete_sealed("object")).join().unwrap());
        assert!(!result.unwrap().deleted_guaranteed);
    }
}
