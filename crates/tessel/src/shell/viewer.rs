use super::stage::Focus;
use super::task_page::{picture_of, screens_of};
use super::*;
use crate::motion::{PANEL, Spring};
use gpui_kit::component::input::{Textarea, TextareaState};
use std::cell::Cell;
use std::collections::BTreeMap;
use tessel_proto::task::{Task, TaskAct, TaskState};

const BAR_H: f32 = 52.;
const BAR_WIDE: f32 = 860.;
const BAR_COUNTS: f32 = 660.;
const STRIP_H: f32 = 74.;
const SIDE_W: f32 = 300.;
const AROUND: f32 = 20.;
const PIN: f32 = 22.;
const LIGHTS_W: f32 = 64.;
const THUMB_LEAST: f32 = 44.;
const THUMB_MOST: f32 = 88.;
const AROUND_FULL: f32 = 8.;
const NUDGE: f32 = 48.;
const PAN_FROM: f32 = 4.;
const CLICK_WAIT: std::time::Duration = std::time::Duration::from_millis(280);
const CLOSEST: f32 = 4.;
const STEPS: [f32; 13] = [0.1, 0.25, 0.33, 0.5, 0.67, 0.75, 1., 1.25, 1.5, 2., 2.5, 3., CLOSEST];

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Spot {
    id: u64,
    path: String,
    x: f32,
    y: f32,
    text: String,
}

struct Open {
    task: String,
    pictures: Vec<String>,
    at: usize,
    zoom: Option<f32>,
    full: bool,
}

#[derive(Clone, Copy, Default)]
struct Seen {
    shape: (f32, f32),
    fitted: f32,
    scale: f32,
    pad: f32,
}

struct Pan {
    from: Point<Pixels>,
    offset: Point<Pixels>,
    moved: bool,
}

pub(crate) struct Slide {
    from: Option<String>,
    way: f32,
    along: Spring,
}

impl Slide {
    fn begin(&mut self, from: String, way: f32) {
        self.from = Some(from);
        self.way = way;
        self.along = Spring::unit(0.);
        self.along.to(1., PANEL);
    }

    fn stop(&mut self) {
        self.from = None;
        self.along.snap(1.);
    }

    pub(crate) fn is_moving(&self) -> bool {
        self.from.is_some()
    }

    pub(crate) fn step(&mut self, dt: f32, reduced: bool) -> bool {
        if self.from.is_none() {
            return false;
        }
        let still = self.along.step(dt, reduced);
        if !still {
            self.from = None;
        }
        still
    }

    pub(crate) fn leaving(&self) -> Option<(&str, f32, f32)> {
        let left = 1. - self.along.value().clamp(0., 1.);
        self.from.as_deref().map(|f| (f, self.way * left, self.way * (left - 1.)))
    }
}

struct Writing {
    path: String,
    x: f32,
    y: f32,
    id: Option<u64>,
}

pub(crate) struct Viewer {
    open: Option<Open>,
    spots: BTreeMap<String, Vec<Spot>>,
    sent: Option<(String, Vec<Spot>)>,
    writing: Option<Writing>,
    pub(crate) input: Entity<TextareaState>,
    focus: FocusHandle,
    refocus: bool,
    shown: Rc<Cell<Bounds<Pixels>>>,
    pub(crate) page_w: Rc<Cell<f32>>,
    pub(crate) slide: Slide,
    room: gpui_kit::ScrollHandle,
    strips: [gpui_kit::ScrollHandle; 2],
    seen: Cell<Seen>,
    pan: Option<Pan>,
    clicks: u64,
    pub(crate) page_focus: FocusHandle,
    page_wants: bool,
    pub(crate) page_shows: Cell<bool>,
}

fn across(x: f32) -> &'static str {
    match x {
        x if x < 0.34 => "left",
        x if x < 0.67 => "middle",
        _ => "right",
    }
}

fn place(x: f32, y: f32) -> String {
    let down = match y {
        y if y < 0.34 => "top",
        y if y < 0.67 => "middle",
        _ => "bottom",
    };
    if down == "middle" && across(x) == "middle" { "in the middle".to_owned() } else { format!("{down} {}", across(x)) }
}

fn named(path: &str) -> String {
    match picture_of(path) {
        (name, Some(wide)) => format!("“{name}”, {wide} wide"),
        (name, None) => format!("“{name}”"),
    }
}

pub(crate) fn reference(path: &str) -> String {
    format!("{}: {path}", named(path))
}

fn as_changes(spots: &[Spot]) -> String {
    let one = |s: &Spot| format!("{} (on {}, {}: {:.0}% across, {:.0}% down. Picture: {})", s.text.trim(), named(&s.path), place(s.x, s.y), s.x * 100., s.y * 100., s.path);
    match spots {
        [s] => one(s),
        many => many.iter().enumerate().map(|(i, s)| format!("{}. {}", i + 1, one(s))).collect::<Vec<_>>().join("\n"),
    }
}

pub(crate) fn fit(shape: (u32, u32), room: (f32, f32)) -> (f32, f32) {
    let (w, h) = (shape.0.max(1) as f32, shape.1.max(1) as f32);
    let by = (room.0 / w).min(room.1 / h).clamp(0.01, 1.);
    (w * by, h * by)
}

