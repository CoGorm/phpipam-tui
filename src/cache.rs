use crate::config::cache_root;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{fs, path::PathBuf, time::{SystemTime, UNIX_EPOCH}};

/// Per-site snapshot of sections and subnets, written by `phpipam cache sync`.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Snapshot {
    /// Unix seconds when the snapshot was taken.
    pub synced_at: u64,
    pub sections: Vec<Value>,
    pub subnets: Vec<Value>,
}

fn path(site: &str) -> Result<PathBuf> {
    Ok(cache_root()?.join(site).join("snapshot.json"))
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn save(site: &str, snap: &Snapshot) -> Result<()> {
    let p = path(site)?;
    fs::create_dir_all(p.parent().context("cache path has no parent")?)?;
    fs::write(&p, serde_json::to_vec(snap)?)?;
    Ok(())
}

pub fn load(site: &str) -> Result<Option<Snapshot>> {
    let p = path(site)?;
    if !p.exists() {
        return Ok(None);
    }
    let bytes = fs::read(&p)?;
    Ok(Some(serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", p.display()))?))
}
