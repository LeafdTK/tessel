use super::face::{Mood, face};
use super::frame::{Mark, Thing};
use super::goal::Lane;
use super::progress::{at_it, how_far};
use super::screen::{Screen, glass, screen_of};
use super::agents::{Agent, Opens};
use super::stage::Focus;
use super::team::on_a_machine;
use super::*;
use gpui_kit::component::Icon;
use tessel_proto::task::{Live, Task, TaskState};

const TILE: f32 = 252.;
const WIDEST: f32 = 360.;
const WIDEST_FEW: f32 = 520.;
const FEW: usize = 2;
const BAR: f32 = 30.;
const GLASS: f32 = 132.;
const BIG_LEAVES: f32 = 470.;
const BIG_LEAST: f32 = 201.;
const BIG_BESIDE: f32 = 220.;
const BIG_MOST: f32 = 300.;
const BIG_PICTURE: f32 = 460.;
const GAP: f32 = 12.;
const SHOWN: usize = 8;
pub(super) const LINGER_MS: u64 = 45_000;
const SHUT: &str = "computers-shut";
const OPEN: &str = "computers-open";

#[derive(Default)]
pub(crate) struct Left {
    at_work: HashSet<String>,
    since: HashMap<String, u64>,
}

impl Left {
    #[cfg(test)]
    pub(crate) fn forget(&mut self) {
        self.since.clear();
    }
}

fn seat_id(x: &Thing<'_>) -> String {
    match x {
        Thing::Task(t) => t.id.clone(),
        Thing::Chat(s) => s.id.to_string(),
        Thing::Team(d) => d.id.clone(),
    }
}

pub(super) fn going(t: &Task) -> bool {
    on_a_machine(t) && matches!(Lane::of(t), Lane::Working | Lane::Checking)
}

#[derive(Default)]
pub(super) struct Seats<'a> {
    pub(super) awake: Vec<Thing<'a>>,
    asleep: Vec<&'a Task>,
}

