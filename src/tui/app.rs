//! TUI state and key handling. Nothing here draws or touches the network: keys come in through
//! [`App::on_key`], finished background work through [`App::on_done`], and both return the
//! [`Job`]s to start. That keeps the whole flow testable.
//!
//! Read-only by design: the only requests jobs make are the sign-in POST and GETs (see
//! [`crate::sync`]). Signing out here only forgets the local token; it never revokes it.

use super::input::Input;
use super::tree::{self, Index, Kind, Row, Stats, Tree};
use crate::cache::{self, Loaded, Snapshot};
use crate::config::{self, Config, Server, Session};
use crate::model::Id;
use crate::sync::SignedIn;
use anyhow::{Context, Result, bail};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::widgets::{ListState, TableState};
use std::collections::HashSet;

/// Work to run off the UI thread.
#[derive(Debug, Clone, PartialEq)]
pub enum Job {
    SignIn { name: String, server: Server, password: String },
    Sync { name: String },
}

/// A finished [`Job`].
#[derive(Debug)]
pub enum Done {
    SignedIn {
        name: String,
        result: Result<SignedIn, String>,
    },
    /// `unauthorized` means phpIPAM rejected the saved token (expired or revoked).
    Synced {
        name: String,
        result: Result<Snapshot, String>,
        unauthorized: bool,
    },
}

/// Where the TUI reads and forgets saved servers, tokens and caches. [`Disk`] is the real one.
pub trait Store {
    fn entries(&self) -> Result<Vec<Entry>>;
    fn snapshot(&self, name: &str) -> Result<Loaded>;
    fn clear_cache(&self, name: &str) -> Result<()>;
    fn forget_token(&self, name: &str) -> Result<bool>;
}

/// The config, sessions and caches the CLI uses.
pub struct Disk;

impl Store for Disk {
    fn entries(&self) -> Result<Vec<Entry>> {
        let cfg = Config::load()?;
        let mut out = Vec::new();
        for (name, server) in &cfg.servers {
            let cache = match cache::load(name)? {
                Loaded::Missing => CacheInfo::Missing,
                Loaded::Outdated => CacheInfo::Outdated,
                Loaded::Ok(s) => CacheInfo::Ok {
                    synced_at: s.synced_at,
                    subnets: s.subnets.len(),
                    addresses: s.addresses.len(),
                    bytes: cache::size(name).unwrap_or(0),
                },
            };
            out.push(Entry {
                name: name.clone(),
                server: server.clone(),
                session: config::load_session(name)?,
                cache,
                default: cfg.default_server.as_deref() == Some(name.as_str()),
            });
        }
        Ok(out)
    }

    fn snapshot(&self, name: &str) -> Result<Loaded> {
        cache::load(name)
    }

    fn clear_cache(&self, name: &str) -> Result<()> {
        cache::clear(name)
    }

    fn forget_token(&self, name: &str) -> Result<bool> {
        config::remove_session(name)
    }
}

/// A saved server as the picker shows it.
#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub server: Server,
    pub session: Option<Session>,
    pub cache: CacheInfo,
    pub default: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CacheInfo {
    Missing,
    Outdated,
    Ok { synced_at: u64, subnets: usize, addresses: usize, bytes: u64 },
}

#[derive(Debug, Clone, PartialEq)]
pub enum FormKind {
    /// Sign in again to a saved server.
    SignIn(String),
    /// Add a new server.
    Add,
}

#[derive(Debug, Clone)]
pub struct Field {
    pub label: &'static str,
    pub input: Input,
    pub secret: bool,
    pub hint: &'static str,
}

#[derive(Debug, Clone)]
pub struct Form {
    pub kind: FormKind,
    pub fields: Vec<Field>,
    pub focus: usize,
    pub error: Option<String>,
}

impl Form {
    fn sign_in(e: &Entry) -> Self {
        Self {
            kind: FormKind::SignIn(e.name.clone()),
            fields: vec![field("Username", &e.server.username, false, ""), field("Password", "", true, "")],
            focus: 1,
            error: None,
        }
    }

    fn add() -> Self {
        Self {
            kind: FormKind::Add,
            fields: vec![
                field("Name", "", false, "short name, e.g. lab or prod"),
                field("URL", "https://", false, "phpIPAM base URL"),
                field("App ID", "", false, "Administration > API"),
                field("Username", "", false, ""),
                field("CA file", "", false, "optional PEM for an internal CA"),
                field("Password", "", true, ""),
            ],
            focus: 0,
            error: None,
        }
    }

    pub fn value(&self, label: &str) -> &str {
        self.fields.iter().find(|f| f.label == label).map_or("", |f| f.input.value.trim())
    }

    fn password(&self) -> &str {
        // Not trimmed: spaces can be part of a password.
        self.fields.iter().find(|f| f.secret).map_or("", |f| f.input.value.as_str())
    }
}

