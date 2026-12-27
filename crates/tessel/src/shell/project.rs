use super::board::{page_card, page_note, small_button};
use super::frame::{Mark, Thing};
use super::goal::Lane;
use super::agents::TEAM;
use super::stage::Focus;
use super::*;
use gpui_kit::component::Icon;
use tessel_proto::Request;
use tessel_proto::task::{Task, TaskAct, TaskState};

const GOAL_H: f32 = 34.;
const ASKS_H: f32 = 42.;
const DONE_ROWS: usize = 8;
pub(crate) const STAYS_MS: u64 = 3 * 86_400_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Tab {
    #[default]
    Board,
    Issues,
    Rules,
}

impl Tab {
    const ALL: [Tab; 3] = [Tab::Board, Tab::Issues, Tab::Rules];

    fn name(self) -> &'static str {
        match self {
            Tab::Board => "Board",
            Tab::Issues => "Issues",
            Tab::Rules => "Rules",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Tab::Board => "project-tab-board",
            Tab::Issues => "project-tab-issues",
            Tab::Rules => "project-tab-rules",
        }
    }
}

#[derive(Clone)]
pub(crate) enum Gone {
    Task(String),
    Chat(SessionId),
}

pub(crate) fn on_the_board(t: &Task, now: u64) -> bool {
    !t.cleared && t.state != TaskState::Dropped && (!t.state.finished() || now.saturating_sub(t.updated_ms) < STAYS_MS)
}

impl Shell {
    pub(crate) fn about_here(&self) -> Option<String> {
        match self.stage_focus() {
            Focus::Team(repo) => Some(format!("{TEAM}{repo}")),
            Focus::Task(t) => Some(format!("{TEAM}{}", t.repo)),
            Focus::Room(t) => Some(format!("{}{}", super::teams::CREW, t.id)),
            _ => None,
        }
    }

    pub(crate) fn repo_here(&self) -> Option<String> {
        let all = self.board_projects();
        let here = match self.stage_focus() {
            Focus::Team(repo) => Some(repo.to_owned()),
            Focus::Task(t) => Some(t.repo.clone()),
            _ => self.model.open_summary().map(|s| super::agents::chat_repo(s).to_owned()).or_else(|| self.new_folder()),
        };
        here.filter(|r| all.contains(r)).or_else(|| all.first().cloned())
    }

    pub(crate) fn tab_of(&self, repo: &str) -> Tab {
        if self.project_tab.0 == repo { self.project_tab.1 } else { Tab::Board }
    }

    pub(crate) fn open_project(&mut self, repo: &str, tab: Tab, cx: &mut Context<Self>) {
        self.project_tab = (repo.to_owned(), tab);
        self.stage_pick_now(Some(format!("{TEAM}{repo}")));
        match tab {
            Tab::Board => {}
            Tab::Issues => self.ask_issues(repo),
            Tab::Rules => self.ask_rules(repo),
        }
        cx.notify();
    }

    pub(crate) fn put_away(&mut self, gone: Vec<Gone>, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let open = self.model.open.as_ref().map(|o| o.id).filter(|_| !self.show_new);
        self.can_undo(gone.clone(), open);
        for x in gone {
            match x {
                Gone::Task(id) => self.act_task(&id, TaskAct::Clear, cx),
                Gone::Chat(id) => self.archive(id, true),
            }
        }
        cx.notify();
    }

    pub(crate) fn away_icon(&self, id: String, gone: Gone, cx: &mut Context<Self>) -> AnyElement {
        self.small_act(id, "archive", "Archive", move |this, cx| this.put_away(vec![gone.clone()], cx), cx)
    }

    pub(crate) fn back_icon(&self, task: &str, cx: &mut Context<Self>) -> AnyElement {
        let id = task.to_owned();
        self.small_act(format!("board-row-{task}-back"), "archive-restore", "Restore", move |this, cx| this.act_task(&id, TaskAct::Restore, cx), cx)
    }

