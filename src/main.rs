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
    let token = env::var("MYMEDIA_METADATA_TOKEN").unwrap_or_default();
    let catalog = Catalog::new(
        &env::var("MYMEDIA_TMDB_API_KEY").unwrap_or_default(),
        &env::var("MYMEDIA_BANGUMI_TOKEN").unwrap_or_default(),
    );
    run(
        env::var("MYMEDIA_BIND").ok(),
        token,
        catalog,
        #[cfg(unix)]
        unix_signal(SignalKind::terminate()),
    )
    .await
}

async fn run(
    bind: Option<String>,
    token: String,
    catalog: reqwest::Result<Catalog>,
    #[cfg(unix)] termination: std::io::Result<tokio::signal::unix::Signal>,
) -> Result<(), Box<dyn std::error::Error>> {
    let address = bind_address(bind)?;
    let app = http::router(catalog?, token)?;
    #[cfg(unix)]
    let mut terminate = termination?;
    let (listener, bound) = TcpListener::bind(address)
        .await
        .and_then(|listener| listener.local_addr().map(|bound| (listener, bound)))?;
    eprintln!("元数据服务正在监听 {bound}");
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
        .await
        .map_err(Into::into)
}
