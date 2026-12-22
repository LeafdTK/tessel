use super::Shell;
use super::frame::{self, Mark};
use super::panel::Tab;
use crate::bridge::Cmd;
use crate::theme::{self, Type, Typeset as _};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tessel_proto::proof::{Proof, Severity, Verdict};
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

fn lead(mark: Div) -> Div {
    h_flex().w(px(16.)).flex_shrink_0().justify_center().child(mark)
}

pub(crate) fn check_row(id: impl Into<ElementId>, mark: Div) -> Stateful<Div> {
    h_flex().id(id).min_h(px(28.)).px(px(EDGE)).gap_2().items_center().child(lead(mark))
}

fn plain_rule(id: &str) -> String {
    super::sentence(&id.replace(['-', '_'], " "))
}

fn problem_count(p: &Proof) -> usize {
    p.standing().filter(|f| f.severity != Severity::Note).count()
}

pub(crate) fn verdict_word(p: &Proof) -> String {
    match p.verdict {
        Verdict::Proving => "Proving…".into(),
        Verdict::Proven => "Proven".into(),
        Verdict::Concerns | Verdict::Failed => match problem_count(p) {
            0 => "Checks failed".into(),
            1 => "1 problem".into(),
            n => format!("{n} problems"),
        },
        Verdict::Broken => "Couldn't prove".into(),
    }
}

