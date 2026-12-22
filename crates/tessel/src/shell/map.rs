use super::board::limit_wait;
use super::face::{Mood, face};
use super::goal::{Lane, days_apart};
use super::*;
use gpui_kit::component::Icon;
use std::cell::RefCell;
use tessel_proto::SessionSummary;
use tessel_proto::task::{Task, TaskState};
use tessel_proto::{Request, RunState};

const CARD: f32 = 232.;
const CARD_MOST: f32 = 320.;
const GAP: f32 = 16.;
const LINK: f32 = 16.;
const FACES: usize = 7;
const GOALS: usize = 3;
pub(crate) const TEAM: &str = "team:";

#[derive(Clone, Debug)]
pub(crate) enum Opens {
    Task(String),
    Chat(SessionId),
}

#[derive(Clone, Debug)]
pub(crate) struct Agent {
    pub key: String,
    pub role: String,
    pub on: String,
    pub doing: String,
    pub mood: Mood,
    pub opens: Opens,
    pub at_ms: u64,
}

pub(crate) struct Team<'a> {
    pub repo: String,
    pub goals: Vec<&'a Task>,
    pub tasks: Vec<&'a Task>,
    pub chats: Vec<&'a SessionSummary>,
}

pub(crate) struct Zoom {
    pub pick: String,
    pub from: Bounds<Pixels>,
    pub way: crate::motion::Spring,
}

pub(crate) type Places = Rc<RefCell<HashMap<String, Bounds<Pixels>>>>;

fn asks_you(s: &SessionSummary) -> bool {
    s.asking.is_some() || super::now::told_you(s)
}

fn plural(n: usize, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
}

