use super::goal::Lane;
use super::stage::Focus;
use super::*;
use gpui_kit::component::Icon;
use std::f32::consts::{FRAC_PI_2, TAU};
use tessel_proto::task::{Task, TaskState};

pub(crate) const GUTTER: f32 = 20.;
pub(crate) const VIEW_H: f32 = 40.;
pub(crate) const BAND_H: f32 = 40.;
pub(crate) const ROW_H: f32 = 44.;
pub(crate) const MARK: f32 = 14.;
const PROJECTS: usize = 8;
const TIGHT: f32 = 600.;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Mark {
    Needs,
    Fix,
    Working,
    Checking,
    Paused,
    Queued,
    Draft,
    Snoozed,
    Done,
    Dropped,
    Failed,
    Rest,
}

impl Mark {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Mark::Needs => "Needs you",
            Mark::Fix => "To fix",
            Mark::Working => "Working",
            Mark::Checking => "Checking",
            Mark::Paused => "Paused",
            Mark::Queued => "To do",
            Mark::Draft => "Draft",
            Mark::Snoozed => "Snoozed",
            Mark::Done => "Done",
            Mark::Dropped => "Dropped",
            Mark::Failed => "Failed",
            Mark::Rest => "Idle",
        }
    }

    pub(crate) fn band(self) -> Mark {
        if self == Mark::Draft { Mark::Queued } else { self }
    }

    fn ink(self, p: &Palette) -> Hsla {
        match self {
            Mark::Needs => theme::needs(p),
            Mark::Fix => p.secondary,
            Mark::Working | Mark::Checking => theme::working(p),
            Mark::Paused => p.secondary,
            Mark::Queued | Mark::Draft | Mark::Snoozed | Mark::Dropped => p.tertiary,
            Mark::Done => p.finished,
            Mark::Failed => p.failed,
            Mark::Rest => p.tertiary.opacity(0.7),
        }
    }
}

fn along(c: Point<Pixels>, r: f32, from: f32, len: f32) -> Vec<Point<Pixels>> {
    let n = ((len / TAU * 40.).ceil() as usize).max(2);
    (0..=n)
        .map(|i| {
            let t = from + len * i as f32 / n as f32;
            point(c.x + px(r * t.cos()), c.y + px(r * t.sin()))
        })
        .collect()
}

fn stroke(points: &[Point<Pixels>], wide: f32, ink: Hsla, window: &mut Window) {
    let mut b = PathBuilder::stroke(px(wide));
    for (i, at) in points.iter().enumerate() {
        if i == 0 { b.move_to(*at) } else { b.line_to(*at) }
    }
    if let Ok(path) = b.build() {
        window.paint_path(path, ink);
    }
}

fn slice(c: Point<Pixels>, r: f32, share: f32, ink: Hsla, window: &mut Window) {
    if share <= 0. {
        return;
    }
    let mut b = PathBuilder::fill();
    b.move_to(c);
    for at in along(c, r, -FRAC_PI_2, TAU * share.min(1.)) {
        b.line_to(at);
    }
    b.close();
    if let Ok(path) = b.build() {
        window.paint_path(path, ink);
    }
}

fn round(c: Point<Pixels>, r: f32, ink: Hsla, window: &mut Window) {
    let b = Bounds::new(point(c.x - px(r), c.y - px(r)), gpui_kit::size(px(r * 2.), px(r * 2.)));
    window.paint_quad(fill(b, ink).corner_radii(px(r)));
}

