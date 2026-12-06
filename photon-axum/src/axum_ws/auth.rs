//! Auth extraction for [`super::apply_ws_routes`].

use std::any::Any;
use std::fmt;
use std::sync::Arc;

use axum::extract::FromRequestParts;
use axum::http::request::Parts;

/// The subscriber's actor, as supplied by the host's [`PhotonUserExtractor::actor`].
///
/// photon-axum never looks inside it. It hands the same value to every subscribe gate and
/// delivery gate that runs for the socket, so gates check permissions as the person who opened
/// the socket. The host decides the concrete type (for example its session actor) and gates
/// get it back with [`WsActor::downcast_ref`]. Gates written with
/// `#[photon_leptos::subscribe_gate]` / `#[photon_leptos::delivery_gate]` take `&YourActor`
/// and the macro does the downcast.
///
/// `Debug` prints `WsActor(..)` so the actor never reaches logs by accident.
#[derive(Clone)]
pub struct WsActor(Arc<dyn Any + Send + Sync>);

impl WsActor {
    /// Wrap a host actor value.
    #[must_use]
    pub fn new<T: Any + Send + Sync>(actor: T) -> Self {
        Self(Arc::new(actor))
    }

    /// Wrap an actor the host already shares behind an `Arc`.
    #[must_use]
    pub fn from_arc<T: Any + Send + Sync>(actor: Arc<T>) -> Self {
        Self(actor)
    }

    /// Borrow the actor as `T`, or `None` when the host stored a different type.
    #[must_use]
    pub fn downcast_ref<T: Any>(&self) -> Option<&T> {
        self.0.as_ref().downcast_ref::<T>()
    }
}

impl fmt::Debug for WsActor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WsActor(..)")
    }
}

/// Reads the signed-in user from an Axum request extractor.
///
/// Implement this on a newtype wrapping your auth session to support
/// `#[photon_leptos::synced(auth = "user")]` routes. The host passes the concrete type at
/// [`crate::ws_router`]::<`S`, `Auth`>.
///
/// | Route | Uses |
/// |-------|------|
/// | `auth = "user", key = "self"` | [`user_key`](Self::user_key) is the subscribe key; [`actor`](Self::actor) only when the topic has gates |
/// | `auth = "user"` (topic-wide or client key) | [`actor`](Self::actor) is required and is passed to the topic's gates |
///
/// # Example
///
/// ```rust,ignore
/// impl PhotonUserExtractor for SessionAuth {
///     fn user_key(&self) -> Option<String> {
///         self.user_id.clone()
///     }
///
///     fn actor(&self) -> Option<WsActor> {
///         // The same actor the host's server functions run as.
///         self.session_actor.clone().map(WsActor::new)
///     }
/// }
/// ```
pub trait PhotonUserExtractor: Send + 'static {
    /// Return `Some(key)` for an authenticated user, `None` otherwise.
    ///
    /// Routes declared with `key = "self"` subscribe with this key.
    fn user_key(&self) -> Option<String>;

    /// Return the authenticated user's actor, `None` when signed out.
    ///
    /// Return the actor the host's own request handlers use for this session, never a
    /// broader one: gates decide what this socket may see by checking permissions as this
    /// actor. The default returns `None`, which keeps hosts that only serve
    /// `key = "self"` routes without gates working unchanged.
    fn actor(&self) -> Option<WsActor> {
        None
    }
}

/// Placeholder auth for headless runtimes: always succeeds extraction and provides no user key.
///
/// Use with [`super::apply_ws_routes`] when the process does not host an auth/session stack
/// (demos, E2E fixtures, internal tools).
#[derive(Clone, Copy, Debug, Default)]
pub struct HeadlessWsAuth;

impl PhotonUserExtractor for HeadlessWsAuth {
    fn user_key(&self) -> Option<String> {
        None
    }
}

impl<S> FromRequestParts<S> for HeadlessWsAuth
where
    S: Send + Sync,
{
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(_parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(HeadlessWsAuth)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq)]
    struct HostActor(&'static str);

    #[test]
    fn downcast_returns_the_stored_type_only() {
        let actor = WsActor::new(HostActor("alice"));
        assert_eq!(actor.downcast_ref::<HostActor>(), Some(&HostActor("alice")));
        assert!(actor.downcast_ref::<String>().is_none());
    }

    #[test]
    fn debug_hides_the_actor() {
        let actor = WsActor::from_arc(Arc::new(HostActor("alice")));
        assert_eq!(format!("{actor:?}"), "WsActor(..)");
    }

    #[test]
    fn default_actor_is_none() {
        assert!(HeadlessWsAuth.actor().is_none());
    }
}
