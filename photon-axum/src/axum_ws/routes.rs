//! Automatic WebSocket route registration via quark auto-discovery.
//!
//! [`apply_ws_routes`] scans inventory for [`WsRouteDescriptor`] entries submitted by
//! `#[photon_leptos::synced]` and mounts Axum GET handlers. User-scoped routes use the
//! generic `Auth` type parameter — pass your host extractor at [`crate::ws_router`].
//!
//! # `auth = "user"` upgrade, step by step
//!
//! 1. Origin allowlist ([`HasPhoton::allow_ws_origin`]) — 403.
//! 2. Signed in: `key = "self"` needs [`PhotonUserExtractor::user_key`]; other user routes, or
//!    any user route whose topic has gates, need [`PhotonUserExtractor::actor`] — 401.
//! 3. Key ([`resolve_route_key`]) — 403 on a `key = "self"` mismatch.
//! 4. Subscribe gate, if the topic has one — 403 when it returns `false`.
//! 5. Upgrade. The delivery gate, if any, runs before every frame, as this subscriber.

use axum::extract::ws::WebSocketUpgrade;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};

use super::auth::PhotonUserExtractor;
use super::descriptor::{WsAuthMode, WsKeyMode, WsRouteDescriptor};
use super::gates::{check_subscribe, DeliveryCheck, GateRegistry, TopicGates};
use super::key_resolve::{resolve_route_key, KeyResolveError};
use super::state::HasPhoton;
use super::ws::{synced_ws_handler, synced_ws_handler_gated, SyncedWsConfig, WsFanoutMode};
use super::ws_query::client_key_from_uri;

/// Why the inventory routes and gates can't be mounted as declared.
///
/// Each variant is a configuration mistake that would otherwise leak events or silently drop
/// a gate, so mounting stops instead.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WsRouteError {
    /// An `auth = "user"` route without `key = "self"` whose topic has no delivery gate.
    #[error(
        "route {path} (topic {topic}) is auth = \"user\" without key = \"self\", but no \
         #[photon_leptos::delivery_gate(topic = \"{topic}\")] is registered; add a delivery \
         gate, or add key = \"self\" for a per-user inbox"
    )]
    UngatedUserRoute {
        /// Route path.
        path: &'static str,
        /// Photon topic.
        topic: &'static str,
    },
    /// An `auth = "none"` route on a topic that has a gate; it would bypass the gate.
    #[error(
        "route {path} is auth = \"none\" but topic {topic} has a gate; public routes would \
         bypass it. Make the route auth = \"user\" or move the gate"
    )]
    PublicRouteOnGatedTopic {
        /// Route path.
        path: &'static str,
        /// Photon topic.
        topic: &'static str,
    },
    /// Two gates of the same kind registered for one topic.
    #[error("two {kind} gates are registered for topic {topic}; keep one")]
    DuplicateGate {
        /// `"subscribe"` or `"delivery"`.
        kind: &'static str,
        /// Photon topic.
        topic: &'static str,
    },
}

/// Check a set of routes against the gates before mounting.
///
/// # Errors
///
/// The first [`WsRouteError`] found, in route order.
pub fn validate_ws_routes<'a>(
    routes: impl IntoIterator<Item = &'a WsRouteDescriptor>,
    gates: &GateRegistry,
) -> Result<(), WsRouteError> {
    for desc in routes {
        let topic_gates = gates.topic(desc.topic);
        match (desc.auth, desc.key) {
            (WsAuthMode::None, _) if topic_gates.any() => {
                return Err(WsRouteError::PublicRouteOnGatedTopic {
                    path: desc.path,
                    topic: desc.topic,
                });
            }
            (WsAuthMode::User, WsKeyMode::Client) if topic_gates.delivery.is_none() => {
                return Err(WsRouteError::UngatedUserRoute {
                    path: desc.path,
                    topic: desc.topic,
                });
            }
            _ => {}
        }
    }
    Ok(())
}

