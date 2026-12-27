//! Standalone read-only metadata server.
use metadata_providers::Catalog;
use std::{env, net::SocketAddr};
#[cfg(unix)]
use tokio::signal::unix::{SignalKind, signal as unix_signal};
use tokio::{net::TcpListener, signal};

mod http;
#[cfg(test)]
mod tests;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt::init();
    let address: SocketAddr = env::var("MYMEDIA_BIND")
        .unwrap_or_else(|_| "127.0.0.1:8789".into())
        .parse()?;
    let token = env::var("MYMEDIA_METADATA_TOKEN").unwrap_or_default();
    let catalog = Catalog::new(
        &env::var("MYMEDIA_TMDB_API_KEY").unwrap_or_default(),
        &env::var("MYMEDIA_BANGUMI_TOKEN").unwrap_or_default(),
    )?;
    let app = http::router(catalog, token)?;
    let listener = TcpListener::bind(address).await?;
    eprintln!("元数据服务正在监听 {}", listener.local_addr()?);
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown())
        .await?;
    Ok(())
}

async fn shutdown() {
    #[cfg(unix)]
    if let Ok(mut terminate) = unix_signal(SignalKind::terminate()) {
        tokio::select! {
            _=terminate.recv()=>{},
            _=signal::ctrl_c()=>{},
        }
        return;
    }
    let _ = signal::ctrl_c().await;
}