pub(crate) fn along(pictures: &[String], at: usize, by: isize) -> usize {
    let screens = screens_of(pictures);
    let (name, wide) = picture_of(&pictures[at]);
    let here = screens.iter().position(|i| picture_of(&pictures[*i]).0 == name).unwrap_or(0);
    let to = (here as isize + by).rem_euclid(screens.len().max(1) as isize) as usize;
    let next = screens.get(to).copied().unwrap_or(0);
    let called = picture_of(&pictures[next]).0;
    pictures.iter().position(|p| picture_of(p) == (called.clone(), wide)).unwrap_or(next)
}

pub(crate) fn count_of(pictures: &[String], at: usize) -> Option<String> {
    let screens = screens_of(pictures);
    let name = picture_of(&pictures[at]).0;
    let nth = screens.iter().position(|i| picture_of(&pictures[*i]).0 == name)? + 1;
    (screens.len() > 1).then(|| format!("{nth} of {}", screens.len()))
}

fn way(from: usize, to: usize) -> f32 {
    if to < from { -1. } else { 1. }
}

fn stepped(scale: f32, fitted: f32, closer: bool) -> Option<f32> {
    let next = if closer { STEPS.iter().copied().find(|s| *s > scale * 1.01).unwrap_or(CLOSEST) } else { STEPS.iter().rev().copied().find(|s| *s < scale * 0.99).unwrap_or(0.) };
    zoomed(next, fitted)
}

fn zoomed(to: f32, fitted: f32) -> Option<f32> {
    (to > fitted * 1.001).then(|| to.min(CLOSEST.max(fitted)))
}

fn held(at: f32, offset: f32, view: f32, was: f32, now: f32, pad: f32) -> f32 {
    let whole = |img: f32| (img + pad * 2.).max(view);
    let start = |img: f32| (whole(img) - img) / 2.;
    let on = (at - offset - start(was)) / was.max(1.);
    (at - start(now) - on * now).clamp(view - whole(now), 0.)
}

pub(crate) fn turn(p: &Palette, id: &'static str, next: bool) -> gpui_kit::base::test_support::Observed<Stateful<Div>> {
    let (glyph, name) = if next { ("chevron-right", "Next picture") } else { ("chevron-left", "Previous picture") };
    super::cards::icon_button(p, id.to_owned(), glyph)
        .aria_label(name)
        .bg(p.raised)
        .border_1()
        .border_color(p.separator)
        .shadow_sm()
        .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(name).build(w, cx))
}

impl Viewer {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Shell>) -> Self {
        Self {
            open: None,
            spots: BTreeMap::new(),
            sent: None,
            writing: None,
            input: cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 8).submit_on_enter(true).placeholder("What should change")),
            focus: cx.focus_handle(),
            refocus: false,
            shown: Default::default(),
            page_w: Default::default(),
            slide: Slide { from: None, way: 1., along: Spring::unit(1.) },
            room: Default::default(),
            strips: Default::default(),
            seen: Default::default(),
            pan: None,
            clicks: 0,
            page_focus: cx.focus_handle(),
            page_wants: false,
            page_shows: Default::default(),
        }
    }

    pub(crate) fn showing(&self) -> bool {
        self.open.is_some()
    }

    pub(crate) fn of(&self, task: &str) -> &[Spot] {
        self.spots.get(task).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn all(&self) -> BTreeMap<String, Vec<Spot>> {
        self.spots.iter().filter(|(_, s)| !s.is_empty()).map(|(id, s)| (id.clone(), s.clone())).collect()
    }

    pub(crate) fn put_back(&mut self, spots: BTreeMap<String, Vec<Spot>>) {
        self.spots.extend(spots);
    }

    fn next(&self) -> u64 {
        self.spots.values().flatten().map(|s| s.id + 1).max().unwrap_or(1)
    }

    pub(crate) fn take_focus(&mut self, window: &mut Window, cx: &mut App) {
        if std::mem::take(&mut self.refocus) && self.open.is_some() {
            window.focus(&self.focus, cx);
        }
        if self.page_wants && self.page_shows.get() && self.open.is_none() {
            self.page_wants = false;
            window.focus(&self.page_focus, cx);
        }
    }

    pub(crate) fn leave_page(&mut self) {
        self.page_shows.set(false);
        self.page_wants = true;
        self.slide.stop();
    }

    pub(crate) fn strip_shows(&self, id: &str, pictures: &[String], at: usize) {
        let name = picture_of(&pictures[at]).0;
        if let Some(i) = screens_of(pictures).iter().position(|i| picture_of(&pictures[*i]).0 == name) {
            self.strips[usize::from(id == "viewer")].scroll_to_item(i);
        }
    }

    fn fit_again(&mut self) {
        if let Some(o) = self.open.as_mut() {
            o.zoom = None;
        }
        self.pan = None;
        self.room.set_offset(Point::default());
    }

    fn zoom_to(&mut self, to: Option<f32>, at: Option<Point<Pixels>>) {
        let seen = self.seen.get();
        let b = self.room.bounds();
        let now = to.unwrap_or(seen.fitted);
        let at = at.map_or_else(|| point(b.size.width / 2., b.size.height / 2.), |at| at - b.origin);
        let off = self.room.offset();
        let one = |at: Pixels, off: Pixels, view: Pixels, len: f32| px(held(f32::from(at), f32::from(off), f32::from(view), len * seen.scale, len * now, seen.pad));
        self.room.set_offset(point(one(at.x, off.x, b.size.width, seen.shape.0), one(at.y, off.y, b.size.height, seen.shape.1)));
        self.seen.set(Seen { scale: now, ..seen });
        if let Some(o) = self.open.as_mut() {
            o.zoom = to;
        }
    }
}

