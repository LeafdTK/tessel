use super::board::{page_card, page_row};
use super::frame::{Mark, glyph, mark};
use super::stage::*;
use super::*;
use gpui_kit::component::text::TextView;
use tessel_proto::task::{Task, TaskAct, TaskState};

const SIDE_W: f32 = 272.;
const SIDE_FROM: f32 = 760.;
const COLUMN: f32 = 880.;
const READ_W: f32 = 700.;
const TAB_H: f32 = 36.;
const MAT: f32 = theme::R_CARD;
const MAT_PAD: f32 = 12.;
const LATEST: usize = 14;
const CHANGED: usize = 12;
const SHOT_WIDE: f32 = 520.;
const SHOT_LEAVES: f32 = 430.;
const SHOT_LEAST: f32 = 240.;
const SHOT_MOST: f32 = 620.;
const SHOT_BUSY: f32 = 360.;
const APP_ASKED_EVERY: std::time::Duration = std::time::Duration::from_secs(4);
const APP_COMES_UP: std::time::Duration = std::time::Duration::from_secs(600);

#[derive(Clone)]
pub(crate) struct AppWanted {
    task: String,
    asks: String,
    copy: bool,
    since: std::time::Instant,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Part {
    #[default]
    Overview,
    Changes,
    Brief,
    Request,
    Activity,
}

impl Part {
    fn name(self) -> &'static str {
        match self {
            Part::Overview => "Overview",
            Part::Changes => "Changes",
            Part::Brief => "Acceptance",
            Part::Request => "Brief",
            Part::Activity => "Activity",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Part::Overview => "task-part-overview",
            Part::Changes => "task-part-changes",
            Part::Brief => "task-part-brief",
            Part::Request => "task-part-request",
            Part::Activity => "task-part-activity",
        }
    }
}

pub(crate) struct Head {
    pub(crate) mark: Div,
    pub(crate) word: SharedString,
    pub(crate) urgent: bool,
    pub(crate) big: bool,
    pub(crate) says: String,
    pub(crate) under: Vec<AnyElement>,
    pub(crate) tabs: Option<AnyElement>,
}

pub(crate) type Piece = (SharedString, Option<AnyElement>, AnyElement);

pub(crate) enum Body {
    Scrolls(AnyElement),
    Fills(AnyElement),
    Bleeds(AnyElement),
    Steers(AnyElement, AnyElement),
}

fn column(wide: bool) -> Div {
    v_flex().w_full().when(!wide, |d| d.max_w(theme::z(COLUMN))).px(theme::z(super::frame::GUTTER))
}

fn band(p: &Palette, wide: bool, h: Head) -> Div {
    let (tabbed, worded) = (h.tabs.is_some(), !h.word.is_empty());
    let headed = worded || !h.says.is_empty();
    v_flex().w_full().flex_shrink_0().bg(super::cards::card_bg(p)).border_b_1().border_color(p.separator).child(
        column(wide)
            .pt(theme::z(22.))
            .when(!tabbed, |d| d.pb(theme::z(22.)))
            .map(|d| match h.big {
                true => d.child(h_flex().gap(theme::z(10.)).items_center().child(h.mark).child(div().set(Type::Focus).font_features(theme::tabular()).text_color(p.label).child(h.word))),
                false if !worded => d,
                false => d.child(h_flex().gap(theme::z(8.)).items_center().child(h.mark).child(div().min_w_0().truncate().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(if h.urgent { theme::needs(p) } else { p.secondary }).child(h.word))),
            })
            .when(!h.says.is_empty(), |d| d.child(div().when(worded, |d| d.mt(theme::z(8.))).max_w(theme::z(READ_W + 40.)).set(Type::Focus).text_color(p.label).child(h.says)))
            .children(h.under.into_iter().enumerate().map(|(i, u)| div().w_full().when(i > 0 || headed, |d| d.mt(theme::z(16.))).child(u)))
            .children(h.tabs.map(|t| div().mt(theme::z(18.)).child(t))),
    )
}

pub(crate) fn detail_tab(p: &Palette, id: &'static str, name: &'static str, side: Option<String>, on: bool) -> gpui_kit::base::test_support::Observed<Stateful<Div>> {
    h_flex()
        .id(id)
        .test_support()
        .aria_selected(on)
        .h(theme::z(TAB_H))
        .gap(theme::z(6.))
        .items_center()
        .cursor_pointer()
        .border_b_2()
        .border_color(if on { p.label } else { gpui_kit::transparent_black() })
        .set(Type::Body)
        .font_weight(if on { FontWeight::MEDIUM } else { FontWeight::NORMAL })
        .text_color(if on { p.label } else { p.secondary })
        .when(!on, |d| d.hover(|d| d.text_color(p.label)))
        .child(name)
        .children(side.map(|s| div().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(s)))
}

pub(crate) fn status_line(word: &str, step: &str) -> String {
    let step = step.trim();
    if step.is_empty() || step == word || step == "Queued" { word.to_owned() } else { format!("{word} · {step}") }
}

fn block(p: &Palette, first: bool, title: impl Into<SharedString>, side: Option<AnyElement>, body: impl IntoElement) -> Div {
    let title = title.into();
    v_flex()
        .w_full()
        .min_w_0()
        .gap(theme::z(12.))
        .when(!first, |d| d.pt(theme::z(24.)).border_t_1().border_color(p.separator))
        .when(!title.is_empty() || side.is_some(), |d| d.child(h_flex().w_full().min_h(theme::z(20.)).gap(theme::z(12.)).items_center().child(div().flex_1().min_w_0().set(Type::Headline).text_color(p.label).child(title)).children(side)))
        .child(body)
}

pub(crate) fn pieces(p: &Palette, all: Vec<Piece>) -> Div {
    v_flex().w_full().gap(theme::z(24.)).children(all.into_iter().enumerate().map(|(i, (title, side, body))| block(p, i == 0, title, side, body)))
}

pub(crate) fn fact(p: &Palette, name: &'static str, value: AnyElement) -> Div {
    h_flex()
        .w_full()
        .min_h(theme::z(28.))
        .gap(theme::z(12.))
        .items_center()
        .child(div().w(theme::z(76.)).flex_shrink_0().set(Type::Body).text_color(p.secondary).child(name))
        .child(div().flex_1().min_w_0().set(Type::Body).font_features(theme::tabular()).text_color(p.label).child(value))
}

fn made_for(name: &str) -> Option<String> {
    let low = name.to_lowercase();
    let has = |all: &[&str]| all.iter().any(|w| low.contains(w));
    let (arm, intel) = (has(&["arm64", "aarch64"]), has(&["x86_64", "x64", "amd64", "intel"]));
    let (system, other) = if has(&["darwin", "macos", "osx", "-mac", "_mac", ".dmg"]) {
        ("Mac", if intel && !arm { " (Intel)" } else { "" })
    } else if has(&["windows", "win32", "win64", ".exe", ".msi"]) {
        ("Windows", if arm { " (ARM)" } else { "" })
    } else if has(&["linux", ".appimage", ".deb", ".rpm"]) {
        ("Linux", if arm { " (ARM)" } else { "" })
    } else if low.ends_with(".apk") {
        ("Android", "")
    } else {
        return None;
    };
    Some(format!("{system}{other}"))
}

fn weighs(size: u64) -> String {
    if size >= 1024 * 1024 { format!("{:.1} MB", size as f64 / 1048576.) } else { format!("{} KB", size.div_ceil(1024)) }
}

fn linked(p: &Palette, id: String, label: impl Into<SharedString>, url: String) -> AnyElement {
    let ink = p.secondary;
    h_flex()
        .id(SharedString::from(id))
        .test_support()
        .min_w_0()
        .gap(theme::z(6.))
        .items_center()
        .cursor_pointer()
        .hover(move |d| d.text_color(ink))
        .on_click(move |_, _, cx| super::open_url(cx, &url))
        .child(div().min_w_0().truncate().child(label.into()))
        .child(glyph(p, "arrow-up-right"))
        .into_any_element()
}

fn link_name(url: &str) -> String {
    let host = url.split_once("://").map_or(url, |(_, rest)| rest).split('/').next().unwrap_or(url);
    tessel_proto::Origin::of_link(url).map_or_else(|| host.to_owned(), |o| o.label)
}

pub(crate) fn told_text(p: &Palette, text: impl Into<SharedString>) -> AnyElement {
    div().w_full().truncate().text_color(p.label).child(text.into()).into_any_element()
}

pub(crate) fn tells_failure(line: &str) -> bool {
    let words: Vec<String> = line.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect();
    line.contains('✗') || words.iter().enumerate().any(|(i, w)| ["fail", "error", "panic"].iter().any(|k| w.starts_with(k)) && !(i > 0 && ["0", "no", "without"].contains(&words[i - 1].as_str())))
}

impl Shell {
    pub(crate) fn stage_diff_el(&self, t: &Task, p: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.stage_diff.as_ref()?;
        let about = super::remarks::About::Task(t.id.clone());
        let open = matches!(t.state, TaskState::Review | TaskState::Checking);
        let remarks = self.remarks.height(&about);
        let lines: usize = self.stage_diff_parts.iter().map(|d| d.unified.lines().count()).sum();
        let h = (lines as f32 * 20. + self.stage_diff_parts.len() as f32 * 44. + 16. + remarks).max(180.);
        Some(
            v_flex()
                .id("stage-diff")
                .test_support()
                .w_full()
                .h(theme::z(h))
                .min_h_0()
                .overflow_hidden()
                .border_b_1()
                .border_color(p.separator)
                .bg(p.raised)
                .child(div().flex_1().min_h_0().w_full().child(super::remarks::fitted(if open { self.remarked_diff(state, about.clone(), cx) } else { gpui_kit::component::diff::Diff::new(state).size_full().border_0() }, &self.remarks.width)))
                .children(open.then(|| self.remarks_bar(about, cx)).flatten())
                .into_any_element(),
        )
    }