fn field(label: &'static str, value: &str, secret: bool, hint: &'static str) -> Field {
    Field { label, input: Input::new(value), secret, hint }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Focus {
    Tree,
    Pane,
}

pub enum Pane {
    Dashboard { hot: TableState },
    Subnet { id: Id, rows: Vec<Row>, table: TableState },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Hit {
    Subnet(Id),
    Address(usize),
}

pub struct Find {
    pub input: Input,
    /// Typing into the query (as opposed to moving through the results).
    pub editing: bool,
    pub hits: Vec<Hit>,
    pub table: TableState,
}

/// The main screen for one open server.
pub struct View {
    pub name: String,
    pub server: Server,
    pub snap: Snapshot,
    pub index: Index,
    pub tree: Tree,
    pub expanded: HashSet<String>,
    pub visible: Vec<usize>,
    pub tree_state: ListState,
    pub focus: Focus,
    pub pane: Pane,
    pub stats: Stats,
    pub find: Option<Find>,
}

const MAX_HITS: usize = 500;

impl View {
    pub fn new(name: &str, server: Server, snap: Snapshot) -> Self {
        let index = Index::new(&snap);
        let tree = Tree::build(name, &snap);
        let mut expanded: HashSet<String> = HashSet::new();
        for n in &tree.nodes {
            if matches!(n.kind, Kind::Server | Kind::Location(_)) {
                expanded.insert(n.key.clone());
            }
        }
        let visible = tree.visible(&expanded);
        let stats = Stats::new(&snap, &index, &tree.subnets_under(&snap, 0));
        let mut v = Self {
            name: name.to_owned(),
            server,
            snap,
            index,
            tree,
            expanded,
            visible,
            tree_state: ListState::default().with_selected(Some(0)),
            focus: Focus::Tree,
            pane: Pane::Dashboard { hot: TableState::default() },
            stats,
            find: None,
        };
        v.reset_hot();
        v
    }

    /// Swap in a freshly synced snapshot, keeping what is expanded and selected.
    fn replace(&mut self, snap: Snapshot) {
        let key = self.selected_node().map(|i| self.tree.nodes[i].key.clone());
        let open = match &self.pane {
            Pane::Subnet { id, table, .. } => Some((*id, table.selected())),
            Pane::Dashboard { .. } => None,
        };
        self.index = Index::new(&snap);
        self.tree = Tree::build(&self.name, &snap);
        self.snap = snap;
        self.visible = self.tree.visible(&self.expanded);
        let sel = key.and_then(|k| self.visible.iter().position(|&i| self.tree.nodes[i].key == k)).unwrap_or(0);
        self.tree_state.select(Some(sel));
        self.pane = Pane::Dashboard { hot: TableState::default() };
        if let Some((id, row)) = open
            && self.snap.subnet(id).is_some()
        {
            let rows = tree::address_rows(&self.snap, &self.index, id);
            let row = row.map(|r| r.min(rows.len().saturating_sub(1)));
            self.pane = Pane::Subnet { id, rows, table: TableState::default().with_selected(row.or(Some(0))) };
        }
        self.refresh_stats();
        if let Some(f) = &mut self.find {
            f.hits = search(&self.snap, &f.input.value);
            f.table.select((!f.hits.is_empty()).then_some(0));
        }
    }

    pub fn selected_node(&self) -> Option<usize> {
        self.tree_state.selected().and_then(|s| self.visible.get(s).copied())
    }

    /// The tree node the dashboard describes.
    pub fn scope(&self) -> usize {
        self.selected_node().unwrap_or(0)
    }

    fn refresh_stats(&mut self) {
        let ids = self.tree.subnets_under(&self.snap, self.scope());
        self.stats = Stats::new(&self.snap, &self.index, &ids);
        if matches!(self.pane, Pane::Dashboard { .. }) {
            self.reset_hot();
        }
    }

    fn reset_hot(&mut self) {
        let sel = (!self.stats.hot.is_empty()).then_some(0);
        self.pane = Pane::Dashboard { hot: TableState::default().with_selected(sel) };
    }

    fn select_row(&mut self, row: usize) {
        let row = row.min(self.visible.len().saturating_sub(1));
        if self.tree_state.selected() == Some(row) {
            return;
        }
        self.tree_state.select(Some(row));
        self.after_tree_move();
    }

    /// The pane follows the tree: an open address table switches to the newly selected subnet,
    /// and anything else shows the dashboard for the new selection.
    fn after_tree_move(&mut self) {
        let subnet = self.selected_subnet();
        match (&self.pane, subnet) {
            (Pane::Subnet { .. }, Some(id)) => self.show_subnet(id, None),
            _ => {
                self.pane = Pane::Dashboard { hot: TableState::default() };
                self.refresh_stats();
            }
        }
    }

    /// The selected node, if it is a real subnet (not a folder).
    fn selected_subnet(&self) -> Option<Id> {
        match self.tree.nodes[self.selected_node()?].kind {
            Kind::Subnet(id) if self.snap.subnet(id).is_some_and(|s| !s.is_folder) => Some(id),
            _ => None,
        }
    }

    fn show_subnet(&mut self, id: Id, address: Option<usize>) {
        let rows = tree::address_rows(&self.snap, &self.index, id);
        let sel = address.and_then(|a| rows.iter().position(|r| *r == Row::Address(a))).or(Some(0));
        self.pane = Pane::Subnet { id, rows, table: TableState::default().with_selected(sel) };
    }

    /// Open a subnet's address table from anywhere: reveal it in the tree and focus the table.
    pub fn open_subnet(&mut self, id: Id, address: Option<usize>) {
        if let Some(node) = self.tree.find_subnet(id) {
            for k in self.tree.ancestor_keys(node) {
                self.expanded.insert(k);
            }
            self.visible = self.tree.visible(&self.expanded);
            if let Some(row) = self.visible.iter().position(|&i| i == node) {
                self.tree_state.select(Some(row));
            }
        }
        self.show_subnet(id, address);
        self.focus = Focus::Pane;
        self.find = None;
    }

    fn toggle(&mut self, node: usize, open: Option<bool>) {
        let key = self.tree.nodes[node].key.clone();
        let is_open = self.expanded.contains(&key);
        match open.unwrap_or(!is_open) {
            true => self.expanded.insert(key),
            false => self.expanded.remove(&key),
        };
        self.visible = self.tree.visible(&self.expanded);
        let row = self.visible.iter().position(|&i| i == node).unwrap_or(0);
        self.tree_state.select(Some(row));
    }

    fn tree_key(&mut self, key: KeyEvent) {
        let sel = self.tree_state.selected().unwrap_or(0);
        let Some(node) = self.selected_node() else { return };
        let has_kids = !self.tree.nodes[node].children.is_empty();
        let open = self.expanded.contains(&self.tree.nodes[node].key);
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => self.select_row(sel + 1),
            KeyCode::Up | KeyCode::Char('k') => self.select_row(sel.saturating_sub(1)),
            KeyCode::PageDown => self.select_row(sel + 10),
            KeyCode::PageUp => self.select_row(sel.saturating_sub(10)),
            KeyCode::Home | KeyCode::Char('g') => self.select_row(0),
            KeyCode::End | KeyCode::Char('G') => self.select_row(usize::MAX),
            KeyCode::Right | KeyCode::Char('l') if has_kids && !open => self.toggle(node, Some(true)),
            KeyCode::Right | KeyCode::Char('l') if has_kids => self.select_row(sel + 1),
            KeyCode::Left | KeyCode::Char('h') if has_kids && open => self.toggle(node, Some(false)),
            KeyCode::Left | KeyCode::Char('h') => {
                if let Some(p) = self.tree.nodes[node].parent
                    && let Some(row) = self.visible.iter().position(|&i| i == p)
                {
                    self.select_row(row);
                }
            }
            KeyCode::Char(' ') if has_kids => self.toggle(node, None),
            KeyCode::Enter => match self.selected_subnet() {
                Some(id) => self.open_subnet(id, None),
                None if has_kids => self.toggle(node, None),
                None => {}
            },
            _ => {}
        }
    }

    fn pane_key(&mut self, key: KeyEvent) {
        let (state, len) = match &mut self.pane {
            Pane::Dashboard { hot } => (hot, self.stats.hot.len()),
            Pane::Subnet { table, rows, .. } => (table, rows.len()),
        };
        if move_in(state, len, key.code) {
            return;
        }
        if key.code == KeyCode::Enter
            && let Pane::Dashboard { hot } = &self.pane
            && let Some(&(id, _)) = hot.selected().and_then(|i| self.stats.hot.get(i))
        {
            self.open_subnet(id, None);
        }
    }

    fn find_key(&mut self, key: KeyEvent) {
        let Some(f) = &mut self.find else { return };
        if f.editing {
            match key.code {
                KeyCode::Esc => self.find = None,
                KeyCode::Enter | KeyCode::Tab if !f.hits.is_empty() => f.editing = false,
                KeyCode::Enter | KeyCode::Tab => {}
                KeyCode::Down | KeyCode::Up | KeyCode::PageDown | KeyCode::PageUp => {
                    move_in(&mut f.table, f.hits.len(), key.code);
                }
                _ => {
                    if f.input.handle(key) {
                        f.hits = search(&self.snap, &f.input.value);
                        f.table.select((!f.hits.is_empty()).then_some(0));
                    }
                }
            }
            return;
        }
        if move_in(&mut f.table, f.hits.len(), key.code) {
            return;
        }
        match key.code {
            KeyCode::Esc => self.find = None,
            KeyCode::Char('/') | KeyCode::Tab => f.editing = true,
            KeyCode::Enter => match f.table.selected().and_then(|i| f.hits.get(i)).cloned() {
                Some(Hit::Subnet(id)) => self.open_subnet(id, None),
                Some(Hit::Address(a)) => {
                    let id = self.snap.addresses[a].subnet_id;
                    self.open_subnet(id, Some(a));
                }
                None => {}
            },
            _ => {}
        }
    }
}

/// j/k, arrows, page and home/end keys for a table. Returns whether the key moved.
fn move_in(state: &mut TableState, len: usize, code: KeyCode) -> bool {
    if len == 0 {
        return matches!(code, KeyCode::Down | KeyCode::Up | KeyCode::Char('j' | 'k'));
    }
    let cur = state.selected().unwrap_or(0);
    let next = match code {
        KeyCode::Down | KeyCode::Char('j') => cur + 1,
        KeyCode::Up | KeyCode::Char('k') => cur.saturating_sub(1),
        KeyCode::PageDown => cur + 15,
        KeyCode::PageUp => cur.saturating_sub(15),
        KeyCode::Home | KeyCode::Char('g') => 0,
        KeyCode::End | KeyCode::Char('G') => len - 1,
        _ => return false,
    };
    state.select(Some(next.min(len - 1)));
    true
}

/// Subnets and addresses matching a query: subnet range or description; address IP, hostname,
/// MAC, owner or description. Case-insensitive substring match.
pub fn search(snap: &Snapshot, query: &str) -> Vec<Hit> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let has = |s: &str| s.to_lowercase().contains(&q);
    let mut subnets: Vec<&crate::model::Subnet> =
        snap.subnets.iter().filter(|s| has(&s.cidr()) || has(&s.description)).collect();
    subnets.sort_by_key(|s| (tree::ip_key(&s.subnet), s.mask));
    let mut addrs: Vec<usize> = (0..snap.addresses.len())
        .filter(|&i| {
            let a = &snap.addresses[i];
            has(&a.ip) || has(&a.hostname) || has(&a.mac) || has(&a.owner) || has(&a.description)
        })
        .collect();
    addrs.sort_by_key(|&i| (tree::ip_key(&snap.addresses[i].ip), snap.addresses[i].subnet_id));
    subnets.into_iter().map(|s| Hit::Subnet(s.id)).chain(addrs.into_iter().map(Hit::Address)).take(MAX_HITS).collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub text: String,
    pub error: bool,
}

