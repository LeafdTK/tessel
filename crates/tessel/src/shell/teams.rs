use super::board::page;
use super::face::{Mood, face};
use super::frame::{Mark, Thing, mark};
use super::map::{Tally, plural};
use super::task_page::{Body, Head, detail_tab, pieces};
use super::team::rail_part;
use super::*;
use gpui_kit::component::Icon;
use tessel_proto::task::{Task, TaskState};
use tessel_proto::team::{Member, Team as Crew};
use tessel_proto::{Request, Response, Trigger, Workflow};

pub(crate) const CREW: &str = "crew:";
const CARD_W: f32 = 300.;
const GAP: f32 = 16.;
const FACES: usize = 6;
const ROWS: usize = 12;
const LISTED: usize = 6;
const SEARCH_FROM: usize = 9;
const REMEMBERED: usize = 6;
const WEEK_MS: u64 = 7 * 86_400_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Room {
    #[default]
    Work,
    Chat,
}

pub(crate) struct Teams {
    pub(crate) here: Option<Vec<Crew>>,
    pub(crate) shelf: Vec<Crew>,
    pub(crate) drafts: Vec<tessel_proto::team::TeamDraft>,
    pub(crate) search: Entity<InputState>,
    pub(crate) ask: Entity<InputState>,
    pub(crate) ask_for: Option<String>,
    pub(crate) kept: HashMap<String, String>,
    pub(crate) kind: Option<String>,
    pub(crate) adding: Option<String>,
    pub(crate) removing: Option<String>,
    pub(crate) room: Room,
    pub(crate) wrong: Option<String>,
    pub(crate) form: Option<super::team_form::TeamForm>,
    pub(crate) under: Option<String>,
}

