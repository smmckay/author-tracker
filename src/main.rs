use std::time::Duration;

use author_tracker::app::{Config, router};
use author_tracker::hardcover::{DEFAULT_API_URL, DEFAULT_NOT_FOR_ME_LIST};
use author_tracker::ratelimit::DEFAULT_CAPACITY;
use tower_http::compression::CompressionLayer;
use tower_http::trace::TraceLayer;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "author_tracker=info,tower_http=info".into()),
        )
        .init();

    let token = std::env::var("HARDCOVER_TOKEN").unwrap_or_else(|_| {
        eprintln!("Set HARDCOVER_TOKEN to a Hardcover API token (hardcover.app/account/api).");
        std::process::exit(2);
    });
    let bind = std::env::var("BIND_ADDR").unwrap_or_else(|_| "127.0.0.1:3000".into());
    let api_url = std::env::var("HARDCOVER_API_URL").unwrap_or_else(|_| DEFAULT_API_URL.into());
    let ttl_secs: u64 = std::env::var("CATALOG_TTL_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(6 * 60 * 60);
    let not_for_me_list = std::env::var("NOT_FOR_ME_LIST")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_NOT_FOR_ME_LIST.into());
    let rate_burst: u32 = std::env::var("HARDCOVER_BURST")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .filter(|b| *b > 0)
        .unwrap_or(DEFAULT_CAPACITY as u32);

    let app = router(Config {
        api_url,
        token,
        catalog_ttl: Duration::from_secs(ttl_secs),
        not_for_me_list,
        rate_burst,
    })
    .layer(CompressionLayer::new())
    .layer(TraceLayer::new_for_http());

    let listener = tokio::net::TcpListener::bind(&bind)
        .await
        .unwrap_or_else(|e| {
            eprintln!("Could not listen on {bind}: {e}");
            std::process::exit(1);
        });
    tracing::info!("listening on http://{bind}");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .expect("server error");
}
