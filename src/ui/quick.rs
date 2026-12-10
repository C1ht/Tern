//! Quick Connect: the Ctrl K palette for hosts, snippets and one-off connections.

use gpui::{
    Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding, SharedString,
    Subscription, Window, actions, div, prelude::*, px,
};
use uuid::Uuid;

use super::hosts::{HostsPage, Store};
use super::input::{InputEvent, TextInput};
use super::{dialog, icon, mono};
use crate::assets::Icon;
use crate::theme::{MONO_FONT, Palette};
use crate::vault::{Auth, Host, Snippet};

actions!(quick, [QuickPrev, QuickNext, QuickBrowse, QuickClose]);

pub fn bind_keys(cx: &mut gpui::App) {
    let c = Some("QuickConnect");
    cx.bind_keys([
        KeyBinding::new("up", QuickPrev, c),
        KeyBinding::new("down", QuickNext, c),
        KeyBinding::new("tab", QuickBrowse, c),
        KeyBinding::new("escape", QuickClose, c),
    ]);
}

pub enum QuickEvent {
    Close,
    Connect(Host),
    BrowseFiles(Host),
    RunSnippet(Snippet),
    /// Open the new host form, filled in from what was typed.
    NewHost(Host),
}

/// The terminal a snippet would run in.
#[derive(Clone)]
pub struct Target {
    pub name: String,
    pub group: String,
}

#[derive(Clone)]
enum Item {
    Host { host: Host, live: bool },
    Snippet(Snippet),
    /// Connect to what was typed without saving it.
    Adhoc(Host),
    NewHost(Host),
}

impl Item {
    fn section(&self) -> &'static str {
        match self {
            Item::Host { .. } => "Hosts",
            Item::Snippet(_) => "Snippets",
            Item::Adhoc(_) | Item::NewHost(_) => "Actions",
        }
    }
}

pub struct QuickConnect {
    store: Entity<Store>,
    input: Entity<TextInput>,
    target: Option<Target>,
    selected: usize,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<QuickEvent> for QuickConnect {}

impl Focusable for QuickConnect {
    fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }
}

/// Reads a one-off destination: `host`, `user@host`, `user@host:port`, or the same
/// written as an ssh command (`ssh -p 2222 user@host`).
pub fn parse_destination(text: &str) -> Option<Host> {
    let mut words = text.split_whitespace().peekable();
    if words.peek() == Some(&"ssh") {
        words.next();
    }
    let mut port = None;
    let mut target = None;
    while let Some(word) = words.next() {
        if word == "-p" {
            port = Some(words.next()?.parse::<u16>().ok().filter(|p| *p > 0)?);
        } else if let Some(p) = word.strip_prefix("-p") {
            port = Some(p.parse::<u16>().ok().filter(|p| *p > 0)?);
        } else if word.starts_with('-') || target.is_some() {
            return None;
        } else {
            target = Some(word);
        }
    }
    let target = target?;
    let (user, rest) = match target.rsplit_once('@') {
        Some((user, rest)) if !user.is_empty() => (user.to_string(), rest),
        Some(_) => return None,
        None => (String::new(), target),
    };
    // An IPv6 address in brackets may carry a port after it.
    let (hostname, inline_port) = if let Some(inner) = rest.strip_prefix('[') {
        let (address, after) = inner.split_once(']')?;
        let port = match after.strip_prefix(':') {
            Some(p) => Some(p.parse::<u16>().ok().filter(|p| *p > 0)?),
            None if after.is_empty() => None,
            None => return None,
        };
        (address.to_string(), port)
    } else if rest.matches(':').count() == 1 {
        let (host, p) = rest.split_once(':')?;
        (host.to_string(), Some(p.parse::<u16>().ok().filter(|p| *p > 0)?))
    } else {
        (rest.to_string(), None)
    };
    let valid = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':');
    if hostname.is_empty() || !hostname.chars().all(valid) {
        return None;
    }
    Some(Host {
        hostname,
        port: port.or(inline_port).unwrap_or(22),
        username: user,
        ..blank_host()
    })
}

fn blank_host() -> Host {
    Host {
        id: Uuid::new_v4(),
        label: String::new(),
        group: String::new(),
        hostname: String::new(),
        port: 22,
        username: String::new(),
        auth: Auth::Auto,
        identity: None,
        os: None,
        last_connected: None,
    }
}

