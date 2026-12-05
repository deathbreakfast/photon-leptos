# ADR-001: Per-subscriber gates for authenticated live updates

**Date:** 2026-12-05
**Status:** Accepted

## Context

Until now an `auth = "user"` route meant "the subscribe key is the signed-in user's id". `key_resolve.rs` forced the Photon `key_filter` to `PhotonUserExtractor::user_key()`, and a different `?key=` got 403. A socket could only ever see events keyed to its own user id.

That works for a per-person inbox such as notifications. It does not work for a shared record. When someone edits a task that five people are looking at, the event is keyed by the task, not by any viewer, so none of the five sockets receives it. The only other mode, `auth = "none"`, sends every event to everyone with no permission check at all. There was no way to say "deliver this to the people allowed to see it".

Two smaller gaps made it worse:

- `#[photon::topic]`'s `publish_on` stamped every envelope with `{"System":{"operation":"photon_publish"}}`, so nothing downstream knew who made a change.
- Browser frames were the raw `Event` JSON, including `actor_json`.

The principle we hold to: both ends keep the user's actor. A publish carries the publisher's actor; a subscription runs as the subscriber, and what it receives is decided by the subscriber's permissions. Nothing switches to a system actor to get an event through.

## Decision

### Publisher actor (photon)

`#[photon::topic]` generates `publish_on_as(&photon, &actor)` and `publish_as(&actor)`. `actor` is any `serde::Serialize` value (photon does not depend on an actor crate), written into the envelope's `actor_json`. `publish_on` / `publish` keep the System actor for work that really is unattributed.

### `auth = "user"` means "signed-in socket with the user's actor"

`PhotonUserExtractor` gains `fn actor(&self) -> Option<WsActor>` with a default of `None`. `WsActor` wraps `Arc<dyn Any + Send + Sync>`, so photon-axum stays free of host types; gates downcast it back.

Key policy per route ([`WsKeyMode`](../../photon-axum/src/axum_ws/descriptor.rs)):

| Route | Key | Needs |
|-------|-----|-------|
| `auth = "user", key = "self"` (`WsKeyMode::SelfUser`) | forced to `user_key()`; other `?key=` → 403; no user → 401 | `user_key()`; `actor()` only if the topic has gates |
| `auth = "user"` (`WsKeyMode::Client`) | none (whole topic) or the client's runtime `?key=` | `actor()` (else 401) and a delivery gate on the topic |
| `auth = "none"` | unchanged | nothing |

### Gates, registered per topic through inventory

