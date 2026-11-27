//! The bots' memory in one SQLite file: each bot's stores (docs/contract.md,
//! "store") and the positions of the people in its flows.
//!
//! One connection behind a mutex, WAL journal, `synchronous=FULL`: every
//! write is on disk before the bot answers. Measured on 2026-11-26 against
//! redb (ai-memory, decisions/memoria-dos-bots-sqlite): equal durable write
//! rates, and a search by a field of the record is ~6000x faster with an
//! expression index, which is why stores are SQLite.

use std::fmt::Write as _;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use rusqlite::{Connection, OptionalExtension, params, params_from_iter};

use crate::contract::Bot;
use crate::flow::Record;

/// The schema, one step per version: a database at version N runs the steps
/// after N, in order, each in its own transaction. Steps are only ever
/// appended. Versions 2 and 3 create with `IF NOT EXISTS` because databases
/// written by unreleased builds may already hold those tables at version 1.
const MIGRATIONS: &[&str] = &[
    // 1: stores and flow positions.
    "CREATE TABLE records (
        bot   TEXT NOT NULL,
        store TEXT NOT NULL,
        key   TEXT NOT NULL,
        data  TEXT NOT NULL,
        UNIQUE (bot, store, key)
    );
    CREATE TABLE positions (
        bot        TEXT NOT NULL,
        position   TEXT NOT NULL,
        cursor     TEXT NOT NULL,
        updated_ms INTEGER NOT NULL,
        PRIMARY KEY (bot, position)
    ) WITHOUT ROWID;",
    // 2: polls the bots sent, with the secret their votes open with.
    "CREATE TABLE IF NOT EXISTS polls (
        id       TEXT NOT NULL PRIMARY KEY,
        bot      TEXT NOT NULL,
        account  TEXT NOT NULL,
        chat     TEXT NOT NULL,
        secret   BLOB NOT NULL,
        options  TEXT NOT NULL,
        multiple INTEGER NOT NULL,
        sent_ms  INTEGER NOT NULL
    ) WITHOUT ROWID;",
    // 3: which bot sent which message, and its name, for reactions.
    "CREATE TABLE IF NOT EXISTS sent (
        id      TEXT NOT NULL PRIMARY KEY,
        bot     TEXT NOT NULL,
        name    TEXT,
        sent_ms INTEGER NOT NULL
    ) WITHOUT ROWID;
    CREATE INDEX IF NOT EXISTS sent_by_time ON sent (sent_ms);",
];

/// The version this build writes: one per migration.
fn schema_version() -> i32 {
    i32::try_from(MIGRATIONS.len()).expect("a handful of migrations fits an i32")
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("the bots' database: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("a stored record is not valid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("the database was written by a newer version (schema {found}, this one knows {known})")]
    Newer { found: i32, known: i32 },
}

/// A saved position in a flow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Position {
    pub position: String,
    /// The serialized cursor.
    pub cursor: String,
    /// When it was last saved, in unix milliseconds.
    pub updated_ms: i64,
}

/// A poll a bot sent: what is needed to open its votes, which come in for as
/// long as people keep voting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedPoll {
    pub id: String,
    pub bot: String,
    pub account: String,
    pub chat: String,
    /// Votes are encrypted with this; wamux keeps no copy.
    pub secret: Vec<u8>,
    /// In the order the poll offered them.
    pub options: Vec<String>,
    pub multiple: bool,
}

pub struct Store {
    conn: Mutex<Connection>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        Self::setup(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::setup(Connection::open_in_memory()?)
    }

