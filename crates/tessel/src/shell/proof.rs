use super::Shell;
use super::frame::{self, Mark};
use super::panel::Tab;
use crate::bridge::Cmd;
use crate::theme::{self, Type, Typeset as _};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tessel_proto::proof::{Proof, Verdict};
use tessel_proto::{Request, SessionId, ShipStep};

const TEACH: &str = "Teach this repository something to hold every change to, from what I say below. Decide whether it's a rule (something every change must follow) or knowledge (how part of the system works, why, and what's allowed). Ask me with tessel_ask only if something important is unclear. Write the file under .tessel/, then tell me in a line what you added.";

const FROM_FINDING: &str = "A review of a change found the problem below. Make it a house rule for this repository, so every change is checked for it from now on: say it more generally than this one case, and give a short good and bad example. Write it under .tessel/rules/, then tell me in a line what you added.";

const FROM_REVIEW: &str = "In a review of an agent's change I asked for the change below. If it says something every change in this repository should follow, make it a house rule: say it generally, with a short good and bad example, and write it under .tessel/rules/. If it was only about that one change, write nothing and say so in a line. Otherwise tell me in a line what you added.";

const SET_UP: &str = "Set up house rules for this repository, so tessel can prove changes against them. Read what's here first: AGENTS.md, CLAUDE.md, .cursor/rules, the CI config, the build and test scripts, and the last 50 commit subjects. Then work out: verify commands for .tessel/settings.toml that are fast and reliable (a lint, a type check, the quick tests), the 3 to 8 rules that matter most here, and knowledge files for anything a reviewer couldn't guess. Show me the list with tessel_ask (one multiselect, everything ticked) before writing anything. Write what I keep, then tell me in a line what you added.";

pub(crate) fn teach_prompt(typed: &str) -> String {
    format!("{TEACH}\n\nWhat to remember: {typed}\n\n{}", tessel_proto::proof::RULE_FORMAT)
}

pub(crate) const EDGE: f32 = 12.;
pub(crate) const INDENT: f32 = EDGE + 24.;

fn keep_shot(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<std::path::PathBuf> {
    use std::hash::{DefaultHasher, Hash as _, Hasher as _};
    let mut from = DefaultHasher::new();
    path.hash(&mut from);
    let dir = std::env::temp_dir().join("tessel-pictures").join(format!("{:x}", from.finish()));
    std::fs::create_dir_all(&dir)?;
    let file = dir.join(path.file_name().unwrap_or(std::ffi::OsStr::new("picture.png")));
    std::fs::write(&file, bytes)?;
    Ok(file)
}

fn lead(mark: Div) -> Div {
    h_flex().w(px(16.)).flex_shrink_0().justify_center().child(mark)
}

pub(crate) fn check_row(id: impl Into<ElementId>, mark: Div) -> Stateful<Div> {
    h_flex().id(id).flex_shrink_0().min_h(px(28.)).px(px(EDGE)).gap_2().items_center().child(lead(mark))
}

pub(crate) struct Section {
    pub(crate) id: &'static str,
    pub(crate) lead: Div,
    pub(crate) title: &'static str,
    pub(crate) n: Option<usize>,
    pub(crate) said: String,
    pub(crate) act: Option<AnyElement>,
    pub(crate) open: Option<bool>,
}

pub(crate) fn section_body(p: &theme::Palette) -> Div {
    v_flex().flex_shrink_0().py(px(6.)).border_b_1().border_color(p.separator.opacity(0.7))
}

fn plain_rule(id: &str) -> String {
    super::sentence(&id.replace(['-', '_'], " "))
}

pub(crate) fn command_name(proof: &Proof, ix: usize) -> Option<String> {
    let of = |v: &tessel_proto::proof::Verified| super::stage::check_name(&v.command, v.rule.as_deref());
    let name = of(proof.verify.get(ix)?);
    let raw = proof.verify[ix].command.starts_with(name.trim_end_matches('…'));
    let alone = proof.verify.iter().filter(|v| of(v) == name).count() == 1;
    (!raw && alone).then_some(name)
}

pub(crate) fn command_el(id: impl Into<ElementId>, proof: &Proof, ix: usize, p: &theme::Palette) -> AnyElement {
    let command = proof.verify.get(ix).map(|v| v.command.clone()).unwrap_or_default();
    let line = div().id(id).flex_1().min_w_0().truncate().text_color(p.label);
    match command_name(proof, ix) {
        Some(name) => line.set(Type::Callout).child(name).tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(command.clone()).build(window, cx)).into_any_element(),
        None => line.set(Type::Code).child(command).into_any_element(),
    }
}

