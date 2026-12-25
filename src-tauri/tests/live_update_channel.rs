//! Talks to the published alpha channel on GitHub, the way a person's app does.
//!
//! Local test servers speak plain HTTP, so they cannot show a problem with the real connection.
//! These tests need the internet and are ignored by default:
//! `cargo test --test live_update_channel -- --ignored`
#![cfg(feature = "remote-updates")]

use retakeforge::settings::{UpdateChannel, UpdateSettings};
use retakeforge::updater::fetch::download_and_stage_update;
use retakeforge::updater::state::UpdaterLedger;
use retakeforge::updater::verify::parse_public_key;
use retakeforge::updater::{current_target_platform, EMBEDDED_UPDATER_PUBKEY};

#[tokio::test]
#[ignore = "downloads the newest alpha from GitHub"]
async fn an_older_app_downloads_and_verifies_the_newest_alpha() {
    let data = tempfile::tempdir().unwrap();
    let settings = UpdateSettings {
        channel: UpdateChannel::Alpha,
        custom_mirror_url: None,
        auto_check_on_idle: false,
    };
    let mut ledger = UpdaterLedger::load(data.path());
    let staged = download_and_stage_update(
        &settings,
        "0.1.0-alpha.1",
        current_target_platform(),
        &parse_public_key(EMBEDDED_UPDATER_PUBKEY).unwrap(),
        &mut ledger,
        data.path(),
    )
    .await
    .unwrap();
    assert!(staged.bytes > 1_000_000);
    ledger
        .verify_staged_integrity("0.1.0-alpha.1", current_target_platform())
        .unwrap();
}
