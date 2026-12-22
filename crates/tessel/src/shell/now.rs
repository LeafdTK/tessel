use super::later::{asleep_session, asleep_task, until_label, Later};
use super::stage::{needs_split, short_id, stuck};
use super::*;
use gpui_kit::component::Icon;
use tessel_proto::task::{Task, TaskAct, TaskState};
use tessel_proto::{Origin, PermissionDecision, SessionSummary};

pub(crate) struct Hop {
    pub icon: &'static str,
    pub label: String,
}

pub(crate) fn origin_hop(o: &Origin) -> Hop {
    let icon = match o.kind.as_str() {
        "slack" => "hash",
        "github" => "github",
        "agent" => "sparkles",
        _ => "user",
    };
    Hop { icon, label: if icon == "hash" { o.label.trim_start_matches('#').to_owned() } else { o.label.clone() } }
}

const BUSY: [TaskState; 5] = [TaskState::Running, TaskState::Proving, TaskState::Landing, TaskState::Checking, TaskState::Planned];

impl Shell {
    pub(crate) fn here_hop(&self) -> Hop {
        Hop { icon: if self.on_host() { "server" } else { "laptop" }, label: self.host_label() }
    }

    pub(crate) fn task_hops(&self, t: &Task) -> Vec<Hop> {
        let mut hops = Vec::new();
        let filer = t.filed_by.and_then(|f| self.model.summary(f));
        let origin = t
            .session
            .and_then(|s| self.model.summary(s))
            .and_then(|s| s.origin.clone())
            .or_else(|| filer.and_then(|f| f.origin.clone()))
            .or_else(|| t.source.as_deref().or(t.issue.as_deref()).and_then(Origin::of_link));
        hops.push(origin.as_ref().map_or(Hop { icon: "user", label: "You".into() }, origin_hop));
        if filer.is_some() {
            hops.push(Hop { icon: "sparkles", label: "Answer".into() });
        }
        let rounds = t.notes.iter().filter(|n| n.by == "tessel" && n.text.starts_with("sent back")).count();
        hops.push(Hop { icon: "file-text", label: if rounds > 0 { format!("Task · {} rounds", rounds + 1) } else { "Task".into() } });
        hops.push(self.here_hop());
        match (&t.pr, &t.landed) {
            (Some(pr), _) => hops.push(Hop { icon: "git-pull-request", label: pr.rsplit('/').next().map(|n| format!("PR #{n}")).unwrap_or_else(|| "PR".into()) }),
            (None, Some(sha)) => hops.push(Hop { icon: "git-merge", label: format!("Landed {}", short_id(sha)) }),
            _ => {}
        }
        hops
    }

    pub(crate) fn session_hops(&self, s: &SessionSummary) -> Vec<Hop> {
        let mut hops = vec![s.origin.as_ref().map_or(Hop { icon: "user", label: "You".into() }, origin_hop)];
        hops.push(Hop { icon: "sparkles", label: if s.origin.as_ref().is_some_and(|o| o.kind == "slack") { "Answer".into() } else { "Chat".into() } });
        hops.push(self.here_hop());
        hops
    }

    pub(crate) fn trail(&self, hops: Vec<Hop>) -> Div {
        let p = self.palette.get();
        let n = hops.len();
        let mut row = h_flex().min_w_0().items_center().gap(theme::z(4.)).set(Type::Subheadline).text_color(p.secondary);
        for (i, h) in hops.into_iter().enumerate() {
            row = row.child(
                h_flex()
                    .min_w_0()
                    .flex_shrink(if i == 0 { 1.0 } else { 0.0 })
                    .items_center()
                    .gap(theme::z(5.))
                    .child(Icon::empty().path(format!("icons/{}.svg", h.icon)).size(theme::z(12.)).text_color(p.tertiary))
                    .child(div().min_w_0().truncate().child(h.label)),
            );
            if i + 1 < n {
                row = row.child(Icon::empty().path("icons/chevron-right.svg").size(theme::z(11.)).text_color(p.quaternary));
            }
        }
        row
    }

    fn now_tasks(&self, states: &[TaskState]) -> Vec<&Task> {
        let mut v: Vec<&Task> = self.tasks.iter().filter(|t| states.contains(&t.state) && self.in_board(&t.repo) && !t.cleared).collect();
        v.sort_by_key(|t| std::cmp::Reverse(t.updated_ms));
        v
    }

    fn task_session(&self, id: SessionId) -> bool {
        self.tasks.iter().any(|t| t.session == Some(id))
    }

    fn now_answer(&mut self, session: SessionId, allow: bool, cx: &mut Context<Self>) {
        let Some(request_id) = self.model.summary(session).and_then(|s| s.asking.clone()) else { return };
        let decision = if allow { PermissionDecision::Allow { updated_input: None } } else { PermissionDecision::Deny { message: String::new() } };
        self.cmd(Cmd::Answer { session, request_id, decision });
        cx.notify();
    }

    fn see_runs(&mut self, filter: super::stage::RunsFilter, cx: &mut Context<Self>) {
        self.runs_filter = filter;
        self.stage_pick_now(Some("all".into()));
        cx.notify();
    }

