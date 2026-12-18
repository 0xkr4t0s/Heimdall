//! The bundled recording replays cleanly against the Python API it was taken from. This is the
//! proof of the harness itself: a difference here is a fault in the recorder or the replay, since
//! the server is the reference.
//!
//! ```text
//! (cd backend && uv run --python 3.12 python ../scripts/rust_parity/contract_api.py serve --port 58080)
//! HEIMDALL_CONTRACT_BASE_URL=http://127.0.0.1:58080 HEIMDALL_CONTRACT_TOTP_SECRET=<printed> \
//!     cargo test -p heimdall-contract --test python_reference -- --ignored
//! ```
//!
//! The same test checks any server: point the two variables at a Rust API set up as the crate docs
//! say ("The server under test").
#![allow(clippy::unwrap_used)]

use heimdall_contract::{Recording, Replay};

#[tokio::test]
#[ignore = "needs a running API: scripts/rust_parity/contract_api.py serve"]
async fn the_recording_replays_cleanly_against_the_server_in_the_environment() {
    let base_url = std::env::var("HEIMDALL_CONTRACT_BASE_URL").expect("HEIMDALL_CONTRACT_BASE_URL");
    let secret = std::env::var("HEIMDALL_CONTRACT_TOTP_SECRET").expect("HEIMDALL_CONTRACT_TOTP_SECRET");
    let replay = Replay::new(Recording::bundled().unwrap(), &base_url).unwrap().totp_secret(&secret).unwrap();
    let report = replay.run().await.unwrap();
    assert!(report.is_clean(), "{report}");
}
