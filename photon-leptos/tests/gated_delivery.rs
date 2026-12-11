//! Gated `auth = "user"` routes over real sockets: two signed-in users on one topic, and only
//! the one the delivery gate admits gets the frame. Also covers subscribe gates, `key = "self"`
//! and both fanout modes.

#![cfg(feature = "ssr")]
#![allow(missing_docs)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::Router;
use futures::StreamExt;
use http::StatusCode;
use leptos::prelude::Update;
use photon::Photon;
use photon_leptos::server::{
    try_ws_router, Event, HasPhoton, PhotonUserExtractor, WsActor, WsBroadcastHub,
};
use photon_leptos::{delivery_gate, subscribe_gate, synced};
use tokio::net::TcpStream;
use tokio::sync::{Mutex, MutexGuard};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::error::Error as WsError;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

static PHOTON_TEST_LOCK: Mutex<()> = Mutex::const_new(());

const NOTES: &str = "leptos.gated.notes";
const ROOMS: &str = "leptos.gated.rooms";

#[synced(topic = "leptos.gated.notes", ws = "/ws/gated-notes", auth = "user")]
pub async fn gated_notes() -> Result<(), String> {
    Ok(())
}

#[synced(topic = "leptos.gated.rooms", ws = "/ws/gated-rooms", auth = "user")]
pub async fn gated_rooms() -> Result<(), String> {
    Ok(())
}

#[synced(
    topic = "leptos.gated.inbox",
    ws = "/ws/gated-inbox",
    auth = "user",
    key = "self"
)]
pub async fn gated_inbox() -> Result<(), String> {
    Ok(())
}

/// The host's actor type; gates receive it back from `WsActor`.
struct TestActor {
    name: String,
}

#[delivery_gate(topic = "leptos.gated.notes")]
async fn note_visible(actor: &TestActor, event: &Event) -> bool {
    event
        .payload_json
        .get("visible_to")
        .and_then(serde_json::Value::as_str)
        == Some(actor.name.as_str())
}

#[subscribe_gate(topic = "leptos.gated.rooms")]
async fn may_join_room(actor: &TestActor, room: Option<&str>) -> bool {
    actor.name == "alice" && room == Some("room-a")
}

#[delivery_gate(topic = "leptos.gated.rooms")]
async fn room_member_sees_all(_actor: &WsActor, _event: &Event) -> bool {
    true
}

/// Reads the user from an `x-test-user` header.
struct HeaderUser(Option<String>);

impl PhotonUserExtractor for HeaderUser {
    fn user_key(&self) -> Option<String> {
        self.0.clone()
    }

    fn actor(&self) -> Option<WsActor> {
        self.0.clone().map(|name| WsActor::new(TestActor { name }))
    }
}

impl<S: Send + Sync> FromRequestParts<S> for HeaderUser {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Self(
            parts
                .headers
                .get("x-test-user")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned),
        ))
    }
}

#[derive(Clone)]
struct TestState {
    photon: Arc<Photon>,
    hub: Arc<WsBroadcastHub>,
}

impl HasPhoton for TestState {
    fn photon_arc(&self) -> Arc<Photon> {
        Arc::clone(&self.photon)
    }

    fn ws_hub(&self) -> Option<Arc<WsBroadcastHub>> {
        Some(Arc::clone(&self.hub))
    }

    fn allow_ws_origin(&self, _origin: Option<&str>) -> bool {
        true
    }
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct Server {
    base: String,
    photon: Arc<Photon>,
    _guard: MutexGuard<'static, ()>,
}

async fn serve(fanout: &str) -> Server {
    let guard = PHOTON_TEST_LOCK.lock().await;
    std::env::set_var(
        "PHOTON_TRANSPORT_KEY",
        "cGhvdG9uLWRldi10cmFuc3BvcnQta2V5LTMyYnl0ZXM=",
    );
    std::env::set_var("PHOTON_AXUM_WS_FANOUT", fanout);
    let photon = Arc::new(
        Photon::builder()
            .auto_registry()
            .build()
            .expect("photon boot"),
    );
    let state = TestState {
        photon: Arc::clone(&photon),
        hub: Arc::new(WsBroadcastHub::new()),
    };
    let app = try_ws_router::<TestState, HeaderUser>(Router::new())
        .expect("gated routes mount")
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve");
    });
    tokio::time::sleep(Duration::from_millis(10)).await;
    Server {
        base: format!("ws://{addr}"),
        photon,
        _guard: guard,
    }
}

async fn connect(server: &Server, path: &str, user: Option<&str>) -> Result<Socket, StatusCode> {
    let mut request = format!("{}{path}", server.base)
        .into_client_request()
        .expect("ws request");
    if let Some(user) = user {
        request
            .headers_mut()
            .insert("x-test-user", user.parse().expect("header"));
    }
    match tokio_tungstenite::connect_async(request).await {
        Ok((socket, _)) => Ok(socket),
        Err(WsError::Http(response)) => Err(response.status()),
        Err(other) => panic!("unexpected ws error: {other:?}"),
    }
}