fn can_change(t: &Task) -> bool {
    !t.state.finished() || (t.state == TaskState::Landed && t.landed.is_none() && t.pr.is_some())
}

impl Shell {
    pub(crate) fn open_viewer(&mut self, task: String, pictures: Vec<String>, at: usize, cx: &mut Context<Self>) {
        let pictures: Vec<String> = pictures.into_iter().filter(|p| !self.shots_gone.contains(p)).collect();
        if pictures.is_empty() {
            return;
        }
        self.viewer.open = Some(Open { task, at: at.min(pictures.len() - 1), pictures, zoom: None, full: false });
        self.viewer.writing = None;
        self.viewer.refocus = true;
        self.viewer.slide.stop();
        self.viewer.fit_again();
        if let Some(o) = self.viewer.open.as_ref() {
            self.viewer.strip_shows("viewer", &o.pictures, o.at);
        }
        cx.notify();
    }

    pub(crate) fn fill_viewer(&mut self, full: bool, cx: &mut Context<Self>) {
        if let Some(o) = self.viewer.open.as_mut() {
            o.full = full;
        }
        self.viewer.fit_again();
        self.viewer.refocus = true;
        cx.notify();
    }

    fn viewer_full(&self) -> bool {
        self.viewer.open.as_ref().is_some_and(|o| o.full)
    }

    pub(crate) fn zoom_step(&mut self, closer: bool, at: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let seen = self.viewer.seen.get();
        self.viewer.zoom_to(stepped(seen.scale, seen.fitted, closer), at);
        cx.notify();
    }

    fn zoom_by(&mut self, by: f32, at: Point<Pixels>, cx: &mut Context<Self>) {
        let seen = self.viewer.seen.get();
        self.viewer.zoom_to(zoomed(seen.scale * by, seen.fitted), Some(at));
        cx.notify();
    }

    pub(crate) fn zoom_fit(&mut self, cx: &mut Context<Self>) {
        self.viewer.fit_again();
        cx.notify();
    }

    fn zoom_toggle(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let seen = self.viewer.seen.get();
        let to = if self.viewer.open.as_ref().is_some_and(|o| o.zoom.is_some()) { None } else { zoomed(1., seen.fitted).or(Some(2.)) };
        self.viewer.zoom_to(to, Some(at));
        cx.notify();
    }

