//! Drawing. Everything here reads [`App`] and paints a frame; state changes live in `app.rs`.

use super::app::{App, CacheInfo, Entry, Focus, Form, FormKind, Hit, Pane, View};
use super::tree::{Edit, HOT, Kind, Row, Usage};
use crate::cache;
use crate::model::Id;
use crate::output::ago;
use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{
        Block, BorderType, Cell, Clear, HighlightSpacing, LineGauge, List, ListItem, Paragraph, Row as TRow, Table,
        Wrap,
    },
};

const ACCENT: Color = Color::Cyan;
const DIM: Color = Color::DarkGray;
const HIGHLIGHT: &str = ">> ";
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub fn draw(f: &mut Frame, app: &mut App) {
    let msg_h = u16::from(app.message.is_some());
    let [head, body, msg, keys] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(3), Constraint::Length(msg_h), Constraint::Length(1)])
            .areas(f.area());

    let (crumb, hints) = if app.view.is_some() { view_text(app) } else { picker_text(app) };
    header(f, app, head, &crumb);
    if let Some(m) = &app.message {
        let style = if m.error { Style::new().fg(Color::Red) } else { Style::new().fg(Color::Green) };
        f.render_widget(Paragraph::new(Line::from(Span::styled(format!(" {}", m.text), style))), msg);
    }
    let find_bar = app.view.as_ref().and_then(|v| v.find.as_ref()).filter(|fd| fd.editing).is_some();
    if find_bar {
        draw_find_bar(f, app, keys);
    } else {
        f.render_widget(Paragraph::new(key_line(&hints)), keys);
    }

    if app.view.is_some() {
        draw_view(f, app, body);
    } else {
        draw_picker(f, app, body);
    }
    if app.help {
        draw_help(f, app.view.is_some());
    }
}

fn picker_text(app: &App) -> (String, Vec<(&'static str, &'static str)>) {
    if app.form.is_some() {
        return ("sign in".into(), vec![("↵", "next / sign in"), ("Tab", "next field"), ("Esc", "cancel")]);
    }
    (
        "servers".into(),
        vec![
            ("↵", "open"),
            ("a", "add server"),
            ("r", "refresh cache"),
            ("d", "delete cache"),
            ("l", "sign out"),
            ("?", "help"),
            ("q", "quit"),
        ],
    )
}

fn view_text(app: &App) -> (String, Vec<(&'static str, &'static str)>) {
    let v = app.view.as_ref().expect("view");
    let place = match (&v.find, &v.pane) {
        (Some(_), _) => "find".to_owned(),
        (None, Pane::Subnet { id, .. }) => v.snap.subnet(*id).map(|s| s.cidr()).unwrap_or_default(),
        (None, Pane::Dashboard { .. }) => "dashboard".to_owned(),
    };
    let crumb = format!("{} ▸ {place}", v.name);
    let hints = match (&v.find, v.focus, &v.pane) {
        (Some(_), _, _) => vec![("↵", "open"), ("/", "edit query"), ("j/k", "move"), ("Esc", "close")],
        (None, Focus::Tree, _) => vec![
            ("↵", "open"),
            ("←/→", "fold"),
            ("Tab", "pane"),
            ("/", "find"),
            ("r", "refresh"),
            ("s", "servers"),
            ("?", "help"),
            ("q", "quit"),
        ],
        (None, Focus::Pane, Pane::Dashboard { .. }) => {
            vec![("↵", "open subnet"), ("j/k", "move"), ("Tab", "tree"), ("/", "find"), ("r", "refresh"), ("q", "quit")]
        }
        (None, Focus::Pane, Pane::Subnet { .. }) => {
            vec![
                ("j/k", "scroll"),
                ("Esc", "dashboard"),
                ("Tab", "tree"),
                ("/", "find"),
                ("r", "refresh"),
                ("q", "quit"),
            ]
        }
    };
    (crumb, hints)
}

fn header(f: &mut Frame, app: &App, area: Rect, crumb: &str) {
    let left = Line::from(vec![
        Span::styled(" phpipam ", Style::new().fg(Color::Black).bg(ACCENT).add_modifier(Modifier::BOLD)),
        Span::raw(" "),
        Span::styled(crumb.to_owned(), Style::new().add_modifier(Modifier::BOLD)),
    ]);
    f.render_widget(Paragraph::new(left), area);

    let right = if let Some(b) = &app.busy {
        Line::from(vec![
            Span::styled(SPINNER[(app.tick as usize) % SPINNER.len()], Style::new().fg(ACCENT)),
            Span::raw(format!(" {b}… ")),
        ])
    } else if let Some(v) = &app.view {
        let expired = app.expired.contains(&v.name);
        let mut spans = vec![Span::raw(format!("{}@{}", v.server.username, v.name))];
        if expired {
            spans.push(Span::styled(" · token expired", Style::new().fg(Color::Red)));
        }
        spans.push(Span::styled(format!(" · synced {} ", ago(v.snap.synced_at, cache::now())), Style::new().fg(DIM)));
        Line::from(spans)
    } else {
        Line::from(Span::styled("no server open ", Style::new().fg(DIM)))
    };
    f.render_widget(Paragraph::new(right).alignment(Alignment::Right), area);
}

