mod api;
mod demo;
mod wallet;

use std::path::Path;

use axum::Router;
use wallet::Wallet;

pub use wallet::WalletError;

pub fn app(path: impl AsRef<Path>) -> Result<Router, WalletError> {
    Ok(api::router(Wallet::open(path.as_ref())?).merge(demo::router()))
}
