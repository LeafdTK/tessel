use super::board::limit_wait;
use super::face::{Mood, face};
use super::goal::{Lane, days_apart};
use super::*;
use gpui_kit::component::Icon;
use std::cell::RefCell;
use tessel_proto::SessionSummary;
use tessel_proto::task::{Task, TaskState};
use tessel_proto::Request;

const CARD: f32 = 232.;
const CARD_LEAST: f32 = 212.;
const CARD_MOST: f32 = 320.;
const GAP: f32 = 16.;
const LINK: f32 = 16.;
const FACES: usize = 6;
const BUSY: usize = 3;
const GOALS: usize = 3;
const RUNS: usize = 3;
const LANE: f32 = 9.;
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
    pub checking: bool,
    pub opens: Opens,
    pub at_ms: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tally {
    pub working: usize,
    pub checking: usize,
    pub asking: usize,
}

impl Tally {
    pub(crate) fn of<'a>(agents: impl IntoIterator<Item = &'a Agent>) -> Self {
        agents.into_iter().fold(Self::default(), |t, a| match a.mood {
            Mood::Working if a.checking => Self { checking: t.checking + 1, ..t },
            Mood::Working => Self { working: t.working + 1, ..t },
            Mood::Needs => Self { asking: t.asking + 1, ..t },
            _ => t,
        })
    }

    pub(crate) fn and(self, other: Self) -> Self {
        Self { working: self.working + other.working, checking: self.checking + other.checking, asking: self.asking + other.asking }
    }

    pub(crate) fn busy(self) -> usize {
        self.working + self.checking
    }

    pub(crate) fn busy_words(self, tight: bool) -> String {
        match (self.working, self.checking) {
            (n, 0) => format!("{n} working"),
            (0, n) => format!("{n} checking"),
            _ if tight => format!("{} active", self.busy()),
            (w, c) => format!("{w} working · {c} checking"),
        }
    }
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

pub(crate) fn chat_repo(s: &SessionSummary) -> &str {
    s.worktree.as_ref().map_or(&s.cwd, |w| &w.repo)
}

