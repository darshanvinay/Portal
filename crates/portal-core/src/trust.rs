//! The trust list: every device this one is paired with.

use std::{path::Path, sync::Mutex};

use anyhow::{Context, Result};
use iroh::{EndpointAddr, EndpointId};
use rusqlite::{Connection, OptionalExtension, params};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub id: EndpointId,
    pub name: String,
    /// Where the device was last reachable. Only a hint: identity comes from `id`.
    pub addr: EndpointAddr,
    /// Unix seconds.
    pub last_seen: Option<i64>,
}

pub struct TrustStore(Mutex<Connection>);

impl TrustStore {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path).context("could not open the device list")?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS peers (
                id        TEXT PRIMARY KEY,
                name      TEXT NOT NULL,
                addr      TEXT NOT NULL,
                last_seen INTEGER
            );
            CREATE TABLE IF NOT EXISTS network (port INTEGER NOT NULL);",
        )?;
        Ok(Self(Mutex::new(db)))
    }

    /// Adds a device, or updates its name and address if it is already paired.
    pub fn add(&self, id: EndpointId, name: &str, addr: &EndpointAddr) -> Result<()> {
        self.db().execute(
            "INSERT INTO peers (id, name, addr) VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET name = ?2, addr = ?3",
            params![id.to_string(), name, serde_json::to_string(addr)?],
        )?;
        Ok(())
    }

    /// Records a sighting. Unlike [`Self::add`], it never adds a device, so a
    /// device removed a moment ago can't come back.
    pub fn seen(&self, id: EndpointId, name: &str, addr: &EndpointAddr, now: i64) -> Result<()> {
        self.db().execute(
            "UPDATE peers SET name = ?2, addr = ?3, last_seen = ?4 WHERE id = ?1",
            params![id.to_string(), name, serde_json::to_string(addr)?, now],
        )?;
        Ok(())
    }

    pub fn remove(&self, id: EndpointId) -> Result<()> {
        self.db()
            .execute("DELETE FROM peers WHERE id = ?1", [id.to_string()])?;
        Ok(())
    }

    pub fn get(&self, id: EndpointId) -> Result<Option<Peer>> {
        self.db()
            .query_row(
                "SELECT id, name, addr, last_seen FROM peers WHERE id = ?1",
                [id.to_string()],
                read_row,
            )
            .optional()?
            .map(parse)
            .transpose()
    }

    pub fn all(&self) -> Result<Vec<Peer>> {
        let db = self.db();
        let mut query = db.prepare("SELECT id, name, addr, last_seen FROM peers ORDER BY name")?;
        let rows = query
            .query_map([], read_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter().map(parse).collect()
    }

    /// The network port used last time, if any.
    pub fn port(&self) -> Result<Option<u16>> {
        let db = self.db();
        Ok(db
            .query_row("SELECT port FROM network", [], |row| row.get(0))
            .optional()?)
    }

    pub fn set_port(&self, port: u16) -> Result<()> {
        self.db().execute_batch(&format!(
            "BEGIN; DELETE FROM network; INSERT INTO network VALUES ({port}); COMMIT;"
        ))?;
        Ok(())
    }

    fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.0.lock().expect("trust store lock poisoned")
    }
}

type Row = (String, String, String, Option<i64>);

fn read_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
}

fn parse((id, name, addr, last_seen): Row) -> Result<Peer> {
    Ok(Peer {
        id: id.parse().context("damaged device ID")?,
        name,
        addr: serde_json::from_str(&addr).context("damaged device address")?,
        last_seen,
    })
}
