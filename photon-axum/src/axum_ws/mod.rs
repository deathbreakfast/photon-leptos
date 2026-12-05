//! Axum WebSocket integration modules for Photon realtime routes.
//!
//! | Submodule | Purpose |
//! |-----------|---------|
//! | auth (private) | [`PhotonUserExtractor`], [`WsActor`], [`HeadlessWsAuth`] |
//! | descriptor (private) | [`WsRouteDescriptor`], [`WsAuthMode`], [`WsKeyMode`] for inventory |
//! | [`gates`] | Subscribe / delivery gates per topic, checked as the subscriber |
//! | [`key_resolve`] | Auth + client-key policy for Photon `key_filter` |
//! | routes (private) | [`apply_ws_routes`] / [`try_apply_ws_routes`] auto-discovery, [`user_ws_upgrade`] |
//! | [`state`] | [`HasPhoton`] app-state trait |
//! | [`hub`] | Process-local broadcast fanout (`WsBroadcastHub`) |
//! | [`ws`] | `SyncedWsConfig`, `synced_ws_handler`, `WsFanoutMode` |
//! | [`ws_query`] | Parse `?key=` from the upgrade URI |

mod auth;
mod descriptor;
pub mod gates;
pub mod hub;
pub mod key_resolve;
mod routes;
pub mod state;
pub mod ws;
pub mod ws_query;

pub use auth::{HeadlessWsAuth, PhotonUserExtractor, WsActor};
pub use descriptor::{WsAuthMode, WsKeyMode, WsRouteDescriptor};
pub use gates::{
    DeliveryCheck, DeliveryGateDescriptor, DeliveryGateFn, GateFuture, GateRegistry,
    SubscribeGateDescriptor, SubscribeGateFn, TopicGates,
};
pub use hub::{HubFrame, WsBroadcastHub};
pub use key_resolve::{resolve_route_key, resolve_subscribe_key, KeyResolveError};
pub use routes::{
    apply_ws_routes, origin_from_headers, reject_origin, try_apply_ws_routes, user_ws_upgrade,
    validate_ws_routes, WsRouteError,
};
pub use state::HasPhoton;
pub use ws::{
    synced_ws_handler, synced_ws_handler_gated, FanoutConfigError, SyncedWsConfig, WsFanoutMode,
};
