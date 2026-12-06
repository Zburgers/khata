use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use tokio::sync::Semaphore;
use uuid::Uuid;

const DB_CONCURRENCY: usize = 8;
const BUSY_TIMEOUT: Duration = Duration::from_secs(2);
const SCHEMA_VERSION: i64 = 2;
const API_REQUEST_HISTORY_LIMIT: i64 = 10_000;

#[derive(Clone, Copy)]
pub(crate) struct Amount(i64);

impl Amount {
    pub(crate) fn new(paise: i64) -> Option<Self> {
        (paise > 0).then_some(Self(paise))
    }
}

pub(crate) enum Movement {
    Deposit {
        to: Uuid,
        amount: Amount,
    },
    Transfer {
        from: Uuid,
        to: Uuid,
        amount: Amount,
    },
}

#[derive(serde::Serialize)]
pub(crate) struct Account {
    pub(crate) account_id: Uuid,
    pub(crate) balance: i64,
}

pub(crate) struct Receipt {
    pub(crate) status: u16,
    pub(crate) body: String,
}

#[derive(serde::Serialize)]
pub(crate) struct ApiRequest {
    pub(crate) timestamp: String,
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) status_code: u16,
}

#[derive(Debug, thiserror::Error)]
pub enum WalletError {
    #[error("account not found")]
    AccountNotFound,
    #[error("insufficient funds")]
    InsufficientFunds,
    #[error("balance overflow")]
    BalanceOverflow,
    #[error("source and destination must differ")]
    SelfTransfer,
    #[error("idempotency key already used for a different request")]
    IdempotencyConflict,
    #[error("database directory could not be created")]
    Directory(#[source] std::io::Error),
    #[error("SQLite did not enable WAL (journal mode: {0})")]
    JournalMode(String),
    #[error("unsupported database schema version {0}")]
    SchemaVersion(i64),
    #[error("SQLite operation failed")]
    Database(#[from] rusqlite::Error),
    #[error("database worker failed")]
    Worker(#[from] tokio::task::JoinError),
    #[error("database executor closed")]
    ExecutorClosed(#[from] tokio::sync::AcquireError),
}

#[derive(Clone)]
pub(crate) struct Wallet {
    path: PathBuf,
    permits: Arc<Semaphore>,
}

impl Wallet {
    pub(crate) fn open(path: &Path) -> Result<Self, WalletError> {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).map_err(WalletError::Directory)?;
        }

        let mut connection = connect(path)?;
        let mode: String =
            connection.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
        if mode != "wal" {
            return Err(WalletError::JournalMode(mode));
        }

        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 =
            transaction.pragma_query_value(None, "user_version", |row| row.get(0))?;
        match version {
            0 => {
                transaction.execute_batch(include_str!("../migrations/001_wallet.sql"))?;
                transaction.pragma_update(None, "user_version", 1)?;
            }
            1 => {}
            SCHEMA_VERSION => {}
            _ => return Err(WalletError::SchemaVersion(version)),
        }
        if version < SCHEMA_VERSION {
            transaction.execute_batch(include_str!("../migrations/002_api_requests.sql"))?;
            transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        transaction.commit()?;

        Ok(Self {
            path: path.to_owned(),
            permits: Arc::new(Semaphore::new(DB_CONCURRENCY)),
        })
    }

    pub(crate) async fn create_account(&self) -> Result<Account, WalletError> {
        self.run(|connection| {
            let account_id = Uuid::new_v4();
            connection.execute(
                "INSERT INTO accounts (id) VALUES (?1)",
                [account_id.to_string()],
            )?;
            Ok(Account {
                account_id,
                balance: 0,
            })
        })
        .await
    }

    pub(crate) async fn balance(&self, account_id: Uuid) -> Result<Account, WalletError> {
        self.run(move |connection| {
            let balance = read_balance(connection, &account_id.to_string())?;
            Ok(Account {
                account_id,
                balance,
            })
        })
        .await
    }

    pub(crate) async fn record_request(
        &self,
        timestamp_ms: i64,
        method: String,
        path: String,
        status_code: u16,
    ) -> Result<(), WalletError> {
        self.run(move |connection| {
            connection.execute(
                "INSERT INTO api_requests (timestamp_ms, method, path, status_code)
                 VALUES (?1, ?2, ?3, ?4)",
                params![timestamp_ms, method, path, status_code],
            )?;
            connection.execute(
                "DELETE FROM api_requests
                 WHERE id NOT IN (SELECT id FROM api_requests ORDER BY id DESC LIMIT ?1)",
                [API_REQUEST_HISTORY_LIMIT],
            )?;
            Ok(())
        })
        .await
    }

    pub(crate) async fn request_history(&self, limit: i64) -> Result<Vec<ApiRequest>, WalletError> {
        self.run(move |connection| {
            let mut statement = connection.prepare(
                "SELECT strftime('%Y-%m-%dT%H:%M:%S', timestamp_ms / 1000, 'unixepoch')
                            || printf('.%03dZ', timestamp_ms % 1000),
                        method, path, status_code
                 FROM api_requests ORDER BY id DESC LIMIT ?1",
            )?;
            let rows = statement.query_map([limit], |row| {
                Ok(ApiRequest {
                    timestamp: row.get(0)?,
                    method: row.get(1)?,
                    path: row.get(2)?,
                    status_code: row.get(3)?,
                })
            })?;
            rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
        })
        .await
    }

    pub(crate) async fn move_money(
        &self,
        movement: Movement,
        key: Option<String>,
    ) -> Result<Receipt, WalletError> {
        let (operation, from, to, amount) = match movement {
            Movement::Deposit { to, amount } => ("deposit", None, to, amount.0),
            Movement::Transfer { from, to, amount } => {
                if from == to {
                    return Err(WalletError::SelfTransfer);
                }
                ("transfer", Some(from.to_string()), to, amount.0)
            }
        };
        let to = to.to_string();

        self.run(move |connection| {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let keyed_request = key.map(|key| {
                let source = from.as_deref().unwrap_or_default();
                (key, format!("{operation}:{source}:{to}:{amount}"))
            });

            if let Some((key, fingerprint)) = &keyed_request {
                let existing = transaction
                    .query_row(
                        "SELECT fingerprint, status_code, response_body
                         FROM idempotency_keys WHERE key = ?1",
                        [key],
                        |row| {
                            let receipt = Receipt {
                                status: row.get(1)?,
                                body: row.get(2)?,
                            };
                            Ok((row.get::<_, String>(0)?, receipt))
                        },
                    )
                    .optional()?;

                if let Some((stored_fingerprint, receipt)) = existing {
                    if stored_fingerprint != *fingerprint {
                        return Err(WalletError::IdempotencyConflict);
                    }
                    transaction.commit()?;
                    return Ok(receipt);
                }
            }

            if let Some(source) = &from {
                read_balance(&transaction, source)?;
            }
            let new_balance = read_balance(&transaction, &to)?
                .checked_add(amount)
                .ok_or(WalletError::BalanceOverflow)?;

            if let Some(source) = &from {
                let changed = transaction.execute(
                    "UPDATE accounts SET balance = balance - ?1 WHERE id = ?2 AND balance >= ?1",
                    params![amount, source],
                )?;
                if changed == 0 {
                    return Err(WalletError::InsufficientFunds);
                }
            }

            transaction.execute(
                "UPDATE accounts SET balance = ?1 WHERE id = ?2",
                params![new_balance, to],
            )?;

            let id = Uuid::new_v4();
            transaction.execute(
                "INSERT INTO transactions (id, operation, from_account_id, to_account_id, amount)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id.to_string(), operation, from, to, amount],
            )?;

            let receipt = Receipt {
                status: 201,
                body: serde_json::json!({ "transaction_id": id }).to_string(),
            };
            if let Some((key, fingerprint)) = keyed_request {
                transaction.execute(
                    "INSERT INTO idempotency_keys (key, fingerprint, status_code, response_body)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![key, fingerprint, receipt.status, receipt.body],
                )?;
            }
            transaction.commit()?;
            Ok(receipt)
        })
        .await
    }

    async fn run<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut Connection) -> Result<T, WalletError> + Send + 'static,
    ) -> Result<T, WalletError> {
        let permit = self.permits.clone().acquire_owned().await?;
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            operation(&mut connect(&path)?)
        })
        .await?
    }
}

fn connect(path: &Path) -> rusqlite::Result<Connection> {
    let connection = Connection::open(path)?;
    connection.busy_timeout(BUSY_TIMEOUT)?;
    connection.pragma_update(None, "synchronous", "FULL")?;
    connection.pragma_update(None, "foreign_keys", true)?;
    Ok(connection)
}

fn read_balance(connection: &Connection, id: &str) -> Result<i64, WalletError> {
    connection
        .query_row("SELECT balance FROM accounts WHERE id = ?1", [id], |row| {
            row.get(0)
        })
        .optional()?
        .ok_or(WalletError::AccountNotFound)
}
