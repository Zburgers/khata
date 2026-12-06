use std::path::{Path, PathBuf};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use rusqlite::Connection;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::Barrier;
use tower::ServiceExt;
use uuid::Uuid;

struct Wallet {
    app: Router,
    path: PathBuf,
    _dir: TempDir,
}

impl Wallet {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wallet.sqlite3");
        Self {
            app: khata::app(&path).unwrap(),
            path,
            _dir: dir,
        }
    }
}

async fn send(
    app: &Router,
    method: &str,
    path: &str,
    body: Value,
    key: Option<&str>,
) -> (StatusCode, Value) {
    let mut request = Request::builder().method(method).uri(path);
    if let Some(key) = key {
        request = request.header("Idempotency-Key", key);
    }
    let body = if body.is_null() {
        Body::empty()
    } else {
        request = request.header(header::CONTENT_TYPE, "application/json");
        Body::from(body.to_string())
    };
    let response = app
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 16_384).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

async fn account(app: &Router) -> Uuid {
    let (status, body) = send(app, "POST", "/accounts", Value::Null, None).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["balance"], 0);
    Uuid::parse_str(body["account_id"].as_str().unwrap()).unwrap()
}

async fn balance(app: &Router, account: Uuid) -> i64 {
    let (status, body) = send(
        app,
        "GET",
        &format!("/accounts/{account}/balance"),
        Value::Null,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["account_id"], account.to_string());
    body["balance"].as_i64().unwrap()
}

async fn deposit(app: &Router, account: Uuid, amount: i64) {
    let (status, body) = post_deposit(app, account, json!(amount), None).await;
    assert_eq!(status, StatusCode::CREATED);
    Uuid::parse_str(body["transaction_id"].as_str().unwrap()).unwrap();
}

async fn post_deposit(
    app: &Router,
    account: Uuid,
    amount: Value,
    key: Option<&str>,
) -> (StatusCode, Value) {
    send(
        app,
        "POST",
        &format!("/accounts/{account}/deposit"),
        json!({"amount": amount}),
        key,
    )
    .await
}

async fn transfer(
    app: &Router,
    from: Uuid,
    to: Uuid,
    amount: i64,
    key: Option<&str>,
) -> (StatusCode, Value) {
    send(
        app,
        "POST",
        "/transfers",
        json!({"from_account_id": from, "to_account_id": to, "amount": amount}),
        key,
    )
    .await
}

fn history_count(path: &Path) -> i64 {
    Connection::open(path)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM transactions", [], |row| row.get(0))
        .unwrap()
}

