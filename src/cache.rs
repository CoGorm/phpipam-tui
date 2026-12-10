//! Per-server snapshot of sections, subnets, folders and VLANs, written by `phpipam cache sync`.

use crate::config::{cache_root, validate_server_name, write_private};
use crate::model::{Id, Section, Subnet, Vlan};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

/// Bumped when the snapshot layout changes; older snapshots are ignored until the next sync.
pub const VERSION: u32 = 2;

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Snapshot {
    #[serde(default)]
    pub version: u32,
    /// Unix seconds when the snapshot was taken.
    pub synced_at: u64,
    pub sections: Vec<Section>,
    /// Real subnets. phpIPAM's `/subnets/` leaves folders out; they are in `folders`.
    pub subnets: Vec<Subnet>,
    #[serde(default)]
    pub folders: Vec<Subnet>,
    #[serde(default)]
    pub vlans: Vec<Vlan>,
}

impl Snapshot {
    pub fn section(&self, id: Id) -> Option<&Section> {
        self.sections.iter().find(|s| s.id == id)
    }

    pub fn vlan(&self, id: Id) -> Option<&Vlan> {
        self.vlans.iter().find(|v| v.id == id)
    }

    /// A subnet or folder by id.
    pub fn subnet(&self, id: Id) -> Option<&Subnet> {
        self.subnets.iter().chain(&self.folders).find(|s| s.id == id)
    }
}

/// What `load` found.
pub enum Loaded {
    Missing,
    /// Written by an older version of the CLI; needs a fresh sync.
    Outdated,
    Ok(Snapshot),
}

fn path(server: &str) -> Result<PathBuf> {
    validate_server_name(server)?;
    Ok(cache_root()?.join(server).join("snapshot.json"))
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn save(server: &str, snap: &Snapshot) -> Result<()> {
    write_private(&path(server)?, &serde_json::to_vec(snap)?)
}

pub fn load(server: &str) -> Result<Loaded> {
    let p = path(server)?;
    if !p.exists() {
        return Ok(Loaded::Missing);
    }
    let bytes = fs::read(&p).with_context(|| format!("reading {}", p.display()))?;
    match serde_json::from_slice::<Snapshot>(&bytes) {
        Ok(s) if s.version == VERSION => Ok(Loaded::Ok(s)),
        _ => Ok(Loaded::Outdated),
    }
}

/// Remove a server's cache (when its saved URL or app ID changes).
pub fn clear(server: &str) -> Result<()> {
    let p = path(server)?;
    match fs::remove_file(&p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("removing {}", p.display())),
    }
}
