//! WebSocket endpoint that subscribes to Photon and forwards events to clients.
//!
//! Each message is a JSON Photon [`photon_backend::Event`] envelope without `actor_json`:
//! `event_id`, `topic_name`, `topic_key`, `seq`, `payload_json`, `created_at`. The publisher's
//! actor stays on the server, where delivery gates can read it. Clients parse `payload_json`
//! (see photon-leptos client helpers).
//!
//! [`synced_ws_handler_gated`] adds a per-socket [`DeliveryCheck`]: each event is checked as
//! the subscriber before its frame is sent, and a denied event is skipped for that socket only.
//!
//! ## Fanout modes
//!
//! - [`WsFanoutMode::PerSubscribe`] (default): one `photon.subscribe` + serialize
//!   per socket (legacy path).
//! - [`WsFanoutMode::BroadcastHub`]: shared subscribe + serialize per
//!   `(topic, key_filter)` via [`super::hub::WsBroadcastHub`].
//!
//! Mode defaults to [`WsFanoutMode::from_env`] (`PHOTON_AXUM_WS_FANOUT`), which
//! returns [`FanoutConfigError`] for unknown values. Prefer [`SyncedWsConfig::try_new`]
//! at boot; [`SyncedWsConfig::new`] panics on invalid env.
//!
//! ## Manual registration
//!
//! When not using inventory auto-discovery, register a handler directly:
//!
//! ```rust,ignore
//! use axum::{extract::ws::WebSocketUpgrade, routing::get, Router};
//! use photon_axum::{synced_ws_handler, SyncedWsConfig, HasPhoton};
//! use std::sync::Arc;
//!
//! async fn notifications_ws(
//!     ws: WebSocketUpgrade,
//!     State(state): State<AppState>,
//! ) -> axum::response::Response {
//!     // Prefer try_new at boot; `new` panics on invalid PHOTON_AXUM_WS_FANOUT.
//!     let config = SyncedWsConfig::try_new("notifications.updated", None)
//!         .expect("valid fanout env");
//!     synced_ws_handler(ws, state.photon_arc(), state.ws_hub(), config).await
//! }
//!
//! let app = Router::new().route("/ws/notifications", get(notifications_ws));
//! ```
//!
//! This bridge is **fire-and-forget** (live-tail only). Durable named Photon
//! subscriptions belong in backend workers, not browser WebSocket routes.

use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::response::IntoResponse;
use futures::{SinkExt, StreamExt};

use photon_backend::instrumentation::log_ops;
use photon_backend::Event;
use photon_runtime::Photon;
use serde::ser::{Serialize, SerializeStruct, Serializer};

use super::gates::DeliveryCheck;
use super::hub::WsBroadcastHub;

/// Serializes an [`Event`] for browsers: every field except `actor_json`.
struct BrowserFrame<'a>(&'a Event);

impl Serialize for BrowserFrame<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let ev = self.0;
        let mut st = serializer.serialize_struct("Event", 6)?;
        st.serialize_field("event_id", &ev.event_id)?;
        st.serialize_field("topic_name", &ev.topic_name)?;
        st.serialize_field("topic_key", &ev.topic_key)?;
        st.serialize_field("seq", &ev.seq)?;
        st.serialize_field("payload_json", &ev.payload_json)?;
        st.serialize_field("created_at", &ev.created_at)?;
        st.end()
    }
}

/// JSON text sent to browsers for `event` (no `actor_json`).
pub(crate) fn browser_frame_json(event: &Event) -> serde_json::Result<String> {
    serde_json::to_string(&BrowserFrame(event))
}

/// How WebSocket handlers obtain and share Photon subscribe pipelines.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum WsFanoutMode {
    /// One `photon.subscribe` + JSON serialize per socket (default).
    #[default]
    PerSubscribe,
    /// Shared subscribe + serialize per `(topic, key_filter)` via [`WsBroadcastHub`].
    BroadcastHub,
}

impl WsFanoutMode {
    /// Resolve mode from `PHOTON_AXUM_WS_FANOUT` (`per_subscribe` | `broadcast_hub`).
    ///
    /// Unset or empty → [`WsFanoutMode::PerSubscribe`].
    /// Unknown values → [`Err`].
    pub fn from_env() -> Result<Self, FanoutConfigError> {
        match std::env::var("PHOTON_AXUM_WS_FANOUT") {
            Err(_) => Ok(Self::PerSubscribe),
            Ok(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Ok(Self::PerSubscribe);
                }
                Self::parse(trimmed).ok_or(FanoutConfigError::UnknownEnvValue(raw))
            }
        }
    }

    /// Parse a CLI / config string (`per_subscribe` | `broadcast_hub`).
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "per_subscribe" | "per-subscribe" => Some(Self::PerSubscribe),
            "broadcast_hub" | "hub" => Some(Self::BroadcastHub),
            _ => None,
        }
    }

    /// Stable slug for reports and logs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PerSubscribe => "per_subscribe",
            Self::BroadcastHub => "broadcast_hub",
        }
    }
}

