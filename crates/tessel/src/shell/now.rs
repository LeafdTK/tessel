use super::later::{until_label, Later};
use super::stage::{needs_split, short_id};
use super::face::{Mood, face};
use super::frame;
use super::*;
use gpui_kit::component::Icon;
use tessel_proto::task::{Task, TaskAct, TaskState};
use tessel_proto::{Origin, PermissionDecision, SessionSummary};

pub(crate) struct Hop {
    pub icon: &'static str,
    pub label: String,
    pub link: Option<String>,
}

pub(crate) fn origin_hop(o: &Origin) -> Hop {
    let icon = match o.kind.as_str() {
        "slack" => "hash",
        "github" => "github",
        "agent" => "sparkles",
        _ => "user",
    };
    Hop { icon, label: if icon == "hash" { o.label.trim_start_matches('#').to_owned() } else { o.label.clone() }, link: o.link.clone() }
}

impl Shell {
    pub(crate) fn task_hops(&self, t: &Task) -> Vec<Hop> {
        let mut hops = Vec::new();
        let filer = t.filed_by.and_then(|f| self.model.summary(f));
        let origin = t
            .session
            .and_then(|s| self.model.summary(s))
            .and_then(|s| s.origin.clone())
            .or_else(|| filer.and_then(|f| f.origin.clone()))
            .or_else(|| t.source.as_deref().or(t.issue.as_deref()).and_then(Origin::of_link));
        hops.extend(origin.as_ref().map(origin_hop));
        let rounds = t.notes.iter().filter(|n| n.by == "tessel" && n.text.starts_with("sent back")).count();
        if rounds > 0 {
            hops.push(Hop { icon: "file-text", label: format!("Round {}", rounds + 1), link: None });
        }
        match (&t.pr, &t.landed) {
            (Some(pr), _) => hops.push(Hop { icon: "git-pull-request", label: pr.rsplit('/').next().map(|n| format!("PR #{n}")).unwrap_or_else(|| "PR".into()), link: Some(pr.clone()) }),
            (None, Some(sha)) if !t.walk => hops.push(Hop { icon: "git-merge", label: format!("Merged {}", short_id(sha)), link: None }),
            _ => {}
        }
        hops
    }