fn key_line(hints: &[(&str, &str)]) -> Line<'static> {
    let mut spans = vec![Span::raw(" ")];
    for (k, what) in hints {
        spans.push(Span::styled(k.to_string(), Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)));
        spans.push(Span::styled(format!(" {what}   "), Style::new().fg(Color::Gray)));
    }
    Line::from(spans)
}

fn block(title: impl Into<Line<'static>>, focused: bool) -> Block<'static> {
    let style = if focused { Style::new().fg(ACCENT) } else { Style::new().fg(DIM) };
    Block::bordered()
        .border_type(BorderType::Plain)
        .border_style(style)
        .title(title.into().style(Style::new().fg(Color::White).add_modifier(Modifier::BOLD)))
}

fn usage_color(ratio: f64) -> Color {
    if ratio >= HOT {
        Color::Red
    } else if ratio >= 0.70 {
        Color::Yellow
    } else {
        Color::Green
    }
}

fn highlight() -> Style {
    Style::new().bg(Color::Rgb(43, 74, 111)).fg(Color::White).add_modifier(Modifier::BOLD)
}

/// 9412 -> "9,412".
pub fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn bytes(n: u64) -> String {
    match n {
        0..1024 => format!("{n} B"),
        1024..1_048_576 => format!("{:.0} KB", n as f64 / 1024.0),
        _ => format!("{:.1} MB", n as f64 / 1_048_576.0),
    }
}

/// Pad or cut `s` to exactly `w` columns (counting chars, which is right for this UI's text).
fn fit(s: &str, w: usize) -> String {
    let n = s.chars().count();
    if n > w {
        let mut t: String = s.chars().take(w.saturating_sub(1)).collect();
        t.push('…');
        t
    } else {
        format!("{s}{}", " ".repeat(w - n))
    }
}

// ---------------------------------------------------------------- picker

fn status_symbol(app: &App, e: &Entry) -> Span<'static> {
    if app.needs_sign_in(e) {
        Span::styled("✖", Style::new().fg(Color::Red))
    } else if matches!(e.cache, CacheInfo::Ok { .. }) {
        Span::styled("●", Style::new().fg(Color::Green))
    } else {
        Span::styled("○", Style::new().fg(Color::Yellow))
    }
}

