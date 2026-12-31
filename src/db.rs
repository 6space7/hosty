//! SQLite access. One connection guarded by a mutex: every statement here is a sub-millisecond
//! point query, so a pool would cost memory without buying throughput.
use anyhow::{Context, Result};
use rusqlite::{types::ValueRef, Connection, OptionalExtension, Params};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use std::{path::Path, sync::Mutex};

const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/001_init.sql"),
    include_str!("../migrations/002_github_apps.sql"),
    include_str!("../migrations/003_notifications.sql"),
    include_str!("../migrations/004_two_factor.sql"),
    include_str!("../migrations/005_tasks.sql"),
    include_str!("../migrations/006_teams.sql"),
    include_str!("../migrations/007_usage_alerts.sql"),
];

pub struct Db(Mutex<Connection>);

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON;
             PRAGMA busy_timeout=5000; PRAGMA cache_size=-1024; PRAGMA journal_size_limit=4194304;",
        )?;
        // More than the default of 16, or common pages would parse their queries again each time.
        conn.set_prepared_statement_cache_capacity(128);
        Self::migrate(conn)
    }

    fn migrate(mut conn: Connection) -> Result<Self> {
        let version = conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? as usize;
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(version) {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)
                .with_context(|| format!("migration {}", i + 1))?;
            tx.pragma_update(None, "user_version", (i + 1) as i64)?;
            tx.commit()?;
        }
        Ok(Self(Mutex::new(conn)))
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Rows are mapped to structs by column name through serde.
    pub fn all<T: DeserializeOwned>(&self, sql: &str, params: impl Params) -> Result<Vec<T>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(sql)?;
        let names: Vec<String> = stmt.column_names().map(String::from).collect();
        let mut rows = stmt.query(params)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let mut map = Map::with_capacity(names.len());
            for (i, name) in names.iter().enumerate() {
                let value = match row.get_ref(i)? {
                    ValueRef::Null => Value::Null,
                    ValueRef::Integer(n) => n.into(),
                    ValueRef::Real(f) => f.into(),
                    ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned().into(),
                    ValueRef::Blob(b) => hex::encode(b).into(),
                };
                map.insert(name.clone(), value);
            }
            out.push(
                serde_json::from_value(Value::Object(map))
                    .with_context(|| format!("decoding row of: {sql}"))?,
            );
        }
        Ok(out)
    }

    pub fn one<T: DeserializeOwned>(&self, sql: &str, params: impl Params) -> Result<Option<T>> {
        Ok(self.all(sql, params)?.into_iter().next())
    }

    pub fn scalar<T: rusqlite::types::FromSql>(
        &self,
        sql: &str,
        params: impl Params,
    ) -> Result<Option<T>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(sql)?;
        Ok(stmt
            .query_row(params, |r| r.get::<_, Option<T>>(0))
            .optional()?
            .flatten())
    }

    pub fn exec(&self, sql: &str, params: impl Params) -> Result<usize> {
        Ok(self.conn().prepare_cached(sql)?.execute(params)?)
    }

    pub fn tx<T>(&self, f: impl FnOnce(&rusqlite::Transaction) -> Result<T>) -> Result<T> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let out = f(&tx)?;
        tx.commit()?;
        Ok(out)
    }

    pub fn setting(&self, key: &str) -> Option<String> {
        self.scalar("SELECT value FROM settings WHERE key=?1", [key])
            .ok()
            .flatten()
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.exec(
            "INSERT INTO settings VALUES (?1,?2) ON CONFLICT DO UPDATE SET value=?2",
            [key, value],
        )?;
        Ok(())
    }

    /// Consistent online copy of the whole database.
    pub fn snapshot(&self, to: &Path) -> Result<()> {
        self.conn()
            .execute("VACUUM INTO ?1", [to.to_string_lossy()])?;
        Ok(())
    }
}

/// Serde adapters for SQLite's lack of booleans and nested JSON.
pub mod de {
    use serde::{de::DeserializeOwned, Deserialize, Deserializer};

    pub fn bool<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
        Ok(i64::deserialize(d)? != 0)
    }
    pub fn json<'de, D: Deserializer<'de>, T: DeserializeOwned>(d: D) -> Result<T, D::Error> {
        serde_json::from_str(&String::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}
