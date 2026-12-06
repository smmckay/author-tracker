use std::time::Duration;

use author_tracker::app::{Config, router};
use author_tracker::hardcover::{DEFAULT_API_URL, DEFAULT_NOT_FOR_ME_LIST};
use author_tracker::ratelimit::DEFAULT_CAPACITY;
use tailscale::{AuthState, Config as TsConfig, Device};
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
    let port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(80);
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

    let dev = join_tailnet().await;
    let ip = tailnet_ip(&dev).await;
    let listener = dev.tcp_listen((ip, port).into()).await.unwrap_or_else(|e| {
        eprintln!("Could not listen on {ip}:{port} in the tailnet: {e}");
        std::process::exit(1);
    });
    match dev.self_node().await {
        Ok(node) => tracing::info!(hostname = %node.hostname, "listening on http://{ip}:{port}"),
        Err(_) => tracing::info!("listening on http://{ip}:{port}"),
    }

    let served = axum::serve(tailscale::axum::Listener::from(listener), app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await;
    dev.shutdown(Some(Duration::from_secs(5))).await;
    served.expect("server error");
}

/// The node's tailnet IPv4 address, which can arrive just after authorization.
async fn tailnet_ip(dev: &Device) -> std::net::Ipv4Addr {
    let mut tries = 0;
    loop {
        match dev.ipv4_addr().await {
            Ok(ip) => return ip,
            Err(e) if tries >= 20 => {
                eprintln!("No tailnet address: {e}");
                std::process::exit(1);
            }
            Err(_) => tries += 1,
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// Brings this app up as its own node on the tailnet. It is reachable only from the tailnet: it
/// opens no port on the host's own network interfaces.
async fn join_tailnet() -> Device {
    let state_file =
        std::env::var("TS_STATE_FILE").unwrap_or_else(|_| "tailscale-state.json".into());
    let mut config = TsConfig::default_with_key_file(&state_file)
        .await
        .unwrap_or_else(|e| {
            eprintln!("Could not load or create the Tailscale state file {state_file}: {e}");
            std::process::exit(1);
        });
    config.client_name = Some("author-tracker".into());
    config.requested_hostname = Some(
        std::env::var("TS_HOSTNAME")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "author-tracker".into()),
    );
    if let Ok(url) = std::env::var("TS_CONTROL_URL") {
        config.control_server_url = url.parse().unwrap_or_else(|e| {
            eprintln!("TS_CONTROL_URL is not a URL: {e}");
            std::process::exit(2);
        });
    }
    let auth_key = std::env::var("TS_AUTH_KEY")
        .ok()
        .filter(|v| !v.trim().is_empty());

    let dev = Device::new(&config, auth_key).await.unwrap_or_else(|e| {
        eprintln!("Could not start Tailscale: {e}");
        std::process::exit(1);
    });

    // Without an auth key, a new node waits here until someone approves it in the browser.
    let mut shown = None;
    loop {
        match dev.is_authorized().await {
            Ok(AuthState::Authorized) => break,
            Ok(AuthState::NotAuthorized(url)) => {
                if shown.as_ref() != Some(&url) {
                    tracing::warn!("to add this app to your tailnet, visit {url}");
                    shown = Some(url);
                }
            }
            Err(e) => {
                eprintln!("Tailscale refused this node: {e}");
                std::process::exit(1);
            }
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(3)) => {}
            _ = tokio::signal::ctrl_c() => std::process::exit(130),
        }
    }
    dev
}