#[tokio::test]
async fn transfer_updates_both_balances_and_conserves_funds() {
    let wallet = Wallet::new();
    let from = account(&wallet.app).await;
    let to = account(&wallet.app).await;
    deposit(&wallet.app, from, 1_000).await;
    deposit(&wallet.app, to, 100).await;

    let (status, body) = transfer(&wallet.app, from, to, 300, None).await;

    assert_eq!(status, StatusCode::CREATED);
    Uuid::parse_str(body["transaction_id"].as_str().unwrap()).unwrap();
    let balances = (
        balance(&wallet.app, from).await,
        balance(&wallet.app, to).await,
    );
    assert_eq!(balances, (700, 400));
    assert_eq!(balances.0 + balances.1, 1_100);
    assert_eq!(history_count(&wallet.path), 3);

    let conn = Connection::open(&wallet.path).unwrap();
    for (id, expected) in [(from, 700), (to, 400)] {
        let net: i64 = conn
            .query_row(
                "SELECT COALESCE(SUM(CASE WHEN to_account_id = ?1 THEN amount ELSE -amount END), 0)
             FROM transactions WHERE to_account_id = ?1 OR from_account_id = ?1",
                [id.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(net, expected);
    }
}

#[tokio::test]
async fn refused_transfer_leaves_balances_and_history_unchanged() {
    let wallet = Wallet::new();
    let from = account(&wallet.app).await;
    let to = account(&wallet.app).await;
    deposit(&wallet.app, from, 80).await;
    deposit(&wallet.app, to, 20).await;

    let (status, body) = transfer(&wallet.app, from, to, 81, Some("retry")).await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "insufficient_funds");
    assert_eq!(balance(&wallet.app, from).await, 80);
    assert_eq!(balance(&wallet.app, to).await, 20);
    assert_eq!(history_count(&wallet.path), 2);
    deposit(&wallet.app, from, 1).await;
    assert_eq!(
        transfer(&wallet.app, from, to, 81, Some("retry")).await.0,
        StatusCode::CREATED
    );
    assert_eq!(balance(&wallet.app, from).await, 0);
    assert_eq!(balance(&wallet.app, to).await, 101);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn competing_transfers_cannot_overdraw_or_change_total_funds() {
    let wallet = Wallet::new();
    let from = account(&wallet.app).await;
    let to = account(&wallet.app).await;
    deposit(&wallet.app, from, 100).await;
    let barrier = std::sync::Arc::new(Barrier::new(10));
    let tasks: Vec<_> = (0..10)
        .map(|_| {
            let barrier = barrier.clone();
            let app = wallet.app.clone();
            tokio::spawn(async move {
                barrier.wait().await;
                transfer(&app, from, to, 30, None).await
            })
        })
        .collect();

    let mut successes = 0;
    for task in tasks {
        let (status, body) = task.await.unwrap();
        match status {
            StatusCode::CREATED => successes += 1,
            StatusCode::CONFLICT => assert_eq!(body["error"], "insufficient_funds"),
            _ => panic!("unexpected response {status} {body}"),
        }
    }
    assert_eq!(successes, 3);
    assert_eq!(balance(&wallet.app, from).await, 10);
    assert_eq!(balance(&wallet.app, to).await, 90);
    assert_eq!(history_count(&wallet.path), 4);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_and_sequential_duplicates_replay_one_movement() {
    let wallet = Wallet::new();
    let from = account(&wallet.app).await;
    let to = account(&wallet.app).await;
    deposit(&wallet.app, from, 100).await;
    let barrier = Barrier::new(2);
    let duplicate = || async {
        barrier.wait().await;
        transfer(&wallet.app, from, to, 70, Some("order-1")).await
    };
    let (first, second) = tokio::join!(duplicate(), duplicate());

    assert_eq!(first.0, StatusCode::CREATED);
    assert_eq!(second, first);
    let normalized = json!({
        "amount": 70,
        "from_account_id": from.to_string().to_uppercase(),
        "to_account_id": to.to_string().to_uppercase()
    });
    assert_eq!(
        send(
            &wallet.app,
            "POST",
            "/transfers",
            normalized,
            Some("order-1")
        )
        .await,
        first
    );

    let conflict = transfer(&wallet.app, from, to, 71, Some("order-1")).await;
    assert_eq!(conflict.0, StatusCode::CONFLICT);
    assert_eq!(conflict.1["error"], "idempotency_conflict");
    let deposit_conflict = post_deposit(&wallet.app, to, json!(70), Some("order-1")).await;
    assert_eq!(deposit_conflict, conflict);
    assert_eq!(balance(&wallet.app, from).await, 30);
    assert_eq!(balance(&wallet.app, to).await, 70);
    assert_eq!(history_count(&wallet.path), 2);
}

#[tokio::test]
async fn rejects_invalid_amounts_missing_accounts_and_self_transfers() {
    let wallet = Wallet::new();
    let from = account(&wallet.app).await;
    let missing = Uuid::new_v4();
    for amount in [
        json!(0),
        json!(-1),
        json!(1.5),
        json!(1.0),
        json!("1"),
        json!(u64::MAX),
    ] {
        let (status, _) = post_deposit(&wallet.app, from, json!(amount), None).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "amount {amount}");
    }
    assert_eq!(
        transfer(&wallet.app, from, from, 1, None).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        transfer(&wallet.app, from, missing, 1, None).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        transfer(&wallet.app, missing, from, 1, None).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &wallet.app,
            "GET",
            &format!("/accounts/{missing}/balance"),
            Value::Null,
            None
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        post_deposit(&wallet.app, missing, json!(1), None).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(balance(&wallet.app, from).await, 0);
    assert_eq!(history_count(&wallet.path), 0);
}

#[tokio::test]
async fn rejects_malformed_json_wide_amounts_and_repeated_key_headers() {
    let wallet = Wallet::new();
    let id = account(&wallet.app).await;
    let path = format!("/accounts/{id}/deposit");

    for (body, expected) in [
        (r#"{"amount":1"#, StatusCode::BAD_REQUEST),
        (r#"{"amount":1} {}"#, StatusCode::BAD_REQUEST),
        (r#"{"amount":1e999}"#, StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let request = Request::post(&path)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body))
            .unwrap();
        let response = wallet.app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), expected, "body {body}");
    }

    let request = Request::post(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header("Idempotency-Key", "first")
        .header("Idempotency-Key", "second")
        .body(Body::from(r#"{"amount":1}"#))
        .unwrap();
    let response = wallet.app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(balance(&wallet.app, id).await, 0);
    assert_eq!(history_count(&wallet.path), 0);
}

#[tokio::test]
async fn overflow_refuses_both_deposits_and_transfers() {
    let wallet = Wallet::new();
    let from = account(&wallet.app).await;
    let to = account(&wallet.app).await;
    deposit(&wallet.app, from, 1).await;
    deposit(&wallet.app, to, i64::MAX).await;

    let overflow = transfer(&wallet.app, from, to, 1, None).await;
    assert_eq!(overflow.0, StatusCode::CONFLICT);
    assert_eq!(overflow.1["error"], "balance_overflow");
    assert_eq!(
        post_deposit(&wallet.app, to, json!(1), None).await,
        overflow
    );
    assert_eq!(balance(&wallet.app, from).await, 1);
    assert_eq!(balance(&wallet.app, to).await, i64::MAX);
    assert_eq!(history_count(&wallet.path), 2);
}

#[tokio::test]
async fn failed_history_insert_rolls_back_balances_and_leaves_key_available() {
    let wallet = Wallet::new();
    let from = account(&wallet.app).await;
    let to = account(&wallet.app).await;
    deposit(&wallet.app, from, 50).await;
    let conn = Connection::open(&wallet.path).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER fail_transfer BEFORE INSERT ON transactions
         BEGIN SELECT RAISE(ABORT, 'test failure'); END;",
    )
    .unwrap();

    let (status, _) = transfer(&wallet.app, from, to, 20, Some("rollback")).await;

    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(balance(&wallet.app, from).await, 50);
    assert_eq!(balance(&wallet.app, to).await, 0);
    assert_eq!(history_count(&wallet.path), 1);

    conn.execute_batch("DROP TRIGGER fail_transfer;").unwrap();
    assert_eq!(
        transfer(&wallet.app, from, to, 20, Some("rollback"))
            .await
            .0,
        StatusCode::CREATED
    );
    assert_eq!(balance(&wallet.app, from).await, 30);
    assert_eq!(balance(&wallet.app, to).await, 20);
    assert_eq!(history_count(&wallet.path), 2);
}

#[tokio::test]
async fn reopening_database_preserves_balances_history_and_idempotency() {
    let Wallet { app, path, _dir } = Wallet::new();
    let id = account(&app).await;
    let original = post_deposit(&app, id, json!(55), Some("deposit-1")).await;
    assert_eq!(original.0, StatusCode::CREATED);
    drop(app);

    let reopened = khata::app(&path).unwrap();
    let replay = post_deposit(&reopened, id, json!(55), Some("deposit-1")).await;

    assert_eq!(replay, original);
    assert_eq!(balance(&reopened, id).await, 55);
    assert_eq!(history_count(&path), 1);
}

#[tokio::test]
async fn database_contention_returns_service_unavailable() {
    let wallet = Wallet::new();
    let from = account(&wallet.app).await;
    let to = account(&wallet.app).await;
    deposit(&wallet.app, from, 10).await;
    let lock = Connection::open(&wallet.path).unwrap();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();

    let (status, _) = transfer(&wallet.app, from, to, 10, None).await;

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    lock.execute_batch("ROLLBACK").unwrap();
    assert_eq!(balance(&wallet.app, from).await, 10);
    assert_eq!(balance(&wallet.app, to).await, 0);
    assert_eq!(history_count(&wallet.path), 1);
}

#[tokio::test]
async fn request_history_exposes_request_start_timestamp_and_response_status() {
    let wallet = Wallet::new();
    let create = wallet
        .app
        .clone()
        .oneshot(Request::post("/accounts").body(Body::empty()).unwrap())
        .await
        .unwrap();

    assert_eq!(create.status(), StatusCode::CREATED);
    let timestamp_ms: i64 = create
        .headers()
        .get("X-Request-Timestamp-Ms")
        .unwrap()
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(timestamp_ms > 0);
    let expected_timestamp: String = Connection::open(&wallet.path)
        .unwrap()
        .query_row(
            "SELECT strftime('%Y-%m-%dT%H:%M:%S', ?1 / 1000, 'unixepoch')
                    || printf('.%03dZ', ?1 % 1000)",
            [timestamp_ms],
            |row| row.get(0),
        )
        .unwrap();

    let history = wallet
        .app
        .clone()
        .oneshot(Request::get("/history").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(history.status(), StatusCode::OK);
    let body = to_bytes(history.into_body(), 16_384).await.unwrap();
    let history: Value = serde_json::from_slice(&body).unwrap();
    let entry = &history["requests"][0];
    assert_eq!(entry["timestamp"], expected_timestamp);
    assert_eq!(entry["method"], "POST");
    assert_eq!(entry["path"], "/accounts");
    assert_eq!(entry["status_code"], 201);
}

#[tokio::test]
async fn upgrading_existing_wallet_database_preserves_account_data() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wallet.sqlite3");
    let connection = Connection::open(&path).unwrap();
    connection
        .execute_batch(include_str!("../migrations/001_wallet.sql"))
        .unwrap();
    connection
        .execute(
            "INSERT INTO accounts (id, balance) VALUES ('existing-account', 750)",
            [],
        )
        .unwrap();
    connection.pragma_update(None, "user_version", 1).unwrap();
    drop(connection);

    let app = khata::app(&path).unwrap();
    let history = app
        .oneshot(Request::get("/history").body(Body::empty()).unwrap())
        .await
        .unwrap();

    assert_eq!(history.status(), StatusCode::OK);
    let connection = Connection::open(&path).unwrap();
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    let account: (i64, i64) = connection
        .query_row("SELECT COUNT(*), SUM(balance) FROM accounts", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    assert_eq!(version, 2);
    assert_eq!(account, (1, 750));
}
