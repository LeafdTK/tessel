use super::*;
use gpui_kit::component::input::{Textarea, TextareaState};
use tessel_proto::profile::{FoundServer, Link, McpServer, Profile};
use tessel_proto::{Request, Response};

pub(crate) struct ProfileForm {
    pub about: Entity<TextareaState>,
    pub link_name: Entity<InputState>,
    pub link_url: Entity<InputState>,
    pub link_note: Entity<InputState>,
    pub mcp_name: Entity<InputState>,
    pub mcp_target: Entity<InputState>,
    pub mcp_auth: Entity<InputState>,
    pub github_asker: Entity<InputState>,
    pub slack_asker: Entity<InputState>,
}

impl ProfileForm {
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        Self {
            about: cx.new(|cx| TextareaState::new(window, cx).auto_grow(4, 14).placeholder("Who you are, what you run, how you like things done")),
            link_name: cx.new(|cx| InputState::new(window, cx).placeholder("Platform docs")),
            link_url: cx.new(|cx| InputState::new(window, cx).placeholder("https://docs.example.com")),
            link_note: cx.new(|cx| InputState::new(window, cx).placeholder("Optional")),
            mcp_name: cx.new(|cx| InputState::new(window, cx).placeholder("linear")),
            mcp_target: cx.new(|cx| InputState::new(window, cx).placeholder("https://mcp.linear.app/mcp")),
            mcp_auth: cx.new(|cx| InputState::new(window, cx).placeholder("Optional: a token, or the whole header value").masked(true)),
            github_asker: cx.new(|cx| InputState::new(window, cx).placeholder("GitHub login")),
            slack_asker: cx.new(|cx| InputState::new(window, cx).placeholder("Slack member ID, like U0123ABCD")),
        }
    }
}

pub(crate) fn server_from(name: &str, target: &str, auth: &str) -> Result<McpServer, String> {
    let (name, target, auth) = (name.trim(), target.trim(), auth.trim());
    if name.is_empty() || target.is_empty() {
        return Err("A server needs a name and its address or command.".into());
    }
    let mut server = McpServer { name: name.to_owned(), ..Default::default() };
    if server.slug().is_empty() {
        return Err("Give the server a name with letters or numbers in it.".into());
    }
    if server.slug() == "tessel" {
        return Err("tessel is the name of tessel's own tools; pick another.".into());
    }
    if target.starts_with("http://") || target.starts_with("https://") {
        server.url = target.to_owned();
        if !auth.is_empty() {
            let value = if auth.contains(' ') { auth.to_owned() } else { format!("Bearer {auth}") };
            server.headers.insert("Authorization".into(), value);
        }
    } else {
        let Some(words) = shlex::split(target).filter(|w| !w.is_empty()) else {
            return Err("That command has an unclosed quote.".into());
        };
        if !auth.is_empty() {
            return Err("An Authorization header is for servers at a URL; a command takes its secrets from Keys.".into());
        }
        server.command = words[0].clone();
        server.args = words[1..].to_vec();
    }
    Ok(server)
}

pub(crate) fn link_from(name: &str, url: &str, note: &str) -> Result<Link, String> {
    let (name, url) = (name.trim(), url.trim());
    if name.is_empty() || url.is_empty() {
        return Err("A link needs a name and where it points.".into());
    }
    Ok(Link { name: name.to_owned(), url: url.to_owned(), note: note.trim().to_owned() })
}

pub(crate) fn asker(who: &str, slack: bool) -> Result<String, String> {
    let who = who.trim().trim_start_matches('@');
    if who.is_empty() {
        return Err("Type who, first.".into());
    }
    if slack {
        let id = who.to_ascii_uppercase();
        if !(id.starts_with('U') || id.starts_with('W')) || id.len() < 8 || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err("A Slack member ID looks like U0123ABCD: in Slack, open their profile, then More › Copy member ID.".into());
        }
        return Ok(id);
    }
    if !who.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') || who.len() > 39 {
        return Err(format!("{who} isn't a GitHub login."));
    }
    Ok(who.to_owned())
}

pub(crate) fn with_asker(mut p: Profile, who: String, slack: bool) -> Profile {
    let list = if slack { &mut p.slack_askers } else { &mut p.github_askers };
    if !list.iter().any(|a| a.eq_ignore_ascii_case(&who)) {
        list.push(who);
    }
    p
}

