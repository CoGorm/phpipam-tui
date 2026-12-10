//! Signing in and syncing the cache, shared by the CLI commands and the TUI.
//!
//! Nothing here prints: callers decide how to report results.

use crate::api::{ApiError, Client};
use crate::cache::{self, Snapshot};
use crate::config::{self, Config, Server, Session};
use crate::model::{Address, Subnet};
use anyhow::{Result, bail};

/// What [`sign_in`] did besides saving the token.
#[derive(Debug, PartialEq)]
pub struct SignedIn {
    /// Token expiry as phpIPAM reported it (server time), or empty.
    pub expires: String,
    /// The server's URL or app ID changed, so its old cache was removed.
    pub cache_cleared: bool,
}

/// Sign in to `server` with `password`, then save it as `name` (making it the default server if
/// there is none yet) along with the new session token.
pub fn sign_in(name: &str, server: Server, password: &str) -> Result<SignedIn> {
    config::validate_server_name(name)?;
    config::validate_app_id(&server.app_id)?;
    if password.is_empty() {
        bail!("empty password");
    }
    let (token, expires) = Client::new(&server)?.login(&server.username, password)?;

    let mut cfg = Config::load()?;
    // A saved server whose URL or app ID changed must not keep the old server's data.
    let cache_cleared = cfg.servers.get(name).is_some_and(|old| old.url != server.url || old.app_id != server.app_id);
    if cache_cleared {
        cache::clear(name)?;
    }
    cfg.servers.insert(name.to_owned(), server);
    if cfg.default_server.is_none() {
        cfg.default_server = Some(name.to_owned());
    }
    cfg.save()?;
    config::save_session(name, &Session { token, expires: expires.clone() })?;
    Ok(SignedIn { expires, cache_cleared })
}

/// Download everything the cache holds from the server.
pub fn fetch(client: &Client) -> Result<Snapshot> {
    let subnets: Vec<Subnet> = client.list("subnets/")?;
    let addresses = fetch_addresses(client, &subnets)?;
    Ok(Snapshot {
        version: cache::VERSION,
        synced_at: cache::now(),
        sections: client.list("sections/")?,
        folders: client.list("folders/")?,
        vlans: client.list("vlan/")?,
        locations: client.list("tools/locations/")?,
        tags: client.list("addresses/tags/")?,
        addresses,
        subnets,
    })
}

/// All addresses in one request. Servers whose API can't list every address at once (older
/// phpIPAM releases answer 400) get one request per subnet instead.
fn fetch_addresses(client: &Client, subnets: &[Subnet]) -> Result<Vec<Address>> {
    match client.list("addresses/") {
        Ok(all) => Ok(all),
        Err(e) if e.downcast_ref::<ApiError>().is_some_and(|a| a.status == 400) => {
            let mut all = Vec::new();
            for s in subnets {
                all.extend(client.list::<Address>(&format!("subnets/{}/addresses/", s.id))?);
            }
            Ok(all)
        }
        Err(e) => Err(e),
    }
}

/// Fetch and save the cache for a signed-in server.
pub fn sync(name: &str, client: &Client) -> Result<Snapshot> {
    let snap = fetch(client)?;
    cache::save(name, &snap)?;
    Ok(snap)
}
