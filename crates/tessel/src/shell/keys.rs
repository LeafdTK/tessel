use super::*;
use tessel_proto::keys::KeyInfo;
use tessel_proto::{Request, Response};

pub(crate) struct KeyForm {
    pub name: Entity<InputState>,
    pub host: Entity<InputState>,
    pub env: Entity<InputState>,
    pub secret: Entity<InputState>,
    pub filling: Option<String>,
}

impl KeyForm {
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        Self {
            name: cx.new(|cx| InputState::new(window, cx).placeholder("stripe")),
            host: cx.new(|cx| InputState::new(window, cx).placeholder("api.stripe.com")),
            env: cx.new(|cx| InputState::new(window, cx).placeholder("Optional: STRIPE_KEY")),
            secret: cx.new(|cx| InputState::new(window, cx).placeholder("sk_live_…").masked(true)),
            filling: None,
        }
    }
}

impl Shell {
    pub(crate) fn keys_answer(&mut self, result: Result<Response, String>) {
        match result {
            Ok(Response::Keys { keys, uses, .. }) => self.keys = Some((keys, uses)),
            Ok(_) => {}
            Err(e) => self.error = Some(e),
        }
    }

    fn add_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let f = &self.key_inputs;
        let read = |e: &Entity<InputState>, cx: &Context<Self>| e.read(cx).value().trim().to_owned();
        let (name, host, env, secret) = (read(&f.name, cx), read(&f.host, cx), read(&f.env, cx), read(&f.secret, cx));
        if name.is_empty() || host.is_empty() || secret.is_empty() {
            self.say("A key needs a name, the host it's for, and its secret.");
            cx.notify();
            return;
        }
        let key = KeyInfo { name, hosts: host.split(',').map(|h| h.trim().to_owned()).filter(|h| !h.is_empty()).collect(), header: "authorization".into(), format: "Bearer {key}".into(), env: (!env.is_empty()).then_some(env), ..Default::default() };
        self.cmd(Cmd::Ask { tag: "keys", req: Request::KeySet { key, value: Some(secret) } });
        for e in [f.name.clone(), f.host.clone(), f.env.clone(), f.secret.clone()] {
            e.update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.settings_adding = None;
        cx.notify();
    }

    fn fill_key_open(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.key_inputs.filling = Some(name);
        self.key_inputs.secret.update(cx, |s, cx| {
            s.set_value("", window, cx);
            s.focus(window, cx);
        });
        self.settings_adding = Some("key-secret");
        cx.notify();
    }

