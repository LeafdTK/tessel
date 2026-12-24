use super::proof::{Section, section_body};
use super::starts::joined;
use super::*;
use crate::theme::ButtonKind;
use gpui_kit::component::Icon;
use tessel_proto::{PrStanding, Request};
use tessel_proto::proof::{Proof, Severity, Verdict};

#[derive(Default)]
pub(crate) struct ToFix {
    of: Option<SessionId>,
    pub(crate) found: Option<tessel_proto::PrFeedback>,
    asked: std::collections::VecDeque<SessionId>,
    picks: HashMap<String, bool>,
    open: HashSet<String>,
    sending: Option<(SessionId, Vec<String>)>,
}

impl ToFix {
    pub(crate) fn is_open(&self, key: &str) -> bool {
        self.open.contains(key)
    }

    pub(crate) fn toggle(&mut self, key: &str) {
        if !self.open.remove(key) {
            self.open.insert(key.to_owned());
        }
    }

    fn picked(&self, f: &Fix) -> bool {
        self.picks.get(&f.key).copied().unwrap_or(f.rank != SUGGESTION)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Source {
    Pr,
    Check,
    Verify(usize),
    Tried(usize),
    Finding(usize),
}

struct Fix {
    id: String,
    key: String,
    rank: u8,
    source: Source,
    title: String,
    detail: String,
    body: String,
    log: bool,
    url: Option<String>,
}

const CONFLICT: &str = "conflict";
const CHECK: u8 = 1;
const SUGGESTION: u8 = 9;
const SILENT: &str = "It failed without saying why.";
const CHECKS_ASK: &str = "These checks are failing on the pull request. Read their logs, find out why, and fix them:";
const PROVE_ASK: &str = "Proving your change found the problems below. Fix the ones that are real, say which you think aren't and why, then prove it again with tessel_prove.";

fn place(path: Option<&str>, line: Option<u32>) -> String {
    match (path, line) {
        (Some(p), Some(l)) => format!("{p}:{l}"),
        (Some(p), None) => p.to_owned(),
        _ => String::new(),
    }
}

fn from_pr(f: &tessel_proto::PrFeedback) -> Vec<Fix> {
    let fix = |id: &str, rank, title: String, detail: String, body: String, log, url| Fix { id: id.to_owned(), key: id.to_owned(), rank, source: Source::Pr, title, detail, body, log, url };
    let mut all = Vec::new();
    if f.conflicts {
        all.push(fix(CONFLICT, 0, format!("Conflicts with {}", f.base), String::new(), String::new(), false, None));
    }
    all.extend(f.checks.iter().map(|c| fix(&c.id, CHECK, c.name.clone(), "Failed on GitHub".into(), c.log.trim().to_owned(), true, c.url.clone())));
    all.extend(f.comments.iter().map(|c| {
        let said = c.text.trim();
        let body = if said.lines().count() > 1 || said.chars().count() > 60 { said.to_owned() } else { String::new() };
        let title = said.lines().find(|l| !l.trim().is_empty()).unwrap_or("No text").trim().to_owned();
        fix(&c.id, if c.review.is_some() { 4 } else { 6 }, title, joined(&[c.author.clone(), c.review.as_deref().map(sentence).unwrap_or_default(), place(c.path.as_deref(), c.line)]), body, false, c.url.clone())
    }));
    all
}

fn from_proof(p: &Proof) -> Vec<Fix> {
    if p.verdict == Verdict::Proving {
        return Vec::new();
    }
    let fix = |id: String, rank, source, title: &str, detail: String, body: &str, log| Fix { key: format!("{} {id}", p.started_ms), id, rank, source, title: title.to_owned(), detail, body: if body.trim().is_empty() { SILENT.to_owned() } else { body.trim().to_owned() }, log, url: None };
    let verify = p.verify.iter().enumerate().filter(|(_, v)| !v.ok).map(|(i, v)| fix(format!("verify-{i}"), 2, Source::Verify(i), &super::proof::command_name(p, i).unwrap_or_else(|| v.command.clone()), "Failed check".into(), &v.output, true));
    let tried = p.tried.iter().enumerate().filter(|(_, t)| !t.ok && !t.broken).map(|(i, t)| fix(format!("tried-{i}"), 2, Source::Tried(i), &t.title, "Failed check".into(), &t.said, false));
    let found = p.findings.iter().enumerate().filter(|(_, f)| f.confirmed != Some(false)).map(|(i, f)| {
        let rank = match f.severity {
            Severity::Block => 3,
            Severity::Warn => 5,
            Severity::Note => SUGGESTION,
        };
        let at = place(f.file.as_deref(), f.line);
        fix(format!("finding-{i}"), rank, Source::Finding(i), &f.title, if at.is_empty() { f.why.clone() } else { at }, &f.why, false)
    });
    verify.chain(tried).chain(found).collect()
}

pub(crate) fn proof_count(p: &Proof) -> usize {
    if p.verdict == Verdict::Proving {
        return 0;
    }
    let checks = p.verify.iter().filter(|v| !v.ok).count() + p.tried.iter().filter(|t| !t.ok && !t.broken).count();
    checks + p.findings.iter().filter(|f| f.confirmed != Some(false) && f.severity != Severity::Note).count()
}

fn only(p: &Proof, picked: &[Source]) -> Proof {
    let mut p = p.clone();
    let keep = |s: Source| picked.contains(&s);
    let mut i = 0..;
    p.verify.retain(|v| i.next().is_some_and(|i| !v.ok && keep(Source::Verify(i))));
    let mut i = 0..;
    p.tried.retain(|t| i.next().is_some_and(|i| !t.ok && keep(Source::Tried(i))));
    let mut i = 0..;
    p.findings.retain(|_| i.next().is_some_and(|i| keep(Source::Finding(i))));
    p
}

impl Shell {
    pub(crate) fn ask_to_fix(&mut self, session: SessionId) {
        if !crate::bridge::STARTS_FROM.load(std::sync::atomic::Ordering::Relaxed) || self.to_fix.asked.contains(&session) {
            return;
        }
        if self.to_fix.of != Some(session) {
            self.to_fix.found = None;
            self.to_fix.picks.clear();
            self.to_fix.open.clear();
            self.to_fix.of = Some(session);
        }
        self.to_fix.asked.push_back(session);
        self.cmd(Cmd::Ask { tag: "pr.feedback", req: Request::PrFeedback { session } });
    }

    pub(crate) fn fixes_found(&mut self, result: Result<tessel_proto::Response, String>) {
        let asked = self.to_fix.asked.pop_front();
        if asked.is_none() || asked != self.to_fix.of {
            return;
        }
        if let Ok(tessel_proto::Response::PrFeedback { feedback }) = result {
            self.to_fix.found = Some(feedback);
        }
    }

    pub(crate) fn fixes_sent(&mut self, result: Result<tessel_proto::Response, String>) {
        let Some((session, sent)) = self.to_fix.sending.take() else { return };
        match result {
            Ok(_) => self.to_fix.picks.extend(sent.into_iter().map(|k| (k, false))),
            Err(e) => {
                self.error = Some(e);
                self.ask_to_fix(session);
            }
        }
    }

    fn failed_checks(&self, session: SessionId, mut told: Vec<Fix>) -> Vec<Fix> {
        let failing: Vec<(String, Option<String>)> = match self.ws.pr.as_ref().filter(|_| self.ws_session == Some(session)) {
            Some(status) => status.pr.iter().flat_map(|p| &p.checks).filter(|c| c.state == tessel_proto::CheckState::Failing).map(|c| (c.name.clone(), c.url.clone())).collect(),
            None => {
                let watch = self.model.summary(session).and_then(|s| s.pr.as_ref()).filter(|w| w.standing == PrStanding::Failed);
                let more = watch.into_iter().flat_map(|w| &w.failed).filter(|n| !told.iter().any(|f| f.title == **n));
                told.iter().map(|f| (f.title.clone(), f.url.clone())).chain(more.map(|n| (n.clone(), None))).collect()
            }
        };
        let mut all: Vec<Fix> = Vec::new();
        for (name, url) in failing {
            let same = told.iter().position(|f| f.title == name && f.url == url).or_else(|| told.iter().position(|f| f.title == name));
            all.push(match same {
                Some(at) => told.remove(at),
                None => {
                    let n = all.iter().filter(|f| f.title == name).count();
                    let id = if n == 0 { name.clone() } else { format!("{name} {}", n + 1) };
                    Fix { id: format!("check-{id}"), key: format!("check {id}"), rank: CHECK, source: Source::Check, title: name, detail: "Failed on GitHub".into(), body: String::new(), log: true, url }
                }
            });
        }
        all
    }

    fn fixes(&self, session: SessionId) -> Vec<Fix> {
        let s = self.model.summary(session);
        let watch = s.and_then(|s| s.pr.as_ref());
        if watch.is_some_and(|w| w.standing == PrStanding::Merged) {
            return Vec::new();
        }
        let on_pr = self.ws.pr.as_ref().is_none_or(|s| s.pr.is_some()) && self.to_fix.of == Some(session);
        let mut all = self.to_fix.found.as_ref().filter(|_| on_pr).map(from_pr).unwrap_or_default();
        if watch.is_some_and(|w| w.standing == PrStanding::Conflicts) && !all.iter().any(|f| f.id == CONFLICT) {
            let base = self.pr_of(session).map_or("its base branch", |p| p.base.as_str());
            all.extend(from_pr(&tessel_proto::PrFeedback { base: base.to_owned(), conflicts: true, ..Default::default() }));
        }
        let (told, rest): (Vec<Fix>, Vec<Fix>) = all.into_iter().partition(|f| f.rank == CHECK);
        let mut all = rest;
        all.extend(self.failed_checks(session, told));
        all.extend(s.and_then(|s| s.proof.as_ref()).map(from_proof).unwrap_or_default());
        all.sort_by_key(|f| f.rank);
        all
    }

    pub(crate) fn fix_count(&self, session: SessionId) -> usize {
        if self.to_fix.of == Some(session) || self.ws_session == Some(session) {
            return self.fixes(session).iter().filter(|f| f.rank != SUGGESTION).count();
        }
        self.model.summary(session).map_or(0, |s| {
            let on_pr = s.pr.as_ref().map_or(0, |w| match w.standing {
                PrStanding::Failed => w.failed.len(),
                PrStanding::Conflicts => 1,
                _ => 0,
            });
            let merged = s.pr.as_ref().is_some_and(|w| w.standing == PrStanding::Merged);
            if merged { 0 } else { on_pr + s.proof.as_ref().map_or(0, proof_count) }
        })
    }

    pub(crate) fn fixing(&self, s: &SessionSummary) -> bool {
        crate::model::failing(s) || self.fix_count(s.id) > 0
    }

    pub(crate) fn chat_state(&self, s: &SessionSummary, p: &Palette) -> Mark {
        let own = state_mark(s, p);
        if let Some(kind) = self.tasks.iter().find(|t| t.session == Some(s.id)).map(|t| self.mark_of(t)) {
            use frame::Mark::{Checking, Working};
            let asks = s.asking.is_some() || matches!(s.run_state, RunState::NeedsPermission | RunState::NeedsInput);
            let moving = matches!(own, Mark::Working(_)) && !matches!(kind, Working | Checking);
            let broke = matches!(s.run_state, RunState::Errored | RunState::Stalled);
            let held = s.waiting.is_some() && matches!(kind, Working | Checking);
            return if asks || moving || held || broke { own } else { Mark::Task(kind) };
        }
        match own {
            Mark::Check(_) | Mark::Ring(_) if self.fixing(s) => Mark::Fix(p.secondary),
            Mark::Ring(_) if s.pr.as_ref().is_some_and(super::following::on_its_way) => Mark::Task(frame::Mark::Checking),
            m => m,
        }
    }

    pub(crate) fn task_asks(&self, s: &SessionSummary) -> Option<&tessel_proto::task::Task> {
        let waits = self.chat_state(s, &self.palette.get()) == Mark::Task(frame::Mark::Needs);
        self.tasks.iter().find(|t| waits && t.session == Some(s.id))
    }

    pub(crate) fn task_ask_button(&self, id: String, t: &tessel_proto::task::Task, cx: &mut Context<Self>) -> gpui::AnyElement {
        let task = t.id.clone();
        theme::button(&self.palette.get(), gpui::SharedString::from(id), if self.asks_you(t) { "Answer" } else { "Review" }, None, theme::ButtonKind::Secondary)
            .test_support()
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.run_key("app.view", serde_json::json!({"view": "factory"}), window, cx);
                this.open_task(task.clone(), cx);
            }))
            .into_any_element()
    }

    pub(crate) fn task_ask_el(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let s = self.model.open_summary()?;
        let t = self.task_asks(s)?;
        let p = self.palette.get();
        Some(
            h_flex()
                .id("task-asks")
                .test_support()
                .w_full()
                .pl(theme::z(10.5))
                .pr(theme::z(4.))
                .py(theme::z(4.))
                .gap(theme::z(8.))
                .items_center()
                .child(frame::mark(frame::Mark::Needs, false, &p))
                .child(div().flex_1().min_w_0().line_clamp(3).text_ellipsis().set(Type::Body).text_color(p.label).child(self.run_line(t)))
                .child(self.task_ask_button("task-asks-go".into(), t, cx))
                .into_any_element(),
        )
    }

    pub(crate) fn with_fixes(&self, s: &SessionSummary, what: String) -> String {
        match self.chat_state(s, &self.palette.get()) {
            Mark::Fix(_) => {}
            Mark::Task(frame::Mark::Needs) if self.tasks.iter().any(|t| t.session == Some(s.id) && t.ask.as_ref().is_some_and(|a| a.trim_end().ends_with('?'))) => return "Asked you a question".to_owned(),
            Mark::Task(kind) if kind != frame::Mark::Working => return kind.name().to_owned(),
            _ => return what,
        }
        match self.fix_count(s.id) {
            0 => "Checks failed".to_owned(),
            n => format!("{n} to fix"),
        }
    }

    pub(super) fn pr_of(&self, session: SessionId) -> Option<&tessel_proto::PrSummary> {
        self.ws.pr.as_ref().filter(|_| self.ws_session == Some(session)).and_then(|s| s.pr.as_ref())
    }

    fn send_to_fix(&mut self, session: SessionId, cx: &mut Context<Self>) {
        if self.to_fix.sending.is_some() {
            return;
        }
        let picked: Vec<Fix> = self.fixes(session).into_iter().filter(|f| self.to_fix.picked(f)).collect();
        if picked.is_empty() {
            return;
        }
        let Some(s) = self.model.summary(session) else { return };
        let queue = s.run_state.is_busy();
        let proved: Vec<Source> = picked.iter().map(|f| f.source).filter(|s| !matches!(s, Source::Pr | Source::Check)).collect();
        let proof = s.proof.as_ref().filter(|_| !proved.is_empty()).map(|p| format!("{PROVE_ASK}\n\n{}", only(p, &proved).report())).unwrap_or_default();
        let checks: String = picked.iter().filter(|f| f.source == Source::Check).map(|f| format!("\n- {}{}", f.title, f.url.as_ref().map(|u| format!(" ({u})")).unwrap_or_default())).collect();
        let checks = if checks.is_empty() { checks } else { format!("{CHECKS_ASK}\n{checks}") };
        let text = [checks, proof].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n");
        let ids: Vec<String> = picked.iter().filter(|f| f.source == Source::Pr).map(|f| f.id.clone()).collect();
        let keys: Vec<String> = picked.into_iter().map(|f| f.key).collect();
        if ids.is_empty() {
            self.to_fix.picks.extend(keys.into_iter().map(|k| (k, false)));
            self.cmd(Cmd::Send { session, text, attachments: Vec::new(), queue });
        } else {
            self.to_fix.sending = Some((session, keys));
            self.cmd(Cmd::Ask { tag: "pr.send", req: Request::PrFeedbackSend { cmd_id: uuid::Uuid::new_v4(), session, ids, text, queue } });
        }
        cx.notify();
    }

    pub(crate) fn to_fix_section(&self, session: SessionId, cx: &mut Context<Self>) -> Option<Div> {
        let all = self.fixes(session);
        if all.is_empty() {
            return None;
        }
        let p = self.palette.get();
        let elsewhere = self.pr_url(session);
        let picked = all.iter().filter(|f| self.to_fix.picked(f)).count();
        let (sure, maybe): (Vec<Fix>, Vec<Fix>) = all.into_iter().partition(|f| f.rank != SUGGESTION);
        let sending = self.to_fix.sending.is_some();
        let label = match picked {
            _ if sending => "Sending…".to_owned(),
            n if n > 1 && n == sure.len() && !maybe.iter().any(|f| self.to_fix.picked(f)) => "Fix all".to_owned(),
            n if n > 1 => format!("Fix {n}"),
            _ => "Fix".to_owned(),
        };
        let off = picked == 0 || sending;
        let mut send = Some(
            theme::button(&p, "fix-send", label, None, theme::when(!off, ButtonKind::Primary))
                .test_support()
                .when(!off, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.send_to_fix(session, cx);
                    }))
                })
                .into_any_element(),
        );
        let mut col = v_flex().flex_shrink_0();
        if !sure.is_empty() {
            let head = Section { id: "checks-to-fix", lead: frame::mark(frame::Mark::Fix, false, &p), title: "To fix", n: Some(sure.len()), said: String::new(), act: send.take(), open: None };
            let rows: Vec<Div> = sure.into_iter().map(|f| self.fix_row(session, f, elsewhere.as_deref(), cx)).collect();
            col = col.child(self.section_band(session, head, cx)).child(section_body(&p).children(rows));
        }
        if !maybe.is_empty() {
            let open = self.section_open(session, "checks-suggestions", send.is_some());
            let head = Section { id: "checks-suggestions", lead: frame::glyph(&p, "lightbulb"), title: "Suggestions", n: Some(maybe.len()), said: String::new(), act: send.take(), open: Some(open) };
            col = col.child(self.section_band(session, head, cx));
            if open {
                let rows: Vec<Div> = maybe.into_iter().map(|f| self.fix_row(session, f, elsewhere.as_deref(), cx)).collect();
                col = col.child(section_body(&p).children(rows));
            }
        }
        Some(col)
    }

    fn pr_url(&self, session: SessionId) -> Option<String> {
        self.pr_of(session).map(|p| p.url.clone()).or_else(|| self.model.summary(session)?.pr.as_ref().map(|w| w.url.clone())).filter(|u| !u.is_empty())
    }

    fn fix_row(&self, session: SessionId, mut f: Fix, pr: Option<&str>, cx: &mut Context<Self>) -> Div {
        let p = self.palette.get();
        let (key, tick, on, open) = (f.key.clone(), f.key.clone(), self.to_fix.picked(&f), self.to_fix.is_open(&f.key));
        let finding = match f.source {
            Source::Finding(i) => self.model.summary(session).and_then(|s| s.proof.as_ref()).and_then(|p| p.findings.get(i)).cloned(),
            _ => None,
        };
        if f.url.is_none() && matches!(f.source, Source::Pr | Source::Check) {
            f.url = pr.map(|u| if f.rank == CHECK { format!("{u}/checks") } else { u.to_owned() });
        }
        let away = f.url.clone().filter(|_| f.body.is_empty());
        let more = !f.body.is_empty() || finding.is_some();
        let command = match f.source {
            Source::Verify(i) => self.model.summary(session).and_then(|s| s.proof.as_ref()).and_then(|p| p.verify.get(i)).map(|v| v.command.clone()),
            _ => None,
        };
        let raw = command.as_ref() == Some(&f.title);
        let row = h_flex()
            .items_start()
            .px(px(super::proof::EDGE))
            .py(px(5.))
            .gap_2()
            .child(super::tick(SharedString::from(format!("fix-tick-{}", f.id)), f.title.clone(), on, &p).test_support().on_click(cx.listener(move |this, _, _, cx| {
                this.to_fix.picks.insert(tick.clone(), !on);
                cx.notify();
            })))
            .child(
                h_flex()
                    .id(SharedString::from(format!("fix-{}", f.id)))
                    .test_support()
                    .aria_label(SharedString::from(f.title.clone()))
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .when_some(away.clone(), |d, url| d.cursor_pointer().on_click(move |_, _, cx| super::open_url(cx, &url)))
                    .when(more, |d| {
                        d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                            this.to_fix.toggle(&key);
                            cx.notify();
                        }))
                    })
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .id(SharedString::from(format!("fix-name-{}", f.id)))
                                    .set(if raw { Type::Code } else { Type::Callout })
                                    .text_color(p.label)
                                    .map(|d| if open { d } else { d.line_clamp(2).text_ellipsis() })
                                    .child(f.title.clone())
                                    .when_some(command.filter(|_| !raw), |d, c| d.tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(c.clone()).build(window, cx))),
                            )
                            .when(!f.detail.is_empty(), |d| d.child(div().line_clamp(2).text_ellipsis().set(Type::Subheadline).text_color(p.secondary).child(f.detail.clone()))),
                    )
                    .when(away.is_some(), |d| d.child(Icon::empty().path("icons/arrow-up-right.svg").size(px(12.)).flex_shrink_0().text_color(p.tertiary)))
                    .when(more, |d| d.child(Icon::empty().path(if open { "icons/chevron-down.svg" } else { "icons/chevron-right.svg" }).size(px(12.)).flex_shrink_0().text_color(p.tertiary))),
            );
        let mut all = v_flex().child(row);
        if open {
            let mut body = v_flex().pl(px(super::proof::INDENT)).pr(px(super::proof::EDGE)).pb(px(10.)).gap(px(8.));
            if !f.body.is_empty() && f.body != f.detail {
                body = body.child(
                    div()
                        .id(SharedString::from(format!("fix-body-{}", f.id)))
                        .test_support()
                        .max_h(px(240.))
                        .overflow_y_scroll()
                        .px_2()
                        .py(px(6.))
                        .rounded(px(theme::R_TILE))
                        .bg(p.fill)
                        .text_color(p.label)
                        .set(if f.log { Type::Subheadline } else { Type::Callout })
                        .when(f.log, |d| d.font_family(theme::mono()))
                        .child(f.body.clone()),
                );
            }
            let act = |id: String, label: &'static str| theme::button(&p, SharedString::from(id), label, None, ButtonKind::Secondary).test_support();
            let mut acts = h_flex().gap(px(6.)).flex_wrap();
            if let Some(url) = f.url.clone() {
                acts = acts.child(act(format!("fix-open-{}", f.id), "Open on GitHub").on_click(move |_, _, cx| super::open_url(cx, &url)));
            }
            if let Some(finding) = finding {
                body = body.children(finding.rule.as_ref().map(|r| div().set(Type::Callout).text_color(p.secondary).child(format!("Rule: {}", self.rule_title(session, r)))));
                if let Some(file) = finding.file.clone() {
                    acts = acts.child(act(format!("fix-file-{}", f.id), "Open file").on_click(cx.listener(move |this, _, _, cx| this.open_file(file.clone(), cx))));
                }
                if finding.rule.is_none() {
                    acts = acts.child(act(format!("fix-rule-{}", f.id), "Make a rule").on_click(cx.listener(move |this, _, _, cx| this.rule_from(&finding, cx))));
                }
            }
            all = all.child(body.child(acts));
        }
        all
    }
}