    pub(crate) fn open_task(&mut self, id: String, cx: &mut Context<Self>) {
        self.stage_pick_now(Some(id));
        cx.notify();
    }

    fn open_chat(&mut self, id: SessionId, window: &mut Window, cx: &mut Context<Self>) {
        self.run_key("app.view", serde_json::json!({"view": "chats"}), window, cx);
        self.run_key("session.open", serde_json::json!({"session": id.to_string()}), window, cx);
    }

    fn ask_el(&self, cx: &mut Context<Self>) -> AnyElement {
        use tessel_proto::item::ItemBody;
        let p = self.palette.get();
        let field = h_flex()
            .w_full()
            .h(theme::z(48.))
            .pl(theme::z(18.))
            .pr(theme::z(7.))
            .gap(theme::z(8.))
            .items_center()
            .rounded(theme::z(theme::by_height(48.)))
            .border_1()
            .border_color(p.separator)
            .bg(p.raised)
            .shadow_sm()
            .child(div().flex_1().min_w_0().text_size(theme::z(15.)).child(Input::new(&self.talk_input).id("talk-input").appearance(false)))
            .child(theme::button(&p, "talk-send", "Send", Some("arrow-up"), theme::ButtonKind::Primary).h(theme::z(34.)).rounded(theme::z(17.)).when(self.talk_input.read(cx).value().trim().is_empty(), |d| d.opacity(0.45).cursor_default()).on_click(cx.listener(|this, _, window, cx| this.talk_send(window, cx))).test_support());
        let items = self.foreman.and_then(|s| self.items_of(s)).map(|i| i.to_vec()).unwrap_or_default();
        let busy = self.foreman.and_then(|s| self.model.sessions.iter().find(|x| x.id == s)).is_some_and(|s| matches!(s.run_state, tessel_proto::RunState::Starting | tessel_proto::RunState::Working));
        let asked = items.iter().rposition(|it| matches!(it.body, ItemBody::User { .. }));
        let mut col = v_flex().w_full().gap(theme::z(12.)).child(field);
        if let Some(at) = asked {
            let question = match &items[at].body {
                ItemBody::User { text, .. } => super::stage::foreman_plain(text),
                _ => String::new(),
            };
            let reply = items[at + 1..].iter().rev().find_map(|it| match &it.body {
                ItemBody::Text { text, .. } if it.parent.is_none() && !text.trim().is_empty() => Some(text.trim().to_owned()),
                _ => None,
            });
            let mut ex = v_flex()
                .id("now-exchange")
                .test_support()
                .w_full()
                .px(theme::z(18.))
                .py(theme::z(14.))
                .gap(theme::z(8.))
                .rounded(theme::z(theme::R_CARD))
                .bg(p.fill)
                .child(div().set(Type::Subheadline).text_color(p.secondary).truncate().child(question));
            ex = match reply {
                Some(r) => ex.child(div().set(Type::Body).text_color(p.label).line_clamp(6).text_ellipsis().child(inline(&r, &p))),
                None if busy => ex.child(h_flex().gap(theme::z(8.)).items_center().child(super::status_dot(theme::working(&p), true, &p)).child(div().set(Type::Body).text_color(p.secondary).child("Working on it"))),
                None => ex,
            };
            ex = ex.child(
                div()
                    .id("now-conversation")
                    .test_support()
                    .cursor_pointer()
                    .set(Type::Subheadline)
                    .text_color(p.secondary)
                    .hover(|d| d.text_color(p.label))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.stage_pick_now(Some("talk".into()));
                        cx.notify();
                    }))
                    .child("Open chat"),
            );
            col = col.child(ex);
        }
        col.into_any_element()
    }

    pub(crate) fn now_el(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let now = super::now_ms();
        let head = |text: &'static str, n: usize| {
            h_flex()
                .gap(theme::z(8.))
                .items_baseline()
                .pt(theme::z(28.))
                .pb(theme::z(10.))
                .child(div().set(Type::Headline).text_color(p.label).child(text))
                .child(div().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(n.to_string()))
        };
        let card = |id: SharedString| v_flex().id(id).test_support().w_full().gap(theme::z(8.)).px(theme::z(16.)).py(theme::z(14.)).mb(theme::z(10.)).rounded(theme::z(theme::R_CARD)).border_1().border_color(p.separator).bg(p.raised);

        let mut needs: Vec<AnyElement> = Vec::new();
        let review: Vec<&Task> = self.now_tasks(&[TaskState::Review]).into_iter().filter(|t| !asleep_task(t, now)).collect();
        let stalled: Vec<&Task> = self.now_tasks(&[TaskState::Planned]).into_iter().filter(|t| self.plan_stalled(t) && !asleep_task(t, now)).collect();
        let asking_sessions: Vec<&SessionSummary> = self.model.sessions.iter().filter(|s| s.asking.is_some() && !self.task_session(s.id) && !asleep_session(s, now)).collect();
        let told: Vec<&SessionSummary> = self.model.sessions.iter().filter(|s| s.asking.is_none() && !self.task_session(s.id) && told_you(s) && !asleep_session(s, now)).collect();
        let compact = review.len() + stalled.len() + asking_sessions.len() + told.len() > CARDS_UNTIL;
        let mut asleep: Vec<(Later, String, String, u64)> = Vec::new();
        for t in self.now_tasks(&[TaskState::Review, TaskState::Planned]).into_iter().filter(|t| asleep_task(t, now) && (t.state == TaskState::Review || self.plan_stalled(t))) {
            asleep.push((Later::Task(t.id.clone()), t.id.clone(), t.title.clone(), t.snoozed.as_ref().map_or(0, |z| z.until_ms)));
        }
        for s in self.model.sessions.iter().filter(|s| (s.asking.is_some() || told_you(s)) && !self.task_session(s.id) && asleep_session(s, now)) {
            asleep.push((Later::Session(s.id), s.id.to_string(), s.goal.clone(), s.snoozed_until.unwrap_or(0)));
        }
        asleep.sort_by_key(|(.., until)| *until);
        let need_row = |key: String, title: String, lead: String, mono: bool, at: u64, tone: Hsla, first: bool| {
            h_flex()
                .id(SharedString::from(key))
                .test_support()
                .w_full()
                .gap(theme::z(12.))
                .py(theme::z(10.))
                .px(theme::z(4.))
                .items_center()
                .when(!first, |d| d.border_t_1().border_color(p.separator.opacity(0.6)))
                .cursor_pointer()
                .hover(|d| d.bg(p.hover))
                .child(div().size(px(7.)).flex_shrink_0().rounded_full().bg(tone))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(theme::z(2.))
                        .child(div().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).truncate().child(title))
                        .when(!lead.is_empty(), |d| d.child(div().set(if mono { Type::Code } else { Type::Subheadline }).text_color(p.secondary).line_clamp(2).text_ellipsis().child(lead.replace('`', "")))),
                )
                .child(div().flex_shrink_0().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.tertiary).child(super::stage::age_of(at, now)))
        };
        let more_row = |id: &'static str, text: String| {
            h_flex().id(id).test_support().w_full().h(theme::z(40.)).px(theme::z(4.)).items_center().border_t_1().border_color(p.separator.opacity(0.6)).cursor_pointer().hover(|d| d.bg(p.hover)).set(Type::Subheadline).font_weight(FontWeight::MEDIUM).text_color(p.secondary).child(text)
        };
        let paused = self.factory_paused();
        let mut needs_total = 0usize;
        for t in review {
            needs_total += 1;
            if needs.len() >= NEEDS_SHOWN {
                continue;
            }
            if compact {
                let id = t.id.clone();
                let lead = lead_of(&needs_split(&t.ask.clone().unwrap_or_else(|| self.outcome(t))).0).0;
                needs.push(need_row(format!("stage-task-{}", t.id), t.title.clone(), lead, false, t.updated_ms, if stuck(t) { p.failed } else { p.blocked }, needs.is_empty()).child(self.later_el(Later::Task(t.id.clone()), &t.id, cx)).child(self.row_answer(t, cx)).on_click(cx.listener(move |this, _, _, cx| this.open_task(id.clone(), cx))).into_any_element());
                continue;
            }
            let (lead, more) = lead_of(&needs_split(&t.ask.clone().unwrap_or_else(|| self.outcome(t))).0);
            let id = t.id.clone();
            let mut c = card(SharedString::from(format!("now-task-{}", t.id))).child(
                h_flex()
                    .gap(theme::z(8.))
                    .items_center()
                    .child(div().size(px(7.)).flex_shrink_0().rounded_full().bg(if stuck(t) { p.failed } else { p.blocked }))
                    .child(
                        div()
                            .id(SharedString::from(format!("stage-task-{}", t.id)))
                            .test_support()
                            .min_w_0()
                            .cursor_pointer()
                            .hover(|d| d.underline())
                            .on_click(cx.listener(move |this, _, _, cx| this.open_task(id.clone(), cx)))
                            .set(Type::Body)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.label)
                            .truncate()
                            .child(t.title.clone()),
                    )
                    .child(div().flex_1())
                    .child(div().flex_shrink_0().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.tertiary).child(super::stage::age_of(t.updated_ms, now))),
            );
            if !lead.is_empty() {
                c = c.child(div().pl(theme::z(15.)).set(Type::Body).text_color(p.label).line_clamp(2).text_ellipsis().child(inline(&lead, &p)));
            }
            if !more.is_empty() {
                c = c.child(div().pl(theme::z(15.)).set(Type::Subheadline).text_color(p.secondary).line_clamp(2).text_ellipsis().child(inline(&more, &p)));
            }
            let mut foot = h_flex().w_full().flex_wrap().justify_end().pl(theme::z(15.)).pt(theme::z(4.)).gap_x(theme::z(16.)).gap_y(theme::z(8.)).items_center().child(div().flex_1().min_w_0().child(self.trail(self.task_hops(t)))).child(self.later_el(Later::Task(t.id.clone()), &t.id, cx));
            if let Some(answers) = self.stage_answers(t, 0, false, true, cx) {
                foot = foot.child(div().min_w_0().max_w_full().child(answers));
            }
            needs.push(c.child(foot).into_any_element());
        }
        for t in stalled {
            needs_total += 1;
            if needs.len() >= NEEDS_SHOWN {
                continue;
            }
            if compact {
                let id = t.id.clone();
                needs.push(need_row(format!("stage-task-{}", t.id), t.title.clone(), self.doing(t), false, t.updated_ms, p.blocked, needs.is_empty()).child(self.later_el(Later::Task(t.id.clone()), &t.id, cx)).on_click(cx.listener(move |this, _, _, cx| this.open_task(id.clone(), cx))).into_any_element());
                continue;
            }
            let id = t.id.clone();
            let drafts: Vec<String> = self.plan_steps(t).into_iter().filter(|k| k.state == TaskState::Draft).map(|k| k.id.clone()).collect();
            let names: Vec<String> = self.plan_steps(t).into_iter().filter(|k| k.state == TaskState::Draft).map(|k| k.title.clone()).collect();
            let small = |id: String, label: &'static str, kind: theme::ButtonKind| theme::button(&p, SharedString::from(id), label, None, kind).h(theme::z(28.)).px(theme::z(12.)).text_size(theme::z(13.)).rounded(theme::z(14.)).test_support();
            let (open, drop) = (t.id.clone(), t.id.clone());
            needs.push(
                card(SharedString::from(format!("now-plan-{}", t.id)))
                    .child(
                        h_flex()
                            .gap(theme::z(8.))
                            .items_center()
                            .child(div().size(px(7.)).flex_shrink_0().rounded_full().bg(p.blocked))
                            .child(div().id(SharedString::from(format!("stage-task-{}", t.id))).test_support().min_w_0().cursor_pointer().hover(|d| d.underline()).on_click(cx.listener(move |this, _, _, cx| this.open_task(open.clone(), cx))).set(Type::Body).font_weight(FontWeight::SEMIBOLD).text_color(p.label).truncate().child(t.title.clone()))
                            .child(div().flex_1())
                            .child(div().flex_shrink_0().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.tertiary).child(super::stage::age_of(t.updated_ms, now))),
                    )
                    .child(div().pl(theme::z(15.)).set(Type::Body).text_color(p.label).child(self.doing(t)))
                    .child(div().pl(theme::z(15.)).set(Type::Subheadline).text_color(p.secondary).line_clamp(2).text_ellipsis().child(names.join(" · ")))
                    .child(
                        h_flex()
                            .pl(theme::z(15.))
                            .pt(theme::z(4.))
                            .gap(theme::z(8.))
                            .items_center()
                            .child(div().flex_1().min_w_0().child(self.trail(self.task_hops(t))))
                            .child(self.later_el(Later::Task(t.id.clone()), &t.id, cx))
                            .child(small(format!("now-plan-drop-{id}"), "Drop", theme::ButtonKind::Ghost).on_click(cx.listener(move |this, _, window, cx| this.answer_task(&drop, true, window, cx))))
                            .child(small(format!("now-plan-start-{id}"), "Start them", theme::ButtonKind::Primary).on_click(cx.listener(move |this, _, _, cx| {
                                for k in &drafts {
                                    this.act_task(k, TaskAct::Ready, cx);
                                }
                            }))),
                    )
                    .into_any_element(),
            );
        }
        for s in told {
            needs_total += 1;
            if needs.len() >= NEEDS_SHOWN {
                continue;
            }
            let (open, seen, last) = (s.id, s.id, s.last_seq);
            let a = s.attention.as_ref();
            let note = a.and_then(|a| a.note.clone()).unwrap_or_default();
            let tone = if a.is_some_and(|a| a.reason == tessel_proto::AttentionReason::Blocked) { p.blocked } else { p.finished };
            if compact {
                needs.push(need_row(format!("now-told-{}", s.id), s.goal.clone(), note, false, a.map_or(s.created_ms, |a| a.since_ms), tone, needs.is_empty()).child(self.later_el(Later::Session(s.id), &s.id.to_string(), cx)).child(theme::button(&p, SharedString::from(format!("now-open-{}", s.id)), "Open", None, theme::ButtonKind::Secondary).h(theme::z(28.)).px(theme::z(12.)).text_size(theme::z(13.)).rounded(theme::z(14.)).test_support().on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_chat(open, window, cx);
                }))).on_click(cx.listener(move |this, _, window, cx| this.open_chat(open, window, cx))).into_any_element());
                continue;
            }
            let small = |id: String, label: &'static str, kind: theme::ButtonKind| theme::button(&p, SharedString::from(id), label, None, kind).h(theme::z(28.)).px(theme::z(12.)).text_size(theme::z(13.)).rounded(theme::z(14.)).test_support();
            needs.push(
                card(SharedString::from(format!("now-told-{}", s.id)))
                    .child(
                        h_flex()
                            .gap(theme::z(8.))
                            .items_center()
                            .child(div().size(px(7.)).flex_shrink_0().rounded_full().bg(tone))
                            .child(div().min_w_0().set(Type::Body).font_weight(FontWeight::SEMIBOLD).text_color(p.label).truncate().child(s.goal.clone()))
                            .child(div().flex_1())
                            .child(div().flex_shrink_0().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.tertiary).child(super::stage::age_of(a.map_or(s.created_ms, |a| a.since_ms), now))),
                    )
                    .child(div().pl(theme::z(15.)).set(Type::Body).text_color(p.label).line_clamp(2).text_ellipsis().child(inline(&note, &p)))
                    .child(
                        h_flex()
                            .pl(theme::z(15.))
                            .pt(theme::z(4.))
                            .gap(theme::z(8.))
                            .items_center()
                            .child(div().flex_1().min_w_0().child(self.trail(self.session_hops(s))))
                            .child(self.later_el(Later::Session(s.id), &s.id.to_string(), cx))
                            .child(small(format!("now-done-{}", s.id), "Done", theme::ButtonKind::Ghost).on_click(cx.listener(move |this, _, _, cx| {
                                this.cmd(Cmd::MarkSeen { session: seen, seq: last });
                                cx.notify();
                            })))
                            .child(small(format!("now-open-{}", s.id), "Open", theme::ButtonKind::Primary).on_click(cx.listener(move |this, _, window, cx| this.open_chat(open, window, cx)))),
                    )
                    .into_any_element(),
            );
        }
        let mut open_decisions: Vec<(&Task, &tessel_proto::task::TaskNote)> = self
            .tasks
            .iter()
            .filter(|t| self.in_board(&t.repo) && !t.cleared)
            .flat_map(|t| t.notes.iter().filter(|n| n.by == "decided").map(move |n| (t, n)))
            .filter(|(t, n)| !self.decisions_kept.contains(&decision_key(&t.id, n.at_ms)))
            .collect();
        open_decisions.sort_by_key(|(_, n)| std::cmp::Reverse(n.at_ms));
        let decided_total = open_decisions.len();
        let all_keys: Vec<String> = open_decisions.iter().map(|(t, n)| decision_key(&t.id, n.at_ms)).collect();
        let all_decided = self.stage_open.contains("decided");
        let mut decided_card = card(SharedString::from("now-decided")).gap(theme::z(0.)).py(theme::z(4.));
        for (i, (t, n)) in open_decisions.iter().take(if all_decided { usize::MAX } else { DECIDED_SHOWN }).enumerate() {
            let key = decision_key(&t.id, n.at_ms);
            let (keep, change) = (key.clone(), t.id.clone());
            let quiet = |id: String, label: &'static str| theme::button(&p, SharedString::from(id), label, None, theme::ButtonKind::Secondary).h(theme::z(28.)).px(theme::z(12.)).text_size(theme::z(13.)).rounded(theme::z(14.)).test_support();
            decided_card = decided_card.child(
                h_flex()
                    .id(SharedString::from(format!("now-decided-{key}")))
                    .test_support()
                    .w_full()
                    .gap(theme::z(12.))
                    .py(theme::z(10.))
                    .px(theme::z(4.))
                    .items_center()
                    .when(i > 0, |d| d.border_t_1().border_color(p.separator.opacity(0.6)))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(theme::z(2.))
                            .child(div().set(Type::Body).text_color(p.label).line_clamp(3).text_ellipsis().child(inline(&n.text, &p)))
                            .child(div().set(Type::Subheadline).text_color(p.tertiary).truncate().child(t.title.clone())),
                    )
                    .child(div().flex_shrink_0().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.tertiary).child(super::stage::age_of(n.at_ms, now)))
                    .child(quiet(format!("now-change-{key}"), "Change").on_click(cx.listener(move |this, _, window, cx| {
                        this.answer_task(&change, false, window, cx);
                    })))
                    .child(quiet(format!("now-keep-{key}"), "Keep").on_click(cx.listener(move |this, _, _, cx| {
                        this.keep_decisions([keep.clone()]);
                        cx.notify();
                    }))),
            );
        }
        if decided_total > DECIDED_SHOWN {
            decided_card = decided_card.child(more_row("now-more-decided", if all_decided { "Show fewer".to_owned() } else { format!("Show {} more", decided_total - DECIDED_SHOWN) }).on_click(cx.listener(|this, _, _, cx| {
                if !this.stage_open.remove("decided") {
                    this.stage_open.insert("decided".into());
                }
                cx.notify();
            })));
        }
        for s in asking_sessions {
            needs_total += 1;
            if needs.len() >= NEEDS_SHOWN {
                continue;
            }
            if compact {
                let open = s.id;
                let what = s.activity.clone().unwrap_or_else(|| "It needs your OK to go on".into());
                let short = what.chars().count() <= ALLOW_IN_A_ROW;
                let (yes, no) = (s.id, s.id);
                let small = |id: String, label: &'static str, kind: theme::ButtonKind| theme::button(&p, SharedString::from(id), label, None, kind).h(theme::z(28.)).px(theme::z(12.)).text_size(theme::z(13.)).rounded(theme::z(14.)).test_support();
                let row = need_row(format!("now-open-{}", s.id), s.goal.clone(), what, true, s.activity_since_ms.unwrap_or(s.created_ms), p.blocked, needs.is_empty()).child(self.later_el(Later::Session(s.id), &s.id.to_string(), cx));
                let row = if short {
                    row.child(small(format!("now-deny-{}", s.id), "Deny", theme::ButtonKind::Secondary).on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.now_answer(no, false, cx);
                    })))
                    .child(small(format!("now-allow-{}", s.id), "Allow", theme::ButtonKind::Secondary).on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.now_answer(yes, true, cx);
                    })))
                } else {
                    row.child(small(format!("now-read-{}", s.id), "Read it all", theme::ButtonKind::Secondary).on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.open_chat(open, window, cx);
                    })))
                };
                needs.push(row.on_click(cx.listener(move |this, _, window, cx| this.open_chat(open, window, cx))).into_any_element());
                continue;
            }
            let (yes, no, open) = (s.id, s.id, s.id);
            let what = s.activity.clone().unwrap_or_else(|| "It needs your OK to go on".into());
            let small = |id: String, label: &'static str, kind: theme::ButtonKind| theme::button(&p, SharedString::from(id), label, None, kind).h(theme::z(28.)).px(theme::z(12.)).text_size(theme::z(13.)).rounded(theme::z(14.)).test_support();
            needs.push(
                card(SharedString::from(format!("now-ask-{}", s.id)))
                    .child(
                        h_flex()
                            .gap(theme::z(8.))
                            .items_center()
                            .child(div().size(px(7.)).flex_shrink_0().rounded_full().bg(p.blocked))
                            .child(div().id(SharedString::from(format!("now-open-{}", s.id))).min_w_0().cursor_pointer().hover(|d| d.underline()).on_click(cx.listener(move |this, _, window, cx| this.open_chat(open, window, cx))).set(Type::Body).font_weight(FontWeight::SEMIBOLD).text_color(p.label).truncate().child(s.goal.clone()))
                            .child(div().flex_1())
                            .child(div().flex_shrink_0().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.tertiary).child(super::stage::age_of(s.activity_since_ms.unwrap_or(s.created_ms), now))),
                    )
                    .child(div().pl(theme::z(15.)).set(Type::Code).text_color(p.label).line_clamp(3).text_ellipsis().child(what))
                    .child(
                        h_flex()
                            .pl(theme::z(15.))
                            .pt(theme::z(4.))
                            .gap(theme::z(8.))
                            .items_center()
                            .child(div().flex_1().min_w_0().child(self.trail(self.session_hops(s))))
                            .child(self.later_el(Later::Session(s.id), &s.id.to_string(), cx))
                            .child(small(format!("now-deny-{}", s.id), "Deny", theme::ButtonKind::Secondary).on_click(cx.listener(move |this, _, _, cx| this.now_answer(no, false, cx))))
                            .child(small(format!("now-allow-{}", s.id), "Allow", theme::ButtonKind::Primary).on_click(cx.listener(move |this, _, _, cx| this.now_answer(yes, true, cx)))),
                    )
                    .into_any_element(),
            );
        }

        let lane = |id: SharedString, title: String, hops: Vec<Hop>, doing: String, since: u64, mono: bool, live: bool| {
            h_flex()
                .id(id)
                .test_support()
                .w_full()
                .gap(theme::z(20.))
                .py(theme::z(11.))
                .px(theme::z(4.))
                .border_t_1()
                .border_color(p.separator)
                .cursor_pointer()
                .hover(|d| d.bg(p.hover))
                .child(v_flex().flex_1().min_w_0().gap(theme::z(4.)).child(div().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).truncate().child(title)).child(self.trail(hops)))
                .child(
                    h_flex()
                        .w(theme::z(260.))
                        .flex_shrink_0()
                        .gap(theme::z(8.))
                        .items_center()
                        .child(super::status_dot(if live { theme::working(&p) } else { p.tertiary }, live, &p))
                        .child(div().min_w_0().truncate().set(if mono { Type::Code } else { Type::Subheadline }).text_color(p.secondary).child(doing)),
                )
                .child(div().w(theme::z(44.)).flex_shrink_0().flex().justify_end().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.tertiary).child(super::stage::age_of(since, now)))
        };
        let mut running: Vec<AnyElement> = Vec::new();
        let mut running_total = 0usize;
        let under_plan = |t: &Task| t.parent.as_ref().is_some_and(|p| self.tasks.iter().any(|x| &x.id == p && x.state == TaskState::Planned));
        for t in self.now_tasks(&BUSY).into_iter().filter(|t| !self.plan_stalled(t) && !under_plan(t)) {
            running_total += 1;
            if running.len() >= RUNNING_SHOWN {
                continue;
            }
            let id = t.id.clone();
            let doing = self.stage_doing(t);
            let mono = doing.contains(' ') && doing.split_whitespace().next().is_some_and(|w| w.chars().all(|c| c.is_ascii_lowercase() || c == '-'));
            running.push(lane(SharedString::from(format!("stage-task-{}", t.id)), t.title.clone(), self.task_hops(t), doing, t.updated_ms, mono, self.task_live(t)).on_click(cx.listener(move |this, _, _, cx| this.open_task(id.clone(), cx))).into_any_element());
        }
        for s in self.model.sessions.iter().filter(|s| s.run_state == tessel_proto::RunState::Working && s.asking.is_none() && !self.task_session(s.id)) {
            running_total += 1;
            if running.len() >= RUNNING_SHOWN {
                continue;
            }
            let open = s.id;
            let doing = super::sentence(&s.activity.clone().unwrap_or_else(|| "Working".into()));
            running.push(lane(SharedString::from(format!("now-run-{}", s.id)), s.goal.clone(), self.session_hops(s), doing, s.activity_since_ms.unwrap_or(s.created_ms), false, true).on_click(cx.listener(move |this, _, window, cx| this.open_chat(open, window, cx))).into_any_element());
        }

        let day = now.saturating_sub(now % 86_400_000);
        let landed = self.tasks.iter().filter(|t| t.state == TaskState::Landed && t.updated_ms >= day).count();
        let prs = self.tasks.iter().filter(|t| t.pr.is_some() && !t.state.finished()).count();
        let spent: f64 = self.tasks.iter().filter(|t| t.updated_ms >= day).map(|t| self.task_cost(t).max(0.0)).sum();
        let stat = |n: String, what: &'static str| h_flex().gap(theme::z(5.)).child(div().font_weight(FontWeight::MEDIUM).text_color(p.label).child(n)).child(div().text_color(p.secondary).child(what));
        let foot = h_flex()
            .w_full()
            .gap(theme::z(18.))
            .py(theme::z(10.))
            .px(theme::z(4.))
            .border_t_1()
            .border_color(p.separator)
            .set(Type::Subheadline)
            .when(landed > 0, |d| d.child(stat(landed.to_string(), "landed today")))
            .when(prs > 0, |d| d.child(stat(prs.to_string(), if prs == 1 { "PR open" } else { "PRs open" })))
            .when(spent >= 0.005, |d| d.child(stat(format!("${spent:.2}"), "spent today")))
            .child(div().flex_1())
            .child(
                div()
                    .id("now-all")
                    .test_support()
                    .cursor_pointer()
                    .text_color(p.secondary)
                    .hover(|d| d.text_color(p.label))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.stage_pick_now(Some("all".into()));
                        cx.notify();
                    }))
                    .child("All runs"),
            );

        let mut col = v_flex().id("now").test_support().w_full().max_w(theme::z(1280.)).mx_auto().px(theme::z(40.)).pt(theme::z(28.)).pb(theme::z(48.)).child(self.ask_el(cx)).children(self.today_el());
        if paused {
            col = col.child(
                h_flex()
                    .id("now-paused")
                    .test_support()
                    .w_full()
                    .mt(theme::z(16.))
                    .pl(theme::z(16.))
                    .pr(theme::z(10.))
                    .py(theme::z(10.))
                    .gap(theme::z(10.))
                    .items_center()
                    .rounded(theme::z(theme::R_CARD))
                    .bg(p.fill)
                    .child(Icon::empty().path("icons/pause.svg").size(theme::z(14.)).text_color(p.secondary))
                    .child(div().flex_1().min_w_0().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child("Paused. Nothing new starts."))
                    .child(theme::button(&p, "now-resume", "Resume", None, theme::ButtonKind::Primary).h(theme::z(28.)).px(theme::z(12.)).text_size(theme::z(13.)).rounded(theme::z(14.)).test_support().on_click(cx.listener(|this, _, window, cx| this.set_paused(false, window, cx)))),
            );
        }
        if needs_total > 0 {
            col = col.child(head("Needs you", needs_total));
            let rest = (needs_total > NEEDS_SHOWN).then(|| more_row("now-more-needs", format!("Show {} more", needs_total - NEEDS_SHOWN)).on_click(cx.listener(|this, _, _, cx| this.see_runs(super::stage::RunsFilter::Needs, cx))));
            col = if compact { col.child(card(SharedString::from("now-needs")).gap(theme::z(0.)).py(theme::z(4.)).children(needs).children(rest)) } else { col.children(needs) };
        }
        if !asleep.is_empty() {
            col = col.child(self.asleep_el(asleep, needs_total == 0, cx));
        }
        if decided_total > 0 {
            let keep_all = all_keys.clone();
            col = col
                .child(
                    h_flex()
                        .w_full()
                        .items_baseline()
                        .child(head("Decided for you", decided_total))
                        .child(div().flex_1())
                        .child(
                            theme::button(&p, "now-keep-all", "Keep all", None, theme::ButtonKind::Ghost)
                                .h(theme::z(28.))
                                .px(theme::z(12.))
                                .text_size(theme::z(13.))
                                .text_color(p.secondary)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.keep_decisions(keep_all.clone());
                                    cx.notify();
                                }))
                                .test_support(),
                        ),
                )
                .child(decided_card);
        }
        if running_total > 0 {
            col = col.child(head("Running", running_total)).children(running);
            if running_total > RUNNING_SHOWN {
                col = col.child(more_row("now-more-running", format!("Show {} more", running_total - RUNNING_SHOWN)).on_click(cx.listener(|this, _, _, cx| this.see_runs(super::stage::RunsFilter::Running, cx))));
            }
        }
        if self.tasks.is_empty() && self.model.sessions.is_empty() {
            col = col.child(div().pt(theme::z(28.)).set(Type::Body).text_color(p.secondary).child("Nothing yet. Ask above, mention @tessel in Slack, or on a GitHub issue."));
        } else if col_is_quiet(&self.tasks, &self.model.sessions) {
            col = col.child(div().pt(theme::z(28.)).pb(theme::z(10.)).set(Type::Body).text_color(p.secondary).child("Nothing needs you, and nothing is running."));
        }
        col.child(foot).into_any_element()
    }
}

