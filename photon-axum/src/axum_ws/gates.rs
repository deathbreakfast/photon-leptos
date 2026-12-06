//! Per-subscriber permission gates for `auth = "user"` routes.
//!
//! A gate is a host function that answers "may this subscriber see this?" as the subscriber's
//! own actor ([`WsActor`]). Gates are registered per Photon topic through inventory, the same
//! way `#[synced]` registers routes, and every `auth = "user"` route on that topic runs them.
//!
//! | Gate | Runs | `false` means |
//! |------|------|---------------|
//! | subscribe gate | once, when the socket upgrades, with the resolved key | 403, no socket |
//! | delivery gate | before each event frame is sent to that socket | that frame is dropped for that socket only |
//!
//! Write them with `#[photon_leptos::subscribe_gate(topic = "...")]` and
//! `#[photon_leptos::delivery_gate(topic = "...")]`, which build the descriptors below.
//!
//! # Fail closed
//!
//! - An `auth = "user"` route without `key = "self"` needs a delivery gate on its topic, or
//!   [`try_apply_ws_routes`](super::try_apply_ws_routes) refuses to mount it.
//! - An `auth = "none"` route can't share a topic with a gate (it would bypass the gate).
//! - Two gates of the same kind on one topic are an error; quark's last-write-wins would
//!   silently drop one.
//! - A gate that panics closes that socket; a gate that takes longer than [`GATE_TIMEOUT`],
//!   or receives an actor of the wrong type, counts as `false`.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::OnceLock;
use std::time::Duration;

use photon_backend::instrumentation::log_ops;
use photon_backend::Event;

use super::auth::WsActor;
use super::routes::WsRouteError;

/// Longest a single gate call may take before it counts as a denial.
pub const GATE_TIMEOUT: Duration = Duration::from_secs(5);

/// Boxed future returned by gate functions.
pub type GateFuture<'a> = Pin<Box<dyn Future<Output = bool> + Send + 'a>>;

/// Subscribe gate: `(subscriber actor, resolved key)`. `None` key means the whole topic.
pub type SubscribeGateFn = for<'a> fn(&'a WsActor, Option<&'a str>) -> GateFuture<'a>;

/// Delivery gate: `(subscriber actor, event)`. The event still carries the publisher's
/// `actor_json`; browsers never see it.
pub type DeliveryGateFn = for<'a> fn(&'a WsActor, &'a Event) -> GateFuture<'a>;

/// Inventory entry for a subscribe gate (built by `#[photon_leptos::subscribe_gate]`).
#[derive(Clone, Copy)]
pub struct SubscribeGateDescriptor {
    /// Photon topic the gate guards.
    pub topic: &'static str,
    /// Gate function.
    pub gate: SubscribeGateFn,
}

impl SubscribeGateDescriptor {
    /// Construct a descriptor for inventory submission.
    pub const fn new(topic: &'static str, gate: SubscribeGateFn) -> Self {
        Self { topic, gate }
    }
}

impl std::fmt::Debug for SubscribeGateDescriptor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubscribeGateDescriptor")
            .field("topic", &self.topic)
            .finish_non_exhaustive()
    }
}

/// Inventory entry for a delivery gate (built by `#[photon_leptos::delivery_gate]`).
#[derive(Clone, Copy)]
pub struct DeliveryGateDescriptor {
    /// Photon topic the gate guards.
    pub topic: &'static str,
    /// Gate function.
    pub gate: DeliveryGateFn,
}

impl DeliveryGateDescriptor {
    /// Construct a descriptor for inventory submission.
    pub const fn new(topic: &'static str, gate: DeliveryGateFn) -> Self {
        Self { topic, gate }
    }
}

impl std::fmt::Debug for DeliveryGateDescriptor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeliveryGateDescriptor")
            .field("topic", &self.topic)
            .finish_non_exhaustive()
    }
}

quark::inventory::collect!(SubscribeGateDescriptor);
quark::inventory::collect!(DeliveryGateDescriptor);

/// The gates registered for one topic.
#[derive(Clone, Copy, Default)]
pub struct TopicGates {
    /// Subscribe gate, if registered.
    pub subscribe: Option<SubscribeGateFn>,
    /// Delivery gate, if registered.
    pub delivery: Option<DeliveryGateFn>,
}

impl TopicGates {
    /// Whether any gate is registered.
    #[must_use]
    pub const fn any(&self) -> bool {
        self.subscribe.is_some() || self.delivery.is_some()
    }
}

impl std::fmt::Debug for TopicGates {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TopicGates")
            .field("subscribe", &self.subscribe.is_some())
            .field("delivery", &self.delivery.is_some())
            .finish()
    }
}

/// Gates by topic, checked for duplicates.
#[derive(Default)]
pub struct GateRegistry {
    subscribe: HashMap<&'static str, SubscribeGateFn>,
    delivery: HashMap<&'static str, DeliveryGateFn>,
}

