use super::board::limit_wait;
use super::face::{Mood, face};
use super::frame::Mark;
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
const TRUNK: f32 = 10.;
const NEAR: f32 = 16.;
const LEGIBLE: f32 = 0.8;
const BLOCK: &str = "block:";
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
    pub made_ms: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tally {
    pub working: usize,
    pub checking: usize,
    pub asking: usize,
}

impl Tally {
    pub(crate) fn of(marks: impl IntoIterator<Item = Mark>) -> Self {
        marks.into_iter().fold(Self::default(), |t, m| match m {
            Mark::Working => Self { working: t.working + 1, ..t },
            Mark::Checking => Self { checking: t.checking + 1, ..t },
            Mark::Needs => Self { asking: t.asking + 1, ..t },
            _ => t,
        })
    }

    pub(crate) fn busy(self) -> usize {
        self.working + self.checking
    }

    pub(crate) fn busy_words(self) -> String {
        match (self.working, self.checking) {
            (n, 0) => format!("{n} working"),
            (0, n) => format!("{n} checking"),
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

enum Hang {
    Runs,
    Project(usize),
}

struct Block {
    crew: Option<usize>,
    hung: Vec<Hang>,
    cols: usize,
    tucked: Vec<usize>,
}

struct Tree<'a> {
    teams: &'a [Team<'a>],
    agents: &'a [Vec<Agent>],
    crews: &'a [&'a tessel_proto::team::Team],
    states: &'a [super::teams::State],
    own: &'a [Vec<&'a super::teams::Job>],
    blocks: &'a [Block],
    rows: &'a [Vec<usize>],
    calls: &'a [super::teams::Call],
    across: usize,
    room: f32,
}

