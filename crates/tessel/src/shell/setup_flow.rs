//! setting up a dev box, as a flow of its own: where it is, what of yours it
//! gets (your Claude: its sign-in, CLAUDE.md, settings, skills and the rest;
//! who you are to git; your GitHub sign-in), then setting it up as you
//! watch, then ready.
//!
//! it also opens at "what it gets" for a box that's set up already, to bring
//! things later.

use super::*;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Icon;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::switch::Switch;
use tessel_remote::carry::{Carry, Inventory};
use tessel_remote::claude_login::{Heard, Login};
use tessel_remote::hosts::{Host, Hosts};
use tessel_remote::setup::{Options, Said};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Where,
    Bring,
    Setup,
    Ready,
}

impl Step {
    fn number(self) -> usize {
        match self {
            Step::Where => 0,
            Step::Bring => 1,
            Step::Setup => 2,
            Step::Ready => 3,
        }
    }
}

/// where signing Claude in there stands.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SignIn {
    Needed,
    /// not asked for: they'll sign in there themselves (or already have).
    Later,
    /// `claude setup-token` is running: waiting on the browser.
    Waiting { url: Option<String>, wants_code: bool },
    Done,
    /// a token typed in: one made with `claude setup-token` anywhere.
    Pasting,
    Pasted,
    Failed(String),
}

pub(crate) struct Flow {
    pub(crate) step: Step,
    /// bringing things to a box that's set up already: no "where", no setup.
    pub(crate) existing: Option<String>,
    pub(crate) inv: Inventory,
    pub(crate) carry: Carry,
    pub(crate) sign_in: SignIn,
    login: Option<Login>,
    code: Entity<InputState>,
    /// a long-lived token, pasted.
    token: Entity<InputState>,
    /// the box being added, once "where" is filled in (and its udp port).
    pending: Option<(Host, u16)>,
    /// the box it ended up as.
    pub(crate) host: Option<String>,
    pub(crate) error: Option<String>,
    /// bringing to an existing box: how it went (the setup run says it for a new one).
    bring_run: Option<super::hosts::SetupRun>,
}

impl Flow {
    fn wants_sign_in(&self) -> bool {
        !matches!(self.sign_in, SignIn::Later | SignIn::Done | SignIn::Pasted)
    }
}

fn typed(input: &Entity<InputState>, cx: &gpui_kit::App) -> bool {
    !input.read(cx).value().trim().is_empty()
}

impl Shell {
    pub(crate) fn flow_open(&self) -> bool {
        self.hosts.flow.is_some()
    }