impl Shell {
    pub(super) fn seats(&self) -> Option<Seats<'_>> {
        let (tasks, chats): (Vec<&Task>, Vec<&SessionSummary>) = match self.stage_focus() {
            Focus::Now => (self.tasks.iter().collect(), self.run_chats().filter(|s| self.crew_of_chat(s).is_some()).collect()),
            Focus::Team(repo) if self.tab_of(repo) == super::project::Tab::Board => (self.tasks.iter().filter(|t| t.repo == repo).collect(), Vec::new()),
            Focus::Task(t) if self.is_goal(t) && !t.state.finished() => (std::iter::once(t).chain(self.plan_steps(t)).collect(), Vec::new()),
            Focus::Room(crew) if self.teams_page.room == super::teams::Room::Board => {
                let repos = self.crew_repos(crew);
                (self.tasks.iter().filter(|t| repos.contains(&t.repo)).collect(), self.run_chats().filter(|s| self.crew_has(crew, &repos, &Thing::Chat(s))).collect())
            }
            _ => return None,
        };
        let now = now_ms();
        let stays = |id: &str| self.left.since.get(id).is_some_and(|at| now.saturating_sub(*at) < LINGER_MS);
        let on = |t: &Task| going(t) || (stays(&t.id) && !t.cleared);
        let mut awake: Vec<&Task> = tasks.iter().copied().filter(|t| on(t)).collect();
        awake.sort_by_key(|t| (t.created_ms, t.id.clone()));
        let crew = matches!(self.stage_focus(), Focus::Task(_));
        let mut asleep: Vec<&Task> = tasks.into_iter().filter(|t| crew && !on(t) && !t.cleared && matches!(Lane::of(t), Lane::Todo | Lane::Needs) && t.state != TaskState::Draft && !t.state.finished()).collect();
        asleep.sort_by_key(|t| (Lane::of(t) != Lane::Needs, t.created_ms, t.id.clone()));
        let mut talks: Vec<&SessionSummary> = chats.into_iter().filter(|s| self.chat_mark(s) == Mark::Working || (stays(&s.id.to_string()) && s.archived_ms.is_none())).collect();
        talks.sort_by_key(|s| (s.created_ms, s.id.0));
        Some(Seats { awake: awake.into_iter().map(Thing::Task).chain(talks.into_iter().map(Thing::Chat)).collect(), asleep })
    }

    pub(crate) fn seats_tick(&mut self) {
        let now = now_ms();
        let at_work: HashSet<String> = self.tasks.iter().filter(|t| going(t)).map(|t| t.id.clone()).chain(self.run_chats().filter(|s| self.chat_mark(s) == Mark::Working).map(|s| s.id.to_string())).collect();
        let Left { at_work: before, since } = &mut self.left;
        since.retain(|id, at| !at_work.contains(id) && now.saturating_sub(*at) < LINGER_MS);
        since.extend(before.iter().filter(|id| !at_work.contains(*id)).map(|id| (id.clone(), now)));
        *before = at_work;
    }

    fn dock_open(&self, awake: usize) -> bool {
        if awake > 0 { !self.stage_open.contains(SHUT) } else { self.stage_open.contains(OPEN) }
    }

    pub(super) fn at_work(&self, x: &Thing<'_>) -> bool {
        match x {
            Thing::Task(t) => going(t),
            Thing::Chat(s) => self.chat_mark(s) == Mark::Working,
            Thing::Team(_) => false,
        }
    }

    pub(crate) fn docked(&self) -> Vec<&Task> {
        let Some(seats) = self.seats() else { return Vec::new() };
        if !matches!(self.stage_focus(), Focus::Now) && !self.dock_open(seats.awake.len()) {
            return Vec::new();
        }
        seats.awake.into_iter().take(SHOWN).filter_map(|x| if let Thing::Task(t) = x { Some(t) } else { None }).collect()
    }

    pub(crate) fn dock(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if matches!(self.stage_focus(), Focus::Now) {
            return None;
        }
        let p = self.palette.get();
        let seats = self.seats()?;
        let on = seats.awake.len();
        if on == 0 && seats.asleep.is_empty() {
            return None;
        }
        let open = self.dock_open(on);
        if open {
            self.goal_watching();
        }
        let head = h_flex()
            .id("computers-head")
            .w_full()
            .h(theme::z(40.))
            .px(theme::z(super::frame::GUTTER))
            .gap(theme::z(10.))
            .items_center()
            .child(div().set(Type::Headline).text_color(p.label).child("Computers"))
            .child(div().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(if on == 0 { "None on".to_owned() } else { format!("{} on", seats.awake.iter().filter(|x| self.at_work(x)).count()) }))
            .child(div().flex_1())
            .map(|d| {
                d.cursor_pointer().child(Icon::empty().path(if open { "icons/chevron-down.svg" } else { "icons/chevron-up.svg" }).size(theme::z(14.)).text_color(p.secondary)).on_click(cx.listener(move |this, _, _, cx| {
                    let (add, drop) = if open { (SHUT, OPEN) } else { (OPEN, SHUT) };
                    this.stage_open.remove(drop);
                    this.stage_open.insert(add.to_owned());
                    cx.notify();
                }))
            })
            .test_support();
        let tiles = open.then(|| h_flex().id("computers-scroll").test_support().w_full().overflow_x_scroll().pb(theme::z(14.)).child(div().min_w_full().flex_shrink_0().px(theme::z(super::frame::GUTTER)).child(self.computers(&seats, false, cx))));
        Some(v_flex().id("dock").test_support().w_full().flex_shrink_0().border_t_1().border_color(p.separator).child(head).children(tiles).into_any_element())
    }

    pub(super) fn computers(&self, seats: &Seats<'_>, wrap: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let on = seats.awake.len();
        let shown = on.min(SHOWN);
        let count = shown + seats.asleep.len().min(SHOWN - shown);
        let widest = if count <= FEW { WIDEST_FEW } else { WIDEST };
        let mut tiles: Vec<AnyElement> = seats.awake.iter().take(shown).map(|x| self.computer(x, widest, cx)).collect();
        tiles.extend(seats.asleep.iter().take(SHOWN - shown).map(|t| self.computer(&Thing::Task(t), widest, cx)));
        let more = on.saturating_sub(SHOWN);
        h_flex()
            .id("computers")
            .test_support()
            .w_full()
            .when(wrap, |d| d.flex_wrap())
            .items_start()
            .gap(theme::z(GAP))
            .children(tiles)
            .when(more > 0, |d| d.child(h_flex().flex_shrink_0().h(theme::z(BAR + GLASS)).px(theme::z(12.)).items_center().set(Type::Body).text_color(p.secondary).child(format!("{more} more"))))
            .into_any_element()
    }

    fn seat_look(&self, x: &Thing<'_>) -> tessel_proto::task::TaskLook {
        let from = |s: SessionId| self.items_of(s).map(|items| tessel_proto::look::look_at("", items));
        match x {
            Thing::Task(t) => self.goal.machines.get(&t.id).map(|m| m.look.clone()).filter(|l| l.tool.is_some()).or_else(|| t.session.and_then(from)).unwrap_or_default(),
            Thing::Chat(s) => from(s.id).unwrap_or_default(),
            Thing::Team(_) => Default::default(),
        }
    }

    pub(super) fn screen_for(&self, t: &Task) -> (Screen, tessel_proto::task::TaskLook) {
        let look = self.seat_look(&Thing::Task(t));
        let frame = self.goal.machines.get(&t.id).and_then(|m| m.frame.clone());
        let screen = match t.state {
            TaskState::Running | TaskState::Planned => screen_of(&look, frame),
            _ => screen_of(&look, frame).map(|s| Screen { doing: self.goal_doing(t), ..s }),
        };
        (screen.unwrap_or_else(|| Screen::plain(self.goal_doing(t))), look)
    }

    fn live_seat(&self, x: &Thing<'_>, look: &tessel_proto::task::TaskLook) -> Option<Live> {
        let told = if let Thing::Task(t) = x { t.live.clone() } else { None };
        told.or_else(|| look.said.first().map(|s| Live { says: s.text.clone(), at_ms: s.at_ms, checks: Vec::new() })).or_else(|| (!look.steps.is_empty()).then(Live::default)).filter(|_| self.at_work(x))
    }

    fn computer(&self, x: &Thing<'_>, widest: f32, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let at_work = self.at_work(x);
        let (agent, screen, look) = match x {
            Thing::Task(t) => {
                let mut agent = self.agent_of(t);
                if let Some(chat) = t.session.filter(|_| self.is_goal(t)) {
                    agent.opens = Opens::Chat(chat);
                }
                let (mut screen, look) = self.screen_for(t);
                if !at_work {
                    let said = match Lane::of(t) {
                        Lane::Needs => "Waiting for you".to_owned(),
                        Lane::Done => "Done".to_owned(),
                        _ => Some(self.goal_card_line(t)).filter(|l| !l.is_empty()).unwrap_or_else(|| "Up next".to_owned()),
                    };
                    screen = if self.left.since.contains_key(&t.id) && look.tool.is_some() { Screen { doing: said, ..screen } } else { Screen::plain(said) };
                }
                (agent, screen, look)
            }
            Thing::Chat(s) => {
                let (key, role) = self.chat_who(s);
                let mood = if at_work { Mood::Working } else { Mood::Done };
                let doing = s.activity.as_deref().map_or_else(|| "Working".to_owned(), sentence);
                let agent = Agent { key, role, on: self.chat_title(s), doing: doing.clone(), mood, opens: Opens::Chat(s.id) };
                let look = self.seat_look(x);
                let mut screen = screen_of(&look, None).unwrap_or_else(|| Screen::plain(doing));
                if !at_work {
                    screen.doing = "Done".into();
                }
                (agent, screen, look)
            }
            Thing::Team(_) => return div().into_any_element(),
        };
        let id = seat_id(x);
        let opens = agent.opens.clone();
        let live = self.live_seat(x, &look);
        let now = now_ms();
        let aside = match (&live, x) {
            (Some(l), _) if !how_far(l).is_empty() => how_far(l),
            (Some(_), Thing::Task(t)) => self.began(t).map(|at| super::stage::age_of(at, now)).unwrap_or_default(),
            (Some(_), _) => String::new(),
            _ if matches!(&screen.show, super::screen::Show::Plain(s) if *s == screen.doing) => String::new(),
            _ => screen.doing.clone(),
        };
        let (added, removed) = if let Thing::Task(t) = x { t.changes.iter().fold((0u32, 0u32), |(a, r), f| (a + f.added, r + f.removed)) } else { (0, 0) };
        let machine = v_flex()
            .w_full()
            .overflow_hidden()
            .rounded(theme::z(theme::R_CARD))
            .border_1()
            .border_color(p.separator)
            .bg(p.raised)
            .child(
                h_flex()
                    .w_full()
                    .h(theme::z(BAR))
                    .flex_shrink_0()
                    .px(theme::z(9.))
                    .gap(theme::z(7.))
                    .items_center()
                    .border_b_1()
                    .border_color(p.separator)
                    .child(face(&agent.key, theme::z(16.), agent.mood, &p))
                    .child(div().flex_shrink_0().max_w(theme::z(110.)).truncate().set(Type::Subheadline).font_weight(FontWeight::SEMIBOLD).text_color(if at_work { p.label } else { p.secondary }).child(agent.role.clone()))
                    .child(div().flex_1().min_w_0().truncate().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).when(live.is_some(), |d| d.text_right()).child(aside))
                    .when(at_work, |d| d.child(super::frame::mark(super::frame::Mark::Working, true, &p))),
            )
            .child(div().w_full().h(theme::z(GLASS)).flex_shrink_0().overflow_hidden().rounded_b(theme::z(theme::R_CARD - 1.)).when(!at_work, |d| d.opacity(0.6)).child(match &live {
                Some(l) => at_it(l, &look, matches!(x, Thing::Task(t) if t.state == TaskState::Running), GLASS, now, &p),
                None => glass(&screen.show, GLASS, &p),
            }));
        h_flex()
            .id(SharedString::from(format!("computer-{id}")))
            .test_support()
            .aria_label(SharedString::from(format!("{}, {}", agent.role, agent.doing)))
            .flex_grow(1.0)
            .flex_shrink_0()
            .w(theme::z(TILE))
            .max_w(theme::z(widest))
            .items_start()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| this.open_agent(opens.clone(), cx)))
            .child(
                v_flex()
                    .w_full()
                    .gap(theme::z(6.))
                    .child(machine)
                    .child(
                        h_flex()
                            .w_full()
                            .h(theme::z(18.))
                            .px(theme::z(2.))
                            .gap(theme::z(8.))
                            .items_center()
                            .child(div().flex_1().min_w_0().truncate().set(Type::Body).line_height(theme::z(18.)).text_color(if at_work { p.label } else { p.secondary }).child(agent.on.clone()))
                            .when(added + removed > 0, |d| d.child(div().flex_shrink_0().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(format!("+{added} −{removed}")))),
                    ),
            )
            .into_any_element()
    }

    pub(crate) fn big_screen(&self, t: &Task) -> Option<AnyElement> {
        let p = self.palette.get();
        let (screen, _) = self.screen_for(t);
        let bare = matches!(&screen.show, super::screen::Show::Plain(_)) || matches!(&screen.show, super::screen::Show::Terminal { output, .. } if output.is_empty());
        if bare && t.live.is_some() {
            return None;
        }
        let most = if matches!(screen.show, super::screen::Show::Picture(_)) { BIG_PICTURE } else { BIG_MOST };
        let most = if t.shots.iter().any(|s| !self.shots_gone.contains(s)) { BIG_BESIDE.min(most) } else { most };
        let big = (self.viewport.1 / f32::from(theme::z(1.)) - BIG_LEAVES).clamp(BIG_LEAST, most);
        let big = super::screen::needs(&screen.show).map_or(big, |tall| tall.min(big));
        Some(
            v_flex()
                .id("big-screen")
                .test_support()
                .w_full()
                .overflow_hidden()
                .rounded(theme::z(theme::R_CARD))
                .border_1()
                .border_color(p.separator)
                .bg(p.raised)
                .child(
                    h_flex()
                        .w_full()
                        .h(theme::z(34.))
                        .flex_shrink_0()
                        .px(theme::z(12.))
                        .gap(theme::z(8.))
                        .items_center()
                        .border_b_1()
                        .border_color(p.separator)
                        .child(div().flex_1().min_w_0().truncate().set(Type::Body).text_color(p.label).child(screen.doing.clone()))
                        .child(super::frame::mark(super::frame::Mark::Working, true, &p)),
                )
                .child(div().w_full().h(theme::z(big)).flex_shrink_0().overflow_hidden().rounded_b(theme::z(theme::R_CARD - 1.)).child(glass(&screen.show, big, &p)))
                .into_any_element(),
        )
    }
}
