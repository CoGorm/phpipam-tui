//! The left-hand tree (server > location > section > subnet) and the usage figures behind the
//! dashboard, all computed from a cached [`Snapshot`].

use crate::cache::Snapshot;
use crate::model::{Address, Id, Subnet};
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;

/// Subnets at or above this share of used addresses are "hot".
pub const HOT: f64 = 0.85;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Server,
    /// A phpIPAM location; `None` is the "No location" bucket.
    Location(Option<Id>),
    Section(Id),
    /// A folder or a subnet (both live in the subnets table).
    Subnet(Id),
}

#[derive(Debug, Clone)]
pub struct Node {
    pub kind: Kind,
    pub label: String,
    pub depth: usize,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    /// Stable across rebuilds, for remembering which nodes are expanded.
    pub key: String,
    /// Shown only because something under it is in this location (it is elsewhere itself).
    pub context: bool,
}

/// Address counts and sizes per subnet, and the parent/child links between subnets.
pub struct Index {
    /// Addresses directly in each subnet.
    pub direct: HashMap<Id, u64>,
    /// Child subnets and folders of each subnet or folder.
    pub children: HashMap<Id, Vec<Id>>,
    /// Indexes into `snap.addresses`, per subnet, sorted by IP.
    pub addresses: HashMap<Id, Vec<usize>>,
}

impl Index {
    pub fn new(snap: &Snapshot) -> Self {
        let mut direct: HashMap<Id, u64> = HashMap::new();
        let mut addresses: HashMap<Id, Vec<usize>> = HashMap::new();
        for (i, a) in snap.addresses.iter().enumerate() {
            *direct.entry(a.subnet_id).or_default() += 1;
            addresses.entry(a.subnet_id).or_default().push(i);
        }
        for list in addresses.values_mut() {
            list.sort_by_key(|&i| ip_key(&snap.addresses[i].ip));
        }
        let mut children: HashMap<Id, Vec<Id>> = HashMap::new();
        for s in snap.subnets.iter().chain(&snap.folders) {
            if let Some(m) = s.master_subnet_id {
                children.entry(m).or_default().push(s.id);
            }
        }
        Self { direct, children, addresses }
    }

    /// Usage of a subnet: its own addresses plus those in subnets under it, against its size.
    pub fn usage(&self, snap: &Snapshot, id: Id) -> Option<Usage> {
        let s = snap.subnet(id)?;
        let hosts = hosts(s)?;
        let mut used = 0;
        let mut stack = vec![id];
        let mut seen = HashSet::new();
        while let Some(n) = stack.pop() {
            if !seen.insert(n) {
                continue;
            }
            used += self.direct.get(&n).copied().unwrap_or(0);
            stack.extend(self.children.get(&n).into_iter().flatten());
        }
        Some(Usage { used, hosts })
    }