    fn fill_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let secret = self.key_inputs.secret.read(cx).value().trim().to_owned();
        let key = self.keys.as_ref().and_then(|(keys, _)| keys.iter().find(|k| Some(&k.name) == self.key_inputs.filling.as_ref())).cloned();
        let Some(key) = key.filter(|_| !secret.is_empty()) else { return };
        self.cmd(Cmd::Ask { tag: "keys", req: Request::KeySet { key, value: Some(secret) } });
        self.close_key_form(window, cx);
    }

    fn close_key_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.key_inputs.filling = None;
        self.key_inputs.secret.update(cx, |s, cx| s.set_value("", window, cx));
        self.settings_adding = None;
        cx.notify();
    }

    fn github_from_cli(&mut self, cx: &mut Context<Self>) {
        if !super::outside() {
            return;
        }
        let token = std::process::Command::new("gh").args(["auth", "token"]).output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned()).filter(|t| !t.is_empty());
        let Some(token) = token else {
            self.error = Some("The GitHub CLI isn't signed in here: run gh auth login, then try again.".into());
            cx.notify();
            return;
        };
        let api = KeyInfo { name: "github".into(), hosts: vec!["api.github.com".into(), "uploads.github.com".into()], header: "authorization".into(), format: "Bearer {key}".into(), env: Some("GH_TOKEN".into()), ..Default::default() };
        let git = KeyInfo { name: "github-git".into(), hosts: vec!["github.com".into()], header: "authorization".into(), format: "Basic {basic:x-access-token}".into(), ..Default::default() };
        self.cmd(Cmd::Ask { tag: "keys", req: Request::KeySet { key: api, value: Some(token.clone()) } });
        self.cmd(Cmd::Ask { tag: "keys", req: Request::KeySet { key: git, value: Some(token) } });
        cx.notify();
    }

    pub(crate) fn keys_actions(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let github = super::cards::button(&self.palette.get(), "key-github", "Use GitHub CLI login", None, theme::ButtonKind::Secondary).on_click(cx.listener(|this, _, _, cx| this.github_from_cli(cx))).into_any_element();
        std::iter::once(github).chain(self.adding_open("key-new", "Add", "key", cx)).collect()
    }

    pub(crate) fn keys_settings(&self, cx: &mut Context<Self>) -> Div {
        use super::cards::*;
        let p = self.palette.get();
        let page = v_flex().gap(theme::z(12.));
        let Some((keys, uses)) = &self.keys else { return page.child(empty(&p, "Loading…")) };
        let f = &self.key_inputs;
        let adding = self.settings_adding == Some("key");
        let typed = |i: &Entity<InputState>| super::profile::filled(i, cx);
        let able = typed(&f.name) && typed(&f.host) && typed(&f.secret);
        let fillable = typed(&f.secret);

        let mut body = card_body();
        if adding {
            body = body.child(
                inset(&p, "key-form")
                    .child(h_flex().gap(theme::z(8.)).child(field(&p, "Name", input(&p, &f.name, "key-name"))).child(field(&p, "Host", input(&p, &f.host, "key-host"))))
                    .child(h_flex().gap(theme::z(8.)).child(field(&p, "Environment variable", input(&p, &f.env, "key-env"))).child(field(&p, "Secret", input(&p, &f.secret, "key-secret"))))
                    .child(
                        h_flex()
                            .justify_end()
                            .gap(theme::z(8.))
                            .child(button(&p, "key-cancel", "Cancel", None, theme::ButtonKind::Ghost).on_click(cx.listener(|this, _, _, cx| {
                                this.settings_adding = None;
                                cx.notify();
                            })))
                            .child(button(&p, "key-add", "Add key", None, theme::when(able, theme::ButtonKind::Primary)).on_click(cx.listener(|this, _, window, cx| this.add_key(window, cx)))),
                    ),
            );
        }
        let keys: Vec<&KeyInfo> = keys.iter().filter(|k| k.name != tessel_proto::calendar::KEY).collect();
        if keys.is_empty() && !adding {
            body = body.child(empty(&p, "No keys yet."));
        }
        for (i, k) in keys.iter().enumerate() {
            let name = k.name.clone();
            let filling = self.settings_adding == Some("key-secret") && f.filling.as_ref() == Some(&name);
            let detail = format!("{}{}", k.hosts.join(", "), k.env.as_deref().map(|e| format!(" · ${e}")).unwrap_or_default());
            let fill = name.clone();
            body = body.child(
                line(&p, format!("keyrow-{name}"), i == 0)
                    .child(row_icon(&p, "icons/key-round.svg"))
                    .child(line_text(&p, name.clone(), detail))
                    .when(!k.stored, |d| d.child(theme::badge("Key missing", p.blocked)))
                    .when(!k.stored && !filling, |d| {
                        d.child(button(&p, format!("key-fill-{name}"), "Add key", None, theme::ButtonKind::Secondary).on_click(cx.listener(move |this, _, window, cx| this.fill_key_open(fill.clone(), window, cx))))
                    })
                    .when(k.uses > 0, |d| d.child(div().flex_shrink_0().set(Type::Subheadline).text_color(p.secondary).child(format!("Used {}×", k.uses))))
                    .child(icon_button(&p, format!("key-rm-{name}"), "trash").on_click(cx.listener(move |this, _, _, cx| {
                        this.cmd(Cmd::Ask { tag: "keys", req: Request::KeyRemove { name: name.clone() } });
                        cx.notify();
                    }))),
            );
            if filling {
                body = body.child(
                    inset(&p, "key-secret-form").child(field(&p, "Secret", input(&p, &f.secret, "key-fill-secret"))).child(
                        h_flex()
                            .justify_end()
                            .gap(theme::z(8.))
                            .child(button(&p, "key-fill-cancel", "Cancel", None, theme::ButtonKind::Ghost).on_click(cx.listener(|this, _, window, cx| this.close_key_form(window, cx))))
                            .child(button(&p, "key-fill-save", "Add key", None, theme::when(fillable, theme::ButtonKind::Primary)).on_click(cx.listener(|this, _, window, cx| this.fill_key(window, cx)))),
                    ),
                );
            }
        }
        let mut page = page.child(frame(&p).id("keys-list").test_support().child(body));
        if !uses.is_empty() {
            let mut recent = card_body();
            for (i, u) in uses.iter().take(12).enumerate() {
                recent = recent.child(
                    line(&p, format!("key-use-{i}"), i == 0)
                        .min_h(theme::z(32.))
                        .py(theme::z(4.))
                        .child(super::frame::mark(if u.allowed { super::frame::Mark::Done } else { super::frame::Mark::Failed }, false, &p))
                        .child(div().flex_1().min_w_0().set(Type::Code).text_color(p.secondary).truncate().child(format!("{} {}{}", u.method, u.host, u.path)))
                        .children((!u.allowed).then(|| div().flex_shrink_0().set(Type::Subheadline).text_color(p.failed).child("Refused")))
                        .child(super::frame::time(&p, super::stage::age_of(u.at_ms, super::now_ms()))),
                );
            }
            page = page.child(card(&p, "keys-recent", "Recent use", vec![]).child(recent));
        }
        page
    }
}