    fn setup(conn: Connection) -> Result<Self, StoreError> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        let mut conn = conn;
        let version: i32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        let known = schema_version();
        if version > known {
            return Err(StoreError::Newer {
                found: version,
                known,
            });
        }
        for (step, sql) in (1..)
            .zip(MIGRATIONS)
            .skip(usize::try_from(version).unwrap_or(0))
        {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", step)?;
            tx.commit()?;
        }
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn conn(&self) -> MutexGuard<'_, Connection> {
        // A panic while holding the lock leaves SQLite consistent (each
        // statement is atomic), so the connection is still usable.
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Creates the indexes a bot's stores declare. Indexes of fields the
    /// bot no longer declares are left: they cost space, not correctness.
    pub fn prepare(&self, bot: &Bot) -> Result<(), StoreError> {
        let conn = self.conn();
        for store in &bot.stores {
            for field in &store.indexes {
                // Names are checked at load (letters, digits, `_`, `-`), so
                // they cannot close the quotes around them.
                let name = format!("ix:{}:{}:{}", bot.name, store.name, field);
                conn.execute_batch(&format!(
                    "CREATE INDEX IF NOT EXISTS \"{name}\" ON records (bot, store, {})",
                    field_expr(field)
                ))?;
            }
        }
        Ok(())
    }

    pub fn get(&self, bot: &str, store: &str, key: &str) -> Result<Option<Record>, StoreError> {
        let data: Option<String> = self
            .conn()
            .query_row(
                "SELECT data FROM records WHERE bot = ?1 AND store = ?2 AND key = ?3",
                params![bot, store, key],
                |r| r.get(0),
            )
            .optional()?;
        data.map(|d| serde_json::from_str(&d).map_err(StoreError::from))
            .transpose()
    }

    /// Writes a record, replacing the one under that key. A replaced record
    /// keeps its place in the order searches return.
    pub fn put(
        &self,
        bot: &str,
        store: &str,
        key: &str,
        record: &Record,
    ) -> Result<(), StoreError> {
        let data = serde_json::to_string(record)?;
        self.conn().execute(
            "INSERT INTO records (bot, store, key, data) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (bot, store, key) DO UPDATE SET data = excluded.data",
            params![bot, store, key, data],
        )?;
        Ok(())
    }

    /// Merges `fields` into the record under `key`, keeping the fields not
    /// named. Returns whether there was such a record.
    pub fn update(
        &self,
        bot: &str,
        store: &str,
        key: &str,
        fields: &Record,
    ) -> Result<bool, StoreError> {
        let patch = serde_json::to_string(fields)?;
        let changed = self.conn().execute(
            "UPDATE records SET data = json_patch(data, ?4)
             WHERE bot = ?1 AND store = ?2 AND key = ?3",
            params![bot, store, key, patch],
        )?;
        Ok(changed > 0)
    }

    pub fn delete(&self, bot: &str, store: &str, key: &str) -> Result<(), StoreError> {
        self.conn().execute(
            "DELETE FROM records WHERE bot = ?1 AND store = ?2 AND key = ?3",
            params![bot, store, key],
        )?;
        Ok(())
    }

    /// Records whose fields equal every filter, with their keys, in the
    /// order they were first saved. A filter on `key` matches the key itself.
    pub fn search(
        &self,
        bot: &str,
        store: &str,
        filters: &[(String, String)],
    ) -> Result<Vec<(String, Record)>, StoreError> {
        let mut conditions = String::new();
        for (i, (field, _)) in filters.iter().enumerate() {
            let column = if field == "key" {
                "key".to_owned()
            } else {
                // The same expression as the index, so SQLite uses it.
                field_expr(field)
            };
            // Writing to a String cannot fail.
            let _ = write!(conditions, " AND {column} = ?{}", i + 3);
        }
        let sql = format!(
            "SELECT key, data FROM records WHERE bot = ?1 AND store = ?2{conditions} ORDER BY rowid"
        );
        let values = [bot, store]
            .into_iter()
            .chain(filters.iter().map(|(_, v)| v.as_str()));
        let conn = self.conn();
        let mut statement = conn.prepare(&sql)?;
        let rows = statement.query_map(params_from_iter(values), |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        rows.map(|row| {
            let (key, data) = row?;
            Ok((key, serde_json::from_str(&data)?))
        })
        .collect()
    }

    /// Remembers which bot sent a message, and the name it gave it, so a
    /// reaction to it days later still finds its handler.
    pub fn save_sent(
        &self,
        id: &str,
        bot: &str,
        name: Option<&str>,
        now_ms: i64,
    ) -> Result<(), StoreError> {
        self.conn().execute(
            "INSERT OR REPLACE INTO sent (id, bot, name, sent_ms) VALUES (?1, ?2, ?3, ?4)",
            params![id, bot, name, now_ms],
        )?;
        Ok(())
    }

    /// The bot that sent a message, and the name it gave it.
    pub fn sent_by(&self, id: &str) -> Result<Option<(String, Option<String>)>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT bot, name FROM sent WHERE id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    /// Forgets sends older than `before_ms`; returns how many.
    pub fn forget_sent(&self, before_ms: i64) -> Result<usize, StoreError> {
        Ok(self
            .conn()
            .execute("DELETE FROM sent WHERE sent_ms < ?1", params![before_ms])?)
    }

    pub fn save_poll(&self, poll: &SavedPoll, now_ms: i64) -> Result<(), StoreError> {
        self.conn().execute(
            "INSERT OR REPLACE INTO polls (id, bot, account, chat, secret, options, multiple, sent_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                poll.id,
                poll.bot,
                poll.account,
                poll.chat,
                poll.secret,
                serde_json::to_string(&poll.options)?,
                poll.multiple,
                now_ms
            ],
        )?;
        Ok(())
    }

