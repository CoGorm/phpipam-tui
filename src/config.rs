//! Config, saved sessions, and the private-file helpers they share.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

/// `~/.config/phpipam/config.toml`: saved phpIPAM servers and the default one. No secrets live here.
///
/// Versions before 0.2 called these "sites" (`default_site`, `[sites.NAME]`). Those keys are
/// still read, and the file is rewritten with the new keys the first time it is loaded.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(default, alias = "default_site", skip_serializing_if = "Option::is_none")]
    pub default_server: Option<String>,
    #[serde(default, alias = "sites")]
    pub servers: BTreeMap<String, Server>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Server {
    pub url: String,
    pub app_id: String,
    pub username: String,
    /// Extra PEM CA certificate(s) to trust for this server, on top of the system trust store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_file: Option<PathBuf>,
}

/// A saved API token for one server. Stored under the local data directory with 0600 permissions.
#[derive(Debug, Clone, Serialize, Deserialize)]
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

/// Server names become file names, so keep them to a safe set of characters.
pub fn validate_server_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !ok {
        bail!("invalid server name {name:?}: use letters, digits, '-', '_' or '.', not starting with '.'");
    }
    Ok(())
}

/// The app ID is part of every API URL path.
pub fn validate_app_id(app_id: &str) -> Result<()> {
    if app_id.is_empty() || !app_id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) {
        bail!("invalid app ID {app_id:?}: phpIPAM app IDs are letters, digits, '-' and '_'");
    }
    Ok(())
}

/// Normalized base URL (no trailing slash). Only http and https are accepted.
pub fn normalize_url(url: &str) -> Result<String> {
    let url = url.trim().trim_end_matches('/');
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .with_context(|| format!("server URL {url:?} must start with https:// (or http://)"))?;
    if rest.is_empty() || rest.contains(['?', '#']) || rest.contains(char::is_whitespace) {
        bail!("server URL {url:?} should be phpIPAM's base URL, e.g. https://ipam.example.com");
    }
    Ok(url.to_owned())
}

impl Config {
    pub fn path() -> Result<PathBuf> {
        Ok(config_root()?.join("config.toml"))
    }

    pub fn load() -> Result<Self> {
        Self::load_from(&Self::path()?)
    }

    fn load_from(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let cfg: Self = toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        // Best effort: if the file can't be rewritten, the old keys keep working.
        if uses_old_keys(&text) && cfg.save_to(path).is_ok() {
            eprintln!("note: updated {} to the new `servers` keys (was `sites`)", path.display());
        }
        Ok(cfg)
    }

    pub fn save(&self) -> Result<()> {
        self.save_to(&Self::path()?)
    }

    fn save_to(&self, path: &Path) -> Result<()> {
        write_private(path, toml::to_string_pretty(self)?.as_bytes())
    }

    /// Pick a server: `--server` / `PHPIPAM_SERVER`, then the default, then the only configured server.
    pub fn resolve_server(&self, explicit: Option<&str>) -> Result<(String, Server)> {
        let name = explicit
            .map(str::to_owned)
            .or_else(|| self.default_server.clone())
            .or_else(|| (self.servers.len() == 1).then(|| self.servers.keys().next().cloned()).flatten());
        let Some(name) = name else {
            bail!("no server selected; pass --server or run `phpipam login <NAME>` first");
        };
        let server = self
            .servers
            .get(&name)
            .with_context(|| format!("unknown server `{name}` (see `phpipam servers list`)"))?
            .clone();
        Ok((name, server))
    }
}

/// Whether a config file still has the pre-0.2 `sites` / `default_site` keys.
fn uses_old_keys(text: &str) -> bool {
    toml::from_str::<toml::Table>(text).is_ok_and(|t| t.contains_key("sites") || t.contains_key("default_site"))
}

fn session_path(server: &str) -> Result<PathBuf> {
    validate_server_name(server)?;
    Ok(data_root()?.join("sessions").join(format!("{server}.json")))
}