struct Wire {
    from: String,
    to: String,
    live: bool,
    lane: usize,
    way: std::cmp::Ordering,
    edge: bool,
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
        goals.sort_by_key(|t| (t.state.finished(), t.created_ms, t.id.clone()));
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
        Agent { key: t.id.clone(), role, on: t.title.clone(), doing, mood, opens: Opens::Task(t.id.clone()), at_ms: self.goal_since(t), made_ms: t.created_ms }
    }

    pub(crate) fn chat_agent_name(&self, s: &SessionSummary) -> String {
        s.model.as_deref().map_or_else(|| "Agent".to_owned(), |m| self.model_name(m))
    }

    fn chat_agent(&self, s: &SessionSummary) -> Agent {
        let mood = match self.chat_mark(s) {
            super::frame::Mark::Needs => Mood::Needs,
            super::frame::Mark::Working => Mood::Working,
            super::frame::Mark::Snoozed | super::frame::Mark::Fix => Mood::Waiting,
            _ => Mood::Done,
        };
        let doing = match mood {
            Mood::Needs => "Needs you".to_owned(),
            Mood::Waiting if self.chat_mark(s) == super::frame::Mark::Fix => self.with_fixes(s, String::new()),
            Mood::Waiting => "Snoozed".to_owned(),
            Mood::Working => s.activity.as_deref().map_or_else(|| s.goal.clone(), sentence),
            _ => "Done".to_owned(),
        };
        Agent { key: s.id.to_string(), role: self.chat_agent_name(s), on: self.chat_title(s), doing, mood, opens: Opens::Chat(s.id), at_ms: super::frame::chat_since(s), made_ms: s.created_ms }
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
        let crews = self.map_crews().len();
        let said = [(crews > 0).then(|| plural(crews, "team")), Some(plural(teams.len(), "project"))];
        div().set(Type::Subheadline).text_color(p.secondary).child(said.into_iter().flatten().collect::<Vec<_>>().join(" · ")).into_any_element()
    }

    pub(crate) fn map_el(&self, cx: &mut Context<Self>) -> AnyElement {
        let (teams, quiet) = self.teams();
        let room = self.map_w.get() - f32::from(theme::z(super::frame::GUTTER * 2.));
        let calls = self.crew_calls();
        let mut crews = self.map_crews();
        crews.sort_by_key(|t| !calls.iter().any(|c| c.from == t.id || c.to == t.id));
        let states: Vec<super::teams::State> = crews.iter().map(|t| self.crew_work(t, |x| self.on_board(x))).collect();
        let own: Vec<Vec<&super::teams::Job>> = crews.iter().zip(&states).map(|(t, s)| self.jobs_apart(t, s).into_iter().filter(|j| super::teams::job_order(j.mark) <= 1).collect()).collect();
        let mut free: Vec<usize> = (0..teams.len()).collect();
        let mut blocks: Vec<Block> = Vec::new();
        for (k, t) in crews.iter().enumerate() {
            let repos = self.crew_repos(t);
            let (mine, rest): (Vec<usize>, Vec<usize>) = free.into_iter().partition(|i| repos.contains(&teams[*i].repo));
            free = rest;
            let runs = (!own[k].is_empty()).then_some(Hang::Runs);
            blocks.push(Block { crew: Some(k), hung: runs.into_iter().chain(mine.into_iter().map(Hang::Project)).collect(), cols: 1, tucked: Vec::new() });
        }
        let (gap, least) = (f32::from(theme::z(GAP)), f32::from(theme::z(CARD_LEAST)));
        let holds = |w: f32, card: f32| (((w + gap) / (card + gap)).floor() as usize).max(1);
        let most = if crews.is_empty() {
            let across = holds(room, f32::from(theme::z(CARD))).min(free.len());
            let mut stacks: Vec<(f32, Vec<Hang>)> = (0..across).map(|_| (0., Vec::new())).collect();
            for i in free {
                let Some((tall, stack)) = stacks.iter_mut().min_by(|a, b| a.0.total_cmp(&b.0)) else { continue };
                stack.push(Hang::Project(i));
                *tall += project_tall(&teams[i]);
            }
            blocks.extend(stacks.into_iter().map(|(_, hung)| Block { crew: None, hung, cols: 1, tucked: Vec::new() }));
            across.max(1)
        } else {
            blocks.extend(free.into_iter().map(|i| Block { crew: None, hung: vec![Hang::Project(i)], cols: 1, tucked: Vec::new() }));
            holds(room / LEGIBLE, least)
        };
        for b in blocks.iter_mut().filter(|b| b.crew.is_some()) {
            b.cols = b.hung.len().clamp(1, most);
        }
        let mut rows = in_rows(&blocks.iter().map(|b| b.cols).collect::<Vec<_>>(), most);
        if let Some(last) = crews.len().checked_sub(1).and_then(|k| rows.iter().position(|r| r.contains(&k))) {
            let hang = |k: Option<usize>, h: &Hang| match h {
                Hang::Runs => 78. * k.map_or(0, |k| own[k].len().min(RUNS)) as f32,
                Hang::Project(i) => project_tall(&teams[*i]),
            };
            let tall = |b: &Block| b.crew.map_or(0., |_| 130.) + b.hung.iter().map(|h| hang(b.crew, h)).sum::<f32>();
            let mut cols: Vec<(usize, f32)> = rows[last].iter().filter(|i| blocks[**i].cols == 1).map(|i| (*i, tall(&blocks[*i]))).collect();
            if !cols.is_empty() {
                for i in rows.drain(last + 1..).flatten().collect::<Vec<_>>() {
                    let high = tall(&blocks[i]);
                    let at = shortest(&cols);
                    cols[at].1 += high;
                    let more: Vec<usize> = blocks[i].hung.iter().filter_map(|h| if let Hang::Project(n) = h { Some(*n) } else { None }).collect();
                    blocks[cols[at].0].tucked.extend(more);
                }
            }
        }
        let across = rows.iter().map(|r| r.iter().map(|i| blocks[*i].cols).sum::<usize>()).max().unwrap_or(1);
        let by = if crews.is_empty() { 1. } else { (room / (least * across as f32 + gap * (across - 1) as f32)).clamp(LEGIBLE, 1.) };
        let agents: Vec<Vec<Agent>> = teams.iter().map(|t| self.team_agents(t)).collect();
        let drawn = theme::scaled(by, || self.map_tree(&Tree { teams: &teams, agents: &agents, crews: &crews, states: &states, own: &own, blocks: &blocks, rows: &rows, calls: &calls, across, room }, cx));
        let p = self.palette.get();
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
                    .flex_shrink_0()
                    .pt(theme::z(28.))
                    .items_center()
                    .child(drawn)
                    .when(blocks.is_empty(), |d| d.child(div().pt(theme::z(24.)).set(Type::Body).text_color(p.secondary).child("Nothing has run today")))
                    .when(!quiet.is_empty(), |d| d.child(div().w_full().pt(theme::z(28.)).set(Type::Subheadline).text_color(p.tertiary).text_center().child(format!("Quiet today: {}", quiet_names(&quiet))))),
            )
            .into_any_element()
    }

    fn map_tree(&self, m: &Tree<'_>, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let gap = f32::from(theme::z(GAP));
        let span = |cols: usize, each: f32| each * cols as f32 + gap * (cols.max(1) - 1) as f32;
        let each = ((m.room - gap * (m.across - 1) as f32) / m.across as f32).min(f32::from(theme::z(CARD_MOST))).floor();
        let you = each.max(f32::from(theme::z(380.))).min(m.room);
        let width = |row: &[usize]| row.iter().map(|i| span(m.blocks[*i].cols, each)).sum::<f32>() + gap * (row.len().max(1) - 1) as f32;
        let wide = m.rows.iter().map(|r| width(r)).fold(you, f32::max);
        let lefts: Vec<Vec<f32>> = m
            .rows
            .iter()
            .map(|row| {
                let mut x = (wide - width(row)) / 2.;
                row.iter()
                    .map(|i| {
                        let at = x;
                        x += span(m.blocks[*i].cols, each) + gap;
                        at
                    })
                    .collect()
            })
            .collect();
        let mids: Vec<Vec<f32>> = m.rows.iter().zip(&lefts).map(|(row, at)| row.iter().zip(at).map(|(i, x)| (x + span(m.blocks[*i].cols, each) / 2.).floor()).collect()).collect();
        let near = f32::from(theme::z(NEAR));
        let middle = (wide / 2.).floor();
        let stem = mids.first().into_iter().flatten().copied().find(|x| (x - middle).abs() <= near).unwrap_or(middle);
        let row_of = |id: &str| m.rows.iter().position(|r| r.iter().any(|i| m.blocks[*i].crew.is_some_and(|k| m.crews[k].id == id)));
        let leads = |id: &str| m.rows.iter().any(|r| r.first().and_then(|i| m.blocks[*i].crew).is_some_and(|k| m.crews[k].id == id));
        let mut lanes: Vec<Vec<&str>> = vec![Vec::new(); m.rows.len()];
        let mut wires: Vec<Wire> = Vec::new();
        for c in m.calls {
            let (Some(a), Some(b)) = (row_of(&c.from), row_of(&c.to)) else { continue };
            if a.abs_diff(b) > 1 {
                continue;
            }
            let lane = &mut lanes[a.max(b)];
            let n = lane.iter().position(|f| *f == c.from).unwrap_or_else(|| {
                lane.push(&c.from);
                lane.len() - 1
            });
            wires.push(Wire { from: c.from.clone(), to: c.to.clone(), live: c.live, lane: n, way: b.cmp(&a), edge: leads(if a < b { &c.from } else { &c.to }) });
        }

        let under = self.teams_page.under.as_deref();
        wires.retain(|w| shown(w, under));

        let line = || div().absolute().bg(p.tertiary.opacity(0.45));
        let trunk = -f32::from(theme::z(TRUNK));
        let last = m.rows.len().saturating_sub(1);
        let mut tree = v_flex().relative().w(px(wide)).flex_shrink_0().child(div().w_full().pl(px((stem - you / 2.).clamp(0., wide - you))).child(self.you_card(self.tally(|x| self.on_board(x)), px(you), cx)));
        for (r, row) in m.rows.iter().enumerate() {
            let top = f32::from(theme::z(if r == 0 { LINK } else { GAP * 2. }));
            let under = f32::from(theme::z(LINK + if lanes[r].is_empty() { 0. } else { LANE * (lanes[r].len() + 1) as f32 }));
            let here = &mids[r];
            let (mut from, mut to) = (here.first().copied().unwrap_or(stem), here.last().copied().unwrap_or(stem));
            if r == 0 {
                (from, to) = (from.min(stem), to.max(stem));
            }
            let asides: Vec<f32> = row.iter().zip(&lefts[r]).filter(|(i, _)| !m.blocks[**i].tucked.is_empty()).map(|(_, x)| x - gap / 2.).collect();
            from = asides.iter().copied().fold(from, f32::min);
            if last > 0 {
                from = trunk;
            }
            let bus = div()
                .relative()
                .w_full()
                .h(px(top + under))
                .when(r == 0, |d| d.child(line().left(px(stem)).top_0().w(px(1.)).h(px(top))))
                .child(line().left(px(from)).top(px(top)).h(px(1.)).w(px(to - from + 1.)))
                .children(here.iter().chain(&asides).map(|x| line().left(px(*x)).top(px(top)).w(px(1.)).h(px(under))));
            let side = line().left(px(trunk)).w(px(1.));
            let side = (last > 0).then(|| match r {
                0 => side.top(px(top)).bottom_0(),
                _ if r < last => side.top_0().bottom_0(),
                _ => side.top_0().h(px(top)),
            });
            let mut cards = h_flex().w_full().justify_center().items_start().gap(px(gap));
            for i in row {
                cards = cards.child(self.map_column(m, &m.blocks[*i], each, cx));
            }
            tree = tree.child(v_flex().relative().w_full().flex_shrink_0().children(side).child(bus).child(cards));
        }
        tree.children((!wires.is_empty()).then(|| calls_drawn(self.map_places.clone(), wires, &p))).into_any_element()
    }

    pub(crate) fn map_under(&mut self, team: &str, on: bool) {
        let under = &mut self.teams_page.under;
        if on {
            *under = Some(team.to_owned());
        } else if under.as_deref() == Some(team) {
            *under = None;
        }
    }

    fn map_column(&self, m: &Tree<'_>, b: &Block, each: f32, cx: &mut Context<Self>) -> AnyElement {
        let block = self.map_block(m, b, each, cx);
        let Some(end) = b.tucked.len().checked_sub(1) else { return block };
        let p = self.palette.get();
        let (aside, room, turn) = (f32::from(theme::z(GAP)) / 2., f32::from(theme::z(GAP * 1.5)), f32::from(theme::z(28.)));
        let line = || div().absolute().left(px(-aside)).bg(p.tertiary.opacity(0.45));
        let mut col = v_flex().flex_shrink_0().child(div().relative().child(block).child(line().top_0().bottom_0().w(px(1.))));
        for (n, i) in b.tucked.iter().enumerate() {
            let down = line().top_0().w(px(1.));
            let under = m.teams[*i].goals.iter().take(GOALS).fold(v_flex().w(px(each)).child(self.team_card(&m.teams[*i], &m.agents[*i], each, cx)), |col, g| col.child(self.link(&p)).child(self.goal_node(g, cx)));
            col = col.child(
                div()
                    .relative()
                    .pt(px(room))
                    .child(under)
                    .child(if n < end { down.bottom_0() } else { down.h(px(room + turn)) })
                    .child(line().top(px(room + turn)).w(px(aside)).h(px(1.))),
            );
        }
        col.into_any_element()
    }

    fn map_block(&self, m: &Tree<'_>, b: &Block, each: f32, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let gap = f32::from(theme::z(GAP));
        let wide = each * b.cols as f32 + gap * (b.cols - 1) as f32;
        let mut cols: Vec<Div> = (0..b.cols).map(|_| v_flex().w(px(each)).flex_shrink_0()).collect();
        for (n, h) in b.hung.iter().enumerate() {
            let mut col = std::mem::replace(&mut cols[n % b.cols], div());
            if n >= b.cols {
                col = if b.crew.is_some() { col.child(self.link(&p)) } else { col.child(div().h(theme::z(GAP * 1.5))) };
            }
            cols[n % b.cols] = match h {
                Hang::Project(i) => m.teams[*i].goals.iter().take(GOALS).fold(col.child(self.team_card(&m.teams[*i], &m.agents[*i], each, cx)), |col, g| col.child(self.link(&p)).child(self.goal_node(g, cx))),
                Hang::Runs => {
                    let Some(k) = b.crew else { continue };
                    let over = m.own[k].len().saturating_sub(RUNS);
                    let id = m.crews[k].id.clone();
                    let more = (over > 0).then(|| {
                        div()
                            .id(SharedString::from(format!("map-more-{id}")))
                            .test_support()
                            .cursor_pointer()
                            .set(Type::Subheadline)
                            .text_color(p.secondary)
                            .child(format!("{over} more"))
                            .on_click(cx.listener(move |this, _, _, cx| this.open_room(&id, cx)))
                    });
                    col.child(v_flex().w_full().gap(theme::z(8.)).children(m.own[k].iter().take(RUNS).map(|j| self.run_node(m.crews[k], j, cx))).children(more))
                }
            };
        }
        let hung = h_flex().w_full().items_start().gap(px(gap)).children(cols);
        let Some(k) = b.crew else { return div().w(px(wide)).flex_shrink_0().child(hung).into_any_element() };
        let t = m.crews[k];
        let under = t.id.clone();
        let on = super::teams::OnMap { key: format!("{}{}", super::teams::CREW, t.id), line: b.hung.is_empty() };
        let card = f32::from(theme::z(CARD_MOST)).min(wide).max(each);
        let line = || div().absolute().bg(p.tertiary.opacity(0.45));
        let fork = f32::from(theme::z(LINK));
        let mid = |n: usize| (each / 2. + (each + gap) * n as f32).floor();
        let joint = if b.cols == 1 {
            self.link(&p)
        } else {
            div()
                .relative()
                .w_full()
                .h(px(fork * 2.))
                .child(line().left(px((wide / 2.).floor())).top_0().w(px(1.)).h(px(fork)))
                .child(line().left(px(mid(0))).top(px(fork)).h(px(1.)).w(px(mid(b.cols - 1) - mid(0) + 1.)))
                .children((0..b.cols).map(|n| line().left(px(mid(n))).top(px(fork)).w(px(1.)).h(px(fork))))
        };
        v_flex()
            .relative()
            .w(px(wide))
            .flex_shrink_0()
            .items_center()
            .child(placed(self.map_places.clone(), format!("{BLOCK}{}", t.id)))
            .child(
                div()
                    .id(SharedString::from(format!("map-over-{}", t.id)))
                    .w(px(card))
                    .on_hover(cx.listener(move |this, on: &bool, _, cx| {
                        this.map_under(&under, *on);
                        cx.notify();
                    }))
                    .child(self.crew_card(t, format!("map-crew-{}", t.id), &m.states[k], Some(on), cx)),
            )
            .when(!b.hung.is_empty(), |d| d.child(joint).child(hung))
            .into_any_element()
    }

    fn map_crews(&self) -> Vec<&tessel_proto::team::Team> {
        let all = self.crews().iter();
        all.filter(|t| self.on_board(&super::frame::Thing::Team(t))).collect()
    }

    pub(crate) fn jobs_apart<'a>(&self, t: &tessel_proto::team::Team, s: &'a super::teams::State) -> Vec<&'a super::teams::Job> {
        let repos = self.crew_repos(t);
        let apart = |j: &&super::teams::Job| match &j.does {
            super::teams::Doing::Run(s) => self.model.sessions.iter().find(|x| x.id == *s).is_some_and(|x| !repos.iter().any(|r| r == chat_repo(x))),
            super::teams::Doing::Task(_) => false,
        };
        s.jobs.iter().filter(apart).collect()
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
        let line = run_line(j, who.map(|m| m.name.as_str()));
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
                    .child(div().flex_1().min_w_0().truncate().when(j.code, |d| d.set(Type::Code)).text_color(if asks { p.label } else { p.secondary }).child(line))
                    .children(who.map(|m| face(&super::teams::face_key(t, m), theme::z(16.), if asks { Mood::Needs } else { Mood::Working }, &p))),
            )
            .into_any_element()
    }

    fn link(&self, p: &Palette) -> Div {
        h_flex().w_full().h(theme::z(LINK)).justify_center().child(div().w(px(1.)).h_full().bg(p.tertiary.opacity(0.45)))
    }

    fn you_card(&self, sum: Tally, w: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let broken = self.map_crews().into_iter().find(|t| !t.problems.is_empty()).map(|t| t.name.clone());
        let tasks = self.tasks.iter().filter(|t| self.wants_you(t) && self.in_board(&t.repo)).map(super::frame::Thing::Task);
        let chats = self.run_chats().filter(|s| self.chat_wants(s) && self.chat_on_board(s)).map(super::frame::Thing::Chat);
        let longest = tasks.chain(chats).min_by_key(|x| self.order_of(x, super::frame::Mark::Needs)).and_then(|x| match x {
            super::frame::Thing::Task(t) => Some(t.title.clone()),
            super::frame::Thing::Chat(s) => Some(self.chat_title(s)),
            super::frame::Thing::Team(_) => None,
        });
        let first = broken.or(longest);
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
        let sum = self.repo_tally(&team.repo);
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
            .when(!steps.is_empty() && !over && !g.state.finished(), |d| d.child(div().w_full().h(theme::z(3.)).rounded_full().bg(p.fill).child(div().h_full().rounded_full().bg(p.secondary).w(relative(share)))))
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

fn project_tall(t: &Team<'_>) -> f32 {
    200. + 96. * t.goals.len().min(GOALS) as f32
}

fn shortest(cols: &[(usize, f32)]) -> usize {
    (0..cols.len()).rev().min_by(|a, b| cols[*a].1.total_cmp(&cols[*b].1)).unwrap_or(0)
}

fn run_line(j: &super::teams::Job, who: Option<&str>) -> String {
    if j.mark == super::frame::Mark::Working {
        return who.map_or_else(|| "Working".into(), |w| format!("{w} working"));
    }
    j.line.replace('`', "")
}

fn in_rows(cols: &[usize], most: usize) -> Vec<Vec<usize>> {
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut held = 0;
    for (i, n) in cols.iter().enumerate() {
        match rows.last_mut() {
            Some(row) if held + n <= most => row.push(i),
            _ => {
                rows.push(vec![i]);
                held = 0;
            }
        }
        held += n;
    }
    rows
}

fn shown(w: &Wire, under: Option<&str>) -> bool {
    w.live || under.is_some_and(|t| w.from == t || w.to == t)
}

fn label_leg(legs: &[(f32, f32, f32)], wide: f32) -> Option<(f32, f32, f32)> {
    let long = |l: &(f32, f32, f32)| (l.1 - l.0).abs();
    let fits = legs.iter().filter(|l| long(l) >= wide).min_by(|a, b| long(a).total_cmp(&long(b)));
    fits.or_else(|| legs.iter().max_by(|a, b| long(a).total_cmp(&long(b)))).copied()
}

fn calls_drawn(places: Places, wires: Vec<Wire>, p: &Palette) -> impl IntoElement {
    use std::cmp::Ordering;
    let (quiet, live, words, page) = (p.tertiary, theme::working(p), p.secondary, p.window);
    let (letters, tall, pad) = (theme::z(11.), theme::z(14.), theme::z(5.));
    let (lane, gutter) = (f32::from(theme::z(LANE)), f32::from(theme::z(GAP)) / 2.);
    canvas(
        |_, _, _| (),
        move |_, (), window, cx| {
            let places = places.borrow();
            let mut said: Vec<(&str, bool, Vec<(f32, f32, f32)>)> = Vec::new();
            let at = |kind: &str, id: &str| places.get(&format!("{kind}{id}")).map(|b| [b.origin.x, b.origin.y, b.size.width, b.size.height].map(f32::from));
            for c in &wires {
                let (Some(a), Some(b)) = (at(super::teams::CREW, &c.from), at(super::teams::CREW, &c.to)) else { continue };
                let (Some(from), Some(to)) = (at(BLOCK, &c.from), at(BLOCK, &c.to)) else { continue };
                let step = lane * c.lane as f32;
                let lower = if c.way == Ordering::Greater { b[1] } else { a[1] };
                let y = lower - step - lane * 1.5;
                let right = b[0] > a[0];
                let out = a[0] + a[2] * if right { 0.75 } else { 0.25 };
                let into = b[0] + if right { b[2] * 0.18 + step } else { b[2] * 0.82 - step };
                let beside = |block: [f32; 4], card: [f32; 4], toward: bool| {
                    let nudge = 3. * c.lane as f32;
                    if toward || c.edge { (block[0] + block[2] + gutter - nudge, card[0] + card[2]) } else { (block[0] - gutter + nudge, card[0]) }
                };
                let path: Vec<(f32, f32)> = match c.way {
                    Ordering::Equal => vec![(out, a[1]), (out, y), (into, y), (into, b[1])],
                    Ordering::Greater => {
                        let (x, side) = beside(from, a, right);
                        let half = a[1] + a[3] / 2. + step;
                        vec![(side, half), (x, half), (x, y), (into, y), (into, b[1])]
                    }
                    Ordering::Less => {
                        let (x, side) = beside(to, b, !right);
                        let half = b[1] + b[3] / 2. + step;
                        vec![(out, a[1]), (out, y), (x, y), (x, half), (side, half)]
                    }
                };
                let flat = path.windows(2).filter(|l| l[0].1 == l[1].1).map(|l| (l[0].0, l[1].0, l[0].1));
                match said.iter_mut().find(|s| (s.0, s.1) == (c.from.as_str(), c.live)) {
                    Some(s) => s.2.extend(flat),
                    None => said.push((&c.from, c.live, flat.collect())),
                }
                let (ink, w) = if c.live { (live, 1.5) } else { (quiet, 1.) };
                for (n, leg) in path.windows(2).enumerate() {
                    let ends = n + 2 == path.len();
                    let ((x0, y0), (x1, y1)) = (leg[0], leg[1]);
                    let along = y0 == y1;
                    let len = (x1 - x0).abs() + (y1 - y0).abs() - if ends { 1. } else { 0. };
                    let back = if along { x1 < x0 } else { y1 < y0 };
                    let (on, off) = if c.live { (len.max(1.), 0.) } else { (3., 3.) };
                    let mut k = 0.;
                    while k < len {
                        let l = on.min(len - k);
                        let s = if back { -(k + l) } else { k };
                        let dash = if along { Bounds::new(point(px(x0 + s), px(y0)), size(px(l), px(w))) } else { Bounds::new(point(px(x0), px(y0 + s)), size(px(w), px(l))) };
                        window.paint_quad(gpui_kit::fill(dash, ink));
                        k += on + off;
                    }
                }
                let (Some(&(x, y)), Some(&(px0, py0))) = (path.last(), path.iter().rev().nth(1)) else { continue };
                let (dx, dy) = ((x - px0).signum() * f32::from(u8::from(x != px0)), (y - py0).signum() * f32::from(u8::from(y != py0)));
                let tip = lane * 0.36;
                let (cx0, cy0) = if dx == 0. { (x + w / 2., y) } else { (x, y + w / 2.) };
                let back = |side: f32| point(px(cx0 - dx * tip * 1.6 + dy * side * tip), px(cy0 - dy * tip * 1.6 + dx * side * tip));
                let mut head = gpui_kit::PathBuilder::fill();
                head.move_to(back(-1.));
                head.line_to(back(1.));
                head.line_to(point(px(cx0), px(cy0)));
                head.close();
                if let Ok(path) = head.build() {
                    window.paint_path(path, ink);
                }
            }
            for (_, on, legs) in &said {
                let word = if *on { "calling" } else { "can call" };
                let style = gpui_kit::TextStyle { color: if *on { live } else { words }, ..window.text_style() };
                let line = window.text_system().shape_line(word.into(), letters, &[style.to_run(word.len())], None);
                let wide = line.width() + pad * 2.;
                let Some((x0, x1, y)) = label_leg(legs, f32::from(wide) + 8.) else { continue };
                let from = point(px((x0 + x1) / 2.) - wide / 2., px(y) - tall / 2.);
                window.paint_quad(gpui_kit::fill(Bounds::new(from, size(wide, tall)), page));
                let _ = line.paint(point(from.x + pad, from.y), tall, gpui_kit::TextAlign::Left, None, window, cx);
            }
        },
    )
    .absolute()
    .inset_0()
}

fn listed<'a>(agents: &'a [Agent], goals: &[&str]) -> Vec<&'a Agent> {
    let mut out: Vec<&Agent> = agents.iter().filter(|a| a.mood == Mood::Needs || (a.mood == Mood::Working && !goals.contains(&a.key.as_str()))).collect();
    out.sort_by_cached_key(|a| if a.mood == Mood::Needs { (0, super::frame::longest(a.at_ms, a.made_ms, &a.key)) } else { (1, super::frame::newest(a.at_ms, a.made_ms, &a.key)) });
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
    use super::{Agent, Mood, Opens, Wire, in_rows, label_leg, listed, run_line, shortest, shown};

    #[test]
    fn who_can_call_whom_shows_only_under_the_pointer() {
        let w = |live| Wire { from: "deadlines".into(), to: "gdpr".into(), live, lane: 0, way: std::cmp::Ordering::Equal, edge: false };
        assert!(!shown(&w(false), None) && !shown(&w(false), Some("general")));
        assert!(shown(&w(false), Some("deadlines")) && shown(&w(false), Some("gdpr")));
        assert!(shown(&w(true), None), "a call that runs now is news");
    }

    #[test]
    fn a_link_is_named_where_the_words_fit() {
        assert_eq!(label_leg(&[(10., 210., 5.), (90., 10., 5.), (0., 20., 9.)], 60.), Some((90., 10., 5.)));
        assert_eq!(label_leg(&[(0., 20., 9.), (0., 30., 9.)], 60.), Some((0., 30., 9.)));
        assert_eq!(label_leg(&[], 60.), None);
    }

    #[test]
    fn a_run_says_who_is_on_it() {
        use super::super::{frame::Mark, teams::{Doing, Job}};
        let job = |mark, line: &str| Job { does: Doing::Task("t".into()), title: String::new(), mark, live: false, who: None, line: line.into(), at_ms: 0, made_ms: 0, code: false };
        assert_eq!(run_line(&job(Mark::Working, "Check"), Some("Checker")), "Checker working");
        assert_eq!(run_line(&job(Mark::Working, "Check"), None), "Working");
        assert_eq!(run_line(&job(Mark::Needs, "Send `reply.md`"), Some("Writer")), "Send reply.md");
    }

    #[test]
    fn teams_that_dont_fit_go_to_the_next_row() {
        assert_eq!(in_rows(&[2, 1, 1, 1, 1], 6), [vec![0, 1, 2, 3, 4]]);
        assert_eq!(in_rows(&[2, 1, 1, 1, 1], 4), [vec![0, 1, 2], vec![3, 4]]);
        assert_eq!(in_rows(&[4, 1], 4), [vec![0], vec![1]]);
        assert!(in_rows(&[], 3).is_empty());
    }

    #[test]
    fn a_project_of_no_team_goes_under_the_shortest_column() {
        assert_eq!(shortest(&[(0, 420.), (2, 130.), (3, 210.)]), 1);
        assert_eq!(shortest(&[(0, 420.), (2, 130.), (3, 130.)]), 2);
    }

    #[test]
    fn a_project_lists_what_needs_you_before_what_is_working() {
        let agent = |key: &str, mood: Mood, at_ms: u64| Agent { key: key.into(), role: String::new(), on: String::new(), doing: String::new(), mood, opens: Opens::Task(key.into()), at_ms, made_ms: 0 };
        let all = [agent("old", Mood::Working, 1), agent("ask", Mood::Needs, 0), agent("new", Mood::Working, 5), agent("goal", Mood::Working, 9), agent("done", Mood::Done, 9)];
        assert_eq!(listed(&all, &["goal"]).iter().map(|a| a.key.as_str()).collect::<Vec<_>>(), ["ask", "new", "old"]);
    }
}
