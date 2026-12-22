use super::board::{limit_wait, page_card};
use super::face::{Mood, face};
use super::goal::Lane;
use super::map::{Agent, TEAM, counts};
use super::stage::{asks, blocked, needs_split, stuck};
use super::*;
use gpui_kit::component::Icon;
use tessel_proto::task::{Task, TaskAct, TaskState};

pub(crate) const RAIL: f32 = 224.;
const RAIL_FROM: f32 = 980.;
const LANES_FROM: f32 = 860.;
const MEMORY: usize = 5;
const LISTED: usize = 9;

pub(crate) struct Work<'a> {
    pub head: AnyElement,
    pub rail: Vec<AnyElement>,
    pub kids: Vec<&'a Task>,
    pub machines: Vec<&'a Task>,
    pub below: Vec<AnyElement>,
}

pub(crate) fn rail_part(p: &Palette, title: &'static str, side: Option<AnyElement>, rows: impl IntoIterator<Item = AnyElement>) -> AnyElement {
    v_flex()
        .w_full()
        .min_w_0()
        .gap(theme::z(8.))
        .child(h_flex().w_full().h(theme::z(20.)).items_center().child(div().flex_1().set(Type::Subheadline).font_weight(FontWeight::MEDIUM).text_color(p.tertiary).child(title)).children(side))
        .children(rows)
        .into_any_element()
}

impl Shell {
    pub(crate) fn stage_size(&self) -> (f32, f32) {
        self.map_places.borrow().get("stage").map_or((1000., 700.), |b| (f32::from(b.size.width), f32::from(b.size.height)))
    }

    pub(crate) fn back_to(&self, id: &'static str, label: String, on: impl Fn(&mut Shell, &mut Context<Shell>) + 'static, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        h_flex()
            .child(
                theme::button(&p, id, label, Some("chevron-left"), theme::ButtonKind::Ghost)
                    .h(theme::z(26.))
                    .pl(theme::z(4.))
                    .pr(theme::z(10.))
                    .ml(theme::z(-6.))
                    .max_w(theme::z(360.))
                    .text_color(p.secondary)
                    .on_click(cx.listener(move |this, _, _, cx| on(this, cx)))
                    .test_support(),
            )
            .into_any_element()
    }