    pub(crate) fn asks_you(&self, t: &Task) -> bool {
        t.state == TaskState::Review && t.options.is_empty() && (asks(t) || blocked(t) || lacks(t) || (t.changes.is_empty() && t.shots.is_empty()))
    }

    pub(crate) fn open_question(&self) -> Option<String> {
        let Focus::Task(t) = self.stage_focus() else { return None };
        let asking = if self.is_goal(t) { self.goal_led(t, &self.plan_steps(t))? } else { t };
        let off = self.answer_off.as_ref() == Some(&asking.id) && self.room_beside();
        (self.asks_you(asking) && !off).then(|| asking.id.clone())
    }

    pub(crate) fn draft_follows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let want = self.changing_task.clone().or_else(|| self.open_question()).or_else(|| self.steering().map(|t| t.id.clone()));
        let Some(want) = want.filter(|w| self.answer_for.as_ref() != Some(w)) else { return };
        let had = self.task_change.read(cx).value().to_string();
        if let Some(old) = self.answer_for.replace(want.clone()).filter(|_| !had.trim().is_empty()) {
            self.answers_kept.insert(old, had);
        }
        let kept = self.answers_kept.remove(&want).unwrap_or_default();
        self.task_change.update(cx, |s, cx| s.set_value(kept, window, cx));
        self.answer_prompt(window, cx);
    }

    pub(crate) fn answer_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let changing = self.changing_task.is_some();
        let asked = self.answer_for.as_ref().and_then(|id| self.tasks.iter().find(|t| &t.id == id)).is_some_and(|t| self.asks_you(t));
        let hint = match self.steering().filter(|_| !changing) {
            Some(t) => format!("Tell {} what to change", self.agent_of(t).role),
            None if changing && self.dropping_task => "Reason (optional)".to_owned(),
            None if asked => "Your answer".to_owned(),
            None => "What to change".to_owned(),
        };
        self.task_change.update(cx, |s, cx| s.set_placeholder(hint, window, cx));
    }

    pub(crate) fn answer_box(&self, t: &Task, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let changing = self.changing_task.as_deref() == Some(t.id.as_str());
        let dropping = changing && self.dropping_task;
        let ready = dropping || !self.task_change.read(cx).value().trim().is_empty();
        let field = div().flex_1().min_w(theme::z(220.)).h(theme::z(36.)).flex().items_center().rounded(theme::z(theme::R_CONTROL)).border_1().border_color(p.separator).bg(p.window).set(Type::Body).child(div().w_full().child(Input::new(&self.task_change).id("task-change").appearance(false)));
        h_flex()
            .w_full()
            .max_w(theme::z(READ_W + 40.))
            .flex_wrap()
            .gap(theme::z(8.))
            .items_center()
            .child(field)
            .child(theme::button(&p, "task-change-send", if dropping { "Drop" } else { "Send" }, None, theme::when(ready, theme::ButtonKind::Primary)).h(theme::z(36.)).px(theme::z(16.)).on_click(cx.listener(|this, _, window, cx| this.change_task(window, cx))).test_support())
            .when(!changing && t.ask.as_deref().is_some_and(wants_key), |d| {
                d.child(
                    theme::button(&p, "task-add-key", "Add a key", None, theme::ButtonKind::Ghost)
                        .h(theme::z(36.))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.settings_adding = Some("key");
                            this.run_key("app.settings", serde_json::json!({"section": "keys"}), window, cx);
                        }))
                        .test_support(),
                )
            })
            .when(changing && !dropping, |d| d.child(theme::button(&p, "task-change-rule", "Send and remember", None, theme::when(ready, theme::ButtonKind::Secondary)).h(theme::z(36.)).on_click(cx.listener(|this, _, window, cx| this.change_task_and_teach(window, cx))).test_support()))
            .when(changing, |d| d.child(theme::button(&p, "task-change-cancel", "Cancel", None, theme::ButtonKind::Ghost).h(theme::z(36.)).on_click(cx.listener(|this, _, window, cx| this.cancel_answer(window, cx))).test_support()))
            .into_any_element()
    }

    pub(crate) fn asking(&self, t: &Task, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = self.palette.get();
        let changing = self.changing_task.as_deref() == Some(t.id.as_str());
        let open = self.asks_you(t);
        let mut under = Vec::new();
        if !changing && let Some(why) = short_why(t) {
            under.push(div().max_w(theme::z(READ_W + 40.)).set(Type::Prose).text_color(p.secondary).child(TextView::markdown(SharedString::from(format!("task-reason-{}", t.id)), why).selectable(true).style(theme::prose(&p))).into_any_element());
        }
        if open || changing {
            under.push(self.answer_box(t, cx));
        }
        let own = !self.is_goal(t) && matches!(self.stage_focus(), Focus::Task(x) if x.id == t.id);
        if !changing && (own || !open || !(blocked(t) || lacks(t))) {
            under.extend(self.stage_answers(t, self.look_shown(t), open, true, cx));
        }
        under
    }

    pub(crate) fn long_why(&self, t: &Task, cx: &mut Context<Self>) -> Option<Piece> {
        let why = why_of(t).filter(|w| !brief(w))?;
        let (side, body) = self.told_long(t, "why", &why, None, cx);
        Some(("Details".into(), side, body))
    }

    pub(super) fn stage_task(&self, t: &Task, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let changing = self.changing_task.as_deref() == Some(t.id.as_str());
        if super::live::busy(t.state) {
            self.goal_watching();
            if !changing && !t.walk {
                return self.running_task(t, cx);
            }
        }
        let mut under = self.asking(t, cx);
        let over = t.state == TaskState::Landed && t.landed.is_some() && !pr_open(t);
        if over && !changing {
            under.clear();
        }
        let parts = self.task_parts(t);
        let part = parts.iter().map(|(part, _)| *part).find(|x| *x == self.stage_part).unwrap_or_default();
        let tabs = self.part_tabs(parts, part, cx);
        let (word, _) = task_state(t, &p);
        let kind = self.mark_of(t);
        let word = match t.state {
            _ if kind == Mark::Paused => self.doing(t),
            TaskState::Review | TaskState::Landed | TaskState::Dropped | TaskState::Draft => word.to_owned(),
            _ => status_line(word, &self.stage_doing(t)),
        };
        let head = Head { mark: mark(kind, self.task_live(t), &p), word: word.into(), urgent: kind == Mark::Needs, big: false, says: self.task_says(t), under, tabs };
        let body = match part {
            Part::Changes => self.stage_diff_el(t, &p, cx).map_or_else(|| Body::Fills(self.stage_files(t, &p)), Body::Bleeds),
            Part::Activity => Body::Scrolls(self.task_activity(t, cx).into_any_element()),
            _ => Body::Scrolls(self.task_overview(t, cx).into_any_element()),
        };
        self.detail(format!("task-details-{}", t.id), head, None, body, self.task_rail(t, cx), None)
    }

    fn running_task(&self, t: &Task, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let mut parts = vec![(Part::Overview, None)];
        let spec = super::goal::purpose(&t.spec);
        if !spec.is_empty() && spec != t.title.trim() {
            parts.push((Part::Request, None));
        }
        parts.extend(self.task_parts(t).into_iter().filter(|(x, _)| matches!(x, Part::Changes | Part::Activity)).map(|(x, side)| (x, side.filter(|_| x == Part::Activity || t.state != TaskState::Running))));
        let part = parts.iter().map(|(part, _)| *part).find(|x| *x == self.stage_part).unwrap_or_default();
        let tabs = self.part_tabs(parts, part, cx);
        let head = Head { mark: div(), word: SharedString::default(), urgent: false, big: false, says: t.about.clone().unwrap_or_default(), under: vec![self.stages(t)], tabs };
        let (_, look) = self.screen_for(t);
        let body = match part {
            Part::Changes => self.stage_diff_el(t, &p, cx).map_or_else(|| Body::Fills(self.stage_files(t, &p)), Body::Bleeds),
            Part::Activity => Body::Scrolls(self.task_activity(t, cx).into_any_element()),
            Part::Request => Body::Scrolls(div().max_w(theme::z(READ_W)).set(Type::Prose).text_color(p.label).child(TextView::markdown(SharedString::from(format!("task-brief-{}", t.id)), spec).selectable(true).style(theme::prose(&p))).into_any_element()),
            _ => {
                let said: Vec<(u64, String)> = t.notes.iter().filter(|n| n.by == "you" && !n.text.contains(": sent to w-")).map(|n| (n.at_ms, n.text.clone())).collect();
                let steps = super::screen::latest(&look, &said, LATEST, super::now_ms(), &p);
                let looks = self.stage_pictures(t, &t.shots, None, &p, cx).map(|x| pieces(&p, vec![x]));
                let el = v_flex().w_full().gap(theme::z(16.)).children(self.right_now(t)).children(self.big_screen(t)).children(looks).children(steps).into_any_element();
                match self.steering().is_some() {
                    true => Body::Steers(el, self.steer_box(t, cx)),
                    false => Body::Scrolls(el),
                }
            }
        };
        let mut rail = self.task_rail(t, cx);
        if !look.changed.is_empty() {
            rail.insert(1.min(rail.len()), self.changed_so_far(&look.changed));
        }
        self.detail(format!("task-details-{}", t.id), head, None, body, rail, None)
    }

    fn stages(&self, t: &Task) -> AnyElement {
        let p = self.palette.get();
        let last = match self.finish_of(t).as_str() {
            "open" | "pr" => "Pull request",
            "keep" => "Branch",
            _ => "Merge",
        };
        let at = stage_at(t);
        let paused = self.factory_paused();
        h_flex()
            .id("task-stages")
            .test_support()
            .aria_label(SharedString::from(["Building", "Checking", "Review", last][at]))
            .w_full()
            .max_w(theme::z(READ_W + 40.))
            .gap(theme::z(12.))
            .items_center()
            .children(["Building", "Checking", "Review", last].into_iter().enumerate().flat_map(|(i, name)| {
                let kind = match i.cmp(&at) {
                    std::cmp::Ordering::Less => Mark::Done,
                    std::cmp::Ordering::Equal if paused => Mark::Paused,
                    std::cmp::Ordering::Equal => Mark::Working,
                    std::cmp::Ordering::Greater => Mark::Queued,
                };
                let line = (i > 0).then(|| div().flex_1().min_w(theme::z(12.)).h(px(1.)).bg(if i <= at { p.finished.opacity(0.5) } else { p.separator }).into_any_element());
                let step = h_flex()
                    .flex_shrink_0()
                    .gap(theme::z(7.))
                    .items_center()
                    .child(mark(kind, i == at && self.task_live(t), &p))
                    .child(div().set(Type::Body).font_weight(if i == at { FontWeight::SEMIBOLD } else { FontWeight::NORMAL }).text_color(if i == at { p.label } else { p.secondary }).child(name))
                    .into_any_element();
                line.into_iter().chain([step])
            }))
            .into_any_element()
    }

    pub(crate) fn steering(&self) -> Option<&Task> {
        let Focus::Task(t) = self.stage_focus() else { return None };
        (t.state == TaskState::Running && !t.walk && !self.is_goal(t)).then_some(t)
    }

    fn steer_box(&self, t: &Task, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let ready = !self.task_change.read(cx).value().trim().is_empty();
        let agent = self.agent_of(t);
        h_flex()
            .w_full()
            .h(theme::z(46.))
            .pl(theme::z(12.))
            .pr(theme::z(7.))
            .gap(theme::z(8.))
            .items_center()
            .rounded(theme::z(theme::by_height(46.)))
            .border_1()
            .border_color(p.separator)
            .bg(p.raised)
            .shadow_sm()
            .child(super::face::face(&agent.key, theme::z(20.), agent.mood, &p))
            .child(div().flex_1().min_w_0().text_size(theme::z(14.)).child(Input::new(&self.task_change).id("task-change").appearance(false)))
            .child(super::composer::submit(&p, "task-change-send", "Send", ready).on_click(cx.listener(|this, _, window, cx| this.change_task(window, cx))).test_support())
            .into_any_element()
    }

    fn right_now(&self, t: &Task) -> Option<AnyElement> {
        let p = self.palette.get();
        let live = t.live.as_ref()?;
        let (agent, now) = (self.agent_of(t), super::now_ms());
        let far = super::progress::how_far(live);
        let side = if far.is_empty() { Some(live.at_ms).filter(|at| *at > 0).map(|at| format!("{} ago", age_of(at, now))).unwrap_or_default() } else { far };
        let lines = super::progress::check_lines(&live.checks, usize::MAX, now);
        Some(
            v_flex()
                .id("right-now")
                .test_support()
                .w_full()
                .gap(theme::z(10.))
                .child(
                    h_flex()
                        .w_full()
                        .gap(theme::z(8.))
                        .items_center()
                        .child(super::face::face(&agent.key, theme::z(18.), agent.mood, &p))
                        .child(div().flex_1().min_w_0().truncate().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child(agent.role))
                        .child(div().flex_shrink_0().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(side)),
                )
                .when(!live.says.is_empty(), |d| d.child(div().w_full().max_w(theme::z(READ_W)).set(Type::Prose).text_color(p.label).child(live.says.clone())))
                .when(!lines.is_empty(), |d| d.child(super::progress::lines_el(lines, &p)))
                .into_any_element(),
        )
    }

    fn changed_so_far(&self, changed: &[tessel_proto::task::FileStat]) -> AnyElement {
        let p = self.palette.get();
        let (added, removed) = changed.iter().fold((0u64, 0u64), |(a, r), f| (a + u64::from(f.added), r + u64::from(f.removed)));
        let count = |n: u64, sign: &str, ink: Hsla| (n > 0).then(|| div().flex_shrink_0().text_color(ink).child(format!("{sign}{n}")));
        v_flex()
            .id("task-changed")
            .test_support()
            .w_full()
            .gap(theme::z(6.))
            .child(
                h_flex()
                    .w_full()
                    .gap(theme::z(8.))
                    .items_center()
                    .child(div().flex_1().set(Type::Headline).text_color(p.label).child("Changed so far"))
                    .child(h_flex().gap(theme::z(6.)).set(Type::Subheadline).font_features(theme::tabular()).children(count(added, "+", p.finished)).children(count(removed, "−", p.failed))),
            )
            .children(changed.iter().take(CHANGED).map(|f| {
                let name = std::path::Path::new(&f.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| f.path.clone());
                let whole = f.path.clone();
                h_flex()
                    .id(SharedString::from(format!("task-changed-{}", f.path)))
                    .w_full()
                    .h(theme::z(24.))
                    .gap(theme::z(8.))
                    .items_center()
                    .set(Type::Subheadline)
                    .font_features(theme::tabular())
                    .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(whole.clone()).build(w, cx))
                    .child(div().flex_1().min_w_0().truncate().text_color(p.label).child(name))
                    .children(count(u64::from(f.added), "+", p.finished))
                    .children(count(u64::from(f.removed), "−", p.failed))
            }))
            .when(changed.len() > CHANGED, |d| d.child(div().set(Type::Subheadline).text_color(p.secondary).child(format!("{} more", changed.len() - CHANGED))))
            .into_any_element()
    }

    pub(crate) fn part_tabs(&self, parts: Vec<(Part, Option<String>)>, part: Part, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette.get();
        (parts.len() > 1).then(|| {
            h_flex()
                .gap(theme::z(20.))
                .children(parts.into_iter().map(|(x, side)| {
                    detail_tab(&p, x.id(), x.name(), side, x == part).on_click(cx.listener(move |this, _, _, cx| {
                        this.stage_part = x;
                        cx.notify();
                    }))
                }))
                .into_any_element()
        })
    }

    pub(crate) fn detail(&self, id: String, head: Head, least: Option<f32>, body: Body, rail: Vec<AnyElement>, talk: Option<AnyElement>) -> AnyElement {
        let p = self.palette.get();
        let wide = least.is_some();
        let beside = talk.is_some() || self.stage_w.get() >= f32::from(theme::z(SIDE_FROM.max(least.unwrap_or_default() + SIDE_W)));
        let side = |rail: Vec<AnyElement>| v_flex().w_full().gap(theme::z(18.)).children(rail.into_iter().enumerate().map(|(i, r)| div().w_full().when(i > 0, |d| d.pt(theme::z(18.)).border_t_1().border_color(p.separator)).child(r)));
        let (mut beside_rail, under_rail) = if beside { (Some(rail), None) } else { (None, Some(rail)) };
        let body = match body {
            Body::Steers(el, field) => v_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(
                    div().id("detail-scroll").flex_1().min_h_0().w_full().overflow_x_hidden().overflow_y_scroll().child(
                        column(wide).pt(theme::z(20.)).pb(theme::z(16.)).gap(theme::z(24.)).child(el).children(under_rail.map(|r| div().w_full().pt(theme::z(24.)).border_t_1().border_color(p.separator).child(side(r)))),
                    ),
                )
                .child(column(wide).flex_shrink_0().pt(theme::z(4.)).pb(theme::z(20.)).child(field)),
            Body::Fills(el) => div().flex_1().min_h_0().w_full().flex().flex_col().child(column(wide).flex_1().min_h_0().py(theme::z(20.)).child(el)),
            Body::Bleeds(el) => div().flex_1().min_h_0().w_full().flex().flex_col().when(!self.ui.theme.compact.unwrap_or(false), |d| d.pb(px(theme::R_PANEL))).child(div().flex_1().min_h_0().w_full().flex().flex_col().overflow_hidden().child(el)),
            Body::Scrolls(el) => div().flex_1().min_h_0().w_full().child(
                div().id("detail-scroll").size_full().overflow_x_hidden().overflow_y_scroll().child(
                    column(wide).pt(theme::z(24.)).pb(theme::z(48.)).gap(theme::z(24.)).child(el).children(under_rail.map(|r| div().w_full().pt(theme::z(24.)).border_t_1().border_color(p.separator).child(side(r)))),
                ),
            ),
        };
        h_flex()
            .id(SharedString::from(id))
            .test_support()
            .size_full()
            .items_stretch()
            .child(v_flex().id("detail-main").flex_1().min_w_0().h_full().child(band(&p, wide, head)).child(body))
            .children(talk.and_then(|t| beside_rail.take().map(|facts| (t, facts))).map(|(talk, facts)| {
                v_flex().id("detail-side").test_support().w(theme::z(super::feed::TALK_W)).flex_shrink_0().h_full().border_l_1().border_color(p.separator).child(div().w_full().flex_shrink_0().p(theme::z(super::frame::GUTTER)).border_b_1().border_color(p.separator).child(side(facts))).child(div().flex_1().min_h_0().w_full().child(talk))
            }))
            .children(beside_rail.map(|r| div().id("detail-side").test_support().w(theme::z(SIDE_W)).flex_shrink_0().h_full().border_l_1().border_color(p.separator).overflow_y_scroll().child(div().w_full().p(theme::z(super::frame::GUTTER)).child(side(r)))))
            .into_any_element()
    }

    fn stage_looks(&self, t: &Task, shown: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let mut looks = h_flex().w_full().flex_wrap().gap(theme::z(12.)).items_start();
        for (i, o) in t.options.iter().enumerate() {
            let on = i == shown;
            let thumb = o.shots.first().and_then(|s| self.shot_src(s));
            looks = looks.child(
                v_flex()
                    .id(("stage-swatch", i))
                    .test_support()
                    .aria_label(SharedString::from(o.label.clone()))
                    .flex_1()
                    .min_w(theme::z(168.))
                    .max_w(theme::z(260.))
                    .rounded(theme::z(theme::R_CARD))
                    .overflow_hidden()
                    .border_1()
                    .border_color(if on { p.accent } else { p.separator })
                    .cursor_pointer()
                    .hover(|d| d.border_color(if on { p.accent } else { p.tertiary }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.stage_swatch = Some(i);
                        this.stage_shot = None;
                        cx.notify();
                    }))
                    .child(div().w_full().h(theme::z(128.)).rounded_t(theme::z(theme::R_CARD - 1.)).overflow_hidden().bg(p.fill).when_some(thumb, |d, src| d.child(img(src).size_full().rounded_t(theme::z(theme::R_CARD - 1.)).object_fit(ObjectFit::Cover))))
                    .child(
                        div()
                            .w_full()
                            .px(theme::z(12.))
                            .py(theme::z(8.))
                            .border_t_1()
                            .border_color(p.separator)
                            .set(Type::Body)
                            .font_weight(if on { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                            .text_color(if on { p.label } else { p.secondary })
                            .truncate()
                            .child(o.label.clone()),
                    ),
            );
        }
        looks.into_any_element()
    }

    fn look_shown(&self, t: &Task) -> usize {
        if t.options.iter().any(|o| !o.shots.is_empty()) { self.stage_swatch.unwrap_or(0).min(t.options.len().saturating_sub(1)) } else { 0 }
    }

    fn task_parts(&self, t: &Task) -> Vec<(Part, Option<String>)> {
        let mut parts = vec![(Part::Overview, None)];
        if !t.changes.is_empty() {
            let (added, removed) = t.changes.iter().fold((0u64, 0u64), |(a, r), f| (a + u64::from(f.added), r + u64::from(f.removed)));
            parts.push((Part::Changes, Some(format!("+{added} −{removed}"))));
        }
        let told = history(t).len();
        if told > 0 {
            parts.push((Part::Activity, Some(told.to_string())));
        }
        parts
    }

    pub(crate) fn task_says(&self, t: &Task) -> String {
        match t.state {
            TaskState::Review => sentence(&asked(&t.ask.clone().unwrap_or_else(|| self.outcome(t))).0),
            TaskState::Landed if t.walk && !t.tried.is_empty() => super::goal::walked(&t.tried).unwrap_or_default(),
            TaskState::Landed if t.landed.is_some() && !pr_open(t) => match headline(t.summary.as_deref().unwrap_or_default()) {
                Some((lead, _)) if !t.walk => lead,
                _ => self.outcome(t).split(" as ").next().unwrap_or_default().to_owned(),
            },
            TaskState::Landed | TaskState::Dropped => self.outcome(t),
            _ => t.title.clone(),
        }
    }

    fn told_result(&self, t: &Task) -> String {
        let all = t.summary.clone().unwrap_or_default();
        if t.state == TaskState::Landed && t.landed.is_some() && !pr_open(t) && !t.walk {
            return headline(&all).map_or(all, |(_, rest)| rest);
        }
        all
    }

    fn task_overview(&self, t: &Task, cx: &mut Context<Self>) -> Div {
        let p = self.palette.get();
        let swatched = t.options.iter().any(|o| !o.shots.is_empty());
        let shown = self.look_shown(t);
        let pictures: Vec<String> = if swatched { t.options[shown].shots.clone() } else { t.shots.clone() };
        let mut all: Vec<Piece> = Vec::new();
        if swatched && t.state == TaskState::Review {
            all.push(("Options".into(), None, self.stage_looks(t, shown, cx)));
        }
        let checks = self.stage_checks(t, &p);
        let (first, checks) = if t.state == TaskState::Review { (checks, None) } else { (None, checks) };
        all.extend(first);
        let looks = self.stage_pictures(t, &pictures, swatched.then(|| t.options[shown].label.as_str()), &p, cx);
        let busy = super::live::busy(t.state);
        let (looks, later) = if busy { (None, looks) } else { (looks, None) };
        all.extend(looks);
        let why = why_of(t).unwrap_or_default();
        let led = !why.is_empty();
        all.extend(self.long_why(t, cx));
        if busy && let Some(view) = self.big_screen(t) {
            all.push(("Its computer".into(), None, view));
        } else if busy && let Some(feed) = t.session.and_then(|s| self.feed_el(s, 14)) {
            all.push(("Latest steps".into(), None, page_card(&p).py(theme::z(12.)).child(feed).into_any_element()));
        }
        all.extend(later);
        let did = self.told_result(t);
        let same = led && did.trim().starts_with(why.trim().chars().take(60).collect::<String>().as_str());
        if !did.trim().is_empty() && !same && !busy && !matches!(t.state, TaskState::Draft | TaskState::Ready) {
            let brief = t.walk.then(|| super::goal::walk_brief(&t.tried)).flatten().map(|b| b.split_once("\n\n").map_or(b.clone(), |(_, rest)| rest.to_owned()));
            let (side, body) = self.told_long(t, "found", &did, brief, cx);
            all.push((if t.changes.is_empty() { "What it found" } else { "What it did" }.into(), side, body));
        }
        all.extend(self.stage_review(t, &p, cx));
        all.extend(checks);
        let spec = super::goal::purpose(&t.spec);
        let spec = spec.as_str();
        if !t.walk && !spec.is_empty() && spec != t.title.trim() {
            let (side, body) = self.told_long(t, "asked", spec, None, cx);
            all.push(("Request".into(), side, body));
        }
        if all.is_empty() {
            return div().w_full().set(Type::Prose).text_color(p.secondary).child(t.title.clone());
        }
        pieces(&p, all)
    }

    pub(crate) fn told_long(&self, t: &Task, name: &str, text: &str, brief: Option<String>, cx: &mut Context<Self>) -> (Option<AnyElement>, AnyElement) {
        let p = self.palette.get();
        let key = format!("task-{name}-{}", t.id);
        let open = self.stage_open.contains(&key);
        let long = brief.is_some() || text.lines().count() > 8 || text.chars().count() > 700;
        let shown = match brief {
            Some(brief) if !open => brief,
            _ if long && !open => clip(text, 8, 700),
            _ => text.to_owned(),
        };
        let side = long.then(|| div().mr(theme::z(-8.)).child(self.goal_more(key.clone(), open, "Show all", "Show less", cx)).into_any_element());
        let body = div().max_w(theme::z(READ_W)).set(Type::Prose).text_color(p.label).child(TextView::markdown(SharedString::from(format!("{key}-{open}")), shown).selectable(true).style(theme::prose(&p))).into_any_element();
        (side, body)
    }

    fn task_activity(&self, t: &Task, cx: &mut Context<Self>) -> Div {
        let p = self.palette.get();
        let now = super::now_ms();
        let told = history(t);
        let days = told.iter().any(|(n, _)| super::goal::days_apart(n.at_ms, now) > 0);
        let mut list = page_card(&p);
        for (i, (n, said)) in told.into_iter().rev().take(60).enumerate() {
            let short = first_sentences(&said, 200);
            let key = format!("said-{}-{}", t.id, n.at_ms);
            let (long, open) = (short.len() < said.trim().len(), self.stage_open.contains(&key));
            list = list.child(
                page_row(&p, i)
                    .id(SharedString::from(key.clone()))
                    .items_start()
                    .py(theme::z(13.))
                    .when(long, |d| {
                        d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                            if !this.stage_open.remove(&key) {
                                this.stage_open.insert(key.clone());
                            }
                            cx.notify();
                        }))
                    })
                    .child(div().w(theme::z(if days { 72. } else { 40. })).flex_shrink_0().set(Type::Body).font_features(theme::tabular()).text_color(p.secondary).child(super::goal::when(n.at_ms, now)))
                    .child(div().flex_1().min_w_0().set(Type::Body).line_height(theme::z(18.)).text_color(p.label).child(self.by_name(if open { &said } else { &short }))),
            );
        }
        v_flex().w_full().child(list)
    }

    fn task_rail(&self, t: &Task, cx: &mut Context<Self>) -> Vec<AnyElement> {
        use tessel_proto::task::TaskEventKind;
        let p = self.palette.get();
        let agent = self.agent_of(t);
        let mut facts = v_flex().w_full().child(fact(&p, "Agent", h_flex().gap(theme::z(8.)).items_center().child(super::face::face(&agent.key, theme::z(18.), agent.mood, &p)).child(div().min_w_0().truncate().child(agent.role)).into_any_element()));
        if let Some(url) = t.pr.clone() {
            let ci: Vec<&tessel_proto::task::TaskEvent> = self.task_events.iter().filter(|e| e.task_id == t.id && matches!(e.kind, TaskEventKind::Ci | TaskEventKind::OpenedPr | TaskEventKind::Merging | TaskEventKind::Merged)).collect();
            let how = match t.state {
                TaskState::Checking => "CI running",
                TaskState::Landed if t.landed.is_some() => "merged",
                TaskState::Landing => "merging",
                _ if ci.last().is_some_and(|e| e.detail.contains('✗') || e.detail.to_lowercase().contains("fail")) => "CI failed",
                _ => "open",
            };
            let number = pr_name(&url).trim_start_matches("PR ").to_owned();
            facts = facts.child(fact(&p, "Pull request", linked(&p, format!("task-detail-pr-{}", t.id), format!("{number}, {how}"), url)));
        } else if let Some(sha) = t.landed.as_ref().filter(|_| t.merges()) {
            facts = facts.child(fact(&p, "Commit", told_text(&p, format!("{}{}", short_id(sha), self.outcome(t).strip_prefix("Merged into ").and_then(|m| m.split(" as ").next()).map(|b| format!(" on {b}")).unwrap_or_default()))));
        }
        facts = facts.children(self.finish_fact(t, cx));
        let mut links: Vec<String> = t.source.iter().chain(&t.issue).cloned().collect();
        for hop in self.task_hops(t).into_iter().filter(|h| !matches!(h.icon, "git-pull-request" | "git-merge")) {
            facts = facts.child(match hop.label.strip_prefix("Round ") {
                Some(n) => fact(&p, "Round", told_text(&p, n.to_owned())),
                None => match hop.link.or_else(|| links.first().cloned()) {
                    Some(url) => {
                        links.retain(|l| *l != url);
                        fact(&p, "From", linked(&p, format!("task-from-{}", t.id), hop.label, url))
                    }
                    None => fact(&p, "From", told_text(&p, hop.label)),
                },
            });
        }
        for url in links {
            let (name, id) = if t.issue.as_ref() == Some(&url) { ("Issue", "issue") } else { ("From", "source") };
            facts = facts.child(fact(&p, name, linked(&p, format!("task-{id}-{}", t.id), link_name(&url), url)));
        }
        if !t.also.is_empty() {
            facts = facts.child(fact(&p, "Also in", told_text(&p, t.also.iter().map(|a| super::projects::folder_name(&a.repo)).collect::<Vec<_>>().join(", "))));
        }
        if self.has_app(t) {
            facts = facts.child(fact(&p, "App", self.app_fact(t, &p, cx)));
        }
        facts = facts.children(self.file_facts(t, &p, cx));
        let took = self.how_long(t, t.state.finished().then(|| self.goal_since(t)));
        facts = facts.child(fact(&p, took.0, told_text(&p, took.1)));
        if let Some(used) = self.used_text(std::iter::once(t)) {
            facts = facts.child(fact(&p, "Usage", told_text(&p, used)));
        }
        self.walk_results(t, cx).into_iter().chain([facts.into_any_element()]).chain(self.rail_checks(t, &p)).collect()
    }

    pub(crate) fn finish_of(&self, t: &Task) -> String {
        t.finish.clone().or_else(|| t.land.clone()).unwrap_or_else(|| match &self.daemon_settings {
            Some(d) if d.land == "pr" => if d.auto_merge { "merge".into() } else { "open".into() },
            Some(d) => d.land.clone(),
            None => "open".into(),
        })
    }

    pub(crate) fn finish_fact(&self, t: &Task, cx: &mut Context<Self>) -> Option<AnyElement> {
        if t.walk || t.parent.is_some() || t.state.finished() || t.state == TaskState::Landing {
            return None;
        }
        let task = t.id.clone();
        let offers: &[&str] = if t.pr.is_some() { &["open", "merge"] } else { &["open", "merge", "main", "keep"] };
        let menu = self.finish_menu(format!("task-finish-{}", t.id), &self.finish_of(t), offers, None, std::rc::Rc::new(move |this: &mut Shell, land: &str, _: &mut Window, cx: &mut Context<Shell>| this.act_task(&task, TaskAct::Lands { land: land.to_owned() }, cx)), cx);
        Some(fact(&self.palette.get(), "When done", menu).into_any_element())
    }

    pub(crate) fn has_app(&self, t: &Task) -> bool {
        let there = matches!(t.state, TaskState::Running | TaskState::Proving | TaskState::Review | TaskState::Landing | TaskState::Checking) || super::stage::pr_open(t);
        there && !t.plan && !t.walk && (t.session.is_some() || t.worker.is_some()) || self.app_to_change(t)
    }

    fn app_to_change(&self, t: &Task) -> bool {
        let landed = |t: &Task| t.state == TaskState::Landed && !t.walk && !t.shots.is_empty();
        if t.plan { t.state != TaskState::Dropped && self.tasks.iter().any(|s| s.parent.as_ref() == Some(&t.id) && landed(s)) } else { landed(t) }
    }

    pub(crate) fn app_fact(&self, t: &Task, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        if self.app_wanted.as_ref().is_some_and(|w| w.task == t.id) {
            return div().text_color(p.secondary).child("Opening…").into_any_element();
        }
        let ink = p.secondary;
        let act = |id: &str, copy: bool, el: AnyElement| {
            let task = t.id.clone();
            h_flex()
                .id(SharedString::from(format!("{id}-{task}")))
                .test_support()
                .gap(theme::z(6.))
                .items_center()
                .cursor_pointer()
                .hover(move |d| d.text_color(ink))
                .on_click(cx.listener(move |this, _, _, cx| this.want_app(task.clone(), copy, cx)))
                .child(el)
        };
        h_flex()
            .gap(theme::z(16.))
            .items_center()
            .child(act("task-app-open", false, h_flex().gap(theme::z(6.)).items_center().child("Open").child(glyph(p, "arrow-up-right")).into_any_element()))
            .when(!self.app_to_change(t), |x| x.child(act("task-app-copy", true, div().child("Copy link").into_any_element())))
            .into_any_element()
    }

    pub(crate) fn file_facts(&self, t: &Task, p: &Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let built = |k: &&Task| k.id == t.id || k.tweaks.as_ref() == Some(&t.id) && tessel_proto::task::builds(&k.spec);
        let Some(from) = self.tasks.iter().filter(built).filter(|k| !k.files.is_empty()).max_by_key(|k| k.files.iter().map(|f| f.at_ms).max()) else { return Vec::new() };
        let ink = p.secondary;
        let names: Vec<Option<String>> = from.files.iter().map(|f| made_for(&f.name)).collect();
        let row = |(i, f): (usize, &tessel_proto::task::TaskFile)| {
            let (task, name) = (from.id.clone(), f.name.clone());
            let coming = self.file_wanted.as_ref() == Some(&f.name);
            let full = f.name.clone();
            let shown = names[i].clone().filter(|_| names.iter().filter(|n| **n == names[i]).count() == 1).unwrap_or_else(|| f.name.clone());
            let said = h_flex()
                .id(SharedString::from(format!("task-file-{i}")))
                .test_support()
                .min_w_0()
                .gap(theme::z(6.))
                .items_center()
                .cursor_pointer()
                .hover(move |d| d.text_color(ink))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.file_wanted = Some(name.clone());
                    this.cmd(Cmd::Ask { tag: "built.file", req: tessel_proto::Request::Download { task: task.clone(), fresh: false, note: String::new() } });
                    cx.notify();
                }))
                .child(div().min_w_0().truncate().child(if coming { "Opening…".to_owned() } else { shown }))
                .child(div().flex_none().text_color(p.secondary).child(weighs(f.size)))
                .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(full.clone()).build(window, cx));
            fact(p, if i == 0 { "Download" } else { "" }, said.into_any_element()).into_any_element()
        };
        from.files.iter().enumerate().map(row).collect()
    }

    pub(crate) fn built_answer(&mut self, result: Result<tessel_proto::Response, String>, cx: &mut Context<Self>) {
        let Some(name) = self.file_wanted.take() else { return };
        match result {
            Ok(tessel_proto::Response::Downloads { files, .. }) => match files.iter().find(|f| f.name == name) {
                Some(f) => super::open_url(cx, &f.url),
                None => self.say(format!("{name} is gone. Ask {} to build it again.", tessel_proto::MAIN_AGENT)),
            },
            Ok(_) => {}
            Err(e) => self.say(e),
        }
        cx.notify();
    }

    fn want_app(&mut self, task: String, copy: bool, cx: &mut Context<Self>) {
        self.app_wanted = Some(AppWanted { asks: task.clone(), task, copy, since: std::time::Instant::now() });
        self.ask_app();
        cx.notify();
    }

    fn ask_app(&mut self) {
        let Some(w) = &self.app_wanted else { return };
        let req = tessel_proto::Request::AppLink { task: Some(w.asks.clone()), session: None, port: None, close: false, edits: !w.copy, routes: Vec::new(), see: String::new(), place: None };
        self.cmd(Cmd::Ask { tag: "app.link", req });
    }

    fn ask_app_again(&mut self, w: AppWanted, cx: &mut Context<Self>) {
        let since = w.since;
        self.app_wanted = Some(w);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(APP_ASKED_EVERY).await;
            let _ = this.update(cx, |this, _| {
                if this.app_wanted.as_ref().is_some_and(|w| w.since == since) {
                    this.ask_app();
                }
            });
        })
        .detach();
    }

    pub(crate) fn app_link_answer(&mut self, result: Result<tessel_proto::Response, String>, cx: &mut Context<Self>) {
        let Some(w) = self.app_wanted.take() else { return };
        let copy = w.copy;
        match result {
            Ok(tessel_proto::Response::AppLink { url: Some(url), .. }) if copy => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(url));
                self.say("Link copied.");
            }
            Ok(tessel_proto::Response::AppLink { url: Some(url), .. }) => super::open_url(cx, &url),
            Ok(tessel_proto::Response::AppLink { task: Some(made), .. }) if w.since.elapsed() < APP_COMES_UP => self.ask_app_again(AppWanted { asks: made, ..w }, cx),
            Ok(tessel_proto::Response::AppLink { task: Some(made), .. }) => {
                let title = self.tasks.iter().find(|t| t.id == made).map_or(made, |t| t.title.clone());
                self.say(format!("The app didn't start. Look at “{title}”."));
            }
            Ok(_) => {}
            Err(e) => self.say(e),
        }
        cx.notify();
    }

    fn rail_checks(&self, t: &Task, p: &Palette) -> Option<AnyElement> {
        let proof = t.session.and_then(|s| self.model.sessions.iter().find(|x| x.id == s)).and_then(|s| s.proof.as_ref())?;
        let all: Vec<(bool, String)> = proof.verify.iter().map(|v| (v.ok, check_name(&v.command, v.rule.as_deref()))).chain(proof.tried.iter().map(|t| (t.ok, t.title.clone()))).collect();
        if all.is_empty() || all.iter().any(|(ok, _)| !ok) {
            return None;
        }
        let skipped: Vec<bool> = proof.verify.iter().map(|v| v.not_needed().is_some()).chain(proof.tried.iter().map(|_| false)).collect();
        let idle = skipped.iter().filter(|s| **s).count();
        let passed = all.len() - idle;
        let mut list = v_flex().w_full().gap(theme::z(2.));
        for ((_, name), skipped) in all.iter().zip(skipped) {
            list = list.child(
                h_flex()
                    .w_full()
                    .py(theme::z(5.))
                    .gap(theme::z(8.))
                    .items_start()
                    .child(div().mt(theme::z(1.)).child(mark(if skipped { Mark::Queued } else { Mark::Done }, false, p)))
                    .child(div().flex_1().min_w_0().set(Type::Body).text_color(if skipped { p.secondary } else { p.label }).child(name.clone())),
            );
        }
        let count = div().id(if idle == 0 { "task-checks-count" } else { "task-checks-skipped" }).test_support().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(if idle == 0 { format!("{passed} passed") } else { format!("{passed} passed, {idle} not needed") });
        Some(
            v_flex()
                .id("task-checks")
                .test_support()
                .w_full()
                .gap(theme::z(8.))
                .child(h_flex().w_full().items_center().child(div().flex_1().set(Type::Headline).text_color(p.label).child("Checks")).child(count))
                .child(list)
                .into_any_element(),
        )
    }

    fn stage_checks(&self, t: &Task, p: &Palette) -> Option<Piece> {
        let proof = t.session.and_then(|s| self.model.sessions.iter().find(|x| x.id == s)).and_then(|s| s.proof.as_ref());
        let headed = |name: String| v_flex().gap(theme::z(4.)).child(div().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child(name));
        let code = |text: &str| div().min_w_0().set(Type::Code).text_color(p.secondary).child(text.to_owned());
        let named = |name: String, command: &str, why: &str| {
            let why = Some(why.trim()).filter(|w| !w.is_empty() && super::stage::new_tests(command).is_some());
            headed(name)
                .children(why.map(|w| div().id("task-check-why").test_support().set(Type::Body).line_height(theme::z(18.)).text_color(p.failed).child(sentence(w))))
                .child(code(super::stage::new_tests(command).unwrap_or(command)))
        };
        let mut rows: Vec<Div> = Vec::new();
        if proof.is_none() {
            rows.extend(failing_check(t).map(|c| named(check_name(&c, None), &c, "")));
        }
        for v in proof.iter().flat_map(|x| &x.verify).filter(|v| !v.ok) {
            let head = named(check_name(&v.command, v.rule.as_deref()), &v.command, &v.output);
            if super::stage::new_tests(&v.command).is_some() {
                rows.push(head);
                continue;
            }
            let tail: Vec<&str> = v.output.lines().filter(|l| !l.trim().is_empty()).rev().take(6).collect();
            let none = !tail.iter().any(|l| tells_failure(l));
            rows.push(head.children(tail.into_iter().enumerate().rev().map(|(i, l)| div().min_w_0().set(Type::Code).text_color(if tells_failure(l) || (none && i == 0) { p.failed } else { p.secondary }).child(l.to_owned()))));
        }
        for tr in proof.iter().flat_map(|x| &x.tried).filter(|t| !t.ok) {
            let said = tr.said.trim().to_owned();
            rows.push(headed(tr.title.clone()).when(!said.is_empty(), |d| d.child(div().set(Type::Body).line_height(theme::z(18.)).text_color(p.secondary).child(said))));
        }
        if rows.is_empty() {
            return None;
        }
        let failed = rows.len();
        let passed: Vec<String> = proof.iter().flat_map(|x| x.verify.iter().filter(|v| v.ok && v.not_needed().is_none()).map(|v| check_name(&v.command, v.rule.as_deref())).chain(x.tried.iter().filter(|t| t.ok).map(|t| t.title.clone()))).collect();
        let list = page_card(p)
            .children(rows.into_iter().enumerate().map(|(i, r)| page_row(p, i).items_start().py(theme::z(12.)).child(div().mt(theme::z(1.)).child(mark(Mark::Failed, false, p))).child(r.flex_1().min_w_0())))
            .children(passed.into_iter().map(|name| page_row(p, 1).py(theme::z(10.)).child(mark(Mark::Done, false, p)).child(div().flex_1().min_w_0().set(Type::Body).text_color(p.label).child(name))));
        let count = div().id("task-checks-failed").test_support().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.failed).child(format!("{failed} failed"));
        Some(("Checks".into(), Some(count.into_any_element()), list.into_any_element()))
    }

    fn stage_review(&self, t: &Task, p: &Palette, cx: &mut Context<Self>) -> Option<Piece> {
        use tessel_proto::proof::Severity;
        let findings = self.problems(t);
        let said = t.review.as_ref().map(|r| r.trim()).filter(|r| !r.is_empty());
        if said.is_none() && findings.is_empty() {
            return None;
        }
        let many = findings.len();
        let side = (t.state == TaskState::Review && many > 0).then(|| {
            let id = t.id.clone();
            let ask = fix_ask(&findings);
            theme::button(p, SharedString::from(format!("task-fix-{id}")), match many { 1 => "Fix it".to_owned(), 2 => "Fix both".to_owned(), n => format!("Fix all {n}") }, None, theme::ButtonKind::Secondary)
                .on_click(cx.listener(move |this, _, _, cx| this.act_task(&id, TaskAct::Change { text: ask.clone() }, cx)))
                .test_support()
                .into_any_element()
        });
        let mut list = page_card(p);
        let lead = usize::from(said.is_some());
        if let Some(r) = said {
            list = list.child(page_row(p, 0).py(theme::z(12.)).child(div().flex_1().min_w_0().max_w(theme::z(READ_W)).set(Type::Prose).text_color(p.label).child(r.to_owned())));
        }
        for (i, f) in findings.into_iter().enumerate() {
            let at = found_at(&f);
            let kind = if f.severity == Severity::Block { Mark::Failed } else { Mark::Rest };
            list = list.child(
                page_row(p, i + lead).items_start().py(theme::z(12.)).child(div().mt(theme::z(1.)).child(mark(kind, false, p))).child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(theme::z(4.))
                        .child(
                            h_flex()
                                .w_full()
                                .gap(theme::z(16.))
                                .items_start()
                                .child(div().flex_1().min_w_0().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child(f.title.clone()))
                                .when(!at.is_empty(), |d| d.child(div().max_w(theme::z(280.)).flex_shrink_0().truncate().set(Type::Code).line_height(theme::z(16.)).text_color(p.secondary).child(at))),
                        )
                        .when(!f.why.is_empty(), |d| d.child(div().max_w(theme::z(READ_W)).set(Type::Body).line_height(theme::z(18.)).text_color(p.secondary).child(f.why.clone()))),
                ),
            );
        }
        Some(("Review".into(), side, list.into_any_element()))
    }

    fn stage_files(&self, t: &Task, p: &Palette) -> AnyElement {
        let mut sec = page_card(p);
        for (i, f) in t.changes.iter().take(40).enumerate() {
            sec = sec.child(
                page_row(p, i)
                    .min_h(theme::z(36.))
                    .set(Type::Code)
                    .child(div().flex_1().min_w_0().truncate().text_color(p.label).child(f.path.clone()))
                    .child(div().font_features(theme::tabular()).text_color(p.finished).child(if f.added > 0 { format!("+{}", f.added) } else { String::new() }))
                    .child(div().font_features(theme::tabular()).text_color(p.failed).child(if f.removed > 0 { format!("−{}", f.removed) } else { String::new() })),
            );
        }
        if t.changes.len() > 40 {
            sec = sec.child(page_row(p, 1).set(Type::Body).text_color(p.tertiary).child(format!("and {} more", t.changes.len() - 40)));
        }
        div().id("task-files").size_full().overflow_y_scroll().child(sec).into_any_element()
    }

    pub(super) fn stage_pictures(&self, t: &Task, pictures: &[String], caption: Option<&str>, p: &Palette, cx: &mut Context<Self>) -> Option<Piece> {
        let pictures: Vec<String> = pictures.iter().filter(|s| !self.shots_gone.contains(*s)).cloned().collect();
        if pictures.is_empty() {
            return None;
        }
        let screens = screens_of(&pictures);
        let at = self.stage_shot.filter(|i| *i < pictures.len()).or(screens.first().copied()).unwrap_or(0);
        let shot = self.shot_src(&pictures[at]);
        let (screen, _) = picture_of(&pictures[at]);
        let name = caption.map_or(screen, str::to_owned);
        let turned = pictures.clone();
        let pick = move |this: &mut Self, i: usize, _: &mut Window, cx: &mut Context<Self>| {
            let Focus::Task(_) = this.stage_focus() else { return };
            this.turn_page(&turned, at, i, if i < at { -1. } else { 1. }, cx);
        };
        let marked = self.viewer.of(&t.id).len();
        let (copied, id, all) = (pictures[at].clone(), t.id.clone(), pictures.clone());
        let (big, every) = (t.id.clone(), pictures.clone());
        let filled = (t.id.clone(), pictures.clone());
        let side = h_flex()
            .flex_shrink_0()
            .gap(theme::z(4.))
            .items_center()
            .children(super::viewer::count_of(&pictures, at).map(|n| div().pr(theme::z(6.)).set(Type::Body).font_features(theme::tabular()).text_color(p.secondary).child(n)))
            .children(self.picture_sizes("stage", &pictures, at, pick.clone(), cx))
            .child(super::cards::icon_button(p, "stage-fill".into(), "maximize-2").aria_label("Maximize").tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new("Maximize").build(w, cx)).on_click(cx.listener(move |this, _, _, cx| {
                this.open_viewer(filled.0.clone(), filled.1.clone(), at, cx);
                this.fill_viewer(true, cx);
            })))
            .child(super::cards::icon_button(p, "stage-copy".into(), "copy").aria_label("Copy picture").tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new("Copy picture").build(w, cx)).on_click(cx.listener(move |this, _, _, cx| this.copy_picture(&copied, cx))))
            .child(
                theme::button(p, "stage-comment", if marked > 0 { format!("Comment, {marked} unsent") } else { "Comment".to_owned() }, None, theme::ButtonKind::Secondary)
                    .test_support()
                    .on_click(cx.listener(move |this, _, _, cx| this.open_viewer(id.clone(), all.clone(), at, cx))),
            )
            .into_any_element();
        self.viewer.page_shows.set(true);
        let busy = super::live::busy(t.state);
        let wide = Some(self.viewer.page_w.get() / f32::from(theme::z(1.))).filter(|w| *w > 0.).unwrap_or(SHOT_WIDE);
        let tall = (self.viewport.1 / f32::from(theme::z(1.)) - SHOT_LEAVES).clamp(SHOT_LEAST, if busy { SHOT_BUSY } else { SHOT_MOST });
        let leaf = |path: &str| {
            let (w, h) = super::viewer::fit(self.shot_shape(path).unwrap_or((1440, 900)), (wide - MAT_PAD * 2., tall - MAT_PAD * 2.));
            let el = match self.shot_src(path) {
                Some(src) => div().w(theme::z(w)).h(theme::z(h)).rounded(theme::z(theme::nested(MAT, MAT_PAD))).overflow_hidden().bg(p.window).shadow_md().child(img(src).size_full().object_fit(ObjectFit::Contain)),
                None => div().set(Type::Subheadline).text_color(p.secondary).child("Loading…"),
            };
            (div().absolute().top_0().size_full().flex().items_center().justify_center().child(el), h)
        };
        let (coming, h) = leaf(&pictures[at]);
        let slide = self.viewer.slide.leaving().filter(|(from, ..)| pictures.iter().any(|p| p == from));
        let across = |by: f32| px(by * wide * f32::from(theme::z(1.)));
        let tall = slide.map_or(h, |(from, ..)| h.max(leaf(from).1));
        let leaving = slide.map(|(from, _, out)| leaf(from).0.left(across(out)));
        let coming = coming.left(across(slide.map_or(0., |(_, to, _)| to)));
        let many = screens.len() > 1;
        let step = |by: isize| {
            let pictures = pictures.clone();
            move |this: &mut Self, cx: &mut Context<Self>| {
                let to = super::viewer::along(&pictures, at, by);
                this.turn_page(&pictures, at, to, by as f32, cx);
            }
        };
        let (back, on, left, right) = (step(-1), step(1), step(-1), step(1));
        let focus = self.viewer.page_focus.clone();
        let body = v_flex()
            .relative()
            .w_full()
            .gap(theme::z(10.))
            .track_focus(&self.viewer.page_focus)
            .key_context("Pictures")
            .on_mouse_down(MouseButton::Left, move |_, window, cx| window.focus(&focus, cx))
            .on_action(cx.listener(move |this, _: &crate::PicturePrevious, _, cx| left(this, cx)))
            .on_action(cx.listener(move |this, _: &crate::PictureNext, _, cx| right(this, cx)))
            .child(super::stage::width_of(self.viewer.page_w.clone()))
            .children(self.picture_strip("stage", Some(&t.id), &pictures, at, pick, cx))
            .child(
                div()
                    .id("stage-shot")
                    .test_support()
                    .aria_label("Open the picture")
                    .w_full()
                    .h(theme::z(tall + MAT_PAD * 2.))
                    .relative()
                    .rounded(theme::z(MAT))
                    .overflow_hidden()
                    .bg(p.fill)
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.open_viewer(big.clone(), every.clone(), at, cx)))
                    .when(shot.is_some(), |d| d.child(div().absolute().inset_0().child(self.mat_el(MAT, cx))))
                    .children(leaving)
                    .child(coming)
                    .when(many, |d| {
                        d.child(div().absolute().left(theme::z(8.)).top_0().bottom_0().flex().items_center().child(super::viewer::turn(p, "stage-before", false).on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            back(this, cx);
                        }))))
                        .child(div().absolute().right(theme::z(8.)).top_0().bottom_0().flex().items_center().child(super::viewer::turn(p, "stage-next", true).on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            on(this, cx);
                        }))))
                    }),
            );
        Some((name.into(), Some(side), body.into_any_element()))
    }
}

