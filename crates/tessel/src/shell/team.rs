use super::board::limit_wait;
use super::face::{Mood, face};
use super::goal::Lane;
use super::map::{Agent, TEAM, counts};
use super::stage::{asks, blocked, lacks, stuck};
use super::*;
use gpui_kit::component::Icon;
use tessel_proto::task::{Task, TaskAct, TaskState};

pub(crate) const RAIL: f32 = 224.;
const RAIL_FROM: f32 = 980.;
const LANES_H: f32 = 240.;
const LONG_WORD: usize = 14;
const CARDS: usize = 5;
const DONE: usize = 4;
const MEMORY: usize = 5;
const LISTED: usize = 9;

pub(crate) struct Work<'a> {
    pub head: Option<AnyElement>,
    pub rail: Vec<AnyElement>,
    pub kids: Vec<&'a Task>,
    pub chats: Vec<&'a SessionSummary>,
    pub machines: Vec<&'a Task>,
    pub quiet: Option<AnyElement>,
    pub below: Vec<AnyElement>,
}

pub(crate) fn rail_part(p: &Palette, title: &'static str, side: Option<AnyElement>, rows: impl IntoIterator<Item = AnyElement>) -> AnyElement {
    v_flex()
        .w_full()
        .min_w_0()
        .gap(theme::z(8.))
        .child(h_flex().w_full().h(theme::z(20.)).items_center().child(super::frame::heading(p, title).flex_1()).children(side))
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
    pub(crate) fn stage_size(&self) -> (f32, f32) {
        self.map_places.borrow().get("stage").map_or((1000., 700.), |b| (f32::from(b.size.width), f32::from(b.size.height)))
    }

    pub(crate) fn work_page(&self, id: &'static str, work: Work<'_>, cx: &mut Context<Self>) -> AnyElement {
        let (w, _) = self.stage_size();
        let side = w >= f32::from(theme::z(RAIL_FROM));
        let Work { head, rail, kids, chats, machines, quiet, below } = work;
        let main = v_flex()
            .flex_1()
            .min_w_0()
            .gap(theme::z(24.))
            .when(!kids.is_empty() || !chats.is_empty(), |d| d.child(self.lanes(&kids, &chats, cx)))
            .children(quiet)
            .children(self.computers(&machines, cx));
        let (beside, under) = if side { (rail, Vec::new()) } else { (Vec::new(), rail) };
        v_flex()
            .id(id)
            .test_support()
            .size_full()
            .min_w_0()
            .overflow_x_hidden()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .w_full()
                    .flex_shrink_0()
                    .px(theme::z(super::frame::GUTTER))
                    .pt(theme::z(20.))
                    .pb(theme::z(24.))
                    .gap(theme::z(20.))
                    .children(head)
                    .child(
                        h_flex()
                            .w_full()
                            .items_start()
                            .gap(theme::z(28.))
                            .when(!beside.is_empty(), |d| d.child(v_flex().id("work-rail").w(theme::z(RAIL)).flex_shrink_0().gap(theme::z(24.)).children(beside)))
                            .child(main),
                    ),
            )
            .when(!under.is_empty(), |d| d.child(h_flex().w_full().flex_shrink_0().flex_wrap().items_start().px(theme::z(super::frame::GUTTER)).pb(theme::z(28.)).gap(theme::z(28.)).children(under.into_iter().map(|r| div().flex_1().min_w(theme::z(RAIL)).child(r)))))
            .when(!below.is_empty(), |d| d.child(v_flex().w_full().flex_shrink_0().px(theme::z(super::frame::GUTTER)).pb(theme::z(48.)).gap(theme::z(24.)).children(below)))
            .into_any_element()
    }

    fn lanes(&self, kids: &[&Task], chats: &[&SessionSummary], cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let mut row = h_flex().id("goal-board").test_support().w_full().min_h(theme::z(LANES_H)).items_stretch().gap(theme::z(10.));
        for lane in Lane::ALL {
            let mut mine: Vec<&Task> = kids.iter().copied().filter(|t| t.state != TaskState::Dropped && Lane::of(t) == lane).collect();
            let talks: Vec<&SessionSummary> = chats.iter().copied().filter(|s| self.chat_lane(s) == lane).collect();
            if mine.is_empty() && talks.is_empty() {
                continue;
            }
            match lane {
                Lane::Done => mine.sort_by_key(|t| std::cmp::Reverse(self.goal_since(t))),
                _ => mine.sort_by_key(|t| (t.created_ms, t.id.clone())),
            }
            let hot = lane == Lane::Needs;
            let total = mine.len() + talks.len();
            let key = format!("goal-lane-{}", lane.id());
            let open = self.stage_open.contains(&key);
            let most = if lane == Lane::Done { DONE } else { CARDS };
            let long = !hot && total > most + 1;
            let shown = if long && !open { most } else { usize::MAX };
            let mut cards: Vec<AnyElement> = mine.into_iter().take(shown).map(|t| self.lane_card(t, lane, cx)).collect();
            for s in talks.into_iter().take(shown.saturating_sub(cards.len())) {
                cards.push(self.chat_card(s, lane, cx));
            }
            let ask = theme::needs(&p);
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
                            .child(super::frame::mark(lane.mark(), false, &p))
                            .child(div().flex_1().min_w_0().truncate().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child(lane.name()))
                            .child(div().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(total.to_string())),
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
        row.into_any_element()
    }

    fn chat_lane(&self, s: &SessionSummary) -> Lane {
        use super::frame::Mark;
        match self.chat_mark(s) {
            Mark::Needs => Lane::Needs,
            Mark::Working => Lane::Working,
            Mark::Snoozed => Lane::Todo,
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
            .child(div().w_full().line_clamp(4).text_ellipsis().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child(breakable(&title)))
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
        let p = self.palette.get();
        let id = s.id;
        let (mood, line) = match lane {
            Lane::Needs => (Mood::Needs, s.activity.clone().filter(|_| s.asking.is_some()).or_else(|| s.attention.as_ref().and_then(|a| a.note.clone()))),
            Lane::Working => (Mood::Working, s.activity.as_deref().map(sentence)),
            Lane::Todo => (Mood::Waiting, Some("Snoozed".to_owned())),
            _ => (Mood::Done, None),
        };
        self.card_shell(format!("work-chat-{id}"), s.goal.clone(), &id.to_string(), mood, "Chat".into(), matches!(lane, Lane::Working | Lane::Done).then(|| super::stage::age_of(s.updated_ms, now_ms())))
            .on_click(cx.listener(move |this, _, _, cx| this.open_agent(super::map::Opens::Chat(id), cx)))
            .children(line.map(|l| div().w_full().line_clamp(5).text_ellipsis().set(Type::Subheadline).text_color(if lane == Lane::Needs { p.label } else { p.secondary }).child(l.replace('`', ""))))
            .when(s.asking.is_some(), |d| {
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

    pub(crate) fn lane_card(&self, t: &Task, lane: Lane, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let id = t.id.clone();
        let agent = self.agent_of(t);
        let ask = (t.state == TaskState::Review).then(|| sentence(&self.need_lead(t, false)));
        let line = match lane {
            Lane::Needs => None,
            _ if limit_wait(t).is_some() => limit_wait(t),
            _ => Some(self.goal_card_line(t, now_ms())).filter(|l| !l.is_empty()),
        };
        self.card_shell(format!("goal-card-{}", t.id), t.title.clone(), &agent.key, agent.mood, agent.role, self.goal_card_time(t, now_ms()))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.stage_pick_now(Some(id.clone()));
                cx.notify();
            }))
            .children(line.map(|l| div().w_full().line_clamp(2).text_ellipsis().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(l)))
            .children(ask.map(|a| div().w_full().line_clamp(5).text_ellipsis().set(Type::Subheadline).text_color(p.label).child(a)))
            .when(t.state == TaskState::Review, |d| d.children(self.lane_answers(t, cx).map(|a| div().id(SharedString::from(format!("goal-card-{}-answers", t.id))).w_full().pt(theme::z(4.)).on_click(|_, _, cx| cx.stop_propagation()).child(a))))
            .into_any_element()
    }

    fn lane_answers(&self, t: &Task, cx: &mut Context<Self>) -> Option<AnyElement> {
        use theme::ButtonKind::{Ghost, Secondary};
        let p = self.palette.get();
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

    pub(crate) fn rail_agents(&self, agents: &[Agent], cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette.get();
        let here: Vec<&Agent> = agents.iter().filter(|a| a.mood == Mood::Working).collect();
        if here.is_empty() {
            return None;
        }
        let over = here.len().saturating_sub(LISTED);
        let mut rows: Vec<AnyElement> = here
            .into_iter()
            .take(LISTED)
            .map(|a| {
                let opens = a.opens.clone();
                h_flex()
                    .id(SharedString::from(format!("agent-{}", a.key)))
                    .test_support()
                    .aria_label(SharedString::from(format!("{}, {}", a.role, a.doing)))
                    .w_full()
                    .py(theme::z(4.))
                    .gap(theme::z(10.))
                    .items_center()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.open_agent(opens.clone(), cx)))
                    .child(face(&a.key, theme::z(26.), a.mood, &p))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child(a.role.clone()))
                            .child(div().truncate().set(Type::Subheadline).text_color(p.secondary).child(a.doing.clone())),
                    )
                    .into_any_element()
            })
            .collect();
        if over > 0 {
            rows.push(div().set(Type::Subheadline).text_color(p.secondary).child(format!("{over} more")).into_any_element());
        }
        Some(rail_part(&p, "Working here", None, rows))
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
                .child(div().h(theme::z(18.)).flex().items_center().child(Icon::empty().path("icons/check.svg").size(theme::z(12.)).flex_shrink_0().text_color(p.tertiary)))
                .child(div().flex_1().min_w_0().line_clamp(2).text_ellipsis().set(Type::Body).text_color(p.label).child(sentence(&t)))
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

    pub(crate) fn team_counts(&self, repo: &str) -> AnyElement {
        let agents = self.team_agents(&self.team_named(repo));
        let of = |m: Mood| agents.iter().filter(|a| a.mood == m).count();
        counts(of(Mood::Working), of(Mood::Needs), &self.palette.get()).into_any_element()
    }

    pub(crate) fn team_page(&self, repo: &str, cx: &mut Context<Self>) -> AnyElement {
        self.goal_watching();
        let team = self.team_named(repo);
        let agents = self.team_agents(&team);
        let rail = [self.rail_goals(&team.goals, cx), self.rail_agents(&agents, cx), self.rail_memory(repo, Vec::new(), cx)].into_iter().flatten().collect();
        let quiet = (team.tasks.is_empty() && team.chats.is_empty()).then(|| {
            let past: Vec<&Task> = self.tasks.iter().filter(|t| t.repo == repo && !t.walk && !self.is_goal(t) && t.state.finished()).collect();
            self.goal_tasks("Earlier", &past, cx).unwrap_or_else(|| super::board::page_note(&self.palette.get(), "No tasks yet".into()))
        });
        self.work_page("team-page", Work { head: None, rail, kids: team.tasks.clone(), chats: team.chats.clone(), machines: self.team_machines(&team), quiet, below: Vec::new() }, cx)
    }

    pub(crate) fn team_machines<'a>(&self, team: &super::map::Team<'a>) -> Vec<&'a Task> {
        team.goals.iter().chain(team.tasks.iter()).copied().filter(|t| on_a_machine(t)).collect()
    }
}

pub(crate) fn on_a_machine(t: &Task) -> bool {
    !t.state.finished() && (t.worker.is_some() || (t.session.is_some() && matches!(t.state, TaskState::Running | TaskState::Proving | TaskState::Landing | TaskState::Checking)))
}