fn draw_picker(f: &mut Frame, app: &mut App, area: Rect) {
    let left_w = 32.min(area.width / 2).max(20);
    let [left, right] = Layout::horizontal([Constraint::Length(left_w), Constraint::Min(20)]).areas(area);

    let inner_w = left_w.saturating_sub(2 + HIGHLIGHT.len() as u16) as usize;
    let items: Vec<ListItem> = app
        .entries
        .iter()
        .map(|e| {
            let count = match e.cache {
                CacheInfo::Ok { subnets, .. } => thousands(subnets as u64),
                _ => String::new(),
            };
            let name_w = inner_w.saturating_sub(3 + count.len());
            ListItem::new(Line::from(vec![
                status_symbol(app, e),
                Span::raw(" "),
                Span::raw(fit(&e.name, name_w)),
                Span::raw(" "),
                Span::styled(count, Style::new().fg(DIM)),
            ]))
        })
        .collect();
    let list_block = block(" Servers ", app.form.is_none())
        .title_bottom(Line::from(vec![Span::styled(" a ", Style::new().fg(ACCENT)), Span::raw("add server ")]));
    let list = List::new(items).block(list_block).highlight_symbol(HIGHLIGHT).highlight_style(highlight());
    f.render_stateful_widget(list, left, &mut app.picker);

    if let Some(form) = &app.form {
        let server = match &form.kind {
            FormKind::SignIn(n) => app.entries.iter().find(|e| &e.name == n),
            FormKind::Add => None,
        };
        draw_form(f, form, server, right);
        return;
    }
    let Some(e) = app.selected() else {
        let p = Paragraph::new("No servers yet. Press a to add one.").block(block(" Welcome ", false));
        f.render_widget(p, right);
        return;
    };
    let label = |s: &str| Span::styled(format!("{s:<10}"), Style::new().fg(DIM));
    let now = cache::now();
    let session = if app.expired.contains(&e.name) {
        Span::styled("expired or revoked: sign in again", Style::new().fg(Color::Red))
    } else {
        match &e.session {
            Some(s) if s.expires.is_empty() => Span::styled("signed in", Style::new().fg(Color::Green)),
            Some(s) => Span::styled(
                format!("signed in, token valid until {} (server time)", s.expires),
                Style::new().fg(Color::Green),
            ),
            None => Span::styled("not signed in", Style::new().fg(Color::Yellow)),
        }
    };
    let cache_line = match e.cache {
        CacheInfo::Ok { synced_at, subnets, addresses, bytes: b } => Span::raw(format!(
            "{} subnets · {} addresses · {} · synced {}",
            thousands(subnets as u64),
            thousands(addresses as u64),
            bytes(b),
            ago(synced_at, now)
        )),
        CacheInfo::Missing => Span::styled("not cached yet", Style::new().fg(Color::Yellow)),
        CacheInfo::Outdated => Span::styled("from an older version; will re-sync", Style::new().fg(Color::Yellow)),
    };
    let ca = e.server.ca_file.as_ref().map_or("system trust store".to_owned(), |p| p.display().to_string());
    let action = if app.needs_sign_in(e) {
        vec![button("↵ Sign in")]
    } else if matches!(e.cache, CacheInfo::Ok { .. }) {
        vec![button("↵ Open dashboard"), Span::raw("   "), button("r Refresh cache")]
    } else {
        vec![button("↵ Fetch and open")]
    };
    let mut lines = vec![
        Line::from(vec![label("URL"), Span::raw(e.server.url.clone())]),
        Line::from(vec![label("User"), Span::raw(e.server.username.clone())]),
        Line::from(vec![label("App ID"), Span::raw(e.server.app_id.clone())]),
        Line::from(vec![label("CA"), Span::raw(ca)]),
        Line::raw(""),
        Line::from(vec![label("Session"), session]),
        Line::from(vec![label("Cache"), cache_line]),
        Line::raw(""),
        Line::from(action),
    ];
    if e.default {
        lines.insert(0, Line::from(Span::styled("default server", Style::new().fg(DIM))));
        lines.insert(1, Line::raw(""));
    }
    let title = Line::from(vec![Span::raw(" "), status_symbol(app, e), Span::raw(format!(" {} ", e.name))]);
    f.render_widget(
        Paragraph::new(lines)
            .block(block(title, false).padding(ratatui::widgets::Padding::horizontal(1)))
            .wrap(Wrap { trim: false }),
        right,
    );
}

fn button(s: &str) -> Span<'static> {
    Span::styled(format!("[ {s} ]"), Style::new().fg(ACCENT).add_modifier(Modifier::BOLD))
}

fn draw_form(f: &mut Frame, form: &Form, server: Option<&Entry>, area: Rect) {
    let title = match &form.kind {
        FormKind::SignIn(n) => format!(" Sign in to {n} "),
        FormKind::Add => " Add a phpIPAM server ".to_owned(),
    };
    let b = block(title, true).padding(ratatui::widgets::Padding::horizontal(1));
    let inner = b.inner(area);
    f.render_widget(b, area);

    let mut lines = Vec::new();
    if let Some(e) = server {
        lines.push(Line::styled(format!("{} · API app {}", e.server.url, e.server.app_id), Style::new().fg(DIM)));
    }
    lines.push(Line::styled("The password is used once to get a token and is never saved.", Style::new().fg(DIM)));
    lines.push(Line::raw(""));
    let input_w = inner.width.saturating_sub(12).min(48) as usize;
    let mut cursor = None;
    for (i, fld) in form.fields.iter().enumerate() {
        let focused = i == form.focus;
        let shown = fld.input.shown(fld.secret);
        let style = if focused {
            Style::new().fg(Color::White).bg(Color::Rgb(30, 36, 46))
        } else {
            Style::new().fg(Color::Gray)
        };
        let label_style =
            if focused { Style::new().fg(ACCENT).add_modifier(Modifier::BOLD) } else { Style::new().fg(DIM) };
        // Keep the cursor visible in long values by showing the tail.
        let n = shown.chars().count();
        let skip = n.saturating_sub(input_w.saturating_sub(1));
        let visible: String = shown.chars().skip(skip).collect();
        if focused {
            let col = fld.input.cursor.saturating_sub(skip) as u16;
            cursor = Some((inner.x + 12 + col, inner.y + lines.len() as u16));
        }
        lines.push(Line::from(vec![
            Span::styled(format!("{:<11} ", fld.label), label_style),
            Span::styled(fit(&visible, input_w), style),
            Span::styled(
                if fld.hint.is_empty() { String::new() } else { format!("  {}", fld.hint) },
                Style::new().fg(DIM),
            ),
        ]));
    }
    lines.push(Line::raw(""));
    if let Some(err) = &form.error {
        lines.push(Line::styled(err.clone(), Style::new().fg(Color::Red)));
        lines.push(Line::raw(""));
    }
    lines.push(Line::from(vec![button("↵ Sign in"), Span::styled("   Esc cancel", Style::new().fg(DIM))]));
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
    if let Some((x, y)) = cursor
        && x < inner.right()
        && y < inner.bottom()
    {
        f.set_cursor_position((x, y));
    }
}

