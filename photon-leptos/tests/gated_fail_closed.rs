//! An `auth = "user"` route without `key = "self"` and without a delivery gate must not mount.

#![cfg(feature = "ssr")]
#![allow(missing_docs)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use axum::Router;
use leptos::prelude::Update;
use photon::Photon;
use photon_leptos::server::{try_ws_router, HasPhoton, HeadlessWsAuth, WsRouteError};
use photon_leptos::synced;

#[synced(
    topic = "leptos.ungated.notes",
    ws = "/ws/ungated-notes",
    auth = "user"
)]
pub async fn ungated_notes() -> Result<(), String> {
    Ok(())
}

// Only used as the router's state type; mounting fails before any state is needed.
#[allow(dead_code)]
#[derive(Clone)]
struct TestState {
    photon: Arc<Photon>,
}

impl HasPhoton for TestState {
    fn photon_arc(&self) -> Arc<Photon> {
        Arc::clone(&self.photon)
    }
}

#[test]
fn ungated_user_route_refuses_to_mount() {
    let err =
        try_ws_router::<TestState, HeadlessWsAuth>(Router::new()).expect_err("mount must fail");
    assert_eq!(
        err,
        WsRouteError::UngatedUserRoute {
            path: "/ws/ungated-notes",
            topic: "leptos.ungated.notes",
        }
    );
}

#[test]
#[should_panic(expected = "no #[photon_leptos::delivery_gate")]
fn ws_router_panics_at_boot() {
    let _ = photon_leptos::server::ws_router::<TestState, HeadlessWsAuth>(Router::new());
}
