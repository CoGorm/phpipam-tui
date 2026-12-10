//! Per-server snapshot of sections, subnets, folders and VLANs, written by `phpipam cache sync`.

use crate::config::{cache_root, validate_server_name, write_private};
use crate::model::{Id, Location, Section, Subnet, Vlan};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

/// Bumped when the snapshot layout changes; older snapshots are ignored until the next sync.
pub const VERSION: u32 = 3;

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
    /// phpIPAM locations (physical sites). Subnets point at them through `Subnet::location`.
    #[serde(default)]
    pub locations: Vec<Location>,
}

impl Snapshot {
    pub fn section(&self, id: Id) -> Option<&Section> {
        self.sections.iter().find(|s| s.id == id)
    }

    pub fn vlan(&self, id: Id) -> Option<&Vlan> {
        self.vlans.iter().find(|v| v.id == id)
    }

    pub fn location(&self, id: Id) -> Option<&Location> {
        self.locations.iter().find(|l| l.id == id)
    }

    /// Ids of the locations whose name matches (any case), or an error listing the names.
    pub fn location_ids(&self, name: &str) -> anyhow::Result<Vec<Id>> {
        let ids: Vec<Id> = self.locations.iter().filter(|l| l.name.eq_ignore_ascii_case(name)).map(|l| l.id).collect();
        if ids.is_empty() {
            if self.locations.is_empty() {
                anyhow::bail!(
                    "no locations in the cache; add them in phpIPAM under Administration > Locations, then run `phpipam cache sync`"
                );
            }
            let names: Vec<&str> = self.locations.iter().map(|l| l.name.as_str()).collect();
            anyhow::bail!("no location named {name:?}; locations are: {}", names.join(", "));
        }
        Ok(ids)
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