pub fn save_session(server: &str, session: &Session) -> Result<()> {
    write_private(&session_path(server)?, &serde_json::to_vec_pretty(session)?)
}

pub fn load_session(server: &str) -> Result<Option<Session>> {
    let path = session_path(server)?;
    if !path.exists() {
        return Ok(None);
    }
    let bytes = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    Ok(Some(serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))?))
}

/// Delete the saved token. Returns whether there was one.
pub fn remove_session(server: &str) -> Result<bool> {
    let path = session_path(server)?;
    match fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e).with_context(|| format!("removing {}", path.display())),
    }
}

/// Write a file readable only by the current user, atomically.
///
/// The temp file is created with mode 0600 from the start (no window where a token sits in a
/// world-readable file), and the parent directory is created 0700. A crash mid-write leaves the
/// old file in place rather than a truncated one.
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("path has no parent directory")?;
    create_private_dir(dir)?;
    let mut tmp = tempfile_in(dir)?;
    tmp.1.write_all(bytes).with_context(|| format!("writing {}", tmp.0.display()))?;
    tmp.1.sync_all().ok();
    drop(tmp.1);
    fs::rename(&tmp.0, path).with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

fn create_private_dir(dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir).with_context(|| format!("creating {}", dir.display()))
}

fn tempfile_in(dir: &Path) -> Result<(PathBuf, fs::File)> {
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    for n in 0..100u32 {
        let p = dir.join(format!(".tmp-{}-{n}", std::process::id()));
        match opts.open(&p) {
            Ok(f) => return Ok((p, f)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("creating {}", p.display())),
        }
    }
    bail!("could not create a temp file in {}", dir.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_names_cannot_escape_the_data_dir() {
        for bad in ["", "../x", "a/b", ".hidden", "a\\b", "a b", "..", "x\0"] {
            assert!(validate_server_name(bad).is_err(), "{bad:?} should be rejected");
        }
        for good in ["lab", "prod-eu", "server_2", "ipam.example.com"] {
            validate_server_name(good).unwrap();
        }
    }

    #[test]
    fn app_id_is_path_safe() {
        assert!(validate_app_id("tui").is_ok());
        assert!(validate_app_id("../user").is_err());
        assert!(validate_app_id("a?b").is_err());
    }

    #[test]
    fn urls_are_normalized() {
        assert_eq!(normalize_url("https://ipam.example.com/").unwrap(), "https://ipam.example.com");
        assert_eq!(normalize_url(" http://10.0.0.5/phpipam ").unwrap(), "http://10.0.0.5/phpipam");
        assert!(normalize_url("ipam.example.com").is_err());
        assert!(normalize_url("https://").is_err());
        assert!(normalize_url("https://x/?a=1").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn private_files_are_0600_and_dirs_0700() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("nested/sessions/lab.json");
        write_private(&p, b"one").unwrap();
        write_private(&p, b"two").unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"two");
        assert_eq!(fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::metadata(p.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
        // no temp files left behind
        assert_eq!(fs::read_dir(p.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn old_site_configs_are_migrated_to_servers() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.toml");
        // A config written before the rename (and before ca_file existed).
        let old = "default_site = \"lab\"\n[sites.lab]\nurl = \"https://x\"\napp_id = \"tui\"\nusername = \"admin\"\n";
        fs::write(&p, old).unwrap();
        let cfg = Config::load_from(&p).unwrap();
        assert_eq!(cfg.default_server.as_deref(), Some("lab"));
        assert_eq!(cfg.servers["lab"].url, "https://x");
        assert_eq!(cfg.servers["lab"].ca_file, None);

        let rewritten = fs::read_to_string(&p).unwrap();
        assert!(!uses_old_keys(&rewritten), "{rewritten}");
        assert!(rewritten.contains("[servers.lab]"), "{rewritten}");
        assert_eq!(Config::load_from(&p).unwrap().servers["lab"].url, "https://x");
    }
}