    pub fn poll(&self, id: &str) -> Result<Option<SavedPoll>, StoreError> {
        let row = self
            .conn()
            .query_row(
                "SELECT bot, account, chat, secret, options, multiple FROM polls WHERE id = ?1",
                params![id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Vec<u8>>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, bool>(5)?,
                    ))
                },
            )
            .optional()?;
        row.map(|(bot, account, chat, secret, options, multiple)| {
            Ok(SavedPoll {
                id: id.to_owned(),
                bot,
                account,
                chat,
                secret,
                options: serde_json::from_str(&options)?,
                multiple,
            })
        })
        .transpose()
    }

    pub fn load_position(&self, bot: &str, position: &str) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT cursor FROM positions WHERE bot = ?1 AND position = ?2",
                params![bot, position],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn save_position(
        &self,
        bot: &str,
        position: &str,
        cursor: &str,
        now_ms: i64,
    ) -> Result<(), StoreError> {
        self.conn().execute(
            "INSERT INTO positions (bot, position, cursor, updated_ms) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (bot, position) DO UPDATE SET cursor = excluded.cursor,
                                                       updated_ms = excluded.updated_ms",
            params![bot, position, cursor, now_ms],
        )?;
        Ok(())
    }

    pub fn drop_position(&self, bot: &str, position: &str) -> Result<(), StoreError> {
        self.conn().execute(
            "DELETE FROM positions WHERE bot = ?1 AND position = ?2",
            params![bot, position],
        )?;
        Ok(())
    }

    /// Forgets a position only if it was last saved at `updated_ms`, so one
    /// that moved on since it was looked at is kept. Returns whether it was
    /// forgotten.
    pub fn drop_position_saved_at(
        &self,
        bot: &str,
        position: &str,
        updated_ms: i64,
    ) -> Result<bool, StoreError> {
        let dropped = self.conn().execute(
            "DELETE FROM positions WHERE bot = ?1 AND position = ?2 AND updated_ms = ?3",
            params![bot, position, updated_ms],
        )?;
        Ok(dropped > 0)
    }

    /// A bot's positions last saved before `before_ms`.
    pub fn positions_older_than(
        &self,
        bot: &str,
        before_ms: i64,
    ) -> Result<Vec<Position>, StoreError> {
        let conn = self.conn();
        let mut statement = conn.prepare(
            "SELECT position, cursor, updated_ms FROM positions
             WHERE bot = ?1 AND updated_ms < ?2 ORDER BY updated_ms",
        )?;
        let rows = statement.query_map(params![bot, before_ms], |r| {
            Ok(Position {
                position: r.get(0)?,
                cursor: r.get(1)?,
                updated_ms: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

/// A record field as SQL. Quoted in the JSON path so `-` in a name is not
/// read as an operator.
fn field_expr(field: &str) -> String {
    format!("json_extract(data, '$.\"{field}\"')")
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
