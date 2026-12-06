#![allow(missing_docs)]
//! Boot Axum + Leptos with mem Photon, the gated WS route and its delivery gate.

use std::sync::Arc;

use axum::Router;
use leptos::config::get_configuration;
use leptos::prelude::*;
use leptos_axum::{file_and_error_handler, generate_route_list, LeptosRoutes};
use photon::{configure, Photon};
use quickstart_gated::auth::DemoUserAuth;
use quickstart_gated::state::{AppState, NoteStore};
use quickstart_gated::{shell, App};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let conf = get_configuration(None).map_err(|e| anyhow::anyhow!("{e}"))?;
    let leptos_options = conf.leptos_options;
    let addr = leptos_options.site_addr;
    anyhow::ensure!(
        addr.ip().is_loopback(),
        "quickstart-gated refuses non-loopback bind {addr}; use 127.0.0.1"
    );
    let routes = generate_route_list(App);

    let photon = Photon::builder().auto_registry().build()?;
    configure(photon.clone());
    let app_state = AppState {
        leptos_options: leptos_options.clone(),
        notes: Arc::new(NoteStore::default()),
        photon: Arc::new(photon),
    };
    let ctx_state = app_state.clone();
    let shell_options = app_state.leptos_options.clone();

    let app = Router::new()
        .leptos_routes_with_context(
            &app_state,
            routes,
            move || provide_context(ctx_state.clone()),
            move || shell(shell_options.clone()),
        )
        .fallback(file_and_error_handler::<AppState, _>(shell));

    // Fails if /ws/notes had no delivery gate for its topic.
    let app = photon_axum::try_ws_router::<AppState, DemoUserAuth>(app)?.with_state(app_state);

    tracing::info!(%addr, "quickstart-gated listening — open /?user=alice and /?user=bob");
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}