    pub fn is_leaf(&self, snap: &Snapshot, id: Id) -> bool {
        self.children.get(&id).is_none_or(|c| c.iter().all(|c| snap.subnet(*c).is_some_and(|s| s.is_folder)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Usage {
    pub used: u64,
    /// Usable addresses (f64, since an IPv6 /64 overflows everything smaller).
    pub hosts: f64,
}

impl Usage {
    pub fn ratio(&self) -> f64 {
        if self.hosts <= 0.0 { 0.0 } else { (self.used as f64 / self.hosts).min(1.0) }
    }

    pub fn percent(&self) -> u32 {
        (self.ratio() * 100.0).round() as u32
    }

    /// "93%", or "<1%" when something is used but it rounds to zero.
    pub fn label(&self) -> String {
        match self.percent() {
            0 if self.used > 0 => "<1%".to_owned(),
            p => format!("{p}%"),
        }
    }
}

/// Usable host addresses: IPv4 leaves out the network and broadcast addresses (except /31 and
/// /32), as phpIPAM does. Folders have no size.
pub fn hosts(s: &Subnet) -> Option<f64> {
    if s.is_folder {
        return None;
    }
    let mask = s.mask? as i32;
    match s.subnet.parse::<IpAddr>().ok()? {
        IpAddr::V4(_) if mask >= 31 => Some(2f64.powi(32 - mask)),
        IpAddr::V4(_) => Some(2f64.powi(32 - mask) - 2.0),
        IpAddr::V6(_) => Some(2f64.powi(128 - mask)),
    }
}

/// Sort key for addresses and subnets: IPv4 before IPv6, then numeric order.
pub fn ip_key(ip: &str) -> (u8, u128) {
    match ip.parse::<IpAddr>() {
        Ok(IpAddr::V4(a)) => (4, u32::from(a) as u128),
        Ok(IpAddr::V6(a)) => (6, u128::from(a)),
        Err(_) => (9, 0),
    }
}

pub struct Tree {
    pub nodes: Vec<Node>,
}

impl Tree {
    /// Build the tree. Locations get their own level only when the server has any; a subnet is
    /// filed under its own location, with any parents from elsewhere shown dimmed for context.
    pub fn build(server: &str, snap: &Snapshot) -> Self {
        let mut t = Tree { nodes: Vec::new() };
        let root = t.push(Kind::Server, server.to_owned(), None, String::new(), false);
        let all: Vec<&Subnet> = snap.subnets.iter().chain(&snap.folders).collect();

        let use_locations = !snap.locations.is_empty() || all.iter().any(|s| s.location.is_some());
        if !use_locations {
            let members: HashSet<Id> = all.iter().map(|s| s.id).collect();
            t.add_sections(root, snap, &members, "");
            return t;
        }
        let mut buckets: Vec<(Option<Id>, String)> = snap
            .locations
            .iter()
            .filter(|l| all.iter().any(|s| s.location == Some(l.id)))
            .map(|l| (Some(l.id), l.name.clone()))
            .collect();
        buckets.sort_by_key(|b| b.1.to_lowercase());
        // Subnets pointing at a location that is not in the cache go to "No location" too.
        let known: HashSet<Id> = buckets.iter().filter_map(|b| b.0).collect();
        let bucket_of = |s: &Subnet| s.location.filter(|l| known.contains(l));
        if all.iter().any(|s| bucket_of(s).is_none()) {
            buckets.push((None, "No location".to_owned()));
        }
        for (loc, name) in buckets {
            let key = format!("loc:{}", loc.map_or("none".to_owned(), |l| l.to_string()));
            let node = t.push(Kind::Location(loc), name, Some(root), key.clone(), false);
            let members: HashSet<Id> = all.iter().filter(|s| bucket_of(s) == loc).map(|s| s.id).collect();
            t.add_sections(node, snap, &members, &key);
        }
        t
    }

    fn push(&mut self, kind: Kind, label: String, parent: Option<usize>, key: String, context: bool) -> usize {
        let depth = parent.map_or(0, |p| self.nodes[p].depth + 1);
        let i = self.nodes.len();
        self.nodes.push(Node { kind, label, depth, parent, children: Vec::new(), key, context });
        if let Some(p) = parent {
            self.nodes[p].children.push(i);
        }
        i
    }

    /// Sections under `parent`, holding `members` plus the parents they need for context.
    fn add_sections(&mut self, parent: usize, snap: &Snapshot, members: &HashSet<Id>, key: &str) {
        let mut shown: HashSet<Id> = members.clone();
        for &id in members {
            let mut cur = snap.subnet(id).and_then(|s| s.master_subnet_id);
            while let Some(m) = cur {
                if !shown.insert(m) {
                    break;
                }
                cur = snap.subnet(m).and_then(|s| s.master_subnet_id);
            }
        }
        let mut sections: Vec<_> = snap
            .sections
            .iter()
            .filter(|sec| shown.iter().any(|id| snap.subnet(*id).is_some_and(|s| s.section_id == sec.id)))
            .collect();
        // Sections whose subnets are cached but which are not themselves (permissions) still show.
        let mut orphans: Vec<Id> = shown
            .iter()
            .filter_map(|id| snap.subnet(*id).map(|s| s.section_id))
            .filter(|sid| snap.section(*sid).is_none())
            .collect();
        orphans.sort();
        orphans.dedup();
        sections.sort_by_key(|s| s.name.to_lowercase());
        let mut list: Vec<(Id, String)> = sections.iter().map(|s| (s.id, s.name.clone())).collect();
        list.extend(orphans.into_iter().map(|id| (id, format!("Section {id}"))));

        for (sid, name) in list {
            let skey = format!("{key}/sec:{sid}");
            let node = self.push(Kind::Section(sid), name, Some(parent), skey.clone(), false);
            let in_section: Vec<&Subnet> =
                shown.iter().filter_map(|id| snap.subnet(*id)).filter(|s| s.section_id == sid).collect();
            let ids: HashSet<Id> = in_section.iter().map(|s| s.id).collect();
            let mut top: Vec<&Subnet> =
                in_section.iter().copied().filter(|s| s.master_subnet_id.is_none_or(|m| !ids.contains(&m))).collect();
            sort_subnets(&mut top);
            for s in top {
                self.add_subnet(node, s, &in_section, members, &skey);
            }
        }
    }

    fn add_subnet(&mut self, parent: usize, s: &Subnet, pool: &[&Subnet], members: &HashSet<Id>, key: &str) {
        let label = if s.is_folder {
            if s.description.is_empty() { format!("Folder {}", s.id) } else { s.description.clone() }
        } else {
            s.cidr()
        };
        let nkey = format!("{key}/sub:{}", s.id);
        let node = self.push(Kind::Subnet(s.id), label, Some(parent), nkey.clone(), !members.contains(&s.id));
        let mut kids: Vec<&Subnet> = pool.iter().copied().filter(|c| c.master_subnet_id == Some(s.id)).collect();
        sort_subnets(&mut kids);
        for c in kids {
            self.add_subnet(node, c, pool, members, &nkey);
        }
    }

    /// Node indexes to show, depth first, descending only into expanded nodes.
    pub fn visible(&self, expanded: &HashSet<String>) -> Vec<usize> {
        let mut out = Vec::new();
        let mut stack = vec![0];
        while let Some(i) = stack.pop() {
            out.push(i);
            if expanded.contains(&self.nodes[i].key) {
                stack.extend(self.nodes[i].children.iter().rev());
            }
        }
        out
    }

    /// The node for a subnet: the one in its own location, not a dimmed context copy.
    pub fn find_subnet(&self, id: Id) -> Option<usize> {
        let mut found = None;
        for (i, n) in self.nodes.iter().enumerate() {
            if n.kind == Kind::Subnet(id) {
                if !n.context {
                    return Some(i);
                }
                found.get_or_insert(i);
            }
        }
        found
    }

    /// Keys of a node and every node above it (expanding these reveals it).
    pub fn ancestor_keys(&self, mut i: usize) -> Vec<String> {
        let mut keys = Vec::new();
        while let Some(p) = self.nodes[i].parent {
            keys.push(self.nodes[p].key.clone());
            i = p;
        }
        keys
    }

    /// Real subnets (not folders, not context copies) at or under a node.
    pub fn subnets_under(&self, snap: &Snapshot, i: usize) -> Vec<Id> {
        let mut out = Vec::new();
        let mut stack = vec![i];
        while let Some(n) = stack.pop() {
            let node = &self.nodes[n];
            if let Kind::Subnet(id) = node.kind
                && !node.context
                && snap.subnet(id).is_some_and(|s| !s.is_folder)
            {
                out.push(id);
            }
            stack.extend(&node.children);
        }
        out
    }
}

fn sort_subnets(list: &mut [&Subnet]) {
    // Folders first (by name), then subnets in address order.
    list.sort_by(|a, b| {
        b.is_folder
            .cmp(&a.is_folder)
            .then_with(|| ip_key(&a.subnet).cmp(&ip_key(&b.subnet)))
            .then_with(|| a.mask.cmp(&b.mask))
            .then_with(|| a.description.cmp(&b.description))
    });
}

/// Figures for the dashboard, for whatever part of the tree is selected.
pub struct Stats {
    pub subnets: usize,
    pub addresses: u64,
    /// Used share of IPv4 space, over the leaf subnets (so nested space is not counted twice).
    pub v4: Usage,
    /// Hot subnets, fullest first.
    pub hot: Vec<(Id, Usage)>,
    /// Recently edited addresses and subnets, newest first.
    pub recent: Vec<Edit>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    Address(usize),
    Subnet(Id),
}

impl Stats {
    pub fn new(snap: &Snapshot, index: &Index, subnets: &[Id]) -> Self {
        let mut addresses = 0;
        let mut v4 = Usage { used: 0, hosts: 0.0 };
        let mut hot = Vec::new();
        for &id in subnets {
            addresses += index.direct.get(&id).copied().unwrap_or(0);
            let Some(u) = index.usage(snap, id) else { continue };
            let leaf = index.is_leaf(snap, id);
            let is_v4 = snap.subnet(id).is_some_and(|s| s.subnet.parse::<std::net::Ipv4Addr>().is_ok());
            if leaf && is_v4 {
                v4.used += u.used;
                v4.hosts += u.hosts;
            }
            if leaf && u.ratio() >= HOT {
                hot.push((id, u));
            }
        }
        hot.sort_by(|a, b| b.1.ratio().total_cmp(&a.1.ratio()).then(a.0.cmp(&b.0)));

        let in_scope: HashSet<Id> = subnets.iter().copied().collect();
        let mut recent: Vec<(&str, Edit)> = Vec::new();
        for (i, a) in snap.addresses.iter().enumerate() {
            if !a.edit_date.is_empty() && in_scope.contains(&a.subnet_id) {
                recent.push((&a.edit_date, Edit::Address(i)));
            }
        }
        for s in &snap.subnets {
            if !s.edit_date.is_empty() && in_scope.contains(&s.id) {
                recent.push((&s.edit_date, Edit::Subnet(s.id)));
            }
        }
        // phpIPAM dates are `YYYY-MM-DD HH:MM:SS`, so text order is time order.
        recent.sort_by(|a, b| b.0.cmp(a.0));
        recent.truncate(50);
        Self { subnets: subnets.len(), addresses, v4, hot, recent: recent.into_iter().map(|r| r.1).collect() }
    }
}

/// One row of a subnet's address table: an address, or a run of free addresses between them.
#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    Address(usize),
    Free { first: String, last: String, count: u128 },
}

/// The address rows for a subnet, with the free runs in between for IPv4.
pub fn address_rows(snap: &Snapshot, index: &Index, id: Id) -> Vec<Row> {
    let list = index.addresses.get(&id).cloned().unwrap_or_default();
    let range = snap.subnet(id).and_then(v4_host_range);
    let Some((lo, hi)) = range else {
        return list.into_iter().map(Row::Address).collect();
    };
    let mut rows = Vec::new();
    let mut next = lo as u64;
    let free = |a: u64, b: u64| Row::Free {
        first: std::net::Ipv4Addr::from(a as u32).to_string(),
        last: std::net::Ipv4Addr::from(b as u32).to_string(),
        count: (b - a + 1) as u128,
    };
    for i in list {
        let a: &Address = &snap.addresses[i];
        if let Ok(ip) = a.ip.parse::<std::net::Ipv4Addr>() {
            let ip = u32::from(ip) as u64;
            if ip > next && ip <= hi as u64 + 1 {
                rows.push(free(next, ip - 1));
            }
            next = next.max(ip + 1);
        }
        rows.push(Row::Address(i));
    }
    if next <= hi as u64 {
        rows.push(free(next, hi as u64));
    }
    rows
}

/// First and last usable IPv4 address of a subnet.
fn v4_host_range(s: &Subnet) -> Option<(u32, u32)> {
    let net: std::net::Ipv4Addr = s.subnet.parse().ok()?;
    let mask = s.mask? as u32;
    if s.is_folder || mask > 32 {
        return None;
    }
    let size: u64 = 1u64 << (32 - mask);
    let start = u32::from(net) as u64;
    let end = start + size - 1;
    Some(if mask >= 31 { (start as u32, end as u32) } else { ((start + 1) as u32, (end - 1) as u32) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::fixture_snapshot;

    fn labels(t: &Tree, expanded_all: bool) -> Vec<String> {
        let keys: HashSet<String> =
            if expanded_all { t.nodes.iter().map(|n| n.key.clone()).collect() } else { HashSet::new() };
        t.visible(&keys).iter().map(|&i| format!("{}{}", "  ".repeat(t.nodes[i].depth), t.nodes[i].label)).collect()
    }

    #[test]
    fn tree_groups_by_location_then_section_and_nests_subnets() {
        let snap = fixture_snapshot();
        let t = Tree::build("lab", &snap);
        let all = labels(&t, true);
        let pos = |l: &str| all.iter().position(|x| x == l).unwrap_or_else(|| panic!("{l:?} missing from {all:#?}"));
        assert_eq!(all[0], "lab");
        assert_eq!(all[1], "  Amsterdam DC");
        // 10.10.1.0/24 sits under its master 10.10.0.0/16 in Datacenter at Amsterdam DC.
        assert!(pos("      10.10.0.0/16") > pos("    Datacenter"));
        assert_eq!(pos("        10.10.1.0/24"), pos("      10.10.0.0/16") + 1);
        assert!(pos("  Branch Utrecht") > pos("  Amsterdam DC"));
        assert!(pos("  No location") > pos("  Branch Utrecht"));
        // The lab folder has no location.
        assert!(pos("      Lab folder") > pos("  No location"));
    }

    #[test]
    fn collapsed_tree_shows_only_the_root() {
        let t = Tree::build("lab", &fixture_snapshot());
        assert_eq!(labels(&t, false), ["lab"]);
    }

    #[test]
    fn without_locations_sections_hang_off_the_server() {
        let mut snap = fixture_snapshot();
        snap.locations.clear();
        for s in snap.subnets.iter_mut().chain(&mut snap.folders) {
            s.location = None;
        }
        let t = Tree::build("lab", &snap);
        let all = labels(&t, true);
        assert!(all.contains(&"  Datacenter".to_owned()), "{all:#?}");
        assert!(!all.iter().any(|l| l.contains("No location")));
    }

    #[test]
    fn parents_from_another_location_are_context() {
        let mut snap = fixture_snapshot();
        // Move the /24 to Branch Utrecht while its /16 master stays at Amsterdam DC.
        snap.subnets.iter_mut().find(|s| s.id == 11).unwrap().location = Some(2);
        let t = Tree::build("lab", &snap);
        let ctx: Vec<&Node> = t.nodes.iter().filter(|n| n.context).collect();
        assert_eq!(ctx.len(), 1);
        assert_eq!(ctx[0].label, "10.10.0.0/16");
        // find_subnet prefers the real node over the context copy.
        let real = t.find_subnet(7).unwrap();
        assert!(!t.nodes[real].context);
    }

    #[test]
    fn usage_counts_addresses_against_usable_hosts() {
        let snap = fixture_snapshot();
        let idx = Index::new(&snap);
        let vpn = idx.usage(&snap, 12).unwrap();
        assert_eq!((vpn.used, vpn.hosts), (13, 14.0));
        assert_eq!(vpn.percent(), 93);
        // The /16 includes addresses in the subnets under it.
        let sup = idx.usage(&snap, 7).unwrap();
        assert_eq!(sup.used, 1 + 5);
        assert!(idx.usage(&snap, 10).is_none(), "folders have no size");
    }

    #[test]
    fn stats_find_hot_subnets_and_recent_edits() {
        let snap = fixture_snapshot();
        let idx = Index::new(&snap);
        let t = Tree::build("lab", &snap);
        let all = t.subnets_under(&snap, 0);
        let st = Stats::new(&snap, &idx, &all);
        assert_eq!(st.hot.iter().map(|h| h.0).collect::<Vec<_>>(), [12]);
        assert_eq!(st.addresses, snap.addresses.len() as u64);
        let Edit::Address(first) = st.recent[0] else { panic!("{:?}", st.recent) };
        assert!(snap.addresses[first].edit_date >= snap.addresses.iter().map(|a| a.edit_date.clone()).max().unwrap());

        // Scoped to Amsterdam DC: the VPN pool is in Utrecht, so nothing is hot.
        let ams = t.nodes.iter().position(|n| n.kind == Kind::Location(Some(1))).unwrap();
        let st = Stats::new(&snap, &idx, &t.subnets_under(&snap, ams));
        assert!(st.hot.is_empty());
        assert_eq!(st.subnets, 4);
    }

    #[test]
    fn address_rows_show_free_runs() {
        let snap = fixture_snapshot();
        let idx = Index::new(&snap);
        let rows = address_rows(&snap, &idx, 12);
        assert_eq!(rows.len(), 14);
        assert_eq!(rows[13], Row::Free { first: "10.20.1.14".into(), last: "10.20.1.14".into(), count: 1 });
        let rows = address_rows(&snap, &idx, 13);
        assert_eq!(rows.last(), Some(&Row::Free { first: "10.10.3.6".into(), last: "10.10.3.6".into(), count: 1 }));
        // An empty /24 is one free run.
        let empty = Subnet { id: 99, subnet: "10.9.9.0".into(), mask: Some(24), ..snap.subnet(11).unwrap().clone() };
        let mut snap2 = fixture_snapshot();
        snap2.subnets.push(empty);
        let idx2 = Index::new(&snap2);
        assert_eq!(
            address_rows(&snap2, &idx2, 99),
            [Row::Free { first: "10.9.9.1".into(), last: "10.9.9.254".into(), count: 254 }]
        );
    }

    #[test]
    fn host_counts() {
        let mk = |net: &str, m: u8| Subnet {
            id: 1,
            subnet: net.into(),
            mask: Some(m),
            section_id: 1,
            master_subnet_id: None,
            vlan_id: None,
            description: String::new(),
            is_folder: false,
            location: None,
            edit_date: String::new(),
        };
        assert_eq!(hosts(&mk("10.0.0.0", 24)), Some(254.0));
        assert_eq!(hosts(&mk("10.0.0.0", 31)), Some(2.0));
        assert_eq!(hosts(&mk("10.0.0.1", 32)), Some(1.0));
        assert_eq!(hosts(&mk("2001:db8::", 64)), Some(2f64.powi(64)));
    }
}