pub(crate) fn with_server(mut p: Profile, server: McpServer) -> Profile {
    let slug = server.slug();
    match p.mcp.iter_mut().find(|m| m.slug() == slug) {
        Some(old) => *old = server,
        None => p.mcp.push(server),
    }
    p
}

pub(crate) fn with_link(mut p: Profile, link: Link) -> Profile {
    match p.links.iter_mut().find(|l| l.name.eq_ignore_ascii_case(&link.name)) {
        Some(old) => *old = link,
        None => p.links.push(link),
    }
    p
}

impl Shell {
    fn seen_server(&self, slug: &str) -> Option<&str> {
        let ran = self.model.sessions.iter().filter_map(|s| Some((s.updated_ms, s.mcp.iter().find(|m| m.name == slug)?)));
        ran.max_by_key(|(at, _)| *at).map(|(_, m)| m.status.as_str())
    }

    pub(crate) fn profile_answer(&mut self, result: Result<Response, String>, cx: &mut Context<Self>) {
        match result {
            Ok(Response::Profile { profile, found }) => {
                self.profile_found = Some(found);
                let typed = self.profile_fill.clone().unwrap_or_else(|| self.profile_inputs.about.read(cx).value().to_string()).trim().to_owned();
                let shown = self.profile.as_ref().map(|p| p.about.trim().to_owned()).unwrap_or_default();
                if typed == shown {
                    self.profile_fill = Some(profile.about.clone());
                }
                let ids: Vec<String> = profile.slack_askers.iter().filter(|id| !self.slack_names.contains_key(*id)).cloned().collect();
                if !ids.is_empty() {
                    self.cmd(Cmd::Ask { tag: "slack.people", req: Request::SlackPeople { ids } });
                }
                self.profile = Some(profile);
            }
            Ok(_) => {}
            Err(e) => self.error = Some(e),
        }
    }

    fn save_profile(&mut self, change: impl FnOnce(Profile) -> Profile, cx: &mut Context<Self>) {
        let Some(current) = self.profile.clone() else { return };
        let mut next = change(current);
        if self.settings_section == "you" {
            next.about = self.profile_inputs.about.read(cx).value().trim().to_owned();
        }
        self.cmd(Cmd::Ask { tag: "profile", req: Request::ProfileSet { profile: next } });
        cx.notify();
    }

