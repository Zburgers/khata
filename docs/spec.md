# khata — Technical specification

## Problem statement

Build a small, durable wallet API that creates accounts, accepts deposits, transfers funds between accounts, and returns balances. All amounts are integer paise. A transfer must never overdraw an account, partially apply, or create or destroy money.

The service must also support idempotent requests, concurrent transfers, and persistence across restarts. Correctness takes precedence over throughput, with a minimal deployment footprint.

## Technical decisions

| Component | Choice | Rationale |
| --- | --- | --- |
| Language | Rust | Native performance, memory safety, explicit error handling and checked arithmetic |
| HTTP | Axum + Tokio | Lightweight asynchronous request processing |
| Database | SQLite, WAL mode | Embedded ACID persistence, concurrent readers and serialized writes; no database server |
| Database access | rusqlite, bundled SQLite | Direct parameterized SQL, minimal abstraction and reproducible SQLite version |
| Serialization | Serde | Typed JSON request and response handling |
| Identifiers | UUID | Stable, unique account and transaction identifiers |
| Errors and logging | thiserror, tracing | Typed failures and structured operational logs |
| Deployment | Docker / Compose; native release binary | One application container, persistent local volume, no external services |

A single-process modular service owns the wallet database. Blocking SQLite work runs outside Tokio's asynchronous executor with bounded concurrency. No ORM, cache, message broker or external database is required.

## API contract

| Method | Endpoint | Behaviour |
| --- | --- | --- |
| POST | `/accounts` | Create a unique account with zero balance |
| POST | `/accounts/{id}/deposit` | Credit a positive integer amount |
| POST | `/transfers` | Atomically debit the source and credit the destination |
| GET | `/accounts/{id}/balance` | Return the current committed balance in paise |

Deposits accept `amount`; transfers accept `from_account_id`, `to_account_id`, and `amount`. Successful monetary operations return a transaction identifier. Monetary mutation endpoints accept an optional `Idempotency-Key` header.

Reject non-integer, zero, negative or out-of-range amounts and self-transfers (422); unknown accounts (404); insufficient funds, balance overflow or conflicting idempotency-key reuse (409). Malformed requests return an appropriate 4xx response. Temporary database contention is a retryable service error, not an insufficient-funds response.

## Monetary model and persistence

Use a dedicated `Amount` domain type backed by signed 64-bit integers, with checked arithmetic and positive-amount validation. SQLite stores exact integers; no floating-point money calculations or implicit numeric coercion. INR is the only supported asset. Monetary representation remains isolated so wider atomic-unit types and asset identifiers can be introduced later. Cryptocurrency custody, blockchain integration and multi-asset transfers are outside scope.

Three STRICT tables:

- `accounts`: unique ID, non-negative integer balance (initially zero), creation timestamp.
- `transactions`: unique ID, operation type (deposit or transfer), source account (null for deposits), destination account, positive integer amount and timestamp. Append-only through the application. Foreign keys and operation-specific constraints enforce valid records.
- `idempotency_keys`: unique key, canonical request fingerprint (operation, account identifiers and amount where applicable), committed response body and status code.

Balances are materialized for constant-size primary-key lookups; transaction history records every successful movement and supports reconciliation. Deposits introduce funds; transfers conserve funds. A source/destination transaction record is sufficient for this scope, without a separate general-purpose double-entry ledger.

## Transaction integrity and concurrency

Configure SQLite with WAL, synchronous FULL, foreign keys enabled and a bounded busy timeout on every applicable connection. Initialize schema automatically using versioned migrations. Keep transactions short; do not perform network calls inside write transactions.

Every deposit or transfer executes within a single `BEGIN IMMEDIATE` transaction:

1. Resolve any idempotency key inside the transaction before executing the mutation.
2. Validate account existence, amount and destination balance capacity. For transfers, conditionally debit the source only if its balance covers the amount.
3. Apply the credit using checked integer arithmetic, append the transaction record and persist the idempotent result.
4. Commit before acknowledging success; roll back all effects on failure.

SQLite serializes writes while WAL permits concurrent reads. Concurrent requests must observe the latest committed balances when acquiring the write transaction. No application-level read-modify-write outside a transaction.

Required invariants:

- Every wallet balance is non-negative and within the signed 64-bit integer range.
- A successful transfer changes the source by minus the amount and the destination by plus the same amount; total funds remain unchanged.
- A successful deposit increases total funds by exactly the deposited amount.
- Failed operations leave balances and transaction history unchanged.
- Materialized balances reconcile with committed transaction history.

## Idempotency

A repeated key with the same normalized request replays the original committed response without moving funds again. A reused key with a different request returns a conflict. The key, balance changes and transaction record commit atomically, including under concurrent duplicate requests. Failed mutations do not consume keys; a client can retry after a transient or business failure. Committed keys survive restarts.

## Deployment and performance

A multi-stage Docker build produces an optimized Rust release binary in a minimal, non-root runtime container. Compose starts the service in one command without manual database setup, storing the SQLite database and its WAL files in a persistent local volume. Native execution is also supported. Include a lightweight health endpoint and graceful shutdown.

Use indexed account and idempotency lookups, a bounded database execution strategy and parameterized queries. Preserve durable commits; do not weaken synchronization for benchmark results. Measure image size, binary size, idle memory, throughput and latency if time permits; do not claim unmeasured performance.

## Acceptance criteria

- All four core endpoints work with integer paise.
- Successful transfer test verifies both balances and conservation of funds.
- Refused transfer test verifies both balances and history remain unchanged.
- Concurrent competing transfers cannot overdraw an account or lose/create money.
- Concurrent and sequential duplicate requests produce only one committed movement; conflicting key reuse is refused.
- Validation covers invalid amounts, missing accounts, self-transfers and overflow.
- Injected failure during a transfer rolls back the entire operation.
- Reopening the same database after restart preserves balances, history and idempotency results.
- The service starts with one Docker Compose command; tests run against real temporary SQLite databases.

Authentication, authorization, external payment rails, withdrawals, blockchain integration and distributed deployment are intentionally excluded from this isolated take-home. The service is not production banking or custody infrastructure.