    pub(crate) fn session_hops(&self, s: &SessionSummary) -> Vec<Hop> {
        s.origin.as_ref().map(origin_hop).into_iter().collect()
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

    pub(crate) fn now_answer(&mut self, session: SessionId, allow: bool, cx: &mut Context<Self>) {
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

    pub(crate) fn open_chat(&mut self, id: SessionId, window: &mut Window, cx: &mut Context<Self>) {
        self.run_key("app.view", serde_json::json!({"view": "chats"}), window, cx);
        self.run_key("session.open", serde_json::json!({"session": id.to_string()}), window, cx);
    }

    fn ask_for_space(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ask = format!("Find what's using the disk on {} and say what is safe to delete. Delete nothing without asking.", self.host_label());
        self.talk_input.update(cx, |s, cx| {
            let typed = s.value().trim().to_owned();
            if !typed.contains(&ask) {
                s.set_value(if typed.is_empty() { ask } else { format!("{typed} {ask}") }, window, cx);
            }
            s.focus(window, cx);
        });
        cx.notify();
    }

    fn ask_el(&self, cx: &mut Context<Self>) -> AnyElement {
        use tessel_proto::item::ItemBody;
        let p = self.palette.get();
        let field = h_flex()
            .w_full()
            .h(theme::z(48.))
            .pl(theme::z(7.))
            .pr(theme::z(7.))
            .gap(theme::z(8.))
            .items_center()
            .rounded(theme::z(theme::by_height(48.)))
            .border_1()
            .border_color(p.separator)
            .bg(p.raised)
            .shadow_sm()
            .child(div().flex_1().min_w_0().text_size(theme::z(15.)).child(Input::new(&self.talk_input).id("talk-input").appearance(false)))
            .child(super::composer::submit(&p, "talk-send", "Send", !self.talk_input.read(cx).value().trim().is_empty()).on_click(cx.listener(|this, _, window, cx| this.talk_send(window, cx))).test_support());
        let items = self.foreman.and_then(|s| self.items_of(s)).map(|i| i.to_vec()).unwrap_or_default();
        let busy = self.escher_busy();
        let asked = items.iter().rposition(|it| matches!(it.body, ItemBody::User { .. }));
        let mut col = v_flex().w_full().gap(theme::z(12.)).child(field);
        if let Some(at) = asked {
            let question = match &items[at].body {
                ItemBody::User { text, .. } => self.by_name(&super::stage::foreman_plain(text)),
                _ => String::new(),
            };
            let reply = items[at + 1..].iter().rev().find_map(|it| match &it.body {
                ItemBody::Text { text, .. } if it.parent.is_none() && !text.trim().is_empty() => Some(self.by_name(text.trim())),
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
                None if busy => ex.child(h_flex().gap(theme::z(8.)).items_center().child(super::frame::mark(super::frame::Mark::Working, true, &p)).child(div().set(Type::Body).text_color(p.secondary).child("Working on it"))),
                None => ex,
            };
            ex = ex.child(
                h_flex().child(self.act_button(
                    "now-conversation".into(),
                    "Open chat",
                    |this, _, cx| {
                        this.stage_pick_now(Some("talk".into()));
                        cx.notify();
                    },
                    cx,
                )),
            );
            col = col.child(ex);
        }
        col.into_any_element()
    }

    pub(crate) fn need_row(&self, key: String, who: AnyElement, title: &str, lead: &str, mono: bool, roomy: bool) -> gpui_kit::base::test_support::Observed<Stateful<Div>> {
        let p = self.palette.get();
        let lead = lead.replace('`', "").split_whitespace().collect::<Vec<_>>().join(" ");
        frame::row(&p, key).cursor_pointer().child(frame::lead(who)).child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(theme::z(1.))
                .child(div().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).truncate().child(title.to_owned()))
                .when(!lead.is_empty(), |d| {
                    let line = div().set(if mono { Type::Code } else { Type::Subheadline }).text_color(p.secondary);
                    d.child(if roomy { line.line_clamp(2).text_ellipsis() } else { line.truncate() }.child(lead))
                }),
        )
    }

    pub(crate) fn project_note(&self, repo: &str) -> Option<AnyElement> {
        let several = self.board_project.is_none() && self.tasks.iter().filter(|t| !t.cleared).any(|t| t.repo != repo);
        several.then(|| div().w(theme::z(112.)).flex_shrink_0().text_right().truncate().set(Type::Subheadline).text_color(self.palette.get().secondary).child(super::projects::folder_name(repo)).into_any_element())
    }

    pub(crate) fn act_button(&self, id: String, label: impl Into<SharedString>, on: impl Fn(&mut Shell, &mut Window, &mut Context<Shell>) + 'static, cx: &mut Context<Self>) -> AnyElement {
        theme::button(&self.palette.get(), SharedString::from(id), label, None, theme::ButtonKind::Secondary)
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                on(this, window, cx);
            }))
            .test_support()
            .into_any_element()
    }

    pub(crate) fn need_lead(&self, t: &Task, roomy: bool) -> String {
        let (first, rest) = lead_of(&needs_split(&t.ask.clone().filter(|_| t.state == TaskState::Review).unwrap_or_else(|| self.outcome(t))).0);
        let lead = if first.is_empty() { rest } else if roomy && !rest.is_empty() { format!("{first} {rest}") } else { first };
        lead.replace('`', "")
    }

    pub(crate) fn need_act(&self, x: &frame::Thing<'_>, at: &str, tight: bool, cx: &mut Context<Self>) -> AnyElement {
        match x {
            frame::Thing::Task(t) => self.need_answer(t, at, cx),
            frame::Thing::Team(t) => self.team_fix(t, at, cx),
            frame::Thing::Chat(s) if s.asking.is_none() || tight => self.chat_answer(s, at, cx),
            frame::Thing::Chat(s) if !super::asks::told_whole(s) => {
                let id = s.id;
                self.act_button(format!("{at}-read-{id}"), "Review", move |this, window, cx| this.open_chat(id, window, cx), cx)
            }
            frame::Thing::Chat(s) => self.allow_or_deny(s.id, at, cx),
        }
    }

    fn need_answer(&self, t: &Task, at: &str, cx: &mut Context<Self>) -> AnyElement {
        if !self.plan_stalled(t) {
            return self.row_answer(t, cx);
        }
        let drafts: Vec<String> = self.plan_steps(t).into_iter().filter(|k| k.state == TaskState::Draft).map(|k| k.id.clone()).collect();
        let start = move |this: &mut Shell, _: &mut Window, cx: &mut Context<Shell>| {
            for k in &drafts {
                this.act_task(k, TaskAct::Ready, cx);
            }
        };
        self.act_button(format!("{at}-plan-start-{}", t.id), "Start", start, cx)
    }

    fn task_need(&self, t: &Task, roomy: bool, now: u64, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let id = t.id.clone();
        let lead = if self.plan_stalled(t) { self.doing(t) } else { self.need_lead(t, roomy) };
        let answer = self.need_act(&frame::Thing::Task(t), "now", false, cx);
        self.need_row(format!("stage-task-{}", t.id), needing(&t.id, &p), &t.title, &lead, false, roomy)
            .children(self.project_note(&t.repo))
            .child(frame::acts(answer))
            .child(self.later_el(Later::Task(t.id.clone()), &t.id, cx))
            .child(frame::time(&p, super::stage::age_of(self.goal_since(t), now)))
            .on_click(cx.listener(move |this, _, _, cx| this.open_task(id.clone(), cx)))
            .into_any_element()
    }

    pub(crate) fn chat_answer(&self, s: &SessionSummary, at: &str, cx: &mut Context<Self>) -> AnyElement {
        let id = s.id;
        if s.asking.is_some() {
            return self.act_button(format!("{at}-answer-{id}"), "Answer", move |this, window, cx| this.open_chat(id, window, cx), cx);
        }
        if s.run.as_ref().is_some_and(|r| !r.done()) || s.attention.as_ref().is_some_and(|a| a.reason == tessel_proto::AttentionReason::Blocked) {
            return if s.pr.as_ref().and_then(super::following::trouble).is_some() {
                self.act_button(format!("{at}-fix-{id}"), "Fix", move |this, _, cx| this.fix_pr(id, cx), cx)
            } else {
                self.act_button(format!("{at}-answer-{id}"), "Answer", move |this, window, cx| this.open_chat(id, window, cx), cx)
            };
        }
        let last = s.last_seq;
        self.act_button(
            format!("{at}-done-{id}"),
            "Got it",
            move |this, _, cx| {
                this.cmd(Cmd::MarkSeen { session: id, seq: last });
                cx.notify();
            },
            cx,
        )
    }

    fn allow_or_deny(&self, id: tessel_proto::SessionId, at: &str, cx: &mut Context<Self>) -> AnyElement {
        h_flex()
            .flex_shrink_0()
            .gap(theme::z(8.))
            .child(self.act_button(format!("{at}-deny-{id}"), "Deny", move |this, _, cx| this.now_answer(id, false, cx), cx))
            .child(self.act_button(format!("{at}-allow-{id}"), "Allow", move |this, _, cx| this.now_answer(id, true, cx), cx))
            .into_any_element()
    }

    fn chat_need(&self, s: &SessionSummary, roomy: bool, now: u64, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let id = s.id;
        let open = move |this: &mut Shell, window: &mut Window, cx: &mut Context<Shell>| this.open_chat(id, window, cx);
        let (lead, code, since) = if let Some((what, code)) = super::request(s) {
            (what, code, s.activity_since_ms.unwrap_or(s.created_ms))
        } else {
            let a = s.attention.as_ref();
            (a.and_then(|a| a.note.clone()).unwrap_or_default(), false, a.map_or(s.created_ms, |a| a.since_ms))
        };
        let row = self.need_row(format!("now-open-{id}"), needing(&id.to_string(), &p), &self.chat_title(s), &lead, code, roomy).children(self.project_note(super::map::chat_repo(s)));
        row.child(frame::acts(self.need_act(&frame::Thing::Chat(s), "now", false, cx)))
            .child(self.later_el(Later::Session(id), &id.to_string(), cx))
            .child(frame::time(&p, super::stage::age_of(since, now)))
            .on_click(cx.listener(move |this, _, window, cx| open(this, window, cx)))
            .into_any_element()
    }

    fn team_need(&self, t: &tessel_proto::team::Team, roomy: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let id = t.id.clone();
        let lead = t.problems.first().map(|x| self.problem_text(x)).unwrap_or_default();
        self.need_row(format!("now-team-{}", t.id), super::teams::tile(t, 22., &p).into_any_element(), &t.name, &lead, false, roomy)
            .child(self.need_act(&frame::Thing::Team(t), "now", false, cx))
            .on_click(cx.listener(move |this, _, _, cx| this.open_room(&id, cx)))
            .into_any_element()
    }

    fn team_fix(&self, t: &tessel_proto::team::Team, at: &str, cx: &mut Context<Self>) -> AnyElement {
        if self.on_host() {
            let id = t.id.clone();
            return self.act_button(format!("{at}-team-open-{id}"), "Open", move |this, _, cx| this.open_room(&id, cx), cx);
        }
        let file = self.crew_file(t);
        self.act_button(format!("{at}-team-edit-{}", t.id), format!("Open {}", super::teams::file_name(&file)), move |this, _, _| this.edit_workflow_file(&file), cx)
    }

    fn going_row(&self, id: String, who: &str, title: &str, repo: &str, hops: Vec<Hop>, doing: String, since: u64, mark: frame::Mark, live: bool) -> gpui_kit::base::test_support::Observed<Stateful<Div>> {
        let p = self.palette.get();
        let mono = doing.contains(' ') && doing.split_whitespace().next().is_some_and(|w| w.chars().all(|c| c.is_ascii_lowercase() || c == '-'));
        frame::row(&p, id)
            .cursor_pointer()
            .child(frame::lead(face(who, theme::z(22.), if live { Mood::Working } else { Mood::Waiting }, &p)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(theme::z(1.))
                    .child(div().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).truncate().child(title.to_owned()))
                    .when(!hops.is_empty(), |d| d.child(self.trail(hops))),
            )
            .children(self.project_note(repo))
            .child(
                h_flex()
                    .w(theme::z(frame::ACTS + 12. + theme::CONTROL_H))
                    .flex_shrink_0()
                    .gap(theme::z(8.))
                    .items_center()
                    .child(frame::mark(mark, live, &p))
                    .child(div().min_w_0().truncate().set(if mono { Type::Code } else { Type::Subheadline }).text_color(p.secondary).child(doing)),
            )
            .child(frame::time(&p, super::stage::age_of(since, super::now_ms())))
    }

    pub(crate) fn now_el(&self, cx: &mut Context<Self>) -> AnyElement {
        use frame::Mark;
        let p = self.palette.get();
        let now = super::now_ms();
        let lead = |el: AnyElement| frame::lead(el);
        let head = |text: &'static str, icon: AnyElement, n: Option<usize>| frame::band(&p, Some(lead(icon)), text, n);
        let more_row = |id: &'static str, text: String| frame::row(&p, id).cursor_pointer().set(Type::Subheadline).font_weight(FontWeight::MEDIUM).text_color(p.secondary).child(frame::lead(div())).child(text);

        let mut tasks: Vec<&Task> = self.tasks.iter().filter(|t| !t.cleared && self.in_board(&t.repo)).collect();
        tasks.sort_by_cached_key(|t| self.order_of(&frame::Thing::Task(t), self.mark_of(t)));
        let mut chats: Vec<&SessionSummary> = self.run_chats().filter(|s| self.chat_on_board(s)).collect();
        chats.sort_by_cached_key(|s| self.order_of(&frame::Thing::Chat(s), self.chat_mark(s)));
        let asks: Vec<&Task> = tasks.iter().copied().filter(|t| self.wants_you(t)).collect();
        let talks: Vec<&SessionSummary> = chats.iter().copied().filter(|s| self.chat_wants(s)).collect();
        let broken: Vec<&tessel_proto::team::Team> = self.crews().iter().filter(|t| !t.problems.is_empty() && self.on_board(&frame::Thing::Team(t))).collect();
        let drafts: &[tessel_proto::team::TeamDraft] = if self.board_project.is_none() { &self.teams_page.drafts } else { &[] };
        let cut_off = if self.board_project.is_none() { self.connection_page.waiting() } else { Vec::new() };
        let needs_total = drafts.len() + cut_off.len() + broken.len() + asks.len() + talks.len();
        let roomy = needs_total <= ROOMY_UNTIL;
        let mut needs: Vec<AnyElement> = drafts.iter().take(NEEDS_SHOWN).map(|d| self.draft_need(d, roomy, cx)).collect();
        needs.extend(cut_off.into_iter().take(NEEDS_SHOWN - needs.len()).map(|c| self.connection_need(c, roomy, cx)));
        needs.extend(broken.into_iter().take(NEEDS_SHOWN - needs.len()).map(|t| self.team_need(t, roomy, cx)));
        let waiting = self.sorted(asks.into_iter().map(frame::Thing::Task).chain(talks.into_iter().map(frame::Thing::Chat)).map(|x| (x, Mark::Needs)).collect());
        for (x, _) in waiting.into_iter().take(NEEDS_SHOWN - needs.len()) {
            match x {
                frame::Thing::Task(t) => needs.push(self.task_need(t, roomy, now, cx)),
                frame::Thing::Chat(s) => needs.push(self.chat_need(s, roomy, now, cx)),
                frame::Thing::Team(_) => {}
            }
        }
        let mut asleep: Vec<(Later, String, String, u64)> = Vec::new();
        for t in tasks.iter().filter(|t| self.mark_of(t) == Mark::Snoozed) {
            asleep.push((Later::Task(t.id.clone()), t.id.clone(), t.title.clone(), t.snoozed.as_ref().map_or(0, |z| z.until_ms)));
        }
        for s in chats.iter().filter(|s| self.chat_mark(s) == Mark::Snoozed) {
            asleep.push((Later::Session(s.id), s.id.to_string(), s.goal.clone(), s.snoozed_until.unwrap_or(0)));
        }
        asleep.sort_by_key(|(.., until)| *until);

        let recent = now.saturating_sub(DECIDED_FOR_MS);
        let mut decisions: Vec<(&Task, Vec<&tessel_proto::task::TaskNote>)> = tasks
            .iter()
            .filter(|t| t.state != TaskState::Dropped)
            .map(|t| (*t, t.notes.iter().filter(|n| n.by == "decided" && n.at_ms >= recent && !self.decisions_kept.contains(&decision_key(&t.id, n.at_ms))).collect::<Vec<_>>()))
            .filter(|(_, notes)| !notes.is_empty())
            .collect();
        decisions.sort_by_key(|(_, notes)| std::cmp::Reverse(notes.iter().map(|n| n.at_ms).max()));
        let decided_total = decisions.len();
        let all_keys: Vec<String> = decisions.iter().flat_map(|(t, notes)| notes.iter().map(|n| decision_key(&t.id, n.at_ms))).collect();
        let all_decided = self.stage_open.contains("decided");
        let mut decided_card = v_flex().id("now-decided").test_support().w_full();
        for (t, notes) in decisions.iter().take(if all_decided { usize::MAX } else { DECIDED_SHOWN }) {
            let Some(last) = notes.iter().max_by_key(|n| n.at_ms) else { continue };
            let keys: Vec<String> = notes.iter().map(|n| decision_key(&t.id, n.at_ms)).collect();
            let (change, open) = (t.id.clone(), t.id.clone());
            decided_card = decided_card.child(
                frame::row(&p, format!("now-decided-{}", t.id))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.open_task(open.clone(), cx)))
                    .child(frame::lead(face(&t.id, theme::z(22.), self.agent_of(t).mood, &p)))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(theme::z(1.))
                            .child(div().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).truncate().child(t.title.clone()))
                            .child(
                                h_flex()
                                    .w_full()
                                    .gap(theme::z(8.))
                                    .items_start()
                                    .set(Type::Subheadline)
                                    .text_color(p.secondary)
                                    .child(div().min_w_0().line_clamp(2).text_ellipsis().child(match notes.len() - 1 {
                                        0 => self.by_name(&decision_line(&last.text)),
                                        n => format!("{} (and {n} more)", self.by_name(&decision_line(&last.text))),
                                    })),
                            ),
                    )
                    .children(self.project_note(&t.repo))
                    .child(frame::acts(
                        h_flex()
                            .flex_shrink_0()
                            .gap(theme::z(8.))
                            .child(self.act_button(format!("now-change-{}", t.id), "Change", move |this, window, cx| this.answer_task(&change, false, window, cx), cx))
                            .child(self.act_button(
                                format!("now-keep-{}", t.id),
                                match notes.len() {
                                    1 => "Keep",
                                    2 => "Keep both",
                                    _ => "Keep all",
                                },
                                move |this, _, cx| {
                                    this.keep_decisions(keys.clone());
                                    cx.notify();
                                },
                                cx,
                            )),
                    ))
                    .child(div().w(theme::z(theme::CONTROL_H)).flex_shrink_0())
                    .child(frame::time(&p, super::stage::age_of(last.at_ms, now))),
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

        let day = today_from(now);
        let landed = tasks.iter().filter(|t| self.mark_of(t) == Mark::Done && !self.is_goal(t) && self.goal_since(t) >= day).count();
        let metered = self.metrics.as_ref().filter(|_| self.board_project.is_none()).map(|m| m.tokens_today.input + m.tokens_today.output + m.tokens_today.cache_write).filter(|n| *n > 0);
        let used = metered.map(|n| format!("{} tokens", super::stage::tokens(n))).or_else(|| self.used_text(tasks.iter().copied().filter(|t| t.updated_ms >= day)));
        let foot = h_flex()
            .w_full()
            .gap(theme::z(18.))
            .py(theme::z(14.))
            .px(theme::z(frame::GUTTER))
            .set(Type::Subheadline)
            .text_color(p.secondary)
            .when(landed > 0, |d| d.child(format!("{landed} done today")))
            .children(used.map(|u| format!("{u} today")))
            .child(div().flex_1())
            .when(!tasks.is_empty(), |d| d.child(
                div()
                    .id("now-all")
                    .test_support()
                    .cursor_pointer()
                    .hover(|d| d.text_color(p.label))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.stage_pick_now(Some("all".into()));
                        cx.notify();
                    }))
                    .child("All runs"),
            ));

        let mut col = v_flex().id("now").test_support().w_full().pb(theme::z(32.)).child(div().w_full().p(theme::z(frame::GUTTER)).child(self.ask_el(cx))).children(self.today_el());
        let held = self.factory_paused();
        let under_plan = |t: &Task| t.parent.as_ref().is_some_and(|g| tasks.iter().any(|x| &x.id == g && matches!(self.mark_of(x), Mark::Working | Mark::Paused)));
        let stopped: Vec<&Task> = tasks.iter().copied().filter(|t| held && self.mark_of(t) == Mark::Paused && !under_plan(t)).collect();
        let ending = tasks.iter().filter(|t| self.task_live(t) && !self.is_goal(t)).count();
        let ending = (ending > 0).then(|| div().flex_shrink_0().set(Type::Subheadline).text_color(p.secondary).child(format!("{ending} finishing")));
        let stops = || div().flex_shrink_0().set(Type::Subheadline).text_color(p.secondary).child("Nothing new starts");
        if let Some(left) = self.disk_left() {
            col = col.child(
                frame::band(&p, Some(lead(Icon::empty().path("icons/server.svg").size(theme::z(14.)).text_color(p.secondary).into_any_element())), format!("Disk almost full on {}, {left} left", self.host_label()), None)
                    .id("now-disk")
                    .test_support()
                    .children(ending)
                    .child(stops())
                    .child(theme::button(&p, "now-disk-find", "Find space", None, theme::ButtonKind::Secondary).h(theme::z(26.)).test_support().on_click(cx.listener(|this, _, window, cx| this.ask_for_space(window, cx)))),
            );
        } else if let Some(until) = self.resting().filter(|_| !self.factory_paused()) {
            col = col.child(frame::band(&p, Some(lead(Icon::empty().path("icons/moon.svg").size(theme::z(14.)).text_color(p.secondary).into_any_element())), until, None).id("now-resting").test_support().children(ending).child(stops()).child(
                theme::button(&p, "now-limit", "Change cap", None, theme::ButtonKind::Secondary).h(theme::z(26.)).test_support().on_click(cx.listener(|this, _, _, cx| {
                    this.settings_section = "factory";
                    this.open_settings(cx);
                })),
            ));
        } else if held {
            col = col.child(
                frame::band(&p, Some(lead(Icon::empty().path("icons/pause.svg").size(theme::z(14.)).text_color(p.secondary).into_any_element())), "Paused", Some(stopped.len()).filter(|n| *n > 0))
                    .id("now-paused")
                    .test_support()
                    .child(theme::button(&p, "now-resume", "Resume", None, theme::ButtonKind::Primary).h(theme::z(26.)).test_support().on_click(cx.listener(|this, _, window, cx| this.set_paused(false, window, cx)))),
            );
            let more = stopped.len().saturating_sub(RUNNING_SHOWN);
            for t in stopped.iter().take(RUNNING_SHOWN) {
                let id = t.id.clone();
                col = col.child(self.going_row(format!("stage-task-{}", t.id), &t.id, &t.title, &t.repo, self.task_hops(t), self.doing(t), self.goal_since(t), Mark::Paused, false).on_click(cx.listener(move |this, _, _, cx| this.open_task(id.clone(), cx))));
            }
            if more > 0 {
                col = col.child(more_row("now-more-paused", format!("Show {more} more")).on_click(cx.listener(|this, _, _, cx| this.see_runs(super::stage::RunsFilter::Active, cx))));
            }
        }
        if needs_total > 0 {
            col = col.child(head(Mark::Needs.name(), frame::mark(Mark::Needs, false, &p).into_any_element(), Some(needs_total)));
            let rest = (needs_total > NEEDS_SHOWN).then(|| more_row("now-more-needs", format!("Show {} more", needs_total - NEEDS_SHOWN)).on_click(cx.listener(|this, _, _, cx| this.see_runs(super::stage::RunsFilter::Needs, cx))));
            col = col.child(v_flex().id("now-needs").test_support().w_full().children(needs).children(rest));
        }
        if !asleep.is_empty() {
            col = col.child(self.asleep_el(asleep, cx));
        }
        if decided_total > 0 {
            let keep_all = all_keys.clone();
            col = col
                .child(
                    head("Decided for you", Icon::empty().path("icons/check-check.svg").size(theme::z(14.)).text_color(p.secondary).into_any_element(), Some(decided_total)).child(
                        theme::button(&p, "now-keep-all", "Keep all", None, theme::ButtonKind::Ghost)
                            .h(theme::z(26.))
                            .mr(theme::z(-12.))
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
        let mut going = stopped.len();
        for mark in [Mark::Working, Mark::Checking, Mark::Queued] {
            let mine = tasks.iter().copied().filter(|t| !under_plan(t) && !stopped.iter().any(|x| x.id == t.id)).map(|t| (frame::Thing::Task(t), self.mark_of(t)));
            let talks = chats.iter().copied().map(|s| (frame::Thing::Chat(s), self.chat_mark(s)));
            let mine = self.sorted(mine.chain(talks).filter(|(_, m)| m.band() == mark).collect());
            let total = mine.len();
            if total == 0 {
                continue;
            }
            going += total;
            let mut rows: Vec<AnyElement> = Vec::new();
            for (x, own) in mine.into_iter().take(RUNNING_SHOWN) {
                let s = match x {
                    frame::Thing::Task(t) => {
                        let id = t.id.clone();
                        rows.push(self.going_row(format!("stage-task-{}", t.id), &t.id, &t.title, &t.repo, self.task_hops(t), self.stage_doing(t), self.goal_since(t), own, self.task_live(t)).on_click(cx.listener(move |this, _, _, cx| this.open_task(id.clone(), cx))).into_any_element());
                        continue;
                    }
                    frame::Thing::Chat(s) => s,
                    frame::Thing::Team(_) => continue,
                };
                let open = s.id;
                let doing = super::sentence(s.activity.as_deref().unwrap_or("Working"));
                rows.push(self.going_row(format!("now-run-{}", s.id), &s.id.to_string(), &self.chat_title(s), super::map::chat_repo(s), self.session_hops(s), doing, frame::chat_since(s), mark, true).on_click(cx.listener(move |this, _, window, cx| this.open_chat(open, window, cx))).into_any_element());
            }
            col = col.child(head(mark.name(), frame::mark(mark, false, &p).into_any_element(), Some(total))).children(rows);
            if total > RUNNING_SHOWN {
                let id = if mark == Mark::Working { "now-more-running" } else { "now-more-checking" };
                col = col.child(more_row(id, format!("Show {} more", total - RUNNING_SHOWN)).on_click(cx.listener(|this, _, _, cx| this.see_runs(super::stage::RunsFilter::Active, cx))));
            }
        }
        if self.tasks.is_empty() && self.model.sessions.is_empty() {
            col = col.child(div().w_full().py(theme::z(48.)).text_center().set(Type::Body).text_color(p.secondary).child("Nothing yet. Ask above, or mention @tessel in Slack or a GitHub issue."));
        } else if needs_total + going == 0 {
            col = col.child(div().w_full().py(theme::z(48.)).text_center().set(Type::Body).text_color(p.secondary).child("Nothing needs you, and nothing is working."));
        }
        col.when(!self.tasks.is_empty() || !self.model.sessions.is_empty(), |d| d.child(foot)).into_any_element()
    }
}

impl Shell {
    fn asleep_el(&self, asleep: Vec<(Later, String, String, u64)>, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let local = chrono::Local::now();
        let open = self.show_snoozed;
        let mut col = v_flex().w_full().child(
            frame::band(&p, Some(frame::lead(frame::mark(frame::Mark::Snoozed, false, &p))), frame::Mark::Snoozed.name(), Some(asleep.len()))
                .id("now-snoozed")
                .test_support()
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.show_snoozed = !this.show_snoozed;
                    cx.notify();
                }))
                .child(Icon::empty().path(if open { "icons/chevron-down.svg" } else { "icons/chevron-right.svg" }).size(theme::z(14.)).text_color(p.secondary)),
        );
        if !open {
            return col.into_any_element();
        }
        for (what, key, title, until) in asleep {
            col = col.child(
                frame::row(&p, format!("now-asleep-{key}"))
                    .child(frame::lead(face(&key, theme::z(22.), Mood::Waiting, &p)))
                    .child(div().flex_1().min_w_0().set(Type::Body).text_color(p.secondary).truncate().child(title))
                    .child(div().flex_shrink_0().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(sentence(&until_label(until, local))))
                    .child(
                        theme::button(&p, SharedString::from(format!("now-wake-{key}")), "Wake", None, theme::ButtonKind::Secondary)
                            .test_support()
                            .on_click(cx.listener(move |this, _, _, cx| this.snooze(&what, None, cx))),
                    ),
            );
        }
        col.into_any_element()
    }
}