impl Shell {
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
        self.cmd(Cmd::Create { cwd, worktree: false, from: None, prompt, attachments: Vec::new(), model: Some("sonnet".into()) });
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
        self.cmd(Cmd::Create { cwd, worktree: false, from: None, prompt, attachments: Vec::new(), model: Some("sonnet".into()) });
        cx.notify();
    }

    pub(crate) fn teach_from_review(&mut self, repo: String, said: String, cx: &mut Context<Self>) {
        let prompt = format!("{FROM_REVIEW}\n\nWhat I asked for in review: {said}\n\n{}", tessel_proto::proof::RULE_FORMAT);
        self.cmd(Cmd::Create { cwd: repo, worktree: false, from: None, prompt, attachments: Vec::new(), model: Some("sonnet".into()) });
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
        let mut col = v_flex().child(
            self.head_row("House rules", Some(theme::button(&p, "rules-teach", "Add rule", None, theme::ButtonKind::Ghost).mr(px(-EDGE)).text_color(p.secondary).test_support().on_click(cx.listener(|this, _, window, cx| this.teach(window, cx))).into_any_element())),
        );
        let Some(book) = book else { return Some(col) };
        let own: Vec<_> = book.rules.iter().filter(|r| !r.builtin).collect();
        if own.is_empty() && book.knowledge.is_empty() {
            col = col.child(
                h_flex()
                    .px_3()
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().set(Type::Subheadline).text_color(p.secondary).child("Only tessel's own checks so far."))
                    .child(theme::button(&p, "rules-set-up", "Set up", None, theme::ButtonKind::Secondary).test_support().on_click(cx.listener(|this, _, _, cx| this.set_up_rules(cx)))),
            );
        }
        let row = |id: String, title: String, tag: String, path: String, cx: &mut Context<Self>| {
            h_flex()
                .id(ElementId::from(SharedString::from(id)))
                .test_support()
                .h(px(28.))
                .px(px(EDGE))
                .gap_3()
                .items_center()
                .hover(|d| d.bg(p.hover))
                .on_click(cx.listener(move |this, _, _, cx| this.open_file(path.clone(), cx)))
                .child(div().flex_1().min_w_0().set(Type::Callout).text_color(p.label).truncate().child(title))
                .child(div().flex_shrink_0().set(Type::Subheadline).text_color(p.secondary).child(tag))
        };
        for r in own {
            let kind = match &r.check {
                tessel_proto::proof::Check::Run { .. } => "Command",
                tessel_proto::proof::Check::Match { .. } => "Search",
                _ => "Reviewer",
            };
            let tag = if r.holdout { format!("{kind} · held back") } else { kind.to_owned() };
            col = col.child(row(format!("rule-{}", r.id), r.title.clone(), tag, r.path.clone(), cx));
        }
        for k in &book.knowledge {
            col = col.child(row(format!("knowledge-{}", k.id), k.title.clone(), "Knowledge".into(), k.path.clone(), cx));
        }
        for problem in &book.problems {
            col = col.child(div().px_3().set(Type::Subheadline).text_color(p.failed).child(problem.clone()));
        }
        Some(col)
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

    pub(crate) fn send_findings(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.model.open_summary() else { return };
        let Some(proof) = &s.proof else { return };
        let text = format!(
            "Proving your change found the problems below. Fix the ones that are real, say which you think aren't and why, then prove it again with tessel_prove.\n\n{}",
            proof.report()
        );
        let session = s.id;
        self.cmd(Cmd::Send { session, text, attachments: Vec::new(), queue: false });
        cx.notify();
    }

    pub(crate) fn proof_chip(&self, tight: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.model.open_summary()?;
        let proof = s.proof.as_ref()?;
        if self.show_new {
            return None;
        }
        let p = self.palette.get();
        let ink = match proof.verdict {
            Verdict::Failed | Verdict::Broken => p.failed,
            _ => p.secondary,
        };
        Some(
            h_flex()
                .id("proof-chip")
                .test_support()
                .aria_label(SharedString::from(format!("Proof: {}", verdict_word(proof))))
                .h(theme::z(24.))
                .px(theme::z(8.))
                .flex_shrink_0()
                .gap(px(6.))
                .rounded(theme::z(theme::R_TILE))
                .border_1()
                .border_color(p.separator)
                .hover(|d| d.bg(p.hover))
                .on_click(cx.listener(|this, _, _, cx| this.show_checks(cx)))
                .when(proof.verdict == Verdict::Proving, |d| d.child(super::live_dot(theme::working(&p), &p)))
                .when(proof.verdict != Verdict::Proving, |d| d.child(Icon::empty().path(if proof.verdict == Verdict::Proven { "icons/badge-check.svg" } else { "icons/circle-alert.svg" }).size(theme::z(12.)).text_color(ink)))
                .children(if tight { Some(problem_count(proof)).filter(|n| *n > 0).map(|n| n.to_string()) } else { Some(verdict_word(proof)) }.map(|t| div().set(Type::Subheadline).font_features(theme::tabular()).text_color(ink).child(t)))
                .tooltip({
                    let say = if tight { format!("{}: open the checks", verdict_word(proof)) } else { "Open the checks".to_owned() };
                    move |window, cx| gpui_kit::component::tooltip::Tooltip::new(say.clone()).build(window, cx)
                })
                .into_any_element(),
        )
    }

    pub(crate) fn shot_answer(&mut self, result: Result<tessel_proto::Response, String>) {
        use base64::Engine as _;
        if let Ok(tessel_proto::Response::Shot { path, png }) = result {
            let image = base64::engine::general_purpose::STANDARD.decode(png).ok().map(|b| std::sync::Arc::new(Image::from_bytes(ImageFormat::Png, b)));
            self.shots.insert(path, image);
        }
    }

    pub(crate) fn want_shots(&mut self) {
        let mut paths: Vec<String> = self.model.open_summary().and_then(|s| s.proof.clone()).map(|p| p.shots).unwrap_or_default();
        for t in &self.tasks {
            paths.extend(t.shots.iter().cloned());
            paths.extend(t.options.iter().flat_map(|o| o.shots.iter().cloned()));
        }
        for path in paths {
            if !std::path::Path::new(&path).is_file() && !self.shots.contains_key(&path) {
                self.shots.insert(path.clone(), None);
                self.cmd(Cmd::Ask { tag: "shot", req: Request::Shot { path } });
            }
        }
    }

    fn finding_row(&self, ix: usize, f: &tessel_proto::proof::Finding, session: SessionId, cx: &mut Context<Self>) -> Div {
        let p = self.palette.get();
        let suggested = f.severity == Severity::Note;
        let at = match (&f.file, f.line) {
            (Some(file), Some(l)) => format!("{file}:{l}"),
            (Some(file), None) => file.clone(),
            _ => String::new(),
        };
        let key = format!("finding {} {at}", f.title);
        let open = self.to_fix.is_open(&key);
        let rule = f.rule.as_ref().map(|r| {
            let book = self.rulebook.as_ref().filter(|(id, _)| *id == session).map(|(_, b)| b);
            book.and_then(|b| b.rules.iter().find(|x| x.id == *r)).map_or_else(|| plain_rule(r), |x| x.title.clone())
        });
        let second = if at.is_empty() { f.why.clone() } else { at };
        let row = check_row(SharedString::from(format!("proof-finding-{ix}")), frame::mark(if suggested { Mark::Queued } else { Mark::Failed }, false, &p))
            .items_start()
            .py(px(6.))
            .cursor_pointer()
            .hover(|d| d.bg(p.hover))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.to_fix.toggle(&key);
                cx.notify();
            }))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(div().set(Type::Callout).text_color(p.label).map(|d| if open { d } else { d.truncate() }).child(f.title.clone()))
                    .when(!second.is_empty(), |d| d.child(div().truncate().set(Type::Subheadline).text_color(p.secondary).child(second))),
            )
            .child(h_flex().h(px(15.)).child(Icon::empty().path(if open { "icons/chevron-down.svg" } else { "icons/chevron-right.svg" }).size(px(12.)).flex_shrink_0().text_color(p.tertiary)))
            .test_support()
            .aria_label(SharedString::from(f.title.clone()));
        let mut all = v_flex().child(row);
        if open {
            let teach = f.clone();
            let mut acts = h_flex().gap(px(6.)).flex_wrap();
            if let Some(file) = f.file.clone() {
                acts = acts.child(theme::button(&p, SharedString::from(format!("proof-open-{ix}")), "Open file", None, theme::ButtonKind::Secondary).test_support().on_click(cx.listener(move |this, _, _, cx| this.open_file(file.clone(), cx))));
            }
            if rule.is_none() {
                acts = acts.child(theme::button(&p, SharedString::from(format!("proof-rule-{ix}")), "Make a rule", None, theme::ButtonKind::Secondary).test_support().on_click(cx.listener(move |this, _, _, cx| this.rule_from(&teach, cx))));
            }
            all = all.child(
                v_flex()
                    .pl(px(INDENT))
                    .pr(px(EDGE))
                    .pb(px(10.))
                    .gap(px(8.))
                    .set(Type::Callout)
                    .text_color(p.secondary)
                    .when(!f.why.is_empty() && f.file.is_some(), |d| d.child(div().child(f.why.clone())))
                    .children(rule.map(|r| div().child(format!("Rule: {r}"))))
                    .child(acts),
            );
        }
        all
    }

    pub(crate) fn proof_section(&self, cx: &mut Context<Self>) -> Option<Div> {
        let s = self.model.open_summary()?;
        if !self.factory_on() && s.proof.is_none() {
            return None;
        }
        let p = self.palette.get();
        let session = s.id;
        let dim = |text: String| div().px(px(EDGE)).set(Type::Subheadline).text_color(p.secondary).child(text);
        let head = |kind: Mark, title: String, ink: Hsla| {
            h_flex()
                .min_h(px(28.))
                .mt(px(14.))
                .px(px(EDGE))
                .gap_2()
                .items_center()
                .child(lead(frame::mark(kind, true, &p)))
                .child(div().flex_1().min_w_0().truncate().set(Type::Body).font_weight(FontWeight::SEMIBOLD).text_color(ink).child(title))
        };
        let run = |label: &'static str, cx: &mut Context<Self>| {
            theme::button(&p, "proof-run", label, None, theme::ButtonKind::Secondary).test_support().on_click(cx.listener(move |this, _, _, cx| this.prove(session, false, cx)))
        };
        let mut col = v_flex();
        let Some(proof) = &s.proof else { return Some(col.child(head(Mark::Queued, "Not checked yet".into(), p.label).child(run("Run", cx)))) };
        if proof.verdict == Verdict::Proving {
            let stage = if proof.stage.is_empty() { "Proving…".to_owned() } else { format!("{}…", proof.stage) };
            return Some(col.child(head(Mark::Working, stage, p.label)));
        }
        let secs = proof.finished_ms.unwrap_or(proof.started_ms).saturating_sub(proof.started_ms) / 1000;
        let took = if secs >= 60 { format!("{}m {}s", secs / 60, secs % 60) } else { format!("{secs}s") };
        let cost = if proof.cost_usd > 0.0 && proof.cost_usd < 0.005 { "under 1¢".to_owned() } else { format!("${:.2}", proof.cost_usd) };
        let mut standing: Vec<_> = proof.standing().collect();
        standing.sort_by_key(|f| f.severity == Severity::Note);
        let problems = problem_count(proof);
        let failed = proof.verify.iter().any(|v| !v.ok);
        let (kind, ink) = match proof.verdict {
            Verdict::Proven => (Mark::Done, p.label),
            Verdict::Failed | Verdict::Broken => (Mark::Failed, p.failed),
            _ => (Mark::Failed, p.label),
        };
        let mut top = head(kind, verdict_word(proof), ink);
        if standing.is_empty() && !failed {
            top = top.child(run("Run again", cx));
        } else {
            let main = (problems > 0 || failed) && !self.fixes_waiting(session);
            top = top
                .child(
                    theme::button(&p, "proof-run", "", Some("rotate-ccw"), theme::ButtonKind::Ghost)
                        .px(theme::z(7.))
                        .text_color(p.secondary)
                        .aria_label("Run again")
                        .tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new("Run again").build(w, cx))
                        .test_support()
                        .on_click(cx.listener(move |this, _, _, cx| this.prove(session, false, cx))),
                )
                .child(
                    theme::button(&p, "proof-send", if problems > 0 || failed { "Fix these" } else { "Send suggestions" }, None, if main { theme::ButtonKind::Primary } else { theme::ButtonKind::Secondary })
                        .test_support()
                        .on_click(cx.listener(|this, _, _, cx| this.send_findings(cx))),
                );
        }
        col = col.child(top).child(div().pl(px(INDENT)).pr(px(EDGE)).pb(px(4.)).set(Type::Subheadline).text_color(p.secondary).child(format!("{} files · {took} · {cost}{}", proof.files, if proof.overridden { " · shipped anyway" } else { "" })));
        if let Some(why) = &proof.problem {
            col = col.child(dim(why.clone()));
        }
        if proof.skipped {
            col = col.child(h_flex().px(px(EDGE)).pt_1().child(theme::button(&p, "proof-anyway", "Review anyway", None, theme::ButtonKind::Secondary).test_support().on_click(cx.listener(move |this, _, _, cx| this.prove(session, true, cx)))));
        }
        for (ix, f) in standing.iter().enumerate() {
            let suggested = f.severity == Severity::Note;
            if suggested && ix == problems {
                col = col.child(self.head_row("Suggestions", None));
            }
            col = col.child(self.finding_row(ix, f, session, cx));
        }
        let dropped = proof.findings.len() - standing.len();
        if dropped > 0 {
            col = col.child(dim(match dropped {
                1 => "1 more didn't hold up on a second look".into(),
                n => format!("{n} more didn't hold up on a second look"),
            }));
        }
        for r in proof.reviewers.iter().filter(|r| r.error.is_some()) {
            col = col.child(dim(format!("The {} reviewer couldn't finish: {}", r.lens, r.error.as_deref().unwrap_or_default())));
        }
        if !proof.verify.is_empty() || !proof.tried.is_empty() {
            col = col.child(self.head_row("Tests", None));
        }
        for (ix, v) in proof.verify.iter().enumerate() {
            col = col.child(
                check_row(("proof-verify", ix), frame::mark(if v.ok { Mark::Done } else { Mark::Failed }, false, &p))
                    .child(div().flex_1().min_w_0().set(Type::Code).text_color(p.label).truncate().child(v.command.clone())),
            );
            if !v.ok && !v.output.is_empty() {
                let tail: Vec<&str> = v.output.lines().rev().take(14).collect::<Vec<_>>().into_iter().rev().collect();
                col = col.child(div().ml(px(INDENT)).mr(px(EDGE)).mb_2().p_2().rounded(px(theme::R_TILE)).bg(p.fill).set(Type::Code).text_color(p.secondary).child(tail.join("\n")));
            }
        }
        for (ix, t) in proof.tried.iter().enumerate() {
            let kind = if t.ok { Mark::Done } else if t.broken { Mark::Queued } else { Mark::Failed };
            col = col
                .child(
                    check_row(("proof-tried", ix), frame::mark(kind, false, &p))
                        .child(div().flex_1().min_w_0().set(Type::Callout).text_color(p.label).truncate().child(t.title.clone()))
                        .when(t.holdout, |d| d.child(div().flex_shrink_0().set(Type::Subheadline).text_color(p.secondary).child("Hidden from the agent"))),
                )
                .when(!t.ok && !t.said.is_empty(), |d| d.child(div().pl(px(INDENT)).pr(px(EDGE)).pb(px(6.)).set(Type::Subheadline).text_color(p.secondary).child(t.said.chars().take(600).collect::<String>())));
        }
        if !proof.shots.is_empty() {
            let mut row = h_flex().px(px(EDGE)).py_2().gap_2().flex_wrap();
            for (ix, path) in proof.shots.iter().enumerate() {
                let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let local = std::path::Path::new(path).is_file();
                let picture: Option<ImageSource> = if local {
                    Some(std::path::PathBuf::from(path).into())
                } else {
                    self.shots.get(path).cloned().flatten().map(ImageSource::from)
                };
                let open = path.clone();
                row = row.child(
                    v_flex()
                        .id(("proof-shot", ix))
                        .test_support()
                        .aria_label(SharedString::from(name.clone()))
                        .w(px(150.))
                        .gap(px(4.))
                        .when(local, |d| d.cursor_pointer().on_click(move |_, _, cx| if super::outside() { cx.open_with_system(std::path::Path::new(&open)) }))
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
        Some(col)
    }
}