fn stage_at(t: &Task) -> usize {
    match t.state {
        TaskState::Proving if t.notes.last().is_some_and(|n| n.text == "in final review") => 2,
        TaskState::Proving => 1,
        TaskState::Landing | TaskState::Checking => 3,
        _ => 0,
    }
}

pub(crate) fn asked(ask: &str) -> (String, String) {
    let (head, rest) = needs_split(ask);
    if let Some((lead, _, more)) = failed_check(&head) {
        return (lead.to_owned(), [more, rest.as_str()].into_iter().filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join("\n\n"));
    }
    if let Some(at) = head.find("? ").filter(|at| *at < 200 && !head[..*at].contains(". ")) {
        let more = head[at + 2..].trim();
        return (head[..=at].to_owned(), [more, rest.as_str()].into_iter().filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join("\n\n"));
    }
    if head.chars().count() > 160
        && let Some((lead, more)) = head.split_once(": ").filter(|(l, _)| l.chars().count() <= 110 && !l.contains(['`', '\n']) && !l.contains(". "))
    {
        return (lead.to_owned(), [sentence(more).as_str(), rest.as_str()].into_iter().filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join("\n\n"));
    }
    let lead = first_sentences(&head, 160);
    let more = head.strip_prefix(lead.trim_end_matches('…')).filter(|_| !lead.ends_with('…')).map_or_else(|| if lead.ends_with('…') { head.clone() } else { String::new() }, |m| m.trim().to_owned());
    let why = [more, rest].into_iter().filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join("\n\n");
    (lead, why)
}

