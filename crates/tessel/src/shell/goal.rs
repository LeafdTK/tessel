use super::board::{limit_wait, page_card, page_row};
use super::stage::{clip, first_sentences, needs_split, pr_open};
use super::*;
use super::task_page::{Body, Head, Part, Piece, pieces, status_line};
use std::cell::Cell;
use std::collections::BTreeMap;
use tessel_proto::proof::{How, Tried};
use tessel_proto::task::{Lesson, Task, TaskAct, TaskEvent, TaskEventKind as Kind, TaskLook, TaskState};
use tessel_proto::{Request, Response};

const GAP: f32 = 12.;
const TILE: f32 = 228.;
const LINES: usize = 8;
const LANES_LEAST: f32 = 680.;
const ACROSS: usize = 3;
const SCREEN_H: f32 = 420.;
const ROUND: f32 = 6.;
const WATCHED: Duration = Duration::from_millis(2500);
const UNANSWERED: Duration = Duration::from_secs(10);
const FRAME_AGAIN: u32 = 10;
const TEXT_TILE: f32 = 132.;

#[derive(Default)]
struct Machine {
    look: TaskLook,
    frame: Option<Arc<RenderImage>>,
    asked: Option<Instant>,
    framed: bool,
    bare: u32,
}

#[derive(Default)]
pub(crate) struct GoalView {
    id: Option<String>,
    asked: HashSet<String>,
    log: BTreeMap<i64, TaskEvent>,
    lessons: Vec<Lesson>,
    machines: HashMap<String, Machine>,
    drawn: Cell<Option<Instant>>,
    old: Vec<Arc<RenderImage>>,
    width: Rc<Cell<f32>>,
}

impl GoalView {
    fn watched(&self) -> bool {
        self.drawn.get().is_some_and(|at| at.elapsed() < WATCHED)
    }