pub(crate) fn verdict_word(p: &Proof) -> String {
    match p.verdict {
        Verdict::Proving => "Checking…".into(),
        Verdict::Proven => "Passed".into(),
        Verdict::Broken => "Couldn't check".into(),
        Verdict::Concerns | Verdict::Failed => match super::to_fix::proof_count(p) {
            0 => "Checked".into(),
            n => format!("{n} to fix"),
        },
    }
}

impl Shell {
    pub(crate) fn section_open(&self, session: SessionId, id: &str, first: bool) -> bool {
        first != self.to_fix.is_open(&format!("{session} {id}"))
    }

    pub(crate) fn section_band(&self, session: SessionId, s: Section, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let key = format!("{session} {}", s.id);
        frame::band(&p, Some(lead(s.lead)), s.title, s.n)
            .px(px(EDGE))
            .gap_2()
            .id(s.id)
            .test_support()
            .aria_label(s.title)
            .when(!s.said.is_empty(), |d| d.child(div().flex_shrink_0().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(s.said)))
            .children(s.act)
            .when_some(s.open, |d, open| {
                d.cursor_pointer()
                    .hover(|d| d.bg(p.hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.to_fix.toggle(&key);
                        cx.notify();
                    }))
                    .child(Icon::empty().path(if open { "icons/chevron-down.svg" } else { "icons/chevron-right.svg" }).size(px(12.)).flex_shrink_0().text_color(p.tertiary))
            })
            .into_any_element()
    }

    pub(crate) fn factory_on(&self) -> bool {
        self.ui.factory.unwrap_or(false)
    }

    pub(crate) fn prove(&mut self, session: SessionId, anyway: bool, cx: &mut Context<Self>) {
        self.cmd(Cmd::Ask { tag: "proof.run", req: Request::ProofRun { session, anyway } });
        cx.notify();
    }

    pub(crate) fn rules_answer(&mut self, result: Result<tessel_proto::Response, String>) {
        if let (Ok(tessel_proto::Response::Rules { rulebook }), Some(id)) = (result, self.model.open.as_ref().map(|o| o.id)) {
            self.rulebook = Some((id, rulebook));
        }
    }

    fn repo_root(&self) -> Option<String> {
        let s = self.model.open_summary()?;
        Some(s.worktree.as_ref().map_or_else(|| s.cwd.clone(), |w| w.repo.clone()))
    }

    pub(crate) fn teach(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.repo_root() else { return };
        self.authoring = false;
        self.teaching = true;
        self.start_in(root, window, cx);
    }

    pub(crate) fn set_up_rules(&mut self, cx: &mut Context<Self>) {
        let Some(cwd) = self.repo_root() else { return };
        let prompt = format!("{SET_UP}\n\n{}", tessel_proto::proof::RULE_FORMAT);
        self.cmd(Cmd::Create { cwd, worktree: false, from: None, prompt, attachments: Vec::new(), model: Some(tessel_proto::MEDIUM.into()) });
        cx.notify();
    }

    pub(crate) fn rule_from(&mut self, finding: &tessel_proto::proof::Finding, cx: &mut Context<Self>) {
        let Some(cwd) = self.repo_root() else { return };
        let at = match (&finding.file, finding.line) {
            (Some(f), Some(l)) => format!(" ({f}:{l})"),
            (Some(f), None) => format!(" ({f})"),
            _ => String::new(),
        };
        let prompt = format!("{FROM_FINDING}\n\nThe finding{at}: {}\n{}\n\n{}", finding.title, finding.why, tessel_proto::proof::RULE_FORMAT);
        self.cmd(Cmd::Create { cwd, worktree: false, from: None, prompt, attachments: Vec::new(), model: Some(tessel_proto::MEDIUM.into()) });
        cx.notify();
    }

    pub(crate) fn teach_from_review(&mut self, repo: String, said: String, cx: &mut Context<Self>) {
        let prompt = format!("{FROM_REVIEW}\n\nWhat I asked for in review: {said}\n\n{}", tessel_proto::proof::RULE_FORMAT);
        self.cmd(Cmd::Create { cwd: repo, worktree: false, from: None, prompt, attachments: Vec::new(), model: Some(tessel_proto::MEDIUM.into()) });
        cx.notify();
    }

    pub(crate) fn teaching_chip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.teaching {
            return None;
        }
        let p = self.palette.get();
        Some(
            h_flex()
                .id("teaching-chip")
                .test_support()
                .gap_2()
                .px_2()
                .h(px(28.))
                .rounded(px(theme::R_TILE))
                .bg(p.accent.opacity(0.12))
                .text_color(p.accent)
                .child(Icon::empty().path("icons/badge-check.svg").size(theme::z(13.)))
                .child(div().set(Type::Callout).font_weight(FontWeight::MEDIUM).child("Teach this repository: say what every change should follow"))
                .child(Button::new("teaching-cancel").small().ghost().icon(Icon::empty().path("icons/x.svg")).on_click(cx.listener(|this, _, _, cx| {
                    this.teaching = false;
                    cx.notify();
                })))
                .into_any_element(),
        )
    }

    pub(crate) fn house_rules_section(&self, cx: &mut Context<Self>) -> Option<Div> {
        if !self.factory_on() {
            return None;
        }
        let s = self.model.open_summary()?;
        let p = self.palette.get();
        let book = self.rulebook.as_ref().filter(|(id, _)| *id == s.id).map(|(_, b)| b);
        let own: Vec<_> = book.iter().flat_map(|b| &b.rules).filter(|r| !r.builtin).collect();
        let n = own.len() + book.map_or(0, |b| b.knowledge.len());
        let open = self.section_open(s.id, "checks-rules", book.is_some_and(|b| n == 0 || !b.problems.is_empty()));
        let teach = theme::button(&p, "rules-teach", "Add rule", None, theme::ButtonKind::Ghost).text_color(p.secondary).test_support().on_click(cx.listener(|this, _, window, cx| {
            cx.stop_propagation();
            this.teach(window, cx);
        }));
        let head = Section { id: "checks-rules", lead: frame::glyph(&p, "book-open"), title: "Rules", n: (n > 0).then_some(n), said: String::new(), act: Some(teach.into_any_element()), open: book.map(|_| open) };
        let whole = v_flex().flex_shrink_0().child(self.section_band(s.id, head, cx));
        let Some(book) = book.filter(|_| open) else { return Some(whole) };
        let mut col = section_body(&p);
        if n == 0 {
            col = col.child(
                h_flex()
                    .px(px(EDGE))
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().set(Type::Subheadline).text_color(p.secondary).child("Only tessel's own checks so far."))
                    .child(theme::button(&p, "rules-set-up", "Set up", None, theme::ButtonKind::Secondary).test_support().on_click(cx.listener(|this, _, _, cx| this.set_up_rules(cx)))),
            );
        }
        let row = |id: String, title: String, tag: &'static str, path: String, cx: &mut Context<Self>| {
            h_flex()
                .id(ElementId::from(SharedString::from(id)))
                .test_support()
                .h(px(28.))
                .pl(px(INDENT))
                .pr(px(EDGE))
                .gap_3()
                .items_center()
                .hover(|d| d.bg(p.hover))
                .on_click(cx.listener(move |this, _, _, cx| this.open_file(path.clone(), cx)))
                .child(div().flex_1().min_w_0().set(Type::Callout).text_color(p.label).truncate().child(title))
                .when(!tag.is_empty(), |d| d.child(div().flex_shrink_0().set(Type::Subheadline).text_color(p.secondary).child(tag)))
        };
        for r in own {
            col = col.child(row(format!("rule-{}", r.id), r.title.clone(), if r.holdout { "Hidden from agents" } else { "" }, r.path.clone(), cx));
        }
        for k in &book.knowledge {
            col = col.child(row(format!("knowledge-{}", k.id), k.title.clone(), "", k.path.clone(), cx));
        }
        for problem in &book.problems {
            col = col.child(div().pl(px(INDENT)).pr(px(EDGE)).set(Type::Subheadline).text_color(p.failed).child(problem.clone()));
        }
        Some(whole.child(col))
    }

    pub(crate) fn proof_answer(&mut self, result: Result<tessel_proto::Response, String>) {
        if let Err(e) = result {
            self.error = Some(e);
        }
    }

    pub(crate) fn show_checks(&mut self, cx: &mut Context<Self>) {
        self.ws.tab = Tab::Checks;
        if !self.panel_visible() {
            self.toggle_inspector(cx);
        }
        self.refresh_workspace();
        cx.notify();
    }

    pub(crate) fn ship_anyway(&mut self, cx: &mut Context<Self>) {
        let (Some(session), Some(step)) = (self.model.open.as_ref().map(|o| o.id), self.last_ship.clone()) else { return };
        self.shipping = true;
        self.shipped = None;
        self.cmd(Cmd::Ask { tag: "ship", req: Request::Ship { session, step, force: true } });
        cx.notify();
    }

    pub(crate) fn remember_ship(&mut self, step: &ShipStep) {
        self.last_ship = Some(step.clone());
    }

    pub(crate) fn rule_title(&self, session: SessionId, rule: &str) -> String {
        let book = self.rulebook.as_ref().filter(|(id, _)| *id == session).map(|(_, b)| b);
        book.and_then(|b| b.rules.iter().find(|x| x.id == rule)).map_or_else(|| plain_rule(rule), |x| x.title.clone())
    }

    pub(crate) fn proof_chip(&self, tight: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.model.open_summary()?;
        let left = self.fix_count(s.id);
        if self.show_new || (s.proof.is_none() && left == 0) {
            return None;
        }
        let verdict = s.proof.as_ref().map(|p| p.verdict);
        let said = match &s.proof {
            Some(p) if left == 0 && matches!(p.verdict, Verdict::Concerns | Verdict::Failed) => "Checked".to_owned(),
            Some(p) if left == 0 || p.verdict == Verdict::Proving => verdict_word(p),
            _ => format!("{left} to fix"),
        };
        let p = self.palette.get();
        let counted = left > 0 && verdict != Some(Verdict::Proving);
        let ink = match verdict {
            _ if counted => p.label,
            Some(Verdict::Broken) => p.failed,
            _ => p.secondary,
        };
        let word = (!tight || counted).then(|| said.clone());
        Some(
            h_flex()
                .id("proof-chip")
                .test_support()
                .aria_label(SharedString::from(said.clone()))
                .h(theme::z(24.))
                .px(theme::z(8.))
                .flex_shrink_0()
                .gap(px(6.))
                .rounded(theme::z(theme::R_TILE))
                .border_1()
                .border_color(p.separator)
                .hover(|d| d.bg(p.hover))
                .on_click(cx.listener(|this, _, _, cx| this.show_checks(cx)))
                .map(|d| match verdict {
                    Some(Verdict::Proving) => d.child(super::live_dot(theme::working(&p), &p)),
                    _ if counted => d,
                    v => d.child(Icon::empty().path(if v == Some(Verdict::Proven) && left == 0 { "icons/badge-check.svg" } else { "icons/circle-alert.svg" }).size(theme::z(12.)).text_color(ink)),
                })
                .children(word.map(|t| div().set(Type::Subheadline).font_features(theme::tabular()).text_color(ink).child(t)))
                .tooltip({
                    let say = if tight { format!("{said}: open the checks") } else { "Open the checks".to_owned() };
                    move |window, cx| gpui_kit::component::tooltip::Tooltip::new(say.clone()).build(window, cx)
                })
                .into_any_element(),
        )
    }

    pub(crate) fn shot_answer(&mut self, result: Result<tessel_proto::Response, String>) {
        use base64::Engine as _;
        if let Ok(tessel_proto::Response::Shot { path, png }) = result {
            if png.is_empty() {
                self.shots_gone.insert(path);
                return;
            }
            let image = base64::engine::general_purpose::STANDARD.decode(png).ok().map(|b| std::sync::Arc::new(Image::from_bytes(ImageFormat::Png, b)));
            self.shots.insert(path, image);
        }
    }

    pub(crate) fn ask_shots(&mut self) {
        for path in self.shots_wanted.take() {
            if !self.shots.contains_key(&path) {
                self.shots.insert(path.clone(), None);
                self.cmd(Cmd::Ask { tag: "shot", req: Request::Shot { path } });
            }
        }
    }

    pub(crate) fn retry_shots(&mut self) {
        self.shots.retain(|path, image| image.is_some() || self.shots_gone.contains(path));
    }

    pub(crate) fn forget_shots(&mut self) {
        self.shots.clear();
        self.shots_gone.clear();
        self.shots_wanted.take();
    }

    fn open_shot(&self, path: &str, cx: &mut App) {
        let Some(image) = self.shots.get(path).cloned().flatten() else { return };
        if !super::outside() {
            return;
        }
        let path = std::path::PathBuf::from(path);
        cx.spawn(async move |cx| {
            let made = cx.background_executor().spawn(async move { keep_shot(&path, &image.bytes) }).await;
            if let Ok(file) = made {
                cx.update(|cx| cx.open_with_system(&file));
            }
        })
        .detach();
    }

    pub(crate) fn proof_section(&self, cx: &mut Context<Self>) -> Option<Div> {
        let s = self.model.open_summary()?;
        if !self.factory_on() && s.proof.is_none() {
            return None;
        }
        let p = self.palette.get();
        let session = s.id;
        let dim = |text: String| div().pl(px(INDENT)).pr(px(EDGE)).py(px(2.)).set(Type::Subheadline).text_color(p.secondary).child(text);
        let run = |label: &'static str, cx: &mut Context<Self>| {
            let press = cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.prove(session, false, cx);
            });
            theme::button(&p, "proof-run", label, None, theme::ButtonKind::Ghost).text_color(p.secondary).test_support().on_click(press).into_any_element()
        };
        let band = |mark: Div, said: String, act: Option<AnyElement>, open: Option<bool>| Section { id: "checks-local", lead: mark, title: "Local checks", n: None, said, act, open };
        let whole = v_flex().flex_shrink_0();
        let Some(proof) = &s.proof else {
            let act = run("Run", cx);
            return Some(whole.child(self.section_band(session, band(frame::mark(Mark::Queued, false, &p), "Not run".into(), Some(act), None), cx)));
        };
        if proof.verdict == Verdict::Proving {
            let stage = if proof.stage.is_empty() { "Checking…".to_owned() } else { format!("{}…", proof.stage) };
            return Some(whole.child(self.section_band(session, band(frame::mark(Mark::Working, true, &p), stage, None, None), cx)));
        }
        let secs = proof.finished_ms.unwrap_or(proof.started_ms).saturating_sub(proof.started_ms) / 1000;
        let took = if secs >= 60 { format!("{}m {}s", secs / 60, secs % 60) } else { format!("{secs}s") };
        let cost = if proof.cost_usd > 0.0 && proof.cost_usd < 0.005 { "under 1¢".to_owned() } else { format!("${:.2}", proof.cost_usd) };
        let files = if proof.files == 1 { "1 file".to_owned() } else { format!("{} files", proof.files) };
        let mark = match (proof.verdict, super::to_fix::proof_count(proof)) {
            (Verdict::Broken, _) => frame::mark(Mark::Failed, false, &p),
            (_, 0) => frame::mark(Mark::Done, false, &p),
            _ => frame::glyph(&p, "list-checks"),
        };
        let told = proof.problem.is_some() || proof.skipped || proof.tried.iter().any(|t| t.broken) || proof.reviewers.iter().any(|r| r.error.is_some());
        let open = self.section_open(session, "checks-local", told);
        let act = run("Run again", cx);
        let whole = whole.child(self.section_band(session, band(mark, verdict_word(proof), Some(act), Some(open)), cx));
        if !open {
            return Some(whole);
        }
        let mut col = section_body(&p).child(dim(format!("{files} · {took} · {cost}{}", if proof.overridden { " · shipped anyway" } else { "" })));
        if let Some(why) = &proof.problem {
            col = col.child(dim(why.clone()));
        }
        if proof.skipped {
            col = col.child(h_flex().pl(px(INDENT)).pr(px(EDGE)).py_1().child(theme::button(&p, "proof-anyway", "Review anyway", None, theme::ButtonKind::Secondary).test_support().on_click(cx.listener(move |this, _, _, cx| this.prove(session, true, cx)))));
        }
        let dropped = proof.findings.len() - proof.standing().count();
        if dropped > 0 {
            col = col.child(dim(match dropped {
                1 => "1 more didn't hold up on a second look".into(),
                n => format!("{n} more didn't hold up on a second look"),
            }));
        }
        for r in proof.reviewers.iter().filter(|r| r.error.is_some()) {
            col = col.child(dim(format!("The {} reviewer couldn't finish: {}", r.lens, r.error.as_deref().unwrap_or_default())));
        }
        let passed: Vec<_> = proof.verify.iter().enumerate().filter(|(_, v)| v.ok).collect();
        let tried: Vec<_> = proof.tried.iter().enumerate().filter(|(_, t)| t.ok || t.broken).collect();
        for (ix, _) in passed {
            col = col.child(check_row(("proof-verify", ix), frame::mark(if proof.verify[ix].not_needed().is_some() { Mark::Queued } else { Mark::Done }, false, &p)).child(command_el(("proof-command", ix), proof, ix, &p)));
        }
        for (ix, t) in tried {
            let key = format!("{} tried-{ix}", proof.started_ms);
            let open = self.to_fix.is_open(&key);
            let more = !t.ok && !t.said.is_empty();
            col = col
                .child(
                    check_row(("proof-tried", ix), frame::mark(if t.ok { Mark::Done } else { Mark::Queued }, false, &p))
                        .when(more, |d| {
                            d.cursor_pointer().hover(|d| d.bg(p.hover)).on_click(cx.listener(move |this, _, _, cx| {
                                this.to_fix.toggle(&key);
                                cx.notify();
                            }))
                        })
                        .child(div().flex_1().min_w_0().set(Type::Callout).text_color(p.label).truncate().child(t.title.clone()))
                        .when(t.holdout, |d| d.child(div().flex_shrink_0().set(Type::Subheadline).text_color(p.secondary).child("Hidden from agents")))
                        .when(more, |d| d.child(Icon::empty().path(if open { "icons/chevron-down.svg" } else { "icons/chevron-right.svg" }).size(px(12.)).flex_shrink_0().text_color(p.tertiary))),
                )
                .when(more && open, |d| d.child(div().pl(px(INDENT)).pr(px(EDGE)).pb(px(6.)).set(Type::Subheadline).text_color(p.secondary).child(t.said.clone())));
        }
        if !proof.shots.is_empty() {
            let mut row = h_flex().pl(px(INDENT)).pr(px(EDGE)).pt_2().pb(px(5.)).gap_2().flex_wrap();
            for (ix, path) in proof.shots.iter().enumerate() {
                let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let picture = self.shot_src(path);
                let open = path.clone();
                row = row.child(
                    v_flex()
                        .id(("proof-shot", ix))
                        .test_support()
                        .aria_label(SharedString::from(name.clone()))
                        .w(px(150.))
                        .gap(px(4.))
                        .when(picture.is_some(), |d| d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| this.open_shot(&open, cx))))
                        .child(
                            div()
                                .h(px(94.))
                                .w_full()
                                .rounded(px(theme::R_TILE))
                                .overflow_hidden()
                                .border_1()
                                .border_color(p.separator)
                                .bg(p.fill)
                                .when_some(picture, |d, src| d.child(img(src).size_full().object_fit(ObjectFit::Cover))),
                        )
                        .child(div().set(Type::Subheadline).text_color(p.secondary).truncate().child(name)),
                );
            }
            col = col.child(row);
        }
        Some(whole.child(col))
    }
}
