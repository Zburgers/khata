use std::{env, error::Error, net::SocketAddr, path::PathBuf};

use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    tracing_subscriber::fmt::init();

    let database = env::var_os("WALLET_DB")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("data/wallet.sqlite3"));
    let address: SocketAddr = env::var("WALLET_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:3000".to_owned())
        .parse()?;

    #[cfg(unix)]
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let shutdown = async move {
        let interrupt = tokio::signal::ctrl_c();
        #[cfg(unix)]
        let result = tokio::select! {
            result = interrupt => result,
            _ = terminate.recv() => Ok(()),
        };
        #[cfg(not(unix))]
        let result = interrupt.await;

        if let Err(error) = result {
            tracing::error!(?error, "shutdown signal listener failed");
        }
    };

    let service = tokio::task::spawn_blocking(move || khata::app(database)).await??;
    let listener = TcpListener::bind(address).await?;
    tracing::info!(address = %listener.local_addr()?, "wallet API listening");
    axum::serve(listener, service)
        .with_graceful_shutdown(shutdown)
        .await?;
    Ok(())
}