    fn forget_machines(&mut self, keep: impl Fn(&str) -> bool) {
        let old = &mut self.old;
        self.machines.retain(|id, m| {
            let stays = keep(id);
            if !stays {
                old.extend(m.frame.take());
            }
            stays
        });
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Lane {
    Snoozed,
    Todo,
    Working,
    Checking,
    Needs,
    Done,
}

impl Lane {
    pub(crate) const ALL: [Lane; 6] = [Lane::Snoozed, Lane::Todo, Lane::Working, Lane::Checking, Lane::Needs, Lane::Done];

    pub(crate) fn of(t: &Task) -> Lane {
        match t.state {
            _ if super::later::asleep_task(t, now_ms()) => Lane::Snoozed,
            TaskState::Running if limit_wait(t).is_some() => Lane::Todo,
            TaskState::Running | TaskState::Planned => Lane::Working,
            TaskState::Proving | TaskState::Landing | TaskState::Checking => Lane::Checking,
            TaskState::Review => Lane::Needs,
            TaskState::Landed if pr_open(t) => Lane::Needs,
            TaskState::Landed | TaskState::Dropped => Lane::Done,
            _ => Lane::Todo,
        }
    }

    pub(crate) fn mark(self) -> super::frame::Mark {
        use super::frame::Mark;
        match self {
            Lane::Snoozed => Mark::Snoozed,
            Lane::Todo => Mark::Queued,
            Lane::Working => Mark::Working,
            Lane::Checking => Mark::Checking,
            Lane::Needs => Mark::Needs,
            Lane::Done => Mark::Done,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        self.mark().name()
    }

    pub(crate) fn id(self) -> &'static str {
        match self {
            Lane::Snoozed => "snoozed",
            Lane::Todo => "todo",
            Lane::Working => "working",
            Lane::Checking => "checking",
            Lane::Needs => "needs",
            Lane::Done => "done",
        }
    }
}

#[derive(Debug, PartialEq)]
struct Line {
    at_ms: u64,
    task: String,
    text: String,
    under: Option<String>,
}

fn repo_page(pr: &str) -> Option<String> {
    let (repo, n) = pr.split_once("/pull/")?;
    (repo.starts_with("https://") && !n.is_empty()).then(|| repo.to_owned())
}

fn plain(text: &str) -> String {
    let text = first_sentences(&text.replace('`', "").split_whitespace().collect::<Vec<_>>().join(" "), 180);
    text.trim_end_matches('.').to_owned()
}

fn sent_back(detail: &str, proof: Option<&str>) -> String {
    if let Some(why) = detail.strip_prefix("sent back by the reviewer: ") {
        return plain(why);
    }
    if let Some(why) = detail.strip_prefix("stopped it to report what it found: ") {
        return plain(&format!("stopped after several tries: {why}"));
    }
    let Some((before, after)) = detail.split_once(": sent back to fix") else { return plain(detail) };
    if let Some((_, why)) = after.split_once("): ") {
        return plain(why);
    }
    match proof.and_then(|p| p.strip_prefix("proved: ")?.split_once(": ")) {
        Some((_, why)) if !after.is_empty() => plain(why),
        _ => plain(before),
    }
}

pub(crate) fn needs(ask: &str) -> String {
    let what = plain(&needs_split(ask).0);
    if what.starts_with("Needs ") { what } else { format!("Needs you: {what}") }
}

fn timeline(goal: &Task, kids: &[&Task], log: &BTreeMap<i64, TaskEvent>) -> Vec<Line> {
    let mut events: Vec<&TaskEvent> = log.values().collect();
    events.sort_by_key(|e| (e.at_ms, e.id));
    let mut said: HashSet<(String, &'static str)> = HashSet::new();
    let mut proofs: HashMap<&str, &str> = HashMap::new();
    let mut out = Vec::new();
    for e in events {
        let own = e.task_id == goal.id;
        let Some(t) = (if own { Some(goal) } else { kids.iter().find(|k| k.id == e.task_id).copied() }) else { continue };
        let mut first = |what: &'static str| said.insert((e.task_id.clone(), what));
        let d = e.detail.as_str();
        let titled = (!own).then(|| t.title.clone());
        let got = match e.kind {
            Kind::Created if own => Some(("Goal set".to_owned(), None)),
            Kind::Dispatched if own => first("start").then(|| ("Planning started".to_owned(), None)),
            Kind::Split if d.starts_with("its planner filed") => None,
            Kind::Split => Some((sentence(d.split([':', ',']).next().unwrap_or(d)), None)),
            Kind::Dispatched => first("start").then(|| (if t.walk { "Final check started".to_owned() } else { format!("Started: {}", t.title) }, None)),
            Kind::Recovered => d.strip_prefix("started again in a fresh sandbox").map(|why| (format!("Started again: {}", t.title), Some(plain(&sentence(why.rsplit(": ").next().unwrap_or(why)))))),
            Kind::Proof if !own => {
                proofs.insert(&t.id, d);
                None
            }
            Kind::SentBack if own => Some((plain(&sentence(d)), None)),
            Kind::SentBack => Some((format!("Sent back: {}", sent_back(d, proofs.get(t.id.as_str()).copied())), titled)),
            Kind::Asked | Kind::Escalated | Kind::Held | Kind::SetAside => Some((needs(d.strip_prefix("set aside for you: ").unwrap_or(d)), titled)),
            Kind::Chose | Kind::Changed => Some((plain(&sentence(d.strip_suffix(": proving it").unwrap_or(d))), titled)),
            Kind::OpenedPr => first("pr").then(|| (format!("Pull request opened: {}", t.title), None)),
            Kind::Landed | Kind::Merged if !first("landed") => None,
            Kind::Landed if own => Some(("Goal done".to_owned(), None)),
            Kind::Landed if t.walk => Some((format!("Final check: {}", walked(&t.tried).unwrap_or_else(|| plain(d))), None)),
            Kind::Landed | Kind::Merged => Some((format!("Merged: {}", t.title), None)),
            Kind::Dropped => Some((if own { "Dropped".to_owned() } else { format!("Dropped: {}", t.title) }, None)),
            _ => None,
        };
        if let Some((text, under)) = got {
            out.push(Line { at_ms: e.at_ms, task: t.id.clone(), text, under });
        }
    }
    out.reverse();
    out
}

fn settled(goal: &Task, kids: &[&Task]) -> bool {
    goal.state.finished() || (goal.state == TaskState::Review && !kids.is_empty() && kids.iter().all(|k| k.state.finished() && !pr_open(k)))
}

fn walked(tried: &[Tried]) -> Option<String> {
    let real = tried.iter().filter(|t| t.ok && !matches!(t.how, Some(How::StandIn | How::NotRun))).count();
    (!tried.is_empty()).then(|| format!("{real} of {} work", tried.len()))
}

fn walked_whole(tried: &[Tried]) -> Option<String> {
    let partly = tried.iter().filter(|t| t.ok && t.how == Some(How::StandIn)).count();
    walked(tried).map(|w| if partly > 0 { format!("{w}, {partly} partly checked") } else { w })
}

pub(crate) fn walk_brief(tried: &[Tried]) -> Option<String> {
    let real = |t: &Tried| t.ok && !matches!(t.how, Some(How::StandIn | How::NotRun));
    let works = tried.iter().filter(|t| real(t)).count();
    if tried.is_empty() {
        return None;
    }
    let mut out = if works == tried.len() { format!("All {works} things work.") } else { format!("{works} of {} things work.", tried.len()) };
    for t in tried.iter().filter(|t| !real(t)) {
        out.push_str(&format!("\n\n**{}**: {}", t.title, if t.ok { "not tried for real".to_owned() } else { what_broke(&t.said) }));
    }
    Some(out)
}

fn what_broke(said: &str) -> String {
    const SIGNS: [&str; 12] = ["n't ", " not ", " never ", "nothing", " no ", "instead", " empty", "fail", "wrong", "missing", "crash", "error"];
    let parts: Vec<&str> = said.split_inclusive(". ").collect();
    let broke = parts.iter().find(|s| {
        let low = s.to_lowercase();
        SIGNS.iter().any(|w| low.contains(w)) && !low.starts_with("i did not") && !low.starts_with("i didn't")
    });
    broke.or(parts.first()).map(|s| s.trim().to_owned()).unwrap_or_default()
}

fn proven<'a>(id: &str, goal: &'a Task, kids: &[&'a Task]) -> Option<&'a Tried> {
    let latest = kids.iter().filter(|k| k.state != TaskState::Dropped).filter_map(|k| Some((k.updated_ms, k.tried.iter().find(|t| t.id == id)?))).max_by_key(|(at, _)| *at).map(|(_, t)| t);
    latest.or_else(|| goal.tried.iter().find(|t| t.id == id))
}

fn proven_word(t: Option<&Tried>, p: &Palette) -> (&'static str, Hsla) {
    match t {
        Some(t) if t.how == Some(How::StandIn) => ("Partly checked", p.secondary),
        Some(t) if t.how == Some(How::NotRun) || (t.broken && !t.ok) => ("Not run", p.tertiary),
        Some(t) if !t.ok => ("Doesn't work", p.failed),
        Some(t) if t.how == Some(How::Real) => ("Works", p.finished),
        Some(_) => ("Works", p.finished),
        None => ("Not run", p.tertiary),
    }
}

fn local(ms: u64) -> Option<chrono::DateTime<chrono::Local>> {
    use chrono::TimeZone as _;
    chrono::Local.timestamp_millis_opt(i64::try_from(ms).ok()?).single()
}

pub(crate) fn days_apart(a: u64, b: u64) -> i64 {
    local(a).zip(local(b)).map_or(0, |(a, b)| (b.date_naive() - a.date_naive()).num_days())
}

pub(crate) fn when(ms: u64, now: u64) -> String {
    let format = match days_apart(ms, now) {
        ..=0 => "%H:%M",
        1..=6 => "%a %H:%M",
        _ => "%-d %b",
    };
    local(ms).map(|d| d.format(format).to_string()).unwrap_or_default()
}

pub(crate) fn day_of(ms: u64, with_time: bool) -> String {
    local(ms).map(|d| d.format(if with_time { "%-d %b %H:%M" } else { "%-d %b" }).to_string()).unwrap_or_default()
}

fn due_text(due: u64, now: u64) -> String {
    let left = days_apart(now, due);
    if due < now {
        return match -left {
            0 => "Due earlier today".to_owned(),
            1 => "Due yesterday".to_owned(),
            n => format!("Due {n} days ago"),
        };
    }
    let Some(at) = local(due) else { return String::new() };
    let time = at.format(" %H:%M").to_string();
    let time = if time == " 23:59" { "" } else { &time };
    match left {
        0 => format!("Due today{time}"),
        1 => format!("Due tomorrow{time}"),
        2..=6 => format!("Due {}{time}", at.format("%A")),
        _ => format!("Due {}{time}", at.format("%-d %b")),
    }
}

fn picture(b64: &str) -> Option<Arc<RenderImage>> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    let mut img = image::load_from_memory(&bytes).ok()?.into_rgba8();
    for px in img.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(img)])))
}

fn command(look: &TaskLook) -> Option<(String, bool)> {
    let tool = look.tool.as_deref()?;
    if let Some(c) = look.input.get("command").and_then(|c| c.as_str()).filter(|_| tool == "Bash") {
        return Some((without_cd(c).lines().next().unwrap_or_default().trim().to_owned(), true));
    }
    let (_, verb, what, code) = tool_parts(tool, &look.input);
    Some((format!("{verb} {what}").trim().to_owned(), code))
}

fn rows(text: &str, across: usize) -> usize {
    text.chars().count().div_ceil(across.max(1)).max(1)
}

fn last_lines(output: &[String], across: usize, room: usize) -> Vec<String> {
    let mut left = room;
    let mut out: Vec<String> = Vec::new();
    for l in output.iter().rev() {
        let need = rows(l, across);
        if need > left {
            if out.is_empty() && left > 0 {
                out.push(l.chars().take(across * left).collect());
            }
            break;
        }
        left -= need;
        out.push(l.clone());
    }
    out.reverse();
    out
}

impl Shell {
    pub(crate) fn is_goal(&self, t: &Task) -> bool {
        t.parent.is_none() && (t.plan || self.tasks.iter().any(|k| k.parent.as_deref() == Some(t.id.as_str())))
    }

