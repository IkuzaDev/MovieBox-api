//! MovieBox BFF replica — recovers the signed mobile API from the shipped APK and
//! re-serves it as an unauthenticated local REST surface.
//!
//! Build: `cargo build --release`
//! Run:   `./target/release/moviebox-api` (PORT / MOVIEBOX_BASE env honoured)

mod client;
mod error;
mod player;
mod proxy;
mod routes;
mod sign;

use std::sync::Arc;

use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt, EnvFilter};

use client::ApiClient;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::registry()
        .with(EnvFilter::try_from_env("RUST_LOG").unwrap_or_else(|_| EnvFilter::new("info,tower_http=warn")))
        .with(tracing_subscriber::fmt::layer().compact())
        .init();

    let base = std::env::var("MOVIEBOX_BASE").ok();
    let port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(9119);

    let client = ApiClient::new(base);
    tracing::info!(
        upstream = client.base(),
        device = %client.identity().device_id,
        "bootstrap: guest token"
    );

    match client.visitor_login().await {
        Ok(t) => tracing::info!(token_prefix = &t[..24.min(t.len())], "guest token acquired"),
        Err(e) => tracing::warn!(error = %e, "guest login failed; will retry on first request"),
    }

    let app = routes::router(Arc::clone(&client));

    let addr = std::net::SocketAddr::from(([0, 0, 0, 0], port));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!(%addr, "listening");
    axum::serve(listener, app).await?;
    Ok(())
}
