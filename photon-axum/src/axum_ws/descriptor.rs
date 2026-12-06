//! WS route descriptor for quark-based auto-discovery.
//!
//! Each `#[photon_leptos::synced]` invocation submits a [`WsRouteDescriptor`] via
//! `photon_leptos::inventory::submit!`. [`super::apply_ws_routes`] collects them at runtime.

/// Auth scoping mode for a synced WebSocket endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WsAuthMode {
    /// Unauthenticated. Clients may omit `?key=` (broadcast) or supply an
    /// optional client-selected key for partition scoping. Not the same as
    /// authenticated user scoping — hosts must still apply Origin / rate limits.
    None,
    /// Authenticated. The socket carries the user's actor from
    /// [`super::PhotonUserExtractor::actor`], and the topic's gates decide what it may see.
    ///
    /// With [`WsKeyMode::SelfUser`] the subscribe key is forced to
    /// [`super::PhotonUserExtractor::user_key`] instead (per-user inbox).
    User,
}

/// How an `auth = "user"` route picks its Photon subscribe key.
///
/// Ignored for [`WsAuthMode::None`] routes, which always use the optional client key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WsKeyMode {
    /// The client subscribes to the whole topic (no `?key=`) or a key it picks at runtime.
    /// The topic must have a delivery gate (see [`super::gates`]).
    #[default]
    Client,
    /// `key = "self"`: the key is always the signed-in user's
    /// [`user_key`](super::PhotonUserExtractor::user_key). A different `?key=` gets 403 and a
    /// missing user gets 401. Use for per-person inboxes such as notifications.
    SelfUser,
}

/// Descriptor for a `#[photon_leptos::synced]` WebSocket route.
///
/// Submitted via `inventory::submit!` by the proc macro and collected at runtime by
/// [`super::apply_ws_routes`].
#[derive(Debug, Clone)]
pub struct WsRouteDescriptor {
    /// Endpoint path (e.g. `"/ws/notifications"`).
    pub path: &'static str,
    /// Photon topic name (e.g. `"notifications.updated"`).
    pub topic: &'static str,
    /// Auth scoping mode.
    pub auth: WsAuthMode,
    /// Subscribe-key policy for [`WsAuthMode::User`] routes.
    pub key: WsKeyMode,
}

impl WsRouteDescriptor {
    /// Construct a route descriptor with [`WsKeyMode::Client`].
    pub const fn new(path: &'static str, topic: &'static str, auth: WsAuthMode) -> Self {
        Self {
            path,
            topic,
            auth,
            key: WsKeyMode::Client,
        }
    }

    /// Set the subscribe-key policy (`key = "self"` maps to [`WsKeyMode::SelfUser`]).
    #[must_use]
    pub const fn with_key_mode(mut self, key: WsKeyMode) -> Self {
        self.key = key;
        self
    }
}

impl quark::Registrable for WsRouteDescriptor {
    fn registry_key(&self) -> &str {
        self.path
    }
}

photon_backend::inventory::collect!(WsRouteDescriptor);