impl QuickConnect {
    pub fn new(store: Entity<Store>, target: Option<Target>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| TextInput::new("Search hosts and snippets, or type user@host", 0, cx).bare().height(24.));
        let subscriptions = vec![cx.subscribe_in(&input, window, |this, _, event: &InputEvent, _, cx| match event {
            InputEvent::Changed => {
                this.selected = 0;
                cx.notify();
            }
            InputEvent::Submit => this.activate(false, cx),
        })];
        window.focus(&input.read(cx).focus_handle(cx));
        Self {
            store,
            input,
            target,
            selected: 0,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    fn items(&self, cx: &gpui::App) -> Vec<Item> {
        let query = self.input.read(cx).text().trim().to_string();
        let needle = query.to_lowercase();
        let store = self.store.read(cx);
        let data = &store.vault.data;
        let matches = |hay: String| needle.is_empty() || hay.to_lowercase().contains(&needle);

        let mut hosts: Vec<&Host> = data
            .hosts
            .iter()
            .filter(|h| matches(format!("{} {} {} {}", h.label, h.hostname, h.username, h.group)))
            .collect();
        // Open hosts first, then the most recently used, then by name.
        hosts.sort_by(|a, b| {
            store
                .live
                .contains(&b.id)
                .cmp(&store.live.contains(&a.id))
                .then(b.last_connected.cmp(&a.last_connected))
                .then_with(|| a.display_name().to_lowercase().cmp(&b.display_name().to_lowercase()))
        });
        let mut items: Vec<Item> = hosts
            .into_iter()
            .take(if needle.is_empty() { 6 } else { 8 })
            .map(|h| Item::Host {
                host: h.clone(),
                live: store.live.contains(&h.id),
            })
            .collect();

        if let Some(target) = &self.target {
            let snippets = data
                .snippets
                .iter()
                .filter(|s| s.in_quick_connect)
                .filter(|s| s.runs_on.trim().is_empty() || s.runs_on.trim() == target.group.trim())
                .filter(|s| matches(format!("{} {}", s.name, s.command)))
                .take(if needle.is_empty() { 4 } else { 6 })
                .cloned()
                .map(Item::Snippet);
            items.extend(snippets);
        }

        if !needle.is_empty() {
            if let Some(host) = parse_destination(&query) {
                items.push(Item::Adhoc(host));
            }
            let mut draft = parse_destination(&query).unwrap_or_else(blank_host);
            if !query.contains(char::is_whitespace) && !query.contains('@') {
                draft.label = query.clone();
            }
            items.push(Item::NewHost(draft));
        }
        items
    }

    fn move_by(&mut self, delta: isize, cx: &mut Context<Self>) {
        let count = self.items(cx).len();
        if count == 0 {
            return;
        }
        self.selected = (self.selected as isize + delta).rem_euclid(count as isize) as usize;
        cx.notify();
    }

    fn activate(&mut self, browse: bool, cx: &mut Context<Self>) {
        let items = self.items(cx);
        let Some(item) = items.get(self.selected).or(items.first()).cloned() else {
            return;
        };
        self.activate_item(item, browse, cx);
    }

    fn activate_item(&mut self, item: Item, browse: bool, cx: &mut Context<Self>) {
        let event = match item {
            Item::Host { host, .. } | Item::Adhoc(host) if browse => QuickEvent::BrowseFiles(host),
            Item::Host { host, .. } | Item::Adhoc(host) => QuickEvent::Connect(host),
            Item::Snippet(snippet) => QuickEvent::RunSnippet(snippet),
            Item::NewHost(host) => QuickEvent::NewHost(host),
        };
        cx.emit(event);
    }

    fn render_item(&self, index: usize, item: &Item, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let selected = index == self.selected;
        let (tile, title, detail, action): (gpui::AnyElement, String, String, &'static str) = match item {
            Item::Host { host, live } => (
                HostsPage::tile(host, 28.).into_any_element(),
                host.display_name().to_string(),
                if *live { format!("{} · connected", host.address()) } else { host.address() },
                "Connect",
            ),
            Item::Snippet(snippet) => (
                glyph_tile(Icon::Terminal).into_any_element(),
                snippet.display_name().to_string(),
                snippet.command.lines().next().unwrap_or_default().to_string(),
                "Run",
            ),
            Item::Adhoc(host) => {
                let address = if host.username.is_empty() {
                    host.hostname.clone()
                } else {
                    format!("{}@{}", host.username, host.hostname)
                };
                (
                    glyph_tile(Icon::Power).into_any_element(),
                    format!("Connect to “{address}”"),
                    if host.port == 22 { format!("ssh {address}") } else { format!("ssh -p {} {address}", host.port) },
                    "Connect",
                )
            }
            Item::NewHost(host) => (
                glyph_tile(Icon::Plus).into_any_element(),
                if host.label.is_empty() {
                    "New host…".to_string()
                } else {
                    format!("New host named “{}”", host.label)
                },
                "Save it to your hosts".to_string(),
                "Open",
            ),
        };
        let mono_detail = !matches!(item, Item::NewHost(_));
        let clicked = item.clone();
        div()
            .id(SharedString::from(format!("quick-{index}")))
            .h(px(46.))
            .mx(px(6.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(12.))
            .rounded(px(8.))
            .cursor_pointer()
            .when(selected, |d| d.bg(Palette::selected()))
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                if this.selected != index {
                    this.selected = index;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.activate_item(clicked.clone(), false, cx)))
            .child(tile)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_baseline()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_none()
                            .max_w(px(260.))
                            .truncate()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(Palette::text())
                            .child(title),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .text_color(Palette::text_muted())
                            .when(mono_detail, |d| d.font_family(MONO_FONT).text_size(px(12.)))
                            .child(detail),
                    ),
            )
            .when(selected, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(12.5))
                        .text_color(Palette::text_muted())
                        .child(action)
                        .child(key("↵")),
                )
            })
    }
}

