//! What this device remembers: the devices it is paired with, their open tabs
//! and a few settings.

use std::{path::Path, sync::Mutex};

use anyhow::{Context, Result};
use iroh::{EndpointAddr, EndpointId};
use rusqlite::{Connection, OptionalExtension, params};

use crate::workspace::Workspace;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub id: EndpointId,
    pub name: String,
    /// Where the device was last reachable. Only a hint: identity comes from `id`.
    pub addr: EndpointAddr,
    /// Unix seconds.
    pub last_seen: Option<i64>,
}

/// The tabs that were open on another device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedTabs {
    pub peer: EndpointId,
    pub workspace: Workspace,
    /// When the tabs last changed, in Unix seconds.
    pub changed: i64,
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
            CREATE TABLE IF NOT EXISTS network (port INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS tabs (
                peer      TEXT PRIMARY KEY,
                workspace TEXT NOT NULL,
                changed   INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS private_tabs (yes INTEGER);",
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
        let mut db = self.db();
        let change = db.transaction()?;
        change.execute("DELETE FROM peers WHERE id = ?1", [id.to_string()])?;
        change.execute("DELETE FROM tabs WHERE peer = ?1", [id.to_string()])?;
        change.commit()?;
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

    /// Saves a device's open tabs, or forgets them. Does nothing if the device
    /// was removed a moment ago.
    pub fn save_tabs(
        &self,
        id: EndpointId,
        workspace: Option<&Workspace>,
        changed: i64,
    ) -> Result<()> {
        let id = id.to_string();
        match workspace {
            Some(w) => self.db().execute(
                "INSERT OR REPLACE INTO tabs (peer, workspace, changed)
                 SELECT id, ?2, ?3 FROM peers WHERE id = ?1",
                params![id, serde_json::to_string(w)?, changed],
            )?,
            None => self
                .db()
                .execute("DELETE FROM tabs WHERE peer = ?1", [id])?,
        };
        Ok(())
    }

    pub fn saved_tabs(&self) -> Result<Vec<SavedTabs>> {
        let db = self.db();
        let mut query = db.prepare(
            "SELECT peer, workspace, changed FROM tabs JOIN peers ON id = peer ORDER BY name",
        )?;
        let rows = query
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<rusqlite::Result<Vec<(String, String, i64)>>>()?;
        rows.into_iter()
            .map(|(peer, workspace, changed)| {
                Ok(SavedTabs {
                    peer: peer.parse().context("damaged device ID")?,
                    workspace: serde_json::from_str(&workspace).context("damaged saved tabs")?,
                    changed,
                })
            })
            .collect()
    }

    /// Whether other devices may keep a copy of this device's open tabs.
    pub fn shares_tabs(&self) -> Result<bool> {
        let private: i64 = self
            .db()
            .query_row("SELECT count(*) FROM private_tabs", [], |row| row.get(0))?;
        Ok(private == 0)
    }

    pub fn set_shares_tabs(&self, share: bool) -> Result<()> {
        self.db().execute_batch(if share {
            "DELETE FROM private_tabs"
        } else {
            "INSERT INTO private_tabs VALUES (1)"
        })?;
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