fn failed_check(head: &str) -> Option<(&str, &str, &str)> {
    let (lead, rest) = head.split_once(": `").filter(|(l, _)| l.contains("fails its checks"))?;
    let (command, more) = rest.split_once("` fails")?;
    Some((lead, command, more.trim_start_matches('.').trim()))
}

fn failing_check(t: &Task) -> Option<String> {
    let (head, _) = needs_split(t.ask.as_deref().filter(|_| t.state == TaskState::Review)?);
    failed_check(&head).map(|(_, command, _)| command.to_owned())
}

fn why_of(t: &Task) -> Option<String> {
    let ask = t.ask.as_deref().filter(|_| t.state == TaskState::Review)?;
    if ask.contains(super::stage::ON_ITS_LIST) && let Some(why) = super::goal::still_broken(&t.tried) {
        return Some(why);
    }
    let why = asked(ask).1;
    Some(why.trim().to_owned()).filter(|w| !w.is_empty())
}

fn brief(why: &str) -> bool {
    why.chars().count() <= 320 && why.lines().count() <= 3 && !why.contains("```")
}

pub(crate) fn short_why(t: &Task) -> Option<String> {
    why_of(t).filter(|w| brief(w))
}

fn headline(summary: &str) -> Option<(String, String)> {
    let text = summary.trim();
    let first = text.lines().next().unwrap_or_default().trim();
    let end = first.find(". ").map_or(first.len(), |i| i + 1);
    let lead = &first[..end];
    let plain = !lead.is_empty() && lead.chars().count() <= 110 && !lead.contains(['`', '*', '#', '|', '[', ':']) && !lead.starts_with(['-', '1']) && !["review", "commit", "round"].iter().any(|w| lead.to_lowercase().contains(w));
    plain.then(|| (lead.trim_end_matches('.').to_owned(), text[end..].trim().to_owned()))
}