    pub(crate) fn work_page(&self, id: &'static str, work: Work<'_>, cx: &mut Context<Self>) -> AnyElement {
        let (w, h) = self.stage_size();
        let side = w >= f32::from(theme::z(RAIL_FROM));
        let Work { head, rail, kids, machines, below } = work;
        let more = !below.is_empty() || (!side && !rail.is_empty());
        let first = (h - if more { f32::from(theme::z(64.)) } else { 0. }).max(f32::from(theme::z(520.)));
        let main = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .gap(theme::z(20.))
            .when(!kids.is_empty(), |d| d.child(div().flex_1().min_h_0().w_full().child(self.lanes(&kids, cx))))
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
                    .h(px(first))
                    .flex_shrink_0()
                    .px(theme::z(40.))
                    .pt(theme::z(20.))
                    .pb(theme::z(24.))
                    .gap(theme::z(20.))
                    .child(head)
                    .child(
                        h_flex()
                            .w_full()
                            .flex_1()
                            .min_h_0()
                            .items_start()
                            .gap(theme::z(28.))
                            .when(!beside.is_empty(), |d| d.child(v_flex().id("work-rail").w(theme::z(RAIL)).flex_shrink_0().h_full().overflow_y_scroll().gap(theme::z(24.)).children(beside)))
                            .child(main),
                    ),
            )
            .when(!under.is_empty(), |d| d.child(h_flex().w_full().flex_shrink_0().flex_wrap().items_start().px(theme::z(40.)).pb(theme::z(28.)).gap(theme::z(28.)).children(under.into_iter().map(|r| div().flex_1().min_w(theme::z(RAIL)).child(r)))))
            .when(!below.is_empty(), |d| d.child(v_flex().w_full().flex_shrink_0().px(theme::z(40.)).pb(theme::z(48.)).gap(theme::z(24.)).children(below)))
            .into_any_element()
    }

    fn lanes(&self, kids: &[&Task], cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let (w, _) = self.stage_size();
        let all = w >= f32::from(theme::z(LANES_FROM));
        let mut row = h_flex().id("goal-board").test_support().size_full().items_stretch().gap(theme::z(10.));
        for lane in Lane::ALL {
            let mut mine: Vec<&Task> = kids.iter().copied().filter(|t| t.state != TaskState::Dropped && Lane::of(t) == lane).collect();
            if mine.is_empty() && !all && lane != Lane::Working {
                continue;
            }
            match lane {
                Lane::Done => mine.sort_by_key(|t| std::cmp::Reverse(self.goal_since(t))),
                _ => mine.sort_by_key(|t| (t.created_ms, t.id.clone())),
            }
            let hot = lane == Lane::Needs && !mine.is_empty();
            let ask = theme::needs(&p);
            row = row.child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .rounded(theme::z(theme::R_CARD))
                    .border_1()
                    .border_color(if hot { ask.opacity(0.45) } else { p.separator.opacity(0.5) })
                    .bg(if hot { ask.opacity(0.07) } else { p.fill.opacity(p.fill.a * 0.5) })
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .h(theme::z(38.))
                            .px(theme::z(12.))
                            .items_center()
                            .child(div().flex_1().min_w_0().truncate().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(if hot { ask } else { p.label }).child(lane.name()))
                            .child(div().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(mine.len().to_string())),
                    )
                    .child(
                        v_flex()
                            .id(SharedString::from(format!("goal-lane-{}", lane.id())))
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .px(theme::z(8.))
                            .pb(theme::z(8.))
                            .gap(theme::z(8.))
                            .children(mine.into_iter().map(|t| self.lane_card(t, lane, cx))),
                    ),
            );
        }
        row.into_any_element()
    }

    fn lane_card(&self, t: &Task, lane: Lane, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let id = t.id.clone();
        let agent = self.agent_of(t);
        let ask = (t.state == TaskState::Review).then(|| sentence(&needs_split(t.ask.as_deref().unwrap_or("It waits for you")).0));
        let line = match lane {
            Lane::Needs => None,
            _ if limit_wait(t).is_some() => limit_wait(t),
            _ => Some(self.goal_card_line(t, now_ms())),
        };
        v_flex()
            .id(SharedString::from(format!("goal-card-{}", t.id)))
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
            .on_click(cx.listener(move |this, _, _, cx| {
                this.stage_pick_now(Some(id.clone()));
                cx.notify();
            }))
            .child(div().w_full().line_clamp(3).text_ellipsis().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child(t.title.clone()))
            .child(
                h_flex()
                    .w_full()
                    .gap(theme::z(6.))
                    .items_center()
                    .child(face(&agent.key, theme::z(16.), agent.mood, &p))
                    .child(div().flex_1().min_w_0().truncate().set(Type::Subheadline).text_color(p.secondary).child(agent.role)),
            )
            .children(line.map(|l| div().w_full().line_clamp(2).text_ellipsis().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(l)))
            .children(ask.map(|a| div().w_full().line_clamp(5).text_ellipsis().set(Type::Subheadline).text_color(p.label).child(a)))
            .when(t.state == TaskState::Review, |d| d.children(self.lane_answers(t, cx).map(|a| div().id(SharedString::from(format!("goal-card-{}-answers", t.id))).w_full().pt(theme::z(4.)).on_click(|_, _, cx| cx.stop_propagation()).child(a))))
            .into_any_element()
    }

    fn lane_answers(&self, t: &Task, cx: &mut Context<Self>) -> Option<AnyElement> {
        use theme::ButtonKind::{Primary, Secondary};
        let p = self.palette.get();
        let say = |label: &'static str| (label.to_owned(), format!("task-change-{}", t.id), None);
        let act = |label: &str, name: &str, a: TaskAct| (label.to_owned(), format!("task-{name}-{}", t.id), Some(a));
        let picks: Vec<(String, String, Option<TaskAct>)> = if !t.options.is_empty() {
            t.options.iter().enumerate().map(|(i, o)| act(&o.label, &format!("choose-{i}"), TaskAct::Choose { index: i })).collect()
        } else if stuck(t) || !self.problems(t).is_empty() {
            vec![if asks(t) || blocked(t) || t.changes.is_empty() { say("Answer") } else { say("Ask for changes") }]
        } else if asks(t) || (t.changes.is_empty() && t.shots.is_empty()) {
            vec![say("Answer"), act("Let it decide", "decide", TaskAct::Decide)]
        } else {
            vec![act("Land", "land", TaskAct::Land), say("Ask for changes")]
        };
        let rows: Vec<AnyElement> = picks
            .into_iter()
            .enumerate()
            .map(|(i, (label, id, does))| {
                let task = t.id.clone();
                theme::button(&p, SharedString::from(id), label, None, if i == 0 { Primary } else { Secondary })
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
        let mut here: Vec<&Agent> = agents.iter().filter(|a| matches!(a.mood, Mood::Working | Mood::Needs)).collect();
        here.sort_by_key(|a| a.mood != Mood::Needs);
        if here.is_empty() {
            return None;
        }
        let over = here.len().saturating_sub(LISTED);
        let mut rows: Vec<AnyElement> = here
            .into_iter()
            .take(LISTED)
            .map(|a| {
                let opens = a.opens.clone();
                let asks = a.mood == Mood::Needs;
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
                            .child(div().truncate().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(if asks { theme::needs(&p) } else { p.label }).child(if a.role == "Chat" { a.on.clone() } else { a.role.clone() }))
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
                let (word, _, _) = self.goal_state(g, &kids);
                let steps = kids.iter().filter(|k| !k.walk && k.state != TaskState::Dropped);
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
        let p = self.palette.get();
        self.goal_watching();
        let team = self.team_named(repo);
        let agents = self.team_agents(&team);
        let name = super::projects::folder_name(repo);
        let working = agents.iter().filter(|a| a.mood == Mood::Working).count();
        let asking = agents.iter().filter(|a| a.mood == Mood::Needs).count();
        let place = repo.to_owned();
        let head = v_flex()
            .w_full()
            .flex_shrink_0()
            .gap(theme::z(6.))
            .child(self.back_to("work-back", "Map".into(), |this, cx| this.zoom_out(cx), cx))
            .child(
                h_flex()
                    .w_full()
                    .gap(theme::z(12.))
                    .items_center()
                    .child(super::avatar::letter(&name, f32::from(theme::z(28.)), f32::from(theme::z(7.)), &p))
                    .child(div().min_w_0().truncate().set(Type::Title).text_color(p.label).child(name))
                    .child(counts(working, asking, &p))
                    .child(div().flex_1())
                    .child(
                        theme::button(&p, "work-new", "New task", Some("plus"), theme::ButtonKind::Secondary)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.board_project = Some(place.clone());
                                this.board_issues = None;
                                this.stage_pick_now(Some("new".into()));
                                cx.notify();
                            }))
                            .test_support(),
                    ),
            )
            .into_any_element();
        let rail = [self.rail_goals(&team.goals, cx), self.rail_agents(&agents, cx), self.rail_memory(repo, Vec::new(), cx)].into_iter().flatten().collect();
        let below = self.team_chats(&team, &agents, cx).into_iter().collect();
        self.work_page("team-page", Work { head, rail, kids: team.tasks.clone(), machines: self.team_machines(&team), below }, cx)
    }

    fn team_chats(&self, team: &super::map::Team<'_>, agents: &[Agent], cx: &mut Context<Self>) -> Option<AnyElement> {
        if team.chats.is_empty() {
            return None;
        }
        let p = self.palette.get();
        let mut list = page_card(&p);
        for (i, a) in agents.iter().filter(|a| matches!(a.opens, super::map::Opens::Chat(_))).enumerate() {
            let opens = a.opens.clone();
            list = list.child(
                super::board::page_row(&p, i)
                    .id(SharedString::from(format!("work-chat-{}", a.key)))
                    .test_support()
                    .items_center()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.open_agent(opens.clone(), cx)))
                    .child(face(&a.key, theme::z(20.), a.mood, &p))
                    .child(div().flex_1().min_w_0().truncate().set(Type::Body).text_color(p.label).child(a.on.clone()))
                    .child(div().flex_shrink_0().max_w(theme::z(320.)).truncate().set(Type::Subheadline).text_color(if a.mood == Mood::Needs { theme::needs(&p) } else { p.secondary }).child(a.doing.clone())),
            );
        }
        Some(super::goal::section(&p, "Chats", None, list).into_any_element())
    }

    pub(crate) fn team_machines<'a>(&self, team: &super::map::Team<'a>) -> Vec<&'a Task> {
        team.goals.iter().chain(team.tasks.iter()).copied().filter(|t| on_a_machine(t)).collect()
    }
}

pub(crate) fn on_a_machine(t: &Task) -> bool {
    !t.state.finished() && (t.worker.is_some() || (t.session.is_some() && matches!(t.state, TaskState::Running | TaskState::Proving | TaskState::Landing | TaskState::Checking)))
}