    fn goal_shown(&self) -> Option<&Task> {
        match self.stage_focus() {
            super::stage::Focus::Task(t) if self.is_goal(t) => Some(t),
            _ => None,
        }
    }

    fn goal_machines<'a>(&'a self, goal: &'a Task) -> Vec<&'a Task> {
        let mut all: Vec<&Task> = std::iter::once(goal).chain(self.plan_steps(goal)).filter(|t| super::team::on_a_machine(t)).collect();
        all.sort_by_key(|t| (t.created_ms, t.id.clone()));
        all
    }

    fn machines_shown(&self) -> Vec<&Task> {
        if !self.goal.watched() {
            return Vec::new();
        }
        match self.stage_focus() {
            super::stage::Focus::Task(t) if self.is_goal(t) => self.goal_machines(t),
            super::stage::Focus::Task(t) if super::team::on_a_machine(t) => vec![t],
            super::stage::Focus::Team(repo) => self.team_machines(&self.team_named(repo)),
            _ => Vec::new(),
        }
    }

    pub(crate) fn goal_watching(&self) {
        self.goal.drawn.set(Some(Instant::now()));
    }

    pub(crate) fn goal_reset(&mut self) {
        self.goal.id = None;
        self.goal.asked.clear();
    }

    fn want_goal(&mut self) {
        let Some(goal) = self.goal_shown() else { return };
        let id = goal.id.clone();
        let family: Vec<String> = std::iter::once(id.clone()).chain(self.plan_steps(goal).into_iter().map(|k| k.id.clone())).collect();
        if self.goal.id.as_deref() != Some(id.as_str()) {
            self.goal.id = Some(id.clone());
            self.goal.asked.clear();
            self.goal.log = self.task_events.iter().filter(|e| family.contains(&e.task_id)).map(|e| (e.id, e.clone())).collect();
            self.goal.lessons.clear();
            self.goal.forget_machines(|_| false);
            self.cmd(Cmd::Ask { tag: "goal.lessons", req: Request::Lessons { task: id } });
        }
        for task in family {
            if self.goal.asked.insert(task.clone()) {
                self.cmd(Cmd::Ask { tag: "goal.log", req: Request::TaskEvents { since: None, task: Some(task), limit: 10_000 } });
            }
        }
        self.goal_ask_machines();
    }

    pub(crate) fn goal_log_answer(&mut self, result: Result<Response, String>) {
        let Ok(Response::TaskEvents { events }) = result else { return };
        for e in events.into_iter().filter(|e| self.goal.asked.contains(&e.task_id)) {
            self.goal.log.insert(e.id, e);
        }
    }

    pub(crate) fn goal_event(&mut self, e: &TaskEvent) {
        let Some(id) = self.goal.id.clone() else { return };
        if e.task_id != id && !self.tasks.iter().any(|t| t.id == e.task_id && t.parent.as_deref() == Some(id.as_str())) {
            return;
        }
        self.goal.log.insert(e.id, e.clone());
        if matches!(e.kind, Kind::Changed | Kind::Dropped | Kind::Resumed) {
            self.cmd(Cmd::Ask { tag: "goal.lessons", req: Request::Lessons { task: id } });
        }
    }

    pub(crate) fn goal_lessons_answer(&mut self, result: Result<Response, String>) {
        if let Ok(Response::Lessons { lessons }) = result {
            self.goal.lessons = lessons;
        }
    }

