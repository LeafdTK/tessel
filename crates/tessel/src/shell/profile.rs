use super::*;
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Icon;
use tessel_proto::profile::{Link, McpServer, Profile};
use tessel_proto::{Request, Response};

pub(crate) struct ProfileForm {
    pub about: Entity<TextareaState>,
    pub link_name: Entity<InputState>,
    pub link_url: Entity<InputState>,
    pub link_note: Entity<InputState>,
    pub mcp_name: Entity<InputState>,
    pub mcp_target: Entity<InputState>,
    pub mcp_auth: Entity<InputState>,
}

impl ProfileForm {
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        Self {
            about: cx.new(|cx| TextareaState::new(window, cx).auto_grow(4, 14).placeholder("Who you are, what you run, how you like things done. Every agent reads this.")),
            link_name: cx.new(|cx| InputState::new(window, cx).placeholder("name, like Orchard docs")),
            link_url: cx.new(|cx| InputState::new(window, cx).placeholder("https://docs.example.com")),
            link_note: cx.new(|cx| InputState::new(window, cx).placeholder("when to read it (optional)")),
            mcp_name: cx.new(|cx| InputState::new(window, cx).placeholder("name, like linear")),
            mcp_target: cx.new(|cx| InputState::new(window, cx).placeholder("https://mcp.linear.app/mcp or npx -y some-server")),
            mcp_auth: cx.new(|cx| InputState::new(window, cx).placeholder("Authorization header (optional)").masked(true)),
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
            return Err("An Authorization header is for servers at a URL; a command takes its secrets from Credentials.".into());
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
    pub(crate) fn profile_answer(&mut self, result: Result<Response, String>, cx: &mut Context<Self>) {
        match result {
            Ok(Response::Profile { profile }) => {
                let typed = self.profile_inputs.about.read(cx).value().trim().to_owned();
                let shown = self.profile.as_ref().map(|p| p.about.trim().to_owned()).unwrap_or_default();
                if typed == shown {
                    self.profile_fill = Some(profile.about.clone());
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
        next.about = self.profile_inputs.about.read(cx).value().trim().to_owned();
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
                self.save_profile(|p| with_server(p, server), cx);
            }
            Err(e) => {
                self.error = Some(e);
                cx.notify();
            }
        }
    }

    pub(crate) fn profile_settings(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette.get();
        let dim = |t: String| div().set(Type::Subheadline).text_color(p.secondary).child(t);
        let head = |t: &'static str| div().pt_3().set(Type::Headline).text_color(p.label).child(t);
        let mut col = v_flex().px_4().py_4().gap_3();
        let Some(profile) = &self.profile else { return col.child(dim("Loading…".into())) };
        let f = &self.profile_inputs;
        let typed = f.about.read(cx).value().trim().to_owned();
        let changed = typed != profile.about.trim();

        col = col
            .child(head("About You"))
            .child(div().id("profile-about").rounded(px(theme::R_TILE)).border_1().border_color(p.separator).px_3().py_2().child(Textarea::new(&f.about).appearance(false)))
            .child(h_flex().child(Button::new("profile-about-save").small().primary().label("Save").disabled(!changed).on_click(cx.listener(|this, _, _, cx| this.save_profile(|p| p, cx)))));

        let row = |id: String, icon: &'static str, title: String, detail: String, remove: Box<dyn Fn(&mut Shell, &mut Context<Shell>)>| {
            h_flex()
                .id(ElementId::from(SharedString::from(id.clone())))
                .test_support()
                .gap_3()
                .py_2()
                .child(Icon::empty().path(icon).size(theme::z(14.)).text_color(p.label))
                .child(v_flex().flex_1().min_w_0().child(div().set(Type::Callout).text_color(p.label).child(title)).child(div().set(Type::Subheadline).text_color(p.secondary).truncate().child(detail)))
                .child(Button::new(ElementId::from(SharedString::from(format!("{id}-rm")))).small().ghost().icon(Icon::empty().path("icons/trash.svg")).on_click(cx.listener(move |this, _, _, cx| remove(this, cx))))
        };

        col = col.child(head("Docs and References"));
        if profile.links.is_empty() {
            col = col.child(dim("Nothing yet. Agents read these before guessing how your systems work.".into()));
        }
        for l in &profile.links {
            let name = l.name.clone();
            let detail = if l.note.is_empty() { l.url.clone() } else { format!("{} · {}", l.url, l.note) };
            col = col.child(row(
                format!("profile-link-{}", McpServer { name: name.clone(), ..Default::default() }.slug()),
                "icons/book-open.svg",
                name.clone(),
                detail,
                Box::new(move |this, cx| {
                    let name = name.clone();
                    this.save_profile(move |mut p| {
                        p.links.retain(|l| l.name != name);
                        p
                    }, cx)
                }),
            ));
        }
        col = col
            .child(h_flex().gap_2().child(div().flex_1().child(Input::new(&f.link_name).id("link-name").small())).child(div().flex_1().child(Input::new(&f.link_url).id("link-url").small())))
            .child(h_flex().gap_2().child(div().flex_1().child(Input::new(&f.link_note).id("link-note").small())).child(Button::new("link-add").small().outline().label("Add Link").on_click(cx.listener(|this, _, window, cx| this.add_link(window, cx)))));

        col = col.child(head("MCP Servers"));
        if profile.mcp.is_empty() {
            col = col.child(dim("Nothing yet. Every agent gets these tools, next to tessel's own.".into()));
        }
        for m in &profile.mcp {
            let slug = m.slug();
            let target = if m.command.is_empty() { m.url.clone() } else { std::iter::once(m.command.clone()).chain(m.args.iter().cloned()).collect::<Vec<_>>().join(" ") };
            let detail = if m.headers.is_empty() { target } else { format!("{target} · signed in") };
            col = col.child(row(
                format!("profile-mcp-{slug}"),
                "icons/plug.svg",
                m.name.clone(),
                detail,
                Box::new(move |this, cx| {
                    let slug = slug.clone();
                    this.save_profile(move |mut p| {
                        p.mcp.retain(|m| m.slug() != slug);
                        p
                    }, cx)
                }),
            ));
        }
        col = col
            .child(h_flex().gap_2().child(div().w(px(180.)).child(Input::new(&f.mcp_name).id("mcp-name").small())).child(div().flex_1().child(Input::new(&f.mcp_target).id("mcp-target").small())))
            .child(h_flex().gap_2().child(div().flex_1().child(Input::new(&f.mcp_auth).id("mcp-auth").small())).child(Button::new("mcp-add").small().outline().label("Add Server").on_click(cx.listener(|this, _, window, cx| this.add_server(window, cx)))));

        col.child(head("Credentials")).child(
            h_flex()
                .gap_3()
                .child(dim("API keys stay in the keychain and are added to requests on the way out; agents never see them.".into()))
                .child(Button::new("profile-credentials").small().outline().label("Open Credentials").on_click(cx.listener(|this, _, _, cx| {
                    this.settings_section = "keys";
                    this.settings_asks();
                    cx.notify();
                }))),
        )
    }

    pub(crate) fn fill_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(about) = self.profile_fill.take() {
            self.profile_inputs.about.update(cx, |s, cx| s.set_value(about, window, cx));
        }
    }

    pub(crate) fn settings_asks(&mut self) {
        match self.settings_section {
            "keys" => self.cmd(Cmd::Ask { tag: "keys", req: Request::Keys }),
            "you" => self.cmd(Cmd::Ask { tag: "profile", req: Request::Profile }),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{link_from, server_from, with_link, with_server};
    use tessel_proto::profile::{Link, Profile};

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