pub(crate) fn placed(places: Places, key: String) -> impl IntoElement {
    canvas(
        move |b, _, _| {
            places.borrow_mut().insert(key, b);
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

impl Shell {
    pub(crate) fn team_named(&self, repo: &str) -> Team<'_> {
        let now = now_ms();
        let today = |t: &Task| days_apart(t.updated_ms, now) == 0;
        let mine: Vec<&Task> = self.tasks.iter().filter(|t| t.repo == repo && !t.cleared && t.state != TaskState::Dropped).collect();
        let going = |id: &str| self.tasks.iter().any(|g| g.id == id && !g.state.finished());
        let mut goals: Vec<&Task> = mine.iter().copied().filter(|t| self.is_goal(t) && (!t.state.finished() || today(t))).collect();
        goals.sort_by_key(|t| (t.state.finished(), t.created_ms));
        let mut tasks: Vec<&Task> = mine.iter().copied().filter(|t| !self.is_goal(t) && (!t.state.finished() || today(t) || t.parent.as_deref().is_some_and(going))).collect();
        tasks.sort_by_key(|t| (t.created_ms, t.id.clone()));
        let mut chats: Vec<&SessionSummary> = self
            .model
            .sessions
            .iter()
            .filter(|s| s.worktree.as_ref().map_or(&s.cwd, |w| &w.repo) == repo && !self.tasks.iter().any(|t| t.session == Some(s.id)))
            .filter(|s| s.run_state == RunState::Working || asks_you(s) || days_apart(s.updated_ms, now) == 0)
            .collect();
        chats.sort_by_key(|s| (s.created_ms, s.id.0));
        Team { repo: repo.to_owned(), goals, tasks, chats }
    }

    pub(crate) fn teams(&self) -> (Vec<Team<'_>>, Vec<String>) {
        let mut quiet = Vec::new();
        let mut repos = self.board_projects();
        repos.retain(|r| self.in_board(r));
        repos.sort_by_key(|r| super::projects::folder_name(r).to_lowercase());
        let teams = repos
            .into_iter()
            .filter_map(|r| {
                let t = self.team_named(&r);
                if t.goals.is_empty() && t.tasks.is_empty() && t.chats.is_empty() {
                    quiet.push(super::projects::folder_name(&r));
                    return None;
                }
                Some(t)
            })
            .collect();
        (teams, quiet)
    }

    pub(crate) fn agent_of(&self, t: &Task) -> Agent {
        let mood = match Lane::of(t) {
            Lane::Needs => Mood::Needs,
            Lane::Done => Mood::Done,
            _ if self.task_live(t) => Mood::Working,
            _ => Mood::Waiting,
        };
        let role = if t.walk {
            "Tester".to_owned()
        } else if self.is_goal(t) {
            "Planner".to_owned()
        } else {
            let mut peers: Vec<&Task> = self.tasks.iter().filter(|x| x.repo == t.repo && x.parent == t.parent && !x.walk && !self.is_goal(x) && x.state != TaskState::Dropped).collect();
            peers.sort_by_key(|x| (x.created_ms, x.id.clone()));
            let n = peers.iter().position(|x| x.id == t.id).map_or(1, |i| i + 1);
            format!("Builder {n}")
        };
        let doing = match mood {
            Mood::Needs | Mood::Done => t.title.clone(),
            _ => limit_wait(t).unwrap_or_else(|| match self.goal_doing(t) {
                d if mood == Mood::Waiting || matches!(d.as_str(), "Building" | "Starting") => t.title.clone(),
                d => d,
            }),
        };
        Agent { key: t.id.clone(), role, on: t.title.clone(), doing, mood, opens: Opens::Task(t.id.clone()), at_ms: t.updated_ms }
    }

    fn chat_agent(&self, s: &SessionSummary) -> Agent {
        let mood = if asks_you(s) {
            Mood::Needs
        } else if s.run_state == RunState::Working {
            Mood::Working
        } else {
            Mood::Done
        };
        let doing = match mood {
            Mood::Needs => "Waits for you".to_owned(),
            Mood::Working => s.activity.as_deref().map_or_else(|| "Working".to_owned(), sentence),
            _ => "Finished".to_owned(),
        };
        Agent { key: s.id.to_string(), role: "Chat".into(), on: s.goal.clone(), doing, mood, opens: Opens::Chat(s.id), at_ms: s.updated_ms }
    }

    pub(crate) fn team_agents(&self, team: &Team<'_>) -> Vec<Agent> {
        let planners = team.goals.iter().filter(|g| g.state == TaskState::Review || (g.state == TaskState::Running && self.task_live(g)));
        planners.chain(team.tasks.iter()).map(|t| self.agent_of(t)).chain(team.chats.iter().map(|s| self.chat_agent(s))).collect()
    }

    pub(crate) fn open_agent(&mut self, opens: Opens, cx: &mut Context<Self>) {
        match opens {
            Opens::Task(id) => self.stage_pick_now(Some(id)),
            Opens::Chat(s) => {
                self.factory_view = false;
                self.switch_open(s, false, cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn zoom_in(&mut self, key: &str, pick: String, cx: &mut Context<Self>) {
        let from = self.map_places.borrow().get(key).copied();
        self.ask_team_rules(&pick);
        self.zoom = from.map(|from| {
            let mut way = crate::motion::Spring::unit(0.);
            way.to(1., crate::motion::PANEL);
            Zoom { pick: pick.clone(), from, way }
        });
        self.stage_pick_now(Some(pick));
        cx.notify();
    }

    pub(crate) fn zoom_half(&mut self, key: &str, cx: &mut Context<Self>) {
        self.zoom_in(key, key.to_owned(), cx);
        if let Some(z) = self.zoom.as_mut() {
            z.way = crate::motion::Spring::unit(0.62);
            z.way.to(1., crate::motion::PANEL);
        }
    }

    pub(crate) fn zoom_out(&mut self, cx: &mut Context<Self>) {
        let pick = self.stage_pick.clone().unwrap_or_default();
        match self.zoom.as_mut().filter(|z| z.pick == pick) {
            Some(z) => z.way.to(0., crate::motion::PANEL),
            None => self.zoom = None,
        }
        self.stage_pick_now(Some("map".into()));
        cx.notify();
    }

    pub(crate) fn ask_team_rules(&mut self, pick: &str) {
        let repo = match pick.strip_prefix(TEAM) {
            Some(r) => Some(r.to_owned()),
            None => self.tasks.iter().find(|t| t.id == pick).map(|t| t.repo.clone()),
        };
        let Some(repo) = repo else { return };
        if self.board_rules.as_ref().is_some_and(|(r, got)| *r == repo && got.as_ref().is_some_and(Result::is_ok)) {
            return;
        }
        self.board_rules = Some((repo.clone(), None));
        self.cmd(Cmd::Ask { tag: "board.rules", req: Request::RulesFor { repo } });
    }

    pub(crate) fn map_el(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let (teams, quiet) = self.teams();
        let room = self.map_w.get() - f32::from(theme::z(80.));
        let (card, gap) = (f32::from(theme::z(CARD)), f32::from(theme::z(GAP)));
        let fit = (((room + gap) / (card + gap)).floor() as usize).max(1);
        let across = fit.min(teams.len().max(1));
        let each = ((room - gap * (across - 1) as f32) / across as f32).clamp(1., f32::from(theme::z(CARD_MOST))).floor();
        let wide = each * across as f32 + gap * (across - 1) as f32;
        let agents: Vec<Vec<Agent>> = teams.iter().map(|t| self.team_agents(t)).collect();
        let all = || agents.iter().flatten();
        let working = all().filter(|a| a.mood == Mood::Working).count();
        let asking = all().filter(|a| a.mood == Mood::Needs).count();

        let mut columns: Vec<(f32, Div)> = (0..across).map(|_| (0., v_flex().w(px(each)).flex_shrink_0())).collect();
        for (team, agents) in teams.iter().zip(&agents) {
            let Some((tall, column)) = columns.iter_mut().min_by(|a, b| a.0.total_cmp(&b.0)) else { continue };
            let first = *tall == 0.;
            let goals: Vec<&&Task> = team.goals.iter().take(GOALS).collect();
            let mut col = std::mem::replace(column, div());
            if !first {
                col = col.child(div().h(theme::z(GAP * 1.5)));
            }
            col = col.child(self.team_card(team, agents, cx));
            for g in &goals {
                col = col.child(self.link(&p)).child(self.goal_node(g, cx));
            }
            *column = col;
            *tall += 200. + 96. * goals.len() as f32;
        }

        let half = each / 2.;
        let mut bus = div().relative().w(px(wide)).h(theme::z(LINK * 2.));
        let line = || div().absolute().bg(p.tertiary.opacity(0.45));
        if !teams.is_empty() {
            bus = bus.child(line().left(px(wide / 2.)).top_0().w(px(1.)).h(theme::z(LINK)));
            bus = bus.child(line().left(px(half)).top(theme::z(LINK)).h(px(1.)).w(px((wide - each).max(1.))));
            for i in 0..across {
                bus = bus.child(line().left(px(half + (each + gap) * i as f32)).top(theme::z(LINK)).w(px(1.)).h(theme::z(LINK)));
            }
        }

        let head = self
            .page_head("Map")
            .child(div().set(Type::Subheadline).text_color(p.secondary).child([plural(teams.len(), "project"), plural(all().count(), "agent")].join(" · ")))
            .child(div().flex_1())
            .child(
                theme::button(&p, "map-new", "New task", Some("plus"), theme::ButtonKind::Secondary)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.stage_pick_now(Some("new".into()));
                        cx.notify();
                    }))
                    .test_support(),
            );
        v_flex()
            .id("map")
            .test_support()
            .relative()
            .size_full()
            .overflow_y_scroll()
            .px(theme::z(40.))
            .pt(theme::z(28.))
            .pb(theme::z(40.))
            .child(super::stage::width_of(self.map_w.clone()))
            .child(head)
            .child(
                v_flex()
                    .w_full()
                    .flex_shrink_0()
                    .pt(theme::z(20.))
                    .items_center()
                    .child(self.you_card(working, asking, px(each.max(f32::from(theme::z(260.))).min(room)), cx))
                    .child(bus)
                    .child(h_flex().items_start().gap(px(gap)).children(columns.into_iter().map(|(_, c)| c)))
                    .when(teams.is_empty(), |d| d.child(div().pt(theme::z(24.)).set(Type::Body).text_color(p.secondary).child("Nothing has run today.")))
                    .when(!quiet.is_empty(), |d| d.child(div().w_full().pt(theme::z(28.)).set(Type::Subheadline).text_color(p.tertiary).text_center().child(format!("Quiet today: {}", quiet_names(&quiet))))),
            )
            .into_any_element()
    }

    fn link(&self, p: &Palette) -> Div {
        h_flex().w_full().h(theme::z(LINK)).justify_center().child(div().w(px(1.)).h_full().bg(p.tertiary.opacity(0.45)))
    }

    fn you_card(&self, working: usize, asking: usize, w: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let task = self.tasks.iter().filter(|t| t.state == TaskState::Review && !t.cleared && self.in_board(&t.repo)).max_by_key(|t| t.updated_ms).map(|t| t.title.clone());
        let chat = || self.model.sessions.iter().filter(|s| asks_you(s) && self.in_board(s.worktree.as_ref().map_or(&s.cwd, |w| &w.repo))).max_by_key(|s| s.updated_ms).map(|s| s.goal.clone());
        let first = task.or_else(chat);
        v_flex()
            .id("map-you")
            .test_support()
            .w(w)
            .rounded(theme::z(theme::R_CARD))
            .bg(p.raised)
            .border_1()
            .border_color(p.separator)
            .cursor_pointer()
            .hover(|d| d.border_color(p.tertiary))
            .on_click(cx.listener(|this, _, _, cx| {
                this.stage_pick_now(Some("now".into()));
                cx.notify();
            }))
            .p(theme::z(14.))
            .gap(theme::z(10.))
            .child(
                h_flex()
                    .gap(theme::z(10.))
                    .items_center()
                    .child(super::avatar::tile(f32::from(theme::z(28.)), f32::from(theme::z(14.)), &p).child(Icon::empty().path("icons/user.svg").size(theme::z(14.)).text_color(p.secondary)))
                    .child(div().flex_1().set(Type::Headline).text_color(p.label).child("You"))
                    .child(counts(working, 0, &p)),
            )
            .child(div().h(px(1.)).w_full().bg(p.separator))
            .child(match first {
                Some(title) => h_flex()
                    .w_full()
                    .gap(theme::z(8.))
                    .items_center()
                    .child(div().size(px(7.)).flex_shrink_0().rounded_full().bg(theme::needs(&p)))
                    .child(div().flex_1().min_w_0().truncate().set(Type::Body).text_color(p.label).child(title))
                    .when(asking > 1, |d| d.child(div().flex_shrink_0().set(Type::Subheadline).font_features(theme::tabular()).text_color(theme::needs(&p)).child(format!("+{}", asking - 1)))),
                None => h_flex().set(Type::Body).text_color(p.secondary).child("Nothing needs you"),
            })
            .into_any_element()
    }

    fn team_card(&self, team: &Team<'_>, agents: &[Agent], cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let name = super::projects::folder_name(&team.repo);
        let key = format!("{TEAM}{}", team.repo);
        let working = agents.iter().filter(|a| a.mood == Mood::Working).count();
        let asking = agents.iter().filter(|a| a.mood == Mood::Needs).count();
        let done = team.tasks.iter().filter(|t| t.state == TaskState::Landed && days_apart(self.goal_since(t), now_ms()) == 0).count();
        let mut shown: Vec<&Agent> = agents.iter().collect();
        shown.sort_by_key(|a| match a.mood {
            Mood::Needs => 0,
            Mood::Working => 1,
            Mood::Waiting => 2,
            Mood::Done => 3,
        });
        let over = shown.len().saturating_sub(FACES);
        let latest = agents.iter().filter(|a| a.mood == Mood::Working).max_by_key(|a| a.at_ms);
        let open = key.clone();
        v_flex()
            .id(SharedString::from(format!("map-team-{name}")))
            .test_support()
            .aria_label(SharedString::from(name.clone()))
            .relative()
            .w_full()
            .rounded(theme::z(theme::R_CARD))
            .bg(p.raised)
            .border_1()
            .border_color(if asking > 0 { theme::needs(&p).opacity(0.45) } else { p.separator })
            .cursor_pointer()
            .hover(|d| d.border_color(p.tertiary))
            .on_click(cx.listener(move |this, _, _, cx| this.zoom_in(&open, open.clone(), cx)))
            .child(placed(self.map_places.clone(), key))
            .p(theme::z(14.))
            .gap(theme::z(12.))
            .child(
                h_flex()
                    .gap(theme::z(10.))
                    .items_center()
                    .child(super::avatar::letter(&name, f32::from(theme::z(28.)), f32::from(theme::z(7.)), &p))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().set(Type::Headline).text_color(p.label).child(name))
                            .child(div().truncate().set(Type::Subheadline).text_color(p.secondary).child(plural(agents.len(), "agent"))),
                    )
                    .child(Icon::empty().path("icons/arrow-up-right.svg").size(theme::z(14.)).flex_shrink_0().text_color(p.tertiary)),
            )
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .gap(theme::z(6.))
                    .children(shown.iter().take(FACES).map(|a| face(&a.key, theme::z(20.), a.mood, &p)))
                    .when(over > 0, |d| d.child(div().set(Type::Subheadline).text_color(p.secondary).child(format!("+{over}")))),
            )
            .child(counts(working, asking, &p))
            .when(latest.is_some() || done > 0, |d| {
                d.child(div().h(px(1.)).w_full().bg(p.separator)).child(
                    v_flex()
                        .w_full()
                        .gap(theme::z(4.))
                        .children(latest.map(|a| h_flex().w_full().gap(theme::z(8.)).items_center().child(face(&a.key, theme::z(16.), a.mood, &p)).child(div().flex_1().min_w_0().truncate().set(Type::Subheadline).text_color(p.secondary).child(a.on.clone()))))
                        .when(done > 0, |d| d.child(div().set(Type::Subheadline).text_color(p.label).child(format!("{done} done today")))),
                )
            })
            .into_any_element()
    }

    fn goal_node(&self, g: &Task, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let kids = self.plan_steps(g);
        let (word, tone, live) = self.goal_state(g, &kids);
        let steps: Vec<&&Task> = kids.iter().filter(|k| !k.walk && k.state != TaskState::Dropped).collect();
        let done = steps.iter().filter(|k| Lane::of(k) == Lane::Done).count();
        let share = if steps.is_empty() { 0. } else { done as f32 / steps.len() as f32 };
        let key = format!("goal:{}", g.id);
        let (open, id) = (key.clone(), g.id.clone());
        v_flex()
            .id(SharedString::from(format!("map-goal-{}", g.id)))
            .test_support()
            .aria_label(SharedString::from(g.title.clone()))
            .relative()
            .w_full()
            .rounded(theme::z(theme::R_CARD))
            .bg(p.raised)
            .border_1()
            .border_color(p.separator)
            .cursor_pointer()
            .hover(|d| d.border_color(p.tertiary))
            .on_click(cx.listener(move |this, _, _, cx| this.zoom_in(&open, id.clone(), cx)))
            .child(placed(self.map_places.clone(), key))
            .p(theme::z(14.))
            .gap(theme::z(8.))
            .child(div().w_full().line_clamp(2).text_ellipsis().set(Type::Body).text_color(p.label).child(g.title.clone()))
            .child(
                h_flex()
                    .w_full()
                    .gap(theme::z(8.))
                    .items_center()
                    .set(Type::Subheadline)
                    .child(h_flex().w(px(8.)).justify_center().child(div().size(px(7.)).rounded_full().bg(tone)))
                    .child(div().flex_1().min_w_0().truncate().text_color(if live { p.secondary } else { p.label }).child(word))
                    .when(!steps.is_empty(), |d| d.child(div().flex_shrink_0().font_features(theme::tabular()).text_color(p.secondary).child(format!("{done} of {}", steps.len())))),
            )
            .when(!steps.is_empty() && !g.state.finished(), |d| d.child(div().w_full().h(theme::z(3.)).rounded_full().bg(p.fill).child(div().h_full().rounded_full().bg(theme::working(&p)).w(relative(share)))))
            .into_any_element()
    }

    pub(crate) fn zoomed(&self, page: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let Some(z) = self.zoom.as_ref().filter(|z| z.way.is_moving()) else { return page };
        let (p, v) = (self.palette.get(), z.way.value().clamp(0., 1.));
        let at = self.map_places.borrow().get("stage").copied().unwrap_or_default();
        let on_map = self.stage_pick.as_deref() == Some("map");
        let mix = |from: Pixels, to: Pixels| from + (to - from) * v;
        let (x, y) = (mix(z.from.origin.x - at.origin.x, px(0.)), mix(z.from.origin.y - at.origin.y, px(0.)));
        let panel = div()
            .absolute()
            .left(x)
            .top(y)
            .w(mix(z.from.size.width, at.size.width))
            .h(mix(z.from.size.height, at.size.height))
            .overflow_hidden()
            .rounded(theme::z(theme::R_CARD))
            .border_1()
            .border_color(p.separator.opacity(1. - v))
            .bg(p.window);
        let back = if on_map { page } else { self.map_el(cx) };
        let front = |cx: &mut Context<Self>| -> Option<AnyElement> {
            let t = self.tasks.iter().find(|t| t.id == z.pick);
            match (z.pick.strip_prefix(TEAM), t) {
                (Some(repo), _) => Some(self.team_page(repo, cx)),
                (_, Some(t)) => Some(self.goal_page(t, cx)),
                _ => None,
            }
        };
        let seen = ((v - 0.1) / 0.5).clamp(0., 1.);
        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .child(div().size_full().opacity((1. - v * 1.6).clamp(0., 1.)).child(back))
            .child(panel.children(front(cx).filter(|_| seen > 0.).map(|f| div().absolute().left(-x - px(1.)).top(-y - px(1.)).w(at.size.width).h(at.size.height).opacity(seen).child(f))))
            .into_any_element()
    }
}

fn quiet_names(names: &[String]) -> String {
    match names.len() {
        0..=6 => names.join(", "),
        n => format!("{} and {} more", names[..5].join(", "), n - 5),
    }
}

pub(crate) fn counts(working: usize, asking: usize, p: &Palette) -> Div {
    let one = |n: usize, word: &str, tone: Hsla, ink: Hsla| {
        (n > 0).then(|| h_flex().gap(theme::z(6.)).items_center().child(div().size(px(7.)).rounded_full().bg(tone)).child(div().set(Type::Subheadline).font_features(theme::tabular()).text_color(ink).child(format!("{n} {word}"))))
    };
    h_flex()
        .gap(theme::z(14.))
        .items_center()
        .children(one(working, "working", theme::working(p), p.secondary))
        .children(one(asking, if asking == 1 { "needs you" } else { "need you" }, theme::needs(p), theme::needs(p)))
        .when(working + asking == 0, |d| d.child(div().set(Type::Subheadline).text_color(p.secondary).child("Nothing running")))
}
