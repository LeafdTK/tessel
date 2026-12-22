use super::Shell;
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

fn act(p: &theme::Palette, id: &'static str, label: impl Into<SharedString>, kind: theme::ButtonKind) -> Stateful<Div> {
    theme::button(p, id, label, None, kind).h(theme::z(28.)).px(theme::z(12.)).text_size(theme::z(13.)).rounded(theme::z(theme::by_height(28.)))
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
            self.head_row("House rules", Some(super::board::small_button(&p, "rules-teach", "Add rule", cx.listener(|this, _, window, cx| this.teach(window, cx))).into_any_element())),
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
                .h(px(32.))
                .mx_1()
                .px_3()
                .gap_3()
                .rounded(px(theme::R_TILE))
                .hover(|d| d.bg(p.hover))
                .on_click(cx.listener(move |this, _, _, cx| this.open_file(path.clone(), cx)))
                .child(div().flex_1().min_w_0().set(Type::Callout).text_color(p.label).truncate().child(title))
                .child(div().flex_shrink_0().set(Type::Subheadline).text_color(p.tertiary).child(tag))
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

    pub(crate) fn proof_section(&self, cx: &mut Context<Self>) -> Option<Div> {
        let s = self.model.open_summary()?;
        if !self.factory_on() && s.proof.is_none() {
            return None;
        }
        let p = self.palette.get();
        let session = s.id;
        let proving = s.proof.as_ref().is_some_and(|x| x.verdict == Verdict::Proving);
        let dim = |text: String| div().px_3().set(Type::Subheadline).text_color(p.secondary).child(text);
        let again = (!proving).then(|| super::board::small_button(&p, "proof-run", if s.proof.is_some() { "Run again" } else { "Run" }, cx.listener(move |this, _, _, cx| this.prove(session, false, cx))).into_any_element());
        let mut col = v_flex().child(self.head_row("Proof", again));
        let Some(proof) = &s.proof else { return Some(col.child(dim("Not proved yet.".into()))) };
        if proving {
            return Some(col.child(
                h_flex().px_3().gap(px(8.)).items_center().set(Type::Callout).text_color(p.secondary).child(super::live_dot(theme::working(&p), &p)).child(if proof.stage.is_empty() { "Proving…".to_owned() } else { format!("{}…", proof.stage) }),
            ));
        }
        let ink = match proof.verdict {
            Verdict::Failed | Verdict::Broken => p.failed,
            _ => p.label,
        };
        let secs = proof.finished_ms.unwrap_or(proof.started_ms).saturating_sub(proof.started_ms) / 1000;
        let took = if secs >= 60 { format!("{}m {}s", secs / 60, secs % 60) } else { format!("{secs}s") };
        let cost = if proof.cost_usd > 0.0 && proof.cost_usd < 0.005 { "under 1¢".to_owned() } else { format!("${:.2}", proof.cost_usd) };
        let mut standing: Vec<_> = proof.standing().collect();
        standing.sort_by_key(|f| f.severity == Severity::Note);
        let problems = problem_count(proof);
        let failed = proof.verify.iter().any(|v| !v.ok);
        let send = (!standing.is_empty() || failed).then(|| {
            let kind = if (problems > 0 || failed) && !self.fixes_waiting(session) { theme::ButtonKind::Primary } else { theme::ButtonKind::Secondary };
            act(&p, "proof-send", if problems > 0 || failed { "Fix these" } else { "Send suggestions" }, kind).test_support().on_click(cx.listener(|this, _, _, cx| this.send_findings(cx)))
        });
        col = col
            .child(
                h_flex()
                    .pl_3()
                    .pr_2()
                    .pt(px(4.))
                    .pb(px(2.))
                    .min_h(px(28.))
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().min_w_0().truncate().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(ink).child(verdict_word(proof)))
                    .children(send),
            )
            .child(dim(format!("{} files · {took} · {cost}{}", proof.files, if proof.overridden { " · shipped anyway" } else { "" })));
        if let Some(why) = &proof.problem {
            col = col.child(dim(why.clone()));
        }
        if proof.skipped {
            col = col.child(h_flex().px_3().pt_1().child(theme::button(&p, "proof-anyway", "Review anyway", None, theme::ButtonKind::Secondary).test_support().on_click(cx.listener(move |this, _, _, cx| this.prove(session, true, cx)))));
        }
        for (ix, f) in standing.iter().enumerate() {
            let suggested = f.severity == Severity::Note;
            if suggested && ix == problems {
                let title = match standing.len() - problems {
                    1 => "1 suggestion".to_owned(),
                    n => format!("{n} suggestions"),
                };
                col = col.child(div().px_3().pt(px(10.)).pb(px(2.)).set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child(title));
            }
            let (glyph, color) = if suggested { ("○", p.secondary) } else { ("●", p.failed) };
            let at = match (&f.file, f.line) {
                (Some(file), Some(l)) => Some(format!("{file}:{l}")),
                (Some(file), None) => Some(file.clone()),
                _ => None,
            };
            let file = f.file.clone();
            let teach = (*f).clone();
            let group = SharedString::from(format!("proof-finding-group-{ix}"));
            let rule = f.rule.as_ref().map(|r| {
                let book = self.rulebook.as_ref().filter(|(id, _)| *id == session).map(|(_, b)| b);
                book.and_then(|b| b.rules.iter().find(|x| x.id == *r)).map_or_else(|| plain_rule(r), |x| x.title.clone())
            });
            col = col.child(
                v_flex()
                    .group(group.clone())
                    .id(ElementId::from(SharedString::from(format!("proof-finding-{ix}"))))
                    .test_support()
                    .aria_label(SharedString::from(f.title.clone()))
                    .mx_1()
                    .px_3()
                    .py_2()
                    .gap(px(4.))
                    .rounded(px(theme::R_TILE))
                    .when(file.is_some(), |d| d.hover(|d| d.bg(p.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(f) = &file {
                            this.open_file(f.clone(), cx);
                        }
                    }))
                    .child(
                        h_flex()
                            .gap_2()
                            .items_start()
                            .child(div().w(px(12.)).flex_shrink_0().set(Type::Callout).text_color(color).child(glyph))
                            .child(div().flex_1().min_w_0().set(Type::Callout).text_color(p.label).child(f.title.clone())),
                    )
                    .child(
                        h_flex()
                            .pl(px(20.))
                            .gap_2()
                            .child(div().flex_1().min_w_0().set(Type::Code).text_color(p.secondary).truncate().children(at))
                            .when(rule.is_none(), |d| {
                                d.child(
                                    div().flex_shrink_0().my(px(-6.)).mr(px(-12.)).invisible().group_hover(group, |d| d.visible()).child(
                                        theme::button(&p, SharedString::from(format!("proof-rule-{ix}")), "Make a rule", None, theme::ButtonKind::Ghost).text_color(p.secondary).test_support().on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.rule_from(&teach, cx);
                                        })),
                                    ),
                                )
                            }),
                    )
                    .when(!f.why.is_empty(), |d| d.child(div().pl(px(20.)).set(Type::Subheadline).text_color(p.secondary).child(f.why.clone())))
                    .children(rule.map(|r| div().pl(px(20.)).set(Type::Subheadline).text_color(p.secondary).truncate().child(format!("Rule: {r}")))),
            );
        }
        let dropped = proof.findings.len() - standing.len();
        if dropped > 0 {
            col = col.child(dim(match dropped {
                1 => "1 more didn't hold up on a second look.".into(),
                n => format!("{n} more didn't hold up on a second look."),
            }));
        }
        for r in proof.reviewers.iter().filter(|r| r.error.is_some()) {
            col = col.child(dim(format!("The {} reviewer couldn't finish: {}", r.lens, r.error.as_deref().unwrap_or_default())));
        }
        if !standing.is_empty() && !proof.verify.is_empty() {
            col = col.child(div().h(px(8.)));
        }
        for (ix, v) in proof.verify.iter().enumerate() {
            col = col.child(
                h_flex()
                    .id(("proof-verify", ix))
                    .h(px(24.))
                    .mx_1()
                    .px_2()
                    .gap_2()
                    .child(div().w(px(12.)).flex_shrink_0().set(Type::Callout).text_color(if v.ok { p.secondary } else { p.failed }).child(if v.ok { "✓" } else { "✕" }))
                    .child(div().flex_1().overflow_hidden().set(Type::Code).text_color(p.label).truncate().child(v.command.clone())),
            );
            if !v.ok && !v.output.is_empty() {
                let tail: Vec<&str> = v.output.lines().rev().take(14).collect::<Vec<_>>().into_iter().rev().collect();
                col = col.child(div().mx_3().mb_2().p_2().rounded(px(theme::R_TILE)).bg(p.fill).set(Type::Code).text_color(p.secondary).child(tail.join("\n")));
            }
        }
        for (ix, t) in proof.tried.iter().enumerate() {
            let (glyph, color) = if t.ok { ("✓", p.secondary) } else if t.broken { ("?", p.blocked) } else { ("✕", p.failed) };
            col = col.child(
                v_flex()
                    .id(("proof-tried", ix))
                    .mx_1()
                    .px_2()
                    .py(px(4.))
                    .gap(px(4.))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().w(px(12.)).flex_shrink_0().set(Type::Callout).text_color(color).child(glyph))
                            .child(div().flex_1().min_w_0().set(Type::Callout).text_color(p.label).truncate().child(t.title.clone()))
                            .when(t.holdout, |d| d.child(div().flex_shrink_0().px(px(6.)).rounded(px(8.)).bg(p.fill).set(Type::Subheadline).text_color(p.secondary).child("Hidden from the agent"))),
                    )
                    .when(!t.ok && !t.said.is_empty(), |d| d.child(div().pl(px(20.)).set(Type::Subheadline).text_color(p.secondary).child(t.said.chars().take(600).collect::<String>()))),
            );
        }
        if !proof.shots.is_empty() {
            let mut row = h_flex().px_3().py_2().gap_2().flex_wrap();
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