pub(crate) fn today_from(now: u64) -> u64 {
    use chrono::TimeZone as _;
    let day = chrono::Local.timestamp_millis_opt(now as i64).single().map(|t| t.date_naive());
    day.and_then(|d| d.and_hms_opt(0, 0, 0)).and_then(|d| d.and_local_timezone(chrono::Local).earliest()).map_or(now, |t| t.timestamp_millis() as u64)
}

pub(crate) fn decision(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ").replace("**", "").replace('`', "");
    let own = ["so it decided: “", "decided for itself: “"].iter().find_map(|k| flat.split_once(k)).map(|(_, rest)| rest.split("”. Keep it").next().unwrap_or(rest).to_owned());
    let said = own.unwrap_or(flat).replace(" (auth, secrets, migrations or infra)", "");
    let said = said.trim_start_matches("- ");
    let handed = [", so it's yours to land", ", so it's yours to merge"].iter().find_map(|k| said.split_once(k));
    match handed {
        Some((why, rest)) => {
            let mut why = why.chars();
            let first = why.next().map(|c| c.to_lowercase().collect::<String>()).unwrap_or_default();
            format!("Merged, though {first}{}{rest}", why.as_str())
        }
        None => super::sentence(said),
    }
}

pub(crate) fn decision_line(text: &str) -> String {
    let said = decision(text);
    let end = said.match_indices(". ").map(|(i, _)| i).find(|i| *i > 12).unwrap_or(said.len());
    said[..end].trim_end_matches('.').to_owned()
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
const ROOMY_UNTIL: usize = 3;
const DECIDED_SHOWN: usize = 5;
const DECIDED_FOR_MS: u64 = 7 * 24 * 3600 * 1000;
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

fn needing(who: &str, p: &Palette) -> AnyElement {
    face(who, theme::z(22.), Mood::Needs, p).into_any_element()
}

pub(crate) fn told_you(s: &SessionSummary) -> bool {
    s.attention.as_ref().is_some_and(|a| a.note.as_deref().is_some_and(|n| !n.trim().is_empty()) && matches!(a.reason, tessel_proto::AttentionReason::Blocked | tessel_proto::AttentionReason::Finished))
}

pub(crate) fn decision_key(task: &str, at_ms: u64) -> String {
    format!("{task}:{at_ms}")
}

#[cfg(test)]
mod tests {
    use super::{decision_line, today_from};
    use crate::shell::now_ms;

    #[test]
    fn a_decision_reads_as_one_short_line() {
        let own = "This repository makes its own calls, so it decided: “It touches risky code (auth, secrets, migrations or infra), so it's yours to merge. The reviewer says: The palette works.”. Keep it, or tell it what to change.";
        assert_eq!(decision_line(own), "Merged, though it touches risky code");
        let away = "You were away, so it decided for itself: “couldn't merge: `gh` said no”. Keep it, or tell it what to change.";
        assert_eq!(decision_line(away), "Couldn't merge: gh said no");
        assert_eq!(decision_line("UI in GPUI (Zed's framework): drawn natively. Chose it over iced."), "UI in GPUI (Zed's framework): drawn natively");
        assert_eq!(decision_line("Decisions:\n- **Proof is local only.** No Mac"), "Decisions: - Proof is local only");
    }

    #[test]
    fn today_starts_at_midnight_here() {
        use chrono::Timelike as _;
        let at = today_from(now_ms());
        let start = chrono::DateTime::from_timestamp_millis(at as i64).unwrap().with_timezone(&chrono::Local);
        assert_eq!((start.hour(), start.minute(), start.second()), (0, 0, 0));
        assert!(now_ms() - at < 25 * 3600 * 1000);
    }
}
