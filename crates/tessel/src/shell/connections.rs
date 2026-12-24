use super::cards::*;
use super::*;
use crate::back::{Back, Came};
use gpui_kit::component::Icon;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tessel_proto::connection::{Connection, Does, Mode, SignIn, Status, Use};
use tessel_proto::{Request, Response};

const ADDING: &str = "connection";
const NAMED: usize = 8;
const LATELY: usize = 5;

#[derive(Default)]
pub(crate) struct Known {
    pub on: Vec<Connection>,
    pub shelf: Vec<Connection>,
    pub uses: Vec<Use>,
}

pub(crate) struct ConnectionPage {
    pub known: Option<Known>,
    pub open: Option<String>,
    pub busy: Option<String>,
    pub away: Option<String>,
    pub sure: Option<String>,
    pub rekey: Option<String>,
    pub clear: bool,
    pub name: Entity<InputState>,
    pub server: Entity<InputState>,
    pub key: Entity<InputState>,
    back: Option<Back>,
    turn: Arc<AtomicU64>,
}

impl ConnectionPage {
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        Self {
            known: None,
            open: None,
            busy: None,
            away: None,
            sure: None,
            rekey: None,
            clear: false,
            name: cx.new(|cx| InputState::new(window, cx).placeholder("Linear")),
            server: cx.new(|cx| InputState::new(window, cx).placeholder("https://mcp.linear.app/mcp")),
            key: cx.new(|cx| InputState::new(window, cx).placeholder("Paste it here").masked(true)),
            back: None,
            turn: Arc::default(),
        }
    }

    pub fn waiting(&self) -> Vec<&Connection> {
        self.known.iter().flat_map(|k| &k.on).filter(|c| matches!(c.status, Status::SignIn | Status::Failed { .. } | Status::Off) && depended_on(c)).collect()
    }

    pub fn happening(&self, event: &str) -> Option<&str> {
        let (id, what) = event.split_once('/')?;
        let known = self.known.as_ref()?;
        known.on.iter().chain(&known.shelf).find(|c| c.id == id)?.events.iter().find(|e| e.id == what).map(|e| e.name.as_str())
    }

    fn find(&self, id: &str) -> Option<&Connection> {
        self.known.as_ref()?.on.iter().find(|c| c.id == id)
    }
}

fn depended_on(c: &Connection) -> bool {
    !c.teams.is_empty() || c.events.iter().any(|e| !e.starts.is_empty())
}

fn wanting(c: &Connection) -> (String, &'static str) {
    match (&c.status, c.sign_in) {
        (Status::Failed { .. }, _) => (format!("{} can't be reached", c.name), "Look"),
        (Status::Off, _) => (format!("{} is off", c.name), "Look"),
        (_, SignIn::Key) => (format!("{} needs a key", c.name), "Add key"),
        _ => (format!("Sign in to {}{}", c.name, if c.used_ms.is_some() { " again" } else { "" }), "Sign in"),
    }
}

fn uses(t: &tessel_proto::team::Team, id: &str) -> bool {
    let starts = |on: &tessel_proto::Trigger| matches!(on, tessel_proto::Trigger::Event { event } if event.split_once('/').is_some_and(|(c, _)| c == id));
    t.access.as_ref().is_some_and(|a| a.servers.contains_key(id)) || t.workflows.iter().flat_map(|w| &w.on).any(starts)
}

fn does(c: &Connection, what: Does) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in c.tools.iter().filter(|t| t.does == what || (what == Does::Write && t.does == Does::Unknown)) {
        let said = if what == Does::Write { super::able::plain(&t.name, &c.id) } else { super::able::object(&t.name, &c.id) };
        if !out.contains(&said) {
            out.push(said);
        }
    }
    out
}

fn named(all: &[String], most: usize) -> String {
    if all.len() <= most + 1 { all.join(", ") } else { format!("{} and {} more", all[..most].join(", "), all.len() - most) }
}

fn when_used(mode: Mode, what: Does) -> &'static str {
    match (what, mode) {
        (Does::Read, _) => "On its own",
        (_, Mode::Read) => "Off",
        (Does::Write | Does::Unknown, Mode::Go) => "On its own",
        _ => "Asks you",
    }
}

fn mode_id(m: Mode) -> &'static str {
    match m {
        Mode::Read => "read",
        Mode::Go => "go",
        Mode::Ask | Mode::Unknown => "ask",
    }
}