// ---------------------------------------------------------------- main view

fn draw_view(f: &mut Frame, app: &mut App, area: Rect) {
    let v = app.view.as_mut().expect("view");
    let tree_w = 36.min(area.width / 2).max(24);
    let [left, right] = Layout::horizontal([Constraint::Length(tree_w), Constraint::Min(20)]).areas(area);
    draw_tree(f, v, left);
    if v.find.is_some() {
        draw_find(f, v, right);
        return;
    }
    match v.pane {
        Pane::Dashboard { .. } => draw_dashboard(f, v, right),
        Pane::Subnet { .. } => draw_subnet(f, v, right),
    }
}

fn pct_span(u: Usage) -> Span<'static> {
    Span::styled(format!("{:>4}", u.label()), Style::new().fg(usage_color(u.ratio())))
}

fn draw_tree(f: &mut Frame, v: &mut View, area: Rect) {
    let inner_w = area.width.saturating_sub(2 + HIGHLIGHT.len() as u16) as usize;
    let items: Vec<ListItem> = v
        .visible
        .iter()
        .map(|&i| {
            let n = &v.tree.nodes[i];
            let open = v.expanded.contains(&n.key);
            let marker = match (n.children.is_empty(), open) {
                (true, _) => "  ",
                (false, true) => "▾ ",
                (false, false) => "▸ ",
            };
            let indent = "  ".repeat(n.depth);
            let mut label = n.label.clone();
            if !n.children.is_empty() && !open {
                label.push_str(&format!(" ({})", n.children.len()));
            }
            let usage = match n.kind {
                Kind::Subnet(id) => v.index.usage(&v.snap, id),
                _ => None,
            };
            let right_w = if usage.is_some() { 5 } else { 0 };
            let left_w = inner_w.saturating_sub(right_w);
            let text = fit(&format!("{indent}{marker}{label}"), left_w);
            let mut style = match n.kind {
                Kind::Server => Style::new().add_modifier(Modifier::BOLD),
                Kind::Location(_) => Style::new().fg(Color::Magenta),
                Kind::Section(_) => Style::new().fg(Color::Blue).add_modifier(Modifier::BOLD),
                Kind::Subnet(id) if v.snap.subnet(id).is_some_and(|s| s.is_folder) => Style::new().italic(),
                Kind::Subnet(_) => Style::new(),
            };
            if n.context {
                style = Style::new().fg(DIM);
            }
            let mut spans = vec![Span::styled(text, style)];
            if let Some(u) = usage {
                spans.push(Span::raw(" "));
                spans.push(if n.context {
                    Span::styled(format!("{:>4}", u.label()), Style::new().fg(DIM))
                } else {
                    pct_span(u)
                });
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    let list = List::new(items)
        .block(block(" Tree ", v.focus == Focus::Tree && v.find.is_none()))
        .highlight_symbol(HIGHLIGHT)
        .highlight_style(highlight());
    f.render_stateful_widget(list, area, &mut v.tree_state);
}

fn scope_label(v: &View) -> String {
    let n = &v.tree.nodes[v.scope()];
    match n.kind {
        Kind::Server => "all".to_owned(),
        _ => n.label.clone(),
    }
}

fn subnet_place(v: &View, id: Id) -> String {
    let Some(s) = v.snap.subnet(id) else { return String::new() };
    let section = v.snap.section(s.section_id).map(|x| x.name.clone()).unwrap_or_default();
    match s.location.and_then(|l| v.snap.location(l)) {
        Some(l) => format!("{} · {section}", l.name),
        None => section,
    }
}

fn bar(ratio: f64, w: usize) -> String {
    let filled = ((ratio * w as f64).round() as usize).min(w);
    format!("{}{}", "█".repeat(filled), "░".repeat(w - filled))
}

fn draw_dashboard(f: &mut Frame, v: &mut View, area: Rect) {
    // The hot list takes what it needs (header, rows, borders), up to half the room.
    let hot_h = (v.stats.hot.len().max(1) as u16 + 3).min(area.height.saturating_sub(4) / 2).max(5);
    let [over, hot_a, recent_a] =
        Layout::vertical([Constraint::Length(4), Constraint::Length(hot_h), Constraint::Fill(1)]).areas(area);
    let st = &v.stats;
    let focused = v.focus == Focus::Pane;

    let ob = block(format!(" Overview · {} ", scope_label(v)), false);
    let inner = ob.inner(over);
    f.render_widget(ob, over);
    let [l1, l2] = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(inner);
    let num = |n: String| Span::styled(n, Style::new().add_modifier(Modifier::BOLD));
    let lbl = |s: &str| Span::styled(format!(" {s}   "), Style::new().fg(DIM));
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::raw(" "),
            num(thousands(st.subnets as u64)),
            lbl("subnets"),
            num(thousands(st.addresses)),
            lbl("addresses"),
            num(format!("{}", st.hot.len())),
            lbl("hot"),
        ])),
        l1,
    );
    let ratio = st.v4.ratio();
    let label = if st.v4.hosts > 0.0 {
        format!(" IPv4 used {} ({} of {}) ", st.v4.label(), thousands(st.v4.used), thousands(st.v4.hosts as u64))
    } else {
        " no IPv4 subnets here ".to_owned()
    };
    f.render_widget(
        LineGauge::default()
            .ratio(ratio)
            .label(label)
            .filled_style(Style::new().fg(usage_color(ratio)))
            .unfilled_style(Style::new().fg(DIM))
            .filled_symbol("█")
            .unfilled_symbol("░"),
        l2,
    );

    // Hot subnets.
    let rows: Vec<TRow> = st
        .hot
        .iter()
        .map(|&(id, u)| {
            let s = v.snap.subnet(id);
            TRow::new(vec![
                Cell::from(s.map(|s| s.cidr()).unwrap_or_default()),
                Cell::from(s.map(|s| s.description.clone()).unwrap_or_default()),
                Cell::from(Span::styled(subnet_place(v, id), Style::new().fg(DIM))),
                Cell::from(format!("{}/{}", thousands(u.used), thousands(u.hosts as u64))),
                Cell::from(Line::from(vec![
                    pct_span(u),
                    Span::raw(" "),
                    Span::styled(bar(u.ratio(), 10), Style::new().fg(usage_color(u.ratio()))),
                ])),
            ])
        })
        .collect();
    let empty = rows.is_empty();
    let table = Table::new(
        rows,
        [
            Constraint::Length(20),
            Constraint::Fill(2),
            Constraint::Fill(2),
            Constraint::Length(11),
            Constraint::Length(15),
        ],
    )
    .header(TRow::new(["SUBNET", "DESCRIPTION", "WHERE", "USED", "%"]).style(Style::new().fg(DIM)))
    .block(block(format!(" Hot subnets ({}% or more used) ", (HOT * 100.0) as u32), focused))
    .row_highlight_style(if focused { highlight() } else { Style::new() })
    .highlight_symbol(if focused { HIGHLIGHT } else { "   " })
    .highlight_spacing(HighlightSpacing::Always);
    if let Pane::Dashboard { hot } = &mut v.pane {
        f.render_stateful_widget(table, hot_a, hot);
    }
    if empty {
        let a = hot_a.inner(ratatui::layout::Margin { horizontal: 4, vertical: 2 });
        f.render_widget(Paragraph::new(Span::styled("Nothing is that full.", Style::new().fg(DIM))), a);
    }

    // Recent edits.
    let rows: Vec<TRow> = v
        .stats
        .recent
        .iter()
        .map(|e| match e {
            Edit::Address(i) => {
                let a = &v.snap.addresses[*i];
                let detail = [a.description.as_str(), a.owner.as_str()]
                    .iter()
                    .filter(|s| !s.is_empty())
                    .copied()
                    .collect::<Vec<_>>()
                    .join(" · ");
                TRow::new(vec![
                    Cell::from(short_date(&a.edit_date)),
                    Cell::from(Span::styled("address", Style::new().fg(Color::Blue))),
                    Cell::from(a.ip.clone()),
                    Cell::from(a.hostname.clone()),
                    Cell::from(detail),
                ])
            }
            Edit::Subnet(id) => {
                let s = v.snap.subnet(*id);
                TRow::new(vec![
                    Cell::from(s.map(|s| short_date(&s.edit_date)).unwrap_or_default()),
                    Cell::from(Span::styled("subnet", Style::new().fg(Color::Magenta))),
                    Cell::from(s.map(|s| s.cidr()).unwrap_or_default()),
                    Cell::from(""),
                    Cell::from(s.map(|s| s.description.clone()).unwrap_or_default()),
                ])
            }
        })
        .collect();
    let empty = rows.is_empty();
    let table = Table::new(
        rows,
        [
            Constraint::Length(16),
            Constraint::Length(8),
            Constraint::Length(20),
            Constraint::Fill(1),
            Constraint::Fill(2),
        ],
    )
    .header(TRow::new(["WHEN (SERVER)", "WHAT", "IP / SUBNET", "HOSTNAME", "DETAIL"]).style(Style::new().fg(DIM)))
    .block(block(" Recently edited ", false));
    f.render_widget(table, recent_a);
    if empty {
        let a = recent_a.inner(ratatui::layout::Margin::new(2, 2));
        f.render_widget(Paragraph::new(Span::styled("No edits recorded here.", Style::new().fg(DIM))), a);
    }
}

