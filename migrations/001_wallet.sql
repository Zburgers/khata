CREATE TABLE accounts (
    id TEXT PRIMARY KEY,
    balance INTEGER NOT NULL DEFAULT 0 CHECK (balance >= 0),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
) STRICT;

CREATE TABLE transactions (
    id TEXT PRIMARY KEY,
    operation TEXT NOT NULL,
    from_account_id TEXT REFERENCES accounts(id),
    to_account_id TEXT NOT NULL REFERENCES accounts(id),
    amount INTEGER NOT NULL CHECK (amount > 0),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    CHECK (
        (operation = 'deposit' AND from_account_id IS NULL)
        OR (operation = 'transfer' AND from_account_id IS NOT NULL AND from_account_id <> to_account_id)
    )
) STRICT;

CREATE TABLE idempotency_keys (
    key TEXT PRIMARY KEY,
    fingerprint TEXT NOT NULL,
    response_body TEXT NOT NULL,
    status_code INTEGER NOT NULL CHECK (status_code BETWEEN 200 AND 299)
) STRICT;