| Gate | Signature (after the macro's downcast) | Runs | `false` |
|------|-----------------------------------------|------|---------|
| `#[photon_leptos::subscribe_gate(topic = "…")]` | `async fn(&Actor, Option<&str>) -> bool` | once at upgrade, with the resolved key | 403 |
| `#[photon_leptos::delivery_gate(topic = "…")]` | `async fn(&Actor, &Event) -> bool` | before each frame, per socket, as that subscriber | frame dropped for that socket |

The macros submit `SubscribeGateDescriptor` / `DeliveryGateDescriptor` (fn pointers taking `&WsActor`) under `feature = "ssr"`, the same way `#[synced]` submits `WsRouteDescriptor`. Each gate call has a 5 second budget (`GATE_TIMEOUT`); a timeout, or an actor of a type the gate doesn't expect, counts as `false`.

### Fail closed at boot

`try_ws_router` / `try_apply_ws_routes` return `WsRouteError` and `ws_router` / `apply_ws_routes` panic with the same message when:

- an `auth = "user"` route without `key = "self"` has no delivery gate for its topic;
- an `auth = "none"` route shares a topic with a gate (it would bypass it);
- a topic has two gates of the same kind (quark's registry is last-write-wins and would drop one silently).

The `handler` that `#[synced]` generates for manual registration calls the same `user_ws_upgrade`, and answers 500 instead of opening an ungated socket.

### Fan-out

Browser frames are built without `actor_json` in both fanout modes. In `BroadcastHub` mode the hub still subscribes and serializes once per `(topic, key)`. It sends each member a `HubFrame` (shared JSON plus the `Arc<Event>`), and each socket task runs its own delivery gate before sending. A slow gate only backs up that socket's bounded queue, which the hub already disconnects when full. `PerSubscribe` runs the same check inline.

### Client

`use_topic_subscription_keyed(path, Signal<Option<String>>)` reconnects when the key changes. `provide_photon_subscription(path, key)` / `use_photon_subscription()` share one socket per page through Leptos context. After the first open, every reopen bumps `trigger` once, so resources refetch whatever was missed while the socket was down. Both compile in all builds and stay inert without `hydrate`.

## Use cases

| Need | Route | Gates |
|------|-------|-------|
| Per-user push notifications | `auth = "user", key = "self"` | none |
| Object or collection updates with privacy (task edited, viewers who can read it refetch) | `auth = "user"`, topic-wide or `?key=<object id>` | delivery gate: "can this actor read the record in `event.topic_key`?" |
| Room or subject feed (chat room, thread) | `auth = "user"`, `?key=<room>` | subscribe gate: "is this actor a member of the room?"; delivery gate (can be allow-all if membership is the whole rule) |
| Admin feed | `auth = "user"` | subscribe gate: "does this actor hold the permission?"; delivery gate for per-event checks, or allow-all |

## Migration

Existing `auth = "user"` routes keep their behaviour by adding `key = "self"`:

```rust
#[synced(topic = "inbox.updated", ws = "/ws/inbox", auth = "user", key = "self")]
```

Without it the route now refuses to mount (unless its topic has a delivery gate), so a missed migration fails at boot with a message that names the route and the fix, instead of widening what the socket receives. `PhotonUserExtractor` implementations keep compiling; add `actor()` before using topic-wide routes or gates. Hosts that read `actor_json` from browser frames must stop; it is no longer sent.

## Consequences

**Positive**

- Shared-record live updates reach every viewer who may see them, checked as each viewer.
- Publishers can record who made a change, and gates can use it.
- Misconfiguration is a boot error, not a leak.
- `key = "self"` routes behave exactly as before, so the migration is one attribute.

**Negative / constraints**

- A delivery gate runs once per event per socket. With N viewers of a busy topic that is N permission checks per event. We did not add a cache: a per-socket cache keyed by the event's `(topic, key)` and cleared on every new event for that key never hits, and sharing decisions across sockets by user id assumes two sessions of one user have identical permissions. Hosts with expensive checks should keep gates cheap or cache inside the gate with their own invalidation.
- One gate of each kind per topic. Several products that need different rules on one topic must combine them in one function, or use separate topics.
- The default `actor()` returning `None` means a host that forgets to implement it gets 401s on topic-wide routes rather than a compile error.
- `WsActor` is `dyn Any`: a host that stores one type and writes gates for another finds out at runtime (the gate denies and logs `actor_type_mismatch`), not at compile time.
- The hub's per-member queue now holds `HubFrame` instead of `Arc<str>`. `HubFrame` derefs to `str`, but code that named `Receiver<Arc<str>>` must change.
- `ws_router` can now panic at boot.

## References

| Topic | Path |
|-------|------|
| `publish_on_as` / `publish_as` | photon: `photon-macros/src/topic.rs` |
| `WsActor`, `PhotonUserExtractor::actor` | `photon-axum/src/axum_ws/auth.rs` |
| `WsKeyMode`, route descriptor | `photon-axum/src/axum_ws/descriptor.rs` |
| Key policy table | `photon-axum/src/axum_ws/key_resolve.rs` |
| Gate types, registry, timeout | `photon-axum/src/axum_ws/gates.rs` |
| Upgrade steps, `WsRouteError`, `user_ws_upgrade` | `photon-axum/src/axum_ws/routes.rs` |
| Frames without `actor_json`, gated handler | `photon-axum/src/axum_ws/ws.rs` |
| `HubFrame` | `photon-axum/src/axum_ws/hub.rs` |
| Gate macros | `photon-leptos-macros/src/gates.rs` |
| `key = "self"` | `photon-leptos-macros/src/synced.rs` |
| Keyed / shared client subscription | `photon-leptos/src/subscription.rs` |
| Two-socket test, both fanout modes | `photon-leptos/tests/gated_delivery.rs` |
| Fail-closed mount test | `photon-leptos/tests/gated_fail_closed.rs` |
| Runnable example | `examples/quickstart-gated` |
