use crate::motion::{PANEL, SMOOTH, Springs, Ticker};
use gpui_kit::{AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement, LayoutId, ParentElement, Pixels, Point, Styled, Window, canvas, div, px};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Instant;

#[derive(Clone, Copy)]
struct Seat {
    at: Point<f32>,
    lane: usize,
}

struct Board {
    name: String,
    width: f32,
    origin: Point<Pixels>,
    seats: HashMap<String, Seat>,
    seen: HashSet<String>,
    across: Springs<String>,
    down: Springs<String>,
    changing: Springs<String>,
    ticker: Ticker,
    stepped: Option<Instant>,
}

#[derive(Clone)]
pub(crate) struct Glides(Rc<RefCell<Board>>);

impl Default for Glides {
    fn default() -> Self {
        Self(Rc::new(RefCell::new(Board { name: String::new(), width: 0., origin: Point::default(), seats: HashMap::new(), seen: HashSet::new(), across: Springs::points(), down: Springs::points(), changing: Springs::points(), ticker: Ticker::default(), stepped: None })))
    }
}

impl Board {
    fn still(&mut self) {
        self.seats.clear();
        self.across.clear();
        self.down.clear();
        self.changing.clear();
    }

    fn open(&mut self, name: &str, b: Bounds<Pixels>, now: Instant, reduced: bool) {
        let width = f32::from(b.size.width);
        if self.name != name || (self.width - width).abs() > 0.5 {
            self.still();
            self.name = name.to_owned();
            self.width = width;
        }
        self.origin = b.origin;
        let seen = std::mem::take(&mut self.seen);
        self.seats.retain(|k, _| seen.contains(k));
        if self.stepped == Some(now) {
            return;
        }
        self.stepped = Some(now);
        let dt = self.ticker.dt(now);
        let moving = self.across.step(dt, reduced) | self.down.step(dt, reduced) | self.changing.step(dt, reduced);
        if !moving {
            self.ticker.rest();
        }
    }

    fn place(&mut self, key: &str, lane: usize, b: Bounds<Pixels>, reduced: bool) -> (Point<Pixels>, bool) {
        self.seen.insert(key.to_owned());
        let at = Point { x: f32::from(b.origin.x - self.origin.x), y: f32::from(b.origin.y - self.origin.y) };
        if let Some(old) = self.seats.insert(key.to_owned(), Seat { at, lane }).filter(|_| !reduced) {
            let (dx, dy) = (old.at.x - at.x, old.at.y - at.y);
            let kind = if old.lane == lane { PANEL } else { SMOOTH };
            if dx.abs() > 0.5 {
                self.across.shift(key.to_owned(), dx, kind);
            }
            if dy.abs() > 0.5 {
                self.down.shift(key.to_owned(), dy, kind);
            }
            if old.lane != lane {
                let left = self.changing.value(&key.to_owned());
                self.changing.shift(key.to_owned(), 100. - left, SMOOTH);
            }
        }
        let key = key.to_owned();
        (Point { x: px(self.across.value(&key)), y: px(self.down.value(&key)) }, self.changing.value(&key) > 0.)
    }

    fn moving(&self) -> bool {
        self.across.is_moving() || self.down.is_moving() || self.changing.is_moving()
    }
}

impl Glides {
    pub(crate) fn board(&self, name: String) -> impl IntoElement + use<> {
        let me = self.0.clone();
        canvas(
            move |b, _, cx| {
                let now = cx.background_executor().now();
                me.borrow_mut().open(&name, b, now, cx.reduce_motion());
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }

    pub(crate) fn keep_going(&self) -> impl IntoElement + use<> {
        let me = self.0.clone();
        canvas(
            move |_, window, _| {
                if me.borrow().moving() {
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_0()
    }

    pub(crate) fn card(&self, key: String, lane: usize, child: impl IntoElement) -> Glide {
        Glide { board: self.clone(), key, lane, child: Some(div().w_full().child(child).into_any_element()), above: false }
    }

    #[cfg(test)]
    pub(crate) fn off_by(&self, key: &str) -> f32 {
        self.0.borrow().across.value(&key.to_owned())
    }
}

pub(crate) struct Glide {
    board: Glides,
    key: String,
    lane: usize,
    child: Option<AnyElement>,
    above: bool,
}

impl IntoElement for Glide {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for Glide {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        let id = match self.child.as_mut() {
            Some(c) => c.request_layout(window, cx),
            None => window.request_layout(Default::default(), [], cx),
        };
        (id, ())
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, b: Bounds<Pixels>, _: &mut (), window: &mut Window, cx: &mut App) {
        let (off, above) = self.board.0.borrow_mut().place(&self.key, self.lane, b, cx.reduce_motion());
        self.above = above;
        if above {
            if let Some(child) = self.child.take() {
                let mask = window.content_mask();
                let from = window.element_offset();
                window.defer_draw(child, from + off, 0, Some(mask));
            }
        } else if let Some(child) = self.child.as_mut() {
            window.with_element_offset(off, |window| child.prepaint(window, cx));
        }
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, _: Bounds<Pixels>, _: &mut (), _: &mut (), window: &mut Window, cx: &mut App) {
        if let Some(child) = self.child.as_mut() {
            child.paint(window, cx);
        }
    }
}
