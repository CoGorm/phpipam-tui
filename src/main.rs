mod api;
mod cache;
mod config;
mod model;
mod output;
mod readonly;
mod tui;

use anyhow::{Context, Result, bail};
use api::Client;
use cache::{Loaded, Snapshot};
use clap::{Parser, Subcommand};
use config::{Config, Server};
use model::{Address, Id, Location, Section, Subnet, Vlan};
use output::Table;
use serde::Serialize;
use std::{collections::HashMap, net::IpAddr, path::PathBuf, process::ExitCode};

#[derive(Parser)]
#[command(name = "phpipam", version, about = "phpIPAM from the terminal, with a local cache per server")]
struct Cli {
    /// Saved phpIPAM server to use (name from `phpipam servers list`). Defaults to the default
    /// server.
    #[arg(long, short, global = true, env = "PHPIPAM_SERVER", alias = "site")]
    server: Option<String>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Sign in to a phpIPAM server and save the session token
    ///
    /// The password comes from PHPIPAM_PASSWORD or a prompt, and is never saved.
    Login {
        /// Short name to save this phpIPAM server under, e.g. `prod` or `lab`
        name: String,
        /// Base URL, e.g. https://ipam.example.com (required the first time)
        #[arg(long)]
        url: Option<String>,
        /// phpIPAM API app ID (required the first time)
        #[arg(long)]
        app_id: Option<String>,
        /// Username (required the first time)
        #[arg(long = "user")]
        username: Option<String>,
        /// PEM file with the CA that signed the server's certificate, trusted on top of the
        /// system store (for internal CAs)
        #[arg(long)]
        ca_file: Option<PathBuf>,
    },
    /// Forget the saved token for a server
    Logout {
        /// Also revoke the token on the server. phpIPAM has one token per user, so this signs
        /// out every other API client using the same account.
        #[arg(long)]
        revoke: bool,
    },
    /// Work with saved phpIPAM servers
    #[command(alias = "sites")]
    Servers {
        #[command(subcommand)]
        action: ServersCmd,
    },
    /// Manage the local cache
    Cache {
        #[command(subcommand)]
        action: CacheCmd,
    },
    /// List phpIPAM locations (physical sites) from the local cache
    Locations {
        #[command(subcommand)]
        action: LocationsCmd,
    },
    /// Query subnets
    Subnets {
        #[command(subcommand)]
        action: SubnetsCmd,
    },
    /// Query IP addresses
    Ip {
        #[command(subcommand)]
        action: IpCmd,
    },
    /// Open the interactive TUI (same as running with no subcommand)
    Tui,
}