fn found_at(f: &tessel_proto::proof::Finding) -> String {
    match (&f.file, f.line) {
        (Some(file), Some(n)) => format!("{file}:{n}"),
        (Some(file), None) => file.clone(),
        _ => String::new(),
    }
}

fn fix_ask(findings: &[tessel_proto::proof::Finding]) -> String {
    let mut ask = "Fix what the review found, then prove it again:".to_owned();
    for f in findings {
        let at = found_at(f);
        ask.push_str(&format!("\n- {}{}{}", f.title, if at.is_empty() { String::new() } else { format!(" ({at})") }, if f.why.trim().is_empty() { String::new() } else { format!(": {}", f.why.trim()) }));
    }
    ask
}

pub(super) fn picture_of(path: &str) -> (String, Option<u32>) {
    let stem = std::path::Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = stem.split_once('-').filter(|(id, rest)| id.len() >= 8 && !rest.is_empty() && id.chars().all(|c| c.is_ascii_hexdigit())).map_or(stem.as_str(), |(_, rest)| rest).to_owned();
    let (name, wide) = stem.split_once('@').map_or((stem.as_str(), None), |(n, w)| (n, w.parse().ok()));
    (super::sentence(&name.replace(['-', '_'], " ")), wide)
}

pub(super) fn screens_of(pictures: &[String]) -> Vec<usize> {
    let mut out: Vec<usize> = Vec::new();
    for (i, path) in pictures.iter().enumerate() {
        let (name, wide) = picture_of(path);
        match out.iter_mut().find(|o| picture_of(&pictures[**o]).0 == name) {
            Some(o) if wide > picture_of(&pictures[*o]).1 => *o = i,
            Some(_) => {}
            None => out.push(i),
        }
    }
    out
}

