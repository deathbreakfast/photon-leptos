//! Resolve the Photon subscribe `key_filter` from auth mode and optional client key.
//!
//! # Policy ([`resolve_route_key`])
//!
//! | Route | Client `key` (`?key=`) | Result |
//! |-------|------------------------|--------|
//! | `auth = "none"` | absent | `Ok(None)` — broadcast |
//! | `auth = "none"` | present | `Ok(Some(key))` |
//! | `auth = "user"` | absent | `Ok(None)` — whole topic; the delivery gate filters |
//! | `auth = "user"` | present | `Ok(Some(key))`; the subscribe gate may still refuse it |
//! | `auth = "user", key = "self"` | absent | `Ok(Some(user_key))`, or [`MissingUser`](KeyResolveError::MissingUser) |
//! | `auth = "user", key = "self"` | present | `Ok(Some(key))` if `user_key == key`, else [`KeyMismatch`](KeyResolveError::KeyMismatch) |
//!
//! Key resolution only picks the key. Whether an `auth = "user"` socket is signed in at all
//! (has an actor) is checked by the route before this runs.
//!
//! HTTP responses should use [`KeyResolveError::client_message`] so mismatch
//! bodies never reflect raw key identifiers.
//!
//! [`resolve_subscribe_key`] is the older entry point; for [`WsAuthMode::User`] it applies the
//! `key = "self"` rows.
//!
//! # Examples
//!
//! Broadcast (`auth = none`, no client key):
//!
//! ```
//! use photon_axum::axum_ws::key_resolve::resolve_route_key;
//! use photon_axum::{WsAuthMode, WsKeyMode};
//!
//! let key = resolve_route_key(WsAuthMode::None, WsKeyMode::Client, None, None).unwrap();
//! assert_eq!(key, None);
//! ```
//!
//! Topic-wide authenticated subscription (`auth = user`, no client key):
//!
//! ```
//! use photon_axum::axum_ws::key_resolve::resolve_route_key;
//! use photon_axum::{WsAuthMode, WsKeyMode};
//!
//! let key = resolve_route_key(WsAuthMode::User, WsKeyMode::Client, Some("1234"), None).unwrap();
//! assert_eq!(key, None);
//! ```
//!
//! Runtime key picked by the client (`auth = user`):
//!
//! ```
//! use photon_axum::axum_ws::key_resolve::resolve_route_key;
//! use photon_axum::{WsAuthMode, WsKeyMode};
//!
//! let key = resolve_route_key(
//!     WsAuthMode::User,
//!     WsKeyMode::Client,
//!     Some("1234"),
//!     Some("task-42"),
//! )
//! .unwrap();
//! assert_eq!(key.as_deref(), Some("task-42"));
//! ```
//!
//! Per-user inbox (`auth = user, key = "self"`), client key must match:
//!
//! ```
//! use photon_axum::axum_ws::key_resolve::resolve_route_key;
//! use photon_axum::{KeyResolveError, WsAuthMode, WsKeyMode};
//!
//! let key = resolve_route_key(WsAuthMode::User, WsKeyMode::SelfUser, Some("1234"), None).unwrap();
//! assert_eq!(key.as_deref(), Some("1234"));
//!
//! let err = resolve_route_key(
//!     WsAuthMode::User,
//!     WsKeyMode::SelfUser,
//!     Some("1234"),
//!     Some("1235"),
//! )
//! .unwrap_err();
//! assert!(matches!(err, KeyResolveError::KeyMismatch { .. }));
//! ```

use thiserror::Error;

use super::descriptor::{WsAuthMode, WsKeyMode};

/// Failure resolving a subscribe key for a WebSocket upgrade.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum KeyResolveError {
    /// `auth = "user"` but the request isn't signed in (no user key for `key = "self"`, or
    /// no actor for other user routes).
    #[error("auth=user requires an authenticated user key")]
    MissingUser,
    /// Client `?key=` did not equal the authenticated `user_key`.
    ///
    /// Display / [`Self::client_message`] never include raw key material (SEC-001).
    #[error("key does not match authenticated scope")]
    KeyMismatch {
        /// Key from the host auth extractor.
        user_key: String,
        /// Key from the client query string.
        client_key: String,
    },
}

impl KeyResolveError {
    /// Client-facing HTTP body (never includes raw key material).
    #[must_use]
    pub fn client_message(&self) -> &'static str {
        match self {
            Self::MissingUser => "auth=user requires an authenticated user key",
            Self::KeyMismatch { .. } => "key does not match authenticated scope",
        }
    }
}

/// Resolve the Photon `key_filter` for a WS upgrade on a route with `auth_mode` and
/// `key_mode`.
///
/// See the module-level policy table and examples.
///
/// # Errors
///
/// Only for [`WsKeyMode::SelfUser`] user routes: [`KeyResolveError::MissingUser`] when
/// `user_key` is absent or empty, [`KeyResolveError::KeyMismatch`] when the client key differs
/// from it.
pub fn resolve_route_key(
    auth_mode: WsAuthMode,
    key_mode: WsKeyMode,
    user_key: Option<&str>,
    client_key: Option<&str>,
) -> Result<Option<String>, KeyResolveError> {
    match (auth_mode, key_mode) {
        (WsAuthMode::None, _) | (WsAuthMode::User, WsKeyMode::Client) => {
            Ok(client_key.filter(|k| !k.is_empty()).map(str::to_owned))
        }
        (WsAuthMode::User, WsKeyMode::SelfUser) => resolve_user_mode(user_key, client_key),
    }
}