pub struct App {
    store: Box<dyn Store>,
    pub entries: Vec<Entry>,
    pub picker: ListState,
    pub form: Option<Form>,
    pub view: Option<View>,
    /// What is running in the background, shown with a spinner.
    pub busy: Option<String>,
    pub message: Option<Message>,
    pub help: bool,
    pub quit: bool,
    pub tick: u64,
    /// Servers whose token phpIPAM rejected during this run.
    pub expired: HashSet<String>,
    /// Open this server's dashboard once its sync finishes.
    open_after_sync: Option<String>,
}

impl App {
    /// The picker, with `server` (or the default server) selected. If `server` was named
    /// explicitly and can be opened straight away, its dashboard opens instead.
    pub fn new(store: Box<dyn Store>, server: Option<&str>) -> (Self, Vec<Job>) {
        let mut app = Self {
            store,
            entries: Vec::new(),
            picker: ListState::default(),
            form: None,
            view: None,
            busy: None,
            message: None,
            help: false,
            quit: false,
            tick: 0,
            expired: HashSet::new(),
            open_after_sync: None,
        };
        app.reload();
        let mut jobs = Vec::new();
        let pick = server.map(str::to_owned).or_else(|| app.entries.iter().find(|e| e.default).map(|e| e.name.clone()));
        if let Some(name) = &pick {
            match app.entries.iter().position(|e| &e.name == name) {
                Some(i) => app.picker.select(Some(i)),
                None => app.error(format!("no saved server named `{name}`; add it with `a`")),
            }
        }
        if app.entries.is_empty() {
            app.form = Some(Form::add());
        } else if server.is_some() && app.selected().is_some() {
            jobs = app.open_selected();
        }
        (app, jobs)
    }