impl std::fmt::Debug for GateRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GateRegistry")
            .field(
                "subscribe_topics",
                &self.subscribe.keys().collect::<Vec<_>>(),
            )
            .field("delivery_topics", &self.delivery.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl GateRegistry {
    /// Build from explicit descriptors.
    ///
    /// # Errors
    ///
    /// [`WsRouteError::DuplicateGate`] when one topic has two gates of the same kind.
    pub fn from_descriptors<'a>(
        subscribe: impl IntoIterator<Item = &'a SubscribeGateDescriptor>,
        delivery: impl IntoIterator<Item = &'a DeliveryGateDescriptor>,
    ) -> Result<Self, WsRouteError> {
        let mut registry = Self::default();
        for desc in subscribe {
            if registry.subscribe.insert(desc.topic, desc.gate).is_some() {
                return Err(WsRouteError::DuplicateGate {
                    kind: "subscribe",
                    topic: desc.topic,
                });
            }
        }
        for desc in delivery {
            if registry.delivery.insert(desc.topic, desc.gate).is_some() {
                return Err(WsRouteError::DuplicateGate {
                    kind: "delivery",
                    topic: desc.topic,
                });
            }
        }
        Ok(registry)
    }

    /// Collect every gate submitted through inventory in this binary.
    ///
    /// # Errors
    ///
    /// Same as [`Self::from_descriptors`].
    pub fn discover() -> Result<Self, WsRouteError> {
        Self::from_descriptors(
            quark::inventory::iter::<SubscribeGateDescriptor>,
            quark::inventory::iter::<DeliveryGateDescriptor>,
        )
    }

    /// The process-wide registry, discovered once on first use.
    ///
    /// # Errors
    ///
    /// The discovery error, every time, when inventory holds duplicate gates.
    pub fn global() -> Result<&'static Self, WsRouteError> {
        static GLOBAL: OnceLock<Result<GateRegistry, WsRouteError>> = OnceLock::new();
        GLOBAL
            .get_or_init(Self::discover)
            .as_ref()
            .map_err(Clone::clone)
    }

    /// The gates registered for `topic`.
    #[must_use]
    pub fn topic(&self, topic: &str) -> TopicGates {
        TopicGates {
            subscribe: self.subscribe.get(topic).copied(),
            delivery: self.delivery.get(topic).copied(),
        }
    }
}

/// Run a subscribe gate with [`GATE_TIMEOUT`]; a timeout is a denial.
pub async fn check_subscribe(
    gate: SubscribeGateFn,
    topic: &str,
    actor: &WsActor,
    key: Option<&str>,
) -> bool {
    run_with_timeout(gate(actor, key), topic, "subscribe").await
}

/// A delivery gate bound to one subscriber's actor.
///
/// Built per socket at upgrade; [`synced_ws_handler_gated`](super::synced_ws_handler_gated)
/// calls [`DeliveryCheck::allows`] before sending each frame.
#[derive(Clone)]
pub struct DeliveryCheck {
    actor: WsActor,
    gate: DeliveryGateFn,
}

impl DeliveryCheck {
    /// Bind `gate` to the subscriber's `actor`.
    #[must_use]
    pub fn new(actor: WsActor, gate: DeliveryGateFn) -> Self {
        Self { actor, gate }
    }

    /// Whether this subscriber may receive `event`. Timeouts count as `false`.
    pub async fn allows(&self, event: &Event) -> bool {
        run_with_timeout(
            (self.gate)(&self.actor, event),
            &event.topic_name,
            "delivery",
        )
        .await
    }
}

impl std::fmt::Debug for DeliveryCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeliveryCheck").finish_non_exhaustive()
    }
}

async fn run_with_timeout(fut: GateFuture<'_>, topic: &str, kind: &str) -> bool {
    if let Ok(allowed) = tokio::time::timeout(GATE_TIMEOUT, fut).await {
        allowed
    } else {
        log_ops(
            "axum_ws_gate",
            "timeout",
            &format!("{kind} gate timed out; treating as deny"),
            topic,
            "",
            "",
        );
        false
    }
}

/// Called by macro-generated gate wrappers when the host's actor isn't the type the gate
/// expects. The gate then denies.
#[doc(hidden)]
pub fn gate_actor_type_mismatch(topic: &str, kind: &str, expected: &str) {
    log_ops(
        "axum_ws_gate",
        "actor_type_mismatch",
        &format!(
            "{kind} gate expected actor type {expected}; PhotonUserExtractor::actor returned \
             another type; treating as deny"
        ),
        topic,
        "",
        "",
    );
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn allow_sub<'a>(_: &'a WsActor, _: Option<&'a str>) -> GateFuture<'a> {
        Box::pin(async { true })
    }

    fn deny_delivery<'a>(_: &'a WsActor, _: &'a Event) -> GateFuture<'a> {
        Box::pin(async { false })
    }

    fn slow_sub<'a>(_: &'a WsActor, _: Option<&'a str>) -> GateFuture<'a> {
        Box::pin(async {
            tokio::time::sleep(GATE_TIMEOUT * 2).await;
            true
        })
    }

    #[test]
    fn lookup_by_topic() {
        let subs = [SubscribeGateDescriptor::new("a", allow_sub)];
        let dels = [DeliveryGateDescriptor::new("b", deny_delivery)];
        let reg = GateRegistry::from_descriptors(&subs, &dels).unwrap();
        let a = reg.topic("a");
        assert!(a.subscribe.is_some() && a.delivery.is_none());
        let b = reg.topic("b");
        assert!(b.subscribe.is_none() && b.delivery.is_some());
        assert!(!reg.topic("c").any());
    }

    #[test]
    fn duplicate_gate_on_a_topic_is_an_error() {
        let dels = [
            DeliveryGateDescriptor::new("t", deny_delivery),
            DeliveryGateDescriptor::new("t", deny_delivery),
        ];
        let err = GateRegistry::from_descriptors(&[], &dels).unwrap_err();
        assert_eq!(
            err,
            WsRouteError::DuplicateGate {
                kind: "delivery",
                topic: "t"
            }
        );
    }

    #[tokio::test(start_paused = true)]
    async fn slow_gate_times_out_as_deny() {
        let actor = WsActor::new(());
        assert!(!check_subscribe(slow_sub, "t", &actor, None).await);
        assert!(check_subscribe(allow_sub, "t", &actor, None).await);
    }
}