impl Shell {
    pub(crate) fn connection_ask(&mut self, id: &str, req: Request, cx: &mut Context<Self>) {
        self.connection_page.busy = Some(id.to_owned());
        self.connection_page.sure = None;
        self.cmd(Cmd::Ask { tag: "connections", req });
        cx.notify();
    }

    pub(crate) fn connections_answer(&mut self, result: Result<Response, String>, cx: &mut Context<Self>) {
        let page = &mut self.connection_page;
        page.busy = None;
        match result {
            Ok(Response::Connections { connections, shelf, uses, added }) => {
                page.known = Some(Known { on: connections, shelf, uses });
                if page.away.as_ref().is_some_and(|id| page.find(id).is_none_or(|c| c.status == Status::On)) {
                    page.away = None;
                }
                if page.open.as_ref().is_some_and(|id| page.find(id).is_none()) {
                    page.open = None;
                }
                if page.rekey.as_ref().is_some_and(|id| page.find(id).is_none_or(|c| c.status != Status::SignIn)) && added.is_none() {
                    page.rekey = None;
                    page.clear = true;
                }
                if let Some(id) = added {
                    page.clear = true;
                    page.open = Some(id.clone());
                    let how = page.find(&id).filter(|c| c.status == Status::SignIn).map(|c| c.sign_in);
                    if self.settings_adding == Some(ADDING) {
                        self.settings_adding = None;
                    }
                    if how == Some(SignIn::Browser) {
                        self.connection_sign_in(&id, cx);
                    }
                }
            }
            Ok(Response::ConnectionUrl { url }) => {
                let safe = url::Url::parse(&url).is_ok_and(|u| u.scheme() == "https" || (u.scheme() == "http" && matches!(u.host_str(), Some("localhost" | "127.0.0.1"))));
                if safe {
                    self.connection_wait(cx);
                    super::open_url(cx, &url);
                } else {
                    page.back = None;
                    page.away = None;
                    self.error = Some("Its sign-in page isn't at a safe address, so it wasn't opened.".into());
                }
            }
            Ok(_) => {}
            Err(e) => {
                page.known.get_or_insert_default();
                page.away = None;
                page.back = None;
                page.turn.fetch_add(1, Ordering::Relaxed);
                self.error = Some(e);
            }
        }
        cx.notify();
    }

    pub(crate) fn connection_sign_in(&mut self, id: &str, cx: &mut Context<Self>) {
        let back = match crate::back::listen() {
            Ok(back) => back,
            Err(e) => {
                self.error = Some(format!("The browser has no way back to tessel: {e}"));
                cx.notify();
                return;
            }
        };
        self.connection_page.turn.fetch_add(1, Ordering::Relaxed);
        let address = back.address.clone();
        self.connection_page.back = Some(back);
        self.connection_page.away = Some(id.to_owned());
        self.connection_ask(id, Request::ConnectionSignIn { id: id.to_owned(), back: address }, cx);
    }