#[cfg(test)]
mod tests {
    use super::{Source, from_pr, from_proof, only};
    use core::prelude::v1::test;
    use tessel_proto::proof::{Finding, Proof, Severity, Verdict, Verified};

    #[test]
    fn what_to_fix_puts_the_conflict_first_and_names_where_a_comment_is() {
        let f = tessel_proto::PrFeedback {
            base: "main".into(),
            conflicts: true,
            checks: vec![tessel_proto::FailedCheck { id: "c1".into(), name: "unit".into(), log: "boom\n".into(), ..Default::default() }],
            comments: vec![tessel_proto::PrComment { id: "r1".into(), author: "ada".into(), text: "Round down".into(), review: Some("changes requested".into()), path: Some("src/a.rs".into()), line: Some(9), ..Default::default() }],
            ..Default::default()
        };
        let all = from_pr(&f);
        assert_eq!(all.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(), ["conflict", "c1", "r1"]);
        assert_eq!((all[1].body.as_str(), all[2].detail.as_str(), all[2].body.as_str()), ("boom", "ada · Changes requested · src/a.rs:9", ""));
    }

    #[test]
    fn a_proof_asks_only_for_what_is_ticked() {
        let finding = |title: &str, severity, confirmed| Finding { lens: "bugs".into(), rule: None, file: None, line: None, severity, title: title.into(), why: String::new(), confirmed };
        let check = |command: &str, ok| Verified { command: command.into(), ok, output: format!("{command} said"), ms: 0, rule: None };
        let p = Proof {
            verdict: Verdict::Failed,
            verify: vec![check("cargo fmt", true), check("cargo test", false)],
            findings: vec![finding("Refuted", Severity::Block, Some(false)), finding("Leaks", Severity::Block, None), finding("Rename", Severity::Note, None)],
            ..Default::default()
        };
        assert_eq!(from_proof(&p).iter().map(|f| f.id.as_str()).collect::<Vec<_>>(), ["verify-1", "finding-1", "finding-2"]);
        let said = only(&p, &[Source::Verify(1), Source::Finding(1)]).report();
        assert!(said.contains("cargo test said") && said.contains("Leaks"), "{said}");
        assert!(!said.contains("Rename") && !said.contains("Refuted") && !said.contains("cargo fmt"), "{said}");
        assert_eq!(from_proof(&p)[0].title, "Tests");
        assert_eq!(from_proof(&Proof { verify: vec![check("cargo test -p a", false), check("cargo test -p b", false)], ..p.clone() })[1].title, "cargo test -p b");
        assert!(from_proof(&Proof { verdict: Verdict::Proving, ..p }).is_empty());
    }
}
