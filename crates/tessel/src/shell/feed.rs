use super::escher;
use super::face::{Mood, face};
use super::goal::{plain, sent_back, walked, when};
use super::*;
use std::cell::Cell;
use tessel_proto::StepState;
use tessel_proto::item::ItemBody;
use tessel_proto::team::Team as Crew;
use tessel_proto::task::{Task, TaskEvent, TaskEventKind as Kind};

const MOST: usize = 80;
const BRIEF: usize = 6;
const TOGETHER_MS: u64 = 10 * 60_000;
pub(crate) const TALK_W: f32 = 312.;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Who {
    You,
    Escher,
    Planner(String),
    Builder(String),
    Tester(String),
    Lead(String),
    Member(String, String),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Said {
    pub at_ms: u64,
    pub who: Who,
    pub to: Option<Who>,
    pub text: String,
    pub about: Option<String>,
    pub back: u32,
    pub task: Option<String>,
    pub sour: bool,
}

#[derive(Default)]
pub(crate) struct Tail {
    at: ScrollHandle,
    seen: Cell<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Many {
    Started,
    Merged,
    Dropped,
}

impl Many {
    fn told(self, titles: &[String]) -> String {
        let what = match titles {
            [] => String::new(),
            [one] => format!("“{one}”"),
            [one, two] => format!("“{one}” and “{two}”"),
            [one, two, rest @ ..] => format!("“{one}”, “{two}” and {} more", rest.len()),
        };
        let did = match self {
            Many::Started => "Started",
            Many::Merged => "Merged",
            Many::Dropped => "Never mind",
        };
        format!("{did} {what}")
    }
}

struct Beat {
    who: Who,
    to: Option<Who>,
    text: String,
    about: bool,
    sour: bool,
    many: Option<Many>,
}

fn event_says(e: &TaskEvent, t: &Task, goal: bool, proof: Option<&str>) -> Option<Beat> {
    let d = e.detail.as_str();
    let beat = |who: Who, to: Option<Who>, text: String, sour: bool| Some(Beat { who, to, text, about: false, sour, many: None });
    let tell = |text: String, sour: bool| beat(Who::Escher, None, text, sour);
    let on = |b: Option<Beat>| b.map(|b| Beat { about: true, ..b });
    let many = |m: Many| Some(Beat { who: Who::Escher, to: None, text: m.told(std::slice::from_ref(&t.title)), about: false, sour: false, many: Some(m) });
    match e.kind {
        Kind::Created if goal => beat(Who::You, Some(Who::Escher), t.title.clone(), false),
        Kind::Dispatched if goal => None,
        Kind::Dispatched if t.walk => tell("A tester is trying the finished app".to_owned(), false),
        Kind::Dispatched => many(Many::Started),
        Kind::Split if d.starts_with("its planner filed") => None,
        Kind::Split => tell(sentence(d.split([':', ',']).next().unwrap_or(d)), false),
        Kind::Recovered => {
            let why = d.strip_prefix("started again in a fresh sandbox")?;
            tell(format!("“{}” has a fresh computer. {}", t.title, sentence(&plain(why.rsplit(": ").next().unwrap_or(why)))), false)
        }
        Kind::SentBack if goal => tell(format!("The tester found something. {}", sentence(&plain(d))), true),
        Kind::SentBack => on(tell(sentence(&sent_back(d, proof)), true)),
        Kind::Asked | Kind::Escalated | Kind::Held | Kind::SetAside => {
            let me = if goal { Who::Planner(t.id.clone()) } else if t.walk { Who::Tester(t.id.clone()) } else { Who::Builder(t.id.clone()) };
            let asks = beat(me, Some(Who::You), sentence(&plain(&if d.starts_with("checked: ") { d.to_owned() } else { super::stage::needs_split(d.strip_prefix("set aside for you: ").unwrap_or(d)).0 })), true);
            if goal { asks } else { on(asks) }
        }
        Kind::Chose if d.starts_with("decided without you: ") => {
            let chose = tell(format!("Decided: {}", plain(d.trim_start_matches("decided without you: "))), false);
            if goal { chose } else { on(chose) }
        }
        Kind::Changed => beat(Who::You, Some(if goal { Who::Planner(t.id.clone()) } else { Who::Builder(t.id.clone()) }), sentence(&plain(d.strip_prefix("you asked for a change: ")?.trim_end_matches(": proving it"))), false),
        Kind::Landed if goal => tell("Done. Every task is in".to_owned(), false),
        Kind::Landed if t.walk => tell(walked(&t.tried).map_or_else(|| sentence(&plain(d)), |w| format!("The tester finished: {w}")), false),
        Kind::Landed | Kind::Merged => many(Many::Merged),
        Kind::Dropped if d.starts_with("dropped by you") => Some(Beat { who: Who::You, to: Some(Who::Escher), ..many(Many::Dropped)? }),
        _ => None,
    }
}

pub(crate) fn said<'a>(events: impl Iterator<Item = &'a TaskEvent>, find: impl Fn(&str) -> Option<(&'a Task, bool)>) -> Vec<Said> {
    let mut events: Vec<&TaskEvent> = events.collect();
    events.sort_by_key(|e| (e.at_ms, e.id));
    let mut once: HashSet<(String, &'static str)> = HashSet::new();
    let mut last: HashMap<&str, String> = HashMap::new();
    let mut proofs: HashMap<&str, &str> = HashMap::new();
    let mut run: Option<(Many, Vec<String>)> = None;
    let mut out: Vec<Said> = Vec::new();
    for e in events {
        let Some((t, goal)) = find(&e.task_id) else { continue };
        if e.kind == Kind::Proof {
            proofs.insert(&t.id, &e.detail);
        }
        let Some(b) = event_says(e, t, goal, proofs.get(t.id.as_str()).copied()) else { continue };
        let single = match e.kind {
            Kind::Dispatched => Some("start"),
            Kind::Landed | Kind::Merged => Some("in"),
            _ => None,
        };
        if single.is_some_and(|s| !once.insert((t.id.clone(), s))) || last.get(t.id.as_str()) == Some(&b.text) {
            continue;
        }
        last.insert(&t.id, b.text.clone());
        if let (Some(m), Some((was, titles)), Some(line)) = (b.many, run.as_mut(), out.last_mut())
            && m == *was
            && e.at_ms.saturating_sub(line.at_ms) < TOGETHER_MS
        {
            titles.push(t.title.clone());
            line.text = m.told(titles);
            line.task = None;
            continue;
        }
        run = b.many.map(|m| (m, vec![t.title.clone()]));
        let mut back = 0;
        if e.kind == Kind::SentBack && !goal {
            back = 1;
            if let Some(i) = out.iter().position(|s| s.back > 0 && s.task.as_deref() == Some(t.id.as_str())) {
                back += out.remove(i).back;
            }
        }
        out.push(Said { at_ms: e.at_ms, who: b.who, to: b.to, text: b.text, about: b.about.then(|| t.title.clone()), back, task: Some(t.id.clone()), sour: b.sour });
    }
    out
}

pub(crate) fn engine_told(text: &str) -> Option<String> {
    let first = text.lines().next().unwrap_or_default();
    if text.ends_with("Tell the person what matters about it in a line or two.") {
        return Some(sentence(first.split(':').next().unwrap_or(first).split(". ").next().unwrap_or(first)));
    }
    if let Some(rest) = text.strip_prefix("Report from task ") {
        return rest.split_once(" (").and_then(|(_, r)| r.split_once("): ")).map(|(title, _)| format!("“{title}” reported back"));
    }
    if let Some(rest) = text.strip_prefix("The person set up the team ") {
        return Some(format!("You set up {}", rest.split(". Its work").next().unwrap_or(rest).trim_end_matches('.')));
    }
    text.strip_prefix("The person doesn't want the team ").map(|rest| format!("You turned down {}", rest.trim_end_matches('.')))
}

impl Shell {
    pub(crate) fn tail(&self, key: &str, len: usize) -> ScrollHandle {
        let mut all = self.tails.borrow_mut();
        let t = all.entry(key.to_owned()).or_default();
        let seen = t.seen.replace(len);
        let near = t.at.max_offset().y + t.at.offset().y < px(60.);
        if seen == 0 || (seen != len && near) {
            t.at.scroll_to_bottom();
        }
        t.at.clone()
    }

    fn escher_said(&self, what: &str, id: &str) -> Vec<Said> {
        let Some(items) = self.foreman.and_then(|s| self.items_of(s)) else { return Vec::new() };
        let (what, here) = (format!("\n\nThe {what} selected on screen: "), format!(" ({id})"));
        let mut mine = false;
        let mut out = Vec::new();
        for it in items {
            match &it.body {
                ItemBody::User { text, .. } => {
                    mine = text.split(what.as_str()).nth(1).is_some_and(|r| r.lines().next().unwrap_or(r).ends_with(&here));
                    if mine {
                        out.push(Said { at_ms: it.created_ms, who: Who::You, to: Some(Who::Escher), text: self.by_name(&super::stage::foreman_plain(text)), about: None, back: 0, task: None, sour: false });
                    }
                }
                ItemBody::Text { text, .. } if mine && it.parent.is_none() && !text.trim().is_empty() => {
                    out.push(Said { at_ms: it.created_ms, who: Who::Escher, to: Some(Who::You), text: self.by_name(text.trim()), about: None, back: 0, task: None, sour: false });
                }
                _ => {}
            }
        }
        out
    }

    pub(crate) fn goal_said(&self, goal: &Task) -> Vec<Said> {
        let mut all = said(self.goal.log(), |id| if id == goal.id { self.tasks.iter().find(|t| t.id == id).map(|t| (t, true)) } else { self.tasks.iter().find(|t| t.id == id && t.parent.as_deref() == Some(goal.id.as_str())).map(|t| (t, false)) });
        all.extend(self.escher_said("project", &goal.repo).into_iter().filter(|s| s.at_ms >= goal.created_ms));
        all.sort_by_key(|s| s.at_ms);
        all
    }

    pub(crate) fn repo_said(&self, repo: &str) -> Vec<Said> {
        let mine: HashMap<&str, (&Task, bool)> = self.tasks.iter().filter(|t| t.repo == repo).map(|t| (t.id.as_str(), (t, self.is_goal(t)))).collect();
        let mut all = said(self.task_events.iter(), |id| mine.get(id).copied());
        all.extend(self.escher_said("project", repo));
        all.sort_by_key(|s| s.at_ms);
        all
    }

    fn lead_said(&self, t: &Crew) -> Vec<Said> {
        let lead = || Who::Lead(t.id.clone());
        let items = t.lead.and_then(|s| self.items_of(s)).unwrap_or_default();
        items
            .iter()
            .filter_map(|it| match &it.body {
                ItemBody::User { text, .. } if engine_told(text).is_none() => Some(Said { at_ms: it.created_ms, who: Who::You, to: Some(lead()), text: self.by_name(&super::stage::foreman_plain(text)), about: None, back: 0, task: None, sour: false }),
                ItemBody::Text { text, .. } if it.parent.is_none() && !text.trim().is_empty() => Some(Said { at_ms: it.created_ms, who: lead(), to: Some(Who::You), text: self.by_name(text.trim()), about: None, back: 0, task: None, sour: false }),
                _ => None,
            })
            .collect()
    }

    fn run_said(&self, t: &Crew, s: &SessionSummary) -> Vec<Said> {
        let Some(run) = &s.run else { return Vec::new() };
        let Some(flow) = t.workflows.iter().find(|w| w.id == run.workflow) else { return Vec::new() };
        let by = |i: usize| flow.steps.get(i).and_then(|x| x.by.as_deref()).and_then(|n| t.member(n)).map(|m| Who::Member(super::teams::face_key(t, m), m.name.clone()));
        let title = self.chat_title(s);
        let line = |at_ms: u64, who: Who, to: Option<Who>, text: String, sour: bool| Said { at_ms, who, to, text, about: None, back: 0, task: None, sour };
        let mut out = vec![line(run.started_ms, Who::Escher, None, format!("Started “{title}”"), false)];
        let ended = |step: &tessel_proto::RunStep| step.finished_ms.or(run.finished_ms).unwrap_or(run.started_ms);
        for (i, step) in run.steps.iter().enumerate() {
            let state = if s.asking.is_some() && i == run.at { StepState::Asking } else { step.state };
            match state {
                StepState::Done if i + 1 == run.steps.len() => out.push(line(ended(step), Who::Escher, None, format!("Finished “{title}”"), false)),
                StepState::Failed => out.push(line(ended(step), Who::Escher, None, format!("“{title}” stopped. {}", sentence(run.failed.as_deref().unwrap_or("it ended early"))), true)),
                StepState::Asking => {
                    let asks = super::request(s).map(|(what, _)| what).or_else(|| s.attention.as_ref().and_then(|a| a.note.clone())).unwrap_or_else(|| "Has a question for you".to_owned());
                    let since = s.attention.as_ref().map(|a| a.since_ms).or(step.started_ms).unwrap_or(run.started_ms);
                    out.push(line(since, by(i).unwrap_or_else(|| Who::Lead(t.id.clone())), Some(Who::You), asks, true));
                }
                _ => {}
            }
        }
        out
    }

    pub(crate) fn crew_said(&self, t: &Crew, s: &super::teams::State) -> Vec<Said> {
        let repos = self.crew_repos(t);
        let mine: HashMap<&str, (&Task, bool)> = self.tasks.iter().filter(|x| repos.contains(&x.repo)).map(|x| (x.id.as_str(), (x, self.is_goal(x)))).collect();
        let mut all = said(self.task_events.iter(), |id| mine.get(id).copied());
        all.extend(self.lead_said(t));
        all.extend(self.escher_said("team", &t.id));
        for j in &s.jobs {
            if let super::teams::Doing::Run(id) = &j.does
                && let Some(x) = self.model.summary(*id)
            {
                all.extend(self.run_said(t, x));
            }
        }
        all.sort_by_key(|x| x.at_ms);
        all
    }

    fn who_is(&self, who: &Who) -> (String, String) {
        let role = |id: &str| self.tasks.iter().find(|t| t.id == id).map_or_else(|| "Engineer".to_owned(), |t| self.agent_of(t).role);
        match who {
            Who::You => ("you".into(), "you".into()),
            Who::Escher => (escher::NAME.into(), escher::NAME.into()),
            Who::Planner(id) => (id.clone(), "Planner".into()),
            Who::Builder(id) => (id.clone(), role(id)),
            Who::Tester(id) => (format!("tester-{id}"), "Tester".into()),
            Who::Lead(id) => (format!("{id}/lead"), "Lead".into()),
            Who::Member(key, name) => (key.clone(), name.clone()),
        }
    }

    pub(crate) fn feed(&self, all: &[Said], cx: &mut Context<Self>) -> Div {
        let p = self.palette.get();
        let now = now_ms();
        let mut col = v_flex().w_full();
        let mut before: Option<&Said> = None;
        let from = all.len().saturating_sub(MOST);
        for (i, s) in all.iter().enumerate().skip(from) {
            let near = before.is_some_and(|b| s.at_ms.saturating_sub(b.at_ms) < TOGETHER_MS);
            let same = before.is_some_and(|b| b.who == s.who && b.to == s.to) && (near || (s.who == Who::Escher && s.to.is_none()));
            let (key, name) = self.who_is(&s.who);
            let to = s.to.as_ref().map(|w| self.who_is(w).1);
            let open = s.task.clone();
            let line = div()
                .id(SharedString::from(format!("said-{i}")))
                .test_support()
                .w_full()
                .min_w_0()
                .when(before.is_some(), |d| d.pt(theme::z(if !same { 16. } else if near { 6. } else { 11. })))
                .when_some(open, |d, id| d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| this.open_task(id.clone(), cx))));
            let said = div().min_w_0().set(Type::Body).line_height(theme::z(18.)).text_color(p.label).map(|d| match s.who {
                Who::Escher | Who::Lead(_) if s.about.is_none() && !s.text.starts_with("Decided: ") => d.child(gpui_kit::component::text::TextView::markdown(SharedString::from(format!("said-text-{i}")), s.text.clone()).style(theme::prose(&p))),
                _ => d.child(super::now::inline(&s.text, &p)),
            });
            let said = match &s.about {
                Some(title) => v_flex()
                    .min_w_0()
                    .gap(theme::z(2.))
                    .child(
                        h_flex()
                            .w_full()
                            .gap(theme::z(12.))
                            .items_start()
                            .child(div().flex_1().min_w_0().set(Type::Body).line_height(theme::z(18.)).font_weight(FontWeight::MEDIUM).text_color(p.label).child(title.clone()))
                            .children((s.back > 0).then(|| div().flex_shrink_0().set(Type::Subheadline).line_height(theme::z(18.)).font_features(theme::tabular()).text_color(p.failed).child(if s.back == 1 { "Sent back".to_owned() } else { format!("Sent back {} times", s.back) }))),
                    )
                    .child(said.text_color(p.secondary)),
                None => said,
            };
            let small = |text: String| div().set(Type::Subheadline).text_color(p.secondary).child(text);
            col = col.child(if s.who == Who::You {
                let named = to.filter(|_| !same && !matches!(s.to, Some(Who::Escher | Who::Lead(_)))).map(|n| small(format!("To {n}")));
                line.child(v_flex().w_full().items_end().gap(theme::z(4.)).children(named).child(div().max_w(relative(0.9)).px(theme::z(12.)).py(theme::z(7.)).rounded(theme::z(theme::R_CARD)).bg(p.fill).child(said)))
            } else {
                let head = (!same).then(|| {
                    h_flex()
                        .w_full()
                        .gap(theme::z(4.))
                        .items_center()
                        .child(div().flex_shrink_0().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child(name))
                        .child(div().flex_1().min_w_0().truncate().set(Type::Subheadline).text_color(p.secondary).children(to.map(|n| format!("to {n}"))))
                        .child(div().flex_shrink_0().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.tertiary).child(when(s.at_ms, now)))
                });
                let badge = if same { div().w(theme::z(22.)).flex_shrink_0().into_any_element() } else { face(&key, theme::z(22.), Mood::Working, &p).into_any_element() };
                line.child(
                    h_flex().w_full().items_start().gap(theme::z(9.)).child(badge).child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(theme::z(3.))
                            .children(head)
                            .child(if s.sour { h_flex().w_full().items_stretch().gap(theme::z(8.)).child(div().w(theme::z(2.)).flex_shrink_0().rounded_full().bg(if s.to == Some(Who::You) { theme::needs(&p) } else { p.failed })).child(said.flex_1()) } else { said }),
                    ),
                )
            });
            before = Some(s);
        }
        col
    }

    pub(crate) fn in_thread(&self, id: &str) -> bool {
        use super::stage::Focus;
        let Some(t) = self.tasks.iter().find(|t| t.id == id).filter(|_| self.room_beside()) else { return false };
        match self.stage_focus() {
            Focus::Task(g) => self.is_goal(g) && (g.id == t.id || t.parent.as_ref() == Some(&g.id)),
            Focus::Team(repo) => t.repo == repo,
            Focus::Room(c) => c.problems.is_empty() && self.crew_repos(c).contains(&t.repo),
            _ => false,
        }
    }

    pub(crate) fn answering(&self) -> Option<&Task> {
        let id = self.changing_task.clone().or_else(|| self.open_question()).filter(|id| self.in_thread(id))?;
        self.tasks.iter().find(|t| t.id == id)
    }

    pub(crate) fn talk_field(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let line = |input: AnyElement, send: AnyElement| h_flex().w_full().h(theme::z(42.)).px(theme::z(6.)).gap(theme::z(6.)).items_center().child(div().flex_1().min_w_0().text_size(theme::z(14.)).child(input)).child(send);
        let shell = v_flex().w_full().rounded(theme::z(theme::by_height(44.))).border_1().border_color(p.separator).bg(p.raised);
        let Some(t) = self.answering() else {
            let send = super::composer::submit(&p, "talk-send", "Send", !self.talk_input.read(cx).value().trim().is_empty()).on_click(cx.listener(|this, _, window, cx| this.talk_send(window, cx))).test_support();
            return shell.child(line(Input::new(&self.talk_input).id("talk-input").appearance(false).into_any_element(), send.into_any_element())).into_any_element();
        };
        let changing = self.changing_task.as_deref() == Some(t.id.as_str());
        let dropping = changing && self.dropping_task;
        let agent = self.agent_of(t);
        let to = match (dropping, self.is_goal(t)) {
            (true, true) => "Dropping the goal".to_owned(),
            (true, false) => format!("Dropping “{}”", t.title),
            _ if self.asks_you(t) && self.is_goal(t) => "Answering the planner".to_owned(),
            _ if self.asks_you(t) => format!("Answering {}", agent.role),
            (false, true) => "Changing the goal".to_owned(),
            (false, false) => format!("Changes for {}", agent.role),
        };
        let written = !self.task_change.read(cx).value().trim().is_empty();
        let send = super::composer::submit(&p, "task-change-send", if dropping { "Drop" } else { "Send" }, dropping || written).on_click(cx.listener(|this, _, window, cx| this.change_task(window, cx))).test_support();
        let extra = |id: &'static str, label: &'static str| theme::button(&p, id, label, None, theme::ButtonKind::Ghost).h(theme::z(26.)).px(theme::z(8.)).text_color(p.secondary);
        let rule = (changing && !dropping && !self.asks_you(t)).then(|| extra("task-change-rule", "Send and remember").on_click(cx.listener(|this, _, window, cx| this.change_task_and_teach(window, cx))).test_support().into_any_element());
        let key = (!changing && t.ask.as_deref().is_some_and(super::stage::wants_key)).then(|| {
            extra("task-add-key", "Add a key")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.settings_adding = Some("key");
                    this.run_key("app.settings", serde_json::json!({"section": "keys"}), window, cx);
                }))
                .test_support()
                .into_any_element()
        });
        shell
            .child(
                h_flex()
                    .id("answering")
                    .test_support()
                    .w_full()
                    .h(theme::z(34.))
                    .pl(theme::z(12.))
                    .pr(theme::z(6.))
                    .gap(theme::z(8.))
                    .items_center()
                    .border_b_1()
                    .border_color(p.separator)
                    .child(face(&agent.key, theme::z(16.), agent.mood, &p))
                    .child(div().flex_1().min_w_0().truncate().set(Type::Subheadline).text_color(p.label).child(to))
                    .child(theme::button(&p, "task-change-cancel", "", Some("x"), theme::ButtonKind::Ghost).size(theme::z(24.)).px_0().aria_label("Cancel").on_click(cx.listener(|this, _, window, cx| this.cancel_answer(window, cx))).test_support()),
            )
            .child(line(Input::new(&self.task_change).id("task-change").appearance(false).into_any_element(), send.into_any_element()))
            .children((rule.is_some() || key.is_some()).then(|| h_flex().w_full().px(theme::z(6.)).pb(theme::z(6.)).children(rule).children(key)))
            .into_any_element()
    }

    pub(crate) fn with_question(&self, mut all: Vec<Said>, t: &Task) -> Vec<Said> {
        let mine = |s: &Said| s.to == Some(Who::You) && s.task.as_deref() == Some(t.id.as_str());
        let at_ms = all.iter().rev().find(|s| mine(s)).map_or_else(|| self.goal_since(t), |s| s.at_ms);
        all.retain(|s| !mine(s));
        let who = if self.is_goal(t) { Who::Planner(t.id.clone()) } else if t.walk { Who::Tester(t.id.clone()) } else { Who::Builder(t.id.clone()) };
        all.push(Said { at_ms, who, to: Some(Who::You), text: self.task_says(t), about: (!self.is_goal(t)).then(|| t.title.clone()), back: 0, task: Some(t.id.clone()), sour: true });
        all
    }

    pub(crate) fn conversation(&self, key: &str, all: &[Said], under: Option<AnyElement>, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let log = if all.is_empty() { div().w_full().set(Type::Body).text_color(p.secondary).child("Nothing said yet") } else { self.feed(all, cx) };
        let busy = self.escher_busy().then(|| h_flex().pt(theme::z(14.)).gap(theme::z(9.)).items_center().child(face(escher::NAME, theme::z(22.), Mood::Working, &p)).child(super::frame::mark(super::frame::Mark::Working, true, &p)));
        let under = under.map(|u| div().w_full().pl(theme::z(31.)).pt(theme::z(8.)).child(u));
        self.talking(key, all.len(), v_flex().w_full().child(log).children(under).children(busy).into_any_element(), self.talk_field(cx))
    }

    pub(crate) fn talking(&self, key: &str, len: usize, log: AnyElement, field: AnyElement) -> AnyElement {
        let p = self.palette.get();
        let at = self.tail(key, len);
        v_flex()
            .id("conversation")
            .test_support()
            .size_full()
            .min_h_0()
            .map(|d| if self.room_beside() { d.child(div().flex_shrink_0().px(theme::z(super::frame::GUTTER)).pt(theme::z(16.)).pb(theme::z(10.)).set(Type::Headline).text_color(p.label).child(escher::NAME)) } else { d.pt(theme::z(16.)) })
            .child(div().id("conversation-log").flex_1().min_h_0().w_full().overflow_x_hidden().overflow_y_scroll().track_scroll(&at).child(div().w_full().px(theme::z(super::frame::GUTTER)).pb(theme::z(12.)).child(log)))
            .child(div().flex_shrink_0().w_full().px(theme::z(12.)).pt(theme::z(8.)).pb(theme::z(14.)).child(field))
            .into_any_element()
    }

    pub(crate) fn conversation_brief(&self, all: &[Said], cx: &mut Context<Self>) -> Option<AnyElement> {
        let from = all.len().saturating_sub(BRIEF);
        (!all.is_empty()).then(|| super::team::rail_part(&self.palette.get(), "Conversation", None, [self.feed(&all[from..], cx).into_any_element()]))
    }
}
