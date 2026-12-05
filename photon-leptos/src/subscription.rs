//! Shared subscription handle and the page-level, runtime-keyed subscription.
//!
//! [`provide_photon_subscription`] opens one WebSocket for a page and puts its
//! [`PhotonSubscription`] in Leptos context; any component below calls
//! [`use_photon_subscription`] and keys its resources off the same `trigger`. The key is a
//! signal: when it changes, the socket reconnects with the new `?key=`. Each time a socket
//! (re)opens after the first, `trigger` bumps once so resources refetch whatever happened
//! while it was down.
//!
//! These compile in every build. Without the `hydrate` feature (server render) no socket
//! opens: `trigger` stays at 0 and `status` reads [`WsConnectionStatus::Closed`].

use leptos::prelude::*;

/// Reactive WebSocket connection status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WsConnectionStatus {
    /// Handshake in progress.
    Connecting,
    /// Socket is open.
    Open,
    /// Close handshake in progress.
    Closing,
    /// Socket is closed (may reconnect).
    Closed,
}

/// Reactive handle to a Photon WebSocket topic subscription.
///
/// Multiple resources and effects can depend on the same `trigger` signal
/// so they all react to the same WS event without opening separate
/// connections.
///
/// # Example — two resources on one topic
///
/// ```rust,ignore
/// let sub = use_topic_subscription("/ws/notifications", Some("1234"));
///
/// let count = Resource::new(move || sub.trigger.get(), move |_| get_unread_count());
/// let list  = Resource::new(move || sub.trigger.get(), move |_| get_list());
///
/// // Connection observability:
/// // sub.status.get() → WsConnectionStatus::{Connecting, Open, Closing, Closed}
/// // sub.last_error.get() → Option<String>
///
/// // Force refresh from outside (e.g. after marking a notification read):
/// sub.refetch();
/// ```
#[derive(Clone, Copy)]
pub struct PhotonSubscription {
    /// Bumped on every incoming WS event. Depend on this to refetch.
    pub trigger: RwSignal<u64>,
    /// The latest event payload (useful for Replace-strategy consumers).
    pub latest_event: RwSignal<Option<serde_json::Value>>,
    /// Connection status from the underlying WebSocket.
    pub status: Signal<WsConnectionStatus>,
    /// Last connection/decode error, if any.
    pub last_error: ReadSignal<Option<String>>,
}

impl PhotonSubscription {
    /// Force a trigger bump from outside the WS callback — e.g. after a
    /// local mutation that should refresh all dependent resources.
    pub fn refetch(&self) {
        self.trigger.update(|n| *n += 1);
    }
}

/// Subscribe to `ws_path` with a key that can change at runtime.
///
/// `key` is sent as `?key=` (`None` subscribes to the whole topic, which `auth = "user"`
/// routes allow when the topic has a delivery gate). When `key` changes to a different value
/// the old socket closes and a new one opens; resources keyed off `trigger` refetch once the
/// new socket is open. The returned signals stay the same across reconnects.
///
/// Prefer [`provide_photon_subscription`] when more than one component needs the
/// subscription.
///
/// # Example
///
/// ```rust,ignore
/// let selected = RwSignal::new(Some("task-1".to_string()));
/// let sub = use_topic_subscription_keyed("/ws/task-changes", selected.into());
/// let task = Resource::new(
///     move || (selected.get(), sub.trigger.get()),
///     move |(id, _)| load_task(id),
/// );
/// ```
pub fn use_topic_subscription_keyed(
    ws_path: impl Into<String>,
    key: Signal<Option<String>>,
) -> PhotonSubscription {
    let trigger = RwSignal::new(0u64);
    let latest_event: RwSignal<Option<serde_json::Value>> = RwSignal::new(None);
    let status = RwSignal::new(WsConnectionStatus::Closed);
    let last_error = RwSignal::new(None::<String>);

    #[cfg(feature = "hydrate")]
    connect_keyed(
        ws_path.into(),
        key,
        trigger,
        latest_event,
        status,
        last_error,
    );
    #[cfg(not(feature = "hydrate"))]
    let _ = (ws_path.into(), key);

    PhotonSubscription {
        trigger,
        latest_event,
        status: status.into(),
        last_error: last_error.read_only(),
    }
}

/// Open one subscription for this page and share it through Leptos context.
///
/// Call it once, high in the page (the component that owns the page's key). Components
/// below get the same handle from [`use_photon_subscription`], so N resources share one
/// socket and one `trigger`. Calling it again lower in the tree shadows the outer one for
/// that subtree. Behaves like [`use_topic_subscription_keyed`] otherwise.
///
/// # Example
///
/// ```rust,ignore
/// #[component]
/// fn ProjectPage() -> impl IntoView {
///     let project_id = /* Memo<String> from the route */;
///     provide_photon_subscription(
///         "/ws/project-changes",
///         Signal::derive(move || Some(project_id.get())),
///     );
///     view! { <TaskList/> <Activity/> }
/// }
///
/// #[component]
/// fn TaskList() -> impl IntoView {
///     let sub = use_photon_subscription().expect("inside ProjectPage");
///     let tasks = Resource::new(move || sub.trigger.get(), |_| list_tasks());
///     // …
/// }
/// ```
pub fn provide_photon_subscription(
    ws_path: impl Into<String>,
    key: Signal<Option<String>>,
) -> PhotonSubscription {
    let sub = use_topic_subscription_keyed(ws_path, key);
    provide_context(sub);
    sub
}

/// The subscription provided by the nearest [`provide_photon_subscription`], if any.
#[must_use]
pub fn use_photon_subscription() -> Option<PhotonSubscription> {
    use_context::<PhotonSubscription>()
}

#[cfg(feature = "hydrate")]
fn connect_keyed(
    ws_path: String,
    key: Signal<Option<String>>,
    trigger: RwSignal<u64>,
    latest_event: RwSignal<Option<serde_json::Value>>,
    status: RwSignal<WsConnectionStatus>,
    last_error: RwSignal<Option<String>>,
) {
    // Reconnect only when the key's value changes, not on every notification.
    let key = Memo::new(move |_| key.get());
    // Shared across sockets: the first open is the initial load, every later open is a
    // reconnect (network drop or key change) and refetches once.
    let opened_before = StoredValue::new(false);

    // The effect's owner is cleaned up before each rerun, which runs `subscribe_ws`'s
    // `on_cleanup` and closes the previous socket.
    Effect::new(move |_| {
        let key = key.get();
        let handle = crate::client::subscribe_ws(&ws_path, key.as_deref(), move |payload| {
            latest_event.set(Some(payload));
            trigger.update(|n| *n += 1);
        });
        let inner_status = handle.status;
        let inner_error = handle.last_error;
        Effect::new(move |prev: Option<WsConnectionStatus>| {
            let now = inner_status.get();
            status.set(now);
            let just_opened = now == WsConnectionStatus::Open && prev != Some(now);
            if just_opened {
                if opened_before.get_value() {
                    trigger.update(|n| *n += 1);
                } else {
                    opened_before.set_value(true);
                }
            }
            now
        });
        Effect::new(move |_| last_error.set(inner_error.get()));
    });
}