/// Register all `#[photon_leptos::synced]` WebSocket routes on the given router.
///
/// # Panics
///
/// Panics with the [`WsRouteError`] message when the routes and gates fail
/// [`validate_ws_routes`]; this runs at host boot, so a misconfigured host doesn't start.
/// Use [`try_apply_ws_routes`] to handle the error yourself.
pub fn apply_ws_routes<S, Auth>(router: axum::Router<S>) -> axum::Router<S>
where
    S: HasPhoton + Clone + Send + Sync + 'static,
    Auth: PhotonUserExtractor + axum::extract::FromRequestParts<S> + Send + 'static,
    <Auth as axum::extract::FromRequestParts<S>>::Rejection: IntoResponse + Send,
{
    try_apply_ws_routes::<S, Auth>(router).unwrap_or_else(|e| panic!("apply_ws_routes: {e}"))
}

/// Register all `#[photon_leptos::synced]` WebSocket routes, or explain why they can't be.
///
/// # Errors
///
/// [`WsRouteError`] when inventory holds duplicate gates or a route fails
/// [`validate_ws_routes`]. Nothing is mounted in that case.
pub fn try_apply_ws_routes<S, Auth>(
    router: axum::Router<S>,
) -> Result<axum::Router<S>, WsRouteError>
where
    S: HasPhoton + Clone + Send + Sync + 'static,
    Auth: PhotonUserExtractor + axum::extract::FromRequestParts<S> + Send + 'static,
    <Auth as axum::extract::FromRequestParts<S>>::Rejection: IntoResponse + Send,
{
    let registry = quark::Registry::<WsRouteDescriptor>::auto_discover();
    let gates = GateRegistry::global()?;
    validate_ws_routes(registry.iter(), gates)?;

    let mut r = router;
    for desc in registry.iter() {
        match desc.auth {
            WsAuthMode::None => {
                r = mount_none_route(r, desc.path, desc.topic);
            }
            WsAuthMode::User => {
                r = mount_user_route::<S, Auth>(r, desc);
            }
        }
    }

    Ok(r)
}

/// Return the valid `Origin` header value, if present.
pub fn origin_from_headers(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(axum::http::header::ORIGIN)
        .and_then(|v| v.to_str().ok())
}

/// Produce the standard response for a rejected WebSocket origin.
pub fn reject_origin() -> Response {
    (StatusCode::FORBIDDEN, "origin not allowed").into_response()
}

fn mount_none_route<S>(
    router: axum::Router<S>,
    path: &'static str,
    topic: &'static str,
) -> axum::Router<S>
where
    S: HasPhoton + Clone + Send + Sync + 'static,
{
    let topic = topic.to_string();
    router.route(
        path,
        axum::routing::get(
            move |ws: WebSocketUpgrade, State(state): State<S>, uri: Uri, headers: HeaderMap| {
                let topic = topic.clone();
                async move {
                    if !state.allow_ws_origin(origin_from_headers(&headers)) {
                        return reject_origin();
                    }
                    let client_key = client_key_from_uri(&uri);
                    match resolve_route_key(
                        WsAuthMode::None,
                        WsKeyMode::Client,
                        None,
                        client_key.as_deref(),
                    ) {
                        Ok(key_filter) => respond_upgrade(ws, state, topic, key_filter, None).await,
                        Err(err) => key_resolve_response(err),
                    }
                }
            },
        ),
    )
}

fn mount_user_route<S, Auth>(
    router: axum::Router<S>,
    desc: &'static WsRouteDescriptor,
) -> axum::Router<S>
where
    S: HasPhoton + Clone + Send + Sync + 'static,
    Auth: PhotonUserExtractor + axum::extract::FromRequestParts<S> + Send + 'static,
    <Auth as axum::extract::FromRequestParts<S>>::Rejection: IntoResponse + Send,
{
    router.route(
        desc.path,
        axum::routing::get(
            move |ws: WebSocketUpgrade,
                  auth: Auth,
                  State(state): State<S>,
                  uri: Uri,
                  headers: HeaderMap| async move {
                user_ws_upgrade(ws, auth, state, &uri, &headers, desc).await
            },
        ),
    )
}