    fn connection_wait(&mut self, cx: &mut Context<Self>) {
        let page = &mut self.connection_page;
        let (Some(back), Some(of)) = (page.back.take(), page.away.clone()) else { return };
        let turn = page.turn.clone();
        let mine = turn.load(Ordering::Relaxed);
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(back.wait(|| turn.load(Ordering::Relaxed) == mine));
        });
        cx.spawn(async move |this, cx| {
            let came = rx.await.ok().flatten();
            let _ = this.update(cx, |this, cx| {
                if this.connection_page.turn.load(Ordering::Relaxed) == mine {
                    this.connection_back(&of, came, cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn connection_back(&mut self, id: &str, came: Option<Came>, cx: &mut Context<Self>) {
        match came {
            Some(Came::Code { code, state }) => self.connection_ask(id, Request::ConnectionSignedIn { id: id.to_owned(), code, state }, cx),
            Some(Came::No(why)) => {
                self.connection_page.away = None;
                self.error = Some(format!("Sign-in didn't finish: {why}"));
            }
            None => self.connection_page.away = None,
        }
        cx.notify();
    }

    fn connection_cancel(&mut self, cx: &mut Context<Self>) {
        self.connection_page.turn.fetch_add(1, Ordering::Relaxed);
        self.connection_page.back = None;
        self.connection_page.away = None;
        cx.notify();
    }

    pub(crate) fn connection_new(&mut self, cx: &mut Context<Self>) {
        let read = |e: &Entity<InputState>| e.read(cx).value().trim().to_owned();
        let (name, server) = (read(&self.connection_page.name), read(&self.connection_page.server));
        if !name.is_empty() && !server.is_empty() && self.connection_page.busy.is_none() {
            self.connection_ask("", Request::ConnectionNew { name, server }, cx);
        }
    }

    pub(crate) fn connection_key(&mut self, cx: &mut Context<Self>) {
        let key = self.connection_page.key.read(cx).value().trim().to_owned();
        let Some(id) = self.connection_page.rekey.clone().or_else(|| self.connection_page.open.clone()) else { return };
        if !key.is_empty() && self.connection_page.busy.is_none() {
            self.connection_ask(&id, Request::ConnectionKey { id: id.clone(), key }, cx);
        }
    }

    pub(crate) fn connection_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.connection_page.clear) {
            let page = &self.connection_page;
            for e in [page.name.clone(), page.server.clone(), page.key.clone()] {
                e.update(cx, |s, cx| s.set_value("", window, cx));
            }
        }
    }

    pub(crate) fn reach_of(&self, t: &tessel_proto::team::Team) -> Vec<(bool, String)> {
        let mut out = super::teams::reach(t);
        let known = self.connection_page.known.iter().flat_map(|k| k.on.iter().chain(&k.shelf));
        for c in known.filter(|c| t.access.as_ref().is_some_and(|a| a.servers.contains_key(&c.id))) {
            let end = format!(" in {}", c.id.replace('-', " "));
            for (_, said) in &mut out {
                if let Some(start) = said.strip_suffix(&end) {
                    *said = format!("{start} in {}", c.name);
                }
            }
        }
        out
    }

    pub(crate) fn unconnected(&self, t: &tessel_proto::team::Team) -> Vec<&Connection> {
        let Some(known) = &self.connection_page.known else { return Vec::new() };
        let elsewhere = |id: &str| self.seen_server(id).is_some() || self.profile.as_ref().is_some_and(|p| p.mcp.iter().any(|m| m.slug() == id)) || self.profile_found.iter().flatten().any(|m| m.name == id);
        let off = known.on.iter().filter(|c| !matches!(c.status, Status::On | Status::Checking | Status::Unknown));
        let shelf = known.shelf.iter().filter(|c| !elsewhere(&c.id));
        off.chain(shelf).filter(|c| uses(t, &c.id)).collect()
    }

    pub(crate) fn still_lacks(&self, t: &tessel_proto::team::Team) -> Vec<String> {
        let shown = self.unconnected(t);
        let said = |l: &str| !l.contains(" has no event ") && shown.iter().any(|c| [&c.id, &c.name].into_iter().any(|n| l.strip_prefix(n.as_str()).is_some_and(|rest| rest.starts_with(' '))));
        t.lacks.iter().filter(|l| !said(l)).map(|l| sentence(l.split(". ").next().unwrap_or(l))).collect()
    }

    pub(crate) fn connect_rows(&self, t: &tessel_proto::team::Team, at: &'static str, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = self.palette.get();
        let mut out: Vec<AnyElement> = self
            .unconnected(t)
            .into_iter()
            .map(|c| {
                let id = c.id.clone();
                let (title, act) = if self.connection_page.find(&c.id).is_none() { (if at == "room" { c.name.clone() } else { format!("{} isn't connected yet", c.name) }, "Connect") } else { wanting(c) };
                h_flex()
                    .w_full()
                    .gap(theme::z(10.))
                    .items_center()
                    .child(super::avatar::letter(&c.name, 24., theme::R_TILE, &p))
                    .child(div().flex_1().min_w_0().truncate().set(Type::Body).text_color(p.label).child(title))
                    .child(self.act_button(format!("{at}-connect-{}", c.id), act, move |this, _, cx| this.connection_get(&id, cx), cx))
                    .into_any_element()
            })
            .collect();
        out.extend(self.still_lacks(t).into_iter().map(|l| div().w_full().set(Type::Body).text_color(p.label).child(l).into_any_element()));
        out
    }

    pub(crate) fn connections_waiting(&self) -> Vec<&Connection> {
        let mut out = self.connection_page.waiting();
        for c in self.crews().iter().flat_map(|t| self.unconnected(t)) {
            if !out.iter().any(|x| x.id == c.id) {
                out.push(c);
            }
        }
        out
    }

    pub(crate) fn connection_look(&mut self, id: &str, cx: &mut Context<Self>) {
        self.settings_section = "connections";
        self.connection_page.open = Some(id.to_owned());
        self.settings_asks();
        self.open_settings(cx);
    }

    pub(crate) fn connection_get(&mut self, id: &str, cx: &mut Context<Self>) {
        self.connection_look(id, cx);
        let page = &self.connection_page;
        if page.busy.is_some() {
            return;
        }
        match page.find(id) {
            None => self.connection_ask(id, Request::ConnectionAdd { id: id.to_owned() }, cx),
            Some(c) if c.status == Status::SignIn && c.sign_in == SignIn::Browser => self.connection_sign_in(id, cx),
            Some(_) => {}
        }
    }

    pub(crate) fn connection_need(&self, c: &Connection, roomy: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let mut waits: Vec<String> = c.teams.iter().map(|t| self.crew(t).map_or_else(|| t.clone(), |t| t.name.clone())).collect();
        if waits.is_empty() {
            waits = self.crews().iter().filter(|t| uses(t, &c.id)).map(|t| t.name.clone()).collect();
        }
        let new = self.connection_page.find(&c.id).is_none();
        let what = if waits.is_empty() { "Work that starts on it is waiting".to_owned() } else { format!("{} can't use it until then", super::teams::joined(&waits)) };
        let (title, act) = if new && c.status == Status::Off { (format!("Connect {}", c.name), "Connect") } else { wanting(c) };
        let id = c.id.clone();
        let see = move |this: &mut Shell, cx: &mut Context<Shell>| if new { this.connection_get(&id, cx) } else { this.connection_look(&id, cx) };
        let row = see.clone();
        self.need_row(format!("now-connection-{}", c.id), super::avatar::letter(&c.name, 22., theme::R_TILE, &p).into_any_element(), &title, &what, false, roomy)
            .child(self.act_button(format!("now-connection-see-{}", c.id), act, move |this, _, cx| see(this, cx), cx))
            .child(div().w(theme::z(theme::CONTROL_H)).flex_shrink_0())
            .child(super::frame::time(&p, String::new()))
            .on_click(cx.listener(move |this, _, _, cx| row(this, cx)))
            .into_any_element()
    }

    pub(crate) fn connections_actions(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.settings_adding == Some(ADDING) {
            return Vec::new();
        }
        let add = add_button(&self.palette.get(), "connection-new", "Add your own").on_click(cx.listener(|this, _, window, cx| {
            this.settings_adding = Some(ADDING);
            this.connection_page.name.update(cx, |s, cx| s.focus(window, cx));
            cx.notify();
        }));
        vec![add.into_any_element()]
    }

    pub(crate) fn connections_settings(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette.get();
        let state = &self.connection_page;
        let mut page = v_flex().gap(theme::z(12.));
        if self.settings_adding == Some(ADDING) {
            let busy = state.busy.is_some();
            let able = super::profile::filled(&state.name, cx) && super::profile::filled(&state.server, cx) && !busy;
            page = page.child(
                frame(&p).px(theme::z(16.)).pt(theme::z(12.)).child(
                    inset(&p, "connection-form")
                        .child(h_flex().gap(theme::z(8.)).child(div().w(theme::z(160.)).flex_shrink_0().child(field(&p, "Name", input(&p, &state.name, "connection-name")))).child(field(&p, "MCP server: an address or a command", input(&p, &state.server, "connection-server"))))
                        .child(
                            h_flex()
                                .justify_end()
                                .gap(theme::z(8.))
                                .child(button(&p, "connection-form-cancel", "Cancel", None, theme::ButtonKind::Ghost).on_click(cx.listener(|this, _, _, cx| {
                                    this.settings_adding = None;
                                    cx.notify();
                                })))
                                .child(button(&p, "connection-form-add", if busy { "Connecting…" } else { "Connect" }, None, theme::when(able, theme::ButtonKind::Primary)).on_click(cx.listener(|this, _, _, cx| this.connection_new(cx)))),
                        ),
                ),
            );
        }
        let Some(known) = &state.known else { return page.child(empty(&p, "Loading…")) };
        if !known.on.is_empty() {
            let mut body = card_body().pt(theme::z(4.));
            for (i, c) in known.on.iter().enumerate() {
                body = body.child(self.connection_line(c, i == 0, cx));
                if state.open.as_deref() == Some(c.id.as_str()) {
                    body = body.child(self.connection_open(c, &known.uses, cx));
                }
            }
            page = page.child(frame(&p).id("connections-on").test_support().child(body));
        }
        if !known.shelf.is_empty() {
            let mut body = card_body();
            for (i, c) in known.shelf.iter().enumerate() {
                let (id, busy) = (c.id.clone(), state.busy.as_deref() == Some(c.id.as_str()));
                body = body.child(
                    line(&p, format!("shelf-{id}"), i == 0).child(super::avatar::letter(&c.name, 24., theme::R_TILE, &p)).child(line_text(&p, c.name.clone(), c.about.clone())).child(
                        button(&p, format!("connection-add-{id}"), if busy { "Connecting…" } else { "Connect" }, None, theme::when(state.busy.is_none(), theme::ButtonKind::Secondary)).on_click(cx.listener(move |this, _, _, cx| {
                            if this.connection_page.busy.is_none() {
                                this.connection_ask(&id, Request::ConnectionAdd { id: id.clone() }, cx);
                            }
                        })),
                    ),
                );
            }
            page = page.child(card(&p, "connections-shelf", "Ready to connect", vec![]).child(body));
        }
        page.children(self.older_servers(cx)).children(self.claude_servers(cx))
    }

    fn connection_line(&self, c: &Connection, first: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let state = &self.connection_page;
        let open = state.open.as_deref() == Some(c.id.as_str());
        let detail = match &c.status {
            Status::Failed { why } => why.clone(),
            Status::Off => c.problems.last().map(|w| sentence(w)).unwrap_or_default(),
            _ if !c.problems.is_empty() => c.problems.join(". "),
            _ if state.away.as_deref() == Some(c.id.as_str()) => "Waiting for you in the browser".into(),
            _ => {
                let teams: Vec<String> = c.teams.iter().map(|t| self.crew(t).map_or_else(|| t.clone(), |t| t.name.clone())).collect();
                let used = c.used_ms.map(|ms| format!("used {}", super::sidebar::ago(ms)));
                let parts: Vec<String> = (!teams.is_empty()).then(|| named(&teams, 3)).into_iter().chain(used).collect();
                if parts.is_empty() { "Not used yet".into() } else { sentence(&parts.join(" · ")) }
            }
        };
        let id = c.id.clone();
        let busy = state.busy.as_deref() == Some(c.id.as_str());
        let end = match (&c.status, c.sign_in) {
            (Status::SignIn, SignIn::Browser) if state.away.as_deref() == Some(c.id.as_str()) => button(&p, format!("connection-stop-{id}"), "Cancel", None, theme::ButtonKind::Secondary)
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.connection_cancel(cx)
                }))
                .into_any_element(),
            (Status::SignIn, SignIn::Browser) => {
                let id = id.clone();
                button(&p, format!("connection-sign-in-{id}"), "Sign in", None, theme::ButtonKind::Primary)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.connection_sign_in(&id, cx)
                    }))
                    .into_any_element()
            }
            (Status::SignIn, _) => theme::badge("Needs a key", theme::needs(&p)).into_any_element(),
            (Status::Failed { .. }, _) => theme::badge("Couldn't connect", p.failed).into_any_element(),
            (Status::Off, _) => theme::badge("Off", theme::needs(&p)).into_any_element(),
            (Status::Checking, _) => badge(&p, "Connecting").into_any_element(),
            _ if busy => badge(&p, "Saving").into_any_element(),
            _ if !c.problems.is_empty() => theme::badge("Needs fixing", theme::needs(&p)).into_any_element(),
            _ => div().into_any_element(),
        };
        line(&p, format!("connection-{id}"), first)
            .cursor_pointer()
            .aria_expanded(open)
            .aria_label(SharedString::from(c.name.clone()))
            .child(super::avatar::letter(&c.name, 24., theme::R_TILE, &p))
            .child(line_text(&p, c.name.clone(), detail))
            .child(end)
            .child(Icon::empty().path(if open { "icons/chevron-down.svg" } else { "icons/chevron-right.svg" }).size(theme::z(14.)).text_color(p.secondary))
            .on_click(cx.listener(move |this, _, _, cx| {
                let page = &mut this.connection_page;
                page.open = (page.open.as_ref() != Some(&id)).then(|| id.clone());
                page.sure = None;
                page.rekey = None;
                page.clear = true;
                cx.notify();
            }))
            .into_any_element()
    }

    fn connection_remove(&self, c: &Connection, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let (id, sure) = (c.id.clone(), self.connection_page.sure.as_deref() == Some(c.id.as_str()));
        button(&p, format!("connection-rm-{id}"), if sure { "Click again to remove" } else { "Remove" }, None, if sure { theme::ButtonKind::Danger } else { theme::ButtonKind::Ghost }).on_click(cx.listener(move |this, _, _, cx| {
            if this.connection_page.sure.as_deref() == Some(id.as_str()) {
                this.connection_ask(&id, Request::ConnectionRemove { id: id.clone() }, cx);
            } else {
                this.connection_page.sure = Some(id.clone());
                cx.notify();
            }
        }))
            .into_any_element()
    }

    fn connection_off(&self, c: &Connection, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let (id, path) = (c.id.clone(), c.path.clone());
        let busy = self.connection_page.busy.is_some();
        let look = (!self.on_host() && !path.is_empty()).then(|| button(&p, "connection-file", "Open file", None, theme::ButtonKind::Ghost).on_click(cx.listener(move |this, _, _, _| this.edit_workflow_file(&path))));
        let on = button(&p, "connection-on", if busy { "Turning on…" } else { "Turn on" }, None, theme::when(!busy, theme::ButtonKind::Primary)).on_click(cx.listener(move |this, _, _, cx| {
            if this.connection_page.busy.is_none() {
                this.connection_ask(&id, Request::ConnectionMode { id: id.clone(), mode: Mode::Ask }, cx);
            }
        }));
        v_flex()
            .gap(theme::z(12.))
            .child(
                v_flex()
                    .gap(theme::z(6.))
                    .child(div().set(Type::Subheadline).font_weight(FontWeight::MEDIUM).text_color(p.secondary).child(if c.server.contains("://") { "Talks to" } else { "Runs" }))
                    .child(div().w_full().set(Type::Code).text_color(p.label).child(c.server.clone())),
            )
            .child(h_flex().justify_end().gap(theme::z(4.)).child(self.connection_remove(c, cx)).children(look).child(on))
            .into_any_element()
    }

    fn connection_open(&self, c: &Connection, uses: &[Use], cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let state = &self.connection_page;
        let part = |name: &'static str| div().set(Type::Subheadline).font_weight(FontWeight::MEDIUM).text_color(p.secondary).child(name);
        let mut body = inset(&p, "connection-open").gap(theme::z(16.));
        if c.status == Status::Off {
            return body.child(self.connection_off(c, cx)).into_any_element();
        }

        let keyless = c.sign_in == SignIn::Key && (c.status == Status::SignIn || state.rekey.as_deref() == Some(c.id.as_str()));
        if keyless {
            let able = super::profile::filled(&state.key, cx) && state.busy.is_none();
            let from = c.key_from.clone();
            body = body.child(
                v_flex().gap(theme::z(6.)).child(part("Key")).child(
                    h_flex()
                        .gap(theme::z(8.))
                        .child(div().flex_1().min_w_0().child(input(&p, &state.key, "connection-key")))
                        .children(from.map(|url| button(&p, "connection-key-from", "Get a key", None, theme::ButtonKind::Ghost).on_click(move |_, _, cx| super::open_url(cx, &url))))
                        .child(button(&p, "connection-key-save", "Save", None, theme::when(able, theme::ButtonKind::Primary)).on_click(cx.listener(|this, _, _, cx| this.connection_key(cx)))),
                ),
            );
        }

        body = body.child(
            v_flex().items_start().gap(theme::z(6.)).child(part("What agents may do")).child(self.segmented("connection-mode", &[("read", "Only read"), ("ask", "Ask before changes"), ("go", "Work on their own")], mode_id(c.mode), cx, |this, value, _, cx| {
                let Some(id) = this.connection_page.open.clone() else { return };
                let mode = match value {
                    "read" => Mode::Read,
                    "go" => Mode::Go,
                    _ => Mode::Ask,
                };
                if this.connection_page.find(&id).is_some_and(|c| c.mode != mode) {
                    this.connection_ask(&id, Request::ConnectionMode { id: id.clone(), mode }, cx);
                }
            })),
        );

        let groups = [("Reads", Does::Read), ("Changes", Does::Write), ("Deletes", Does::Destroy)].into_iter().filter_map(|(name, what)| {
            let all = does(c, what);
            (!all.is_empty()).then(|| {
                let said = when_used(c.mode, what);
                h_flex()
                    .items_start()
                    .gap(theme::z(12.))
                    .set(Type::Callout)
                    .child(div().w(theme::z(60.)).flex_shrink_0().text_color(p.secondary).child(name))
                    .child(div().flex_1().min_w_0().text_color(if said == "Off" { p.secondary } else { p.label }).child(sentence(&named(&all, NAMED))))
                    .child(div().w(theme::z(72.)).flex_shrink_0().text_right().text_color(p.secondary).child(said))
            })
        });
        let groups: Vec<_> = groups.collect();
        if !groups.is_empty() {
            body = body.child(v_flex().id("connection-tools").test_support().gap(theme::z(8.)).children(groups));
        }

        if !c.events.is_empty() {
            body = body.child(v_flex().gap(theme::z(8.)).child(part("Can start work")).children(c.events.iter().map(|e| {
                let starts: Vec<String> = e.starts.iter().map(|w| self.crew_workflow(w).map_or_else(|| w.clone(), |f| f.name.clone())).collect();
                let quiet = starts.is_empty();
                let said = match &e.problem {
                    Some(why) => why.clone(),
                    None if quiet => "Nothing yet".into(),
                    None => named(&starts, 2),
                };
                h_flex()
                    .items_start()
                    .gap(theme::z(12.))
                    .set(Type::Callout)
                    .child(div().flex_1().min_w_0().text_color(p.label).child(e.name.clone()))
                    .child(div().max_w(theme::z(240.)).text_right().text_color(if e.problem.is_some() { p.failed } else if quiet { p.secondary } else { p.label }).child(said))
            })));
        }

        let lately: Vec<&Use> = uses.iter().filter(|u| u.connection == c.id).take(LATELY).collect();
        if !lately.is_empty() {
            body = body.child(v_flex().id("connection-lately").test_support().gap(theme::z(8.)).child(part("Lately")).children(lately.into_iter().map(|u| {
                let what = sentence(&super::able::plain(&u.tool, &c.id));
                h_flex()
                    .gap(theme::z(12.))
                    .set(Type::Callout)
                    .child(div().flex_1().min_w_0().truncate().text_color(p.label).child(what))
                    .when(u.failed.is_some(), |d| d.child(div().flex_shrink_0().text_color(p.failed).child("Failed")))
                    .child(div().flex_shrink_0().max_w(theme::z(200.)).truncate().text_color(p.secondary).child(u.by.clone()))
                    .child(div().w(theme::z(72.)).flex_shrink_0().text_right().text_color(p.secondary).child(super::sidebar::ago(u.at_ms)))
            })));
        }

        let remove = self.connection_remove(c, cx);
        let again = (c.status != Status::SignIn && !keyless)
            .then(|| match c.sign_in {
                SignIn::Browser => {
                    let id = c.id.clone();
                    Some(button(&p, "connection-again", "Sign in again", None, theme::ButtonKind::Ghost).on_click(cx.listener(move |this, _, _, cx| this.connection_sign_in(&id, cx))))
                }
                SignIn::Key => {
                    let id = c.id.clone();
                    Some(button(&p, "connection-rekey", "Change key", None, theme::ButtonKind::Ghost).on_click(cx.listener(move |this, _, window, cx| {
                        this.connection_page.rekey = Some(id.clone());
                        this.connection_page.key.update(cx, |s, cx| s.focus(window, cx));
                        cx.notify();
                    })))
                }
                _ => None,
            })
            .flatten();
        body.child(h_flex().justify_end().gap(theme::z(4.)).children(again).child(remove)).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn deleting_never_happens_on_its_own() {
        for mode in [Mode::Read, Mode::Ask, Mode::Go, Mode::Unknown] {
            assert_ne!(when_used(mode, Does::Destroy), "On its own");
            assert_eq!(when_used(mode, Does::Read), "On its own");
        }
        assert_eq!(when_used(Mode::Read, Does::Write), "Off");
        assert_eq!(when_used(Mode::Go, Does::Write), "On its own");
        assert_eq!(when_used(Mode::Ask, Does::Unknown), "Asks you");
    }

    #[test]
    fn a_long_list_says_how_many_more() {
        let all: Vec<String> = ["a", "b", "c", "d"].map(str::to_owned).to_vec();
        assert_eq!(named(&all, 2), "a, b and 2 more");
        assert_eq!(named(&all, 3), "a, b, c, d", "never \"and 1 more\"");
    }
}