/// `2026-12-10 09:52:15` -> `2026-12-10 09:52`.
fn short_date(d: &str) -> String {
    d.chars().take(16).collect()
}

fn draw_subnet(f: &mut Frame, v: &mut View, area: Rect) {
    let Pane::Subnet { id, .. } = v.pane else { return };
    let [info, table_a] = Layout::vertical([Constraint::Length(4), Constraint::Min(3)]).areas(area);
    let s = v.snap.subnet(id).cloned();
    let usage = v.index.usage(&v.snap, id);

    let title = match &s {
        Some(s) if s.description.is_empty() => format!(" {} ", s.cidr()),
        Some(s) => format!(" {} · {} ", s.cidr(), s.description),
        None => " subnet ".to_owned(),
    };
    let ib = block(title, false);
    let inner = ib.inner(info);
    f.render_widget(ib, info);
    let [l1, l2] = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(inner);
    let mut facts: Vec<Span> = Vec::new();
    let mut fact = |k: &str, val: String| {
        if !val.is_empty() {
            facts.push(Span::styled(format!(" {k} "), Style::new().fg(DIM)));
            facts.push(Span::raw(format!("{val}  ")));
        }
    };
    if let Some(s) = &s {
        fact("section", v.snap.section(s.section_id).map(|x| x.name.clone()).unwrap_or_default());
        fact("location", s.location.and_then(|l| v.snap.location(l)).map(|l| l.name.clone()).unwrap_or_default());
        fact(
            "VLAN",
            s.vlan_id.and_then(|i| v.snap.vlan(i)).map(|x| format!("{} {}", x.number, x.name)).unwrap_or_default(),
        );
        fact("master", s.master_subnet_id.and_then(|m| v.snap.subnet(m)).map(|m| m.cidr()).unwrap_or_default());
        fact("id", s.id.to_string());
    }
    f.render_widget(Paragraph::new(Line::from(facts)), l1);
    if let Some(u) = usage {
        let label = if u.hosts >= 1e15 {
            format!(" {} used ", thousands(u.used))
        } else {
            format!(" {} used ({} of {}) ", u.label(), thousands(u.used), thousands(u.hosts as u64))
        };
        f.render_widget(
            LineGauge::default()
                .ratio(u.ratio())
                .label(label)
                .filled_style(Style::new().fg(usage_color(u.ratio())))
                .unfilled_style(Style::new().fg(DIM))
                .filled_symbol("█")
                .unfilled_symbol("░"),
            l2,
        );
    }

    let focused = v.focus == Focus::Pane;
    let Pane::Subnet { rows, table, .. } = &mut v.pane else { return };
    let ip_w = rows
        .iter()
        .map(|r| match r {
            Row::Address(i) => v.snap.addresses[*i].ip.len(),
            Row::Free { first, .. } => first.len(),
        })
        .max()
        .unwrap_or(15)
        .max(10) as u16;
    let count = rows.iter().filter(|r| matches!(r, Row::Address(_))).count();
    let trows: Vec<TRow> = rows
        .iter()
        .map(|r| match r {
            Row::Address(i) => {
                let a = &v.snap.addresses[*i];
                let state = a.tag.and_then(|t| v.snap.tag_name(t)).unwrap_or("").to_owned();
                let state_style = match state.as_str() {
                    "Used" => Style::new().fg(Color::Green),
                    "Offline" => Style::new().fg(Color::Red),
                    "Reserved" => Style::new().fg(Color::Blue),
                    "DHCP" => Style::new().fg(Color::Gray),
                    _ => Style::new(),
                };
                let mut host = a.hostname.clone();
                if a.is_gateway {
                    host.push_str(" (gw)");
                }
                TRow::new(vec![
                    Cell::from(a.ip.clone()),
                    Cell::from(host),
                    Cell::from(Span::styled(state, state_style)),
                    Cell::from(a.mac.clone()),
                    Cell::from(a.owner.clone()),
                    Cell::from(a.description.clone()),
                ])
            }
            Row::Free { first, last, count } => {
                let (what, range) = if *count == 1 {
                    ("(free)".to_owned(), String::new())
                } else {
                    (format!("({} free)", thousands(*count as u64)), format!("through {last}"))
                };
                let cells = vec![first.clone(), what, String::new(), String::new(), String::new(), range];
                TRow::new(cells).style(Style::new().fg(DIM))
            }
        })
        .collect();
    let empty = trows.is_empty();
    let t = Table::new(
        trows,
        [
            Constraint::Length(ip_w),
            Constraint::Fill(2),
            Constraint::Length(9),
            Constraint::Length(17),
            Constraint::Length(10),
            Constraint::Fill(3),
        ],
    )
    .header(TRow::new(["IP", "HOSTNAME", "STATE", "MAC", "OWNER", "DESCRIPTION"]).style(Style::new().fg(DIM)))
    .block(block(format!(" Addresses ({count}) "), focused))
    .row_highlight_style(if focused { highlight() } else { Style::new().add_modifier(Modifier::BOLD) })
    .highlight_symbol(HIGHLIGHT);
    f.render_stateful_widget(t, table_a, table);
    if empty {
        let a = table_a.inner(ratatui::layout::Margin::new(2, 2));
        f.render_widget(Paragraph::new(Span::styled("No addresses in this subnet.", Style::new().fg(DIM))), a);
    }
}