impl Shell {
    fn asleep_el(&self, asleep: Vec<(Later, String, String, u64)>, alone: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let local = chrono::Local::now();
        let n = asleep.len();
        let col = v_flex().w_full().when(alone, |d| d.pt(theme::z(20.))).child(
            h_flex()
                .id("now-snoozed")
                .test_support()
                .py(theme::z(6.))
                .gap(theme::z(6.))
                .items_center()
                .cursor_pointer()
                .set(Type::Subheadline)
                .text_color(p.secondary)
                .hover(|d| d.text_color(p.label))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.show_snoozed = !this.show_snoozed;
                    cx.notify();
                }))
                .child(Icon::empty().path("icons/clock.svg").size(theme::z(12.)))
                .child(format!("{n} snoozed")),
        );
        if !self.show_snoozed {
            return col.into_any_element();
        }
        let mut rows = v_flex().w_full().mt(theme::z(4.)).px(theme::z(16.)).py(theme::z(4.)).rounded(theme::z(theme::R_CARD)).border_1().border_color(p.separator).bg(p.raised);
        for (i, (what, key, title, until)) in asleep.into_iter().enumerate() {
            rows = rows.child(
                h_flex()
                    .id(SharedString::from(format!("now-asleep-{key}")))
                    .test_support()
                    .w_full()
                    .gap(theme::z(12.))
                    .py(theme::z(6.))
                    .px(theme::z(4.))
                    .items_center()
                    .when(i > 0, |d| d.border_t_1().border_color(p.separator.opacity(0.6)))
                    .child(div().size(px(7.)).flex_shrink_0().rounded_full().bg(p.tertiary))
                    .child(div().flex_1().min_w_0().set(Type::Body).text_color(p.secondary).truncate().child(title))
                    .child(div().flex_shrink_0().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.tertiary).child(until_label(until, local)))
                    .child(
                        theme::button(&p, SharedString::from(format!("now-wake-{key}")), "Wake", None, theme::ButtonKind::Ghost)
                            .h(theme::z(26.))
                            .px(theme::z(10.))
                            .text_size(theme::z(13.))
                            .rounded(theme::z(13.))
                            .text_color(p.secondary)
                            .test_support()
                            .on_click(cx.listener(move |this, _, _, cx| this.snooze(&what, None, cx))),
                    ),
            );
        }
        col.child(rows).into_any_element()
    }
}

