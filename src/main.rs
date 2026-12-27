//! Standalone read-only metadata server.
use metadata_providers::Catalog;
use std::{env, net::SocketAddr};
#[cfg(unix)]
use tokio::signal::unix::{SignalKind, signal as unix_signal};
use tokio::{net::TcpListener, signal};

mod http;
#[cfg(test)]
mod tests;

fn bind_address(value: Option<String>) -> Result<SocketAddr, std::net::AddrParseError> {
    value.as_deref().unwrap_or("127.0.0.1:8789").parse()
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt::init();
    let address = bind_address(env::var("MYMEDIA_BIND").ok())?;
    let token = env::var("MYMEDIA_METADATA_TOKEN").unwrap_or_default();
    let catalog = Catalog::new(
        &env::var("MYMEDIA_TMDB_API_KEY").unwrap_or_default(),
        &env::var("MYMEDIA_BANGUMI_TOKEN").unwrap_or_default(),
    )?;
    let app = http::router(catalog, token)?;
    let listener = TcpListener::bind(address).await?;
    eprintln!("元数据服务正在监听 {}", listener.local_addr()?);
    #[cfg(unix)]
    let mut terminate = unix_signal(SignalKind::terminate())?;
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            #[cfg(unix)]
            tokio::select! {
                _=terminate.recv()=>{},
                _=signal::ctrl_c()=>{},
            }
            #[cfg(not(unix))]
            let _ = signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
