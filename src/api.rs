use axum::{
    Json, Router,
    extract::{
        DefaultBodyLimit, Path, Query, Request, State,
        rejection::{JsonRejection, PathRejection},
    },
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use rusqlite::ErrorCode;
use serde::Deserialize;
use serde_json::{json, value::RawValue};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

use crate::wallet::{Account, Amount, Movement, Receipt, Wallet, WalletError};

const IDEMPOTENCY_KEY: &str = "idempotency-key";

pub(crate) fn router(wallet: Wallet) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/history", get(history))
        .route("/accounts", post(create_account))
        .route("/accounts/{id}/balance", get(balance))
        .route("/accounts/{id}/deposit", post(deposit))
        .route("/transfers", post(transfer))
        .layer(DefaultBodyLimit::max(4_096))
        .layer(middleware::from_fn_with_state(
            wallet.clone(),
            record_request,
        ))
        .with_state(wallet)
}

async fn health() -> Json<serde_json::Value> {
    Json(json!({ "status": "ok" }))
}

#[derive(Deserialize)]
struct HistoryQuery {
    limit: Option<i64>,
}

async fn history(
    State(wallet): State<Wallet>,
    Query(query): Query<HistoryQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let requests = wallet
        .request_history(query.limit.unwrap_or(100).clamp(1, 100))
        .await?;
    Ok(Json(json!({ "requests": requests })))
}

async fn record_request(State(wallet): State<Wallet>, request: Request, next: Next) -> Response {
    let timestamp_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    let method = request.method().to_string();
    let path = request.uri().path().to_string();
    let mut response = next.run(request).await;

    if path != "/health"
        && let Err(error) = wallet
            .record_request(timestamp_ms, method, path, response.status().as_u16())
            .await
    {
        tracing::error!(?error, "API request history write failed");
    }

    let timestamp = timestamp_ms.to_string();
    if let Ok(value) = timestamp.parse::<HeaderValue>() {
        response
            .headers_mut()
            .insert("X-Request-Timestamp-Ms", value);
    }
    response
}

async fn create_account(
    State(wallet): State<Wallet>,
) -> Result<(StatusCode, Json<Account>), ApiError> {
    Ok((StatusCode::CREATED, Json(wallet.create_account().await?)))
}

async fn balance(
    State(wallet): State<Wallet>,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Json<Account>, ApiError> {
    let Path(id) = path?;
    Ok(Json(wallet.balance(id).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DepositRequest {
    amount: Box<RawValue>,
}

async fn deposit(
    State(wallet): State<Wallet>,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    payload: Result<Json<DepositRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Path(to) = path?;
    let Json(payload) = payload?;
    let movement = Movement::Deposit {
        to,
        amount: parse_amount(&payload.amount)?,
    };
    receipt_response(
        wallet
            .move_money(movement, idempotency_key(&headers)?)
            .await?,
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TransferRequest {
    from_account_id: Uuid,
    to_account_id: Uuid,
    amount: Box<RawValue>,
}

async fn transfer(
    State(wallet): State<Wallet>,
    headers: HeaderMap,
    payload: Result<Json<TransferRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(payload) = payload?;
    let movement = Movement::Transfer {
        from: payload.from_account_id,
        to: payload.to_account_id,
        amount: parse_amount(&payload.amount)?,
    };
    receipt_response(
        wallet
            .move_money(movement, idempotency_key(&headers)?)
            .await?,
    )
}

fn parse_amount(raw: &RawValue) -> Result<Amount, ApiError> {
    raw.get()
        .parse()
        .ok()
        .and_then(Amount::new)
        .ok_or(ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_amount"))
}

fn idempotency_key(headers: &HeaderMap) -> Result<Option<String>, ApiError> {
    let mut keys = headers.get_all(IDEMPOTENCY_KEY).iter();
    let Some(key) = keys.next() else {
        return Ok(None);
    };

    let key = key.to_str().ok().filter(|key| {
        (1..=128).contains(&key.len()) && key.bytes().all(|byte| byte.is_ascii_graphic())
    });
    match (key, keys.next()) {
        (Some(key), None) => Ok(Some(key.to_owned())),
        _ => Err(ApiError(StatusCode::BAD_REQUEST, "invalid_idempotency_key")),
    }
}

fn receipt_response(receipt: Receipt) -> Result<Response, ApiError> {
    let status = StatusCode::from_u16(receipt.status).map_err(|error| {
        tracing::error!(?error, "invalid stored response status");
        ApiError(StatusCode::INTERNAL_SERVER_ERROR, "internal_error")
    })?;
    Ok((
        status,
        [(header::CONTENT_TYPE, "application/json")],
        receipt.body,
    )
        .into_response())
}

struct ApiError(StatusCode, &'static str);

impl From<JsonRejection> for ApiError {
    fn from(rejection: JsonRejection) -> Self {
        Self(rejection.status(), "invalid_request")
    }
}

impl From<PathRejection> for ApiError {
    fn from(rejection: PathRejection) -> Self {
        Self(rejection.status(), "invalid_account_id")
    }
}

impl From<WalletError> for ApiError {
    fn from(error: WalletError) -> Self {
        match &error {
            WalletError::AccountNotFound => Self(StatusCode::NOT_FOUND, "account_not_found"),
            WalletError::InsufficientFunds => Self(StatusCode::CONFLICT, "insufficient_funds"),
            WalletError::BalanceOverflow => Self(StatusCode::CONFLICT, "balance_overflow"),
            WalletError::SelfTransfer => Self(StatusCode::UNPROCESSABLE_ENTITY, "self_transfer"),
            WalletError::IdempotencyConflict => Self(StatusCode::CONFLICT, "idempotency_conflict"),
            WalletError::Database(rusqlite::Error::SqliteFailure(failure, _))
                if matches!(
                    failure.code,
                    ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked
                ) =>
            {
                Self(StatusCode::SERVICE_UNAVAILABLE, "database_busy")
            }
            _ => {
                tracing::error!(?error, "wallet operation failed");
                Self(StatusCode::INTERNAL_SERVER_ERROR, "internal_error")
            }
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut response = (self.0, Json(json!({ "error": self.1 }))).into_response();
        if self.0 == StatusCode::SERVICE_UNAVAILABLE {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
        }
        response
    }
}