    fn picture_clicked(&mut self, ev: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.viewer.clicks += 1;
        if self.viewer.pan.take().is_some_and(|p| p.moved) {
            return;
        }
        if ev.click_count() > 1 {
            if self.viewer.writing.as_ref().is_some_and(|w| w.id.is_none()) && self.viewer.input.read(cx).value().trim().is_empty() {
                self.stop_spot(window, cx);
            }
            if ev.click_count() == 2 {
                self.zoom_toggle(ev.position(), cx);
            }
            return;
        }
        let b = self.viewer.shown.get();
        let at = ev.position() - b.origin;
        let (x, y) = (f32::from(at.x) / f32::from(b.size.width).max(1.), f32::from(at.y) / f32::from(b.size.height).max(1.));
        if !self.viewer_full() {
            return self.mark_spot(x, y, window, cx);
        }
        let click = self.viewer.clicks;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(CLICK_WAIT).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.viewer.clicks == click && this.viewer_full() {
                    this.mark_spot(x, y, window, cx);
                }
            });
        })
        .detach();
    }

    fn pan_starts(&mut self, at: Point<Pixels>) {
        let zoomed = self.viewer.open.as_ref().is_some_and(|o| o.zoom.is_some());
        self.viewer.pan = zoomed.then(|| Pan { from: at, offset: self.viewer.room.offset(), moved: false });
    }

    fn pan_moves(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(pan) = self.viewer.pan.as_mut() else { return };
        let by = at - pan.from;
        pan.moved |= f32::from(by.x).hypot(f32::from(by.y)) > PAN_FROM;
        if pan.moved {
            let (max, to) = (self.viewer.room.max_offset(), pan.offset + by);
            self.viewer.room.set_offset(point(to.x.clamp(-max.x, px(0.)), to.y.clamp(-max.y, px(0.))));
            cx.notify();
        }
    }

    pub(crate) fn turn_page(&mut self, pictures: &[String], from: usize, to: usize, way: f32, cx: &mut Context<Self>) {
        self.stage_shot = Some(to);
        if from != to {
            self.viewer.slide.begin(pictures[from].clone(), way);
            self.viewer.strip_shows("stage", pictures, to);
        }
        cx.notify();
    }

    pub(crate) fn viewer_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.viewer.writing.is_some() {
            self.stop_spot(window, cx);
        } else if self.viewer_full() {
            self.fill_viewer(false, cx);
        } else {
            self.close_viewer(cx);
        }
    }

    fn close_viewer(&mut self, cx: &mut Context<Self>) {
        if let Some(o) = self.viewer.open.take()
            && let Focus::Task(t) = self.stage_focus()
            && t.id == o.task
        {
            self.stage_shot = Some(o.at);
            self.viewer.page_wants = true;
        }
        self.viewer.slide.stop();
        cx.notify();
    }

    fn show_picture(&mut self, at: usize, turned: Option<f32>, window: &mut Window, cx: &mut Context<Self>) {
        self.keep_spot(window, cx);
        self.viewer.clicks += 1;
        let Some(o) = self.viewer.open.as_mut() else { return };
        let was = std::mem::replace(&mut o.at, at.min(o.pictures.len().saturating_sub(1)));
        let (from, to) = (o.pictures[was].clone(), o.at);
        if was != to {
            self.viewer.slide.begin(from, turned.unwrap_or_else(|| way(was, to)));
            self.viewer.fit_again();
        }
        if let Some(o) = self.viewer.open.as_ref() {
            self.viewer.strip_shows("viewer", &o.pictures, to);
        }
        cx.notify();
    }

    pub(crate) fn step_picture(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(to) = self.viewer.open.as_ref().map(|o| along(&o.pictures, o.at, by)) else { return };
        self.show_picture(to, Some(by as f32), window, cx);
    }

    pub(crate) fn copy_picture(&mut self, path: &str, cx: &mut Context<Self>) {
        if let Some(image) = self.shots.get(path).cloned().flatten() {
            cx.write_to_clipboard(ClipboardItem::new_image(&image));
        }
    }

    pub(crate) fn copy_shown(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = self.viewer.open.as_ref().map(|o| o.pictures[o.at].clone()) {
            self.copy_picture(&path, cx);
        }
    }

    pub(crate) fn mark_spot(&mut self, x: f32, y: f32, window: &mut Window, cx: &mut Context<Self>) {
        self.keep_spot(window, cx);
        let Some(o) = self.viewer.open.as_mut() else { return };
        o.full = false;
        self.viewer.writing = Some(Writing { path: o.pictures[o.at].clone(), x: x.clamp(0., 1.), y: y.clamp(0., 1.), id: None });
        self.viewer.input.update(cx, |s, cx| {
            s.set_value("", window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    fn edit_spot(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.keep_spot(window, cx);
        let Some((task, pictures)) = self.viewer.open.as_ref().map(|o| (o.task.clone(), o.pictures.clone())) else { return };
        let Some(s) = self.viewer.of(&task).iter().find(|s| s.id == id).cloned() else { return };
        if let Some(at) = pictures.iter().position(|p| *p == s.path)
            && let Some(o) = self.viewer.open.as_mut()
        {
            o.full = false;
            if std::mem::replace(&mut o.at, at) != at {
                self.viewer.slide.stop();
                self.viewer.fit_again();
            }
        }
        self.viewer.writing = Some(Writing { path: s.path, x: s.x, y: s.y, id: Some(id) });
        self.viewer.input.update(cx, |i, cx| {
            i.set_value(s.text, window, cx);
            i.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn keep_spot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = self.viewer.writing.take() else { return };
        let text = self.viewer.input.read(cx).value().trim().to_owned();
        self.viewer.input.update(cx, |s, cx| s.set_value("", window, cx));
        self.viewer.refocus = true;
        let next = self.viewer.next();
        let Some(task) = self.viewer.open.as_ref().map(|o| o.task.clone()) else { return };
        let kept = self.viewer.spots.entry(task).or_default();
        match (w.id, text.is_empty()) {
            (Some(id), true) => kept.retain(|s| s.id != id),
            (Some(id), false) => {
                if let Some(s) = kept.iter_mut().find(|s| s.id == id) {
                    s.text = text;
                }
            }
            (None, true) => {}
            (None, false) => kept.push(Spot { id: next, path: w.path, x: w.x, y: w.y, text }),
        }
        self.save_unsent_soon(cx);
        cx.notify();
    }

    fn stop_spot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.viewer.writing = None;
        self.viewer.refocus = true;
        self.viewer.input.update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    fn drop_spot(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(task) = self.viewer.open.as_ref().map(|o| o.task.clone()) else { return };
        if let Some(kept) = self.viewer.spots.get_mut(&task) {
            kept.retain(|s| s.id != id);
        }
        self.save_unsent_soon(cx);
        cx.notify();
    }

    pub(crate) fn send_spots(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.keep_spot(window, cx);
        let Some(id) = self.viewer.open.as_ref().map(|o| o.task.clone()) else { return };
        let Some(spots) = self.viewer.spots.remove(&id).filter(|s| !s.is_empty()) else { return };
        let text = as_changes(&spots);
        let from = id.clone();
        self.close_viewer(cx);
        let find = |id: &str| self.tasks.iter().find(|t| t.id == id);
        let to = find(&id).filter(|t| !can_change(t)).and_then(|t| find(t.parent.as_deref()?)).filter(|g| can_change(g)).map_or(id, |g| g.id.clone());
        match find(&to).map(|t| (can_change(t), t.title.clone())) {
            Some((false, title)) => {
                self.ask_foreman(format!("“{title}” ({to}) is finished, and I want this changed:\n\n{text}"));
                self.stage_pick_now(Some("talk".into()));
            }
            _ => {
                self.viewer.sent = Some((from, spots));
                self.act_task(&to, TaskAct::Change { text }, cx);
            }
        }
        self.save_unsent_soon(cx);
        cx.notify();
    }

    pub(crate) fn spots_answered(&mut self, took: bool) {
        if let Some((id, spots)) = self.viewer.sent.take().filter(|_| !took) {
            self.viewer.spots.entry(id).or_default().extend(spots);
        }
    }

    pub(crate) fn picture_sizes(&self, id: &'static str, pictures: &[String], at: usize, pick: impl Fn(&mut Self, usize, &mut Window, &mut Context<Self>) + Clone + 'static, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette.get();
        let (screen, wide) = picture_of(&pictures[at]);
        let mut sizes: Vec<(usize, u32)> = pictures.iter().enumerate().filter_map(|(i, s)| picture_of(s).1.map(|w| (i, w))).filter(|(i, _)| picture_of(&pictures[*i]).0 == screen).collect();
        if sizes.len() < 2 {
            return None;
        }
        sizes.sort_by_key(|(_, w)| std::cmp::Reverse(*w));
        Some(
            theme::tray(&p)
                .children(sizes.into_iter().map(|(i, w)| {
                    let pick = pick.clone();
                    theme::segment(&p, format!("{id}-size-{i}"), w.to_string(), wide == Some(w))
                        .font_features(theme::tabular())
                        .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(format!("In a window {w} wide")).build(window, cx))
                        .on_click(cx.listener(move |this, _, window, cx| pick(this, i, window, cx)))
                        .test_support()
                }))
                .into_any_element(),
        )
    }

    pub(crate) fn picture_strip(&self, id: &'static str, task: Option<&str>, pictures: &[String], at: usize, pick: impl Fn(&mut Self, usize, &mut Window, &mut Context<Self>) + Clone + 'static, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette.get();
        let screens = screens_of(pictures);
        if screens.len() < 2 {
            return None;
        }
        let screen = picture_of(&pictures[at]).0;
        let spots = task.map_or(&[][..], |t| self.viewer.of(t));
        let mut strip = h_flex().id(SharedString::from(format!("{id}-strip"))).test_support().w_full().gap(theme::z(6.)).items_start().overflow_x_scroll().track_scroll(&self.viewer.strips[usize::from(id == "viewer")]);
        for i in screens {
            let path = &pictures[i];
            let called = picture_of(path).0;
            let on = called == screen;
            let marked = spots.iter().filter(|s| picture_of(&s.path).0 == called).count();
            let (pick, name) = (pick.clone(), called.clone());
            strip = strip.child(
                div()
                    .id(SharedString::from(format!("{id}-thumb-{i}")))
                    .test_support()
                    .aria_label(SharedString::from(called))
                    .aria_selected(on)
                    .relative()
                    .flex_1()
                    .min_w(theme::z(THUMB_LEAST))
                    .max_w(theme::z(THUMB_MOST))
                    .h(theme::z(44.))
                    .rounded(theme::z(theme::R_TILE))
                    .overflow_hidden()
                    .bg(p.fill)
                    .border_2()
                    .border_color(if on { p.accent } else { p.separator })
                    .cursor_pointer()
                    .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(name.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, window, cx| pick(this, i, window, cx)))
                    .when_some(self.shot_src(path), |d, src| d.child(img(src).size_full().object_fit(ObjectFit::Cover)))
                    .when(marked > 0, |d| d.child(div().absolute().right(theme::z(3.)).top(theme::z(3.)).child(pin(&p, marked.to_string(), false).size(theme::z(16.)).text_size(theme::z(10.))))),
            );
        }
        Some(strip.into_any_element())
    }

    pub(crate) fn viewer_layer(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let o = self.viewer.open.as_ref()?;
        let p = self.palette.get();
        let path = o.pictures[o.at].clone();
        let shape = self.shot_shape(&path).unwrap_or((1440, 900));
        let screens = screens_of(&o.pictures);
        let screen = picture_of(&path).0;
        let view = window.viewport_size();
        let z = |v: f32| f32::from(theme::z(v));
        let (side_w, around) = if o.full { (0., AROUND_FULL) } else { (SIDE_W, AROUND) };
        let strip_h = if screens.len() > 1 && !o.full { STRIP_H } else { around };
        let room = (f32::from(view.width) - z(side_w + around * 2.), f32::from(view.height) - z(BAR_H + strip_h + around));
        let whole = (shape.0 as f32, shape.1 as f32);
        let fitted = fit(shape, room).0 / whole.0.max(1.);
        let scale = o.zoom.map_or(fitted, |s| s.max(fitted));
        self.viewer.seen.set(Seen { shape: whole, fitted, scale, pad: z(around) });
        let (w, h) = (whole.0 * scale, whole.1 * scale);
        let coming = self.viewer.slide.leaving().map(|(_, off, _)| off);
        let spots = self.viewer.of(&o.task);
        let total = spots.len();
        let writing = self.viewer.writing.as_ref();
        let number = |s: &Spot| (spots.iter().position(|x| x.id == s.id).unwrap_or(0) + 1).to_string();
        let shown = self.viewer.shown.clone();
        let measure = canvas(move |b, _, _| shown.set(b), |_, _, _, _| {}).absolute().inset_0();
        let at_spot = |x: f32, y: f32| div().absolute().left(px(w * x - z(PIN) / 2.)).top(px(h * y - z(PIN) / 2.));
        let picture = div()
            .id("viewer-picture")
            .test_support()
            .relative()
            .flex_shrink_0()
            .w(px(w))
            .h(px(h))
            .bg(p.window)
            .shadow_lg()
            .cursor(gpui_kit::CursorStyle::Crosshair)
            .child(measure)
            .when(self.shot_src(&path).is_none(), |d| d.flex().items_center().justify_center().set(Type::Body).text_color(p.secondary).child("Loading…"))
            .when_some(self.shot_src(&path), |d, src| d.child(div().absolute().inset_0().child(img(src).size_full().object_fit(ObjectFit::Contain))))
            .on_click(cx.listener(|this, ev: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.picture_clicked(ev, window, cx);
            }))
            .when_some(coming, |d, off| d.left(px(off * z(NUDGE))).opacity(1. - off.abs()))
            .children(spots.iter().filter(|s| s.path == path).map(|s| {
                let id = s.id;
                let on = writing.is_some_and(|w| w.id == Some(id));
                at_spot(s.x, s.y).child(pin(&p, number(s), on).id(SharedString::from(format!("viewer-pin-{id}"))).test_support().cursor_pointer().on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.edit_spot(id, window, cx);
                })))
            }))
            .children(writing.filter(|w| w.id.is_none() && w.path == path).map(|w| at_spot(w.x, w.y).child(pin(&p, (total + 1).to_string(), true))));
        let icon = |id: &str, icon: &str, name: &'static str| super::cards::icon_button(&p, id.to_owned(), icon).aria_label(name).tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(name).build(w, cx));
        let tight = f32::from(view.width) - z(side_w) < z(BAR_WIDE);
        let tool = |id: &'static str, glyph: &str, name: &'static str| if tight { icon(id, glyph, name) } else { theme::button(&p, id, name, None, theme::ButtonKind::Ghost).test_support() };
        let refer = reference(&path);
        let copied = path.clone();
        let bar = h_flex()
            .w_full()
            .h(theme::z(BAR_H))
            .flex_shrink_0()
            .pl(theme::z(AROUND))
            .pr(theme::z(12.))
            .gap(theme::z(10.))
            .items_center()
            .child(div().min_w_0().truncate().set(Type::Headline).text_color(p.label).child(screen))
            .when_some(count_of(&o.pictures, o.at), |d, count| {
                d.when(f32::from(view.width) - z(side_w) >= z(BAR_COUNTS), |d| d.child(div().flex_shrink_0().set(Type::Body).font_features(theme::tabular()).text_color(p.secondary).child(count)))
                    .child(h_flex().flex_shrink_0().child(icon("viewer-before", "chevron-left", "Previous picture").on_click(cx.listener(|this, _, window, cx| this.step_picture(-1, window, cx)))).child(icon("viewer-next", "chevron-right", "Next picture").on_click(cx.listener(|this, _, window, cx| this.step_picture(1, window, cx)))))
            })
            .child(div().flex_1())
            .children(self.picture_sizes("viewer", &o.pictures, o.at, |this, i, window, cx| this.show_picture(i, None, window, cx), cx))
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .child(icon("viewer-farther", "zoom-out", "Zoom out").on_click(cx.listener(|this, _, _, cx| this.zoom_step(false, None, cx))))
                    .child(theme::button(&p, "viewer-fit", format!("{:.0}%", scale * 100.), None, theme::ButtonKind::Ghost).w(theme::z(52.)).px_0().font_features(theme::tabular()).tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new("Fit").build(w, cx)).on_click(cx.listener(|this, _, _, cx| this.zoom_fit(cx))).test_support())
                    .child(icon("viewer-closer", "zoom-in", "Zoom in").on_click(cx.listener(|this, _, _, cx| this.zoom_step(true, None, cx)))),
            )
            .child(tool("viewer-copy", "copy", "Copy picture").on_click(cx.listener(move |this, _, _, cx| this.copy_picture(&copied, cx))))
            .child(tool("viewer-copy-reference", "link", "Copy reference").on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(refer.clone()))));
        let full = o.full;
        let bar = bar.child(icon("viewer-fill", if full { "minimize-2" } else { "maximize-2" }, if full { "Minimize" } else { "Maximize" }).on_click(cx.listener(move |this, _, window, cx| {
            this.keep_spot(window, cx);
            this.fill_viewer(!full, cx);
        })));
        let close = icon("viewer-close", "x", "Close").on_click(cx.listener(|this, _, window, cx| {
            this.keep_spot(window, cx);
            this.close_viewer(cx);
        }));
        let (bar, close) = if full { (bar.child(close), None) } else { (bar, Some(close)) };
        let pad = z(around) * 2.;
        let stage = div().id("viewer-room").test_support().flex_1().min_h_0().w_full().overflow_scroll().track_scroll(&self.viewer.room).child(
            div()
                .id("viewer-ground")
                .min_w_full()
                .min_h_full()
                .flex()
                .items_center()
                .justify_center()
                .when(o.zoom.is_some(), |d| d.w(px(w + pad)).h(px(h + pad)))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, _| this.pan_starts(ev.position)))
                .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                    if ev.pressed_button == Some(MouseButton::Left) {
                        this.pan_moves(ev.position, cx);
                    }
                }))
                .on_pinch(cx.listener(|this, ev: &gpui_kit::PinchEvent, _, cx| {
                    cx.stop_propagation();
                    this.zoom_by((1. + ev.delta).clamp(0.5, 2.), ev.position, cx);
                }))
                .on_scroll(cx.listener(|this, ev: &gpui_kit::ScrollEvent, window, cx| {
                    if ev.modifiers.platform {
                        cx.stop_propagation();
                        let by = f32::from(ev.delta.pixel_delta(window.line_height()).y);
                        this.zoom_by((by / 200.).clamp(-0.5, 0.5).exp(), ev.position, cx);
                    }
                }))
                .child(picture),
        );
        let strip = self.picture_strip("viewer", Some(&o.task), &o.pictures, o.at, |this, i, window, cx| this.show_picture(i, None, window, cx), cx);
        let mut notes = v_flex().id("viewer-notes").flex_1().min_h_0().w_full().overflow_y_scroll().px(theme::z(16.)).pb(theme::z(16.)).gap(theme::z(4.));
        for s in spots {
            notes = notes.child(if writing.is_some_and(|w| w.id == Some(s.id)) { self.writing_spot(number(s), true, cx) } else { self.spot_row(s, number(s), cx) });
        }
        if writing.is_some_and(|w| w.id.is_none()) {
            notes = notes.child(self.writing_spot((total + 1).to_string(), false, cx));
        }
        if total == 0 && writing.is_none() {
            notes = notes.child(div().set(Type::Body).text_color(p.secondary).child("Click the picture where something should change"));
        }
        let unsent = total + usize::from(writing.is_some_and(|w| w.id.is_none()) && !self.viewer.input.read(cx).value().trim().is_empty());
        let send = match unsent {
            0 | 1 => "Send change".to_owned(),
            n => format!("Send {n} changes"),
        };
        let side = v_flex()
            .id("viewer-side")
            .w(theme::z(SIDE_W))
            .flex_shrink_0()
            .h_full()
            .bg(p.window)
            .border_l_1()
            .border_color(p.separator)
            .child(h_flex().h(theme::z(BAR_H)).flex_shrink_0().pl(theme::z(16.)).pr(theme::z(10.)).items_center().child(div().flex_1().set(Type::Headline).text_color(p.label).child("Changes")).children(close))
            .child(notes)
            .child(div().flex_shrink_0().p(theme::z(16.)).border_t_1().border_color(p.separator).child(theme::button(&p, "viewer-send", send, None, theme::when(unsent > 0, theme::ButtonKind::Primary)).w_full().test_support().on_click(cx.listener(|this, _, window, cx| this.send_spots(window, cx)))));
        Some(
            h_flex()
                .id("viewer")
                .test_support()
                .aria_label("Picture")
                .absolute()
                .inset_0()
                .occlude()
                .items_stretch()
                .bg(theme::solid(p.sidebar))
                .track_focus(&self.viewer.focus)
                .key_context("Viewer")
                .on_action(cx.listener(|this, _: &crate::ViewerBack, window, cx| this.viewer_back(window, cx)))
                .on_action(cx.listener(|this, _: &crate::ViewerPrevious, window, cx| this.step_picture(-1, window, cx)))
                .on_action(cx.listener(|this, _: &crate::ViewerNext, window, cx| this.step_picture(1, window, cx)))
                .on_action(cx.listener(|this, _: &crate::ViewerCopy, _, cx| this.copy_shown(cx)))
                .on_action(cx.listener(|this, _: &crate::ViewerCloser, _, cx| this.zoom_step(true, None, cx)))
                .on_action(cx.listener(|this, _: &crate::ViewerFarther, _, cx| this.zoom_step(false, None, cx)))
                .on_action(cx.listener(|this, _: &crate::ViewerFit, _, cx| this.zoom_fit(cx)))
                .on_action(cx.listener(|this, _: &crate::ViewerFill, window, cx| {
                    this.keep_spot(window, cx);
                    this.fill_viewer(!this.viewer_full(), cx);
                }))
                .child(v_flex().flex_1().min_w_0().h_full().child(div().w_full().pl(px(LIGHTS_W)).child(bar)).child(stage).child(div().w_full().flex_shrink_0().h(theme::z(strip_h)).px(theme::z(AROUND)).pt(theme::z(14.)).children(strip.filter(|_| !full))))
                .children((!full).then_some(side))
                .into_any_element(),
        )
    }

    fn spot_row(&self, s: &Spot, number: String, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let id = s.id;
        h_flex()
            .id(SharedString::from(format!("viewer-note-{id}")))
            .test_support()
            .self_stretch()
            .items_start()
            .gap(theme::z(8.))
            .mx(theme::z(-8.))
            .p(theme::z(8.))
            .rounded(theme::z(theme::R_CONTROL))
            .cursor_pointer()
            .hover(|d| d.bg(p.hover))
            .on_click(cx.listener(move |this, _, window, cx| this.edit_spot(id, window, cx)))
            .child(pin(&p, number, false))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(theme::z(2.))
                    .child(div().w_full().set(Type::Body).line_height(theme::z(18.)).text_color(p.label).child(s.text.clone()))
                    .child(div().w_full().truncate().set(Type::Subheadline).text_color(p.secondary).child(picture_of(&s.path).0)),
            )
            .child(super::cards::icon_button(&p, format!("viewer-drop-{id}"), "trash").aria_label("Delete").on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.drop_spot(id, cx);
            })))
            .into_any_element()
    }

    fn writing_spot(&self, number: String, editing: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        h_flex()
            .id("viewer-writing")
            .test_support()
            .w_full()
            .items_start()
            .gap(theme::z(8.))
            .py(theme::z(8.))
            .child(pin(&p, number, true))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(theme::z(8.))
                    .child(div().w_full().rounded(theme::z(theme::R_CONTROL)).border_1().border_color(p.separator).bg(p.raised).text_size(theme::z(13.)).child(Textarea::new(&self.viewer.input).appearance(false).text_size(theme::z(13.))))
                    .child(
                        h_flex()
                            .w_full()
                            .justify_end()
                            .gap(theme::z(4.))
                            .child(theme::button(&p, "viewer-cancel", "Cancel", None, theme::ButtonKind::Ghost).test_support().on_click(cx.listener(|this, _, window, cx| this.stop_spot(window, cx))))
                            .child(theme::button(&p, "viewer-keep", if editing { "Save" } else { "Add" }, None, theme::ButtonKind::Secondary).test_support().on_click(cx.listener(|this, _, window, cx| this.keep_spot(window, cx)))),
                    ),
            )
            .into_any_element()
    }
}

