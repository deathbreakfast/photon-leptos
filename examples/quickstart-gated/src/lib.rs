#![allow(missing_docs)]
//! Gated quickstart: one `auth = "user"` topic, a delivery gate, two users.

pub mod app;
#[cfg(feature = "ssr")]
pub mod auth;
pub mod notes;
#[cfg(feature = "ssr")]
pub mod state;

pub use app::{shell, App};

#[cfg(feature = "hydrate")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn hydrate() {
    console_error_panic_hook::set_once();
    tracing_wasm::set_as_global_default();
    leptos::mount::hydrate_body(App);
}
