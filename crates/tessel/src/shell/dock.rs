use super::face::{Mood, face};
use super::frame::{Mark, Thing};
use super::goal::{Lane, command, last_lines, rows};
use super::map::{Agent, Opens};
use super::stage::Focus;
use super::team::on_a_machine;
use super::*;
use gpui_kit::component::Icon;
use tessel_proto::task::{Task, TaskState};

const TILE: f32 = 228.;
const WIDEST: f32 = 300.;
const SCREEN: f32 = 124.;
const BARE: f32 = 42.;
const GAP: f32 = 12.;
const ROUND: f32 = 6.;
const SHOWN: usize = 8;
const SHUT: &str = "computers-shut";
const OPEN: &str = "computers-open";

#[derive(Default)]
struct Seats<'a> {
    awake: Vec<Thing<'a>>,
    asleep: Vec<&'a Task>,
}

impl Shell {
    fn seats(&self) -> Option<Seats<'_>> {
        let (tasks, chats): (Vec<&Task>, Vec<&SessionSummary>) = match self.stage_focus() {
            Focus::Now => (self.tasks.iter().filter(|t| self.in_board(&t.repo)).collect(), self.run_chats().filter(|s| self.chat_on_board(s)).collect()),
            Focus::Team(repo) => (self.tasks.iter().filter(|t| t.repo == repo).collect(), self.run_chats().filter(|s| super::map::chat_repo(s) == repo).collect()),
            Focus::Task(t) if self.is_goal(t) && !t.state.finished() => (std::iter::once(t).chain(self.plan_steps(t)).collect(), Vec::new()),
            Focus::Room(crew) => {
                let repos = self.crew_repos(crew);
                (self.tasks.iter().filter(|t| repos.contains(&t.repo)).collect(), self.run_chats().filter(|s| self.crew_has(crew, &repos, &Thing::Chat(s))).collect())
            }
            _ => return None,
        };
        let going = |t: &Task| on_a_machine(t) && matches!(Lane::of(t), Lane::Working | Lane::Checking);
        let mut awake: Vec<&Task> = tasks.iter().copied().filter(|t| going(t)).collect();
        awake.sort_by_key(|t| (t.created_ms, t.id.clone()));
        let crew = matches!(self.stage_focus(), Focus::Task(_));
        let mut asleep: Vec<&Task> = tasks.into_iter().filter(|t| crew && !going(t) && !t.cleared && matches!(Lane::of(t), Lane::Todo | Lane::Needs) && t.state != TaskState::Draft && !t.state.finished()).collect();
        asleep.sort_by_key(|t| (Lane::of(t) != Lane::Needs, t.created_ms, t.id.clone()));
        let mut talks: Vec<&SessionSummary> = chats.into_iter().filter(|s| self.chat_mark(s) == Mark::Working).collect();
        talks.sort_by_key(|s| (s.created_ms, s.id.0));
        Some(Seats { awake: awake.into_iter().map(Thing::Task).chain(talks.into_iter().map(Thing::Chat)).collect(), asleep })
    }

    fn dock_open(&self, awake: usize) -> bool {
        if awake > 0 { !self.stage_open.contains(SHUT) } else { self.stage_open.contains(OPEN) }
    }

    pub(crate) fn docked(&self) -> Vec<&Task> {
        let Some(seats) = self.seats() else { return Vec::new() };
        if !self.dock_open(seats.awake.len()) {
            return Vec::new();
        }
        seats.awake.into_iter().take(SHOWN).filter_map(|x| if let Thing::Task(t) = x { Some(t) } else { None }).collect()
    }

    pub(crate) fn dock(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette.get();
        let seats = self.seats()?;
        let on = seats.awake.len();
        let idle = on == 0 && seats.asleep.is_empty();
        let open = !idle && self.dock_open(on);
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
            .child(div().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(if on == 0 { "None on".to_owned() } else { format!("{on} on") }))
            .child(div().flex_1())
            .when(!idle, |d| {
                d.cursor_pointer().child(Icon::empty().path(if open { "icons/chevron-down.svg" } else { "icons/chevron-up.svg" }).size(theme::z(14.)).text_color(p.secondary)).on_click(cx.listener(move |this, _, _, cx| {
                    let (add, drop) = if open { (SHUT, OPEN) } else { (OPEN, SHUT) };
                    this.stage_open.remove(drop);
                    this.stage_open.insert(add.to_owned());
                    cx.notify();
                }))
            })
            .test_support();
        let tiles = open.then(|| {
            let tall = if seats.awake.iter().take(SHOWN).any(|x| self.shows(x)) { SCREEN } else { BARE };
            let mut all: Vec<AnyElement> = seats.awake.iter().take(SHOWN).map(|x| match x {
                Thing::Task(t) => self.computer(t, tall, cx),
                Thing::Chat(s) => self.chat_computer(s, tall, cx),
                Thing::Team(_) => div().into_any_element(),
            }).collect();
            let more = on.saturating_sub(SHOWN);
            all.extend(seats.asleep.iter().take(SHOWN.saturating_sub(on)).map(|t| self.computer(t, tall, cx)));
            h_flex()
                .id("computers")
                .test_support()
                .w_full()
                .overflow_x_scroll()
                .items_start()
                .px(theme::z(super::frame::GUTTER))
                .pb(theme::z(14.))
                .gap(theme::z(GAP))
                .children(all)
                .when(more > 0, |d| d.child(h_flex().flex_shrink_0().h(theme::z(tall)).px(theme::z(12.)).items_center().set(Type::Body).text_color(p.secondary).child(format!("{more} more"))))
        });
        Some(v_flex().id("dock").test_support().w_full().flex_shrink_0().border_t_1().border_color(p.separator).child(head).children(tiles).into_any_element())
    }

    fn shows(&self, x: &Thing<'_>) -> bool {
        match x {
            Thing::Task(t) => self.goal.machines.get(&t.id).is_some_and(|m| m.frame.is_some() || (t.state == TaskState::Running && command(&m.look).is_some_and(|(_, code)| code || !m.look.output.is_empty()))),
            Thing::Chat(s) => self.steps(s.id, 2).len() > 1,
            Thing::Team(_) => false,
        }
    }

    fn glass(&self, asleep: bool, tall: f32) -> Div {
        let p = self.palette.get();
        div().w_full().h(theme::z(tall)).flex_shrink_0().overflow_hidden().rounded(theme::z(theme::R_CARD)).border_1().border_color(p.separator).bg(if asleep { p.fill } else { p.raised })
    }

    fn tile(&self, id: String, agent: &Agent, said: String, screen: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let opens = agent.opens.clone();
        let asleep = matches!(agent.mood, Mood::Waiting | Mood::Done);
        v_flex()
            .id(SharedString::from(id))
            .test_support()
            .aria_label(SharedString::from(format!("{}, {}", agent.role, agent.doing)))
            .w(theme::z(TILE))
            .max_w(theme::z(WIDEST))
            .flex_grow(1.0)
            .flex_shrink_0()
            .gap(theme::z(8.))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| this.open_agent(opens.clone(), cx)))
            .child(screen)
            .child(
                h_flex()
                    .w_full()
                    .gap(theme::z(8.))
                    .items_center()
                    .child(face(&agent.key, theme::z(18.), agent.mood, &p))
                    .child(div().flex_shrink_0().max_w(theme::z(110.)).truncate().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(if asleep { p.secondary } else { p.label }).child(agent.role.clone()))
                    .child(div().flex_1().min_w_0().truncate().set(Type::Subheadline).text_color(p.secondary).child(said)),
            )
            .into_any_element()
    }

    fn computer(&self, t: &Task, tall: f32, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let mut agent = self.agent_of(t);
        if let Some(chat) = t.session.filter(|_| self.is_goal(t)) {
            agent.opens = Opens::Chat(chat);
        }
        let asleep = !matches!(Lane::of(t), Lane::Working | Lane::Checking);
        let m = self.goal.machines.get(&t.id).filter(|_| !asleep);
        let screen = match m.and_then(|m| m.frame.clone()) {
            Some(frame) => div()
                .relative()
                .w_full()
                .h(theme::z(SCREEN))
                .flex_shrink_0()
                .child(div().size_full().overflow_hidden().child(img(ImageSource::Render(frame)).size_full().object_fit(ObjectFit::Cover)))
                .child(div().absolute().inset(theme::z(-ROUND)).border(theme::z(ROUND)).border_color(p.window).rounded(theme::z(theme::R_CARD + ROUND)))
                .child(div().absolute().inset_0().rounded(theme::z(theme::R_CARD)).border_1().border_color(p.separator)),
            None if asleep => {
                let waits = if Lane::of(t) == Lane::Needs { "Waiting for your answer".to_owned() } else { Some(self.goal_card_line(t)).filter(|l| !l.is_empty()).unwrap_or_else(|| "Up next".to_owned()) };
                self.glass(true, tall).child(div().p(theme::z(12.)).child(div().w_full().line_clamp(if tall < SCREEN { 1 } else { 4 }).text_ellipsis().set(Type::Body).text_color(p.secondary).child(waits)))
            }
            None => {
                let look = m.map(|m| &m.look).filter(|_| t.state == TaskState::Running);
                let (said, code) = look.and_then(command).unwrap_or_else(|| (self.goal_doing(t), false));
                self.typed(said, code, look.map(|l| l.output.as_slice()).unwrap_or_default(), tall)
            }
        };
        self.tile(format!("computer-{}", t.id), &agent, if self.is_goal(t) { agent.doing.clone() } else { t.title.clone() }, screen.into_any_element(), cx)
    }

    fn chat_computer(&self, s: &SessionSummary, tall: f32, cx: &mut Context<Self>) -> AnyElement {
        let (key, role) = self.chat_who(s);
        let agent = Agent { key, role, on: self.chat_title(s), doing: s.activity.as_deref().map_or_else(|| "Working".to_owned(), sentence), mood: Mood::Working, opens: Opens::Chat(s.id), at_ms: s.updated_ms, made_ms: s.created_ms };
        let steps = self.steps(s.id, 6);
        let lines: Vec<String> = steps.iter().rev().skip(1).rev().map(|x| format!("{} {}", x.verb, x.what).trim().to_owned()).collect();
        let (said, code) = steps.last().map_or_else(|| (agent.doing.clone(), false), |x| (format!("{} {}", x.verb, x.what).trim().to_owned(), false));
        let screen = self.typed(said, code, &lines, tall).into_any_element();
        self.tile(format!("computer-{}", s.id), &agent, agent.on.clone(), screen, cx)
    }

    fn typed(&self, said: String, code: bool, output: &[String], tall: f32) -> Div {
        let p = self.palette.get();
        let (w, high) = (f32::from(theme::z(TILE)), f32::from(theme::z(tall)));
        let across = |glyph: f32| ((w - f32::from(theme::z(26.))) / f32::from(theme::z(glyph))).floor() as usize;
        let head = rows(&said, across(7.6)).min(3) as f32 * f32::from(theme::z(19.));
        let room = ((high - f32::from(theme::z(33.)) - head) / f32::from(theme::z(15.))).floor().clamp(0., 6.) as usize;
        let output = last_lines(output, across(6.8), room);
        self.glass(false, tall).child(
            v_flex()
                .size_full()
                .p(theme::z(12.))
                .gap(theme::z(8.))
                .overflow_hidden()
                .child(div().w_full().flex_shrink_0().set(if code { Type::Code } else { Type::Body }).text_color(p.label).line_clamp(if tall < SCREEN { 1 } else { 3 }).text_ellipsis().child(said))
                .when(!output.is_empty(), |d| {
                    d.child(v_flex().w_full().flex_1().min_h_0().overflow_hidden().justify_end().set(Type::Code).text_size(theme::z(11.)).line_height(theme::z(15.)).text_color(p.secondary).children(output.into_iter().map(|l| div().w_full().child(l))))
                }),
        )
    }
}