fn pin(p: &Palette, number: String, on: bool) -> Div {
    let ink = if on { p.accent } else { theme::needs(p) };
    div()
        .size(theme::z(PIN))
        .flex_shrink_0()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(ink)
        .border_2()
        .border_color(gpui_kit::white())
        .shadow_sm()
        .text_size(theme::z(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .font_features(theme::tabular())
        .text_color(theme::best_ink(ink))
        .child(number)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn spot(path: &str, x: f32, y: f32, text: &str) -> Spot {
        Spot { id: 1, path: path.into(), x, y, text: text.into() }
    }

    #[test]
    fn a_change_says_what_first_then_where() {
        let one = spot("/s/ce79ca935844-after-stop@1440.png", 0.82, 0.12, " Hide UDP looks disabled ");
        assert_eq!(as_changes(std::slice::from_ref(&one)), "Hide UDP looks disabled (on “After stop”, 1440 wide, top right: 82% across, 12% down. Picture: /s/ce79ca935844-after-stop@1440.png)");
        let two = as_changes(&[one, spot("/s/home.png", 0.5, 0.5, "Too grey")]);
        assert!(two.starts_with("1. Hide UDP") && two.contains("\n2. Too grey (on “Home”, in the middle: 50% across"), "{two}");
        assert_eq!(reference("/s/home@1100.png"), "“Home”, 1100 wide: /s/home@1100.png");
    }

    #[test]
    fn a_picture_fits_its_room_and_never_grows_past_itself() {
        assert_eq!(fit((1440, 900), (720., 900.)), (720., 450.));
        assert_eq!(fit((1440, 900), (2000., 450.)), (720., 450.));
        assert_eq!(fit((400, 300), (2000., 2000.)), (400., 300.));
    }

    #[test]
    fn zooming_goes_by_steps_from_the_fit_up_and_back_to_it() {
        assert_eq!(stepped(0.6, 0.6, true), Some(0.67));
        assert_eq!(stepped(1., 0.6, true), Some(1.25));
        assert_eq!(stepped(4., 0.6, true), Some(4.));
        assert_eq!(stepped(0.75, 0.6, false), Some(0.67));
        assert_eq!(stepped(0.67, 0.6, false), None, "never smaller than the fit");
        assert_eq!(stepped(1., 1., false), None);
        assert_eq!(zoomed(0.2, 0.6), None);
        assert_eq!(zoomed(9., 0.6), Some(4.));
    }

    #[test]
    fn what_is_under_the_pointer_stays_there_while_zooming() {
        let (view, pad, len) = (800., 20., 1440.);
        let place = |on: f32, offset: f32, img: f32| offset + ((img + pad * 2.).max(view) - img) / 2. + on * img;
        let (mut offset, mut was) = (0., len * 0.5);
        for scale in [1., 2., 3., 1.5] {
            let at = 400.;
            let on = (at - offset - ((was + pad * 2.).max(view) - was) / 2.) / was;
            let now = len * scale;
            offset = held(at, offset, view, was, now, pad);
            assert!((place(on, offset, now) - at).abs() < 0.01, "at {scale}");
            was = now;
        }
        assert_eq!(held(400., offset, view, was, len * 0.5, pad), 0., "a picture that fits is centred");
        assert_eq!(held(0., 0., view, len * 0.5, len, pad), 0., "never past its edge");
        assert_eq!(held(view, 0., view, len * 0.5, len, pad), view - (len + pad * 2.));
    }

    #[test]
    fn stepping_goes_round_and_keeps_the_size_picked() {
        let all: Vec<String> = ["a@1100", "a@1440", "b@1100", "b@1440", "c@1440"].map(|n| format!("/s/{n}.png")).to_vec();
        assert_eq!((along(&all, 0, 1), along(&all, 1, 1)), (2, 3));
        assert_eq!(along(&all, 2, 1), 4, "the size it has when it has only one");
        assert_eq!((along(&all, 4, 1), along(&all, 1, -1)), (1, 4));
        assert_eq!(count_of(&all, 3).as_deref(), Some("2 of 3"));
        assert_eq!((along(&all[..1], 0, 1), count_of(&all[..2], 0)), (0, None));
    }

    #[test]
    fn a_turned_picture_slides_in_from_where_it_went_and_arrives_at_once_without_motion() {
        let mut slide = Slide { from: None, way: 1., along: Spring::unit(1.) };
        slide.begin("a".into(), -1.);
        assert_eq!(slide.leaving(), Some(("a", -1., 0.)));
        while slide.step(1. / 30., false) {}
        assert!(!slide.is_moving() && slide.leaving().is_none());
        slide.begin("a".into(), 1.);
        assert!(!slide.step(1. / 30., true) && slide.leaving().is_none());
    }
}
