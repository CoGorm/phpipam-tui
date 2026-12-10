mod api;
mod cache;
mod config;
mod tui;

use anyhow::{bail, Context, Result};
use api::Client;
use clap::{Parser, Subcommand};
use config::{Config, Site};
use serde_json::{json, Value};
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "phpipam", version, about = "phpIPAM from the terminal, with a local cache per site")]
struct Cli {
    /// Site to use (name from `phpipam sites list`). Defaults to the default site.
    #[arg(long, short, global = true, env = "PHPIPAM_SITE")]
    site: Option<String>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Sign in to a phpIPAM site and save the session token
    Login {
        /// Name to give this site in the config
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
    },
    /// Work with configured sites
    Sites {
        #[command(subcommand)]
        action: SitesCmd,
    },
    /// Manage the local cache
    Cache {
        #[command(subcommand)]
        action: CacheCmd,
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
enum SitesCmd {
    /// List configured sites with session and cache status
    List {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum CacheCmd {
    /// Download sections and subnets for the site into the local cache
    Sync,
}

#[derive(Subcommand)]
enum SubnetsCmd {
    /// List subnets from the local cache
    List {
        /// Only subnets in this section (name, case-insensitive)
        #[arg(long)]
        section: Option<String>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum IpCmd {
    /// Find an IP address on the live API (not the cache)
    Find {
        addr: String,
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
    match cli.command {
        None | Some(Command::Tui) => tui::run(),
        Some(Command::Login { name, url, app_id, username }) => login(&name, url, app_id, username),
        Some(Command::Sites { action: SitesCmd::List { json } }) => sites_list(json),
        Some(Command::Cache { action: CacheCmd::Sync }) => cache_sync(cli.site.as_deref()),
        Some(Command::Subnets { action: SubnetsCmd::List { section, json } }) => {
            subnets_list(cli.site.as_deref(), section.as_deref(), json)
        }
        Some(Command::Ip { action: IpCmd::Find { addr, json } }) => ip_find(cli.site.as_deref(), &addr, json),
    }
}

/// The token saved for a site, or an error telling the user to log in.
fn session_token(site: &str) -> Result<String> {
    match config::load_session(site)? {
        Some(s) => Ok(s.token),
        None => bail!("not signed in to `{site}`; run `phpipam login {site}`"),
    }
}

fn login(name: &str, url: Option<String>, app_id: Option<String>, username: Option<String>) -> Result<()> {
    let mut cfg = Config::load()?;
    let existing = cfg.sites.get(name).cloned();
    let site = Site {
        url: url.or(existing.as_ref().map(|s| s.url.clone())).context("--url is required for a new site")?,
        app_id: app_id.or(existing.as_ref().map(|s| s.app_id.clone())).context("--app-id is required for a new site")?,
        username: username.or(existing.as_ref().map(|s| s.username.clone())).context("--user is required for a new site")?,
    };

    let password = match std::env::var("PHPIPAM_PASSWORD") {
        Ok(p) => p,
        Err(_) => rpassword::prompt_password(format!("Password for {}@{}: ", site.username, site.url))?,
    };

    let (token, expires) = api::login(&site, &password)?;
    config::save_session(name, &config::Session { token, expires: expires.clone() })?;

    cfg.sites.insert(name.to_owned(), site);
    if cfg.default_site.is_none() {
        cfg.default_site = Some(name.to_owned());
    }
    cfg.save()?;
    println!("Signed in to `{name}` (token expires {expires}).");
    Ok(())
}

fn sites_list(json_out: bool) -> Result<()> {
    let cfg = Config::load()?;
    let rows: Vec<Value> = cfg
        .sites
        .iter()
        .map(|(name, site)| {
            let signed_in = config::load_session(name).ok().flatten().is_some();
            let cache = cache::load(name).ok().flatten();
            json!({
                "name": name,
                "url": site.url,
                "app_id": site.app_id,
                "user": site.username,
                "default": cfg.default_site.as_deref() == Some(name.as_str()),
                "signed_in": signed_in,
                "cache_synced_at": cache.as_ref().map(|c| c.synced_at),
                "cached_subnets": cache.as_ref().map(|c| c.subnets.len()),
            })
        })
        .collect();

    if json_out {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }
    if rows.is_empty() {
        println!("No sites configured. Run `phpipam login <NAME> --url ... --app-id ... --user ...`.");
        return Ok(());
    }
    let mut table = Table::new(&["SITE", "URL", "USER", "DEFAULT", "SIGNED IN", "CACHE"]);
    for r in &rows {
        let cache = match r["cache_synced_at"].as_u64() {
            Some(ts) => format!("{} subnets, synced {}", r["cached_subnets"], ts),
            None => "never synced".to_owned(),
        };
        table.row(vec![
            str_of(&r["name"]),
            str_of(&r["url"]),
            str_of(&r["user"]),
            if r["default"].as_bool() == Some(true) { "*".into() } else { String::new() },
            if r["signed_in"].as_bool() == Some(true) { "yes".into() } else { "no".into() },
            cache,
        ]);
    }
    table.print();
    Ok(())
}

fn cache_sync(site_flag: Option<&str>) -> Result<()> {
    let cfg = Config::load()?;
    let (name, site) = cfg.resolve_site(site_flag)?;
    let client = Client::new(&site, &session_token(&name)?);

    let sections = client.list("sections/")?;
    let subnets = client.list("subnets/")?;
    let snap = cache::Snapshot { synced_at: cache::now(), sections, subnets };
    cache::save(&name, &snap)?;
    println!("Synced `{name}`: {} sections, {} subnets.", snap.sections.len(), snap.subnets.len());
    Ok(())
}

fn subnets_list(site_flag: Option<&str>, section: Option<&str>, json_out: bool) -> Result<()> {
    let cfg = Config::load()?;
    let (name, _) = cfg.resolve_site(site_flag)?;
    let snap = cache::load(&name)?.with_context(|| format!("`{name}` has no cache yet; run `phpipam cache sync`"))?;

    let section_names: Vec<(String, String)> = snap
        .sections
        .iter()
        .map(|s| (str_of(&s["id"]), str_of(&s["name"])))
        .collect();
    let section_name_of = |id: &str| -> String {
        section_names.iter().find(|(sid, _)| sid == id).map(|(_, n)| n.clone()).unwrap_or_default()
    };

    let wanted = section.map(|s| s.to_lowercase());
    let rows: Vec<Value> = snap
        .subnets
        .iter()
        .filter_map(|sn| {
            let sec_id = str_of(&sn["sectionId"]);
            let sec_name = section_name_of(&sec_id);
            if let Some(w) = &wanted {
                if sec_name.to_lowercase() != *w {
                    return None;
                }
            }
            let cidr = format!("{}/{}", str_of(&sn["subnet"]), str_of(&sn["mask"]));
            Some(json!({
                "id": str_of(&sn["id"]),
                "subnet": cidr,
                "section": sec_name,
                "vlan_id": str_of(&sn["vlanId"]),
                "description": str_of(&sn["description"]),
            }))
        })
        .collect();

    if json_out {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }
    if rows.is_empty() {
        println!("No subnets found in the cache for `{name}`.");
        return Ok(());
    }
    let mut table = Table::new(&["ID", "SUBNET", "SECTION", "VLAN", "DESCRIPTION"]);
    for r in &rows {
        table.row(vec![str_of(&r["id"]), str_of(&r["subnet"]), str_of(&r["section"]), str_of(&r["vlan_id"]), str_of(&r["description"])]);
    }
    table.print();
    Ok(())
}

fn ip_find(site_flag: Option<&str>, addr: &str, json_out: bool) -> Result<()> {
    let cfg = Config::load()?;
    let (name, site) = cfg.resolve_site(site_flag)?;
    let client = Client::new(&site, &session_token(&name)?);
    let hits = client.list(&format!("addresses/search/{addr}/"))?;

    if json_out {
        println!("{}", serde_json::to_string_pretty(&hits)?);
        return Ok(());
    }
    if hits.is_empty() {
        println!("{addr} not found in `{name}`.");
        return Ok(());
    }
    let mut table = Table::new(&["IP", "HOSTNAME", "SUBNET ID", "MAC", "DESCRIPTION"]);
    for h in &hits {
        table.row(vec![str_of(&h["ip"]), str_of(&h["hostname"]), str_of(&h["subnetId"]), str_of(&h["mac"]), str_of(&h["description"])]);
    }
    table.print();
    Ok(())
}

/// JSON value as display text: strings as-is, numbers and bools stringified, null as empty.
fn str_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Column-aligned plain text table for terminal output.
struct Table {
    header: Vec<String>,
    rows: Vec<Vec<String>>,
}

impl Table {
    fn new(header: &[&str]) -> Self {
        Self { header: header.iter().map(|s| s.to_string()).collect(), rows: Vec::new() }
    }

    fn row(&mut self, cells: Vec<String>) {
        self.rows.push(cells);
    }

    fn print(&self) {
        let mut widths: Vec<usize> = self.header.iter().map(|h| h.len()).collect();
        for r in &self.rows {
            for (i, c) in r.iter().enumerate() {
                widths[i] = widths[i].max(c.chars().count());
            }
        }
        let line = |cells: &[String]| {
            let joined: Vec<String> = cells
                .iter()
                .enumerate()
                .map(|(i, c)| format!("{:<w$}", c, w = widths[i]))
                .collect();
            println!("{}", joined.join("  ").trim_end());
        };
        line(&self.header);
        for r in &self.rows {
            line(r);
        }
    }
}