pub(crate) fn plural(n: usize, one: &str) -> String {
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
        let mut chats: Vec<&SessionSummary> = self.run_chats().filter(|s| chat_repo(s) == repo).collect();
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
            _ if self.wants_you(t) => Mood::Needs,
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
                _ if mood == Mood::Waiting => t.title.clone(),
                d => d,
            }),
        };
        Agent { key: t.id.clone(), role, on: t.title.clone(), doing, checking: mood == Mood::Working && Lane::of(t) == Lane::Checking, mood, opens: Opens::Task(t.id.clone()), at_ms: t.updated_ms }
    }

    fn chat_agent(&self, s: &SessionSummary) -> Agent {
        let mood = match self.chat_mark(s) {
            super::frame::Mark::Needs => Mood::Needs,
            super::frame::Mark::Working => Mood::Working,
            super::frame::Mark::Snoozed => Mood::Waiting,
            _ => Mood::Done,
        };
        let doing = match mood {
            Mood::Needs => "Needs you".to_owned(),
            Mood::Waiting => "Snoozed".to_owned(),
            Mood::Working => s.activity.as_deref().map_or_else(|| s.goal.clone(), sentence),
            _ => "Done".to_owned(),
        };
        Agent { key: s.id.to_string(), role: "Chat".into(), on: s.goal.clone(), doing, checking: false, mood, opens: Opens::Chat(s.id), at_ms: s.updated_ms }
    }

    pub(crate) fn planners<'a>(&self, team: &Team<'a>) -> impl Iterator<Item = &'a Task> {
        team.goals.iter().copied().filter(|g| self.wants_you(g) || (g.state == TaskState::Running && self.task_live(g)))
    }

    pub(crate) fn team_agents(&self, team: &Team<'_>) -> Vec<Agent> {
        self.planners(team).chain(team.tasks.iter().copied()).map(|t| self.agent_of(t)).chain(team.chats.iter().map(|s| self.chat_agent(s))).collect()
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

    pub(crate) fn map_counts(&self) -> AnyElement {
        let p = self.palette.get();
        let (teams, _) = self.teams();
        let agents: usize = teams.iter().map(|t| self.team_agents(t).len()).sum();
        let crews = self.map_crews().len();
        let said = [(crews > 0).then(|| plural(crews, "team")), Some(plural(teams.len(), "project")), Some(plural(agents, "agent"))];
        div().set(Type::Subheadline).text_color(p.secondary).child(said.into_iter().flatten().collect::<Vec<_>>().join(" · ")).into_any_element()
    }

    pub(crate) fn map_el(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let (teams, quiet) = self.teams();
        let room = self.map_w.get() - f32::from(theme::z(super::frame::GUTTER * 2.));
        let (card, gap) = (f32::from(theme::z(CARD)), f32::from(theme::z(GAP)));
        let fit = (((room + gap) / (card + gap)).floor() as usize).max(1);
        let calls = self.crew_calls();
        let mut crews = self.map_crews();
        crews.sort_by_key(|t| !calls.iter().any(|c| c.from == t.id || c.to == t.id));
        let mut free: Vec<usize> = (0..teams.len()).collect();
        let mut held: Vec<Vec<usize>> = Vec::new();
        for t in &crews {
            let repos = self.crew_repos(t);
            let (mine, rest) = free.into_iter().partition(|i| repos.contains(&teams[*i].repo));
            free = rest;
            held.push(mine);
        }
        let least = f32::from(theme::z(CARD_LEAST));
        let (across, least) = if crews.is_empty() {
            (fit.min(free.len().max(1)), 1.)
        } else {
            let spare = (((room + gap) / (least + gap)).floor() as usize).saturating_sub(crews.len()).max(1);
            (crews.len() + free.len().min(spare), least)
        };
        let each = ((room - gap * (across - 1) as f32) / across as f32).clamp(least, f32::from(theme::z(CARD_MOST))).floor();
        let wide = each * across as f32 + gap * (across - 1) as f32;
        let agents: Vec<Vec<Agent>> = teams.iter().map(|t| self.team_agents(t)).collect();
        let all = || agents.iter().flatten();
        let states: Vec<super::teams::State> = crews.iter().map(|t| self.crew_state(t)).collect();
        let own: Vec<Vec<&super::teams::Job>> = states.iter().map(|s| s.jobs.iter().filter(|j| self.job_apart(j)).collect()).collect();
        let going = |want: super::frame::Mark| own.iter().flatten().filter(|j| j.mark == want).count();
        let sum = Tally::of(all()).and(Tally { working: going(super::frame::Mark::Working), checking: going(super::frame::Mark::Checking), asking: going(super::frame::Mark::Needs) });
        let drawn: Vec<_> = calls.into_iter().filter(|c| crews.iter().any(|t| t.id == c.to) && crews.iter().any(|t| t.id == c.from)).collect();

        let mut columns: Vec<(f32, Div)> = (0..across).map(|_| (0., v_flex().w(px(each)).flex_shrink_0())).collect();
        let project = |col: Div, i: usize, w: f32, cx: &mut Context<Self>| {
            let mut col = col.child(self.team_card(&teams[i], &agents[i], w, cx));
            for g in teams[i].goals.iter().take(GOALS) {
                col = col.child(self.link(&p)).child(self.goal_node(g, cx));
            }
            col
        };
        for ((((t, state), mine), jobs), column) in crews.iter().zip(&states).zip(&held).zip(&own).zip(&mut columns) {
            let now: Vec<_> = jobs.iter().filter(|j| super::teams::job_order(j.mark) <= 1).take(RUNS).collect();
            let on = super::teams::OnMap { key: format!("{}{}", super::teams::CREW, t.id), line: now.is_empty() && mine.is_empty() };
            let col = std::mem::replace(&mut column.1, div()).child(self.crew_card(t, format!("map-crew-{}", t.id), state, Some(on), cx));
            let mut hung: Vec<AnyElement> = now.into_iter().map(|j| self.run_node(t, j, cx)).collect();
            let w = each - if hung.len() + mine.len() > 1 { f32::from(theme::z(28.)) } else { 0. };
            hung.extend(mine.iter().map(|i| project(v_flex().w_full(), *i, w, cx).into_any_element()));
            column.1 = match hung.len() {
                0 => col,
                1 => col.child(self.link(&p)).children(hung),
                n => col.children(hung.into_iter().enumerate().map(|(k, one)| branch(one, k + 1 == n, &p))),
            };
        }
        for i in free {
            let Some((tall, column)) = columns.iter_mut().skip(crews.len()).min_by(|a, b| a.0.total_cmp(&b.0)) else { continue };
            let col = std::mem::replace(column, div()).when(*tall > 0., |d| d.child(div().h(theme::z(GAP * 1.5))));
            *column = project(col, i, each, cx);
            *tall += 200. + 96. * teams[i].goals.len().min(GOALS) as f32;
        }

        let half = each / 2.;
        let scrolls = wide > room;
        let you = each.max(f32::from(theme::z(380.))).min(room);
        let stem = if scrolls { room / 2. } else { wide / 2. };
        let from: Vec<String> = crews.iter().filter(|t| drawn.iter().any(|c| c.from == t.id)).map(|t| t.id.clone()).collect();
        let under = LINK + if from.is_empty() { 0. } else { LANE * (from.len() + 1) as f32 };
        let mut bus = div().relative().w(px(wide)).h(theme::z(LINK + under));
        let line = || div().absolute().bg(p.tertiary.opacity(0.45));
        let none = teams.is_empty() && crews.is_empty();
        if !none {
            bus = bus.child(line().left(px(stem)).top_0().w(px(1.)).h(theme::z(LINK)));
            bus = bus.child(line().left(px(half)).top(theme::z(LINK)).h(px(1.)).w(px((wide - each).max(1.))));
            for i in 0..across {
                bus = bus.child(line().left(px(half + (each + gap) * i as f32)).top(theme::z(LINK)).w(px(1.)).h(theme::z(under)));
            }
        }

        v_flex()
            .id("map")
            .test_support()
            .relative()
            .size_full()
            .overflow_scroll()
            .px(theme::z(super::frame::GUTTER))
            .pb(theme::z(40.))
            .child(super::stage::width_of(self.map_w.clone()))
            .child(
                v_flex()
                    .w_full()
                    .min_w(px(wide))
                    .flex_shrink_0()
                    .pt(theme::z(28.))
                    .when(!scrolls, |d| d.items_center())
                    .child(div().when(scrolls, |d| d.pl(px((room - you) / 2.))).child(self.you_card(sum, px(you), cx)))
                    .child(bus)
                    .child(h_flex().relative().items_start().gap(px(gap)).children(columns.into_iter().map(|(_, c)| c)).children((!drawn.is_empty()).then(|| calls_drawn(self.map_places.clone(), from, drawn, &p))))
                    .when(none, |d| d.child(div().pt(theme::z(24.)).set(Type::Body).text_color(p.secondary).child("Nothing has run today")))
                    .when(!quiet.is_empty(), |d| d.child(div().w_full().pt(theme::z(28.)).set(Type::Subheadline).text_color(p.tertiary).text_center().child(format!("Quiet today: {}", quiet_names(&quiet))))),
            )
            .into_any_element()
    }

    fn map_crews(&self) -> Vec<&tessel_proto::team::Team> {
        let all = self.crews().iter();
        match self.board_project {
            None => all.collect(),
            Some(_) => all.filter(|t| self.crew_repos(t).iter().any(|r| self.in_board(r))).collect(),
        }
    }

    fn job_apart(&self, j: &super::teams::Job) -> bool {
        match &j.does {
            super::teams::Doing::Run(s) => self.model.sessions.iter().find(|x| x.id == *s).is_some_and(|x| self.crew_at(chat_repo(x)).is_some()),
            super::teams::Doing::Task(_) => false,
        }
    }

    fn run_node(&self, t: &tessel_proto::team::Team, j: &super::teams::Job, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let does = j.does.clone();
        let key = match &j.does {
            super::teams::Doing::Run(s) => s.to_string(),
            super::teams::Doing::Task(t) => t.clone(),
        };
        let asks = j.mark == super::frame::Mark::Needs;
        let who = j.who.as_deref().and_then(|w| t.member(w));
        v_flex()
            .id(SharedString::from(format!("map-run-{key}")))
            .test_support()
            .aria_label(SharedString::from(j.title.clone()))
            .w_full()
            .rounded(theme::z(theme::R_CARD))
            .bg(p.raised)
            .border_1()
            .border_color(if asks { theme::needs(&p).opacity(0.45) } else { p.separator })
            .cursor_pointer()
            .hover(|d| d.border_color(p.tertiary))
            .on_click(cx.listener(move |this, _, _, cx| this.open_job(&does, cx)))
            .p(theme::z(14.))
            .gap(theme::z(8.))
            .child(div().w_full().line_clamp(2).text_ellipsis().set(Type::Body).text_color(p.label).child(j.title.clone()))
            .child(
                h_flex()
                    .w_full()
                    .gap(theme::z(8.))
                    .items_center()
                    .set(Type::Subheadline)
                    .child(super::frame::mark(j.mark, j.live, &p))
                    .child(div().flex_1().min_w_0().truncate().text_color(if asks { p.label } else { p.secondary }).child(j.line.replace('`', "")))
                    .children(who.map(|m| face(&super::teams::face_key(t, m), theme::z(16.), if asks { Mood::Needs } else { Mood::Working }, &p))),
            )
            .into_any_element()
    }

    fn link(&self, p: &Palette) -> Div {
        h_flex().w_full().h(theme::z(LINK)).justify_center().child(div().w(px(1.)).h_full().bg(p.tertiary.opacity(0.45)))
    }

    fn you_card(&self, sum: Tally, w: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let task = self.tasks.iter().filter(|t| self.wants_you(t) && self.in_board(&t.repo)).max_by_key(|t| t.updated_ms).map(|t| t.title.clone());
        let chat = || self.model.sessions.iter().filter(|s| self.chat_wants(s) && self.in_board(chat_repo(s))).max_by_key(|s| s.updated_ms).map(|s| self.model.sessions.iter().find(|r| Some(r.id) == s.parent && r.run.is_some()).unwrap_or(s).goal.clone());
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
                    .child(super::avatar::tile(f32::from(theme::z(28.)), f32::from(theme::z(7.)), &p).child(Icon::empty().path("icons/user.svg").size(theme::z(14.)).text_color(p.secondary)))
                    .child(div().flex_1().set(Type::Headline).text_color(p.label).child("You"))
                    .child(counts(Tally { asking: 0, ..sum }, &p)),
            )
            .child(div().h(px(1.)).w_full().bg(p.separator))
            .child(match first {
                Some(title) => h_flex()
                    .w_full()
                    .gap(theme::z(8.))
                    .items_center()
                    .child(super::frame::mark(super::frame::Mark::Needs, false, &p))
                    .child(div().flex_1().min_w_0().truncate().set(Type::Body).text_color(p.label).child(title))
                    .when(sum.asking > 1, |d| d.child(div().flex_shrink_0().set(Type::Subheadline).font_features(theme::tabular()).text_color(theme::needs(&p)).child(format!("+{}", sum.asking - 1)))),
                None => h_flex().set(Type::Body).text_color(p.secondary).child("Nothing needs you"),
            })
            .into_any_element()
    }

    fn team_card(&self, team: &Team<'_>, agents: &[Agent], w: f32, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let name = super::projects::folder_name(&team.repo);
        let key = format!("{TEAM}{}", team.repo);
        let sum = Tally::of(agents);
        let asking = sum.asking;
        let done = team.tasks.iter().filter(|t| t.state == TaskState::Landed && self.goal_since(t) >= super::now::today_from(now_ms())).count();
        let mut shown: Vec<&Agent> = agents.iter().collect();
        shown.sort_by_key(|a| match a.mood {
            Mood::Needs => 0,
            Mood::Working => 1,
            Mood::Waiting => 2,
            Mood::Done => 3,
        });
        let fits = ((w - f32::from(theme::z(28. + 26.))) / f32::from(theme::z(26.))).floor().max(1.) as usize;
        let faces = if shown.len() <= FACES.min(fits + 1) { shown.len() } else { FACES.min(fits) };
        let over = shown.len() - faces;
        let busy = listed(agents, &team.goals.iter().map(|g| g.id.as_str()).collect::<Vec<_>>());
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
                    .children(shown.iter().take(faces).map(|a| face(&a.key, theme::z(20.), a.mood, &p)))
                    .when(over > 0, |d| d.child(div().set(Type::Subheadline).text_color(p.secondary).child(format!("+{over}")))),
            )
            .child(counts(sum, &p))
            .when(!busy.is_empty() || done > 0, |d| {
                let under = !busy.is_empty();
                d.child(div().h(px(1.)).w_full().bg(p.separator)).child(
                    v_flex()
                        .w_full()
                        .gap(theme::z(4.))
                        .children(busy.into_iter().map(|a| h_flex().w_full().gap(theme::z(8.)).items_center().child(face(&a.key, theme::z(16.), a.mood, &p)).child(div().flex_1().min_w_0().truncate().set(Type::Subheadline).text_color(if a.mood == Mood::Needs { p.label } else { p.secondary }).child(a.on.clone()))))
                        .when(done > 0, |d| d.child(div().when(under, |d| d.pl(theme::z(24.))).set(Type::Subheadline).text_color(p.secondary).child(format!("{done} done today")))),
                )
            })
            .into_any_element()
    }

    fn goal_node(&self, g: &Task, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let kids = self.plan_steps(g);
        let (state, live) = self.goal_state(g, &kids);
        let steps: Vec<&&Task> = kids.iter().filter(|k| k.state != TaskState::Dropped).collect();
        let done = steps.iter().filter(|k| Lane::of(k) == Lane::Done).count();
        let over = done == steps.len();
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
            .border_color(if state == super::frame::Mark::Needs { theme::needs(&p).opacity(0.45) } else { p.separator })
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
                    .child(super::frame::mark(state, live, &p))
                    .child(div().flex_1().min_w_0().truncate().text_color(if live { p.secondary } else { p.label }).child(state.name()))
                    .when(!steps.is_empty(), |d| d.child(div().flex_shrink_0().font_features(theme::tabular()).text_color(p.secondary).child(self.goal_left(g).filter(|_| over).unwrap_or_else(|| format!("{done} of {}", steps.len()))))),
            )
            .when(!steps.is_empty() && !over && !g.state.finished(), |d| d.child(div().w_full().h(theme::z(3.)).rounded_full().bg(p.fill).child(div().h_full().rounded_full().bg(theme::working(&p)).w(relative(share)))))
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
            if let Some(t) = z.pick.strip_prefix(super::teams::CREW).and_then(|id| self.crew(id)) {
                return Some(self.room_el(t, cx));
            }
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