fn history(t: &Task) -> Vec<(&tessel_proto::task::TaskNote, String)> {
    let mut told = told_history(&t.notes);
    if let Some(ask) = t.ask.as_deref().filter(|_| t.state == TaskState::Review)
        && let Some((_, said)) = told.iter_mut().rev().find(|(n, _)| n.by == "tessel" && n.text.trim() == ask.trim())
    {
        *said = super::goal::needs(ask);
    }
    told
}

fn told_history(notes: &[tessel_proto::task::TaskNote]) -> Vec<(&tessel_proto::task::TaskNote, String)> {
    let mut out: Vec<(&tessel_proto::task::TaskNote, String)> = Vec::new();
    for n in notes {
        let said = match n.by.as_str() {
            "tessel" => told(&n.text),
            "decided" => Some(super::now::decision(&n.text)).map(|d| if d.starts_with("Merged") { d } else { format!("Decided: {d}") }),
            "agent" => Some(format!("Noted: {}", super::sentence(&n.text))),
            _ => you_did(&n.text),
        };
        let Some(said) = said else { continue };
        out.push((n, said));
    }
    let mut kept: Vec<(&tessel_proto::task::TaskNote, String, usize)> = Vec::new();
    for (n, said) in out {
        let times = match kept.iter().position(|(_, had, _)| *had == said) {
            Some(i) if n.by == "tessel" => kept.remove(i).2 + 1,
            _ => 1,
        };
        kept.push((n, said, times));
    }
    kept.into_iter().map(|(n, said, times)| (n, if times > 1 { format!("{} ({times} times)", said.trim_end_matches('.')) } else { said })).collect()
}