/// Run the full `auth = "user"` upgrade for `desc` (see the module docs for the steps).
///
/// `ws_router` mounts this for every user route; the `handler` generated by `#[synced]` calls
/// it too, so manual registration enforces the same checks. Gates come from
/// [`GateRegistry::global`]. If that registry is invalid, or the route has no delivery gate
/// when it needs one, the request gets 500 instead of an ungated socket.
pub async fn user_ws_upgrade<S, Auth>(
    ws: WebSocketUpgrade,
    auth: Auth,
    state: S,
    uri: &Uri,
    headers: &HeaderMap,
    desc: &WsRouteDescriptor,
) -> Response
where
    S: HasPhoton,
    Auth: PhotonUserExtractor,
{
    // Read the session up front so `Auth` (Send, not necessarily Sync) isn't held across an
    // await.
    let identity = UserIdentity {
        user_key: auth.user_key(),
        actor: auth.actor(),
    };
    drop(auth);
    if !state.allow_ws_origin(origin_from_headers(headers)) {
        return reject_origin();
    }
    let gates = match GateRegistry::global()
        .and_then(|g| validate_ws_routes([desc], g).map(|()| g.topic(desc.topic)))
    {
        Ok(gates) => gates,
        Err(err) => return misconfigured_route_response(&err, desc.topic),
    };
    let client_key = client_key_from_uri(uri);
    match authorize_user(identity, desc, gates, client_key.as_deref()).await {
        Ok(UserGrant {
            key_filter,
            delivery,
        }) => respond_upgrade(ws, state, desc.topic.to_string(), key_filter, delivery).await,
        Err(denial) => denial.into_response(),
    }
}

/// What [`PhotonUserExtractor`] reported for the request.
struct UserIdentity {
    user_key: Option<String>,
    actor: Option<super::auth::WsActor>,
}

/// What an authorized user socket subscribes to.
struct UserGrant {
    key_filter: Option<String>,
    delivery: Option<DeliveryCheck>,
}

/// Why an upgrade was refused; turned into the HTTP response.
enum Denial {
    /// Not signed in, or a `key = "self"` mismatch.
    Key(KeyResolveError),
    /// The topic's subscribe gate returned `false`.
    SubscribeGate,
}

impl IntoResponse for Denial {
    fn into_response(self) -> Response {
        match self {
            Self::Key(err) => key_resolve_response(err),
            Self::SubscribeGate => {
                (StatusCode::FORBIDDEN, "subscription not allowed").into_response()
            }
        }
    }
}

/// Steps 2–4 of the user upgrade.
async fn authorize_user(
    identity: UserIdentity,
    desc: &WsRouteDescriptor,
    gates: TopicGates,
    client_key: Option<&str>,
) -> Result<UserGrant, Denial> {
    let UserIdentity { user_key, actor } = identity;
    let key_filter = resolve_route_key(WsAuthMode::User, desc.key, user_key.as_deref(), client_key)
        .map_err(Denial::Key)?;

    let needs_actor = desc.key == WsKeyMode::Client || gates.any();
    let actor = match actor {
        Some(actor) => Some(actor),
        None if needs_actor => return Err(Denial::Key(KeyResolveError::MissingUser)),
        None => None,
    };

    let Some(actor) = actor else {
        // key = "self" with no gates: the user key alone scopes the socket.
        return Ok(UserGrant {
            key_filter,
            delivery: None,
        });
    };

    if let Some(gate) = gates.subscribe {
        if !check_subscribe(gate, desc.topic, &actor, key_filter.as_deref()).await {
            photon_backend::instrumentation::log_ops(
                "axum_ws_auth",
                "subscribe_denied",
                "subscribe gate denied the upgrade",
                desc.topic,
                "",
                "",
            );
            return Err(Denial::SubscribeGate);
        }
    }

    Ok(UserGrant {
        key_filter,
        delivery: gates.delivery.map(|gate| DeliveryCheck::new(actor, gate)),
    })
}

