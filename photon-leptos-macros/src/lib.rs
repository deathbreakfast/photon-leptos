//! Proc macros for Photon Leptos integration.
//!
//! Annotate Leptos server functions for realtime UI — generates client subscription
//! helpers and submits WebSocket route descriptors for inventory discovery.
//!
//! ## [`synced`] attribute reference
//!
//! | Attribute | Required | Default | Description |
//! |-----------|----------|---------|-------------|
//! | `topic` | yes | — | Photon topic name (must match `#[photon::topic]`) |
//! | `ws` | no | `/ws/{fn-with-hyphens}` | WebSocket GET path |
//! | `strategy` | no | `"refetch"` | `"refetch"`, `"replace"`, or `"append"`. `append` requires `Result<Vec<_>, _>` → `synced_resource_append`. `replace` on `Result<T, E>` → `synced_resource_replace_result` (payload is `T`). |
//! | `key` | no | none | Static subscribe key (`?key=` on the WS URL). `"self"` is reserved: with `auth = "user"` it forces the key to the signed-in user's id |
//! | `auth` | no | `"none"` | `"none"` (anyone; optional client `?key=`) or `"user"` (signed-in socket carrying the user's actor; see below) |
//!
//! ## `auth` and `key` together
//!
//! | Attributes | Who can connect | What the socket receives |
//! |------------|-----------------|--------------------------|
//! | `auth = "none"` | anyone | every event on the topic (or on the client's `?key=`) |
//! | `auth = "user", key = "self"` | signed-in users | events keyed to their own user id (inbox) |
//! | `auth = "user"` | signed-in users the topic's [`subscribe_gate`] admits | events the topic's [`delivery_gate`] lets this user see |
//!
//! An `auth = "user"` route without `key = "self"` won't mount unless its topic has a
//! [`delivery_gate`].
//!
//! ## Generated symbols (for `list_notifications`)
//!
//! | Symbol | Build | Purpose |
//! |--------|-------|---------|
//! | `subscribe_list_notifications(on_event)` | all | Returns trigger `RwSignal`; bumps on WS event |
//! | `use_list_notifications()` | `hydrate` | Full synced [`Resource`](https://docs.rs/leptos) |
//! | `__photon_ws_list_notifications::PATH` | `ssr` | WebSocket path constant |
//! | `__photon_ws_list_notifications::DESCRIPTOR` | `ssr` | Route descriptor (path, topic, auth, key mode) |
//! | `__photon_ws_list_notifications::handler` | `ssr` | Manual-registration handler (same checks as `ws_router`) |
//! | inventory entry | `ssr` | Auto-discovered by `photon_axum::ws_router` |
//!
//! Requires `photon-leptos` features `hydrate` and/or `ssr` on the app crate.
//!
//! ## Gates
//!
//! [`subscribe_gate`] and [`delivery_gate`] register per-topic permission checks that run as
//! the subscriber's actor (from `PhotonUserExtractor::actor`). Both expand to an
//! `inventory::submit!` under `feature = "ssr"`, like `#[synced]` routes.

#![deny(missing_docs)]

mod gates;
mod synced;

use proc_macro::TokenStream;

/// Marks an async server function as a synced Leptos resource backed by Photon events.
///
/// # Example
///
/// ```ignore
/// use photon_leptos::synced;
///
/// #[synced(
///     topic = "notifications.updated",
///     ws = "/ws/notifications",
///     strategy = "refetch",
///     auth = "none",
/// )]
/// pub async fn list_notifications() -> Result<Vec<Notification>, ServerFnError> {
///     Ok(vec![])
/// }
/// ```
///
/// Per-user inbox (key forced to the signed-in user's id):
///
/// ```ignore
/// #[synced(topic = "inbox.updated", ws = "/ws/inbox", auth = "user", key = "self")]
/// pub async fn list_inbox() -> Result<Vec<Msg>, ServerFnError> {
///     Ok(vec![])
/// }
/// ```
///
/// See crate-level docs for the full attribute reference and generated symbols.
#[proc_macro_attribute]
pub fn synced(attr: TokenStream, item: TokenStream) -> TokenStream {
    synced::synced_impl(attr, item)
}

/// Registers a subscribe gate for a Photon topic: may this user open a socket on this key?
///
/// Runs once when an `auth = "user"` WebSocket on `topic` upgrades, as the subscriber's actor,
/// with the resolved key (`None` = whole topic). Returning `false` answers 403.
///
/// The first parameter is `&YourActor`, the type the host's `PhotonUserExtractor::actor`
/// wraps in `WsActor`; the macro downcasts it, and a different stored type denies. Use
/// `&photon_leptos::server::WsActor` to skip the downcast. The function itself is left as
/// written, so you can call it from tests.
///
/// # Example
///
/// ```ignore
/// #[cfg(feature = "ssr")]
/// #[photon_leptos::subscribe_gate(topic = "rooms.message")]
/// async fn may_join_room(actor: &SessionActor, room: Option<&str>) -> bool {
///     // Whole-topic subscriptions are not allowed on this feed.
///     let Some(room) = room else { return false };
///     rooms::is_member(actor, room).await.unwrap_or(false)
/// }
/// ```
#[proc_macro_attribute]
pub fn subscribe_gate(attr: TokenStream, item: TokenStream) -> TokenStream {
    gates::gate_impl(gates::GateKind::Subscribe, attr, item)
}

/// Registers a delivery gate for a Photon topic: may this subscriber see this event?
///
/// Runs before each event frame is sent to an `auth = "user"` socket on `topic`, as that
/// socket's actor. Returning `false` drops the frame for that socket only. The event still
/// carries the publisher's `actor_json` (publish with `publish_on_as`), which the gate may
/// read; browsers never receive it.
///
/// Same first-parameter rules as [`subscribe_gate`]. Gates that error should return `false`.
/// A call that takes longer than `photon_leptos::server::GATE_TIMEOUT` counts as `false`.
///
/// # Example
///
/// ```ignore
/// #[cfg(feature = "ssr")]
/// #[photon_leptos::delivery_gate(topic = "notes.changed")]
/// async fn can_see_note(actor: &SessionActor, event: &photon_leptos::server::Event) -> bool {
///     let Some(note_id) = event.topic_key.as_deref() else { return false };
///     notes::can_read(actor, note_id).await.unwrap_or(false)
/// }
/// ```
#[proc_macro_attribute]
pub fn delivery_gate(attr: TokenStream, item: TokenStream) -> TokenStream {
    gates::gate_impl(gates::GateKind::Delivery, attr, item)
}