    fn reload(&mut self) {
        let keep = self.selected().map(|e| e.name.clone());
        match self.store.entries() {
            Ok(e) => self.entries = e,
            Err(e) => self.error(format!("{e:#}")),
        }
        let i = keep.and_then(|n| self.entries.iter().position(|e| e.name == n));
        self.picker.select(i.or((!self.entries.is_empty()).then_some(0)));
    }

    pub fn selected(&self) -> Option<&Entry> {
        self.picker.selected().and_then(|i| self.entries.get(i))
    }

    fn select_name(&mut self, name: &str) {
        if let Some(i) = self.entries.iter().position(|e| e.name == name) {
            self.picker.select(Some(i));
        }
    }

    fn info(&mut self, text: impl Into<String>) {
        self.message = Some(Message { text: text.into(), error: false });
    }

    fn error(&mut self, text: impl Into<String>) {
        self.message = Some(Message { text: text.into(), error: true });
    }

    pub fn needs_sign_in(&self, e: &Entry) -> bool {
        e.session.is_none() || self.expired.contains(&e.name)
    }

    pub fn on_key(&mut self, key: KeyEvent) -> Vec<Job> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.quit = true;
            return Vec::new();
        }
        if self.help {
            self.help = false;
            return Vec::new();
        }
        if self.form.is_some() {
            return self.form_key(key);
        }
        if self.view.is_some() {
            return self.view_key(key);
        }
        self.picker_key(key)
    }

    fn picker_key(&mut self, key: KeyEvent) -> Vec<Job> {
        let n = self.entries.len();
        let cur = self.picker.selected().unwrap_or(0);
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('?') => self.help = true,
            KeyCode::Down | KeyCode::Char('j') if n > 0 => self.picker.select(Some((cur + 1).min(n - 1))),
            KeyCode::Up | KeyCode::Char('k') if n > 0 => self.picker.select(Some(cur.saturating_sub(1))),
            KeyCode::Char('a') => self.form = Some(Form::add()),
            KeyCode::Enter => return self.open_selected(),
            KeyCode::Char('r') => {
                if let Some(e) = self.selected().cloned() {
                    return self.refresh(&e);
                }
            }
            KeyCode::Char('d') => {
                if let Some(name) = self.selected().map(|e| e.name.clone()) {
                    match self.store.clear_cache(&name) {
                        Ok(()) => self.info(format!("Removed the local cache for `{name}`.")),
                        Err(e) => self.error(format!("{e:#}")),
                    }
                    self.reload();
                }
            }
            KeyCode::Char('l') => {
                if let Some(name) = self.selected().map(|e| e.name.clone()) {
                    // Local only: revoking would sign out every client using this account.
                    match self.store.forget_token(&name) {
                        Ok(true) => self.info(format!("Signed out of `{name}` on this computer.")),
                        Ok(false) => self.info(format!("Not signed in to `{name}`.")),
                        Err(e) => self.error(format!("{e:#}")),
                    }
                    self.reload();
                }
            }
            _ => {}
        }
        Vec::new()
    }

    /// Enter on a server: sign in, sync, or open, whichever it needs first.
    fn open_selected(&mut self) -> Vec<Job> {
        let Some(e) = self.selected().cloned() else {
            self.form = Some(Form::add());
            return Vec::new();
        };
        if self.needs_sign_in(&e) {
            self.form = Some(Form::sign_in(&e));
            return Vec::new();
        }
        if let CacheInfo::Ok { .. } = e.cache {
            match self.store.snapshot(&e.name) {
                Ok(Loaded::Ok(snap)) => {
                    self.view = Some(View::new(&e.name, e.server.clone(), snap));
                    self.message = None;
                    return Vec::new();
                }
                Ok(_) => {}
                Err(err) => {
                    self.error(format!("{err:#}"));
                    return Vec::new();
                }
            }
        }
        self.open_after_sync = Some(e.name.clone());
        self.refresh(&e)
    }

    fn refresh(&mut self, e: &Entry) -> Vec<Job> {
        if self.busy.is_some() {
            self.info("Still working on the last request…");
            return Vec::new();
        }
        if self.needs_sign_in(e) {
            self.error(format!("Sign in to `{}` first (Enter).", e.name));
            return Vec::new();
        }
        self.busy = Some(format!("Syncing {}", e.name));
        vec![Job::Sync { name: e.name.clone() }]
    }

    fn form_key(&mut self, key: KeyEvent) -> Vec<Job> {
        let Some(form) = &mut self.form else { return Vec::new() };
        let last = form.fields.len() - 1;
        match key.code {
            KeyCode::Esc => {
                self.form = None;
                if self.entries.is_empty() {
                    self.quit = true;
                }
            }
            KeyCode::Tab | KeyCode::Down => form.focus = (form.focus + 1).min(last),
            KeyCode::BackTab | KeyCode::Up => form.focus = form.focus.saturating_sub(1),
            KeyCode::Enter if form.focus < last => form.focus += 1,
            KeyCode::Enter => return self.submit(),
            _ => {
                form.fields[form.focus].input.handle(key);
            }
        }
        Vec::new()
    }

    fn submit(&mut self) -> Vec<Job> {
        if self.busy.is_some() {
            return Vec::new();
        }
        let Some(form) = &self.form else { return Vec::new() };
        let built = self.build_login(form);
        let form = self.form.as_mut().expect("form is open");
        match built {
            Ok((name, server)) => {
                form.error = None;
                let password = form.password().to_owned();
                self.busy = Some(format!("Signing in to {name}"));
                vec![Job::SignIn { name, server, password }]
            }
            Err(e) => {
                form.error = Some(format!("{e:#}"));
                Vec::new()
            }
        }
    }

    fn build_login(&self, form: &Form) -> Result<(String, Server)> {
        if form.password().is_empty() {
            bail!("enter the password");
        }
        let user = form.value("Username");
        if user.is_empty() {
            bail!("enter the username");
        }
        match &form.kind {
            FormKind::SignIn(name) => {
                let e = self.entries.iter().find(|e| &e.name == name).context("that server is no longer saved")?;
                Ok((name.clone(), Server { username: user.to_owned(), ..e.server.clone() }))
            }
            FormKind::Add => {
                let name = form.value("Name");
                config::validate_server_name(name)?;
                if self.entries.iter().any(|e| e.name == name) {
                    bail!("`{name}` is already saved; pick it in the list to sign in");
                }
                let url = config::normalize_url(form.value("URL"))?;
                let app_id = form.value("App ID");
                config::validate_app_id(app_id)?;
                let ca = form.value("CA file");
                let ca_file = if ca.is_empty() {
                    None
                } else {
                    let p = std::path::absolute(ca).with_context(|| format!("resolving {ca}"))?;
                    if !p.is_file() {
                        bail!("CA file {} does not exist", p.display());
                    }
                    Some(p)
                };
                Ok((name.to_owned(), Server { url, app_id: app_id.to_owned(), username: user.to_owned(), ca_file }))
            }
        }
    }

    fn view_key(&mut self, key: KeyEvent) -> Vec<Job> {
        let v = self.view.as_mut().expect("view is open");
        if v.find.is_some() {
            v.find_key(key);
            return Vec::new();
        }
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('?') => self.help = true,
            KeyCode::Char('/') => {
                v.find = Some(Find {
                    input: Input::default(),
                    editing: true,
                    hits: Vec::new(),
                    table: TableState::default(),
                })
            }
            KeyCode::Char('s') => {
                let name = v.name.clone();
                self.view = None;
                self.reload();
                self.select_name(&name);
            }
            KeyCode::Char('r') => {
                let name = v.name.clone();
                if let Some(e) = self.entries.iter().find(|e| e.name == name).cloned() {
                    return self.refresh(&e);
                }
            }
            KeyCode::Tab | KeyCode::BackTab => {
                v.focus = if v.focus == Focus::Tree { Focus::Pane } else { Focus::Tree };
            }
            KeyCode::Esc => match (&v.pane, v.focus) {
                (Pane::Subnet { .. }, _) => {
                    v.focus = Focus::Tree;
                    v.pane = Pane::Dashboard { hot: TableState::default() };
                    v.refresh_stats();
                }
                (_, Focus::Pane) => v.focus = Focus::Tree,
                _ => {
                    let name = v.name.clone();
                    self.view = None;
                    self.reload();
                    self.select_name(&name);
                }
            },
            _ if v.focus == Focus::Tree => v.tree_key(key),
            _ => v.pane_key(key),
        }
        Vec::new()
    }

    pub fn on_done(&mut self, done: Done) -> Vec<Job> {
        self.busy = None;
        match done {
            Done::SignedIn { name, result: Ok(r) } => {
                self.form = None;
                self.expired.remove(&name);
                self.reload();
                self.select_name(&name);
                let mut text = format!("Signed in to `{name}`.");
                if !r.expires.is_empty() {
                    text = format!("Signed in to `{name}`; the token expires {} (server time).", r.expires);
                }
                if r.cache_cleared {
                    text.push_str(" Its URL or app changed, so the old cache was removed.");
                }
                if self.selected().is_some_and(|e| e.server.url.starts_with("http://")) {
                    text.push_str(" Warning: plain HTTP, so the token crosses the network unencrypted.");
                }
                self.info(text);
                if let Some(v) = &self.view
                    && v.name == name
                {
                    return Vec::new();
                }
                self.open_selected()
            }
            Done::SignedIn { result: Err(e), .. } => {
                match &mut self.form {
                    Some(f) => f.error = Some(e),
                    None => self.error(e),
                }
                Vec::new()
            }
            Done::Synced { name, result: Ok(snap), .. } => {
                let text =
                    format!("Synced `{name}`: {} subnets, {} addresses.", snap.subnets.len(), snap.addresses.len());
                self.reload();
                match &mut self.view {
                    Some(v) if v.name == name => v.replace(snap),
                    _ if self.open_after_sync.as_deref() == Some(&name) => {
                        if let Some(e) = self.entries.iter().find(|e| e.name == name) {
                            self.view = Some(View::new(&name, e.server.clone(), snap));
                        }
                    }
                    _ => {}
                }
                if self.open_after_sync.as_deref() == Some(&name) {
                    self.open_after_sync = None;
                }
                self.info(text);
                Vec::new()
            }
            Done::Synced { name, result: Err(e), unauthorized } => {
                let opening = self.open_after_sync.take().as_deref() == Some(&name);
                if unauthorized {
                    self.expired.insert(name.clone());
                    if self.view.is_none() || opening {
                        self.select_name(&name);
                        if let Some(entry) = self.selected().cloned() {
                            let mut f = Form::sign_in(&entry);
                            f.error = Some(
                                "phpIPAM rejected the saved token (it expired or was revoked). Sign in again.".into(),
                            );
                            self.form = Some(f);
                        }
                    } else {
                        self.error(format!(
                            "The token for `{name}` expired; showing cached data. Press s, then Enter, to sign in again."
                        ));
                    }
                } else {
                    self.error(format!("Sync failed: {e}"));
                }
                Vec::new()
            }
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::cache::fixture_snapshot;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Default)]
    pub struct Mem {
        pub entries: Vec<Entry>,
        pub cleared: Vec<String>,
        pub forgotten: Vec<String>,
    }

    #[derive(Clone, Default)]
    pub struct MemStore(pub Rc<RefCell<Mem>>);

    impl Store for MemStore {
        fn entries(&self) -> Result<Vec<Entry>> {
            Ok(self.0.borrow().entries.clone())
        }
        fn snapshot(&self, name: &str) -> Result<Loaded> {
            let e = self.0.borrow().entries.iter().find(|e| e.name == name).cloned();
            Ok(match e.map(|e| e.cache) {
                Some(CacheInfo::Ok { .. }) => Loaded::Ok(fixture_snapshot()),
                Some(CacheInfo::Outdated) => Loaded::Outdated,
                _ => Loaded::Missing,
            })
        }
        fn clear_cache(&self, name: &str) -> Result<()> {
            let mut m = self.0.borrow_mut();
            m.cleared.push(name.to_owned());
            if let Some(e) = m.entries.iter_mut().find(|e| e.name == name) {
                e.cache = CacheInfo::Missing;
            }
            Ok(())
        }
        fn forget_token(&self, name: &str) -> Result<bool> {
            let mut m = self.0.borrow_mut();
            m.forgotten.push(name.to_owned());
            Ok(m.entries.iter_mut().find(|e| e.name == name).and_then(|e| e.session.take()).is_some())
        }
    }

    pub fn server() -> Server {
        Server { url: "https://ipam.example.com".into(), app_id: "tui".into(), username: "admin".into(), ca_file: None }
    }

    pub fn entry(name: &str, signed_in: bool, cached: bool) -> Entry {
        Entry {
            name: name.into(),
            server: server(),
            session: signed_in.then(|| Session { token: "t".into(), expires: "2026-12-10 18:00:00".into() }),
            cache: if cached {
                CacheInfo::Ok { synced_at: 0, subnets: 11, addresses: 33, bytes: 20_000 }
            } else {
                CacheInfo::Missing
            },
            default: name == "lab",
        }
    }

    pub fn store(entries: Vec<Entry>) -> MemStore {
        MemStore(Rc::new(RefCell::new(Mem { entries, ..Default::default() })))
    }

    pub fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    fn typed(app: &mut App, s: &str) {
        for c in s.chars() {
            app.on_key(key(KeyCode::Char(c)));
        }
    }

    pub fn open_lab() -> App {
        let (app, jobs) = App::new(Box::new(store(vec![entry("lab", true, true)])), Some("lab"));
        assert!(jobs.is_empty());
        assert!(app.view.is_some());
        app
    }

    #[test]
    fn default_server_is_preselected_and_picker_shows_first() {
        let st = store(vec![entry("alpha", true, true), entry("lab", true, true)]);
        let (app, jobs) = App::new(Box::new(st), None);
        assert!(jobs.is_empty() && app.view.is_none());
        assert_eq!(app.selected().unwrap().name, "lab");
    }

    #[test]
    fn no_servers_opens_the_add_form() {
        let (app, _) = App::new(Box::new(store(vec![])), None);
        assert_eq!(app.form.as_ref().unwrap().kind, FormKind::Add);
    }

    #[test]
    fn enter_on_signed_out_server_asks_for_password_then_signs_in_and_syncs() {
        let st = store(vec![entry("lab", false, false)]);
        let (mut app, _) = App::new(Box::new(st.clone()), None);
        app.on_key(key(KeyCode::Enter));
        assert_eq!(app.form.as_ref().unwrap().kind, FormKind::SignIn("lab".into()));
        // Empty password is refused before any request.
        assert!(app.on_key(key(KeyCode::Enter)).is_empty());
        assert!(app.form.as_ref().unwrap().error.as_deref().unwrap().contains("password"));
        typed(&mut app, "Secret123!");
        let jobs = app.on_key(key(KeyCode::Enter));
        assert_eq!(jobs, [Job::SignIn { name: "lab".into(), server: server(), password: "Secret123!".into() }]);
        assert!(app.busy.is_some());

        // The store now has a session but no cache, so signing in leads to a sync.
        st.0.borrow_mut().entries[0].session = Some(Session { token: "t".into(), expires: String::new() });
        let jobs = app.on_done(Done::SignedIn {
            name: "lab".into(),
            result: Ok(SignedIn { expires: String::new(), cache_cleared: false }),
        });
        assert_eq!(jobs, [Job::Sync { name: "lab".into() }]);
        assert!(app.form.is_none());
        app.on_done(Done::Synced { name: "lab".into(), result: Ok(fixture_snapshot()), unauthorized: false });
        assert!(app.view.is_some(), "the dashboard opens once the first sync lands");
    }

    #[test]
    fn rejected_token_reopens_the_sign_in_form() {
        let (mut app, _) = App::new(Box::new(store(vec![entry("lab", true, false)])), None);
        assert_eq!(app.on_key(key(KeyCode::Enter)), [Job::Sync { name: "lab".into() }]);
        app.on_done(Done::Synced { name: "lab".into(), result: Err("Unauthorized".into()), unauthorized: true });
        let f = app.form.as_ref().unwrap();
        assert_eq!(f.kind, FormKind::SignIn("lab".into()));
        assert!(f.error.as_deref().unwrap().contains("Sign in again"));
        assert!(app.needs_sign_in(app.selected().unwrap()));
    }

    #[test]
    fn add_form_validates_before_signing_in() {
        let (mut app, _) = App::new(Box::new(store(vec![entry("lab", true, true)])), None);
        app.on_key(key(KeyCode::Char('a')));
        typed(&mut app, "lab");
        for _ in 0..5 {
            app.on_key(key(KeyCode::Tab));
        }
        typed(&mut app, "pw");
        app.on_key(key(KeyCode::Enter));
        let err = app.form.as_ref().unwrap().error.clone().unwrap();
        assert!(err.contains("username"), "{err}");

        let f = app.form.as_mut().unwrap();
        f.fields[0].input = Input::new("lab2");
        f.fields[1].input = Input::new("https://ipam.example.com/");
        f.fields[2].input = Input::new("tui");
        f.fields[3].input = Input::new("admin");
        f.focus = 5;
        let jobs = app.on_key(key(KeyCode::Enter));
        assert_eq!(jobs, [Job::SignIn { name: "lab2".into(), server: server(), password: "pw".into() }]);

        let f = app.form.as_mut().unwrap();
        f.fields[0].input = Input::new("lab");
        app.busy = None;
        assert!(app.on_key(key(KeyCode::Enter)).is_empty());
        assert!(app.form.as_ref().unwrap().error.as_deref().unwrap().contains("already saved"));
    }

    #[test]
    fn sign_out_only_forgets_the_local_token() {
        let st = store(vec![entry("lab", true, true)]);
        let (mut app, _) = App::new(Box::new(st.clone()), None);
        let jobs = app.on_key(key(KeyCode::Char('l')));
        assert!(jobs.is_empty(), "signing out must not start any request");
        assert_eq!(st.0.borrow().forgotten, ["lab"]);
        assert!(app.needs_sign_in(app.selected().unwrap()));
        app.on_key(key(KeyCode::Char('d')));
        assert_eq!(st.0.borrow().cleared, ["lab"]);
    }

    #[test]
    fn tree_navigation_and_subnet_table() {
        let mut app = open_lab();
        let v = app.view.as_ref().unwrap();
        let labels: Vec<&str> = v.visible.iter().map(|&i| v.tree.nodes[i].label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "lab",
                "Amsterdam DC",
                "Datacenter",
                "Branch Utrecht",
                "Branch Offices",
                "No location",
                "Branch Offices",
                "Customers",
                "IPv6"
            ]
        );
        // Down to Branch Utrecht: the dashboard follows the selection.
        for _ in 0..3 {
            app.on_key(key(KeyCode::Down));
        }
        assert_eq!(app.view.as_ref().unwrap().stats.hot.len(), 1);
        // Into its section, expand it, step onto the first subnet.
        app.on_key(key(KeyCode::Down));
        app.on_key(key(KeyCode::Right));
        app.on_key(key(KeyCode::Right));
        let v = app.view.as_ref().unwrap();
        assert_eq!(v.tree.nodes[v.selected_node().unwrap()].label, "10.20.0.0/24");
        // Left goes back to the parent, then collapses it.
        app.on_key(key(KeyCode::Left));
        let v = app.view.as_ref().unwrap();
        assert_eq!(v.tree.nodes[v.selected_node().unwrap()].label, "Branch Offices");
        app.on_key(key(KeyCode::Right));
        app.on_key(key(KeyCode::Down));
        app.on_key(key(KeyCode::Enter));
        let v = app.view.as_ref().unwrap();
        assert!(matches!(v.pane, Pane::Subnet { id: 12, .. }));
        assert_eq!(v.focus, Focus::Pane);
        // Esc goes back to the dashboard, a second Esc to the picker.
        app.on_key(key(KeyCode::Esc));
        assert!(matches!(app.view.as_ref().unwrap().pane, Pane::Dashboard { .. }));
        app.on_key(key(KeyCode::Esc));
        assert!(app.view.is_none());
    }

    #[test]
    fn enter_on_a_hot_subnet_opens_it() {
        let mut app = open_lab();
        app.on_key(key(KeyCode::Tab));
        app.on_key(key(KeyCode::Enter));
        let v = app.view.as_ref().unwrap();
        assert!(matches!(v.pane, Pane::Subnet { id: 12, .. }));
        let node = v.selected_node().unwrap();
        assert_eq!(v.tree.nodes[node].label, "10.20.1.0/28", "the tree reveals the opened subnet");
    }

    #[test]
    fn find_jumps_to_an_address() {
        let mut app = open_lab();
        app.on_key(key(KeyCode::Char('/')));
        typed(&mut app, "db01");
        let v = app.view.as_ref().unwrap();
        let f = v.find.as_ref().unwrap();
        assert_eq!(f.hits.len(), 1);
        app.on_key(key(KeyCode::Enter));
        app.on_key(key(KeyCode::Enter));
        let v = app.view.as_ref().unwrap();
        assert!(v.find.is_none());
        let Pane::Subnet { id, rows, table } = &v.pane else { panic!("not a subnet pane") };
        assert_eq!(*id, 3);
        let Row::Address(a) = rows[table.selected().unwrap()] else { panic!("not an address row") };
        assert_eq!(v.snap.addresses[a].hostname, "db01.dc");
    }

    #[test]
    fn search_matches_subnets_and_addresses() {
        let snap = fixture_snapshot();
        let hits = search(&snap, "VPN");
        assert_eq!(hits[0], Hit::Subnet(12));
        assert!(hits.len() > 10, "vpn-N hostnames match too");
        assert!(search(&snap, "  ").is_empty());
    }

    #[test]
    fn sync_while_open_keeps_the_place() {
        let mut app = open_lab();
        app.on_key(key(KeyCode::Tab));
        app.on_key(key(KeyCode::Enter));
        app.on_key(key(KeyCode::Down));
        let jobs = app.on_key(key(KeyCode::Char('r')));
        assert_eq!(jobs, [Job::Sync { name: "lab".into() }]);
        app.on_done(Done::Synced { name: "lab".into(), result: Ok(fixture_snapshot()), unauthorized: false });
        let v = app.view.as_ref().unwrap();
        let Pane::Subnet { id, table, .. } = &v.pane else { panic!() };
        assert_eq!((*id, table.selected()), (12, Some(1)));
        assert!(app.message.as_ref().unwrap().text.contains("Synced"));
    }
}