fn misconfigured_route_response(err: &WsRouteError, topic: &str) -> Response {
    photon_backend::instrumentation::log_ops(
        "axum_ws_auth",
        "route_misconfigured",
        &err.to_string(),
        topic,
        "",
        "",
    );
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "websocket route is misconfigured",
    )
        .into_response()
}

async fn respond_upgrade<S>(
    ws: WebSocketUpgrade,
    state: S,
    topic: String,
    key_filter: Option<String>,
    delivery: Option<DeliveryCheck>,
) -> Response
where
    S: HasPhoton,
{
    let fanout = match WsFanoutMode::from_env() {
        Ok(mode) => mode,
        Err(err) => {
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                err.to_string(),
            )
                .into_response();
        }
    };
    let photon = HasPhoton::photon_arc(&state);
    let hub = HasPhoton::ws_hub(&state);
    if matches!(fanout, WsFanoutMode::BroadcastHub) && hub.is_none() {
        return (
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            super::ws::FanoutConfigError::HubRequiredButMissing.to_string(),
        )
            .into_response();
    }
    let config = SyncedWsConfig {
        topic,
        key_filter,
        fanout,
    };
    match delivery {
        Some(check) => synced_ws_handler_gated(ws, photon, hub, config, check).await,
        None => synced_ws_handler(ws, photon, hub, config).await,
    }
}