    fn add_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let f = &self.profile_inputs;
        let read = |e: &Entity<InputState>| e.read(cx).value().to_string();
        match link_from(&read(&f.link_name), &read(&f.link_url), &read(&f.link_note)) {
            Ok(link) => {
                for e in [f.link_name.clone(), f.link_url.clone(), f.link_note.clone()] {
                    e.update(cx, |s, cx| s.set_value("", window, cx));
                }
                self.settings_adding = None;
                self.save_profile(|p| with_link(p, link), cx);
            }
            Err(e) => {
                self.error = Some(e);
                cx.notify();
            }
        }
    }

    fn add_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let f = &self.profile_inputs;
        let read = |e: &Entity<InputState>| e.read(cx).value().to_string();
        match server_from(&read(&f.mcp_name), &read(&f.mcp_target), &read(&f.mcp_auth)) {
            Ok(server) => {
                for e in [f.mcp_name.clone(), f.mcp_target.clone(), f.mcp_auth.clone()] {
                    e.update(cx, |s, cx| s.set_value("", window, cx));
                }
                self.settings_adding = None;
                self.save_profile(|p| with_server(p, server), cx);
            }
            Err(e) => {
                self.error = Some(e);
                cx.notify();
            }
        }
    }

    fn add_asker(&mut self, slack: bool, window: &mut Window, cx: &mut Context<Self>) {
        let input = if slack { self.profile_inputs.slack_asker.clone() } else { self.profile_inputs.github_asker.clone() };
        match asker(&input.read(cx).value(), slack) {
            Ok(who) => {
                input.update(cx, |s, cx| s.set_value("", window, cx));
                self.save_profile(move |p| with_asker(p, who, slack), cx);
            }
            Err(e) => {
                self.error = Some(e);
                cx.notify();
            }
        }
    }

    fn askers_row(&self, slack: bool, cx: &mut Context<Self>) -> Div {
        use super::cards::*;
        let p = self.palette.get();
        let Some(profile) = &self.profile else { return div() };
        let list = if slack { &profile.slack_askers } else { &profile.github_askers };
        let tag = if slack { "slack" } else { "github" };
        let mut chips = h_flex().flex_wrap().gap(theme::z(6.)).flex_1().min_w_0();
        if list.is_empty() {
            chips = chips.child(div().set(Type::Subheadline).text_color(p.secondary).child(if slack { "Nobody yet" } else { "Only you" }));
        }
        for who in list {
            let gone = who.clone();
            chips = chips.child(
                h_flex()
                    .h(theme::z(26.))
                    .pl(theme::z(10.))
                    .pr(theme::z(2.))
                    .gap(theme::z(2.))
                    .rounded(theme::z(theme::by_height(26.)))
                    .bg(p.fill)
                    .child(div().set(Type::Subheadline).text_color(p.label).child(self.slack_names.get(who).filter(|_| slack).unwrap_or(who).clone()))
                    .child(icon_button(&p, format!("asker-{tag}-{who}-rm"), "x").h(theme::z(22.)).w(theme::z(22.)).on_click(cx.listener(move |this, _, _, cx| {
                        let gone = gone.clone();
                        this.save_profile(
                            move |mut p| {
                                p.github_askers.retain(|a| *a != gone);
                                p.slack_askers.retain(|a| *a != gone);
                                p
                            },
                            cx,
                        )
                    }))),
            );
        }
        let state = if slack { &self.profile_inputs.slack_asker } else { &self.profile_inputs.github_asker };
        v_flex()
            .gap(theme::z(8.))
            .py(theme::z(8.))
            .when(slack, |d| d.border_t_1().border_color(p.separator))
            .child(h_flex().gap(theme::z(12.)).child(div().w(theme::z(64.)).flex_shrink_0().set(Type::Body).text_color(p.label).child(if slack { "Slack" } else { "GitHub" })).child(chips))
            .child(
                h_flex()
                    .gap(theme::z(8.))
                    .pl(theme::z(76.))
                    .child(div().flex_1().child(input(&p, state, format!("asker-{tag}"))))
                    .child(button(&p, SharedString::from(format!("asker-{tag}-add")), "Add", None, theme::when(filled(state, cx), theme::ButtonKind::Secondary)).on_click(cx.listener(move |this, _, window, cx| this.add_asker(slack, window, cx)))),
            )
    }

    pub(crate) fn adding_open(&self, id: &'static str, label: &'static str, what: &'static str, cx: &mut Context<Self>) -> Option<AnyElement> {
        (self.settings_adding != Some(what)).then(|| {
            super::cards::add_button(&self.palette.get(), id, label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings_adding = Some(what);
                    cx.notify();
                }))
                .into_any_element()
        })
    }

    fn adding_cancel(&self, id: &'static str, cx: &mut Context<Self>) -> AnyElement {
        super::cards::button(&self.palette.get(), id, "Cancel", None, theme::ButtonKind::Ghost)
            .on_click(cx.listener(|this, _, _, cx| {
                this.settings_adding = None;
                cx.notify();
            }))
            .into_any_element()
    }

    pub(crate) fn profile_settings(&self, cx: &mut Context<Self>) -> Div {
        use super::cards::*;
        let p = self.palette.get();
        let page = v_flex().gap(theme::z(12.));
        let Some(profile) = &self.profile else { return page.child(empty(&p, "Loading…")) };
        let f = &self.profile_inputs;
        let changed = f.about.read(cx).value().trim() != profile.about.trim();
        let adding = self.settings_adding;

        let save = button(&p, "profile-about-save", "Save", None, theme::ButtonKind::Primary).on_click(cx.listener(|this, _, _, cx| this.save_profile(|p| p, cx)));
        let about = card(&p, "profile-about", "About you", if changed { vec![save.into_any_element()] } else { vec![] })
            .child(card_body().pb(theme::z(16.)).child(edge(&p).px(theme::z(2.)).child(Textarea::new(&f.about).appearance(false))));

        let mut docs = card_body();
        if adding == Some("link") {
            docs = docs.child(
                inset(&p, "link-form")
                    .child(h_flex().gap(theme::z(8.)).child(field(&p, "Name", input(&p, &f.link_name, "link-name"))).child(field(&p, "URL", input(&p, &f.link_url, "link-url"))))
                    .child(field(&p, "When to read it", input(&p, &f.link_note, "link-note")))
                    .child(h_flex().justify_end().gap(theme::z(8.)).child(self.adding_cancel("link-cancel", cx)).child(button(&p, "link-add", "Add link", None, theme::when(filled(&f.link_name, cx) && filled(&f.link_url, cx), theme::ButtonKind::Primary)).on_click(cx.listener(|this, _, window, cx| this.add_link(window, cx))))),
            );
        }
        if profile.links.is_empty() && adding != Some("link") {
            docs = docs.child(empty(&p, "No docs yet."));
        }
        for (i, l) in profile.links.iter().enumerate() {
            let name = l.name.clone();
            let id = format!("profile-link-{}", McpServer { name: name.clone(), ..Default::default() }.slug());
            let detail = if l.note.is_empty() { l.url.clone() } else { format!("{} · {}", l.url, l.note) };
            docs = docs.child(
                line(&p, id.clone(), i == 0)
                    .child(row_icon(&p, "icons/book-open.svg"))
                    .child(line_text(&p, name.clone(), detail))
                    .child(icon_button(&p, format!("{id}-rm"), "trash").on_click(cx.listener(move |this, _, _, cx| {
                        let name = name.clone();
                        this.save_profile(
                            move |mut p| {
                                p.links.retain(|l| l.name != name);
                                p
                            },
                            cx,
                        )
                    }))),
            );
        }
        let docs = card(&p, "profile-docs", "Docs", self.adding_open("link-new", "Add", "link", cx).into_iter().collect()).child(docs);

        let calendar = self.keys.as_ref().map(|(keys, _)| self.calendar_card(keys.iter().find(|k| k.name == tessel_proto::calendar::KEY), cx));
        page.child(about).child(docs).children(calendar)
    }

    pub(crate) fn agents_profile(&self, cx: &mut Context<Self>) -> Div {
        use super::cards::*;
        let p = self.palette.get();
        let page = v_flex().gap(theme::z(12.));
        let Some(profile) = &self.profile else { return page };
        let f = &self.profile_inputs;
        let adding = self.settings_adding;

        let mut tools = card_body();
        if adding == Some("mcp") {
            tools = tools.child(
                inset(&p, "mcp-form")
                    .child(h_flex().gap(theme::z(8.)).child(div().w(theme::z(180.)).child(field(&p, "Name", input(&p, &f.mcp_name, "mcp-name")))).child(field(&p, "URL or command", input(&p, &f.mcp_target, "mcp-target"))))
                    .child(field(&p, "Authorization header", input(&p, &f.mcp_auth, "mcp-auth")))
                    .child(h_flex().justify_end().gap(theme::z(8.)).child(self.adding_cancel("mcp-cancel", cx)).child(button(&p, "mcp-add", "Add server", None, theme::when(filled(&f.mcp_name, cx) && filled(&f.mcp_target, cx), theme::ButtonKind::Primary)).on_click(cx.listener(|this, _, window, cx| this.add_server(window, cx))))),
            );
        }
        if profile.mcp.is_empty() && adding != Some("mcp") {
            tools = tools.child(empty(&p, "No servers yet."));
        }
        for (i, m) in profile.mcp.iter().enumerate() {
            let slug = m.slug();
            let id = format!("profile-mcp-{slug}");
            let failed = self.seen_server(&slug) == Some("failed");
            let target = if m.command.is_empty() { m.url.clone() } else { std::iter::once(m.command.clone()).chain(m.args.iter().cloned()).collect::<Vec<_>>().join(" ") };
            tools = tools.child(
                line(&p, id.clone(), i == 0)
                    .child(row_icon(&p, "icons/plug.svg"))
                    .child(line_text(&p, m.name.clone(), if failed { "Each new chat tries again".into() } else { target }))
                    .child(match self.seen_server(&m.slug()) {
                        Some("needs-auth") => theme::badge("Needs sign-in", theme::needs(&p)),
                        Some(status) => server_state(status, &p),
                        None => badge(&p, "Not used yet"),
                    })
                    .child(icon_button(&p, format!("{id}-rm"), "trash").on_click(cx.listener(move |this, _, _, cx| {
                        let slug = slug.clone();
                        this.save_profile(
                            move |mut p| {
                                p.mcp.retain(|m| m.slug() != slug);
                                p
                            },
                            cx,
                        )
                    }))),
            );
        }
        let tools = card(&p, "profile-mcp", "MCP servers", self.adding_open("mcp-new", "Add", "mcp", cx).into_iter().collect()).child(tools);

        let on = profile.claude_servers;
        let switch = gpui_kit::component::switch::Switch::new("profile-claude-servers").checked(on).on_click(cx.listener(|this, on: &bool, _, cx| {
            let on = *on;
            this.save_profile(
                move |mut p| {
                    p.claude_servers = on;
                    p
                },
                cx,
            )
        }));
        let mut claude = card_body();
        match &self.profile_found {
            None => claude = claude.child(empty(&p, "Asking Claude Code…")),
            Some(found) if found.is_empty() => claude = claude.child(empty(&p, "Claude Code has none set up.")),
            Some(found) => {
                for (i, server) in worst_first(found).into_iter().enumerate() {
                    let mark = match server.status.as_str() {
                        "needs-auth" => theme::button(&p, SharedString::from(format!("claude-server-{i}-sign-in")), "Sign in", None, theme::ButtonKind::Secondary)
                            .test_support()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_settings(cx);
                                this.run_in_terminal("claude /mcp".into(), crate::ui::Module::Terminal, window, cx);
                            }))
                            .into_any_element(),
                        "failed" => h_flex()
                            .flex_shrink_0()
                            .gap(theme::z(8.))
                            .child(server_state("failed", &p))
                            .child(theme::button(&p, SharedString::from(format!("claude-server-{i}-reconnect")), "Reconnect", None, theme::ButtonKind::Secondary).test_support().on_click(cx.listener(|this, _, window, cx| {
                                this.close_settings(cx);
                                this.run_in_terminal("claude /mcp".into(), crate::ui::Module::Terminal, window, cx);
                            })))
                            .into_any_element(),
                        status => server_state(status, &p).into_any_element(),
                    };
                    claude = claude.child(line(&p, format!("claude-server-{i}"), i == 0).when(!on, |d| d.opacity(0.6)).child(row_icon(&p, "icons/plug.svg")).child(line_text(&p, server_name(&server.name), server_from_where(&server.name).to_owned())).child(mark));
                }
            }
        }
        let claude = card(&p, "profile-claude", "MCP servers from Claude Code", vec![switch.into_any_element()]).child(claude);

        let askers = card(&p, "profile-askers", "People who can assign work", vec![]).child(card_body().child(self.askers_row(false, cx)).child(self.askers_row(true, cx)));

        page.child(tools).child(claude).child(askers)
    }

    pub(crate) fn fill_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(about) = self.profile_fill.take() {
            self.profile_inputs.about.update(cx, |s, cx| s.set_value(about, window, cx));
        }
        if std::mem::take(&mut self.design_page.clear) {
            self.design_page.from.update(cx, |s, cx| s.set_value("", window, cx));
        }
    }

    pub(crate) fn settings_asks(&mut self) {
        match self.settings_section {
            "keys" => self.cmd(Cmd::Ask { tag: "keys", req: Request::Keys }),
            "design" => self.cmd(Cmd::Ask { tag: "designs", req: Request::Designs }),
            "usage" => {
                self.cmd(Cmd::Ask { tag: "usage", req: Request::Usage });
                self.cmd(Cmd::Ask { tag: "usage.spent", req: Request::UsageSpent });
            }
            "you" => {
                self.cmd(Cmd::Ask { tag: "profile", req: Request::Profile });
                self.cmd(Cmd::Ask { tag: "keys", req: Request::Keys });
            }
            "agents" => {
                self.cmd(Cmd::Ask { tag: "profile", req: Request::Profile });
                self.cmd(Cmd::Ask { tag: "standing", req: Request::AllowedList { repo: None } });
            }
            _ => {}
        }
    }
}