pub(crate) fn mark(kind: Mark, live: bool, p: &Palette) -> Div {
    let ink = kind.ink(p);
    let paper = p.raised;
    let size = theme::z(MARK);
    let holder = div().relative().size(size).flex_shrink_0();
    if live && kind == Mark::Working {
        let core = theme::z(4.);
        let edge = (size - core) / 2.;
        return holder.child(held_canvas(Held::Ring { core: ink, track: p.label.opacity(0.14) }).absolute().inset_0().size_full()).child(div().absolute().left(edge).top(edge).size(core).rounded_full().bg(ink));
    }
    if kind == Mark::Snoozed {
        return holder.child(Icon::empty().path("icons/moon.svg").size(size).text_color(ink));
    }
    if kind == Mark::Paused {
        return holder.child(Icon::empty().path("icons/pause.svg").size(size).text_color(ink));
    }
    holder.child(
        canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                let c = b.center();
                let whole = f32::from(b.size.width);
                let r = whole / 2. - 1.;
                let at = |x: f32, y: f32| point(b.origin.x + px(whole * x), b.origin.y + px(whole * y));
                match kind {
                    Mark::Needs => {
                        round(c, r + 0.5, ink, window);
                        stroke(&[at(0.5, 0.27), at(0.5, 0.54)], 1.7, paper, window);
                        round(at(0.5, 0.71), 1., paper, window);
                    }
                    Mark::Fix => {
                        stroke(&along(c, r, 0., TAU), 1.5, ink, window);
                        stroke(&[at(0.5, 0.29), at(0.5, 0.53)], 1.5, ink, window);
                        round(at(0.5, 0.69), 0.9, ink, window);
                    }
                    Mark::Done => {
                        round(c, r + 0.5, ink, window);
                        stroke(&[at(0.30, 0.52), at(0.44, 0.66), at(0.70, 0.37)], 1.6, paper, window);
                    }
                    Mark::Rest => round(c, 2.5, ink, window),
                    Mark::Dropped | Mark::Failed => {
                        round(c, r + 0.5, ink, window);
                        stroke(&[at(0.35, 0.35), at(0.65, 0.65)], 1.5, paper, window);
                        stroke(&[at(0.65, 0.35), at(0.35, 0.65)], 1.5, paper, window);
                    }
                    Mark::Draft => {
                        for i in 0..8 {
                            stroke(&along(c, r, TAU * i as f32 / 8., TAU / 14.), 1.5, ink, window);
                        }
                    }
                    Mark::Queued | Mark::Snoozed | Mark::Paused => stroke(&along(c, r, 0., TAU), 1.5, ink, window),
                    Mark::Working | Mark::Checking => {
                        stroke(&along(c, r, 0., TAU), 1.5, ink, window);
                        slice(c, r - 2., if kind == Mark::Working { 0.5 } else { 0.75 }, ink, window);
                    }
                }
            },
        )
        .size_full(),
    )
}

pub(crate) fn portion(share: f32, ink: Hsla) -> Div {
    div().relative().size(theme::z(MARK)).flex_shrink_0().child(
        canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                let c = b.center();
                let r = f32::from(b.size.width) / 2. - 1.;
                stroke(&along(c, r, 0., TAU), 1.5, ink, window);
                slice(c, r - 2., share, ink, window);
            },
        )
        .size_full(),
    )
}

pub(crate) fn lead(el: impl IntoElement) -> Div {
    h_flex().w(theme::z(18.)).flex_shrink_0().child(el)
}

pub(crate) fn band(p: &Palette, lead: Option<Div>, title: impl Into<SharedString>, n: Option<usize>) -> Div {
    h_flex()
        .w_full()
        .flex_shrink_0()
        .h(theme::z(BAND_H))
        .px(theme::z(GUTTER))
        .gap(theme::z(12.))
        .items_center()
        .bg(p.fill.opacity(0.7))
        .border_b_1()
        .border_color(p.separator.opacity(0.7))
        .children(lead)
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .gap(theme::z(8.))
                .items_center()
                .child(div().min_w_0().truncate().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child(title.into()))
                .children(n.map(|n| div().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(n.to_string()))),
        )
}

pub(crate) fn heading(p: &Palette, text: impl Into<SharedString>) -> Div {
    div().set(Type::Callout).font_weight(FontWeight::SEMIBOLD).text_color(p.secondary).child(text.into())
}

pub(crate) fn row(p: &Palette, id: impl Into<SharedString>) -> gpui_kit::base::test_support::Observed<Stateful<Div>> {
    let hover = p.hover;
    line(p, id).cursor_pointer().hover(move |d| d.bg(hover))
}