fn draw_find(f: &mut Frame, v: &mut View, area: Rect) {
    let Some(fd) = &v.find else { return };
    let rows: Vec<TRow> = fd
        .hits
        .iter()
        .map(|h| match h {
            Hit::Subnet(id) => {
                let s = v.snap.subnet(*id);
                TRow::new(vec![
                    Cell::from(Span::styled("subnet", Style::new().fg(Color::Magenta))),
                    Cell::from(s.map(|s| s.cidr()).unwrap_or_default()),
                    Cell::from(s.map(|s| s.description.clone()).unwrap_or_default()),
                    Cell::from(Span::styled(subnet_place(v, *id), Style::new().fg(DIM))),
                ])
            }
            Hit::Address(i) => {
                let a = &v.snap.addresses[*i];
                let name = if a.hostname.is_empty() { a.description.clone() } else { a.hostname.clone() };
                let place = v.snap.subnet(a.subnet_id).map(|s| s.cidr()).unwrap_or_default();
                let place = format!("{place} · {}", subnet_place(v, a.subnet_id));
                TRow::new(vec![
                    Cell::from(Span::styled("address", Style::new().fg(Color::Blue))),
                    Cell::from(a.ip.clone()),
                    Cell::from(name),
                    Cell::from(Span::styled(place, Style::new().fg(DIM))),
                ])
            }
        })
        .collect();
    let title = if fd.input.value.trim().is_empty() {
        " Find: type an IP, subnet, hostname, MAC, owner or description ".to_owned()
    } else {
        format!(" Find “{}”: {} result{} ", fd.input.value.trim(), rows.len(), if rows.len() == 1 { "" } else { "s" })
    };
    let t = Table::new(rows, [Constraint::Length(8), Constraint::Length(24), Constraint::Fill(1), Constraint::Fill(1)])
        .header(TRow::new(["TYPE", "IP / SUBNET", "NAME", "WHERE"]).style(Style::new().fg(DIM)))
        .block(block(title, true))
        .row_highlight_style(highlight())
        .highlight_symbol(HIGHLIGHT);
    if let Some(fd) = &mut v.find {
        f.render_stateful_widget(t, area, &mut fd.table);
    }
}