pub(crate) fn lead_of(text: &str) -> (String, String) {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ").replace("**", "");
    if flat.chars().count() <= 110 {
        return (flat, String::new());
    }
    let cut = [": ", ". ", "; "].iter().filter_map(|k| flat.find(k).map(|i| (i, k.len()))).filter(|(i, _)| *i <= 140).min_by_key(|(i, _)| *i);
    match cut {
        Some((i, k)) => {
            let head = flat[..i + 1].trim_end_matches(':').to_owned();
            (head, flat[i + k..].trim().to_owned())
        }
        None => (String::new(), flat),
    }
}

pub(crate) fn inline(text: &str, p: &Palette) -> StyledText {
    let mut out = String::with_capacity(text.len());
    let mut marks = Vec::new();
    for (i, part) in text.split('`').enumerate() {
        let start = out.len();
        out.push_str(part);
        if i % 2 == 1 && !part.is_empty() {
            marks.push((start..out.len(), HighlightStyle { color: Some(p.label), background_color: Some(p.fill), ..HighlightStyle::default() }));
        }
    }
    StyledText::new(out).with_highlights(marks)
}

const NEEDS_SHOWN: usize = 6;
const CARDS_UNTIL: usize = 3;
const ALLOW_IN_A_ROW: usize = 90;
const DECIDED_SHOWN: usize = 5;
const RUNNING_SHOWN: usize = 8;

impl Shell {
    pub(crate) fn keep_decisions(&mut self, keys: impl IntoIterator<Item = String>) {
        self.decisions_kept.extend(keys);
        if let Ok(b) = serde_json::to_vec(&self.decisions_kept) {
            let _ = std::fs::write(kept_path(), b);
        }
    }
}

fn kept_path() -> std::path::PathBuf {
    tessel_proto::local::home().join("decisions-kept.json")
}

pub(crate) fn load_kept() -> HashSet<String> {
    std::fs::read(kept_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub(crate) fn told_you(s: &SessionSummary) -> bool {
    s.attention.as_ref().is_some_and(|a| a.note.as_deref().is_some_and(|n| !n.trim().is_empty()) && matches!(a.reason, tessel_proto::AttentionReason::Blocked | tessel_proto::AttentionReason::Finished))
}

pub(crate) fn decision_key(task: &str, at_ms: u64) -> String {
    format!("{task}:{at_ms}")
}

fn col_is_quiet(tasks: &[Task], sessions: &[SessionSummary]) -> bool {
    !tasks.iter().any(|t| t.state == TaskState::Review || BUSY.contains(&t.state)) && !sessions.iter().any(|s| s.asking.is_some() || s.run_state == tessel_proto::RunState::Working)
}