pub(crate) fn filled(input: &Entity<InputState>, cx: &App) -> bool {
    !input.read(cx).value().trim().is_empty()
}

fn server_state(status: &str, p: &Palette) -> Div {
    match status {
        "failed" => theme::badge("Couldn't connect", p.failed),
        "pending" => super::cards::badge(p, "Connecting"),
        "disabled" => super::cards::badge(p, "Off"),
        _ => super::cards::badge(p, "Connected"),
    }
}

fn worst_first(found: &[FoundServer]) -> Vec<&FoundServer> {
    let mut all: Vec<&FoundServer> = found.iter().collect();
    all.sort_by_key(|f| match f.status.as_str() {
        "needs-auth" => 0,
        "failed" => 1,
        "pending" => 2,
        "disabled" => 4,
        _ => 3,
    });
    all
}

fn server_from_where(name: &str) -> &'static str {
    if name.starts_with("claude.ai ") {
        "claude.ai"
    } else if name.starts_with("plugin:") {
        "Plugin"
    } else {
        "Claude Code settings"
    }
}

fn server_name(name: &str) -> String {
    match name.strip_prefix("claude.ai ") {
        Some(n) => n.to_owned(),
        None if name.starts_with("plugin:") => name.rsplit(':').next().unwrap_or(name).to_owned(),
        None => name.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::{asker, link_from, server_from, with_asker, with_link, with_server, worst_first};
    use tessel_proto::profile::{FoundServer, Link, Profile};

    #[test]
    fn a_server_is_a_url_or_a_command() {
        let http = server_from("Linear", " https://mcp.linear.app/mcp ", "lin_abc").unwrap();
        assert_eq!((http.url.as_str(), http.headers.get("Authorization").map(String::as_str)), ("https://mcp.linear.app/mcp", Some("Bearer lin_abc")));
        let basic = server_from("x", "https://x.dev/mcp", "Basic Zm9v").unwrap();
        assert_eq!(basic.headers["Authorization"], "Basic Zm9v", "a full header is kept as typed");
        let stdio = server_from("docs", "npx -y \"@acme/docs server\"", "").unwrap();
        assert_eq!((stdio.command.as_str(), stdio.args.clone()), ("npx", vec!["-y".to_owned(), "@acme/docs server".to_owned()]));
        assert!(server_from("Tessel", "https://x.dev", "").is_err(), "tessel's own tools keep their name");
        assert!(server_from("!!", "https://x.dev", "").is_err());
        assert!(server_from("a", "npx 'open", "").is_err());
        assert!(server_from("a", "npx a", "secret").is_err(), "a header can't go to a command");
        assert!(server_from("", "https://x.dev", "").is_err());
    }

    #[test]
    fn a_server_that_needs_you_comes_first() {
        let f = |name: &str, status: &str| FoundServer { name: name.into(), status: status.into(), ..Default::default() };
        let all = [f("a", "connected"), f("b", "disabled"), f("c", "failed"), f("d", "pending"), f("e", "needs-auth"), f("f", "connected")];
        assert_eq!(worst_first(&all).iter().map(|f| f.name.as_str()).collect::<String>(), "ecdafb");
    }

    #[test]
    fn askers_are_github_logins_or_slack_member_ids() {
        assert_eq!(asker(" @LeafdTK ", false).as_deref(), Ok("LeafdTK"));
        assert!(asker("not a login", false).is_err());
        assert_eq!(asker("u0123abcd", true).as_deref(), Ok("U0123ABCD"));
        assert!(asker("seb", true).is_err(), "a name isn't an ID: anyone can be called seb");
        let p = with_asker(with_asker(Profile::default(), "LeafdTK".into(), false), "leafdtk".into(), false);
        assert_eq!(p.github_askers, vec!["LeafdTK".to_owned()], "once");
    }

    #[test]
    fn adding_again_by_the_same_name_replaces() {
        let p = with_server(Profile::default(), server_from("Linear", "https://a.dev/mcp", "").unwrap());
        let p = with_server(p, server_from("linear", "https://b.dev/mcp", "").unwrap());
        assert_eq!(p.mcp.iter().map(|m| m.url.as_str()).collect::<Vec<_>>(), ["https://b.dev/mcp"]);
        let p = with_link(p, link_from("Orchard docs", "https://a", "").unwrap());
        let p = with_link(p, link_from("orchard docs", "https://b", "the API").unwrap());
        assert_eq!(p.links, vec![Link { name: "orchard docs".into(), url: "https://b".into(), note: "the API".into() }]);
        assert!(link_from("x", " ", "").is_err());
    }
}