pub(crate) fn line(p: &Palette, id: impl Into<SharedString>) -> gpui_kit::base::test_support::Observed<Stateful<Div>> {
    h_flex()
        .id(id.into())
        .test_support()
        .w_full()
        .min_h(theme::z(ROW_H))
        .py(theme::z(8.))
        .px(theme::z(GUTTER))
        .gap(theme::z(12.))
        .items_center()
        .border_b_1()
        .border_color(p.separator.opacity(0.7))
}

pub(crate) const ACTS: f32 = 160.;

pub(crate) fn acts(el: impl IntoElement) -> Div {
    h_flex().min_w(theme::z(ACTS)).flex_shrink_0().justify_end().child(el)
}

pub(crate) fn time(p: &Palette, text: String) -> Div {
    div().w(theme::z(36.)).flex_shrink_0().text_right().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(text)
}

pub(crate) fn chip(p: &Palette, lead: Option<Div>, text: impl Into<SharedString>) -> Div {
    h_flex()
        .flex_shrink_0()
        .h(theme::z(24.))
        .px(theme::z(8.))
        .gap(theme::z(6.))
        .items_center()
        .rounded(theme::z(theme::R_TILE))
        .border_1()
        .border_color(p.separator)
        .bg(p.raised)
        .set(Type::Subheadline)
        .font_features(theme::tabular())
        .text_color(p.label)
        .children(lead)
        .child(text.into())
}

pub(crate) fn search(p: &Palette, state: &Entity<InputState>, id: &'static str) -> Div {
    h_flex()
        .w(theme::z(200.))
        .flex_shrink_0()
        .h(theme::z(28.))
        .px(theme::z(8.))
        .gap(theme::z(6.))
        .items_center()
        .rounded(theme::z(theme::R_TILE))
        .bg(p.fill)
        .child(Icon::empty().path("icons/search.svg").size(theme::z(13.)).text_color(p.secondary))
        .child(div().flex_1().min_w_0().ml(theme::z(-10.)).set(Type::Body).child(Input::new(state).id(id).appearance(false)))
}

pub(crate) fn glyph(p: &Palette, icon: &str) -> Div {
    div().flex_shrink_0().child(Icon::empty().path(format!("icons/{icon}.svg")).size(theme::z(13.)).text_color(p.secondary))
}

type Go = Box<dyn Fn(&mut Shell, &mut Context<Shell>)>;

struct Crumb {
    id: String,
    project: bool,
    long: bool,
    label: String,
    go: Go,
}

struct Place {
    crumbs: Vec<Crumb>,
    lead: Option<AnyElement>,
    title: String,
    side: Option<AnyElement>,
    acts: Vec<AnyElement>,
}

impl Place {
    fn named(title: &str) -> Place {
        Place { crumbs: Vec::new(), lead: None, title: title.to_owned(), side: None, acts: Vec::new() }
    }
}

fn to(pick: &str) -> Go {
    let pick = pick.to_owned();
    Box::new(move |this, cx| {
        this.stage_pick_now(Some(pick.clone()));
        cx.notify();
    })
}

