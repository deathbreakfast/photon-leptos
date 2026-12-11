//! # photon-axum — Axum WebSocket registration for Photon browser clients
//!
//! Bridges Photon topic streams to browser WebSockets. Routes annotated with
//! [`photon_leptos::synced`](https://docs.rs/photon_leptos_macros) submit [`WsRouteDescriptor`]
//! entries via inventory; [`ws_router`] discovers them once at host boot and mounts
//! GET handlers so browsers can subscribe.
//!
//! Integrators usually depend on `photon-leptos` with `ssr` and follow that crate’s
//! [Mount WS routes](https://docs.rs/photon_leptos/latest/photon_leptos/index.html#boot-ws-routes)
//! and [User-auth WebSocket](https://docs.rs/photon_leptos/latest/photon_leptos/index.html#user-auth-ws)
//! guides. This crate is the Axum implementation those re-exports point at.
//!
//! ## Boot checklist
//!
//! Context: call these steps during host startup, after Photon is built and before
//! serving traffic.
//!
//! 1. App state implements [`HasPhoton`] with `Arc<photon::Photon>`.
//! 2. App state overrides [`HasPhoton::allow_ws_origin`] with a production Origin
//!    allowlist. The default rejects every origin.
//! 3. Binary links crates that use `#[photon_leptos::synced]` (inventory submit).
//! 4. For `auth = "user"` routes, `Auth` implements [`PhotonUserExtractor`]: `user_key()` for
//!    `key = "self"` inboxes, `actor()` for everything else. Register a delivery gate (and,
//!    where the key needs checking, a subscribe gate) for each topic those routes serve; see
//!    [`axum_ws::gates`].
//! 5. Call [`ws_router`]::<`S`, `Auth`>(app) before serving. It panics if a user route lacks
//!    the gate it needs; [`try_ws_router`] returns the [`WsRouteError`] instead.
//!
//! ```rust,ignore
//! use photon_axum::{HeadlessWsAuth, HasPhoton, ws_router};
//!
//! // At host boot:
//! let app = ws_router::<AppState, HeadlessWsAuth>(router);
//! ```
//!
//! For client hooks and synced resources, use [`photon_leptos`](https://docs.rs/photon_leptos).
//! Typed topic streams can also be bridged manually via `photon::Photon::subscribe` and
//! [`synced_ws_handler`].
//!
//! ## Modules
//!
//! - [`axum_ws`] — auth traits, descriptors, route registration, WS handler

#![cfg(feature = "runtime")]
#![deny(missing_docs)]

pub mod axum_ws;

pub use axum_ws::{
    apply_ws_routes, origin_from_headers, reject_origin, resolve_route_key, resolve_subscribe_key,
    synced_ws_handler, synced_ws_handler_gated, try_apply_ws_routes, user_ws_upgrade,
    validate_ws_routes, DeliveryCheck, DeliveryGateDescriptor, DeliveryGateFn, FanoutConfigError,
    GateFuture, GateRegistry, HasPhoton, HeadlessWsAuth, HubFrame, KeyResolveError,
    PhotonUserExtractor, SubscribeGateDescriptor, SubscribeGateFn, SyncedWsConfig, TopicGates,
    WsActor, WsAuthMode, WsBroadcastHub, WsFanoutMode, WsKeyMode, WsRouteDescriptor, WsRouteError,
};
/// Photon event as seen by delivery gates (re-export of `photon_backend::Event`).
pub use photon_backend::Event;

use axum::Router;

/// Apply all inventory-discovered Photon WebSocket routes to `app`.
///
/// `Auth` is the host's session extractor for routes registered with `auth = "user"`.
/// Use [`HeadlessWsAuth`] for demos and headless servers.
///
/// # Panics
///
/// Panics at boot when routes and gates don't line up (see [`WsRouteError`]), for example an
/// `auth = "user"` route without `key = "self"` whose topic has no delivery gate. Use
/// [`try_ws_router`] to get the error instead.
pub fn ws_router<S, Auth>(app: Router<S>) -> Router<S>
where
    S: axum_ws::HasPhoton + Clone + Send + Sync + 'static,
    Auth: axum_ws::PhotonUserExtractor + axum::extract::FromRequestParts<S> + Send + 'static,
    <Auth as axum::extract::FromRequestParts<S>>::Rejection: axum::response::IntoResponse + Send,
{
    axum_ws::apply_ws_routes::<S, Auth>(app)
}

/// Fallible [`ws_router`]: returns the [`WsRouteError`] instead of panicking.
///
/// # Errors
///
/// See [`try_apply_ws_routes`].
pub fn try_ws_router<S, Auth>(app: Router<S>) -> Result<Router<S>, WsRouteError>
where
    S: axum_ws::HasPhoton + Clone + Send + Sync + 'static,
    Auth: axum_ws::PhotonUserExtractor + axum::extract::FromRequestParts<S> + Send + 'static,
    <Auth as axum::extract::FromRequestParts<S>>::Rejection: axum::response::IntoResponse + Send,
{
    axum_ws::try_apply_ws_routes::<S, Auth>(app)
}