    pub(crate) fn goal_look_answer(&mut self, result: Result<Response, String>, cx: &mut Context<Self>) {
        let Ok(Response::TaskLook { mut look }) = result else { return };
        let Some(m) = self.goal.machines.get_mut(&look.id) else { return };
        let (id, frame) = (look.id.clone(), look.frame.take());
        m.look = look;
        let Some(b64) = frame else {
            m.asked = None;
            m.bare += 1;
            if m.framed {
                self.goal.old.extend(m.frame.take());
            }
            return;
        };
        cx.spawn(async move |this, cx| {
            let got = cx.background_executor().spawn(async move { picture(&b64) }).await;
            let _ = this.update(cx, |this, cx| {
                let Some(m) = this.goal.machines.get_mut(&id) else { return };
                m.asked = None;
                if let Some(old) = std::mem::replace(&mut m.frame, got) {
                    this.goal.old.push(old);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn goal_tick(&mut self, window: &mut Window) {
        for old in std::mem::take(&mut self.goal.old) {
            let _ = window.drop_image(old);
        }
        if self.goal.machines.is_empty() && !self.goal.watched() {
            return;
        }
        self.goal_ask_machines();
    }

    fn goal_ask_machines(&mut self) {
        let ids: Vec<String> = self.machines_shown().into_iter().map(|t| t.id.clone()).collect();
        self.goal.forget_machines(|id| ids.iter().any(|i| i == id));
        for id in ids {
            let m = self.goal.machines.entry(id.clone()).or_default();
            if m.asked.is_some_and(|at| at.elapsed() < UNANSWERED) {
                continue;
            }
            m.asked = Some(Instant::now());
            m.framed = m.frame.is_some() || m.bare.is_multiple_of(FRAME_AGAIN);
            let frame = m.framed;
            self.cmd(Cmd::Ask { tag: "goal.look", req: Request::TaskLook { id, frame } });
        }
    }

    pub(crate) fn goal_page(&self, goal: &Task, cx: &mut Context<Self>) -> AnyElement {
        let kids = self.plan_steps(goal);
        self.goal.drawn.set(Some(Instant::now()));
        let fresh = self.goal.id.as_deref() == Some(goal.id.as_str());
        if !fresh || kids.iter().any(|k| !self.goal.asked.contains(&k.id)) {
            let me = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = me.update(cx, |this, cx| {
                    this.want_goal();
                    cx.notify();
                });
            });
        }
        let seen = self.goal.width.clone();
        let measure = canvas(
            move |b, window, _| {
                let w = f32::from(b.size.width);
                if (seen.get() - w).abs() > 1.0 {
                    seen.set(w);
                    window.refresh();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();
        let p = self.palette.get();
        let over = settled(goal, &kids);
        let split = kids.iter().any(|k| k.state != TaskState::Dropped);
        let list = self.goal_list(goal, &kids, cx);
        let asked = self.goal_asked(goal, cx);
        let lines = timeline(goal, &kids, &self.goal.log).len();
        let count = (!goal.accept.is_empty()).then(|| {
            let works = goal.accept.iter().filter(|a| proven(&a.id, goal, &kids).is_some_and(|t| t.ok && !matches!(t.how, Some(How::StandIn | How::NotRun)))).count();
            format!("{works} of {}", goal.accept.len())
        });
        let mut parts = vec![(Part::Overview, None)];
        if !over && list.is_some() {
            parts.push((Part::Brief, count));
        }
        if lines > 0 {
            parts.push((Part::Activity, Some(lines.to_string())));
        }
        let part = parts.iter().map(|(part, _)| *part).find(|x| *x == self.stage_part).unwrap_or_default();
        let mut all: Vec<Piece> = Vec::new();
        match part {
            Part::Activity => all.extend(self.goal_timeline(goal, &kids, cx)),
            Part::Brief => all.extend(list.map(|(_, side, body)| (SharedString::default(), side, body))),
            _ => {
                let led = self.goal_led(goal, &kids);
                if let Some(t) = led {
                    all.extend(self.long_why(t, cx));
                }
                if over {
                    all.extend([self.goal_pictures(goal, cx), list, self.goal_tasks("Tasks", &kids, cx), self.goal_lessons(), asked].into_iter().flatten());
                } else {
                    let (first, asked) = if split { (None, asked) } else { (asked, None) };
                    all.extend(first);
                    if split {
                        let mut plan = kids.clone();
                        plan.sort_by_key(|t| (t.created_ms, t.id.clone()));
                        all.push(("Tasks".into(), None, self.lanes(&plan, &[], led.map(|t| t.id.as_str()), true, cx)));
                    }
                    let machines: Vec<&Task> = self.goal_machines(goal).into_iter().filter(|t| split || self.goal.machines.get(&t.id).is_some_and(|m| m.frame.is_some())).collect();
                    all.extend([self.computers(&machines, cx), self.goal_pictures(goal, cx), asked].into_iter().flatten());
                }
            }
        }
        let agents: Vec<super::map::Agent> = if over { Vec::new() } else { std::iter::once(goal).filter(|g| self.wants_you(g) || (g.state == TaskState::Running && self.task_live(g))).chain(kids.iter().copied()).map(|t| self.agent_of(t)).collect() };
        let learned = self.goal.lessons.iter().rev().map(|l| sentence(&l.why)).collect();
        let mut rail = vec![self.goal_facts(goal)];
        if agents.iter().filter(|a| a.mood == super::face::Mood::Working).count() > 1 {
            rail.extend(self.rail_agents(&agents, cx));
        }
        if !over {
            rail.extend(self.rail_memory(&goal.repo, learned, cx));
        }
        let head = self.goal_head(goal, &kids, cx);
        let tabs = self.part_tabs(parts, part, cx);
        let body = div().relative().w_full().child(measure).child(pieces(&p, all)).into_any_element();
        self.detail("goal-page".into(), Head { tabs, ..head }, Some(LANES_LEAST), Body::Scrolls(body), rail)
    }

    pub(crate) fn goal_led<'a>(&self, goal: &'a Task, kids: &[&'a Task]) -> Option<&'a Task> {
        if self.changing_task.as_deref() == Some(goal.id.as_str()) {
            return None;
        }
        if goal.state == TaskState::Review {
            return Some(goal);
        }
        let mut waiting = kids.iter().copied().filter(|k| self.wants_you(k));
        waiting.next().filter(|_| !goal.state.finished() && waiting.next().is_none())
    }

    fn goal_head(&self, goal: &Task, kids: &[&Task], cx: &mut Context<Self>) -> Head {
        let p = self.palette.get();
        let (state, live) = self.goal_state(goal, kids);
        let over = settled(goal, kids);
        let waiting: Vec<&Task> = kids.iter().copied().filter(|k| self.wants_you(k)).collect();
        let changing = self.changing_task.as_deref() == Some(goal.id.as_str());
        let led = self.goal_led(goal, kids);
        let says = match goal.state {
            TaskState::Dropped => String::new(),
            _ if over => walked_whole(&goal.tried).unwrap_or_else(|| goal.title.clone()),
            _ if led.is_some_and(|t| t.ask.is_some() || t.id != goal.id) => led.map(|t| self.task_says(t)).unwrap_or_default(),
            _ => goal.title.clone(),
        };
        let word = match waiting.len() {
            _ if let Some(t) = led.filter(|t| t.id != goal.id) => status_line(state.name(), &t.title),
            n if n > 1 && goal.state != TaskState::Review => format!("{n} tasks need you"),
            _ if goal.state == TaskState::Running => {
                let now = self.goal.machines.get(&goal.id).filter(|m| m.frame.is_none()).and_then(|m| command(&m.look)).map(|(said, _)| said).unwrap_or_default();
                status_line(&status_line(state.name(), &self.stage_doing(goal)), &now)
            }
            _ => state.name().to_owned(),
        };
        let mut under = Vec::new();
        if changing {
            under.push(self.answer_box(goal, cx));
        } else if let Some(t) = led.filter(|t| t.id == goal.id || t.options.iter().all(|o| o.shots.is_empty())) {
            under.extend(self.asking(t, cx));
        } else if goal.state == TaskState::Draft || led.is_some() {
            let mut row = h_flex().w_full().flex_wrap().gap(theme::z(8.)).items_center();
            let act = |name: &'static str, label: &'static str, kind: theme::ButtonKind| theme::button(&p, name, label, None, kind);
            if goal.state == TaskState::Draft {
                let id = goal.id.clone();
                row = row.child(act("goal-start", "Start", theme::ButtonKind::Primary).on_click(cx.listener(move |this, _, _, cx| this.act_task(&id, TaskAct::Ready, cx))).test_support());
            }
            if let Some(one) = led {
                let id = one.id.clone();
                row = row.child(act("goal-answer", "Choose", theme::ButtonKind::Primary).on_click(cx.listener(move |this, _, _, cx| this.open_task(id.clone(), cx))).test_support());
            }
            under.push(row.into_any_element());
        }
        Head { mark: super::frame::mark(state, live, &p), word: word.into(), urgent: state == super::frame::Mark::Needs, big: false, says, under, tabs: None }
    }

    fn goal_pictures(&self, goal: &Task, cx: &mut Context<Self>) -> Option<Piece> {
        let p = self.palette.get();
        let (side, body) = self.stage_pictures(&goal.shots, None, &p, cx)?;
        Some(("Screenshots".into(), Some(side), body))
    }

    pub(crate) fn goal_state(&self, goal: &Task, kids: &[&Task]) -> (super::frame::Mark, bool) {
        use super::frame::Mark;
        if self.wants_you(goal) || (!goal.state.finished() && kids.iter().any(|k| self.wants_you(k))) {
            return (Mark::Needs, false);
        }
        match self.mark_of(goal) {
            Mark::Working => (Mark::Working, self.task_live(goal)),
            Mark::Paused => (Mark::Paused, false),
            other => (other, false),
        }
    }

    pub(crate) fn used_whole(&self, t: &Task) -> Option<String> {
        if self.is_goal(t) { self.goal_usage(t, &self.plan_steps(t)) } else { self.used_text(std::iter::once(t)) }
    }

    pub(crate) fn goal_left(&self, goal: &Task) -> Option<String> {
        self.tasks.iter().filter(|t| t.walk && t.parent.as_deref() == Some(goal.id.as_str()) && !t.tried.is_empty()).max_by_key(|t| t.created_ms).and_then(|t| walked(&t.tried))
    }

    fn goal_usage(&self, goal: &Task, kids: &[&Task]) -> Option<String> {
        self.used_text(std::iter::once(goal).chain(kids.iter().copied()))
    }

    fn goal_facts(&self, goal: &Task) -> AnyElement {
        use super::task_page::{fact, told_text};
        let p = self.palette.get();
        let kids = self.plan_steps(goal);
        let steps = kids.iter().filter(|k| k.state != TaskState::Dropped);
        let over = settled(goal, &kids);
        let (all, done) = (steps.clone().count(), steps.filter(|k| Lane::of(k) == Lane::Done).count());
        let mut facts = v_flex().w_full();
        if all > 0 && !over {
            facts = facts.child(fact(&p, "Tasks", h_flex().gap(theme::z(8.)).items_center().child(super::frame::portion(self.goal_share(goal), p.secondary)).child(format!("{done} of {all}")).into_any_element()));
        }
        if let Some(due) = goal.due_ms.filter(|_| !goal.state.finished()) {
            let when = super::sentence(due_text(due, now_ms()).trim_start_matches("Due "));
            let late = due < now_ms();
            facts = facts.child(fact(&p, "Due", if late { div().text_color(theme::needs(&p)).child(when).into_any_element() } else { told_text(&p, when) }));
        }
        let took = self.how_long(goal, over.then(|| kids.iter().map(|k| self.goal_since(k)).max().unwrap_or_else(|| self.goal_since(goal))));
        facts = facts.child(fact(&p, took.0, told_text(&p, took.1)));
        if let Some(used) = self.goal_usage(goal, &kids) {
            facts = facts.child(fact(&p, "Usage", told_text(&p, used)));
        }
        facts.into_any_element()
    }

    pub(crate) fn goal_acts(&self, goal: &Task, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = self.palette.get();
        let id = goal.id.clone();
        let act = |name: &str, label: &'static str, kind: theme::ButtonKind, act: TaskAct, cx: &mut Context<Self>| {
            let id = id.clone();
            theme::button(&p, format!("goal-{name}"), label, None, kind).on_click(cx.listener(move |this, _, _, cx| this.act_task(&id, act.clone(), cx))).test_support().into_any_element()
        };
        let mut out = Vec::new();
        if !goal.state.finished() {
            for (name, label, dropping) in [("goal-change", "Change the goal", false), ("goal-drop", "Drop the goal", true)] {
                let id = goal.id.clone();
                out.push(theme::button(&p, name, label, None, theme::ButtonKind::Ghost).on_click(cx.listener(move |this, _, window, cx| this.answer_task(&id, dropping, window, cx))).test_support().into_any_element());
            }
        }
        if let Some(url) = self.tasks.iter().filter(|t| t.parent.as_deref() == Some(goal.id.as_str())).find_map(|t| t.pr.as_deref().and_then(repo_page)) {
            out.push(theme::button(&p, "goal-github", "GitHub", None, theme::ButtonKind::Secondary).on_click(move |_, _, cx| super::open_url(cx, &url)).test_support().into_any_element());
        }
        if let Some(s) = goal.session {
            out.push(
                theme::button(&p, "goal-chat", "Open chat", None, theme::ButtonKind::Secondary)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.factory_view = false;
                        this.switch_open(s, false, cx);
                        cx.notify();
                    }))
                    .test_support()
                    .into_any_element(),
            );
        }
        match goal.state {
            TaskState::Landed if goal.cleared => {}
            TaskState::Landed => out.push(act("clear", "Remove from list", theme::ButtonKind::Secondary, TaskAct::Clear, cx)),
            TaskState::Dropped => out.push(act("revive", "Start again", theme::ButtonKind::Secondary, TaskAct::Ready, cx)),
            _ => {}
        }
        out
    }

    pub(crate) fn goal_more(&self, key: String, open: bool, more: impl Into<SharedString>, less: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        theme::button(&p, format!("more-{key}"), if open { SharedString::from(less) } else { more.into() }, None, theme::ButtonKind::Ghost)
            .h(theme::z(24.))
            .px(theme::z(8.))
            .text_color(p.secondary)
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.stage_open.remove(&key) {
                    this.stage_open.insert(key.clone());
                }
                cx.notify();
            }))
            .test_support()
            .into_any_element()
    }

    fn goal_side(&self, key: String, open: bool, more: impl Into<SharedString>, less: &'static str, cx: &mut Context<Self>) -> AnyElement {
        div().mr(theme::z(-8.)).child(self.goal_more(key, open, more, less, cx)).into_any_element()
    }

    pub(crate) fn computers(&self, all: &[&Task], cx: &mut Context<Self>) -> Option<Piece> {
        let all: Vec<&Task> = all.iter().copied().filter(|t| self.goal.machines.get(&t.id).is_some_and(|m| m.frame.is_some() || command(&m.look).is_some())).collect();
        if all.is_empty() {
            return None;
        }
        let p = self.palette.get();
        let row = all.iter().map(|t| self.computer(t, cx));
        let on = div().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(format!("{} on", all.len())).into_any_element();
        let tiles = h_flex().id("computers").w_full().overflow_x_scroll().items_start().gap(theme::z(GAP)).children(row).children((all.len()..ACROSS).map(|_| div().w(theme::z(TILE)).flex_grow(1.0).flex_shrink_0()));
        Some(("Computers".into(), Some(on), tiles.into_any_element()))
    }

    pub(crate) fn machine_view(&self, t: &Task) -> Option<AnyElement> {
        let p = self.palette.get();
        let m = self.goal.machines.get(&t.id)?;
        if let Some(frame) = m.frame.clone() {
            let size = frame.size(0);
            let ratio = i32::from(size.width).max(1) as f32 / i32::from(size.height).max(1) as f32;
            let screen = div().w_full().max_w(theme::z(SCREEN_H * ratio)).max_h(theme::z(SCREEN_H)).aspect_ratio(ratio).overflow_hidden().child(img(ImageSource::Render(frame)).size_full().object_fit(ObjectFit::Contain));
            return Some(super::board::page_card(&p).p(theme::z(6.)).items_center().child(screen).into_any_element());
        }
        let (said, code) = command(&m.look)?;
        let output: Vec<String> = m.look.output.iter().rev().take(18).rev().cloned().collect();
        Some(
            super::board::page_card(&p)
                .child(h_flex().w_full().py(theme::z(12.)).gap(theme::z(10.)).items_start().child(div().flex_1().min_w_0().set(if code { Type::Code } else { Type::Body }).text_color(p.label).line_clamp(3).text_ellipsis().child(said)))
                .when(!output.is_empty(), |d| d.child(v_flex().w_full().py(theme::z(12.)).border_t_1().border_color(p.separator).set(Type::Code).text_color(p.secondary).children(output.into_iter().map(|l| div().w_full().truncate().child(l)))))
                .into_any_element(),
        )
    }

    fn computer(&self, t: &Task, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let planner = self.is_goal(t);
        let (w, tall) = (f32::from(theme::z(TILE)), f32::from(theme::z(TEXT_TILE)));
        let m = self.goal.machines.get(&t.id);
        let screen = div().w_full().h(px(tall)).flex_shrink_0().overflow_hidden().rounded(theme::z(theme::R_CARD)).border_1().border_color(p.separator).bg(p.raised);
        let screen = match m.and_then(|m| m.frame.clone()) {
            Some(frame) => div()
                .relative()
                .w_full()
                .h(px(tall))
                .flex_shrink_0()
                .child(div().size_full().overflow_hidden().child(img(ImageSource::Render(frame)).size_full().object_fit(ObjectFit::Cover)))
                .child(div().absolute().inset(theme::z(-ROUND)).border(theme::z(ROUND)).border_color(p.window).rounded(theme::z(theme::R_CARD + ROUND)))
                .child(div().absolute().inset_0().rounded(theme::z(theme::R_CARD)).border_1().border_color(p.separator)),
            None => {
                let look = m.map(|m| &m.look).filter(|_| matches!(t.state, TaskState::Running | TaskState::Review));
                let mut text = v_flex().size_full().p(theme::z(12.)).gap(theme::z(8.)).overflow_hidden();
                match look.and_then(command) {
                    Some((said, code)) => {
                        text = text.child(div().w_full().flex_shrink_0().set(if code { Type::Code } else { Type::Body }).text_color(p.label).line_clamp(3).text_ellipsis().child(said.clone()));
                        let inner = w - f32::from(theme::z(26.));
                        let across = |glyph: f32| (inner / f32::from(theme::z(glyph))).floor() as usize;
                        let head = rows(&said, across(7.6)).min(3) as f32 * f32::from(theme::z(19.));
                        let room = ((tall - f32::from(theme::z(33.)) - head) / f32::from(theme::z(15.))).floor().clamp(0., 6.) as usize;
                        let output = last_lines(look.map(|l| l.output.as_slice()).unwrap_or_default(), across(6.8), room);
                        if !output.is_empty() {
                            text = text.child(v_flex().w_full().flex_1().min_h_0().overflow_hidden().justify_end().set(Type::Code).text_size(theme::z(11.)).line_height(theme::z(15.)).text_color(p.secondary).children(output.into_iter().map(|l| div().w_full().child(l))));
                        }
                    }
                    None => text = text.child(div().w_full().set(Type::Body).text_color(p.label).child(self.goal_doing(t))),
                }
                screen.child(text)
            }
        };
        let agent = self.agent_of(t);
        let (id, chat) = (t.id.clone(), t.session.filter(|_| planner));
        v_flex()
            .id(SharedString::from(format!("goal-machine-{}", t.id)))
            .test_support()
            .aria_label(SharedString::from(format!("{}, {}", agent.role, agent.doing)))
            .w(px(w))
            .flex_grow(1.0)
            .flex_shrink_0()
            .gap(theme::z(8.))
            .when(!planner || t.session.is_some(), |d| {
                d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                    match chat {
                        Some(s) => {
                            this.factory_view = false;
                            this.switch_open(s, false, cx);
                        }
                        None => this.stage_pick_now(Some(id.clone())),
                    }
                    cx.notify();
                }))
            })
            .child(screen)
            .child(
                h_flex()
                    .w_full()
                    .gap(theme::z(8.))
                    .items_center()
                    .child(super::face::face(&agent.key, theme::z(18.), agent.mood, &p))
                    .child(div().flex_shrink_0().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child(agent.role))
                    .child(div().flex_1().min_w_0().truncate().set(Type::Subheadline).text_color(p.secondary).child(if planner { agent.doing } else { t.title.clone() })),
            )
            .into_any_element()
    }

    pub(crate) fn goal_doing(&self, t: &Task) -> String {
        match t.state {
            TaskState::Proving => match self.stage_doing(t).as_str() {
                "Checking" => "Running its checks".to_owned(),
                other => other.to_owned(),
            },
            TaskState::Review => "Waiting for your answer".to_owned(),
            _ => self.stage_doing(t),
        }
    }

    pub(crate) fn goal_since(&self, t: &Task) -> u64 {
        if t.state == TaskState::Draft {
            return t.created_ms;
        }
        self.goal.log.values().rev().find(|e| e.task_id == t.id && e.from != Some(e.to)).map_or(t.updated_ms, |e| e.at_ms)
    }

    pub(crate) fn began(&self, t: &Task) -> Option<u64> {
        self.goal.log.values().chain(&self.task_events).filter(|e| e.task_id == t.id && e.kind == Kind::Dispatched).map(|e| e.at_ms).min()
    }

    pub(crate) fn how_long(&self, t: &Task, end: Option<u64>) -> (&'static str, String) {
        use super::stage::age;
        let waits = matches!(t.state, TaskState::Draft | TaskState::Ready) && t.session.is_none() && t.worker.is_none();
        match (end, self.began(t).filter(|_| !waits)) {
            (Some(end), from) => ("Took", age(from.unwrap_or(t.created_ms), end)),
            (None, Some(from)) => ("Started", format!("{} ago", age(from, now_ms()))),
            (None, None) => ("Added", format!("{} ago", age(t.created_ms, now_ms()))),
        }
    }

    pub(crate) fn goal_card_time(&self, t: &Task, now: u64) -> Option<String> {
        match Lane::of(t) {
            Lane::Snoozed | Lane::Todo => None,
            _ => Some(super::stage::age_of(self.goal_since(t), now)),
        }
    }

    pub(crate) fn goal_card_line(&self, t: &Task) -> String {
        match Lane::of(t) {
            Lane::Snoozed => sentence(&super::later::until_label(t.snoozed.as_ref().map_or(0, |z| z.until_ms), chrono::Local::now())),
            Lane::Todo if limit_wait(t).is_some() => limit_wait(t).unwrap_or_default(),
            Lane::Todo => {
                let waits: Vec<&Task> = t.deps.iter().filter_map(|d| self.tasks.iter().find(|x| &x.id == d)).filter(|x| x.state != TaskState::Landed).collect();
                match waits.as_slice() {
                    [] if t.state == TaskState::Draft => "Draft".to_owned(),
                    [] => self.file_wait(t).and_then(|(id, _)| self.tasks.iter().find(|x| x.id == id)).map_or_else(|| "Queued".to_owned(), |x| format!("After {}", x.title)),
                    [one] => format!("After {}", one.title),
                    [one, rest @ ..] => format!("After {} and {} more", one.title, rest.len()),
                }
            }
            Lane::Working if t.session.is_none() && t.worker.is_none() => "Starting".to_owned(),
            Lane::Working | Lane::Checking => match self.stage_doing(t) {
                doing if matches!(doing.as_str(), "Building" | "Checking" | "Working") => String::new(),
                doing => doing,
            },
            Lane::Needs if t.state == TaskState::Landed => "Ready to merge".to_owned(),
            Lane::Needs => first_sentences(&sentence(&needs_split(t.ask.as_deref().unwrap_or("It waits for you")).0), 90),
            Lane::Done if t.walk => walked(&t.tried).unwrap_or_default(),
            Lane::Done => String::new(),
        }
    }

    pub(crate) fn goal_tasks(&self, title: &'static str, kids: &[&Task], cx: &mut Context<Self>) -> Option<Piece> {
        let mut kids: Vec<&Task> = kids.iter().copied().filter(|t| t.state != TaskState::Dropped).collect();
        if kids.is_empty() {
            return None;
        }
        kids.sort_by_cached_key(|t| super::frame::newest(self.goal_since(t), t.created_ms, &t.id));
        let p = self.palette.get();
        let key = "goal-tasks".to_owned();
        let open = self.stage_open.contains(&key);
        let total = kids.len();
        let long = total > LINES + 2;
        if long && !open {
            kids.truncate(LINES);
        }
        let mut list = page_card(&p);
        for (i, t) in kids.into_iter().enumerate() {
            let id = t.id.clone();
            let agent = self.agent_of(t);
            let headed = t.walk && t.parent.as_ref().and_then(|g| self.tasks.iter().find(|x| &x.id == g)).is_some_and(|g| !g.tried.is_empty());
            let line = if headed { String::new() } else { self.goal_card_line(t) };
            list = list.child(
                page_row(&p, i)
                    .id(SharedString::from(format!("goal-card-{}", t.id)))
                    .test_support()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.stage_pick_now(Some(id.clone()));
                        cx.notify();
                    }))
                    .child(super::face::face(&agent.key, theme::z(18.), agent.mood, &p))
                    .child(div().flex_1().min_w_0().truncate().set(Type::Body).text_color(p.label).child(t.title.clone()))
                    .when(!line.is_empty(), |d| d.child(div().flex_shrink_0().set(Type::Subheadline).text_color(p.secondary).child(line)))
                    .children(self.goal_card_time(t, now_ms()).map(|at| div().w(theme::z(44.)).flex_shrink_0().text_right().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.tertiary).child(at))),
            );
        }
        let side = if long { self.goal_side(key, open, format!("Show all {total}"), "Show less", cx) } else { div().set(Type::Subheadline).text_color(p.secondary).child(total.to_string()).into_any_element() };
        Some((title.into(), Some(side), list.into_any_element()))
    }

    fn goal_timeline(&self, goal: &Task, kids: &[&Task], cx: &mut Context<Self>) -> Option<Piece> {
        let p = self.palette.get();
        let now = now_ms();
        let mut lines = timeline(goal, kids, &self.goal.log);
        if lines.is_empty() {
            return None;
        }
        let key = "goal-timeline".to_owned();
        let open = self.stage_open.contains(&key);
        let long = lines.len() > LINES + 2;
        if long && !open {
            lines.truncate(LINES);
        }
        let clock = if lines.iter().any(|l| days_apart(l.at_ms, now) > 0) { 72. } else { 40. };
        let mut list = page_card(&p);
        for (i, l) in lines.into_iter().enumerate() {
            let own = l.task == goal.id;
            let id = l.task.clone();
            list = list.child(
                page_row(&p, i)
                    .id(SharedString::from(format!("goal-line-{i}")))
                    .test_support()
                    .items_start()
                    .py(theme::z(14.))
                    .when(!own, |d| {
                        d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                            this.stage_pick_now(Some(id.clone()));
                            cx.notify();
                        }))
                    })
                    .child(div().w(theme::z(clock)).flex_shrink_0().set(Type::Body).font_features(theme::tabular()).text_color(p.tertiary).child(when(l.at_ms, now)))
                    .child(v_flex().flex_1().min_w_0().gap(theme::z(4.)).child(div().w_full().set(Type::Body).text_color(p.label).child(l.text)).children(l.under.map(|u| div().w_full().set(Type::Subheadline).text_color(p.secondary).child(u)))),
            );
        }
        let more = long.then(|| self.goal_more(key, open, "Show all", "Show less", cx));
        Some((SharedString::default(), None, v_flex().w_full().gap(theme::z(8.)).items_start().child(list).children(more).into_any_element()))
    }

    fn goal_list(&self, goal: &Task, kids: &[&Task], cx: &mut Context<Self>) -> Option<Piece> {
        if goal.accept.is_empty() {
            return None;
        }
        let p = self.palette.get();
        let mut list = page_card(&p);
        let mut items: Vec<&tessel_proto::task::Accept> = goal.accept.iter().collect();
        if settled(goal, kids) {
            items.sort_by_key(|a| proven(&a.id, goal, kids).is_some_and(|t| t.ok && t.how != Some(How::StandIn)));
        }
        for (i, a) in items.into_iter().enumerate() {
            let t = proven(&a.id, goal, kids);
            let (word, tone) = proven_word(t, &p);
            let key = format!("goal-item-{}", a.id);
            let open = self.stage_open.contains(&key);
            let said = t.map(|t| (t.said.trim(), t.ok)).filter(|(s, _)| !s.is_empty()).map(|(s, ok)| if open || ok { sentence(&plain(s)) } else { sentence(&plain(&what_broke(s))) });
            let expect = sentence(&plain(&a.expect));
            let short = t.is_some_and(|t| !t.ok || t.how == Some(How::StandIn));
            let under = |text: String| div().w_full().set(Type::Subheadline).text_color(p.secondary).child(text);
            let k = key.clone();
            list = list.child(
                page_row(&p, i)
                    .id(SharedString::from(key))
                    .test_support()
                    .items_start()
                    .py(theme::z(14.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.stage_open.remove(&k) {
                            this.stage_open.insert(k.clone());
                        }
                        cx.notify();
                    }))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(theme::z(4.))
                            .child(div().w_full().set(Type::Body).text_color(p.label).child(a.title.clone()))
                            .when(open && !expect.is_empty(), |d| d.child(under(format!("Expected: {expect}"))))
                            .children(said.filter(|_| open || short).map(under)),
                    )
                    .child(div().flex_shrink_0().set(Type::Body).text_color(tone).child(word)),
            );
        }
        Some(("Acceptance".into(), None, list.into_any_element()))
    }

    fn goal_lessons(&self) -> Option<Piece> {
        if self.goal.lessons.is_empty() {
            return None;
        }
        let p = self.palette.get();
        let mut list = page_card(&p);
        for (i, l) in self.goal.lessons.iter().rev().enumerate() {
            let what = format!("{} · {}", l.title, if l.dropped { "dropped" } else { "sent back" });
            list = list.child(page_row(&p, i).items_start().py(theme::z(14.)).child(v_flex().flex_1().min_w_0().gap(theme::z(4.)).child(div().w_full().set(Type::Body).text_color(p.label).child(sentence(&l.why))).child(div().w_full().set(Type::Subheadline).text_color(p.secondary).child(what))));
        }
        Some(("Memory".into(), None, list.into_any_element()))
    }

    fn goal_asked(&self, goal: &Task, cx: &mut Context<Self>) -> Option<Piece> {
        let spec = goal.spec.trim();
        if spec.is_empty() || spec == goal.title.trim() {
            return None;
        }
        let p = self.palette.get();
        let key = format!("goal-asked-{}", goal.id);
        let open = self.stage_open.contains(&key);
        let short = clip(spec, 4, 280);
        let long = short.len() < spec.len();
        let text = if open { spec.to_owned() } else { short };
        let body = div().id("goal-asked").test_support().max_w(theme::z(700.)).set(Type::Prose).text_color(p.label).child(TextView::markdown(SharedString::from(format!("{key}-{open}")), text).selectable(true).style(theme::prose(&p)));
        let side = long.then(|| self.goal_side(key, open, "Show all", "Show less", cx));
        Some(("Request".into(), side, body.into_any_element()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shots::goal::{events, family};
    use std::prelude::v1::test;

    fn log(ids: &[&str]) -> BTreeMap<i64, TaskEvent> {
        ids.iter().flat_map(|id| events(id)).map(|e| (e.id, e)).collect()
    }

    fn lines(scene: &str) -> Vec<(String, Option<String>)> {
        let all = family(scene);
        let ids: Vec<&str> = all.iter().map(|t| t.id.as_str()).collect();
        let kids: Vec<&Task> = all[1..].iter().collect();
        timeline(&all[0], &kids, &log(&ids)).into_iter().map(|l| (l.text, l.under)).collect()
    }

    #[test]
    fn the_timeline_says_what_happened_newest_first() {
        let busy = lines("busy");
        assert!(busy[0].0.starts_with("Needs you: How far back should a search look by default?"), "{busy:?}");
        assert_eq!(busy.last().unwrap().0, "Goal set");
        let has = |text: &str| busy.iter().any(|l| l.0 == text);
        assert!(has("Split into 10 tasks") && has("Planning started") && has("Merged: Read kubeconfig and list its clusters") && has("Dropped: A settings window for fonts"), "{busy:?}");
        assert!(busy.iter().any(|l| l.0.starts_with("Sent back: the export breaks on empty rows") && l.1.as_deref() == Some("Export the rows on screen to CSV")), "{busy:?}");
        let done = lines("done");
        assert_eq!((done[0].0.as_str(), done[1].0.as_str()), ("Goal done", "Final check: 7 of 8 work"));
    }

    #[test]
    fn nothing_is_said_without_an_event_for_it() {
        let all = family("busy");
        let kids: Vec<&Task> = all[1..].iter().collect();
        assert_eq!(timeline(&all[0], &kids, &BTreeMap::new()), vec![]);
        assert_eq!(timeline(&all[0], &[], &log(&["gb01", "gd01"])), vec![], "another goal's events are not this one's");
    }

    #[test]
    fn work_sent_back_says_why_in_new_logs_and_old_ones() {
        assert_eq!(sent_back("failed, 1 blocking: sent back to fix (1 of 3): The list drops lines", None), "The list drops lines");
        assert_eq!(sent_back("failed, 1 blocking: sent back to fix (1 of 3)", Some("proved: failed, 1 blocking: The list drops lines")), "The list drops lines");
        assert_eq!(sent_back("failed, 1 blocking: sent back to fix (1 of 3)", None), "failed, 1 blocking");
        assert_eq!(sent_back("sent back by the reviewer: the export breaks on empty rows.", None), "the export breaks on empty rows");
    }

    #[test]
    fn an_item_counts_only_as_far_as_it_was_proven() {
        let p = Palette::light();
        let word = |how: Option<How>, ok: bool| {
            let mut t = family("done")[0].tried[0].clone();
            (t.how, t.ok, t.broken) = (how, ok, false);
            proven_word(Some(&t), &p).0
        };
        assert_eq!(word(Some(How::Real), true), "Works");
        assert_eq!(word(Some(How::StandIn), true), "Partly checked");
        assert_eq!(word(Some(How::NotRun), true), "Not run");
        assert_eq!(word(None, true), "Works");
        assert_eq!(word(Some(How::Real), false), "Doesn't work");
        assert_eq!(proven_word(None, &p).0, "Not run");
        assert_eq!(walked(&family("done")[0].tried).as_deref(), Some("7 of 8 work"));
        assert_eq!(walked(&[]), None);
    }

    #[test]
    fn a_due_date_reads_as_a_day() {
        use chrono::TimeZone as _;
        let at = |d: u32, h: u32, m: u32| chrono::Local.with_ymd_and_hms(2026, 6, d, h, m, 0).unwrap().timestamp_millis() as u64;
        let now = at(10, 12, 0);
        assert_eq!(due_text(at(10, 23, 59), now), "Due today");
        assert_eq!(due_text(at(10, 17, 30), now), "Due today 17:30");
        assert_eq!(due_text(at(10, 9, 0), now), "Due earlier today");
        assert_eq!(due_text(at(11, 23, 59), now), "Due tomorrow");
        assert_eq!(due_text(at(12, 23, 59), now), "Due Friday");
        assert_eq!(due_text(at(28, 23, 59), now), "Due 28 Jun");
        assert_eq!(due_text(at(9, 23, 59), now), "Due yesterday");
        assert_eq!(due_text(at(7, 23, 59), now), "Due 3 days ago");
    }

    #[test]
    fn a_testers_result_is_short_and_names_what_fails() {
        let tried = |title: &str, ok, said: &str| Tried { id: String::new(), title: title.into(), ok, said: said.into(), ms: 0, cost_usd: 0.0, holdout: false, broken: false, how: Some(How::Real) };
        assert_eq!(walk_brief(&[]), None);
        assert_eq!(walk_brief(&[tried("Search", true, "Typed 80."), tried("Stop", true, "Pressed it.")]).as_deref(), Some("All 2 things work."));
        let stand_in = Tried { how: Some(How::StandIn), ..tried("Sign", true, "Opened on the same Mac.") };
        assert_eq!(walked_whole(&[tried("Search", true, "Typed 80."), stand_in]).as_deref(), Some("1 of 2 work, 1 partly checked"));
        assert_eq!(walked_whole(&[tried("Search", true, "Typed 80.")]).as_deref(), Some("1 of 1 work"));
        assert_eq!(walk_brief(&[tried("Search", true, "Typed 80."), tried("Stop", false, "Pressed it. The row didn't go.")]).as_deref(), Some("1 of 2 things work.\n\n**Stop**: The row didn't go."));
    }

    #[test]
    fn a_goal_links_to_its_repository() {
        assert_eq!(repo_page("https://github.com/acme/ports/pull/15").as_deref(), Some("https://github.com/acme/ports"));
        assert_eq!(repo_page("https://github.com/acme/ports"), None);
        assert_eq!(repo_page("file:///tmp/pull/1"), None);
    }

    #[test]
    fn a_failed_check_leads_with_what_broke() {
        assert_eq!(what_broke("Opened 8123 with a click. The panel matched `ps`. Clicking Copy left the clipboard empty (`xclip`). I did not try Ctrl+C."), "Clicking Copy left the clipboard empty (`xclip`).");
        assert_eq!(what_broke("It crashed on start."), "It crashed on start.");
        assert_eq!(what_broke("Looks odd."), "Looks odd.");
    }

    #[test]
    fn a_tile_shows_whole_lines_of_the_newest_output() {
        let out: Vec<String> = ["one", "two two two two", "three"].map(str::to_owned).to_vec();
        assert_eq!(last_lines(&out, 10, 3), ["two two two two", "three"]);
        assert_eq!(last_lines(&out, 10, 2), ["three"]);
        assert_eq!(last_lines(&out, 10, 0), Vec::<String>::new());
        assert_eq!(last_lines(&out[1..2], 5, 2), ["two two tw"]);
    }
}
