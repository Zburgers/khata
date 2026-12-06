# Khata

Khata is a wallet API built with Rust, Axum, and SQLite. All amounts and balances are integer paise.

## Run

```sh
docker compose up --build
```

The API listens at `http://127.0.0.1:3000`. Compose stores the database in the `wallet-data` volume. Set `KHATA_PORT` to use a different host port.

For native execution, install Rust 1.98 and a C toolchain, then run `cargo run --locked --release`. Set `WALLET_ADDR` or `WALLET_DB` to override the default address and database path, `127.0.0.1:3000` and `data/wallet.sqlite3`.

## API

Send JSON bodies with `Content-Type: application/json`. Deposit and transfer amounts must be positive integers in the signed 64-bit range. Account and transaction identifiers are UUIDs.

| Method and path | Request body | Success |
| --- | --- | --- |
| `GET /health` | None | `200` · `{"status":"ok"}` |
| `GET /history?limit=50` | None | `200` · recent API requests with UTC timestamps |
| `POST /accounts` | None | `201` · `{"account_id":"...","balance":0}` |
| `GET /accounts/{id}/balance` | None | `200` · `{"account_id":"...","balance":500}` |
| `POST /accounts/{id}/deposit` | `{"amount":500}` | `201` · `{"transaction_id":"..."}` |
| `POST /transfers` | `{"from_account_id":"...","to_account_id":"...","amount":200}` | `201` · `{"transaction_id":"..."}` |

Create an account with `curl -fsS -X POST http://127.0.0.1:3000/accounts`.

Deposits and transfers accept one optional `Idempotency-Key` header of 1 to 128 visible ASCII characters. Retrying the same request with the same key replays the original status and body. Keys are shared across both endpoints. A failed request leaves its key available for retry.

Wallet errors return JSON such as `{"error":"insufficient_funds"}`.

Every response includes `X-Request-Timestamp-Ms`, the request start time in Unix
milliseconds. `GET /history` returns up to 100 most recent requests (50 by
default), with an ISO 8601 UTC timestamp, method, path, and response status. The
database retains the latest 10,000 requests.
`/health` probes are omitted from history so Docker's automatic checks do not
fill the list. The `/history` request itself appears on the next history read.
Request bodies, headers, and client addresses are not stored.

| Status | Reason |
| --- | --- |
| `404` | Account does not exist |
| `409` | Insufficient funds, balance overflow, or a key already committed for a different request |
| `422` | Invalid amount, self-transfer, or invalid JSON fields |
| `503` | SQLite is busy. Retry after the interval in `Retry-After`. |

## Check

Run `cargo test --locked`. The tests use temporary SQLite databases and cover competing transfers, duplicate requests, rollback, and reopening the database.

SQLite runs in WAL mode with full synchronization. Each money movement commits the balance changes, transaction record, and any idempotency response together.