fn key_resolve_response(err: KeyResolveError) -> Response {
    let status = match &err {
        KeyResolveError::MissingUser => StatusCode::UNAUTHORIZED,
        KeyResolveError::KeyMismatch { .. } => StatusCode::FORBIDDEN,
    };
    if let KeyResolveError::KeyMismatch { .. } = &err {
        // Do not log raw key values (SEC-001).
        photon_backend::instrumentation::log_ops(
            "axum_ws_auth",
            "key_mismatch",
            "client key does not match authenticated user",
            "",
            "",
            "",
        );
    }
    (status, err.client_message().to_string()).into_response()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::super::auth::WsActor;
    use super::super::gates::{
        DeliveryGateDescriptor, GateFuture, SubscribeGateDescriptor, SubscribeGateFn,
    };
    use super::*;
    use photon_backend::Event;

    fn deny_delivery<'a>(_: &'a WsActor, _: &'a Event) -> GateFuture<'a> {
        Box::pin(async { false })
    }

    fn only_room_a<'a>(_: &'a WsActor, key: Option<&'a str>) -> GateFuture<'a> {
        Box::pin(async move { key == Some("room-a") })
    }

    const USER_TOPIC_WIDE: WsRouteDescriptor =
        WsRouteDescriptor::new("/ws/notes", "notes.changed", WsAuthMode::User);
    const USER_SELF: WsRouteDescriptor =
        WsRouteDescriptor::new("/ws/inbox", "inbox.updated", WsAuthMode::User)
            .with_key_mode(WsKeyMode::SelfUser);
    const PUBLIC_ON_NOTES: WsRouteDescriptor =
        WsRouteDescriptor::new("/ws/notes-public", "notes.changed", WsAuthMode::None);

    fn registry_with_delivery(topic: &'static str) -> GateRegistry {
        GateRegistry::from_descriptors(&[], &[DeliveryGateDescriptor::new(topic, deny_delivery)])
            .unwrap()
    }

    #[test]
    fn user_route_without_delivery_gate_refuses_to_mount() {
        let err = validate_ws_routes([&USER_TOPIC_WIDE], &GateRegistry::default()).unwrap_err();
        assert_eq!(
            err,
            WsRouteError::UngatedUserRoute {
                path: "/ws/notes",
                topic: "notes.changed"
            }
        );
        assert!(err.to_string().contains("key = \"self\""), "{err}");
    }

    #[test]
    fn user_route_with_delivery_gate_mounts() {
        validate_ws_routes([&USER_TOPIC_WIDE], &registry_with_delivery("notes.changed")).unwrap();
    }

    #[test]
    fn self_key_route_needs_no_gate() {
        validate_ws_routes([&USER_SELF], &GateRegistry::default()).unwrap();
    }

    #[test]
    fn public_route_on_gated_topic_refuses_to_mount() {
        let err = validate_ws_routes(
            [&USER_TOPIC_WIDE, &PUBLIC_ON_NOTES],
            &registry_with_delivery("notes.changed"),
        )
        .unwrap_err();
        assert!(matches!(err, WsRouteError::PublicRouteOnGatedTopic { .. }));
    }

    #[derive(Clone)]
    struct FakeAuth {
        user: Option<&'static str>,
        actor: bool,
    }

    impl PhotonUserExtractor for FakeAuth {
        fn user_key(&self) -> Option<String> {
            self.user.map(str::to_owned)
        }

        fn actor(&self) -> Option<WsActor> {
            self.actor.then(|| WsActor::new(self.user))
        }
    }

    fn gates(subscribe: Option<SubscribeGateFn>, delivery: bool) -> TopicGates {
        TopicGates {
            subscribe,
            delivery: delivery.then_some(deny_delivery as super::super::gates::DeliveryGateFn),
        }
    }

    async fn status_of(
        auth: FakeAuth,
        desc: &WsRouteDescriptor,
        gates: TopicGates,
        client_key: Option<&str>,
    ) -> Result<(Option<String>, bool), StatusCode> {
        let identity = UserIdentity {
            user_key: auth.user_key(),
            actor: auth.actor(),
        };
        authorize_user(identity, desc, gates, client_key)
            .await
            .map(|g| (g.key_filter, g.delivery.is_some()))
            .map_err(|d| d.into_response().status())
    }

    #[tokio::test]
    async fn topic_wide_user_route_needs_an_actor() {
        let signed_out = FakeAuth {
            user: Some("u1"),
            actor: false,
        };
        assert_eq!(
            status_of(signed_out, &USER_TOPIC_WIDE, gates(None, true), None).await,
            Err(StatusCode::UNAUTHORIZED)
        );
        let signed_in = FakeAuth {
            user: Some("u1"),
            actor: true,
        };
        assert_eq!(
            status_of(signed_in, &USER_TOPIC_WIDE, gates(None, true), None).await,
            Ok((None, true))
        );
    }

    #[tokio::test]
    async fn subscribe_gate_sees_the_runtime_key() {
        let auth = FakeAuth {
            user: Some("u1"),
            actor: true,
        };
        assert_eq!(
            status_of(
                auth.clone(),
                &USER_TOPIC_WIDE,
                gates(Some(only_room_a), true),
                Some("room-a")
            )
            .await,
            Ok((Some("room-a".into()), true))
        );
        assert_eq!(
            status_of(
                auth,
                &USER_TOPIC_WIDE,
                gates(Some(only_room_a), true),
                Some("room-b")
            )
            .await,
            Err(StatusCode::FORBIDDEN)
        );
    }

    #[tokio::test]
    async fn self_key_keeps_the_old_inbox_behaviour() {
        let user_only = FakeAuth {
            user: Some("u1"),
            actor: false,
        };
        assert_eq!(
            status_of(user_only.clone(), &USER_SELF, gates(None, false), None).await,
            Ok((Some("u1".into()), false))
        );
        assert_eq!(
            status_of(user_only, &USER_SELF, gates(None, false), Some("u2")).await,
            Err(StatusCode::FORBIDDEN)
        );
        let missing = FakeAuth {
            user: None,
            actor: false,
        };
        assert_eq!(
            status_of(missing, &USER_SELF, gates(None, false), None).await,
            Err(StatusCode::UNAUTHORIZED)
        );
    }

    #[tokio::test]
    async fn self_key_with_gates_needs_an_actor() {
        let user_only = FakeAuth {
            user: Some("u1"),
            actor: false,
        };
        assert_eq!(
            status_of(user_only, &USER_SELF, gates(None, true), None).await,
            Err(StatusCode::UNAUTHORIZED)
        );
    }

    #[test]
    fn subscribe_gate_descriptor_is_constructible() {
        let d = SubscribeGateDescriptor::new("t", only_room_a);
        assert_eq!(d.topic, "t");
    }
}