#[derive(Clone, Copy)]
pub(crate) enum Thing<'a> {
    Task(&'a Task),
    Chat(&'a SessionSummary),
    Team(&'a tessel_proto::team::Team),
}

pub(crate) type Newest = (std::cmp::Reverse<u64>, std::cmp::Reverse<u64>, String);

pub(crate) fn newest(at_ms: u64, made_ms: u64, id: impl std::fmt::Display) -> Newest {
    (std::cmp::Reverse(at_ms), std::cmp::Reverse(made_ms), id.to_string())
}

pub(crate) fn longest(since_ms: u64, made_ms: u64, id: impl std::fmt::Display) -> Newest {
    newest(u64::MAX - since_ms, u64::MAX - made_ms, id)
}

pub(crate) fn chat_since(s: &SessionSummary) -> u64 {
    s.run.as_ref().and_then(|r| r.finished_ms).or(s.attention.as_ref().map(|a| a.since_ms)).or(s.activity_since_ms).unwrap_or(s.updated_ms)
}

fn part_asks(s: &SessionSummary) -> bool {
    s.asking.is_some() || (super::now::told_you(s) && s.attention.as_ref().is_some_and(|a| a.reason == tessel_proto::AttentionReason::Blocked))
}

fn run_name<'a>(s: &'a SessionSummary, run: &'a tessel_proto::Run) -> &'a str {
    if s.goal.trim().is_empty() { &run.name } else { &s.goal }
}

impl Shell {
    pub(crate) fn order_of(&self, x: &Thing<'_>, m: Mark) -> (Mark, u8, Newest) {
        let by = |since: u64, made: u64, id: &dyn std::fmt::Display| if m == Mark::Needs { longest(since, made, id) } else { newest(since, made, id) };
        match x {
            Thing::Team(t) => (m, 0, newest(0, 0, &t.id)),
            Thing::Task(t) => (m, 1, by(self.goal_since(t), t.created_ms, &t.id)),
            Thing::Chat(s) => (m, 1, by(chat_since(s), s.created_ms, &s.id)),
        }
    }

    pub(crate) fn sorted<'a>(&self, mut all: Vec<(Thing<'a>, Mark)>) -> Vec<(Thing<'a>, Mark)> {
        all.sort_by_cached_key(|(x, m)| self.order_of(x, *m));
        all
    }

    fn stands(&self, t: &Task) -> bool {
        !t.cleared && (t.state == TaskState::Review || super::stage::pr_open(t) || self.plan_stalled(t))
    }

    pub(crate) fn wants_you(&self, t: &Task) -> bool {
        self.stands(t) && !super::later::asleep_task(t, super::now_ms())
    }

    pub(crate) fn chat_wants(&self, s: &SessionSummary) -> bool {
        self.chat_mark(s) == Mark::Needs
    }

    pub(crate) fn chat_mark(&self, s: &SessionSummary) -> Mark {
        use tessel_proto::RunState;
        if s.asking.is_some() || super::now::told_you(s) || crate::model::pr_broken(s) {
            return if super::later::asleep_session(s, super::now_ms()) { Mark::Snoozed } else { Mark::Needs };
        }
        if let Some(run) = s.run.as_ref().filter(|r| !r.done() && r.failed.is_none()) {
            return if run.steps.get(run.at).is_some_and(|x| x.state == tessel_proto::StepState::Asking) { Mark::Needs } else { Mark::Working };
        }
        match s.run_state {
            RunState::Starting | RunState::Working => Mark::Working,
            _ if self.fixing(s) => Mark::Fix,
            _ => Mark::Done,
        }
    }

    pub(crate) fn run_chats(&self) -> impl Iterator<Item = &SessionSummary> {
        let now = super::now_ms();
        let runs: std::collections::HashMap<SessionId, bool> = self.model.sessions.iter().filter_map(|s| s.run.as_ref().map(|r| (s.id, !r.done() && r.failed.is_none()))).collect();
        let asked: std::collections::HashSet<SessionId> = self.model.sessions.iter().filter(|s| s.run.is_none() && part_asks(s)).filter_map(|s| s.parent).filter(|r| runs.get(r) == Some(&true)).collect();
        self.model
            .sessions
            .iter()
            .filter(move |s| match s.parent.filter(|_| s.run.is_none()).and_then(|r| runs.get(&r)) {
                Some(going) => *going && part_asks(s),
                None => !asked.contains(&s.id) || s.asking.is_some(),
            })
            .filter(|s| self.foreman != Some(s.id) || s.asking.is_some())
            .filter(|s| !self.tasks.iter().any(|t| t.session == Some(s.id)))
            .filter(move |s| !matches!(self.chat_mark(s), Mark::Done | Mark::Fix) || super::goal::days_apart(s.updated_ms, now) == 0)
    }

    pub(crate) fn run_behind<'a>(&'a self, s: &'a SessionSummary) -> Option<&'a SessionSummary> {
        if s.run.is_some() {
            return Some(s);
        }
        self.model.sessions.iter().find(|r| Some(r.id) == s.parent && r.run.is_some())
    }

    pub(crate) fn chat_title(&self, s: &SessionSummary) -> String {
        let top = self.run_behind(s).unwrap_or(s);
        let Some(run) = &top.run else { return top.goal.clone() };
        let name = run_name(top, run);
        let mut alike = self.model.sessions.iter().filter(|x| x.id != top.id).filter_map(|x| x.run.as_ref().filter(|r| r.workflow == run.workflow && run_name(x, r) == name)).peekable();
        if name != run.name && alike.peek().is_none() {
            return name.to_owned();
        }
        let same_day = alike.any(|r| super::goal::days_apart(r.started_ms, run.started_ms) == 0);
        format!("{name}, {}", super::goal::day_of(run.started_ms, same_day))
    }

    pub(crate) fn things(&self) -> Vec<(Thing<'_>, Mark)> {
        let counts = |t: &&Task| !t.cleared && t.state != TaskState::Dropped && (!self.is_goal(t) || self.wants_you(t) || (t.state == TaskState::Running && self.task_live(t)));
        let tasks = self.tasks.iter().filter(counts).map(|t| (Thing::Task(t), self.mark_of(t)));
        let chats = self.run_chats().map(|s| (Thing::Chat(s), self.chat_mark(s)));
        let broken = self.crews().iter().filter(|t| !t.problems.is_empty()).map(|t| (Thing::Team(t), Mark::Needs));
        tasks.chain(chats).chain(broken).collect()
    }

    fn covers(&self, t: &tessel_proto::team::Team) -> bool {
        self.board_project.is_none() || self.crew_repos(t).iter().any(|r| self.in_board(r))
    }

    pub(crate) fn chat_on_board(&self, s: &SessionSummary) -> bool {
        self.in_board(super::map::chat_repo(s)) || self.crew_of_chat(s).is_some_and(|t| self.covers(t))
    }

    pub(crate) fn on_board(&self, x: &Thing<'_>) -> bool {
        match x {
            Thing::Task(t) => self.in_board(&t.repo),
            Thing::Chat(s) => self.chat_on_board(s),
            Thing::Team(t) => self.covers(t),
        }
    }

    pub(crate) fn tally(&self, mine: impl Fn(&Thing<'_>) -> bool) -> super::map::Tally {
        super::map::Tally::of(self.things().iter().filter(|(x, _)| mine(x)).map(|(_, m)| *m))
    }

    pub(crate) fn repo_tally(&self, repo: &str) -> super::map::Tally {
        self.tally(|x| match x {
            Thing::Task(t) => t.repo == repo,
            Thing::Chat(s) => super::map::chat_repo(s) == repo,
            Thing::Team(_) => false,
        })
    }

    pub(crate) fn mark_of(&self, t: &Task) -> Mark {
        if self.stands(t) {
            return if super::later::asleep_task(t, super::now_ms()) { Mark::Snoozed } else { Mark::Needs };
        }
        match t.state {
            TaskState::Dropped => Mark::Dropped,
            TaskState::Draft => Mark::Draft,
            _ => match Lane::of(t) {
                Lane::Needs => Mark::Needs,
                Lane::Done => Mark::Done,
                Lane::Working | Lane::Checking if self.factory_paused() => Mark::Paused,
                Lane::Checking => Mark::Checking,
                Lane::Working => Mark::Working,
                Lane::Snoozed => Mark::Snoozed,
                Lane::Todo => Mark::Queued,
            },
        }
    }

    pub(crate) fn mark_for(&self, t: &Task) -> Div {
        let p = self.palette.get();
        let kind = self.mark_of(t);
        if self.is_goal(t) && !matches!(kind, Mark::Needs | Mark::Draft) && !t.state.finished() {
            return portion(self.goal_share(t), kind.ink(&p));
        }
        mark(kind, self.task_live(t), &p)
    }

    pub(crate) fn goal_share(&self, goal: &Task) -> f32 {
        let kids = self.plan_steps(goal);
        let steps = kids.iter().filter(|k| k.state != TaskState::Dropped);
        let (all, done) = (steps.clone().count(), steps.filter(|k| Lane::of(k) == Lane::Done).count());
        if all == 0 { 0. } else { done as f32 / all as f32 }
    }

    fn bar_tight(&self) -> bool {
        self.stage_w.get() < f32::from(theme::z(TIGHT))
    }

    fn new_task(&self, id: &'static str, repo: Option<String>, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let tight = self.bar_tight();
        theme::button(&p, id, if tight { "" } else { "New task" }, Some("plus"), theme::ButtonKind::Secondary)
            .aria_label("New task")
            .when(tight, |b| b.tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new("New task").build(w, cx)))
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(r) = repo.clone() {
                    this.board_project = Some(r);
                    this.board_issues = None;
                }
                this.stage_pick_now(Some("new".into()));
                cx.notify();
            }))
            .test_support()
            .into_any_element()
    }

    fn scope(&self, cx: &mut Context<Self>) -> AnyElement {
        let one = matches!(self.stage_focus(), Focus::Issues | Focus::Rules);
        let mut projects = if one { Vec::new() } else { vec![(String::new(), "All projects".to_owned())] };
        projects.extend(self.board_projects().into_iter().map(|f| (f.clone(), super::projects::folder_name(&f))));
        let project = if one { self.board_repo() } else { self.board_project.clone() }.unwrap_or_default();
        let label = projects.iter().find(|(v, _)| *v == project).map_or_else(|| if one { "Pick a project".to_owned() } else { "All projects".to_owned() }, |(_, l)| l.clone());
        let pick = self.select(
            super::select::Select { id: "board-project".into(), label, options: projects, current: project, width: None, height: theme::CONTROL_H, up: false },
            std::rc::Rc::new(|this: &mut Shell, value: &str, _: &mut Window, _: &mut Context<Shell>| {
                this.board_project = (!value.is_empty()).then(|| value.to_owned());
                this.board_issues = None;
                this.board_rules = None;
                match this.stage_pick.as_deref() {
                    Some("issues") => this.ask_issues(),
                    Some("rules") => this.ask_rules(),
                    _ => {}
                }
            }),
            cx,
        );
        div().w(theme::z(if self.bar_tight() { 112. } else { 140. })).flex_shrink_0().child(pick).into_any_element()
    }

    fn team_crumb(&self, id: &str, repo: &str) -> Crumb {
        let team = format!("{}{repo}", super::map::TEAM);
        Crumb {
            id: id.into(),
            project: true,
            long: false,
            label: super::projects::folder_name(repo),
            go: Box::new(move |this, cx| {
                this.ask_team_rules(&team);
                this.stage_pick_now(Some(team.clone()));
                cx.notify();
            }),
        }
    }

    fn place(&self, cx: &mut Context<Self>) -> Place {
        let p = self.palette.get();
        match self.stage_focus() {
            Focus::Now => Place { acts: vec![self.scope(cx), self.new_task("now-new", None, cx)], ..Place::named("Now") },
            Focus::All => {
                let paused = self.factory_paused();
                let (word, tight) = (if paused { "Resume" } else { "Pause" }, self.bar_tight());
                let pause = theme::button(&p, "board-pause", if tight { "" } else { word }, Some(if paused { "play" } else { "pause" }), theme::ButtonKind::Secondary)
                    .aria_label(word)
                    .when(tight, |b| b.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(word).build(w, cx)))
                    .on_click(cx.listener(move |this, _, window, cx| this.set_paused(!paused, window, cx)))
                    .test_support()
                    .into_any_element();
                Place { acts: vec![self.scope(cx), pause, self.new_task("runs-new", None, cx)], ..Place::named("Runs") }
            }
            Focus::Map => Place { side: Some(self.map_counts()), acts: vec![self.scope(cx), self.new_task("map-new", None, cx)], ..Place::named("Map") },
            Focus::Issues => Place { acts: vec![self.scope(cx)], ..Place::named("Issues") },
            Focus::Rules => Place { acts: vec![self.scope(cx)], ..Place::named("Rules") },
            Focus::New => Place { crumbs: vec![self.board_repo().map_or_else(|| Crumb { id: "work-back".into(), project: false, long: false, label: "Runs".into(), go: to("all") }, |r| self.team_crumb("work-back", &r))], ..Place::named("New task") },
            Focus::Talk => Place { lead: Some(super::face::face(super::escher::NAME, theme::z(18.), self.escher_mood(), &p).into_any_element()), side: self.talk_said(), ..Place::named(super::escher::NAME) },
            Focus::Teams => Place { side: self.teams_said(), acts: vec![self.new_team_button(self.bar_tight(), cx)], ..Place::named("Teams") },
            Focus::Room(t) => Place { crumbs: vec![Crumb { id: "work-back".into(), project: false, long: false, label: "Teams".into(), go: to("teams") }], lead: Some(super::teams::tile(t, 18., &p).into_any_element()), title: t.name.clone(), side: None, acts: self.room_acts(t, cx) },
            Focus::Team(repo) => {
                let name = super::projects::folder_name(repo);
                let lead = super::avatar::letter(&name, f32::from(theme::z(18.)), f32::from(theme::z(5.)), &p).into_any_element();
                Place { crumbs: vec![Crumb { id: "work-back".into(), project: false, long: false, label: "Map".into(), go: Box::new(|this, cx| this.zoom_out(cx)) }], lead: Some(lead), side: None, acts: vec![self.new_task("work-new", Some(repo.to_owned()), cx)], title: name }
            }
            Focus::Task(t) if self.is_goal(t) => Place { crumbs: vec![self.team_crumb("work-back", &t.repo)], lead: None, title: t.title.clone(), side: None, acts: self.goal_acts(t, cx) },
            Focus::Task(t) => {
                let mut crumbs = vec![self.team_crumb("work-team", &t.repo)];
                if let Some(goal) = t.parent.as_ref().and_then(|g| self.tasks.iter().find(|x| &x.id == g)) {
                    crumbs.push(Crumb { id: format!("task-goal-{}", t.id), project: false, long: true, label: goal.title.clone(), go: to(&goal.id) });
                }
                Place { crumbs, lead: None, title: t.title.clone(), side: None, acts: self.task_acts(t, cx) }
            }
        }
    }

    pub(crate) fn place_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let place = self.place(cx);
        let shut = self.drawer("sidebar").is_some_and(|d| !d.open);
        let toggle = Button::new("stage-sidebar")
            .ghost()
            .small()
            .icon(Icon::empty().path("icons/panel-left.svg"))
            .tooltip(if shut { "Show sidebar" } else { "Hide sidebar" })
            .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)));
        let mut way = h_flex().flex_1().min_w_0().gap(theme::z(2.)).items_center();
        let tight = self.bar_tight();
        let deep = place.crumbs.iter().any(|c| c.long);
        for c in place.crumbs {
            let go = c.go;
            way = way
                .child(
                    h_flex()
                        .id(SharedString::from(c.id))
                        .test_support()
                        .aria_label(SharedString::from(c.label.clone()))
                        .flex_shrink(if tight || c.long { 100. } else { 0. })
                        .min_w(theme::z(if c.project { 32. } else { 44. }))
                        .when(!c.long, |d| d.max_w(theme::z(180.)))
                        .h(theme::z(26.))
                        .px(theme::z(6.))
                        .gap(theme::z(7.))
                        .items_center()
                        .rounded(theme::z(theme::R_TILE))
                        .cursor_pointer()
                        .set(Type::Body)
                        .text_color(p.secondary)
                        .hover(|d| d.bg(p.hover).text_color(p.label))
                        .on_click(cx.listener(move |this, _, _, cx| go(this, cx)))
                        .when(c.project, |d| d.child(super::avatar::letter(&c.label, f32::from(theme::z(18.)), f32::from(theme::z(5.)), &p)))
                        .child(div().min_w_0().truncate().child(c.label)),
                )
                .child(Icon::empty().path("icons/chevron-right.svg").size(theme::z(12.)).flex_shrink_0().text_color(p.secondary));
        }
        let title = place.title;
        let whole = title.clone();
        way = way.child(
            h_flex()
                .id("place-title")
                .flex_shrink(if deep { 0. } else { 1. })
                .min_w_0()
                .when(deep, |d| d.max_w(relative(0.75)))
                .px(theme::z(6.))
                .gap(theme::z(8.))
                .items_center()
                .children(place.lead)
                .child(div().min_w_0().truncate().set(Type::Body).font_weight(FontWeight::SEMIBOLD).text_color(p.label).child(title))
                .when(whole.chars().count() > 40, |d| d.tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(whole.clone()).build(window, cx))),
        );
        self.drag_region("stage-bar", cx)
            .flex()
            .items_center()
            .flex_shrink_0()
            .w_full()
            .h(px(super::panes::HEADER_H))
            .gap(theme::z(8.))
            .pl(px(if shut && !self.fullscreen { theme::WINDOW_BUTTONS_W + 4. } else { 12. }))
            .pr(theme::z(GUTTER))
            .border_b_1()
            .border_color(p.separator)
            .when(self.drawer("sidebar").is_some(), |d| d.child(toggle))
            .child(way.children(place.side.map(|s| div().flex_shrink_0().ml(theme::z(8.)).child(s))))
            .child(h_flex().flex_shrink_0().gap(theme::z(8.)).items_center().children(place.acts))
            .into_any_element()
    }

    pub(crate) fn view_bar(&self) -> Div {
        let p = self.palette.get();
        h_flex().w_full().flex_shrink_0().h(theme::z(VIEW_H)).px(theme::z(GUTTER)).gap(theme::z(8.)).items_center().border_b_1().border_color(p.separator.opacity(0.7))
    }

    pub(crate) fn project_rows(&self, on: Option<&str>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette.get();
        let mut repos = self.board_projects();
        if repos.is_empty() {
            return None;
        }
        repos.sort_by_key(|r| super::projects::folder_name(r).to_lowercase());
        let over = repos.len().saturating_sub(PROJECTS);
        let rows: Vec<AnyElement> = repos
            .into_iter()
            .take(PROJECTS)
            .map(|repo| {
                let name = super::projects::folder_name(&repo);
                let sum = self.repo_tally(&repo);
                let (needs, live) = (sum.asking, sum.busy() > 0);
                let team = format!("{}{repo}", super::map::TEAM);
                let here = on == Some(repo.as_str());
                theme::side_row(&p, SharedString::from(format!("stage-project-{name}")), here, theme::SIDE_ROW_H)
                    .test_support()
                    .items_center()
                    .child(super::avatar::letter(&name, f32::from(theme::z(theme::SIDE_ICON)), f32::from(theme::z(5.)), &p))
                    .child(div().flex_1().min_w_0().truncate().set(Type::Body).text_color(p.label).child(name))
                    .when(needs > 0, |d| d.child(div().flex_shrink_0().set(Type::Subheadline).font_weight(FontWeight::SEMIBOLD).font_features(theme::tabular()).text_color(theme::needs(&p)).child(needs.to_string())))
                    .when(needs == 0 && live, |d| d.child(div().size(theme::z(6.)).flex_shrink_0().rounded_full().bg(theme::working(&p))))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.ask_team_rules(&team);
                        this.stage_pick_now(Some(team.clone()));
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect();
        Some(
            v_flex()
                .w_full()
                .pt(theme::z(18.))
                .gap(theme::z(1.))
                .child(div().px(theme::z(theme::SIDE_INSET + theme::SIDE_PAD)).pb(theme::z(5.)).set(Type::Subheadline).font_weight(FontWeight::MEDIUM).text_color(p.secondary).child("Projects"))
                .children(rows)
                .when(over > 0, |d| {
                    d.child(
                        theme::side_row(&p, "stage-projects-more", false, theme::SIDE_ROW_H)
                            .test_support()
                            .items_center()
                            .child(div().set(Type::Body).text_color(p.secondary).child(format!("{over} more")))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.stage_pick_now(Some("map".into()));
                                cx.notify();
                            })),
                    )
                })
                .into_any_element(),
        )
    }
}