fn you_did(text: &str) -> Option<String> {
    let text = text.trim();
    let act = text.split_once(": sent to ").map(|(act, _)| act);
    Some(match act.unwrap_or(text) {
        "take it as it is" => "You took it as it is".to_owned(),
        "land it" => "You merged it".to_owned(),
        "drop it" => "You dropped it".to_owned(),
        "let it decide" => "You let it decide".to_owned(),
        _ if act.is_some() => return None,
        t if t.starts_with("marked it ") => format!("You {t}"),
        t if t.starts_with("its work is in ") => format!("You said {t}"),
        t => match t.strip_prefix("Chose: ") {
            Some(what) => format!("You chose: {}", what.replacen(" — ", ". ", 1)),
            None => format!("You asked: {}", super::sentence(t)),
        },
    })
}

fn told(text: &str) -> Option<String> {
    const CHATTER: [&str; 13] = [
        "its sandbox ",
        "making a worker for it",
        "in final review",
        "in its sandbox",
        "running in its own sandbox",
        "its work from the sandbox is kept",
        "its checks passed: merging",
        "its pull request is green",
        "GitHub runs no checks here",
        "couldn't ask GitHub",
        "couldn't pass that on",
        "asked GitHub to merge it",
        "Updated its open pull request",
    ];
    const SAID: [(&str, &str); 8] = [
        ("sent back by the reviewer: ", "Sent back: "),
        ("started again in a fresh sandbox after its checks dropped it: ", "Started again: "),
        ("started again in a fresh sandbox: ", "Started again: "),
        ("set aside for you: ", "Waiting on you: "),
        ("the tie-breaker is deciding: ", "Deciding by itself: "),
        ("stopped it to report what it found: ", "Stopped to report: "),
        ("Opened a pull request into ", "Opened a pull request"),
        ("its pull request is ready", "Its pull request is ready"),
    ];
    let text = text.trim();
    if CHATTER.iter().any(|c| text.starts_with(c)) {
        return None;
    }
    if let Some((_, what)) = text.split_once(": sent back to fix") {
        let what = what.split_once("): ").map(|(_, w)| w.trim_end_matches('.'));
        return Some(what.map_or_else(|| "Sent back to fix its checks".to_owned(), |w| format!("Sent back: {w}")));
    }
    if let Some(name) = text.strip_prefix("stopped ").filter(|t| t.contains("this computer's memory")).and_then(|t| t.split(" at ").next()) {
        return Some(format!("Stopped {name}, which was using too much memory"));
    }
    for (start, word) in SAID {
        if let Some(rest) = text.strip_prefix(start) {
            return Some(if word.ends_with(": ") { format!("{word}{}", rest.trim_end_matches('.')) } else { word.to_owned() });
        }
    }
    let one = text.trim_end_matches('.');
    Some(super::sentence(if one.contains(". ") { text } else { one }))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_download_says_which_computer_its_for() {
        let of = |n: &str| super::made_for(n).unwrap_or_default();
        assert_eq!(["app-1.0-darwin-arm64.tar.gz", "app-macos-x86_64.zip", "app-linux-x86_64.tar.gz", "app.exe", "site.zip", "machine.zip"].map(of), ["Mac", "Mac (Intel)", "Linux", "Windows", "", ""]);
    }

    #[test]
    fn a_long_question_isnt_said_twice() {
        let (lead, why) = super::asked("It couldn't be checked: no check command ran on it, so nothing tested it: give the repository its test commands as `verify` under [proof] in .tessel/settings.toml");
        assert_eq!(lead, "It couldn't be checked");
        assert_eq!(why, "No check command ran on it, so nothing tested it: give the repository its test commands as `verify` under [proof] in .tessel/settings.toml");
    }

    #[test]
    fn a_step_is_only_said_when_it_adds_something() {
        assert_eq!(super::status_line("Working", "Building"), "Working · Building");
        assert_eq!(super::status_line("Checking", "Checking"), "Checking");
        assert_eq!(super::status_line("Working", " "), "Working");
        assert_eq!(super::status_line("To do", "Queued"), "To do");
    }

    #[test]
    fn a_result_leads_with_its_first_plain_sentence() {
        assert_eq!(super::headline("Added a coupon field to the cart. Codes are checked on the server."), Some(("Added a coupon field to the cart".into(), "Codes are checked on the server.".into())));
        assert_eq!(super::headline("Fixed the badge.\n\nIt counted removed items."), Some(("Fixed the badge".into(), "It counted removed items.".into())));
        assert_eq!(super::headline("All done as one commit (`fix(app): x`). More."), None);
        assert_eq!(super::headline("The review's three points are fixed. The tests pass."), None, "a round of fixes isn't the result");
        assert_eq!(super::headline("- one\n- two"), None);
        assert_eq!(super::headline(""), None);
    }

    #[test]
    fn what_it_asks_is_one_line_and_the_rest_is_kept() {
        let (lead, why) = super::asked("It still fails its checks after 2 tries: `the new tests fail (a.test.ts)` fails. The tests are done.");
        assert_eq!(lead, "It still fails its checks after 2 tries");
        assert_eq!(why, "The tests are done.", "the check has its own place on the page");
        assert_eq!(super::failed_check("It still fails its checks after 2 tries: `cargo test` fails"), Some(("It still fails its checks after 2 tries", "cargo test", "")));
        assert_eq!(super::asked("Which color?\n\nRed or blue."), ("Which color?".into(), "Red or blue.".into()));
        let long = format!("Which way should it go? {}", "It could go left. ".repeat(20));
        let (lead, why) = super::asked(&long);
        assert!(lead == "Which way should it go?" && why.starts_with("It could go left."));
    }

    #[test]
    fn a_tasks_history_says_what_happened_not_how_the_machines_got_on() {
        use super::told;
        for quiet in ["its sandbox w-t9b6ff is deleted: the work is in https://x/pull/1", "making a worker for it from warm-ports-1c93b5f", "in final review", "GitHub runs no checks here, and this repository makes its own calls"] {
            assert_eq!(told(quiet), None, "{quiet}");
        }
        assert_eq!(told("failed, 1 blocking: sent back to fix (1 of 3): `scripts/look.sh` fails").as_deref(), Some("Sent back: `scripts/look.sh` fails"));
        assert_eq!(told("failed, 2 blocking: sent back to fix (1 of 3)").as_deref(), Some("Sent back to fix its checks"));
        assert_eq!(told("sent back by the reviewer: The table leaves out two keys.").as_deref(), Some("Sent back: The table leaves out two keys"));
        assert_eq!(told("stopped python3 at 13.2 GB: it was about to use up this computer's memory").as_deref(), Some("Stopped python3, which was using too much memory"));
        assert_eq!(told("Opened a pull request into main. Waiting for its checks.").as_deref(), Some("Opened a pull request"));
        assert_eq!(told("Merged its pull request.").as_deref(), Some("Merged its pull request"));
        let note = |at_ms, text: &str| tessel_proto::task::TaskNote { at_ms, by: "tessel".into(), text: text.into() };
        let twice = [note(1, "stopped python3 at 13.2 GB: it was about to use up this computer's memory"), note(2, "stopped python3 at 13.4 GB: it was about to use up this computer's memory"), note(3, "in final review")];
        assert_eq!(super::told_history(&twice).len(), 1, "the same thing over and over is said once");
        assert_eq!(super::told_history(&twice)[0].1, "Stopped python3, which was using too much memory (2 times)");
        let own = [tessel_proto::task::TaskNote { at_ms: 4, by: "decided".into(), text: "This repository makes its own calls, so it decided: “It touches risky code (auth, secrets, migrations or infra), so it's yours to land. The reviewer says: it works.”. Keep it, or tell it what to change.".into() }];
        assert_eq!(super::told_history(&own)[0].1, "Merged, though it touches risky code. The reviewer says: it works.");
    }

    #[test]
    fn a_waiting_tasks_history_ends_with_what_it_asks() {
        use tessel_proto::task::TaskState;
        let mut t = crate::shots::tasks(false).remove(0);
        assert_eq!(super::history(&t).pop().map(|(_, s)| s).as_deref(), Some("Needs you: Should a coupon apply on top of a sale price?"));
        t.state = TaskState::Running;
        assert_eq!(super::history(&t).pop().map(|(_, s)| s).as_deref(), Some("Should a coupon apply on top of a sale price?"), "once it goes on, it no longer waits");
    }

    #[test]
    fn each_line_of_a_tasks_history_starts_with_what_happened() {
        let said = |by: &str, text: &str| super::told_history(&[tessel_proto::task::TaskNote { at_ms: 1, by: by.into(), text: text.into() }]).pop().map(|(_, s)| s);
        assert_eq!(said("you", "keep the field open after an error.").as_deref(), Some("You asked: Keep the field open after an error."));
        assert_eq!(said("you", "Chose: Stack — Coupons come off the sale price").as_deref(), Some("You chose: Stack. Coupons come off the sale price"));
        assert_eq!(said("you", "let it decide: sent to w-t1").as_deref(), Some("You let it decide"));
        assert_eq!(said("you", "a change: sent to w-t1"), None, "what was asked has its own line");
        assert_eq!(said("decided", "Codes aren't case sensitive: the spec didn't say.").as_deref(), Some("Decided: Codes aren't case sensitive: the spec didn't say."));
        assert_eq!(said("agent", "the stub runs on port 4010").as_deref(), Some("Noted: The stub runs on port 4010"));
    }

    #[test]
    fn a_picture_is_named_for_what_it_shows() {
        assert_eq!(super::picture_of("/kept/t9b6ff/ee330b09bf9a-confirm@1100.png"), ("Confirm".into(), Some(1100)));
        assert_eq!(super::picture_of("/x/cart-empty.png"), ("Cart empty".into(), None));
        assert_eq!(super::picture_of("option-1.png"), ("Option 1".into(), None));
        let two = ["a/list@1100.png", "a/list@1440.png", "a/stop@1440.png", "a/stop@1100.png"].map(str::to_owned);
        assert_eq!(super::screens_of(&two), [1, 2], "a screen is shown once, at its widest");
    }
}