fn branch(one: AnyElement, last: bool, p: &Palette) -> Div {
    let line = || div().absolute().left(theme::z(14.)).bg(p.tertiary.opacity(0.45));
    let turn = GAP + 28.;
    div()
        .relative()
        .w_full()
        .pl(theme::z(28.))
        .pt(theme::z(GAP))
        .child(line().top_0().w(px(1.)).map(|d| if last { d.h(theme::z(turn)) } else { d.bottom_0() }))
        .child(line().top(theme::z(turn)).h(px(1.)).w(theme::z(14.)))
        .child(one)
}

fn calls_drawn(places: Places, from: Vec<String>, calls: Vec<super::teams::Call>, p: &Palette) -> impl IntoElement {
    let (quiet, live) = (p.tertiary, theme::working(p));
    canvas(
        |_, _, _| (),
        move |_, (), window, _| {
            let places = places.borrow();
            let at = |id: &str| places.get(&format!("{}{id}", super::teams::CREW)).copied();
            let lane = f32::from(theme::z(LANE));
            for c in &calls {
                let (Some(a), Some(b)) = (at(&c.from), at(&c.to)) else { continue };
                let n = from.iter().position(|f| *f == c.from).unwrap_or(0);
                let top = f32::from(a.origin.y);
                let y = top - lane * (n + 1) as f32 - lane * 0.5;
                let right = b.origin.x > a.origin.x;
                let out = f32::from(a.origin.x) + f32::from(a.size.width) * if right { 0.75 } else { 0.25 };
                let step = lane * n as f32;
                let into = f32::from(b.origin.x) + if right { f32::from(b.size.width) * 0.18 + step } else { f32::from(b.size.width) * 0.82 - step };
                let (ink, w) = if c.live { (live, 1.5) } else { (quiet, 1.) };
                let mut dash = |x: f32, y: f32, dx: f32, dy: f32| {
                    let (len, along) = ((dx + dy).abs(), dx != 0.);
                    let (x, y) = (x.min(x + dx), y.min(y + dy));
                    let (on, off) = if c.live { (len.max(1.), 0.) } else { (3., 3.) };
                    let mut k = 0.;
                    while k < len {
                        let l = on.min(len - k);
                        let b = if along { Bounds::new(point(px(x + k), px(y)), size(px(l), px(w))) } else { Bounds::new(point(px(x), px(y + k)), size(px(w), px(l))) };
                        window.paint_quad(gpui_kit::fill(b, ink));
                        k += on + off;
                    }
                };
                dash(out, y, 0., top - y);
                dash(out, y, into - out, 0.);
                dash(into, y, 0., top - y - 1.);
                let tip = lane * 0.36;
                let mut head = gpui_kit::PathBuilder::fill();
                head.move_to(point(px(into + w / 2. - tip), px(top - tip * 1.6)));
                head.line_to(point(px(into + w / 2. + tip), px(top - tip * 1.6)));
                head.line_to(point(px(into + w / 2.), px(top)));
                head.close();
                if let Ok(path) = head.build() {
                    window.paint_path(path, ink);
                }
            }
        },
    )
    .absolute()
    .inset_0()
}