#[derive(Subcommand)]
enum ServersCmd {
    /// List configured servers with session and cache status
    List {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum CacheCmd {
    /// Download sections, subnets, folders, VLANs and locations for the server into the local cache
    Sync,
}

#[derive(Subcommand)]
enum LocationsCmd {
    /// List locations with how many cached subnets are at each
    List {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum SubnetsCmd {
    /// List subnets from the local cache
    List {
        /// Only subnets in this section (name, case-insensitive)
        #[arg(long)]
        section: Option<String>,
        /// Only subnets at this phpIPAM location (name, case-insensitive)
        #[arg(long)]
        location: Option<String>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum IpCmd {
    /// Find an IP address on the live API (not the cache)
    Find {
        addr: IpAddr,
        #[arg(long)]
        json: bool,
    },
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    // PHPIPAM_SITE is the pre-0.2 name of PHPIPAM_SERVER.
    let old_env = cli.server.is_none().then(|| std::env::var("PHPIPAM_SITE").ok()).flatten();
    let server = cli.server.as_deref().or(old_env.as_deref());
    match cli.command {
        None | Some(Command::Tui) => tui::run(),
        Some(Command::Login { name, url, app_id, username, ca_file }) => login(&name, url, app_id, username, ca_file),
        Some(Command::Logout { revoke }) => logout(server, revoke),
        Some(Command::Servers { action: ServersCmd::List { json } }) => servers_list(json),
        Some(Command::Cache { action: CacheCmd::Sync }) => cache_sync(server),
        Some(Command::Locations { action: LocationsCmd::List { json } }) => locations_list(server, json),
        Some(Command::Subnets { action: SubnetsCmd::List { section, location, json } }) => {
            subnets_list(server, section.as_deref(), location.as_deref(), json)
        }
        Some(Command::Ip { action: IpCmd::Find { addr, json } }) => ip_find(server, addr, json),
    }
}

/// The token saved for a server, or an error telling the user to log in.
fn session_token(server: &str) -> Result<String> {
    match config::load_session(server)? {
        Some(s) => Ok(s.token),
        None => bail!("not signed in to `{server}`; run `phpipam login {server}`"),
    }
}

/// Resolve the server and build a client with its saved token.
fn signed_in_client(server_flag: Option<&str>) -> Result<(String, Client)> {
    let (name, server) = Config::load()?.resolve_server(server_flag)?;
    let client = Client::with_token(&server, &session_token(&name)?)?;
    Ok((name, client))
}

/// Point at `phpipam login <server>` when the server rejects the saved token.
fn relogin_hint(err: anyhow::Error, server: &str) -> anyhow::Error {
    if api::ApiError::is_unauthorized(&err) {
        err.context(format!("the saved token for `{server}` is invalid or has expired; run `phpipam login {server}`"))
    } else {
        err
    }
}

fn load_snapshot(name: &str) -> Result<Snapshot> {
    match cache::load(name)? {
        Loaded::Ok(s) => Ok(s),
        Loaded::Missing => bail!("`{name}` has no cache yet; run `phpipam cache sync`"),
        Loaded::Outdated => bail!("the cache for `{name}` is from an older version; run `phpipam cache sync`"),
    }
}

fn login(
    name: &str,
    url: Option<String>,
    app_id: Option<String>,
    username: Option<String>,
    ca_file: Option<PathBuf>,
) -> Result<()> {
    config::validate_server_name(name)?;
    let mut cfg = Config::load()?;
    let existing = cfg.servers.get(name).cloned();
    let server = Server {
        url: config::normalize_url(
            &url.or(existing.as_ref().map(|s| s.url.clone())).context("--url is required for a new server")?,
        )?,
        app_id: app_id
            .or(existing.as_ref().map(|s| s.app_id.clone()))
            .context("--app-id is required for a new server")?,
        username: username
            .or(existing.as_ref().map(|s| s.username.clone()))
            .context("--user is required for a new server")?,
        ca_file: match ca_file {
            Some(p) => Some(std::path::absolute(&p).with_context(|| format!("resolving {}", p.display()))?),
            None => existing.as_ref().and_then(|s| s.ca_file.clone()),
        },
    };
    config::validate_app_id(&server.app_id)?;
    if server.url.starts_with("http://") {
        eprintln!("warning: {} is plain HTTP; your password and token will cross the network unencrypted", server.url);
    }

    let password = match std::env::var("PHPIPAM_PASSWORD") {
        Ok(p) => p,
        Err(_) => rpassword::prompt_password(format!("Password for {}@{}: ", server.username, server.url))
            .context("reading the password (set PHPIPAM_PASSWORD when there is no terminal)")?,
    };
    if password.is_empty() {
        bail!("empty password");
    }

    let (token, expires) = Client::new(&server)?.login(&server.username, &password)?;
    drop(password);

    // A saved server whose URL or app ID changed must not keep the old server's data.
    let moved = existing.as_ref().is_some_and(|old| old.url != server.url || old.app_id != server.app_id);
    if moved {
        cache::clear(name)?;
    }

    cfg.servers.insert(name.to_owned(), server);
    if cfg.default_server.is_none() {
        cfg.default_server = Some(name.to_owned());
    }
    cfg.save()?;
    config::save_session(name, &config::Session { token, expires: expires.clone() })?;

    let until = if expires.is_empty() { String::new() } else { format!(" (token expires {expires}, server time)") };
    println!("Signed in to `{name}`{until}.");
    if moved {
        println!("`{name}` now points at a different URL or app, so its cache was cleared; run `phpipam cache sync`.");
    }
    Ok(())
}

fn logout(server_flag: Option<&str>, revoke: bool) -> Result<()> {
    let (name, server) = Config::load()?.resolve_server(server_flag)?;
    if revoke {
        match config::load_session(&name)? {
            Some(s) => match Client::with_token(&server, &s.token)?.logout() {
                Ok(()) => {}
                // Already expired or revoked on the server: nothing left to revoke.
                Err(e) if e.downcast_ref::<api::ApiError>().is_some_and(|a| matches!(a.status, 401 | 403)) => {}
                // Keep the local token so the revoke can be retried.
                Err(e) => return Err(e.context("revoking the token on the server; the local token was kept")),
            },
            None => bail!("not signed in to `{name}`, nothing to revoke"),
        }
    }
    if config::remove_session(&name)? {
        println!("Signed out of `{name}`{}.", if revoke { " and revoked the token" } else { "" });
    } else {
        println!("Not signed in to `{name}`.");
    }
    Ok(())
}

#[derive(Serialize)]
struct ServerRow {
    name: String,
    url: String,
    app_id: String,
    user: String,
    default: bool,
    signed_in: bool,
    cache_synced_at: Option<u64>,
    cached_subnets: Option<usize>,
}

fn servers_list(json_out: bool) -> Result<()> {
    let cfg = Config::load()?;
    let mut rows = Vec::new();
    for (name, server) in &cfg.servers {
        let snap = match cache::load(name)? {
            Loaded::Ok(s) => Some(s),
            _ => None,
        };
        rows.push(ServerRow {
            name: name.clone(),
            url: server.url.clone(),
            app_id: server.app_id.clone(),
            user: server.username.clone(),
            default: cfg.default_server.as_deref() == Some(name.as_str()),
            signed_in: config::load_session(name)?.is_some(),
            cache_synced_at: snap.as_ref().map(|c| c.synced_at),
            cached_subnets: snap.as_ref().map(|c| c.subnets.len()),
        });
    }

    if json_out {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }
    if rows.is_empty() {
        println!("No servers configured. Run `phpipam login <NAME> --url ... --app-id ... --user ...`.");
        return Ok(());
    }
    let now = cache::now();
    let mut table = Table::new(&["SERVER", "URL", "USER", "DEFAULT", "SIGNED IN", "CACHE"]);
    for r in rows {
        let cache = match (r.cache_synced_at, r.cached_subnets) {
            (Some(ts), Some(n)) => format!("{n} subnets, synced {}", output::ago(ts, now)),
            _ => "never synced".to_owned(),
        };
        let default = if r.default { "*" } else { "" };
        let signed_in = if r.signed_in { "yes" } else { "no" };
        table.row(vec![r.name, r.url, r.user, default.into(), signed_in.into(), cache]);
    }
    table.print();
    Ok(())
}

fn cache_sync(server_flag: Option<&str>) -> Result<()> {
    let (name, client) = signed_in_client(server_flag)?;
    sync_into_cache(&name, &client).map_err(|e| relogin_hint(e, &name))
}

fn sync_into_cache(name: &str, client: &Client) -> Result<()> {
    let snap = Snapshot {
        version: cache::VERSION,
        synced_at: cache::now(),
        sections: client.list("sections/")?,
        subnets: client.list("subnets/")?,
        folders: client.list("folders/")?,
        vlans: client.list("vlan/")?,
        locations: client.list("tools/locations/")?,
    };
    cache::save(name, &snap)?;
    println!(
        "Synced `{name}`: {} sections, {} subnets, {} folders, {} VLANs, {} locations.",
        snap.sections.len(),
        snap.subnets.len(),
        snap.folders.len(),
        snap.vlans.len(),
        snap.locations.len()
    );
    Ok(())
}

#[derive(Debug, Serialize, PartialEq)]
struct SubnetRow {
    id: Id,
    subnet: String,
    section: String,
    /// 802.1Q VLAN number, not phpIPAM's internal VLAN row id.
    vlan: Option<Id>,
    vlan_name: Option<String>,
    master_subnet_id: Option<Id>,
    /// phpIPAM location name, empty when the subnet has none.
    location: String,
    description: String,
}

/// Subnet rows from the cache, optionally limited to one section and/or one location (by name,
/// any case).
fn subnet_rows(snap: &Snapshot, section: Option<&str>, location: Option<&str>) -> Result<Vec<SubnetRow>> {
    let at: Option<Vec<Id>> = location.map(|l| snap.location_ids(l)).transpose()?;
    let wanted: Option<Vec<Id>> = match section {
        None => None,
        Some(want) => {
            let ids: Vec<Id> =
                snap.sections.iter().filter(|s| s.name.eq_ignore_ascii_case(want)).map(|s| s.id).collect();
            if ids.is_empty() {
                let names: Vec<&str> = snap.sections.iter().map(|s| s.name.as_str()).collect();
                bail!("no section named {want:?}; sections are: {}", names.join(", "));
            }
            Some(ids)
        }
    };
    Ok(snap
        .subnets
        .iter()
        .filter(|sn| wanted.as_ref().is_none_or(|ids| ids.contains(&sn.section_id)))
        .filter(|sn| at.as_ref().is_none_or(|ids| sn.location.is_some_and(|l| ids.contains(&l))))
        .map(|sn| {
            let vlan: Option<&Vlan> = sn.vlan_id.and_then(|id| snap.vlan(id));
            SubnetRow {
                id: sn.id,
                subnet: sn.cidr(),
                section: snap.section(sn.section_id).map(|s| s.name.clone()).unwrap_or_default(),
                vlan: vlan.map(|v| v.number),
                vlan_name: vlan.map(|v| v.name.clone()),
                master_subnet_id: sn.master_subnet_id,
                location: sn.location.and_then(|id| snap.location(id)).map(|l| l.name.clone()).unwrap_or_default(),
                description: sn.description.clone(),
            }
        })
        .collect())
}

fn subnets_list(
    server_flag: Option<&str>,
    section: Option<&str>,
    location: Option<&str>,
    json_out: bool,
) -> Result<()> {
    let (name, _) = Config::load()?.resolve_server(server_flag)?;
    let snap = load_snapshot(&name)?;
    let rows = subnet_rows(&snap, section, location)?;

    if json_out {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }
    if rows.is_empty() {
        println!("No subnets found in the cache for `{name}`.");
        return Ok(());
    }
    let mut table = Table::new(&["ID", "SUBNET", "SECTION", "LOCATION", "VLAN", "DESCRIPTION"]);
    for r in rows {
        let vlan = r.vlan.map(|n| n.to_string()).unwrap_or_default();
        table.row(vec![r.id.to_string(), r.subnet, r.section, r.location, vlan, r.description]);
    }
    table.print();
    Ok(())
}

#[derive(Debug, Serialize, PartialEq)]
struct LocationRow {
    id: Id,
    name: String,
    address: String,
    description: String,
    /// Cached subnets whose location is this one.
    subnets: usize,
}

fn location_rows(snap: &Snapshot) -> Vec<LocationRow> {
    snap.locations
        .iter()
        .map(|l| LocationRow {
            id: l.id,
            name: l.name.clone(),
            address: l.address.clone(),
            description: l.description.clone(),
            subnets: snap.subnets.iter().filter(|s| s.location == Some(l.id)).count(),
        })
        .collect()
}

fn locations_list(server_flag: Option<&str>, json_out: bool) -> Result<()> {
    let (name, _) = Config::load()?.resolve_server(server_flag)?;
    let snap = load_snapshot(&name)?;
    let rows = location_rows(&snap);

    if json_out {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }
    if rows.is_empty() {
        println!("No locations in the cache for `{name}` (phpIPAM: Administration > Locations).");
        return Ok(());
    }
    let mut table = Table::new(&["ID", "LOCATION", "SUBNETS", "ADDRESS", "DESCRIPTION"]);
    for r in rows {
        table.row(vec![r.id.to_string(), r.name, r.subnets.to_string(), r.address, r.description]);
    }
    table.print();
    Ok(())
}

#[derive(Debug, Serialize, PartialEq)]
struct IpRow {
    ip: String,
    hostname: String,
    mac: String,
    description: String,
    subnet_id: Id,
    /// CIDR of the subnet the address is in, e.g. `10.10.1.0/24`.
    subnet: String,
    section: String,
    /// The address's own phpIPAM location, or else its subnet's.
    location: String,
}

/// Looks up subnets, sections and locations for `ip find`: the cache first, then the live API.
struct Lookup<'a> {
    client: &'a Client,
    snap: Option<Snapshot>,
    subnets: HashMap<Id, Option<Subnet>>,
    sections: HashMap<Id, Option<Section>>,
    locations: HashMap<Id, Option<Location>>,
}

impl Lookup<'_> {
    fn subnet(&mut self, id: Id) -> Result<Option<Subnet>> {
        if let Some(s) = self.snap.as_ref().and_then(|c| c.subnet(id)) {
            return Ok(Some(s.clone()));
        }
        if !self.subnets.contains_key(&id) {
            let s = self.client.get::<Subnet>(&format!("subnets/{id}/"))?;
            self.subnets.insert(id, s);
        }
        Ok(self.subnets[&id].clone())
    }

    fn section(&mut self, id: Id) -> Result<Option<Section>> {
        if let Some(s) = self.snap.as_ref().and_then(|c| c.section(id)) {
            return Ok(Some(s.clone()));
        }
        if !self.sections.contains_key(&id) {
            let s = self.client.get::<Section>(&format!("sections/{id}/"))?;
            self.sections.insert(id, s);
        }
        Ok(self.sections[&id].clone())
    }

    fn location(&mut self, id: Id) -> Result<Option<Location>> {
        if let Some(l) = self.snap.as_ref().and_then(|c| c.location(id)) {
            return Ok(Some(l.clone()));
        }
        if !self.locations.contains_key(&id) {
            let l = self.client.get::<Location>(&format!("tools/locations/{id}/"))?;
            self.locations.insert(id, l);
        }
        Ok(self.locations[&id].clone())
    }

    fn row(&mut self, a: Address) -> Result<IpRow> {
        let subnet = self.subnet(a.subnet_id)?;
        let section = match &subnet {
            Some(s) => self.section(s.section_id)?.map(|s| s.name).unwrap_or_default(),
            None => String::new(),
        };
        let location = match a.location.or(subnet.as_ref().and_then(|s| s.location)) {
            Some(id) => self.location(id)?.map(|l| l.name).unwrap_or_default(),
            None => String::new(),
        };
        Ok(IpRow {
            ip: a.ip,
            hostname: a.hostname,
            mac: a.mac,
            description: a.description,
            subnet_id: a.subnet_id,
            subnet: subnet.map(|s| s.cidr()).unwrap_or_default(),
            section,
            location,
        })
    }
}

fn ip_find(server_flag: Option<&str>, addr: IpAddr, json_out: bool) -> Result<()> {
    let (name, client) = signed_in_client(server_flag)?;
    find_ip(&name, &client, addr, json_out).map_err(|e| relogin_hint(e, &name))
}

fn find_ip(name: &str, client: &Client, addr: IpAddr, json_out: bool) -> Result<()> {
    // `addr` is a parsed IpAddr, so it is safe to put in the URL path.
    let hits: Vec<Address> = client.list(&format!("addresses/search/{addr}/"))?;
    let snap = match cache::load(name)? {
        Loaded::Ok(s) => Some(s),
        _ => None,
    };
    let mut lookup =
        Lookup { client, snap, subnets: HashMap::new(), sections: HashMap::new(), locations: HashMap::new() };
    let rows = hits.into_iter().map(|a| lookup.row(a)).collect::<Result<Vec<_>>>()?;

    if json_out {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }
    if rows.is_empty() {
        println!("{addr} not found in `{name}`.");
        return Ok(());
    }
    let mut table = Table::new(&["IP", "HOSTNAME", "SUBNET", "SECTION", "LOCATION", "MAC", "DESCRIPTION"]);
    for r in rows {
        table.row(vec![r.ip, r.hostname, r.subnet, r.section, r.location, r.mac, r.description]);
    }
    table.print();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::de::DeserializeOwned;

    fn data<T: DeserializeOwned>(name: &str) -> T {
        let text =
            std::fs::read_to_string(format!("{}/tests/fixtures/{name}.json", env!("CARGO_MANIFEST_DIR"))).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        serde_json::from_value(v["data"].clone()).unwrap()
    }

    /// Snapshot built from responses recorded from a real phpIPAM 1.9.3.
    fn snapshot() -> Snapshot {
        Snapshot {
            version: cache::VERSION,
            synced_at: 0,
            sections: data("sections"),
            subnets: data("subnets"),
            folders: data("folders"),
            vlans: data("vlans"),
            locations: data("locations"),
        }
    }

    #[test]
    fn recorded_responses_parse() {
        let s = snapshot();
        assert!(s.sections.len() >= 4);
        assert!(s.subnets.iter().all(|sn| !sn.is_folder));
        assert!(s.folders.iter().all(|f| f.is_folder));
        let _: Vec<Address> = data("search_hit");
        let _: Subnet = data("subnet_11");
    }

    #[test]
    fn vlan_column_shows_the_vlan_number_not_the_row_id() {
        let rows = subnet_rows(&snapshot(), Some("datacenter"), None).unwrap();
        let lan = rows.iter().find(|r| r.subnet == "10.10.1.0/24").unwrap();
        // vlanId 3 is the row for VLAN 110 "servers".
        assert_eq!(lan.vlan, Some(110));
        assert_eq!(lan.vlan_name.as_deref(), Some("servers"));
        assert_eq!(lan.section, "Datacenter");
        assert_eq!(lan.master_subnet_id, Some(7));
    }

    #[test]
    fn section_filter_rejects_unknown_names() {
        let err = subnet_rows(&snapshot(), Some("nope"), None).unwrap_err().to_string();
        assert!(err.contains("Datacenter"), "{err}");
    }

    #[test]
    fn ip_rows_show_subnet_range_and_section_from_cache() {
        let server =
            Server { url: "https://127.0.0.1:9".into(), app_id: "tui".into(), username: "x".into(), ca_file: None };
        let client = Client::with_token(&server, "unused").unwrap();
        let mut lookup = Lookup {
            client: &client,
            snap: Some(snapshot()),
            subnets: HashMap::new(),
            sections: HashMap::new(),
            locations: HashMap::new(),
        };
        let hits: Vec<Address> = data("search_hit");
        let rows: Vec<IpRow> = hits.into_iter().map(|a| lookup.row(a).unwrap()).collect();
        let subnets: Vec<(&str, &str)> = rows.iter().map(|r| (r.subnet.as_str(), r.section.as_str())).collect();
        assert!(subnets.contains(&("10.10.1.0/24", "Customers")));
        assert!(subnets.contains(&("10.10.1.0/24", "Datacenter")));

        // In the recorded data, the Customers hit has its own location (Branch Utrecht) and the
        // Datacenter hit has none, so it takes its subnet's (Amsterdam DC).
        let loc = |section: &str| rows.iter().find(|r| r.section == section).unwrap().location.clone();
        assert_eq!(loc("Customers"), "Branch Utrecht");
        assert_eq!(loc("Datacenter"), "Amsterdam DC");
    }

    #[test]
    fn subnets_filter_by_location() {
        let snap = snapshot();
        let ams = subnet_rows(&snap, None, Some("amsterdam dc")).unwrap();
        let mut cidrs: Vec<&str> = ams.iter().map(|r| r.subnet.as_str()).collect();
        cidrs.sort();
        assert_eq!(cidrs, ["10.10.0.0/16", "10.10.1.0/24", "2001:db8:10::/64"]);
        assert!(ams.iter().all(|r| r.location == "Amsterdam DC"));

        // Combined with a section filter.
        let branch = subnet_rows(&snap, Some("Branch Offices"), Some("Branch Utrecht")).unwrap();
        assert_eq!(branch.len(), 1);
        assert_eq!(branch[0].subnet, "10.20.0.0/24");
        assert!(subnet_rows(&snap, Some("Datacenter"), Some("Branch Utrecht")).unwrap().is_empty());

        // Subnets with no location still list, with an empty location.
        let all = subnet_rows(&snap, None, None).unwrap();
        assert_eq!(all.iter().find(|r| r.id == 2).unwrap().location, "");
    }

    #[test]
    fn unknown_location_lists_the_real_ones() {
        let err = subnet_rows(&snapshot(), None, Some("Rotterdam")).unwrap_err().to_string();
        assert!(err.contains("Amsterdam DC") && err.contains("Branch Utrecht"), "{err}");
    }

    #[test]
    fn location_rows_count_subnets() {
        let rows = location_rows(&snapshot());
        let count = |name: &str| rows.iter().find(|r| r.name == name).unwrap().subnets;
        assert_eq!(count("Amsterdam DC"), 3);
        assert_eq!(count("Branch Utrecht"), 1);
        assert_eq!(rows.iter().find(|r| r.name == "Amsterdam DC").unwrap().address, "Science Park 1");
    }

    #[test]
    fn single_subnet_get_has_location_as_bare_id() {
        // `subnets/{id}/` sends the location as an id; the list endpoint sends the object.
        let s: Subnet = data("subnet_11");
        assert_eq!(s.location, Some(1));
    }

    #[test]
    fn old_site_spellings_still_parse() {
        let cli = Cli::try_parse_from(["phpipam", "--site", "lab", "sites", "list"]).unwrap();
        assert_eq!(cli.server.as_deref(), Some("lab"));
        assert!(matches!(cli.command, Some(Command::Servers { .. })));
    }

    #[test]
    fn ip_find_rejects_non_addresses() {
        assert!(Cli::try_parse_from(["phpipam", "ip", "find", "../../user"]).is_err());
        assert!(Cli::try_parse_from(["phpipam", "ip", "find", "2001:db8:10::10"]).is_ok());
    }
}