/// Resolve the Photon `key_filter` for a WS upgrade (older entry point).
///
/// For [`WsAuthMode::User`] this applies the `key = "self"` policy, the only user policy that
/// existed before gates. New code should call [`resolve_route_key`].
///
/// # Errors
///
/// Returns [`KeyResolveError::MissingUser`] when `auth_mode` is [`WsAuthMode::User`] and
/// `user_key` is absent or empty.
///
/// Returns [`KeyResolveError::KeyMismatch`] when the client supplies a `?key=` query value that
/// does not equal the authenticated user key. HTTP handlers should map both cases to a generic
/// 403 via [`KeyResolveError::client_message`] (raw keys are never reflected).
pub fn resolve_subscribe_key(
    auth_mode: WsAuthMode,
    user_key: Option<&str>,
    client_key: Option<&str>,
) -> Result<Option<String>, KeyResolveError> {
    resolve_route_key(auth_mode, WsKeyMode::SelfUser, user_key, client_key)
}

fn resolve_user_mode(
    user_key: Option<&str>,
    client_key: Option<&str>,
) -> Result<Option<String>, KeyResolveError> {
    let Some(user) = user_key.filter(|k| !k.is_empty()) else {
        return Err(KeyResolveError::MissingUser);
    };

    match client_key.filter(|k| !k.is_empty()) {
        None => Ok(Some(user.to_owned())),
        Some(client) if client == user => Ok(Some(user.to_owned())),
        Some(client) => Err(KeyResolveError::KeyMismatch {
            user_key: user.to_owned(),
            client_key: client.to_owned(),
        }),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn none_without_client_key_is_broadcast() {
        assert_eq!(
            resolve_subscribe_key(WsAuthMode::None, None, None).unwrap(),
            None
        );
    }

    #[test]
    fn none_with_client_key_scopes() {
        assert_eq!(
            resolve_subscribe_key(WsAuthMode::None, Some("ignored"), Some("k1")).unwrap(),
            Some("k1".into())
        );
    }

    #[test]
    fn user_without_client_uses_user_key() {
        assert_eq!(
            resolve_subscribe_key(WsAuthMode::User, Some("1234"), None).unwrap(),
            Some("1234".into())
        );
    }

    #[test]
    fn user_missing_identity_errors() {
        assert_eq!(
            resolve_subscribe_key(WsAuthMode::User, None, None).unwrap_err(),
            KeyResolveError::MissingUser
        );
        assert_eq!(
            resolve_subscribe_key(WsAuthMode::User, Some(""), None).unwrap_err(),
            KeyResolveError::MissingUser
        );
    }

    #[test]
    fn user_with_matching_client_key_ok() {
        assert_eq!(
            resolve_subscribe_key(WsAuthMode::User, Some("1234"), Some("1234")).unwrap(),
            Some("1234".into())
        );
    }

    fn route(
        key_mode: WsKeyMode,
        user: Option<&str>,
        client: Option<&str>,
    ) -> Result<Option<String>, KeyResolveError> {
        resolve_route_key(WsAuthMode::User, key_mode, user, client)
    }

    #[test]
    fn user_route_without_client_key_is_topic_wide() {
        assert_eq!(route(WsKeyMode::Client, Some("1234"), None).unwrap(), None);
        assert_eq!(
            route(WsKeyMode::Client, Some("1234"), Some("")).unwrap(),
            None
        );
    }

    #[test]
    fn user_route_takes_any_runtime_key() {
        assert_eq!(
            route(WsKeyMode::Client, Some("1234"), Some("task-9")).unwrap(),
            Some("task-9".into())
        );
        // Key choice doesn't need a user key; the route checks the actor separately.
        assert_eq!(
            route(WsKeyMode::Client, None, Some("task-9")).unwrap(),
            Some("task-9".into())
        );
    }

    #[test]
    fn self_key_forces_the_user_key() {
        assert_eq!(
            route(WsKeyMode::SelfUser, Some("1234"), None).unwrap(),
            Some("1234".into())
        );
        assert_eq!(
            route(WsKeyMode::SelfUser, Some("1234"), Some("1234")).unwrap(),
            Some("1234".into())
        );
    }

    #[test]
    fn self_key_mismatch_and_missing_user_error() {
        assert!(matches!(
            route(WsKeyMode::SelfUser, Some("1234"), Some("1235")).unwrap_err(),
            KeyResolveError::KeyMismatch { .. }
        ));
        assert_eq!(
            route(WsKeyMode::SelfUser, None, None).unwrap_err(),
            KeyResolveError::MissingUser
        );
        assert_eq!(
            route(WsKeyMode::SelfUser, Some(""), Some("1234")).unwrap_err(),
            KeyResolveError::MissingUser
        );
    }

    #[test]
    fn none_route_ignores_key_mode() {
        assert_eq!(
            resolve_route_key(WsAuthMode::None, WsKeyMode::SelfUser, None, Some("k")).unwrap(),
            Some("k".into())
        );
    }

    #[test]
    fn user_with_mismatched_client_key_errors() {
        let err = resolve_subscribe_key(WsAuthMode::User, Some("1234"), Some("1235")).unwrap_err();
        assert_eq!(
            err,
            KeyResolveError::KeyMismatch {
                user_key: "1234".into(),
                client_key: "1235".into(),
            }
        );
        let msg = err.to_string();
        assert!(!msg.contains("1234") && !msg.contains("1235"), "{msg}");
        assert_eq!(
            err.client_message(),
            "key does not match authenticated scope"
        );
    }
}