    fn small_act(&self, id: String, icon: &'static str, name: &'static str, on: impl Fn(&mut Shell, &mut Context<Shell>) + 'static, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        h_flex()
            .id(SharedString::from(id))
            .test_support()
            .aria_label(name)
            .size(theme::z(22.))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded(theme::z(theme::R_TILE))
            .text_color(p.secondary)
            .cursor_pointer()
            .hover(|d| d.bg(p.hover).text_color(p.label))
            .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(name).build(w, cx))
            .on_click(cx.listener(move |this, _, _, cx| on(this, cx)))
            .child(Icon::empty().path(format!("icons/{icon}.svg")).size(theme::z(13.)))
            .into_any_element()
    }

    pub(crate) fn away_all(&self, id: &'static str, gone: Vec<Gone>, tight: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette.get();
        (gone.len() > 1).then(|| {
            theme::button(&p, id, if tight { "" } else { "Archive all" }, tight.then_some("archive"), theme::ButtonKind::Ghost)
                .aria_label("Archive all")
                .when(tight, |b| b.tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new("Archive all").build(w, cx)))
                .h(theme::z(24.))
                .px(theme::z(8.))
                .mr(theme::z(-8.))
                .text_color(p.secondary)
                .on_click(cx.listener(move |this, _, _, cx| this.put_away(gone.clone(), cx)))
                .test_support()
                .into_any_element()
        })
    }

    fn project_tabs(&self, repo: &str, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let on = self.tab_of(repo);
        let issues = self.board_issues.as_ref().filter(|(r, _)| r == repo).and_then(|(_, got)| got.as_ref().ok()).map(Vec::len).filter(|n| *n > 0);
        h_flex()
            .w_full()
            .flex_shrink_0()
            .px(theme::z(super::frame::GUTTER))
            .gap(theme::z(20.))
            .border_b_1()
            .border_color(p.separator)
            .children(Tab::ALL.into_iter().map(|t| {
                let repo = repo.to_owned();
                let side = (t == Tab::Issues).then(|| issues.map(|n| n.to_string())).flatten();
                super::task_page::detail_tab(&p, t.id(), t.name(), side, t == on).on_click(cx.listener(move |this, _, _, cx| this.open_project(&repo, t, cx)))
            }))
            .into_any_element()
    }

    fn goal_lines(&self, goals: &[&Task], cx: &mut Context<Self>) -> Option<AnyElement> {
        if goals.is_empty() {
            return None;
        }
        let p = self.palette.get();
        let quiet = |text: String| div().flex_shrink_0().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(text);
        let rows: Vec<AnyElement> = goals
            .iter()
            .enumerate()
            .map(|(i, g)| {
                let id = g.id.clone();
                let kids = self.plan_steps(g);
                let state = self.goal_state(g, &kids).0;
                let steps = kids.iter().filter(|k| k.state != TaskState::Dropped);
                let (all, done) = (steps.clone().count(), steps.filter(|k| Lane::of(k) == Lane::Done).count());
                let asks = self.wants_you(g);
                let said = if !asks { String::new() } else if self.plan_stalled(g) { self.doing(g) } else { self.need_lead(g, false) };
                h_flex()
                    .id(SharedString::from(format!("project-goal-{}", g.id)))
                    .test_support()
                    .aria_label(SharedString::from(g.title.clone()))
                    .w_full()
                    .h(theme::z(if asks { ASKS_H } else { GOAL_H }))
                    .gap(theme::z(10.))
                    .items_center()
                    .when(i > 0, |d| d.border_t_1().border_color(p.separator))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.open_task(id.clone(), cx)))
                    .child(self.mark_for(g))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(theme::z(10.))
                            .child(div().flex_shrink(1.0).min_w(theme::z(120.)).truncate().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child(g.title.clone()))
                            .when(!said.is_empty(), |d| d.child(div().flex_shrink(4.0).min_w_0().truncate().set(Type::Subheadline).text_color(p.secondary).child(said))),
                    )
                    .when(all > 0 && !g.state.finished(), |d| d.child(quiet(format!("{done} of {all} done"))))
                    .map(|d| if asks { d.child(self.need_act(&super::frame::Thing::Task(g), "project", false, cx)) } else { d.child(quiet(state.name().to_owned()).when(state == Mark::Needs, |d| d.text_color(theme::needs(&p)))) })
                    .children(g.state.finished().then(|| self.away_icon(format!("project-goal-{}-away", g.id), Gone::Task(g.id.clone()), cx)))
                    .into_any_element()
            })
            .collect();
        Some(page_card(&p).id("project-goals").test_support().children(rows).into_any_element())
    }

    pub(super) fn done_list(&self, mut done: Vec<Thing<'_>>, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        done.sort_by_cached_key(|x| match x {
            Thing::Chat(s) => super::frame::newest(super::frame::chat_since(s), s.created_ms, s.id.to_string()),
            Thing::Task(t) => super::frame::newest(self.goal_since(t), t.created_ms, &t.id),
            Thing::Team(t) => super::frame::newest(0, 0, &t.id),
        });
        let away = self.away_all("lane-archive-all", done.iter().filter_map(|x| self.can_go(x)).collect(), false, cx);
        let (key, over) = ("done-list", done.len().saturating_sub(DONE_ROWS));
        let open = self.stage_open.contains(key);
        let mut rows: Vec<AnyElement> = done
            .into_iter()
            .take(if open || over < 2 { usize::MAX } else { DONE_ROWS })
            .enumerate()
            .filter_map(|(i, x)| {
                let (id, title, who, mood, at, opens) = match x {
                    Thing::Task(t) => {
                        let agent = self.agent_of(t);
                        (format!("goal-card-{}", t.id), t.title.clone(), agent.key, agent.mood, self.goal_card_time(t, now_ms()), super::agents::Opens::Task(t.id.clone()))
                    }
                    Thing::Chat(s) => (format!("work-chat-{}", s.id), self.chat_title(s), self.chat_who(s).0, super::face::Mood::Done, Some(super::stage::age_of(super::frame::chat_since(s), now_ms())), super::agents::Opens::Chat(s.id)),
                    Thing::Team(_) => return None,
                };
                let failed = matches!(&x, Thing::Chat(s) if self.crew_of_chat(s).is_some_and(|t| self.chat_job(t, s, self.chat_mark(s)).mark == Mark::Failed));
                let gone = self.can_go(&x).map(|g| self.away_icon(format!("{id}-away"), g, cx));
                Some(
                    h_flex()
                        .id(SharedString::from(id))
                        .test_support()
                        .aria_label(SharedString::from(title.clone()))
                        .w_full()
                        .h(theme::z(GOAL_H))
                        .gap(theme::z(10.))
                        .items_center()
                        .when(i > 0, |d| d.border_t_1().border_color(p.separator))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| this.open_agent(opens.clone(), cx)))
                        .child(super::face::face(&who, theme::z(18.), mood, &p))
                        .child(div().flex_1().min_w_0().truncate().set(Type::Body).text_color(p.label).child(title))
                        .when(failed, |d| d.child(div().flex_shrink_0().set(Type::Subheadline).text_color(p.failed).child(Mark::Failed.name())))
                        .children(at.map(|at| super::frame::time(&p, at)))
                        .children(gone)
                        .into_any_element(),
                )
            })
            .collect();
        if over >= 2 {
            rows.push(self.goal_more(key.into(), open, format!("Show {over} more"), "Show fewer", cx));
        }
        super::team::rail_part(&p, "Done", away, [page_card(&p).children(rows).into_any_element()])
    }

    fn project_board(&self, repo: &str, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let team = self.team_named(repo);
        let over = |g: &str| self.tasks.iter().any(|t| t.id == g && t.state.finished());
        let kids: Vec<&Task> = team.tasks.iter().copied().filter(|t| !t.state.finished() || !t.parent.as_deref().is_some_and(over)).collect();
        let goals = self.goal_lines(&team.goals, cx);
        let empty = kids.is_empty() && goals.is_none();
        let board = (!kids.is_empty()).then(|| if kids.iter().all(|t| self.mark_of(t) == Mark::Done) { self.done_list(kids.iter().copied().map(Thing::Task).collect(), cx) } else { self.lanes(&kids, &[], None, false, cx) });
        let page = v_flex().w_full().px(theme::z(super::frame::GUTTER)).pt(theme::z(16.)).pb(theme::z(48.)).gap(theme::z(16.)).children(goals).children(board);
        if !empty {
            return page.into_any_element();
        }
        let past: Vec<&Task> = self.tasks.iter().filter(|t| t.repo == repo && !t.cleared && !t.walk && !self.is_goal(t) && t.state.finished()).collect();
        let had = self.tasks.iter().any(|t| t.repo == repo);
        let earlier = self.goal_tasks("Earlier", &past, cx).map(|x| super::task_page::pieces(&p, vec![x]).into_any_element());
        page.child(earlier.unwrap_or_else(|| page_note(&p, if had { "Nothing on the board" } else { "No tasks yet" }.into()))).into_any_element()
    }

    fn checkup_line(&self, repo: &str, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let name = super::projects::folder_name(repo);
        let checking = self.checkup.as_ref().filter(|(r, _)| *r == repo).map(|(_, got)| got.clone());
        let (line, action) = match &checking {
            Some(None) => (format!("Looking through {name} for bugs and rough edges"), None),
            Some(Some(Ok(0))) => (format!("Looked through {name} and found nothing to fix"), Some("Look again")),
            Some(Some(Ok(n))) => (format!("Looked through {name} and filed {}", super::agents::plural(*n, "task")), Some("Look again")),
            Some(Some(Err(e))) => (e.clone(), Some("Try again")),
            None => ("Look for bugs and rough edges".to_owned(), Some("Look")),
        };
        let r = repo.to_owned();
        super::frame::line(&p, "project-checkup")
            .child(super::frame::lead(super::frame::glyph(&p, "search")))
            .child(div().flex_1().min_w_0().truncate().set(Type::Body).text_color(if matches!(checking, Some(Some(Err(_)))) { p.failed } else { p.label }).child(line))
            .when(matches!(checking, Some(None)), |d| d.child(super::live_dot(p.info, &p)))
            .when_some(action, |d, a| {
                d.child(small_button(&p, "project-checkup-go", a, cx.listener(move |this, _, _, cx| {
                    this.checkup = Some((r.clone(), None));
                    this.cmd(Cmd::Ask { tag: "checkup", req: Request::Checkup { repo: r.clone() } });
                    cx.notify();
                })))
            })
            .into_any_element()
    }

    pub(crate) fn project_page(&self, repo: &str, cx: &mut Context<Self>) -> AnyElement {
        let tab = self.tab_of(repo);
        let body = match tab {
            Tab::Board => self.project_board(repo, cx),
            Tab::Issues => v_flex().w_full().child(self.checkup_line(repo, cx)).child(self.issues_tab(repo, cx)).into_any_element(),
            Tab::Rules => self.rules_tab(repo, cx),
        };
        v_flex()
            .id("project-page")
            .test_support()
            .size_full()
            .child(self.project_tabs(repo, cx))
            .child(div().id(SharedString::from(format!("project-scroll-{}", tab.id()))).flex_1().min_h_0().w_full().overflow_x_hidden().overflow_y_scroll().child(body))
            .into_any_element()
    }
}