    /// start setting up a new box.
    pub(crate) fn setup_flow_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_flow(None, window, cx);
    }

    /// bring things to `host`, set up already.
    pub(crate) fn setup_flow_bring(&mut self, host: String, window: &mut Window, cx: &mut Context<Self>) {
        self.open_flow(Some(host), window, cx);
    }

    fn open_flow(&mut self, existing: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let inv = tessel_remote::carry::inventory();
        let carry = Carry::suggested(&inv);
        let code = cx.new(|cx| InputState::new(window, cx).placeholder("Paste the code the page shows"));
        let token = cx.new(|cx| InputState::new(window, cx).placeholder("sk-ant-oat01-…").masked(true));
        self.close_settings(cx);
        self.hosts.adding = existing.is_none();
        self.hosts.form = None;
        let sign_in = if existing.is_some() { SignIn::Later } else { SignIn::Needed };
        self.hosts.flow = Some(Flow {
            step: if existing.is_some() { Step::Bring } else { Step::Where },
            host: existing.clone(),
            existing,
            inv,
            carry,
            sign_in,
            login: None,
            code,
            token,
            pending: None,
            error: None,
            bring_run: None,
        });
        cx.notify();
    }

    pub(crate) fn flow_close(&mut self, cx: &mut Context<Self>) {
        // setting up carries on without the flow; only its window goes.
        self.hosts.flow = None;
        self.hosts.adding = false;
        self.hosts.form = None;
        cx.notify();
    }

    fn flow_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(step) = self.hosts.flow.as_ref().map(|f| f.step) else { return };
        match step {
            Step::Where => match self.form_host(cx) {
                Ok(pending) => {
                    if let Some(f) = self.hosts.flow.as_mut() {
                        f.pending = Some(pending);
                        f.step = Step::Bring;
                        f.error = None;
                    }
                }
                Err(e) => {
                    if let Some(f) = self.hosts.flow.as_mut() {
                        f.error = Some(e);
                    }
                }
            },
            Step::Bring => self.flow_go(window, cx),
            Step::Setup => {}
            Step::Ready => self.flow_close(cx),
        }
        cx.notify();
    }

    fn flow_back(&mut self, cx: &mut Context<Self>) {
        if let Some(f) = self.hosts.flow.as_mut()
            && f.step == Step::Bring
            && f.existing.is_none()
        {
            f.step = Step::Where;
            f.error = None;
        }
        cx.notify();
    }

    /// set it up (or bring things to it), with what was picked.
    fn flow_go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.hosts.flow.as_mut() else { return };
        if matches!(f.sign_in, SignIn::Waiting { .. }) {
            f.error = Some("Finish signing in to Claude, or skip it for now.".into());
            return;
        }
        let carry = f.carry.clone();
        f.error = None;
        f.step = Step::Setup;
        if let Some(id) = f.existing.clone() {
            self.flow_bring(id, carry, window, cx);
            return;
        }
        let Some((host, port)) = f.pending.clone() else { return };
        let mut list = Hosts::load(&self.hosts.home);
        let id = list.add(host);
        if let Err(e) = list.save(&self.hosts.home) {
            if let Some(f) = self.hosts.flow.as_mut() {
                f.error = Some(format!("Couldn't save the host: {e}"));
                f.step = Step::Bring;
            }
            return;
        }
        if let Some(f) = self.hosts.flow.as_mut() {
            f.host = Some(id.clone());
        }
        self.hosts_reload();
        self.host_setup(id, Options { port, claude: true, carry: Some(carry) }, false, window, cx);
    }

    /// bring things to a box that's set up, off the ui thread, as the flow watches.
    fn flow_bring(&mut self, id: String, carry: Carry, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = Hosts::load(&self.hosts.home).get(&id).cloned() else { return };
        let home = self.hosts.home.clone();
        if let Some(f) = self.hosts.flow.as_mut() {
            f.bring_run = Some(super::hosts::SetupRun { host: id.clone(), steps: Vec::new(), progress: None, done: None, switch_after: false, started: Instant::now() });
        }
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Result<Said, Result<(), String>>>();
        std::thread::spawn(move || {
            let r = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string()).and_then(|rt| {
                let said = tx.clone();
                let mut say = move |s: Said| {
                    let _ = said.send(Ok(s));
                };
                rt.block_on(tessel_remote::setup::bring(&home, &host, carry, &mut say)).map_err(|e| format!("{e:#}"))
            });
            let _ = tx.send(Err(r));
        });
        cx.spawn_in(window, async move |this, cx| {
            while let Some(m) = rx.recv().await {
                let alive = in_window(&this, cx, |this, _, cx| {
                    if let Some(run) = this.hosts.flow.as_mut().and_then(|f| f.bring_run.as_mut()) {
                        match m {
                            Ok(Said::Step(s)) => {
                                run.progress = None;
                                run.steps.push((s, Vec::new()));
                            }
                            Ok(Said::Progress(done, of)) => run.progress = Some((done, of)),
                            Ok(Said::Note(n)) => match run.steps.last_mut() {
                                Some((_, notes)) => notes.push(n),
                                None => run.steps.push((n, Vec::new())),
                            },
                            Err(r) => run.done = Some(r),
                        }
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// sign Claude in for the box: a token made here, in a terminal of its own.
    fn flow_sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.hosts.flow.as_mut() else { return };
        if !super::outside() {
            return;
        }
        let mut login = match tessel_remote::claude_login::start() {
            Ok(l) => l,
            Err(e) => {
                f.sign_in = SignIn::Failed(format!("{e:#}"));
                cx.notify();
                return;
            }
        };
        let mut heard = std::mem::replace(&mut login.heard, tokio::sync::mpsc::unbounded_channel().1);
        f.login = Some(login);
        f.sign_in = SignIn::Waiting { url: None, wants_code: false };
        cx.spawn_in(window, async move |this, cx| {
            while let Some(h) = heard.recv().await {
                let alive = in_window(&this, cx, |this, window, cx| {
                    let Some(f) = this.hosts.flow.as_mut().filter(|f| f.login.is_some()) else { return };
                    match h {
                        Heard::Url(u) => {
                            super::open_url(cx, &u);
                            f.sign_in = SignIn::Waiting { url: Some(u), wants_code: matches!(f.sign_in, SignIn::Waiting { wants_code: true, .. }) };
                        }
                        Heard::WantsCode => {
                            let url = match &f.sign_in {
                                SignIn::Waiting { url, .. } => url.clone(),
                                _ => None,
                            };
                            f.sign_in = SignIn::Waiting { url, wants_code: true };
                            f.code.update(cx, |s, cx| s.focus(window, cx));
                        }
                        Heard::Token(t) => {
                            f.carry.claude_token = Some(t);
                            f.sign_in = SignIn::Done;
                            f.login = None;
                        }
                        Heard::Failed(why) => {
                            f.sign_in = SignIn::Failed(why);
                            f.login = None;
                        }
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn flow_skip_sign_in(&mut self, cx: &mut Context<Self>) {
        if let Some(f) = self.hosts.flow.as_mut() {
            f.login = None;
            f.error = None;
            f.sign_in = SignIn::Later;
        }
        cx.notify();
    }

    fn flow_send_code(&mut self, cx: &mut Context<Self>) {
        let Some(f) = self.hosts.flow.as_mut() else { return };
        let code = f.code.read(cx).value().trim().to_owned();
        if code.is_empty() {
            return;
        }
        if let Some(l) = &f.login
            && let Err(e) = l.code(&code)
        {
            f.sign_in = SignIn::Failed(e.to_string());
        }
        cx.notify();
    }

    /// a token pasted in, for the box to use: made by `claude setup-token` on any
    /// machine signed in to Claude (it lasts a year).
    fn flow_use_token(&mut self, cx: &mut Context<Self>) {
        let Some(f) = self.hosts.flow.as_mut() else { return };
        let t: String = f.token.read(cx).value().chars().filter(|c| !c.is_whitespace()).collect();
        if t.is_empty() {
            return;
        }
        if !t.starts_with("sk-ant-") || t.len() < 40 {
            f.sign_in = SignIn::Failed("that isn't a Claude token. They start with sk-ant-oat01-".into());
            cx.notify();
            return;
        }
        f.login = None;
        f.carry.claude_token = Some(t);
        f.sign_in = SignIn::Pasted;
        cx.notify();
    }

    fn flow_paste_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.hosts.flow.as_mut() else { return };
        f.login = None;
        f.sign_in = SignIn::Pasting;
        f.token.update(cx, |s, cx| {
            s.set_value("", window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    /// the setup run the flow is watching: its own (bringing), or the box's setup.
    fn flow_run(&self) -> Option<&super::hosts::SetupRun> {
        let f = self.hosts.flow.as_ref()?;
        f.bring_run.as_ref().or_else(|| self.hosts.run.as_ref().filter(|r| Some(&r.host) == f.host.as_ref()))
    }

    // ---- drawing ------------------------------------------------------------------

    pub(crate) fn setup_flow_layer(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(f) = self.hosts.flow.as_ref() else { return div().into_any_element() };
        let p = self.palette.get();
        let step = match (f.step, self.flow_run().and_then(|r| r.done.as_ref())) {
            (Step::Setup, Some(Ok(()))) => Step::Ready,
            (s, _) => s,
        };
        let name = f.pending.as_ref().map(|(h, _)| h.name.clone()).or_else(|| f.host.as_ref().and_then(|id| self.hosts.list.get(id)).map(|h| h.name.clone())).unwrap_or_default();
        let running = step == Step::Setup && self.flow_run().is_none_or(|r| r.done.is_none());
        let failed = self.flow_run().and_then(|r| r.done.as_ref()).is_some_and(Result::is_err);
        let title = match step {
            Step::Where => "Add a dev box".to_owned(),
            Step::Bring => "Bring your Claude".to_owned(),
            Step::Setup if failed => format!("{name} isn't set up"),
            Step::Setup => format!("Setting up {name}"),
            Step::Ready => format!("{name} is ready"),
        };

        let mut steps = h_flex().gap(px(14.)).set(Type::Callout);
        for (i, n) in ["Where", "Bring", "Set up", "Ready"].iter().enumerate() {
            if f.existing.is_some() && i == 0 {
                continue;
            }
            let on = i == step.number();
            steps = steps.child(div().text_color(if on { p.label } else { p.secondary }).when(on, |d| d.font_weight(FontWeight(600.))).child(*n));
        }

        let body: AnyElement = match step {
            Step::Where => self.flow_where(cx),
            Step::Bring => self.flow_bring_el(cx),
            Step::Setup | Step::Ready => self.flow_progress(),
        };

        let next_label = match step {
            Step::Where => "Next",
            Step::Bring if f.existing.is_some() => "Bring it",
            Step::Bring => "Set it up",
            Step::Setup => "Close",
            Step::Ready => "Done",
        };
        let footer = h_flex()
            .gap_2()
            .justify_end()
            .children(running.then(|| div().flex_1().min_w_0().set(Type::Subheadline).text_color(p.secondary).child("Closing this doesn't stop it.")))
            .when(matches!(step, Step::Where | Step::Bring), |d| {
                d.child(theme::button(&p, "flow-close", "Cancel", None, theme::ButtonKind::Ghost).test_support().on_click(cx.listener(|this, _, _, cx| this.flow_close(cx))))
            })
            .when(step == Step::Bring && f.existing.is_none(), |d| {
                d.child(theme::button(&p, "flow-back", "Back", None, theme::ButtonKind::Secondary).test_support().on_click(cx.listener(|this, _, _, cx| this.flow_back(cx))))
            })
            .when(step == Step::Ready, |d| {
                let id = f.host.clone();
                d.child(theme::button(&p, "flow-show", "Switch to it", None, theme::ButtonKind::Secondary).test_support().on_click(cx.listener(move |this, _, _, cx| {
                    let id = id.clone();
                    this.flow_close(cx);
                    this.switch_host(id, cx);
                })))
            })
            .child(theme::button(&p, "flow-next", next_label, None, if running || (step == Step::Bring && f.wants_sign_in()) { theme::ButtonKind::Secondary } else { theme::ButtonKind::Primary }).test_support().on_click(cx.listener(
                move |this, _, window, cx| {
                    if running || failed {
                        this.flow_close(cx);
                    } else {
                        this.flow_next(window, cx);
                    }
                },
            )));

        div()
            .id("setup-flow-layer")
            .absolute()
            .inset_0()
            .occlude()
            .when(!self.ui.theme.glass.unwrap_or(false), |d| d.bg(gpui_kit::black().opacity(if p.dark { 0.45 } else { 0.18 })))
            .when(crate::glass::liquid(), |d| d.child(super::glass_float(0.)))
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|this, _, _, cx| {
                if this.flow_run().is_none_or(|r| r.done.is_some()) {
                    this.flow_close(cx);
                }
            }))
            .child(
                v_flex()
                    .id("setup-flow")
                    .test_support()
                    .aria_label("Set up a dev box")
                    .w(px(600.))
                    .max_w(relative(0.92))
                    .max_h(relative(0.92))
                    .p_6()
                    .gap_5()
                    .rounded(px(theme::R_PANEL))
                    .border_1()
                    .border_color(p.separator)
                    .bg(p.raised)
                    .shadow_lg()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(h_flex().flex_shrink_0().gap_4().child(div().flex_1().min_w_0().truncate().text_size(px(20.)).line_height(px(26.)).font_weight(FontWeight(650.)).child(title)).child(steps))
                    .child(v_flex().id("flow-body").mx(px(-8.)).px(px(8.)).pb(px(4.)).min_h_0().overflow_y_scroll().child(body))
                    .children(f.error.clone().map(|e| div().flex_shrink_0().set(Type::Callout).text_color(p.failed).child(e)))
                    .child(footer.flex_shrink_0()),
            )
            .into_any_element()
    }

    fn flow_where(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(form) = self.hosts.form.as_ref() else { return div().into_any_element() };
        let p = self.palette.get();
        let card = |id: &'static str, icon: &'static str, name: &'static str, about: &'static str, on: bool, vercel: bool, cx: &mut Context<Self>| {
            h_flex()
                .id(id)
                .test_support()
                .aria_label(SharedString::from(format!("{name}{}", if on { ", chosen" } else { "" })))
                .flex_1()
                .min_w_0()
                .items_start()
                .p(px(14.))
                .gap(px(10.))
                .rounded(px(theme::R_CARD))
                .border_1()
                .border_color(if on { p.accent } else { p.separator })
                .when(on, |d| d.bg(p.accent.opacity(0.06)))
                .when(!on, |d| d.hover(|d| d.bg(p.hover)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(f) = this.hosts.form.as_mut() {
                        f.set_vercel(vercel);
                    }
                    cx.notify();
                }))
                .child(div().flex_shrink_0().pt(px(2.)).child(Icon::empty().path(format!("icons/{icon}.svg")).size(px(16.)).text_color(p.label)))
                .child(v_flex().flex_1().min_w_0().gap(px(2.)).child(div().set(Type::Body).font_weight(FontWeight(550.)).child(name)).child(div().set(Type::Subheadline).text_color(p.secondary).child(about)))
        };
        let vercel = form.is_vercel();
        v_flex()
            .gap_5()
            .child(
                h_flex()
                    .gap_3()
                    .items_stretch()
                    .child(card("flow-kind-ssh", "server", "A machine over SSH", "A cloud VM or a box at home", !vercel, false, cx))
                    .child(card("flow-kind-vercel", "cloud", "A Vercel sandbox", "Runs only while you use it", vercel, true, cx)),
            )
            .child(self.flow_fields(cx))
            .into_any_element()
    }

    fn flow_fields(&self, cx: &mut Context<Self>) -> Div {
        let Some(f) = self.hosts.form.as_ref() else { return v_flex() };
        let p = self.palette.get();
        let label = |text: &'static str| div().set(Type::Callout).font_weight(FontWeight(550.)).child(text);
        let hint = |text: &'static str| div().set(Type::Subheadline).text_color(p.secondary).child(text);
        let field = |name: &'static str, about: &'static str, input: &Entity<InputState>, id: &'static str| {
            v_flex().gap_2().child(label(name)).child(div().id(id).test_support().child(Input::new(input))).when(!about.is_empty(), |d| d.child(hint(about)))
        };
        if f.is_vercel() {
            let vcpus = f.vcpus();
            let size = theme::tray(&p).self_start().children(tessel_remote::vercel::SIZES.map(|n| {
                theme::segment(&p, format!("flow-vcpus-{n}"), n.to_string(), n == vcpus).test_support().aria_label(SharedString::from(format!("{n} CPU"))).on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(f) = this.hosts.form.as_mut() {
                        f.set_vcpus(n);
                    }
                    cx.notify();
                }))
            }));
            let keep = f.keep_disk();
            let disk = h_flex()
                .gap_3()
                .items_center()
                .child(v_flex().flex_1().gap(px(2.)).child(label("Keep its disk")).child(hint(if keep { "Files and installs are there when it wakes." } else { "It starts from the image every time it wakes." })))
                .child(Switch::new("flow-keep-disk").checked(keep).on_click(cx.listener(|this, on: &bool, _, cx| {
                    if let Some(f) = this.hosts.form.as_mut() {
                        f.set_keep_disk(*on);
                    }
                    cx.notify();
                })));
            let button = |id: &'static str, text: &'static str, changing: bool, cx: &mut Context<Self>| {
                theme::button(&p, id, text, None, theme::ButtonKind::Secondary).test_support().on_click(cx.listener(move |this, _, window, cx| {
                    if let Some(f) = this.hosts.form.as_mut() {
                        f.set_changing_token(changing);
                        f.token_input().update(cx, |s, cx| {
                            s.set_value("", window, cx);
                            if changing {
                                s.focus(window, cx);
                            }
                        });
                    }
                    cx.notify();
                }))
            };
            let typing = !f.has_token() || f.changing_token();
            let account = v_flex()
                .gap_2()
                .child(
                    h_flex()
                        .gap_3()
                        .child(v_flex().flex_1().gap(px(2.)).child(label("Vercel account")).child(hint(if typing { "Paste a token from vercel.com › Account Settings › Tokens." } else { "Token saved in this Mac's keychain" })))
                        .when(f.has_token(), |d| d.child(if typing { button("flow-token-keep", "Cancel", false, cx) } else { button("flow-token-change", "Change", true, cx) })),
                )
                .when(typing, |d| d.child(div().id("host-form-token").test_support().child(Input::new(f.token_input()))));
            v_flex()
                .gap_4()
                .child(field("Name", "", &f.name, "host-form-name"))
                .child(account)
                .child(
                    h_flex()
                        .gap_3()
                        .items_start()
                        .child(div().flex_1().child(field("Team ID", "On the team's settings page in Vercel", f.team_input(), "host-form-team")))
                        .child(div().flex_1().child(field("Project ID", "On the project's settings page in Vercel", f.project_input(), "host-form-project"))),
                )
                .child(v_flex().gap_2().child(label("CPUs")).child(size).child(div().set(Type::Subheadline).text_color(p.secondary).child(format!("{} GB of memory", vcpus * 2))))
                .child(disk)
        } else {
            v_flex()
                .gap_4()
                .child(field("Address", "It can't ask for a password, so sign in with an SSH key.", &f.ssh, "host-form-ssh"))
                .child(h_flex().gap_3().child(div().flex_1().child(field("Name", "", &f.name, "host-form-name"))).child(div().flex_1().child(field("SSH key (optional)", "", &f.key, "host-form-key"))))
        }
    }

    fn flow_bring_el(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(f) = self.hosts.flow.as_ref() else { return div().into_any_element() };
        let p = self.palette.get();
        let inv = &f.inv;
        let words = move |name: &'static str, about: String| v_flex().flex_1().min_w_0().gap(px(2.)).child(div().set(Type::Body).font_weight(FontWeight(550.)).child(name)).child(div().set(Type::Subheadline).text_color(p.secondary).child(about));
        let row = |id: &'static str, name: &'static str, about: String, on: bool, have: bool, flip: fn(&mut Carry, bool), cx: &mut Context<Self>| {
            h_flex().py(px(9.)).gap_3().border_t_1().border_color(p.separator).child(words(name, about)).child(Switch::new(id).checked(on && have).disabled(!have).on_click(cx.listener(move |this, on: &bool, _, cx| {
                if let Some(f) = this.hosts.flow.as_mut() {
                    flip(&mut f.carry, *on);
                }
                cx.notify();
            })))
        };
        let act = |id: &'static str, label: &'static str, kind: theme::ButtonKind| theme::button(&p, id, label, None, kind).test_support();
        let said = |text: &'static str| {
            h_flex().gap_2().child(Icon::empty().path("icons/circle-check.svg").size(px(15.)).text_color(p.finished)).child(div().set(Type::Body).child(text)).into_any_element()
        };
        let kb = |b: u64| if b >= 1024 { format!("{} KB", b / 1024) } else { format!("{b} bytes") };
        let plural = |n: usize, one: &str| match n {
            0 => "None on this Mac".to_owned(),
            1 => format!("1 {one}"),
            n => format!("{n} {one}s"),
        };
        let c = &f.carry;
        let skip = |cx: &mut Context<Self>| act("flow-skip-sign-in", "Skip for now", theme::ButtonKind::Ghost).on_click(cx.listener(|this, _, _, cx| this.flow_skip_sign_in(cx)));
        let sign_in: AnyElement = match &f.sign_in {
            SignIn::Needed => v_flex()
                .gap_3()
                .child(words("Sign in to Claude", if inv.claude { "The host needs its own sign-in. Sharing this Mac's would sign you out here.".into() } else { "Claude Code isn't on this Mac, so paste a token from one that has it.".into() }))
                .child(
                    h_flex()
                        .gap_2()
                        .when(inv.claude, |d| d.child(act("flow-sign-in", "Sign in", theme::ButtonKind::Primary).on_click(cx.listener(|this, _, window, cx| this.flow_sign_in(window, cx)))))
                        .child(act("flow-paste-token", "Paste a token", if inv.claude { theme::ButtonKind::Secondary } else { theme::ButtonKind::Primary }).on_click(cx.listener(|this, _, window, cx| this.flow_paste_open(window, cx))))
                        .child(div().flex_1())
                        .child(skip(cx)),
                )
                .into_any_element(),
            SignIn::Later => h_flex()
                .gap_2()
                .child(words(
                    "Claude sign-in",
                    if f.existing.is_some() { "The host needs its own. Sharing this Mac's would sign you out here.".into() } else { "Skipped. Sign in there later from Settings › Hosts.".into() },
                ))
                .child(act("flow-paste-token", "Paste a token", theme::ButtonKind::Secondary).on_click(cx.listener(|this, _, window, cx| this.flow_paste_open(window, cx))))
                .when(inv.claude, |d| d.child(act("flow-sign-in", "Sign in", theme::ButtonKind::Secondary).on_click(cx.listener(|this, _, window, cx| this.flow_sign_in(window, cx)))))
                .into_any_element(),
            SignIn::Waiting { wants_code, .. } => v_flex()
                .gap_2()
                .child(h_flex().gap_2().child(div().flex_1().min_w_0().set(Type::Body).child(if *wants_code { "Approve it in your browser, then paste the code it shows." } else { "Opening your browser…" })).child(skip(cx)))
                .when(*wants_code, |d| {
                    d.child(
                        h_flex()
                            .gap_2()
                            .child(div().id("flow-code").test_support().flex_1().child(Input::new(&f.code)))
                            .child(act("flow-code-go", "Continue", theme::when(typed(&f.code, cx), theme::ButtonKind::Primary)).when(typed(&f.code, cx), |b| b.on_click(cx.listener(|this, _, _, cx| this.flow_send_code(cx))))),
                    )
                })
                .into_any_element(),
            SignIn::Done => said("Signed in, for a year"),
            SignIn::Pasting => v_flex()
                .gap_2()
                .child(words("Claude token", "Run `claude setup-token` on a machine that's signed in. It lasts a year.".into()))
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().id("flow-token").test_support().flex_1().child(Input::new(&f.token)))
                        .child(act("flow-token-back", "Cancel", theme::ButtonKind::Ghost).on_click(cx.listener(|this, _, _, cx| {
                            if let Some(f) = this.hosts.flow.as_mut() {
                                f.sign_in = if f.existing.is_some() { SignIn::Later } else { SignIn::Needed };
                            }
                            cx.notify();
                        })))
                        .child(act("flow-token-go", "Use it", theme::when(typed(&f.token, cx), theme::ButtonKind::Primary)).when(typed(&f.token, cx), |b| b.on_click(cx.listener(|this, _, _, cx| this.flow_use_token(cx))))),
                )
                .into_any_element(),
            SignIn::Pasted => said("Using the token you pasted"),
            SignIn::Failed(why) => v_flex()
                .gap_3()
                .child(div().set(Type::Callout).text_color(p.failed).child(format!("Didn't sign in: {why}")))
                .child(h_flex().gap_2()
                .child(act("flow-paste-token", "Paste a token", theme::ButtonKind::Secondary).on_click(cx.listener(|this, _, window, cx| this.flow_paste_open(window, cx))))
                .child(act("flow-sign-in", "Try again", theme::ButtonKind::Secondary).on_click(cx.listener(|this, _, window, cx| this.flow_sign_in(window, cx))))
                .child(div().flex_1())
                .child(skip(cx)))
                .into_any_element(),
        };
        let sign_in = div()
            .id("flow-sign-in-card")
            .test_support()
            .mb(px(12.))
            .when(f.wants_sign_in(), |d| d.p(px(14.)).rounded(px(theme::R_CARD)).border_1().border_color(p.blocked.opacity(0.45)).bg(p.blocked.opacity(0.08)))
            .child(sign_in);
        v_flex()
            .child(sign_in)
            .child(row("flow-claude-md", "CLAUDE.md", inv.claude_md.map_or_else(|| "None on this Mac".into(), kb), c.claude_md, inv.claude_md.is_some(), |c, on| c.claude_md = on, cx))
            .child(row("flow-settings", "Settings", "Model, permissions and plugins, without hooks or the status line".into(), c.settings, inv.settings, |c, on| c.settings = on, cx))
            .child(row("flow-skills", "Skills", plural(inv.skills, "skill"), c.skills, inv.skills > 0, |c, on| c.skills = on, cx))
            .child(row("flow-commands", "Commands", plural(inv.commands, "command"), c.commands, inv.commands > 0, |c, on| c.commands = on, cx))
            .child(row("flow-agents", "Agents", plural(inv.agents, "agent"), c.agents, inv.agents > 0, |c, on| c.agents = on, cx))
            .child(row("flow-mcp", "MCP servers", if inv.mcp == 0 { plural(0, "") } else { format!("{}. Ones that run a program here won't run there.", plural(inv.mcp, "server")) }, c.mcp, inv.mcp > 0, |c, on| c.mcp = on, cx))
            .child(row("flow-git", "Git identity", inv.git.as_ref().map_or_else(|| "Not set on this Mac".into(), |(n, e)| format!("{n} <{e}>")), c.git, inv.git.is_some(), |c, on| c.git = on, cx))
            .child(row("flow-gh", "GitHub sign-in", if inv.gh { "Agents there can push and open pull requests as you".into() } else { "The GitHub CLI isn't signed in on this Mac".into() }, c.gh, inv.gh, |c, on| c.gh = on, cx))
            .into_any_element()
    }

    fn flow_progress(&self) -> AnyElement {
        let p = self.palette.get();
        let line = |mark: AnyElement, ink: Hsla, text: String| h_flex().gap(px(10.)).items_start().child(h_flex().size(px(18.)).flex_shrink_0().justify_center().child(mark)).child(div().flex_1().min_w_0().text_color(ink).child(text));
        let glyph = |name: &str, ink: Hsla| Icon::empty().path(format!("icons/{name}.svg")).size(px(14.)).text_color(ink).into_any_element();
        let going = || super::live_dot(theme::working(&p), &p).into_any_element();
        let mut log = v_flex().gap(px(8.)).set(Type::Body);
        let Some(run) = self.flow_run() else { return log.child(line(going(), p.label, "Starting…".into())).into_any_element() };
        let n = run.steps.len();
        for (i, (s, notes)) in run.steps.iter().enumerate() {
            let last = i + 1 == n;
            let (mark, ink) = match (&run.done, last) {
                (None, true) => (going(), p.label),
                (Some(Err(_)), true) => (glyph("x", p.failed), p.label),
                _ => (glyph("check", p.finished), p.secondary),
            };
            log = log.child(line(mark, ink, s.clone()));
            for note in notes {
                log = log.child(div().pl(px(28.)).set(Type::Subheadline).text_color(p.secondary).child(note.clone()));
            }
            if let (true, None, Some((done, of))) = (last, &run.done, run.progress) {
                log = log.child(div().pl(px(28.)).child(super::hosts::progress_bar(done, of, theme::working(&p), p.fill, p.secondary)));
            }
        }
        match &run.done {
            Some(Ok(())) => log = log.child(div().pl(px(28.)).set(Type::Subheadline).text_color(p.secondary).child(format!("Took {}s", run.started.elapsed().as_secs()))),
            Some(Err(e)) => log = log.child(div().pl(px(28.)).text_color(p.failed).child(e.clone())),
            None => {}
        }
        log.into_any_element()
    }
}