fn listed<'a>(agents: &'a [Agent], goals: &[&str]) -> Vec<&'a Agent> {
    let mut out: Vec<&Agent> = agents.iter().filter(|a| a.mood == Mood::Needs || (a.mood == Mood::Working && !goals.contains(&a.key.as_str()))).collect();
    out.sort_by_key(|a| (a.mood != Mood::Needs, std::cmp::Reverse(a.at_ms)));
    out.truncate(BUSY);
    out
}

fn quiet_names(names: &[String]) -> String {
    match names.len() {
        0..=6 => names.join(", "),
        n => format!("{} and {} more", names[..5].join(", "), n - 5),
    }
}

pub(crate) fn counts(sum: Tally, p: &Palette) -> Div {
    let one = |n: usize, word: &str, tone: super::frame::Mark, ink: Hsla| {
        (n > 0).then(|| h_flex().gap(theme::z(6.)).items_center().child(super::frame::mark(tone, false, p)).child(div().set(Type::Subheadline).font_features(theme::tabular()).text_color(ink).child(format!("{n} {word}"))))
    };
    h_flex()
        .flex_wrap()
        .gap_x(theme::z(14.))
        .gap_y(theme::z(4.))
        .items_center()
        .children(one(sum.working, "working", super::frame::Mark::Working, p.secondary))
        .children(one(sum.checking, "checking", super::frame::Mark::Checking, p.secondary))
        .children(one(sum.asking, if sum.asking == 1 { "needs you" } else { "need you" }, super::frame::Mark::Needs, p.label))
        .when(sum == Tally::default(), |d| d.child(div().set(Type::Subheadline).text_color(p.secondary).child("Nothing running")))
}

#[cfg(test)]
mod tests {
    use super::{Agent, Mood, Opens, listed};

    #[test]
    fn a_project_lists_what_needs_you_before_what_is_working() {
        let agent = |key: &str, mood: Mood, at_ms: u64| Agent { key: key.into(), role: String::new(), on: String::new(), doing: String::new(), mood, checking: false, opens: Opens::Task(key.into()), at_ms };
        let all = [agent("old", Mood::Working, 1), agent("ask", Mood::Needs, 0), agent("new", Mood::Working, 5), agent("goal", Mood::Working, 9), agent("done", Mood::Done, 9)];
        assert_eq!(listed(&all, &["goal"]).iter().map(|a| a.key.as_str()).collect::<Vec<_>>(), ["ask", "new", "old"]);
    }
}
