# quickstart-gated

**Teaches:** an `auth = "user"` route that covers a whole topic, with a delivery gate deciding per subscriber which events reach which socket. Two users subscribe to the same topic; only the one the gate allows gets each frame.

**Topology:** Embedded (one Axum + Leptos process, mem Photon).

## Prerequisites

```bash
export PHOTON_TRANSPORT_KEY=cGhvdG9uLWRldi10cmFuc3BvcnQta2V5LTMyYnl0ZXM=
# cargo install cargo-leptos   # once
```

## Run

```bash
cargo leptos watch --split --project quickstart-gated
```

Open <http://127.0.0.1:3024/?user=alice> and <http://127.0.0.1:3024/?user=bob> in two tabs. Click **Share a note with bob** in either tab: bob's tab refetches and its live-update count goes up; alice's tab gets no frame.

**Open first:** [`src/notes.rs`](src/notes.rs) (topic, `#[synced]`, `#[delivery_gate]`) → [`src/auth.rs`](src/auth.rs) (`PhotonUserExtractor::actor`) → [`src/main.rs`](src/main.rs) (`try_ws_router`).

**Try:** delete the `#[delivery_gate]` function and restart. `try_ws_router` refuses to mount `/ws/notes`, because an `auth = "user"` route without `key = "self"` must have a delivery gate.

**Next step:** the [ADR](../../docs/adr/001-gated-live-updates.md) lists the other gate patterns (subscribe gates for rooms and admin feeds, `key = "self"` inboxes).