fn draw_find_bar(f: &mut Frame, app: &App, area: Rect) {
    let Some(fd) = app.view.as_ref().and_then(|v| v.find.as_ref()) else { return };
    let line = Line::from(vec![
        Span::styled(" / ", Style::new().fg(Color::Black).bg(ACCENT).add_modifier(Modifier::BOLD)),
        Span::raw(" "),
        Span::raw(fd.input.value.clone()),
    ]);
    f.render_widget(Paragraph::new(line), area);
    let hint = Line::from(vec![
        Span::styled("↵", Style::new().fg(ACCENT)),
        Span::styled(" results  ", Style::new().fg(DIM)),
        Span::styled("Esc", Style::new().fg(ACCENT)),
        Span::styled(" close ", Style::new().fg(DIM)),
    ]);
    f.render_widget(Paragraph::new(hint).alignment(Alignment::Right), area);
    f.set_cursor_position((area.x + 4 + fd.input.cursor as u16, area.y));
}

fn draw_help(f: &mut Frame, in_view: bool) {
    let area = f.area();
    let w = 64.min(area.width.saturating_sub(4));
    let h = 22.min(area.height.saturating_sub(2));
    let popup = Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h };
    let k = |key: &str, what: &str| {
        Line::from(vec![
            Span::styled(format!("  {key:<12}"), Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)),
            Span::raw(what.to_owned()),
        ])
    };
    let mut lines = vec![];
    if in_view {
        lines.extend([
            k("↑↓ j k", "move"),
            k("→ l / ← h", "expand / collapse, or go to parent"),
            k("Space", "expand or collapse"),
            k("↵", "open the subnet (address table)"),
            k("Tab", "switch between tree and main pane"),
            k("/", "find a subnet, IP, hostname, MAC or owner"),
            k("r", "refresh the cache from phpIPAM"),
            k("Esc", "back: table > dashboard > servers"),
            k("s", "server list"),
            k("q", "quit"),
            Line::raw(""),
            Line::styled("  The dashboard describes whatever the tree has selected.", Style::new().fg(DIM)),
            Line::styled("  Usage = addresses / usable hosts, from the local cache.", Style::new().fg(DIM)),
        ]);
    } else {
        lines.extend([
            k("↑↓ j k", "move"),
            k("↵", "open: sign in, fetch or open the dashboard"),
            k("a", "add a server"),
            k("r", "refresh the cache"),
            k("d", "delete the local cache"),
            k("l", "sign out (forgets the token on this computer)"),
            k("q", "quit"),
        ]);
    }
    lines.push(Line::raw(""));
    lines.push(Line::styled("  Read-only: nothing here changes phpIPAM.", Style::new().fg(DIM)));
    lines.push(Line::styled("  Press any key to close.", Style::new().fg(DIM)));
    f.render_widget(Clear, popup);
    f.render_widget(Paragraph::new(Text::from(lines)).block(block(" Keys ", true)), popup);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::app::tests::{entry, key, open_lab, store};
    use ratatui::{Terminal, backend::TestBackend, crossterm::event::KeyCode};

    fn screen(app: &mut App, w: u16, h: u16) -> String {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| draw(f, app)).unwrap();
        let buf = term.backend().buffer().clone();
        let mut out = String::new();
        for y in 0..h {
            for x in 0..w {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn picker_shows_server_status() {
        let st = store(vec![entry("lab", true, true), entry("prod", false, false)]);
        let (mut app, _) = App::new(Box::new(st), None);
        let s = screen(&mut app, 100, 20);
        assert!(s.contains("● lab"), "{s}");
        assert!(s.contains("✖ prod"), "{s}");
        assert!(s.contains("11 subnets · 33 addresses"), "{s}");
        assert!(s.contains("Open dashboard"), "{s}");
    }

    #[test]
    fn dashboard_shows_overview_hot_and_recent() {
        let mut app = open_lab();
        let s = screen(&mut app, 120, 30);
        assert!(s.contains("lab ▸ dashboard"), "{s}");
        assert!(s.contains("Overview · all"), "{s}");
        assert!(s.contains("10.20.1.0/28"), "{s}");
        assert!(s.contains("VPN pool"), "{s}");
        assert!(s.contains("93%"), "{s}");
        assert!(s.contains("Recently edited"), "{s}");
        assert!(s.contains("db01.dc"), "{s}");
        assert!(s.contains("Amsterdam DC"), "{s}");
    }

    #[test]
    fn subnet_table_shows_addresses_and_free_space() {
        let mut app = open_lab();
        app.on_key(key(KeyCode::Tab));
        app.on_key(key(KeyCode::Enter));
        let s = screen(&mut app, 120, 30);
        assert!(s.contains("lab ▸ 10.20.1.0/28"), "{s}");
        assert!(s.contains("vpn-13"), "{s}");
        assert!(s.contains("DHCP"), "{s}");
        assert!(s.contains("(free)"), "{s}");
        assert!(s.contains("93% used (13 of 14)"), "{s}");
    }

    #[test]
    fn narrow_terminal_does_not_panic() {
        let mut app = open_lab();
        for (w, h) in [(40, 10), (20, 5), (80, 24)] {
            screen(&mut app, w, h);
        }
        app.on_key(key(KeyCode::Char('?')));
        screen(&mut app, 30, 8);
    }

    #[test]
    fn thousands_groups_digits() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(9412), "9,412");
        assert_eq!(thousands(1234567), "1,234,567");
    }
}