impl Teams {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Shell>) -> Teams {
        Teams {
            here: None,
            shelf: Vec::new(),
            drafts: Vec::new(),
            search: cx.new(|cx| InputState::new(window, cx).placeholder("Find a team")),
            ask: cx.new(|cx| InputState::new(window, cx)),
            ask_for: None,
            kept: HashMap::new(),
            kind: None,
            adding: None,
            removing: None,
            room: Room::Work,
            wrong: None,
            form: None,
            under: None,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Doing {
    Run(SessionId),
    Task(String),
}

#[derive(Clone, Debug)]
pub(crate) struct Job {
    pub does: Doing,
    pub title: String,
    pub mark: Mark,
    pub live: bool,
    pub who: Option<String>,
    pub line: String,
    pub at_ms: u64,
    pub made_ms: u64,
    pub code: bool,
}

impl Job {
    fn age(&self) -> super::frame::Newest {
        match &self.does {
            Doing::Run(s) => super::frame::newest(self.at_ms, self.made_ms, s),
            Doing::Task(t) => super::frame::newest(self.at_ms, self.made_ms, t),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Call {
    pub from: String,
    pub to: String,
    pub live: bool,
}

pub(crate) struct OnMap {
    pub key: String,
    pub line: bool,
}

pub(crate) struct State {
    pub jobs: Vec<Job>,
    pub tally: Tally,
    pub done: usize,
}

fn clock(h: u32, m: u32) -> String {
    format!("{h}:{m:02}")
}

fn nth(n: u32) -> String {
    let end = match (n % 100, n % 10) {
        (11..=13, _) => "th",
        (_, 1) => "st",
        (_, 2) => "nd",
        (_, 3) => "rd",
        _ => "th",
    };
    format!("{n}{end}")
}

pub(crate) fn cron_words(at: &str) -> String {
    let parts: Vec<&str> = at.split_whitespace().collect();
    let [min, hour, dom, month, dow] = parts.as_slice() else { return "On a schedule".into() };
    let day = |d: &str| ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"].get(d.parse::<usize>().unwrap_or(99)).map(|d| format!("{d}s"));
    let time = min.parse::<u32>().ok().zip(hour.parse::<u32>().ok()).map(|(m, h)| clock(h, m));
    match (*dom, *month, *dow, time) {
        ("*", "*", "*", Some(t)) => format!("Every day at {t}"),
        ("*", "*", "1-5" | "MON-FRI" | "mon-fri", Some(t)) => format!("Weekdays at {t}"),
        ("*", "*", d, Some(t)) if day(d).is_some() => format!("{} at {t}", day(d).unwrap_or_default()),
        (d, "*", "*", Some(t)) if d.parse::<u32>().is_ok() => format!("Monthly on the {} at {t}", nth(d.parse().unwrap_or_default())),
        ("*", "*", "*", None) if *hour == "*" => match (min.parse::<u32>().ok(), min.strip_prefix("*/")) {
            (Some(0), _) => "Every hour".into(),
            (Some(m), _) => format!("Every hour at {m} past"),
            (_, Some(n)) => format!("Every {n} minutes"),
            _ => "On a schedule".into(),
        },
        _ => "On a schedule".into(),
    }
}

pub(crate) fn starts_when(t: &Trigger) -> String {
    match t {
        Trigger::Cron { at } => cron_words(at),
        Trigger::Files { paths, .. } => format!("When {} changes", paths.join(" or ")),
        Trigger::Label { label, .. } => format!("When an issue is labeled {label}"),
        Trigger::Unknown => "By itself".into(),
    }
}

pub(crate) fn joined(all: &[String]) -> String {
    match all {
        [] => String::new(),
        [one] => one.clone(),
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    }
}

pub(crate) fn problem_words(said: &str, named: impl Fn(&str) -> Option<String>) -> String {
    let called = said.split_once(": it calls ").and_then(|(flow, to)| Some((flow, to.strip_suffix(NOT_CALLED)?)));
    called.map_or_else(|| sentence(said), |(flow, to)| format!("{} calls {}, but this team can't call it", sentence(flow), named(to).unwrap_or_else(|| to.to_owned())))
}

pub(crate) fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn in_its_team(said: &str) -> bool {
    said.ends_with(NOT_CALLED) || said.ends_with(", who isn't in the team")
}

fn homely(path: &str, t: &Crew) -> String {
    let home = t.folder.strip_suffix(&format!("/tessel/teams/{}", t.id)).filter(|h| !h.is_empty());
    match home.and_then(|h| path.strip_prefix(h)).filter(|rest| rest.is_empty() || rest.starts_with('/')) {
        Some(rest) => format!("~{rest}"),
        None => super::projects::tilde(path),
    }
}

pub(crate) fn reach(t: &Crew) -> Vec<(bool, String)> {
    let Some(a) = &t.access else { return vec![(true, ANY_REACH.into())] };
    let mut out = vec![(true, "Its own folder".to_owned())];
    out.extend(a.folders.iter().map(|f| (true, homely(f, t))));
    out.extend(a.servers.iter().map(|(s, tools)| (true, super::able::able(s, tools))));
    out.push((a.web, if a.web { "The web" } else { "No web" }.into()));
    out.push((false, "No commands".into()));
    out
}

fn quoted(s: &str) -> String {
    serde_json::Value::String(s.to_owned()).to_string()
}

pub(crate) fn as_yaml(t: &Crew) -> String {
    let mut out = String::new();
    let mut line = |k: &str, v: &str| {
        if !v.is_empty() {
            out.push_str(&format!("{k}: {}\n", quoted(v)));
        }
    };
    line("name", &t.name);
    line("about", &t.about);
    line("goal", &t.goal);
    line("icon", t.icon.as_deref().unwrap_or(""));
    line("kind", t.kind.as_deref().unwrap_or(""));
    if !t.members.is_empty() {
        out.push_str("members:\n");
        for m in &t.members {
            out.push_str(&format!("  - name: {}\n", quoted(&m.name)));
            for (k, v) in [("does", Some(m.does.as_str())), ("model", m.model.as_deref()), ("role", m.role.as_deref())] {
                if let Some(v) = v.filter(|v| !v.is_empty()) {
                    out.push_str(&format!("    {k}: {}\n", quoted(v)));
                }
            }
        }
    }
    let list = |all: &[String]| format!("[{}]", all.iter().map(|a| quoted(a)).collect::<Vec<_>>().join(", "));
    out.push_str(&format!("projects: {}\n", list(&t.projects)));
    if !t.calls.is_empty() {
        out.push_str(&format!("calls: {}\n", list(&t.calls)));
    }
    if let Some(a) = &t.access {
        out.push_str(&format!("access: {}\n", serde_json::to_string(a).unwrap_or_else(|_| "{ private: true }".into())));
    }
    if let Some(n) = t.runs_a_day {
        out.push_str(&format!("runs_a_day: {n}\n"));
    }
    if t.light {
        out.push_str("light: true\n");
    }
    out
}

pub(crate) fn job_order(m: Mark) -> u8 {
    match m {
        Mark::Needs => 0,
        Mark::Working | Mark::Checking => 1,
        Mark::Paused | Mark::Queued | Mark::Draft | Mark::Snoozed => 2,
        Mark::Failed => 3,
        _ => 4,
    }
}

pub(crate) fn tile(t: &Crew, size: f32, p: &Palette) -> Div {
    let s = f32::from(theme::z(size));
    super::avatar::tile(s, s * 0.25, p).child(Icon::empty().path(format!("icons/{}.svg", t.icon.as_deref().unwrap_or("users"))).size(px(s * 0.52)).text_color(p.label))
}

const NOT_CALLED: &str = ", which isn't in the team's calls";

pub(crate) const ANY_REACH: &str = "Files, commands and the web, like any chat";

pub(crate) fn face_key(t: &Crew, m: &Member) -> String {
    format!("{}/{}", t.id, m.name)
}

impl Shell {
    pub(crate) fn crews(&self) -> &[Crew] {
        self.teams_page.here.as_deref().unwrap_or(&[])
    }

    pub(crate) fn crew(&self, id: &str) -> Option<&Crew> {
        self.crews().iter().find(|t| t.id == id)
    }

    pub(crate) fn crew_workflow(&self, id: &str) -> Option<&Workflow> {
        self.crews().iter().flat_map(|t| &t.workflows).find(|w| w.id == id)
    }

    pub(crate) fn crew_at(&self, folder: &str) -> Option<&Crew> {
        self.crews().iter().find(|t| !t.folder.is_empty() && folder.strip_prefix(t.folder.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')))
    }

    pub(crate) fn handed(&self, input: &serde_json::Value) -> Option<(String, String)> {
        let id = input.get("workflow")?.as_str().filter(|_| input.get("op").and_then(|o| o.as_str()) == Some("call"))?;
        let work = self.crew_workflow(id)?.name.clone();
        let to = self.crew(tessel_proto::team::split(id)?.0)?;
        let here = self.stage_pick.as_deref().and_then(|p| p.strip_prefix(CREW)) == Some(to.id.as_str());
        Some((if here { "Started".into() } else { format!("Handed to {}", to.name) }, work))
    }

    pub(crate) fn crew_of_chat(&self, s: &SessionSummary) -> Option<&Crew> {
        let run = self.run_behind(s).and_then(|r| r.run.as_ref()).and_then(|r| r.team()).and_then(|id| self.crew(id));
        run.or_else(|| self.crew_at(super::map::chat_repo(s)))
    }

    fn crew_behind(&self, session: SessionId) -> Option<&Crew> {
        let mut at = Some(session);
        for _ in 0..4 {
            let id = at?;
            if let Some(t) = self.crews().iter().find(|t| t.lead == Some(id)) {
                return Some(t);
            }
            let s = self.model.sessions.iter().find(|s| s.id == id)?;
            if let Some(t) = s.run.as_ref().and_then(|r| r.team()).and_then(|id| self.crew(id)) {
                return Some(t);
            }
            at = s.parent;
        }
        None
    }

    pub(crate) fn crew_calls(&self) -> Vec<Call> {
        let mut out: Vec<Call> = Vec::new();
        for t in self.crews() {
            for to in t.calls_teams() {
                if to != t.id && self.crew(to).is_some() {
                    out.push(Call { from: t.id.clone(), to: to.to_owned(), live: false });
                }
            }
        }
        let going = self.model.sessions.iter().filter_map(|s| Some((s, s.run.as_ref()?))).filter(|(_, r)| !r.done() && r.failed.is_none());
        for (from, to, live) in going.filter_map(|(s, r)| Some((self.crew_behind(r.caller?)?.id.clone(), r.team()?.to_owned(), self.chat_mark(s) == Mark::Working))) {
            match out.iter_mut().find(|c| c.from == from && c.to == to) {
                Some(c) => c.live |= live,
                None if from != to && self.crew(&to).is_some() => out.push(Call { from, to, live }),
                None => {}
            }
        }
        out
    }

    pub(crate) fn ask_teams(&self) {
        self.cmd(Cmd::Ask { tag: "teams", req: Request::Teams });
    }

    pub(crate) fn teams_answer(&mut self, tag: &str, result: Result<Response, String>, cx: &mut Context<Self>) {
        let page = &mut self.teams_page;
        match (tag, result) {
            (_, Ok(Response::Teams { teams, shelf, added, drafts })) => {
                page.adding = None;
                page.wrong = None;
                page.here = Some(teams);
                page.shelf = shelf;
                page.drafts = drafts;
                if let Some(id) = added {
                    self.open_room(&id, cx);
                }
                if tag == "crew.save" {
                    self.team_saved(None, cx);
                }
                let gone = self.stage_pick.as_deref().and_then(|p| p.strip_prefix(CREW)).is_some_and(|id| self.crew(id).is_none());
                if gone {
                    self.stage_pick_now(Some("teams".into()));
                }
            }
            ("crew.save", Err(e)) => self.team_saved(Some(e), cx),
            ("crew.say", Ok(_)) => self.ask_teams(),
            ("teams", Err(_)) if page.here.is_none() => page.here = Some(Vec::new()),
            (_, Err(e)) => {
                page.adding = None;
                page.wrong = Some(e);
            }
            _ => {}
        }
        cx.notify();
    }

    pub(crate) fn open_room(&mut self, id: &str, cx: &mut Context<Self>) {
        self.fresh_room();
        self.stage_pick_now(Some(format!("{CREW}{id}")));
        cx.notify();
    }

    fn fresh_room(&mut self) {
        self.teams_page.room = Room::Work;
        self.teams_page.removing = None;
        self.teams_page.wrong = None;
        self.ask_teams();
    }

    pub(crate) fn crew_repos(&self, t: &Crew) -> Vec<String> {
        let groups = self.groups();
        let all = self.board_projects();
        let mut out: Vec<String> = Vec::new();
        for p in &t.projects {
            let mine: Vec<String> = match groups.iter().find(|g| g.name.eq_ignore_ascii_case(p)) {
                Some(g) => g.repos.clone(),
                None => all.iter().filter(|r| *r == p || super::projects::tilde(r) == *p || super::projects::folder_name(r).eq_ignore_ascii_case(p)).cloned().collect(),
            };
            out.extend(mine);
        }
        out.sort();
        out.dedup();
        out
    }

    fn chat_job(&self, t: &Crew, s: &SessionSummary, seen: Mark) -> Job {
        let run = self.run_behind(s).and_then(|r| r.run.as_ref());
        let mark = if seen == Mark::Done && run.is_some_and(|r| r.failed.is_some()) { Mark::Failed } else { seen };
        let step = run.filter(|r| !r.done()).and_then(|r| r.steps.get(r.at));
        let who = run.filter(|r| !r.done()).and_then(|r| t.workflows.iter().find(|w| w.id == r.workflow).and_then(|w| w.steps.get(r.at)).and_then(|x| x.by.clone()));
        let note = || s.attention.as_ref().and_then(|a| a.note.clone());
        let asks = super::request(s);
        let code = asks.as_ref().is_some_and(|(_, code)| *code);
        let line = match mark {
            Mark::Failed => run.and_then(|r| r.failed.clone()).unwrap_or_default(),
            Mark::Needs if asks.is_some() => asks.map(|(what, _)| what).unwrap_or_default(),
            Mark::Needs => note().unwrap_or_else(|| "Has questions for you".into()),
            Mark::Working => step.map(|x| x.name.clone()).or_else(|| s.activity.as_deref().map(sentence)).unwrap_or_default(),
            _ => String::new(),
        };
        let at_ms = run.and_then(|r| r.finished_ms).unwrap_or_else(|| super::frame::chat_since(s));
        Job { does: Doing::Run(s.id), title: self.chat_title(s), mark, live: mark == Mark::Working, who, line, at_ms, made_ms: s.created_ms, code: mark == Mark::Needs && code }
    }

    fn task_job(&self, crew: &Crew, t: &Task) -> Job {
        let mark = self.mark_of(t);
        let role = if t.walk {
            "test"
        } else {
            match t.state {
                TaskState::Proving => "test",
                TaskState::Checking => "review",
                _ if self.is_goal(t) => "plan",
                _ => "build",
            }
        };
        let live = self.task_live(t);
        let who = (live || mark == Mark::Needs).then(|| crew.members.iter().find(|m| m.role.as_deref() == Some(role)).map(|m| m.name.clone())).flatten();
        let line = match mark {
            Mark::Needs => sentence(&self.need_lead(t, false)),
            Mark::Working | Mark::Checking | Mark::Paused => self.goal_doing(t),
            _ => String::new(),
        };
        Job { does: Doing::Task(t.id.clone()), title: t.title.clone(), mark, live, who, line, at_ms: self.goal_since(t), made_ms: t.created_ms, code: false }
    }

    pub(crate) fn crew_has(&self, t: &Crew, repos: &[String], x: &Thing<'_>) -> bool {
        match x {
            Thing::Task(k) => repos.contains(&k.repo),
            Thing::Chat(s) => repos.iter().any(|r| r == super::map::chat_repo(s)) || self.crew_of_chat(s).is_some_and(|c| c.id == t.id),
            Thing::Team(c) => c.id == t.id,
        }
    }

    pub(crate) fn crew_state(&self, t: &Crew) -> State {
        self.crew_work(t, |_| true)
    }

    pub(crate) fn crew_work(&self, t: &Crew, here: impl Fn(&Thing<'_>) -> bool) -> State {
        let repos = self.crew_repos(t);
        let mine: Vec<(Thing<'_>, Mark)> = self.sorted(self.things().into_iter().filter(|(x, _)| here(x) && self.crew_has(t, &repos, x)).collect());
        let tally = Tally::of(mine.iter().map(|(_, m)| *m));
        let mut jobs: Vec<Job> = Vec::new();
        for (x, m) in &mine {
            match x {
                Thing::Task(k) => jobs.push(self.task_job(t, k)),
                Thing::Chat(s) if s.run.is_some() || !matches!(m, Mark::Done | Mark::Fix) => jobs.push(self.chat_job(t, s, *m)),
                _ => {}
            }
        }
        let over = self.model.sessions.iter().filter(|s| s.archived_ms.is_none() && s.run.as_ref().is_some_and(|r| r.team() == Some(t.id.as_str()) && (r.done() || r.failed.is_some())));
        for s in over {
            if !jobs.iter().any(|j| matches!(j.does, Doing::Run(id) if id == s.id)) {
                jobs.push(self.chat_job(t, s, Mark::Done));
            }
        }
        jobs.sort_by_cached_key(|j| (job_order(j.mark), (j.mark == Mark::Done).then(|| j.age())));
        let since = now_ms().saturating_sub(WEEK_MS);
        let done = jobs.iter().filter(|j| j.mark == Mark::Done && j.at_ms >= since).count();
        State { tally, done, jobs }
    }

    fn mood_of(&self, m: &Member, s: &State) -> Mood {
        let mine = |j: &&Job| j.who.as_deref().is_some_and(|w| w.eq_ignore_ascii_case(&m.name));
        match s.jobs.iter().filter(mine).map(|j| job_order(j.mark)).min() {
            Some(0) => Mood::Needs,
            Some(1) => Mood::Working,
            _ => Mood::Waiting,
        }
    }

    pub(crate) fn crew_faces(&self, t: &Crew, s: Option<&State>, size: f32) -> Div {
        let p = self.palette.get();
        let over = t.members.len().saturating_sub(FACES);
        h_flex()
            .gap(theme::z(6.))
            .items_center()
            .children(t.members.iter().take(FACES).map(|m| face(&face_key(t, m), theme::z(size), s.map_or(Mood::Working, |s| self.mood_of(m, s)), &p)))
            .when(over > 0, |d| d.child(div().set(Type::Subheadline).text_color(p.secondary).child(format!("+{over}"))))
    }

    fn crew_line(&self, t: &Crew, s: &State) -> (Option<(Mark, bool)>, String) {
        if !t.problems.is_empty() {
            return (Some((Mark::Needs, false)), "Needs fixing before it can run".into());
        }
        if let Some(j) = s.jobs.first().filter(|j| job_order(j.mark) <= 1) {
            let said = match (&j.who, j.mark) {
                (Some(w), Mark::Working | Mark::Checking) => format!("{w}: {}", j.title),
                (_, Mark::Needs) if !j.line.is_empty() => j.line.replace('`', ""),
                _ => j.title.clone(),
            };
            return (Some((j.mark, j.live)), said);
        }
        if let Some(on) = t.workflows.iter().flat_map(|w| &w.on).next() {
            return (None, starts_when(on));
        }
        match s.jobs.iter().map(|j| j.at_ms).max() {
            Some(at) => (None, format!("Last worked {} ago", super::stage::age_of(at, now_ms()))),
            None => (None, "Nothing yet".into()),
        }
    }

    fn grid_across(&self) -> usize {
        let room = self.stage_w.get().max(f32::from(theme::z(CARD_W))) - f32::from(theme::z(super::frame::GUTTER * 2.));
        let (card, gap) = (f32::from(theme::z(CARD_W)), f32::from(theme::z(GAP)));
        (((room + gap) / (card + gap)).floor() as usize).clamp(1, 4)
    }

    fn grid(&self, cards: Vec<AnyElement>) -> Div {
        let across = self.grid_across();
        let mut out = v_flex().w_full().gap(theme::z(GAP));
        let mut cards = cards.into_iter().peekable();
        while cards.peek().is_some() {
            let mut row = h_flex().w_full().items_stretch().gap(theme::z(GAP));
            for _ in 0..across {
                row = row.child(div().flex_1().min_w_0().flex().children(cards.next()));
            }
            out = out.child(row);
        }
        out
    }

    pub(crate) fn crew_card(&self, t: &Crew, id: String, s: &State, map: Option<OnMap>, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let (lead, line) = self.crew_line(t, s);
        let lined = map.as_ref().is_none_or(|m| m.line);
        let code = t.problems.is_empty() && s.jobs.first().is_some_and(|j| j.code && j.mark == Mark::Needs);
        let (needs, busy) = (s.tally.asking, s.tally.busy());
        let tight = map.is_some();
        let key = map.map(|m| m.key);
        let zoom = key.clone();
        let asks = needs > 0;
        let open = t.id.clone();
        v_flex()
            .id(SharedString::from(id))
            .test_support()
            .aria_label(SharedString::from(t.name.clone()))
            .relative()
            .w_full()
            .p(theme::z(14.))
            .gap(theme::z(12.))
            .rounded(theme::z(theme::R_CARD))
            .bg(super::cards::card_bg(&p))
            .border_1()
            .border_color(if asks { theme::needs(&p).opacity(0.45) } else { p.separator })
            .cursor_pointer()
            .hover(|d| d.border_color(p.tertiary))
            .on_click(cx.listener(move |this, _, _, cx| match &zoom {
                Some(key) => {
                    this.fresh_room();
                    this.zoom_in(key, key.clone(), cx);
                }
                None => this.open_room(&open, cx),
            }))
            .children(key.map(|key| super::map::placed(self.map_places.clone(), key)))
            .child(
                h_flex()
                    .w_full()
                    .gap(theme::z(10.))
                    .items_center()
                    .child(tile(t, 28., &p))
                    .child(div().flex_1().min_w_0().truncate().set(Type::Headline).text_color(p.label).child(t.name.clone()))
                    .when(t.private(), |d| d.child(Icon::empty().path("icons/lock.svg").size(theme::z(13.)).flex_shrink_0().text_color(p.tertiary))),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap(theme::z(8.))
                    .items_center()
                    .child(self.crew_faces(t, Some(s), 22.).flex_1().min_w_0())
                    .when(needs + busy > 0 && s.done > 0 && !tight, |d| d.child(div().flex_shrink_0().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(format!("{} done in 7 days", s.done)))),
            )
            .when(lined, |d| d.child(
                h_flex()
                    .w_full()
                    .gap(theme::z(8.))
                    .items_center()
                    .children(lead.map(|(m, live)| mark(m, live, &p)))
                    .child(div().flex_1().min_w_0().truncate().set(if code { Type::Code } else { Type::Body }).text_color(if asks { p.label } else { p.secondary }).child(line)),
            ))
            .child(
                h_flex()
                    .w_full()
                    .mt_auto()
                    .pt(theme::z(10.))
                    .gap(theme::z(14.))
                    .items_center()
                    .border_t_1()
                    .border_color(p.separator)
                    .set(Type::Subheadline)
                    .font_features(theme::tabular())
                    .child(match (needs + busy, s.done) {
                        (0, 0) => div().text_color(p.secondary).child("Nothing done in 7 days").into_any_element(),
                        (0, n) => div().text_color(p.secondary).child(format!("{n} done in 7 days")).into_any_element(),
                        _ => super::map::counts(s.tally, &p).into_any_element(),
                    }),
            )
            .into_any_element()
    }

    fn shelf_card(&self, t: &Crew, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let id = t.id.clone();
        let busy = self.teams_page.adding.as_deref() == Some(id.as_str());
        let who = joined(&t.members.iter().map(|m| m.name.clone()).collect::<Vec<_>>());
        v_flex()
            .id(SharedString::from(format!("shelf-{}", t.id)))
            .test_support()
            .aria_label(SharedString::from(t.name.clone()))
            .w_full()
            .p(theme::z(14.))
            .gap(theme::z(12.))
            .rounded(theme::z(theme::R_CARD))
            .border_1()
            .border_color(p.separator)
            .child(self.crew_faces(t, None, 22.))
            .child(
                v_flex()
                    .w_full()
                    .gap(theme::z(4.))
                    .child(div().w_full().truncate().set(Type::Headline).text_color(p.label).child(t.name.clone()))
                    .child(div().w_full().line_clamp(3).text_ellipsis().set(Type::Body).text_color(p.secondary).child(t.about.clone())),
            )
            .child(
                h_flex()
                    .w_full()
                    .mt_auto()
                    .pt(theme::z(4.))
                    .gap(theme::z(12.))
                    .items_center()
                    .child(div().flex_1().min_w_0().line_clamp(2).text_ellipsis().set(Type::Subheadline).text_color(p.secondary).child(who))
                    .child(
                        theme::button(&p, SharedString::from(format!("team-add-{}", t.id)), if busy { "Adding…" } else { "Add" }, None, theme::ButtonKind::Secondary)
                            .aria_label(SharedString::from(format!("Add {}", t.name)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.teams_page.adding.is_none() {
                                    this.teams_page.adding = Some(id.clone());
                                    this.cmd(Cmd::Ask { tag: "teams", req: Request::TeamAdd { id: id.clone() } });
                                }
                                cx.notify();
                            }))
                            .test_support(),
                    ),
            )
            .into_any_element()
    }

    fn shelf_tools(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.teams_page.shelf.len() < SEARCH_FROM {
            return None;
        }
        let p = self.palette.get();
        let mut kinds: Vec<String> = Vec::new();
        for k in self.teams_page.shelf.iter().filter_map(|t| t.kind.clone()) {
            if !kinds.contains(&k) {
                kinds.push(k);
            }
        }
        let tab = |label: String, kind: Option<String>, cx: &mut Context<Self>| {
            let on = self.teams_page.kind == kind;
            theme::segment(&p, SharedString::from(format!("shelf-kind-{}", kind.clone().unwrap_or_else(|| "all".into()))), label, on)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.teams_page.kind = kind.clone();
                    cx.notify();
                }))
                .test_support()
        };
        let mut tabs = theme::tray(&p).child(tab("All".into(), None, cx));
        for k in kinds {
            tabs = tabs.child(tab(k.clone(), Some(k), cx));
        }
        Some(h_flex().gap(theme::z(8.)).items_center().child(tabs).child(super::frame::search(&p, &self.teams_page.search, "shelf-search")).into_any_element())
    }

    fn notice_line(&self, text: String) -> AnyElement {
        let p = self.palette.get();
        h_flex().id("teams-wrong").test_support().w_full().gap(theme::z(8.)).items_center().child(mark(Mark::Failed, false, &p)).child(div().flex_1().min_w_0().set(Type::Body).text_color(p.label).child(text)).into_any_element()
    }

    pub(crate) fn teams_el(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let Some(here) = &self.teams_page.here else { return super::board::page_note(&p, "Loading…".into()) };
        let mut mine: Vec<(&Crew, State)> = here.iter().map(|t| (t, self.crew_state(t))).collect();
        mine.sort_by_key(|(t, s)| (std::cmp::Reverse(s.tally.asking > 0), std::cmp::Reverse(s.tally.busy() > 0), t.name.to_lowercase()));
        let cards: Vec<AnyElement> = mine.iter().map(|(t, s)| self.crew_card(t, format!("team-{}", t.id), s, None, cx)).collect();
        let find = self.teams_page.search.read(cx).value().trim().to_lowercase();
        let many = self.teams_page.shelf.len() >= SEARCH_FROM;
        let shown: Vec<&Crew> = self
            .teams_page
            .shelf
            .iter()
            .filter(|t| !many || (self.teams_page.kind.is_none() || self.teams_page.kind == t.kind) && (find.is_empty() || format!("{} {} {}", t.name, t.about, t.kind.as_deref().unwrap_or("")).to_lowercase().contains(&find)))
            .collect();
        let shelf: Vec<AnyElement> = shown.into_iter().map(|t| self.shelf_card(t, cx)).collect();
        let mut all = Vec::new();
        let alone = self.teams_page.shelf.is_empty();
        let mine = (!cards.is_empty()).then(|| self.grid(cards).into_any_element());
        let (only, mine) = if alone { (mine, None) } else { (None, mine) };
        all.extend(mine.map(|m| ("Your teams".into(), None, m)));
        if !alone {
            let body = if shelf.is_empty() { div().set(Type::Body).text_color(p.secondary).child(format!("Nothing called “{find}”")).into_any_element() } else { self.grid(shelf).into_any_element() };
            all.push(("Ready to add".into(), self.shelf_tools(cx), body));
        }
        let none = all.is_empty() && only.is_none();
        page()
            .id("teams")
            .test_support()
            .children(self.teams_page.wrong.clone().map(|w| self.notice_line(w)))
            .children(only)
            .child(pieces(&p, all))
            .when(none, |d| d.child(super::board::page_note(&p, "This machine's tessel is too old for teams".into())))
            .into_any_element()
    }

    pub(crate) fn teams_said(&self) -> Option<AnyElement> {
        let p = self.palette.get();
        let crews: Vec<(&Crew, Vec<String>)> = self.crews().iter().map(|t| (t, self.crew_repos(t))).collect();
        (!crews.is_empty()).then(|| super::map::counts(self.tally(|x| crews.iter().any(|(t, repos)| self.crew_has(t, repos, x))), &p).into_any_element())
    }

    pub(crate) fn room_acts(&self, t: &Crew, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = self.palette.get();
        let id = t.id.clone();
        if self.teams_page.removing.as_deref() != Some(t.id.as_str()) {
            let edit = super::team_form::may_edit(t).then(|| theme::button(&p, "team-form-open", "Edit", None, theme::ButtonKind::Secondary).on_click(cx.listener(move |this, _, window, cx| this.open_team_form(Some(&id), window, cx))).test_support().into_any_element());
            return edit.into_iter().chain([self.team_menu(t, cx)]).collect();
        }
        vec![
            theme::button(&p, "team-keep", "Keep it", None, theme::ButtonKind::Ghost)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.teams_page.removing = None;
                    cx.notify();
                }))
                .test_support()
                .into_any_element(),
            theme::button(&p, "team-remove-yes", "Remove team", None, theme::ButtonKind::Danger)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.teams_page.removing = None;
                    this.cmd(Cmd::Ask { tag: "teams", req: Request::TeamRemove { id: id.clone() } });
                    cx.notify();
                }))
                .test_support()
                .into_any_element(),
        ]
    }

    pub(crate) fn crew_draft_follows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.stage_pick.as_deref().and_then(|p| p.strip_prefix(CREW)).map(str::to_owned) else { return };
        if self.teams_page.ask_for.as_ref() == Some(&id) {
            return;
        }
        let Some(name) = self.crew(&id).map(|t| t.name.clone()) else { return };
        let had = self.teams_page.ask.read(cx).value().to_string();
        if let Some(old) = self.teams_page.ask_for.replace(id.clone()).filter(|_| !had.trim().is_empty()) {
            self.teams_page.kept.insert(old, had);
        }
        let draft = self.teams_page.kept.remove(&id).unwrap_or_default();
        self.teams_page.ask.update(cx, |s, cx| {
            s.set_value(draft, window, cx);
            s.set_placeholder(if name.chars().count() > 40 { "Ask this team".to_owned() } else { format!("Ask {name}") }, window, cx);
        });
    }

    pub(crate) fn crew_say(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.teams_page.ask.read(cx).value().trim().to_owned();
        let Some(id) = self.stage_pick.as_deref().and_then(|p| p.strip_prefix(CREW)).map(str::to_owned) else { return };
        if text.is_empty() {
            return;
        }
        self.teams_page.wrong = None;
        self.cmd(Cmd::Ask { tag: "crew.say", req: Request::TeamSay { id, text } });
        self.teams_page.ask.update(cx, |s, cx| s.set_value("", window, cx));
        self.teams_page.room = Room::Chat;
        cx.notify();
    }

    fn ask_box(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        h_flex()
            .w_full()
            .h(theme::z(44.))
            .px(theme::z(6.))
            .gap(theme::z(8.))
            .items_center()
            .rounded(theme::z(theme::by_height(44.)))
            .border_1()
            .border_color(p.separator)
            .bg(p.window)
            .child(div().flex_1().min_w_0().text_size(theme::z(14.)).child(Input::new(&self.teams_page.ask).id("team-ask").appearance(false)))
            .child(super::composer::submit(&p, "team-send", "Send", !self.teams_page.ask.read(cx).value().trim().is_empty()).on_click(cx.listener(|this, _, window, cx| this.crew_say(window, cx))).test_support())
            .into_any_element()
    }

    fn start_buttons(&self, t: &Crew, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette.get();
        (!t.workflows.is_empty()).then(|| {
            h_flex()
                .w_full()
                .flex_wrap()
                .gap(theme::z(8.))
                .children(t.workflows.iter().map(|w| {
                    let id = w.id.clone();
                    let about = w.description.clone().unwrap_or_else(|| w.name.clone());
                    theme::button(&p, SharedString::from(format!("team-run-{}", w.id)), w.name.clone(), Some(w.icon.as_deref().unwrap_or("play")), theme::ButtonKind::Secondary)
                        .aria_label(SharedString::from(format!("Run {}", w.name)))
                        .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(about.clone()).build(w, cx))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Err(e) = this.open_workflow(&id, window, cx) {
                                this.teams_page.wrong = Some(e);
                            }
                            cx.notify();
                        }))
                        .test_support()
                }))
                .into_any_element()
        })
    }

    fn needs_block(&self, t: &Crew, s: &State, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette.get();
        let needs: Vec<&Job> = s.jobs.iter().filter(|j| j.mark == Mark::Needs).collect();
        if needs.is_empty() {
            return None;
        }
        let ask = theme::needs(&p);
        let key = format!("team-{}-needs", t.id);
        let open = self.stage_open.contains(&key);
        let over = needs.len().saturating_sub(LISTED);
        let more = (over > 0).then(|| self.goal_more(key, open, format!("Show {over} more"), "Show fewer", cx));
        let card =
            v_flex()
                .id("team-needs")
                .test_support()
                .w_full()
                .rounded(theme::z(theme::R_CARD))
                .border_1()
                .border_color(ask.opacity(0.45))
                .bg(ask.opacity(0.07))
                .children(needs.into_iter().take(if open { usize::MAX } else { LISTED }).enumerate().map(|(i, j)| {
                    let does = j.does.clone();
                    let key = match &j.does {
                        Doing::Run(s) => s.to_string(),
                        Doing::Task(t) => t.clone(),
                    };
                    h_flex()
                        .id(SharedString::from(format!("team-need-{key}")))
                        .test_support()
                        .aria_label(SharedString::from(j.title.clone()))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| this.open_job(&does, cx)))
                        .w_full()
                        .px(theme::z(14.))
                        .py(theme::z(10.))
                        .gap(theme::z(12.))
                        .items_center()
                        .when(i > 0, |d| d.border_t_1().border_color(ask.opacity(0.25)))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(theme::z(2.))
                                .child(div().w_full().line_clamp(2).text_ellipsis().set(if j.code { Type::Code } else { Type::Body }).font_weight(FontWeight::MEDIUM).text_color(p.label).child(j.line.replace('`', "")))
                                .child(div().w_full().truncate().set(Type::Subheadline).text_color(p.secondary).child(j.title.clone())),
                        )
                        .children(self.job_act(&j.does, cx))
                }))
                .into_any_element();
        Some(v_flex().w_full().gap(theme::z(8.)).child(card).children(more).into_any_element())
    }

    fn job_act(&self, does: &Doing, cx: &mut Context<Self>) -> Option<AnyElement> {
        let x = match does {
            Doing::Run(s) => Thing::Chat(self.model.sessions.iter().find(|x| x.id == *s)?),
            Doing::Task(t) => Thing::Task(self.tasks.iter().find(|x| x.id == *t)?),
        };
        Some(self.need_act(&x, "team", false, cx))
    }

    pub(crate) fn open_job(&mut self, does: &Doing, cx: &mut Context<Self>) {
        match does {
            Doing::Run(s) => self.open_agent(super::map::Opens::Chat(*s), cx),
            Doing::Task(t) => self.open_agent(super::map::Opens::Task(t.clone()), cx),
        }
    }

    fn job_row(&self, t: &Crew, j: &Job, first: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let does = j.does.clone();
        let key = match &j.does {
            Doing::Run(s) => s.to_string(),
            Doing::Task(t) => t.clone(),
        };
        let who = j.who.as_deref().and_then(|w| t.member(w));
        let line = match who {
            Some(m) if !j.line.is_empty() => format!("{}: {}", m.name, j.line),
            _ => j.line.clone(),
        };
        h_flex()
            .id(SharedString::from(format!("team-job-{key}")))
            .test_support()
            .aria_label(SharedString::from(j.title.clone()))
            .w_full()
            .min_h(theme::z(super::frame::ROW_H))
            .px(theme::z(14.))
            .py(theme::z(8.))
            .gap(theme::z(12.))
            .items_center()
            .when(!first, |d| d.border_t_1().border_color(p.separator))
            .cursor_pointer()
            .hover(|d| d.bg(p.hover))
            .on_click(cx.listener(move |this, _, _, cx| this.open_job(&does, cx)))
            .child(mark(j.mark, j.live, &p))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(theme::z(2.))
                    .child(div().w_full().truncate().set(Type::Body).text_color(p.label).child(j.title.clone()))
                    .when(!line.is_empty(), |d| d.child(div().w_full().truncate().set(if j.code { Type::Code } else { Type::Subheadline }).text_color(if j.mark == Mark::Failed { p.failed } else { p.secondary }).child(line.replace('`', "")))),
            )
            .children(who.map(|m| face(&face_key(t, m), theme::z(20.), if j.mark == Mark::Needs { Mood::Needs } else { Mood::Working }, &p)))
            .child(super::frame::time(&p, super::stage::age_of(j.at_ms, now_ms())))
            .into_any_element()
    }

    fn job_list(&self, t: &Crew, title: &'static str, jobs: &[&Job], cx: &mut Context<Self>) -> Option<super::task_page::Piece> {
        if jobs.is_empty() {
            return None;
        }
        let p = self.palette.get();
        let key = format!("team-{}-{title}", t.id);
        let open = self.stage_open.contains(&key);
        let long = jobs.len() > ROWS + 1;
        let most = if long && !open { ROWS } else { usize::MAX };
        let rows: Vec<AnyElement> = jobs.iter().take(most).enumerate().map(|(i, j)| self.job_row(t, j, i == 0, cx)).collect();
        let n = div().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(jobs.len().to_string()).into_any_element();
        let more = long.then(|| self.goal_more(key, open, format!("Show {} more", jobs.len() - ROWS), "Show fewer", cx));
        Some((title.into(), Some(n), v_flex().w_full().gap(theme::z(8.)).child(super::cards::frame(&p).w_full().overflow_hidden().children(rows)).children(more).into_any_element()))
    }

    fn broken(&self, t: &Crew, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let file = self.crew_file(t);
        let here = !self.on_host();
        let path = file.clone();
        v_flex()
            .id("team-problems")
            .test_support()
            .w_full()
            .gap(theme::z(12.))
            .child(v_flex().w_full().gap(theme::z(8.)).children(t.problems.iter().map(|x| h_flex().w_full().items_start().gap(theme::z(8.)).child(div().pt(theme::z(1.)).child(mark(Mark::Needs, false, &p))).child(div().flex_1().min_w_0().set(Type::Body).text_color(p.label).child(self.problem_text(x))))))
            .child(if here {
                h_flex()
                    .gap(theme::z(8.))
                    .child(theme::button(&p, "team-edit", format!("Open {}", file_name(&file)), None, theme::ButtonKind::Primary).on_click(cx.listener(move |this, _, _, _| this.edit_workflow_file(&path))).test_support())
                    .child(
                        theme::button(&p, "team-reload", "Check again", None, theme::ButtonKind::Secondary)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.ask_teams();
                                cx.notify();
                            }))
                            .test_support(),
                    )
                    .into_any_element()
            } else {
                div().set(Type::Body).text_color(p.secondary).child(format!("Its file is {} on this machine's tessel", super::projects::tilde(&file))).into_any_element()
            })
            .into_any_element()
    }

    pub(crate) fn problem_text(&self, said: &str) -> String {
        problem_words(said, |to| {
            let (team, _) = tessel_proto::team::split(to)?;
            let known = self.crew(team).or_else(|| self.teams_page.shelf.iter().find(|t| t.id == team))?;
            let flow = known.workflows.iter().find(|w| w.id == to)?;
            Some(format!("\"{}\" from {}", flow.name, known.name))
        })
    }

    pub(crate) fn crew_file(&self, t: &Crew) -> String {
        let named = t.problems.iter().filter(|x| !in_its_team(x)).find_map(|x| t.workflows.iter().find(|w| x.starts_with(&format!("{}: ", w.name)) && !w.path.is_empty()));
        if let Some(w) = named {
            return w.path.clone();
        }
        let home = std::env::var("TESSEL_HOME").unwrap_or_else(|_| format!("{}/.tessel", std::env::var("HOME").unwrap_or_default()));
        format!("{home}/teams/{}/TEAM.yaml", t.id)
    }

    pub(crate) fn room_el(&self, t: &Crew, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let s = self.crew_state(t);
        let broken = !t.problems.is_empty();
        let room = self.teams_page.room;
        let (kind, word) = if broken {
            (Mark::Needs, "Needs fixing".to_owned())
        } else if s.tally.asking > 0 {
            (Mark::Needs, if s.tally.asking == 1 { "1 needs you".to_owned() } else { format!("{} need you", s.tally.asking) })
        } else if s.tally.busy() > 0 {
            (Mark::Working, s.tally.busy_words())
        } else {
            (Mark::Rest, "Nothing running".to_owned())
        };
        let mut under: Vec<AnyElement> = Vec::new();
        if let Some(w) = &self.teams_page.wrong {
            under.push(self.notice_line(sentence(w)));
        }
        if broken {
            under.push(self.broken(t, cx));
        } else if room == Room::Work {
            under.extend(self.needs_block(t, &s, cx));
            under.push(self.ask_box(cx));
            under.extend(self.start_buttons(t, cx));
        }
        let tab = |id: &'static str, name: &'static str, side: Option<String>, to: Room, cx: &mut Context<Self>| {
            detail_tab(&p, id, name, side, room == to).on_click(cx.listener(move |this, _, _, cx| {
                this.teams_page.room = to;
                cx.notify();
            }))
        };
        let listed = s.jobs.iter().filter(|j| j.mark != Mark::Needs).count();
        let tabs = (!broken).then(|| h_flex().gap(theme::z(20.)).child(tab("room-work", "Work", (listed > 0).then(|| listed.to_string()), Room::Work, cx)).child(tab("room-chat", "Chat", None, Room::Chat, cx)).into_any_element());
        let head = Head { mark: mark(kind, kind == Mark::Working, &p), word: word.into(), urgent: kind == Mark::Needs, big: true, says: String::new(), under, tabs };
        let body = if room == Room::Chat && !broken { Body::Fills(self.room_chat(t, cx)) } else { Body::Scrolls(self.room_work(t, &s, cx)) };
        self.detail(format!("room-{}", t.id), head, None, body, self.room_rail(t, &s, cx), None)
    }

    fn room_work(&self, t: &Crew, s: &State, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let of = |f: &dyn Fn(Mark) -> bool| s.jobs.iter().filter(|j| f(j.mark)).collect::<Vec<_>>();
        let (now, checking) = (of(&|m| m == Mark::Working), of(&|m| m == Mark::Checking));
        let next = of(&|m| matches!(m, Mark::Paused | Mark::Queued | Mark::Draft | Mark::Snoozed));
        let mut over = of(&|m| matches!(m, Mark::Done | Mark::Failed | Mark::Rest | Mark::Dropped));
        over.sort_by_cached_key(|j| j.age());
        let week = now_ms().saturating_sub(WEEK_MS);
        let (lately, before): (Vec<&Job>, Vec<&Job>) = over.into_iter().partition(|j| j.at_ms >= week);
        let all: Vec<super::task_page::Piece> = [self.job_list(t, "Working", &now, cx), self.job_list(t, "Checking", &checking, cx), self.job_list(t, "Up next", &next, cx), self.job_list(t, "Last 7 days", &lately, cx), self.job_list(t, "Earlier", &before, cx)].into_iter().flatten().collect();
        if all.is_empty() {
            return super::board::page_note(&p, if s.jobs.iter().any(|j| j.mark == Mark::Needs) { "Nothing else is going on" } else { "No work yet" }.into());
        }
        pieces(&p, all).into_any_element()
    }

    fn room_chat(&self, t: &Crew, cx: &mut Context<Self>) -> AnyElement {
        let items = t.lead.and_then(|s| self.items_of(s)).map(<[_]>::to_vec).unwrap_or_default();
        let read = self.transcript_opts;
        v_flex()
            .id("room-talk")
            .test_support()
            .size_full()
            .min_w_0()
            .child(div().id("room-log").flex_1().min_h_0().flex().flex_col().justify_end().overflow_y_scroll().child(self.talk_log(&items)))
            .child(div().flex_shrink_0().w_full().max_w(px(read.width)).mx_auto().px(px(read.gutter)).pt(theme::z(12.)).child(self.ask_box(cx)))
            .into_any_element()
    }

    fn room_rail(&self, t: &Crew, s: &State, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = self.palette.get();
        let mut out: Vec<AnyElement> = Vec::new();
        let purpose = if t.goal.is_empty() { &t.about } else { &t.goal };
        if !purpose.is_empty() {
            out.push(rail_part(&p, "What it's for", None, [div().id("room-purpose").test_support().w_full().set(Type::Body).text_color(p.label).child(purpose.clone()).into_any_element()]));
        }
        if !t.members.is_empty() {
            let rows = t.members.iter().map(|m| {
                let mood = self.mood_of(m, s);
                let on = s.jobs.iter().find(|j| j.who.as_deref().is_some_and(|w| w.eq_ignore_ascii_case(&m.name)) && job_order(j.mark) <= 1);
                let tip = SharedString::from(m.does.clone());
                h_flex()
                    .id(SharedString::from(format!("member-{}", m.name)))
                    .w_full()
                    .py(theme::z(4.))
                    .gap(theme::z(10.))
                    .items_start()
                    .when(!m.does.is_empty(), |d| d.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx)))
                    .child(face(&face_key(t, m), theme::z(26.), mood, &p))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child(m.name.clone()))
                            .child(div().w_full().line_clamp(2).text_ellipsis().set(Type::Subheadline).text_color(p.secondary).child(on.map_or_else(|| m.does.clone(), |j| j.title.clone()))),
                    )
                    .into_any_element()
            });
            out.push(rail_part(&p, "Members", None, rows));
        }
        let when: Vec<AnyElement> = t
            .workflows
            .iter()
            .filter(|w| !w.on.is_empty())
            .map(|w| v_flex().w_full().child(div().truncate().set(Type::Body).text_color(p.label).child(joined(&w.on.iter().map(starts_when).collect::<Vec<_>>()))).child(div().truncate().set(Type::Subheadline).text_color(p.secondary).child(w.name.clone())).into_any_element())
            .collect();
        if !when.is_empty() {
            out.push(rail_part(&p, "Schedule", None, when));
        }
        let icon = |yes: bool| Icon::empty().path(if yes { "icons/check.svg" } else { "icons/minus.svg" }).size(theme::z(13.)).flex_shrink_0().text_color(if yes { p.secondary } else { p.tertiary });
        let mut limits: Vec<AnyElement> = reach(t).into_iter().map(|(yes, text)| h_flex().w_full().items_start().gap(theme::z(8.)).child(div().pt(theme::z(2.)).child(icon(yes))).child(div().flex_1().min_w_0().set(Type::Body).text_color(if yes { p.label } else { p.secondary }).child(text)).into_any_element()).collect();
        if t.access.is_some() {
            limits.push(h_flex().w_full().items_start().gap(theme::z(8.)).child(div().pt(theme::z(2.)).child(Icon::empty().path("icons/hand.svg").size(theme::z(13.)).text_color(p.secondary))).child(div().flex_1().min_w_0().set(Type::Body).text_color(p.label).child("Asks you for anything else")).into_any_element());
        }
        if let Some(n) = t.runs_a_day {
            limits.push(h_flex().w_full().gap(theme::z(8.)).items_center().child(Icon::empty().path("icons/repeat.svg").size(theme::z(13.)).text_color(p.secondary)).child(div().set(Type::Body).text_color(p.label).child(format!("Up to {} a day", plural(n as usize, "run")))).into_any_element());
        }
        let lock = t.private().then(|| h_flex().gap(theme::z(5.)).items_center().child(Icon::empty().path("icons/lock.svg").size(theme::z(12.)).text_color(p.secondary)).child(div().set(Type::Subheadline).text_color(p.secondary).child("Private")).into_any_element());
        out.push(rail_part(&p, "Can use", lock, limits));
        if super::team_form::may_edit(t) {
            out.push(self.rail_projects(t, cx));
        }
        let calls = t.calls_teams();
        if calls.is_empty() && t.problems.iter().any(|x| x.ends_with(NOT_CALLED)) {
            out.push(rail_part(&p, "Can call", None, [div().id("team-calls-none").test_support().set(Type::Body).text_color(p.secondary).child("No other team").into_any_element()]));
        }
        if !calls.is_empty() {
            let rows = calls.into_iter().map(|id| {
                let to = self.crew(id);
                let name = to.map_or_else(|| self.teams_page.shelf.iter().find(|s| s.id == id).map_or_else(|| sentence(&id.replace('-', " ")), |s| s.name.clone()), |c| c.name.clone());
                let there = to.is_some();
                let open = id.to_owned();
                h_flex()
                    .id(SharedString::from(format!("team-calls-{id}")))
                    .test_support()
                    .aria_label(SharedString::from(name.clone()))
                    .w_full()
                    .min_h(theme::z(28.))
                    .gap(theme::z(8.))
                    .items_center()
                    .cursor_pointer()
                    .children(to.map(|c| tile(c, 20., &p)))
                    .child(div().flex_1().min_w_0().truncate().set(Type::Body).text_color(p.label).child(name))
                    .when(!there, |d| d.child(div().flex_shrink_0().set(Type::Subheadline).text_color(p.secondary).child("Not added")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if there {
                            this.open_room(&open, cx);
                        } else {
                            this.stage_pick_now(Some("teams".into()));
                            cx.notify();
                        }
                    }))
                    .into_any_element()
            });
            out.push(rail_part(&p, "Can call", None, rows));
        }
        if !t.memory.is_empty() {
            let key = format!("team-{}-memory", t.id);
            let open = self.stage_open.contains(&key);
            let over = t.memory.len().saturating_sub(REMEMBERED);
            let mut rows: Vec<AnyElement> = t
                .memory
                .iter()
                .take(if open || over < 2 { usize::MAX } else { REMEMBERED })
                .enumerate()
                .map(|(i, m)| {
                    let (id, text) = (t.id.clone(), m.clone());
                    h_flex()
                        .group("kept")
                        .w_full()
                        .items_start()
                        .gap(theme::z(6.))
                        .child(div().flex_1().min_w_0().set(Type::Body).text_color(p.label).child(sentence(m)))
                        .child(
                            theme::button(&p, SharedString::from(format!("team-forget-{i}")), "", Some("x"), theme::ButtonKind::Ghost)
                                .size(theme::z(20.))
                                .px_0()
                                .text_color(p.tertiary)
                                .aria_label("Forget")
                                .tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new("Forget").build(w, cx))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.cmd(Cmd::Ask { tag: "teams", req: Request::TeamRemember { id: id.clone(), text: text.clone(), forget: true } });
                                    cx.notify();
                                }))
                                .test_support(),
                        )
                        .into_any_element()
                })
                .collect();
            if over >= 2 {
                rows.push(self.goal_more(key, open, format!("Show {over} more"), "Show fewer", cx));
            }
            out.push(rail_part(&p, "Memory", None, rows));
        }
        out
    }

    fn rail_projects(&self, t: &Crew, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let id = t.id.clone();
        let mut options: Vec<(String, String)> = self.groups().into_iter().map(|g| (g.name.clone(), g.name)).collect();
        for r in self.board_projects() {
            let name = super::projects::folder_name(&r);
            if !options.iter().any(|(_, l)| l.eq_ignore_ascii_case(&name)) {
                options.push((r, name));
            }
        }
        let label = |v: &str| if v.contains('/') { super::projects::folder_name(v) } else { v.to_owned() };
        options.retain(|(v, _)| !t.projects.contains(v));
        let rows: Vec<AnyElement> = t
            .projects
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let name = label(v);
                h_flex()
                    .w_full()
                    .min_h(theme::z(28.))
                    .gap(theme::z(8.))
                    .items_center()
                    .child(super::avatar::letter(&name, f32::from(theme::z(20.)), f32::from(theme::z(5.)), &p))
                    .child(div().flex_1().min_w_0().truncate().set(Type::Body).text_color(p.label).child(name))
                    .child(
                        theme::button(&p, SharedString::from(format!("team-project-out-{i}")), "", Some("x"), theme::ButtonKind::Ghost)
                            .size(theme::z(20.))
                            .px_0()
                            .text_color(p.tertiary)
                            .aria_label("Take out")
                            .tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new("Take out").build(w, cx))
                            .on_click(cx.listener({
                                let (id, v) = (id.clone(), v.clone());
                                move |this, _, _, cx| this.crew_projects(&id, |all| all.retain(|x| *x != v), cx)
                            }))
                            .test_support(),
                    )
                    .into_any_element()
            })
            .collect();
        let add = (!options.is_empty()).then(|| {
            self.select(
                super::select::Select { id: "team-project-add".into(), label: "Add a project".into(), options, current: String::new(), width: None, height: theme::CONTROL_H, up: false },
                std::rc::Rc::new(move |this: &mut Shell, value: &str, _: &mut Window, cx: &mut Context<Shell>| {
                    let value = value.to_owned();
                    this.crew_projects(&id, |all| all.push(value), cx);
                }),
                cx,
            )
        });
        rail_part(&p, "Projects", None, rows.into_iter().chain(add.map(|a| div().w_full().child(a).into_any_element())))
    }

    fn crew_projects(&mut self, id: &str, change: impl FnOnce(&mut Vec<String>), cx: &mut Context<Self>) {
        let Some(mut t) = self.crew(id).filter(|t| super::team_form::may_edit(t)).cloned() else { return };
        change(&mut t.projects);
        self.cmd(Cmd::Ask { tag: "teams", req: Request::TeamSave { id: t.id.clone(), yaml: as_yaml(&t) } });
        cx.notify();
    }

    pub(crate) fn crew_rows(&self, on: Option<&str>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette.get();
        if self.crews().is_empty() {
            return None;
        }
        let over = self.crews().len().saturating_sub(LISTED);
        let rows: Vec<AnyElement> = self
            .crews()
            .iter()
            .take(LISTED)
            .map(|t| {
                let s = self.crew_state(t);
                let id = t.id.clone();
                theme::side_row(&p, SharedString::from(format!("stage-team-{}", t.id)), on == Some(t.id.as_str()), theme::SIDE_ROW_H)
                    .test_support()
                    .items_center()
                    .child(tile(t, theme::SIDE_ICON, &p))
                    .child(div().flex_1().min_w_0().truncate().set(Type::Body).text_color(p.label).child(t.name.clone()))
                    .when(s.tally.asking > 0, |d| d.child(div().flex_shrink_0().set(Type::Subheadline).font_weight(FontWeight::SEMIBOLD).font_features(theme::tabular()).text_color(theme::needs(&p)).child(s.tally.asking.to_string())))
                    .when(s.tally.asking == 0 && s.tally.busy() > 0, |d| d.child(div().size(theme::z(6.)).flex_shrink_0().rounded_full().bg(theme::working(&p))))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_room(&id, cx)))
                    .into_any_element()
            })
            .collect();
        Some(
            v_flex()
                .w_full()
                .flex_shrink_0()
                .pt(theme::z(18.))
                .gap(theme::z(1.))
                .child(div().px(theme::z(theme::SIDE_INSET + theme::SIDE_PAD)).pb(theme::z(5.)).set(Type::Subheadline).font_weight(FontWeight::MEDIUM).text_color(p.secondary).child("Your teams"))
                .children(rows)
                .when(over > 0, |d| {
                    d.child(theme::side_row(&p, "stage-teams-more", false, theme::SIDE_ROW_H).test_support().items_center().child(div().set(Type::Body).text_color(p.secondary).child(format!("{over} more"))).on_click(cx.listener(|this, _, _, cx| {
                        this.stage_pick_now(Some("teams".into()));
                        cx.notify();
                    })))
                })
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tessel_proto::team::Access;
    use core::prelude::v1::test;

    #[test]
    fn schedules_read_as_words() {
        for (at, said) in [
            ("0 8 * * 1-5", "Weekdays at 8:00"),
            ("30 18 * * *", "Every day at 18:30"),
            ("0 9 * * 1", "Mondays at 9:00"),
            ("5 6 1 * *", "Monthly on the 1st at 6:05"),
            ("0 7 2 * *", "Monthly on the 2nd at 7:00"),
            ("0 7 3 * *", "Monthly on the 3rd at 7:00"),
            ("0 7 11 * *", "Monthly on the 11th at 7:00"),
            ("0 7 13 * *", "Monthly on the 13th at 7:00"),
            ("0 7 21 * *", "Monthly on the 21st at 7:00"),
            ("0 7 30 * *", "Monthly on the 30th at 7:00"),
            ("0 * * * *", "Every hour"),
            ("*/15 * * * *", "Every 15 minutes"),
            ("0 8 * 1,6 2", "On a schedule"),
            ("nonsense", "On a schedule"),
        ] {
            assert_eq!(cron_words(at), said, "{at}");
        }
    }

    #[test]
    fn what_is_wrong_is_said_as_this_team_s_own() {
        let words = |said: &str| problem_words(said, |to| (to == "general/write").then(|| "\"Write something\" from General".to_owned()));
        assert_eq!(words("Welcome a partner: it calls legal/contract, which isn't in the team's calls"), "Welcome a partner calls legal/contract, but this team can't call it");
        assert_eq!(words("Welcome a partner: it calls general/write, which isn't in the team's calls"), "Welcome a partner calls \"Write something\" from General, but this team can't call it");
        assert_eq!(words("it can't be read: line 3"), "It can't be read: line 3");
        assert_eq!(words("Letters: step \"A\" is for Writer, who isn't in the team"), "Letters: step \"A\" is for Writer, who isn't in the team");
    }

    #[test]
    fn what_a_team_can_use_is_said_plainly() {
        assert_eq!(reach(&Crew::default()).len(), 1);
        let a = Access { servers: [("mail".to_owned(), vec!["search".to_owned(), "read_thread".to_owned()]), ("docs".to_owned(), vec![])].into(), folders: vec!["/legal".into(), "/home/sam/map".into(), "/home/samantha/map".into()], private: true, web: false };
        let said: Vec<String> = reach(&Crew { id: "gdpr".into(), folder: "/home/sam/tessel/teams/gdpr".into(), access: Some(a), ..Default::default() }).into_iter().map(|(yes, t)| format!("{}{t}", if yes { "+" } else { "-" })).collect();
        assert_eq!(said, ["+Its own folder", "+/legal", "+~/map", "+/home/samantha/map", "+Everything in docs", "+Search and read threads in mail", "-No web", "-No commands"]);
    }

    #[test]
    fn a_team_is_written_back_whole() {
        let t = Crew {
            id: "gdpr".into(),
            name: "GDPR: requests".into(),
            goal: "Nothing sent \"early\"".into(),
            members: vec![Member { name: "Reader".into(), does: "Reads: all of it".into(), model: Some("opus".into()), role: None }],
            projects: vec!["/code/shop".into()],
            calls: vec!["general/write".into()],
            access: Some(Access { private: true, ..Default::default() }),
            runs_a_day: Some(5),
            light: true,
            ..Default::default()
        };
        assert_eq!(
            as_yaml(&t),
            "name: \"GDPR: requests\"\ngoal: \"Nothing sent \\\"early\\\"\"\nmembers:\n  - name: \"Reader\"\n    does: \"Reads: all of it\"\n    model: \"opus\"\nprojects: [\"/code/shop\"]\ncalls: [\"general/write\"]\naccess: {\"private\":true}\nruns_a_day: 5\nlight: true\n"
        );
    }
}
