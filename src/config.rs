use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, path::PathBuf};

/// `~/.config/phpipam/config.toml`: sites and the default one. No secrets live here.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_site: Option<String>,
    #[serde(default)]
    pub sites: BTreeMap<String, Site>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Site {
    pub url: String,
    pub app_id: String,
    pub username: String,
}

/// A saved API token for one site. Stored under the local data directory with 0600 permissions.
#[derive(Debug, Serialize, Deserialize)]
pub struct Session {
    pub token: String,
    #[serde(default)]
    pub expires: String,
}

fn config_root() -> Result<PathBuf> {
    Ok(dirs::config_dir().context("no config directory on this system")?.join("phpipam"))
}

fn data_root() -> Result<PathBuf> {
    Ok(dirs::data_local_dir().context("no data directory on this system")?.join("phpipam"))
}

pub fn cache_root() -> Result<PathBuf> {
    Ok(dirs::cache_dir().context("no cache directory on this system")?.join("phpipam"))
}

impl Config {
    pub fn path() -> Result<PathBuf> {
        Ok(config_root()?.join("config.toml"))
    }

    pub fn load() -> Result<Self> {
        let path = Self::path()?;
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = fs::read_to_string(&path)?;
        toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    pub fn save(&self) -> Result<()> {
        let path = Self::path()?;
        fs::create_dir_all(path.parent().context("config path has no parent")?)?;
        fs::write(&path, toml::to_string_pretty(self)?)?;
        Ok(())
    }

    /// Pick a site: `--site` / `PHPIPAM_SITE`, then the default, then the only configured site.
    pub fn resolve_site(&self, explicit: Option<&str>) -> Result<(String, Site)> {
        let name = explicit
            .map(str::to_owned)
            .or_else(|| self.default_site.clone())
            .or_else(|| (self.sites.len() == 1).then(|| self.sites.keys().next().cloned()).flatten());
        let Some(name) = name else {
            bail!("no site selected; pass --site or run `phpipam login <NAME>` first");
        };
        let site = self
            .sites
            .get(&name)
            .with_context(|| format!("unknown site `{name}` (see `phpipam sites list`)"))?
            .clone();
        Ok((name, site))
    }
}

fn session_path(site: &str) -> Result<PathBuf> {
    Ok(data_root()?.join("sessions").join(format!("{site}.json")))
}

pub fn save_session(site: &str, session: &Session) -> Result<()> {
    let path = session_path(site)?;
    fs::create_dir_all(path.parent().context("session path has no parent")?)?;
    fs::write(&path, serde_json::to_vec_pretty(session)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

pub fn load_session(site: &str) -> Result<Option<Session>> {
    let path = session_path(site)?;
    if !path.exists() {
        return Ok(None);
    }
    let bytes = fs::read(&path)?;
    Ok(Some(serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))?))
}