async fn next_frame(socket: &mut Socket, wait: Duration) -> Option<serde_json::Value> {
    loop {
        match tokio::time::timeout(wait, socket.next()).await {
            Err(_) | Ok(None) => return None,
            Ok(Some(Ok(Message::Text(text)))) => {
                return Some(serde_json::from_str(text.as_str()).expect("frame json"));
            }
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(e))) => panic!("socket error: {e}"),
        }
    }
}

async fn publish_note(server: &Server, note_id: &str, visible_to: &str) {
    server
        .photon
        .publish(
            NOTES,
            Some(note_id),
            serde_json::json!({"User": {"name": "publisher"}}),
            serde_json::json!({"note_id": note_id, "visible_to": visible_to}),
        )
        .await
        .expect("publish");
}

async fn only_the_permitted_subscriber_gets_the_frame(fanout: &str) {
    let server = serve(fanout).await;
    let mut alice = connect(&server, "/ws/gated-notes", Some("alice"))
        .await
        .expect("alice upgrades");
    let mut bob = connect(&server, "/ws/gated-notes", Some("bob"))
        .await
        .expect("bob upgrades");
    tokio::time::sleep(Duration::from_millis(150)).await;

    publish_note(&server, "n-1", "alice").await;
    let frame = next_frame(&mut alice, Duration::from_secs(2))
        .await
        .expect("alice receives her note");
    assert_eq!(frame["payload_json"]["visible_to"], "alice");
    assert_eq!(frame["topic_key"], "n-1");
    assert!(
        frame.get("actor_json").is_none(),
        "browser frames must not carry the publisher's actor: {frame}"
    );
    assert!(
        next_frame(&mut bob, Duration::from_millis(300))
            .await
            .is_none(),
        "bob must not receive alice's note"
    );

    publish_note(&server, "n-2", "bob").await;
    let frame = next_frame(&mut bob, Duration::from_secs(2))
        .await
        .expect("bob receives his note");
    assert_eq!(frame["payload_json"]["visible_to"], "bob");
    assert!(
        next_frame(&mut alice, Duration::from_millis(300))
            .await
            .is_none(),
        "alice must not receive bob's note"
    );
}

#[tokio::test]
async fn delivery_gate_per_subscribe_mode() {
    only_the_permitted_subscriber_gets_the_frame("per_subscribe").await;
}

#[tokio::test]
async fn delivery_gate_broadcast_hub_mode() {
    only_the_permitted_subscriber_gets_the_frame("broadcast_hub").await;
}

#[tokio::test]
async fn topic_wide_user_route_rejects_signed_out_socket() {
    let server = serve("per_subscribe").await;
    assert_eq!(
        connect(&server, "/ws/gated-notes", None).await.err(),
        Some(StatusCode::UNAUTHORIZED)
    );
}

#[tokio::test]
async fn subscribe_gate_checks_the_runtime_key() {
    let server = serve("per_subscribe").await;
    let mut alice = connect(&server, "/ws/gated-rooms?key=room-a", Some("alice"))
        .await
        .expect("alice may join room-a");
    for (path, user) in [
        ("/ws/gated-rooms?key=room-a", "bob"),
        ("/ws/gated-rooms?key=room-b", "alice"),
        ("/ws/gated-rooms", "alice"),
    ] {
        assert_eq!(
            connect(&server, path, Some(user)).await.err(),
            Some(StatusCode::FORBIDDEN),
            "{user} on {path}"
        );
    }

    tokio::time::sleep(Duration::from_millis(150)).await;
    server
        .photon
        .publish(
            ROOMS,
            Some("room-a"),
            serde_json::json!({"User": {"name": "bob"}}),
            serde_json::json!({"text": "hi"}),
        )
        .await
        .expect("publish");
    let frame = next_frame(&mut alice, Duration::from_secs(2))
        .await
        .expect("room frame");
    assert_eq!(frame["payload_json"]["text"], "hi");
}

#[tokio::test]
async fn self_key_route_keeps_inbox_policy() {
    let server = serve("per_subscribe").await;
    connect(&server, "/ws/gated-inbox", Some("alice"))
        .await
        .expect("own inbox");
    connect(&server, "/ws/gated-inbox?key=alice", Some("alice"))
        .await
        .expect("own inbox with matching key");
    assert_eq!(
        connect(&server, "/ws/gated-inbox?key=bob", Some("alice"))
            .await
            .err(),
        Some(StatusCode::FORBIDDEN)
    );
    assert_eq!(
        connect(&server, "/ws/gated-inbox", None).await.err(),
        Some(StatusCode::UNAUTHORIZED)
    );
}