fn glyph_tile(glyph: Icon) -> gpui::Div {
    div()
        .size(px(28.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(8.))
        .bg(Palette::control())
        .child(icon(glyph).size(px(14.)).text_color(Palette::text_muted()))
}

/// A key cap, like the ones in the footer.
fn key(label: &'static str) -> gpui::Div {
    div()
        .h(px(20.))
        .min_w(px(20.))
        .px(px(5.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.))
        .border_1()
        .border_color(Palette::border())
        .bg(Palette::control())
        .text_size(px(11.))
        .text_color(Palette::text_muted())
        .child(label)
}

impl Render for QuickConnect {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let items = self.items(cx);
        if self.selected >= items.len() {
            self.selected = items.len().saturating_sub(1);
        }
        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        let mut last_section = "";
        for (i, item) in items.iter().enumerate() {
            if item.section() != last_section {
                last_section = item.section();
                rows.push(
                    div()
                        .px(px(16.))
                        .pt(px(if i == 0 { 8. } else { 12. }))
                        .pb(px(4.))
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(Palette::text_muted())
                        .child(last_section)
                        .into_any_element(),
                );
            }
            rows.push(self.render_item(i, item, cx).into_any_element());
        }
        let empty = items.is_empty();
        let browsable = matches!(items.get(self.selected), Some(Item::Host { .. } | Item::Adhoc(_)));
        let snippet_note = self.target.as_ref().map(|t| format!("Snippets run in {}", t.name));

        dialog(640.)
            .key_context("QuickConnect")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &QuickPrev, _, cx| this.move_by(-1, cx)))
            .on_action(cx.listener(|this, _: &QuickNext, _, cx| this.move_by(1, cx)))
            .on_action(cx.listener(|this, _: &QuickBrowse, _, cx| this.activate(true, cx)))
            .on_action(cx.listener(|_, _: &QuickClose, _, cx| cx.emit(QuickEvent::Close)))
            .child(
                div()
                    .h(px(54.))
                    .px(px(18.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .border_b_1()
                    .border_color(Palette::border())
                    .child(icon(Icon::Search).size(px(16.)).text_color(Palette::text_muted()))
                    .child(div().flex_1().min_w_0().child(self.input.clone()))
                    .child(key("Esc")),
            )
            .child(
                div()
                    .id("quick-items")
                    .max_h(px(420.))
                    .overflow_y_scroll()
                    .pb(px(6.))
                    .when(empty, |d| {
                        d.child(
                            div()
                                .px(px(18.))
                                .py(px(22.))
                                .text_size(px(13.))
                                .text_color(Palette::text_muted())
                                .child("No hosts yet. Type an address like root@192.168.1.10 to connect."),
                        )
                    })
                    .children(rows),
            )
            .child(
                div()
                    .h(px(38.))
                    .px(px(16.))
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .border_t_1()
                    .border_color(Palette::border())
                    .bg(Palette::sidebar())
                    .text_size(px(12.))
                    .text_color(Palette::text_muted())
                    .child(div().flex().items_center().gap(px(6.)).child(key("↑")).child(key("↓")).child("Navigate"))
                    .child(div().flex().items_center().gap(px(6.)).child(key("↵")).child("Open"))
                    .when(browsable, |d| {
                        d.child(div().flex().items_center().gap(px(6.)).child(key("Tab")).child("Browse files"))
                    })
                    .child(div().flex_1())
                    .when_some(snippet_note, |d, note| d.child(mono(note).text_size(px(11.5)).font_family(crate::theme::UI_FONT))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::parse_destination;

    #[test]
    fn destinations() {
        let h = parse_destination("root@10.0.0.5").unwrap();
        assert_eq!((h.username.as_str(), h.hostname.as_str(), h.port), ("root", "10.0.0.5", 22));
        let h = parse_destination("deploy@web-01.example.com:2222").unwrap();
        assert_eq!((h.username.as_str(), h.hostname.as_str(), h.port), ("deploy", "web-01.example.com", 2222));
        let h = parse_destination("ssh -p 2200 ops@bastion").unwrap();
        assert_eq!((h.username.as_str(), h.hostname.as_str(), h.port), ("ops", "bastion", 2200));
        let h = parse_destination("db").unwrap();
        assert_eq!((h.username.as_str(), h.hostname.as_str(), h.port), ("", "db", 22));
        let h = parse_destination("me@[fe80::1]:22").unwrap();
        assert_eq!(h.hostname, "fe80::1");
        let h = parse_destination("fe80::1").unwrap();
        assert_eq!((h.hostname.as_str(), h.port), ("fe80::1", 22));
        assert!(parse_destination("two words").is_none());
        assert!(parse_destination("host:notaport").is_none());
        assert!(parse_destination("@host").is_none());
        assert!(parse_destination("ssh -v host").is_none());
    }
}
