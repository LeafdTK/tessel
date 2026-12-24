use super::board::limit_wait;
use super::face::{Mood, face};
use super::goal::Lane;
use super::map::TEAM;
use super::stage::{asks, blocked, lacks, stuck};
use super::*;
use tessel_proto::task::{Task, TaskAct, TaskState};

const UNDER: f32 = 520.;
const LANES_H: f32 = 240.;
const LONG_WORD: usize = 14;
const CARDS: usize = 5;
const DONE: usize = 4;
const MEMORY: usize = 5;

pub(crate) struct Work<'a> {
    pub under: Vec<AnyElement>,
    pub kids: Vec<&'a Task>,
    pub chats: Vec<&'a SessionSummary>,
    pub quiet: Option<AnyElement>,
}

pub(crate) fn rail_part(p: &Palette, title: impl Into<SharedString>, side: Option<AnyElement>, rows: impl IntoIterator<Item = AnyElement>) -> AnyElement {
    v_flex()
        .w_full()
        .min_w_0()
        .gap(theme::z(8.))
        .child(h_flex().w_full().h(theme::z(20.)).items_center().child(div().flex_1().set(Type::Headline).text_color(p.label).child(title.into())).children(side))
        .children(rows)
        .into_any_element()
}

fn breakable(title: &str) -> String {
    let long = |w: &str| w.chars().count() > LONG_WORD;
    title
        .split(' ')
        .map(|w| {
            if !long(w) {
                return w.to_owned();
            }
            let mut out = String::with_capacity(w.len() + 12);
            let mut before = ' ';
            for c in w.chars() {
                if before.is_lowercase() && c.is_uppercase() {
                    out.push('\u{200b}');
                }
                out.push(c);
                if matches!(c, '/' | '_' | '.') {
                    out.push('\u{200b}');
                }
                before = c;
            }
            out
        })
        .collect::<Vec<_>>()
        .join(" ")
}

impl Shell {
    pub(crate) fn work_page(&self, id: &'static str, work: Work<'_>, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let Work { under, kids, chats, quiet } = work;
        let board = (!kids.is_empty() || !chats.is_empty()).then(|| self.lanes(&kids, &chats, None, false, cx));
        div()
            .id(id)
            .test_support()
            .size_full()
            .child(
                div().id("work-scroll").size_full().overflow_x_hidden().overflow_y_scroll().child(
                    v_flex()
                        .w_full()
                        .px(theme::z(super::frame::GUTTER))
                        .pt(theme::z(20.))
                        .pb(theme::z(48.))
                        .gap(theme::z(24.))
                        .children(board)
                        .children(quiet)
                        .when(!under.is_empty(), |d| d.child(h_flex().w_full().pt(theme::z(24.)).border_t_1().border_color(p.separator).items_start().gap(theme::z(40.)).children(under.into_iter().map(|part| div().flex_1().min_w_0().max_w(theme::z(UNDER)).child(part))))),
                ),
            )
            .into_any_element()
    }

    pub(crate) fn with_talk(&self, page: AnyElement, talk: AnyElement) -> AnyElement {
        let p = self.palette.get();
        h_flex()
            .size_full()
            .items_stretch()
            .child(div().flex_1().min_w_0().h_full().child(page))
            .child(div().w(theme::z(super::feed::TALK_W)).flex_shrink_0().h_full().border_l_1().border_color(p.separator).child(talk))
            .into_any_element()
    }