/// Invalid WebSocket fanout configuration.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FanoutConfigError {
    /// `PHOTON_AXUM_WS_FANOUT` was set to an unrecognized value.
    #[error("invalid PHOTON_AXUM_WS_FANOUT={0:?}; expected per_subscribe or broadcast_hub")]
    UnknownEnvValue(String),
    /// [`WsFanoutMode::BroadcastHub`] was requested but no hub is on app state.
    #[error("PHOTON_AXUM_WS_FANOUT=broadcast_hub requires HasPhoton::ws_hub() to return Some")]
    HubRequiredButMissing,
}

/// Configuration for a WebSocket endpoint that forwards Photon events.
///
/// Browser clients use ephemeral `Photon::subscribe(topic, key_filter, None)`.
#[derive(Clone, Debug)]
pub struct SyncedWsConfig {
    /// Photon topic name (e.g. `"user.notifications"`).
    pub topic: String,

    /// Optional key filter (e.g. user_id) for scoping events to a specific key.
    pub key_filter: Option<String>,

    /// Fanout strategy for this connection.
    pub fanout: WsFanoutMode,
}

impl SyncedWsConfig {
    /// Build config with fanout from [`WsFanoutMode::from_env`].
    ///
    /// # Errors
    ///
    /// Returns [`FanoutConfigError`] when the environment value is invalid.
    pub fn try_new(
        topic: impl Into<String>,
        key_filter: Option<String>,
    ) -> Result<Self, FanoutConfigError> {
        Ok(Self {
            topic: topic.into(),
            key_filter,
            fanout: WsFanoutMode::from_env()?,
        })
    }

    /// Build config with fanout from [`WsFanoutMode::from_env`].
    ///
    /// # Panics
    ///
    /// Panics if `PHOTON_AXUM_WS_FANOUT` is set to an invalid value. Prefer
    /// [`Self::try_new`] in production boot paths.
    #[must_use]
    pub fn new(topic: impl Into<String>, key_filter: Option<String>) -> Self {
        Self::try_new(topic, key_filter).unwrap_or_else(|e| {
            panic!("SyncedWsConfig::new: {e}");
        })
    }

    /// Builder: set fanout mode.
    #[must_use]
    pub fn with_fanout(mut self, fanout: WsFanoutMode) -> Self {
        self.fanout = fanout;
        self
    }
}

/// Upgrade handler: subscribe to `config.topic` and forward serialized events.
///
/// When `config.fanout` is [`WsFanoutMode::BroadcastHub`], `hub` must be `Some`. If it is
/// `None`, this handler responds with **503 Service Unavailable** and the
/// [`FanoutConfigError::HubRequiredButMissing`] message rather than falling back to
/// per-subscribe fanout.
pub async fn synced_ws_handler(
    ws: WebSocketUpgrade,
    photon: Arc<Photon>,
    hub: Option<Arc<WsBroadcastHub>>,
    config: SyncedWsConfig,
) -> axum::response::Response {
    upgrade(ws, photon, hub, config, None)
}

/// Like [`synced_ws_handler`], but runs `delivery` before each frame is sent to this socket.
///
/// Events the check denies (or that time out, see
/// [`GATE_TIMEOUT`](super::gates::GATE_TIMEOUT)) are skipped for this socket only. Works in
/// both fanout modes; with [`WsFanoutMode::BroadcastHub`] the group still subscribes and
/// serializes once, and each member checks its own copy.
pub async fn synced_ws_handler_gated(
    ws: WebSocketUpgrade,
    photon: Arc<Photon>,
    hub: Option<Arc<WsBroadcastHub>>,
    config: SyncedWsConfig,
    delivery: DeliveryCheck,
) -> axum::response::Response {
    upgrade(ws, photon, hub, config, Some(delivery))
}

fn upgrade(
    ws: WebSocketUpgrade,
    photon: Arc<Photon>,
    hub: Option<Arc<WsBroadcastHub>>,
    config: SyncedWsConfig,
    delivery: Option<DeliveryCheck>,
) -> axum::response::Response {
    if matches!(config.fanout, WsFanoutMode::BroadcastHub) && hub.is_none() {
        let msg = FanoutConfigError::HubRequiredButMissing.to_string();
        log_ops("axum_ws", "hub_missing", &msg, &config.topic, "", "");
        return (axum::http::StatusCode::SERVICE_UNAVAILABLE, msg).into_response();
    }
    ws.on_upgrade(move |socket| handle_socket(socket, photon, hub, config, delivery))
}

/// Whether `delivery` (if any) lets this socket see `event`.
async fn delivery_allows(delivery: Option<&DeliveryCheck>, event: &Event) -> bool {
    match delivery {
        Some(check) => check.allows(event).await,
        None => true,
    }
}

