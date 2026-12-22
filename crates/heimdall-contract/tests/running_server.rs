//! Replays the bundled recording against a server that is already running, such as the built image,
//! set up as the crate docs say ("The server under test"):
//!
//! ```text
//! HEIMDALL_CONTRACT_BASE_URL=http://127.0.0.1:8080 HEIMDALL_CONTRACT_TOTP_SECRET=<the operator's> \
//!     cargo test -p heimdall-contract --test running_server -- --ignored
//! ```
//!
//! `heimdall-api`'s `tests/contract.rs` does the same in CI against the application in the process.
#![allow(clippy::unwrap_used)]

use heimdall_contract::{Recording, Replay};

#[tokio::test]
#[ignore = "needs a running API: HEIMDALL_CONTRACT_BASE_URL"]
async fn the_recording_replays_cleanly_against_the_server_in_the_environment() {
    let base_url = std::env::var("HEIMDALL_CONTRACT_BASE_URL").expect("HEIMDALL_CONTRACT_BASE_URL");
    let secret = std::env::var("HEIMDALL_CONTRACT_TOTP_SECRET").expect("HEIMDALL_CONTRACT_TOTP_SECRET");
    let replay = Replay::new(Recording::bundled().unwrap(), &base_url).unwrap().totp_secret(&secret).unwrap();
    let report = replay.run().await.unwrap();
    assert!(report.is_clean(), "{report}");
}