    pub(crate) fn lanes(&self, kids: &[&Task], chats: &[&SessionSummary], led: Option<&str>, plan: bool, cx: &mut Context<Self>) -> AnyElement {
        use super::frame::Thing;
        let p = self.palette.get();
        let mut row = h_flex().id("goal-board").test_support().relative().w_full().min_h(theme::z(LANES_H)).items_stretch().gap(theme::z(10.)).child(self.glides.board(self.stage_pick.clone().unwrap_or_default()));
        for (column, lane) in Lane::ALL.into_iter().enumerate() {
            let mine = kids.iter().copied().filter(|t| t.state != TaskState::Dropped && Lane::of(t) == lane).map(Thing::Task);
            let talks = chats.iter().copied().filter(|s| self.chat_lane(s) == lane).map(Thing::Chat);
            let mut all: Vec<Thing<'_>> = mine.chain(talks).collect();
            if all.is_empty() && lane == Lane::Snoozed {
                continue;
            }
            if lane == Lane::Done || !plan {
                all.sort_by_cached_key(|x| {
                    let own = match x {
                        Thing::Task(t) if lane == Lane::Todo => self.mark_of(t),
                        _ => lane.mark(),
                    };
                    self.order_of(x, own)
                });
            }
            let hot = lane == Lane::Needs && !all.is_empty();
            let total = all.len();
            let key = format!("goal-lane-{}", lane.id());
            let open = self.stage_open.contains(&key);
            let most = if lane == Lane::Done { DONE } else { CARDS };
            let long = !hot && total > most + 1;
            let shown = if long && !open { most } else { usize::MAX };
            let mut cards: Vec<AnyElement> = Vec::new();
            for x in all.into_iter().take(shown) {
                match x {
                    Thing::Task(t) => cards.push(self.glides.card(t.id.clone(), column, self.lane_card(t, lane, led == Some(t.id.as_str()), cx)).into_any_element()),
                    Thing::Chat(s) => cards.push(self.glides.card(s.id.to_string(), column, self.chat_card(s, lane, cx)).into_any_element()),
                    Thing::Team(_) => {}
                }
            }
            let ask = theme::needs(&p);
            let kind = if self.factory_paused() && matches!(lane, Lane::Working | Lane::Checking) { super::frame::Mark::Paused } else { lane.mark() };
            row = row.child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .rounded(theme::z(theme::R_CARD))
                    .border_1()
                    .border_color(if hot { ask.opacity(0.45) } else { p.separator.opacity(0.5) })
                    .bg(if hot { ask.opacity(0.07) } else { p.fill.opacity(0.45) })
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .h(theme::z(38.))
                            .px(theme::z(12.))
                            .gap(theme::z(8.))
                            .items_center()
                            .child(super::frame::mark(kind, false, &p))
                            .child(div().flex_1().min_w_0().truncate().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child(lane.name()))
                            .when(total > 0, |d| d.child(div().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(total.to_string()))),
                    )
                    .child(
                        v_flex()
                            .id(SharedString::from(format!("goal-lane-{}", lane.id())))
                            .px(theme::z(8.))
                            .pb(theme::z(8.))
                            .gap(theme::z(8.))
                            .children(cards)
                            .when(long, |d| d.child(self.goal_more(key, open, format!("Show {} more", total - most), "Show fewer", cx))),
                    ),
            );
        }
        row.child(self.glides.keep_going()).into_any_element()
    }

    fn chat_lane(&self, s: &SessionSummary) -> Lane {
        use super::frame::Mark;
        match self.chat_mark(s) {
            Mark::Needs => Lane::Needs,
            Mark::Working => Lane::Working,
            Mark::Snoozed => Lane::Snoozed,
            _ => Lane::Done,
        }
    }

    fn card_shell(&self, id: String, title: String, who: &str, mood: Mood, role: String, time: Option<String>) -> gpui_kit::base::test_support::Observed<Stateful<Div>> {
        let p = self.palette.get();
        v_flex()
            .id(SharedString::from(id))
            .test_support()
            .w_full()
            .flex_shrink_0()
            .p(theme::z(10.))
            .gap(theme::z(6.))
            .rounded(theme::z(theme::nested(theme::R_CARD, 8.)))
            .bg(p.raised)
            .border_1()
            .border_color(p.separator)
            .cursor_pointer()
            .hover(|d| d.border_color(p.tertiary))
            .child(div().w_full().line_clamp(6).text_ellipsis().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child(breakable(&title)))
            .child(
                h_flex()
                    .w_full()
                    .gap(theme::z(6.))
                    .items_center()
                    .child(face(who, theme::z(16.), mood, &p))
                    .child(div().flex_1().min_w_0().truncate().set(Type::Subheadline).text_color(p.secondary).child(role))
                    .children(time.map(|t| div().flex_shrink_0().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.tertiary).child(t))),
            )
    }

    fn chat_card(&self, s: &SessionSummary, lane: Lane, cx: &mut Context<Self>) -> AnyElement {
        let title = self.chat_title(s);
        let p = self.palette.get();
        let id = s.id;
        let job = self.crew_of_chat(s).map(|t| (t, self.chat_job(t, s, self.chat_mark(s))));
        let failed = job.as_ref().filter(|(_, j)| j.mark == super::frame::Mark::Failed).map(|(_, j)| sentence(&j.line));
        let asks = super::request(s);
        let code = asks.as_ref().is_some_and(|(_, code)| *code);
        let (mood, line) = match lane {
            Lane::Needs => (Mood::Needs, asks.map(|(what, _)| what).or_else(|| s.attention.as_ref().and_then(|a| a.note.clone()))),
            Lane::Working => (Mood::Working, job.as_ref().map(|(_, j)| j.line.clone()).filter(|l| !l.is_empty()).or_else(|| s.activity.as_deref().map(sentence))),
            _ if failed.is_some() => (Mood::Done, failed.clone()),
            Lane::Snoozed => (Mood::Waiting, None),
            _ if self.chat_mark(s) == super::frame::Mark::Fix => (Mood::Waiting, Some(self.with_fixes(s, String::new()))),
            _ => (Mood::Done, None),
        };
        let (key, role) = self.chat_who(s);
        self.card_shell(format!("work-chat-{id}"), title, &key, mood, role, (lane != Lane::Snoozed).then(|| super::stage::age_of(super::frame::chat_since(s), now_ms())))
            .on_click(cx.listener(move |this, _, _, cx| this.open_agent(super::map::Opens::Chat(id), cx)))
            .children(line.map(|l| div().w_full().line_clamp(5).text_ellipsis().set(if code { Type::Code } else { Type::Subheadline }).text_color(if failed.is_some() { p.failed } else if lane == Lane::Needs { p.label } else { p.secondary }).child(l.replace('`', ""))))
            .when(s.asking.is_some() && !super::asks::told_whole(s), |d| {
                d.child(v_flex().w_full().pt(theme::z(4.)).child(self.act_button(format!("work-read-{id}"), "Review", move |this, window, cx| this.open_chat(id, window, cx), cx)))
            })
            .when(s.asking.is_some() && super::asks::told_whole(s), |d| {
                let small = |id: String, label: &'static str, kind| theme::button(&p, SharedString::from(id), label, None, kind).w_full().justify_center();
                d.child(
                    v_flex()
                        .w_full()
                        .pt(theme::z(4.))
                        .gap(theme::z(6.))
                        .child(
                            small(format!("work-allow-{id}"), "Allow", theme::ButtonKind::Secondary)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.now_answer(id, true, cx);
                                }))
                                .test_support(),
                        )
                        .child(
                            small(format!("work-deny-{id}"), "Deny", theme::ButtonKind::Secondary)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.now_answer(id, false, cx);
                                }))
                                .test_support(),
                        ),
                )
            })
            .when(lane == Lane::Needs && s.asking.is_none(), |d| d.child(v_flex().w_full().pt(theme::z(4.)).child(self.chat_answer(s, "work", cx))))
            .into_any_element()
    }

    fn proof_line(&self, t: &Task, lane: Lane) -> Option<(String, bool)> {
        use tessel_proto::task::TaskEventKind as Kind;
        if t.walk || !matches!(lane, Lane::Working | Lane::Done) || t.state == TaskState::Dropped {
            return None;
        }
        let mut mine: Vec<&tessel_proto::task::TaskEvent> = self.goal.log().chain(&self.task_events).filter(|e| e.task_id == t.id && matches!(e.kind, Kind::Proof | Kind::SentBack | Kind::Approved | Kind::Changed)).collect();
        mine.sort_by_key(|e| e.id);
        let last = mine.last()?;
        if lane == Lane::Working {
            let proof = mine.iter().rev().find(|e| e.kind == Kind::Proof).map(|e| e.detail.as_str());
            let by = if last.detail.starts_with("sent back by the reviewer") { "Review" } else { "Check" };
            return (last.kind == Kind::SentBack).then(|| (format!("{by} found: {}", super::goal::sent_back(&last.detail, proof)), true));
        }
        let passed = mine.iter().any(|e| e.kind == Kind::Proof && e.detail.starts_with("proved: proven"));
        let said = match (passed, mine.iter().any(|e| e.kind == Kind::Approved)) {
            (true, true) => "Checked and reviewed",
            (true, false) => "Checks passed",
            (false, true) => "Reviewed",
            (false, false) => return None,
        };
        Some((said.to_owned(), false))
    }

    pub(crate) fn lane_card(&self, t: &Task, lane: Lane, led: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let id = t.id.clone();
        let agent = self.agent_of(t);
        let ask = (t.state == TaskState::Review && !led).then(|| sentence(&self.need_lead(t, false)));
        let line = match lane {
            Lane::Needs => None,
            _ if limit_wait(t).is_some() => limit_wait(t),
            _ => Some(self.goal_card_line(t)).filter(|l| !l.is_empty()),
        };
        self.card_shell(format!("goal-card-{}", t.id), t.title.clone(), &agent.key, agent.mood, agent.role, self.goal_card_time(t, now_ms()))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.stage_pick_now(Some(id.clone()));
                cx.notify();
            }))
            .children(self.proof_line(t, lane).map(|(said, bad)| div().id(SharedString::from(format!("goal-card-{}-proof", t.id))).test_support().w_full().line_clamp(4).text_ellipsis().set(Type::Subheadline).text_color(if bad { p.failed } else { p.secondary }).child(said.replace('`', ""))))
            .children(line.map(|l| div().w_full().line_clamp(4).text_ellipsis().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(l)))
            .children(ask.map(|a| div().w_full().line_clamp(5).text_ellipsis().set(Type::Subheadline).text_color(p.label).child(a)))
            .when(t.state == TaskState::Review && !led, |d| d.children(self.lane_answers(t, cx).map(|a| div().id(SharedString::from(format!("goal-card-{}-answers", t.id))).w_full().pt(theme::z(4.)).on_click(|_, _, cx| cx.stop_propagation()).child(a))))
            .into_any_element()
    }

    fn lane_answers(&self, t: &Task, cx: &mut Context<Self>) -> Option<AnyElement> {
        use theme::ButtonKind::{Ghost, Secondary};
        let p = self.palette.get();
        let open = self.answering().is_some_and(|x| x.id == t.id);
        let say = |label: &'static str| (label.to_owned(), format!("task-change-{}", t.id), None);
        let act = |label: &str, name: &str, a: TaskAct| (label.to_owned(), format!("task-{name}-{}", t.id), Some(a));
        let picks: Vec<(String, String, Option<TaskAct>)> = if !t.options.is_empty() {
            t.options.iter().enumerate().map(|(i, o)| act(&o.label, &format!("choose-{i}"), TaskAct::Choose { index: i })).collect()
        } else if stuck(t) || !self.problems(t).is_empty() {
            vec![if asks(t) || blocked(t) || t.changes.is_empty() { say("Answer") } else { say("Ask for changes") }]
        } else if asks(t) || (t.changes.is_empty() && t.shots.is_empty()) {
            if lacks(t) { vec![say("Answer")] } else { vec![say("Answer"), act("Let it decide", "decide", TaskAct::Decide)] }
        } else {
            vec![act("Merge", "land", TaskAct::Land), say("Ask for changes")]
        };
        let several = !t.options.is_empty();
        let picks: Vec<_> = picks.into_iter().filter(|(_, _, does)| !open || does.is_some()).collect();
        if picks.is_empty() {
            return None;
        }
        let rows: Vec<AnyElement> = picks
            .into_iter()
            .enumerate()
            .map(|(i, (label, id, does))| {
                let task = t.id.clone();
                theme::button(&p, SharedString::from(id), label, None, if i == 0 || several { Secondary } else { Ghost })
                    .w_full()
                    .justify_center()
                    .on_click(cx.listener(move |this, _, window, cx| match does.clone() {
                        Some(a) => this.act_task(&task, a, cx),
                        None => this.answer_task(&task, false, window, cx),
                    }))
                    .test_support()
                    .into_any_element()
            })
            .collect();
        Some(v_flex().w_full().gap(theme::z(6.)).children(rows).into_any_element())
    }

    pub(crate) fn rail_memory(&self, repo: &str, learned: Vec<String>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette.get();
        let book = self.board_rules.as_ref().filter(|(r, _)| r == repo).and_then(|(_, got)| got.as_ref()).and_then(|got| got.as_ref().ok());
        let mut kept = learned;
        if let Some(b) = book {
            kept.extend(b.knowledge.iter().map(|k| k.title.clone()));
            kept.extend(b.rules.iter().filter(|r| !r.builtin && !r.holdout).map(|r| r.title.clone()));
        }
        if kept.is_empty() {
            return None;
        }
        let over = kept.len() > MEMORY;
        let place = repo.to_owned();
        let side = over.then(|| {
            theme::button(&p, "work-rules", "Show all", None, theme::ButtonKind::Ghost)
                .h(theme::z(20.))
                .px(theme::z(6.))
                .mr(theme::z(-6.))
                .text_color(p.secondary)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.stage_pick_now(Some("rules".into()));
                    this.board_rules = None;
                    this.ask_team_rules(&format!("{TEAM}{place}"));
                    cx.notify();
                }))
                .test_support()
                .into_any_element()
        });
        let rows = kept.into_iter().take(MEMORY).map(|t| {
            h_flex()
                .w_full()
                .items_start()
                .gap(theme::z(8.))
                .child(div().flex_1().min_w_0().line_clamp(3).text_ellipsis().set(Type::Body).text_color(p.label).child(sentence(&t)))
                .into_any_element()
        });
        Some(rail_part(&p, "Memory", side, rows))
    }

    fn rail_goals(&self, goals: &[&Task], cx: &mut Context<Self>) -> Option<AnyElement> {
        if goals.is_empty() {
            return None;
        }
        let p = self.palette.get();
        let rows: Vec<AnyElement> = goals
            .iter()
            .map(|g| {
                let id = g.id.clone();
                let kids = self.plan_steps(g);
                let word = self.goal_state(g, &kids).0.name();
                let steps = kids.iter().filter(|k| k.state != TaskState::Dropped);
                let (all, done) = (steps.clone().count(), steps.filter(|k| Lane::of(k) == Lane::Done).count());
                v_flex()
                    .id(SharedString::from(format!("work-goal-{}", g.id)))
                    .test_support()
                    .aria_label(SharedString::from(g.title.clone()))
                    .w_full()
                    .gap(theme::z(2.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.stage_pick_now(Some(id.clone()));
                        cx.notify();
                    }))
                    .child(div().w_full().line_clamp(3).text_ellipsis().set(Type::Headline).text_color(p.label).child(g.title.clone()))
                    .child(div().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(if all == 0 { word.to_owned() } else { format!("{word} · {done} of {all}") }))
                    .into_any_element()
            })
            .collect();
        Some(rail_part(&p, if goals.len() == 1 { "Goal" } else { "Goals" }, None, rows))
    }

    pub(crate) fn team_page(&self, repo: &str, cx: &mut Context<Self>) -> AnyElement {
        let team = self.team_named(repo);
        let said = self.repo_said(repo);
        let beside = self.room_beside();
        let brief = if beside { None } else { self.conversation_brief(&said, cx) };
        let under = [brief, self.rail_goals(&team.goals, cx), self.rail_memory(repo, Vec::new(), cx)].into_iter().flatten().collect();
        let quiet = (team.tasks.is_empty() && team.chats.is_empty()).then(|| {
            let past: Vec<&Task> = self.tasks.iter().filter(|t| t.repo == repo && !t.walk && !self.is_goal(t) && t.state.finished()).collect();
            self.goal_tasks("Earlier", &past, cx).map(|x| super::task_page::pieces(&self.palette.get(), vec![x]).into_any_element()).unwrap_or_else(|| super::board::page_note(&self.palette.get(), "No tasks yet".into()))
        });
        let page = self.work_page("team-page", Work { under, kids: self.planners(&team).chain(team.tasks.iter().copied()).collect(), chats: team.chats.clone(), quiet }, cx);
        if !beside {
            return page;
        }
        let talk = self.conversation(repo, &said, None, cx);
        self.with_talk(page, talk)
    }
}

pub(crate) fn on_a_machine(t: &Task) -> bool {
    !t.state.finished() && (t.worker.is_some() || (t.session.is_some() && matches!(t.state, TaskState::Running | TaskState::Proving | TaskState::Landing | TaskState::Checking)))
}