async fn handle_socket(
    socket: WebSocket,
    photon: Arc<Photon>,
    hub: Option<Arc<WsBroadcastHub>>,
    config: SyncedWsConfig,
    delivery: Option<DeliveryCheck>,
) {
    let key_filter = config.key_filter.clone();
    let topic = config.topic.clone();

    log_ops("axum_ws", "connect", "client connected", &topic, "", "");

    if matches!(config.fanout, WsFanoutMode::BroadcastHub) {
        let Some(hub) = hub else {
            // Checked in synced_ws_handler; defensive.
            log_ops(
                "axum_ws",
                "hub_missing",
                "broadcast_hub requested but no hub; closing",
                &topic,
                "",
                "",
            );
            return;
        };
        handle_socket_hub(socket, photon, hub, topic, key_filter, delivery).await;
        return;
    }

    let (mut sink, mut client_rx) = socket.split();
    let mut stream = photon.subscribe(&topic, key_filter.as_deref(), None);

    loop {
        tokio::select! {
            ev = stream.next() => {
                match ev {
                    Some(Ok(event)) if !delivery_allows(delivery.as_ref(), &event).await => {}
                    Some(Ok(event)) => match browser_frame_json(&event) {
                        Ok(json) => {
                            if sink.send(Message::Text(json.into())).await.is_err() {
                                log_ops(
                                    "axum_ws",
                                    "disconnect",
                                    "send failed (client gone)",
                                    &topic,
                                    "",
                                    "",
                                );
                                break;
                            }
                        }
                        Err(e) => {
                            log_ops(
                                "axum_ws",
                                "serialize_error",
                                "failed to serialize event for ws",
                                &topic,
                                "",
                                &e.to_string(),
                            );
                        }
                    },
                    Some(Err(e)) => {
                        log_ops(
                            "axum_ws",
                            "subscription_error",
                            "photon subscription error",
                            &topic,
                            "",
                            &e.to_string(),
                        );
                        break;
                    }
                    None => break,
                }
            }
            msg = client_rx.next() => {
                match msg {
                    None | Some(Ok(Message::Close(_)) | Err(_)) => {
                        log_ops(
                            "axum_ws",
                            "disconnect",
                            "client read closed",
                            &topic,
                            "",
                            "",
                        );
                        break;
                    }
                    Some(Ok(_)) => {}
                }
            }
        }
    }

    log_ops(
        "axum_ws",
        "disconnect",
        "client disconnected",
        &topic,
        "",
        "",
    );

    let _ = SinkExt::close(&mut sink).await;
}

async fn handle_socket_hub(
    socket: WebSocket,
    photon: Arc<Photon>,
    hub: Arc<WsBroadcastHub>,
    topic: String,
    key_filter: Option<String>,
    delivery: Option<DeliveryCheck>,
) {
    let (mut sink, mut client_rx) = socket.split();
    let mut sub = hub.join(photon, topic.clone(), key_filter);

    loop {
        tokio::select! {
            frame = sub.rx.recv() => {
                match frame {
                    Some(frame) if !delivery_allows(delivery.as_ref(), frame.event()).await => {}
                    Some(frame) => {
                        if sink
                            .send(Message::Text(frame.json().to_owned().into()))
                            .await
                            .is_err()
                        {
                            log_ops(
                                "axum_ws",
                                "disconnect",
                                "send failed (client gone)",
                                &topic,
                                "",
                                "",
                            );
                            break;
                        }
                    }
                    None => break,
                }
            }
            msg = client_rx.next() => {
                match msg {
                    None | Some(Ok(Message::Close(_)) | Err(_)) => {
                        log_ops(
                            "axum_ws",
                            "disconnect",
                            "client read closed",
                            &topic,
                            "",
                            "",
                        );
                        break;
                    }
                    Some(Ok(_)) => {}
                }
            }
        }
    }

    log_ops(
        "axum_ws",
        "disconnect",
        "client disconnected",
        &topic,
        "",
        "",
    );

    let _ = SinkExt::close(&mut sink).await;
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn event() -> Event {
        Event {
            event_id: "e-1".into(),
            topic_name: "t".into(),
            topic_key: Some("k".into()),
            seq: 3,
            actor_json: serde_json::json!({"User": {"id": "secret-user"}}),
            payload_json: serde_json::json!({"note": "hi"}),
            created_at: chrono_now(),
        }
    }

    fn chrono_now() -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::from_timestamp(1_700_000_000, 0).expect("valid timestamp")
    }

    #[test]
    fn browser_frame_drops_actor_json_and_keeps_the_rest() {
        let json = browser_frame_json(&event()).unwrap();
        assert!(!json.contains("actor_json"), "{json}");
        assert!(!json.contains("secret-user"), "{json}");
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["event_id"], "e-1");
        assert_eq!(value["topic_name"], "t");
        assert_eq!(value["topic_key"], "k");
        assert_eq!(value["seq"], 3);
        assert_eq!(value["payload_json"]["note"], "hi");
        assert!(value["created_at"].is_string());
    }
}
