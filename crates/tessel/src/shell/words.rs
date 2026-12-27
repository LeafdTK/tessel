use gpui_kit::base::{Theme, TextSelectionEvent, TextSelectionHandle, TextSelectionRegistration, TextSelectionRun};
use gpui_kit::{
    App, Bounds, Context, Element, ElementId, Entity, GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId, IntoElement, LayoutId, Pixels, Point, SharedString, StyledText, Subscription, Window, fill, point,
};
use std::ops::Range;

#[cfg(test)]
thread_local!(pub(crate) static SHOWN: std::cell::RefCell<Option<Range<usize>>> = const { std::cell::RefCell::new(None) });

pub(crate) struct Words {
    id: ElementId,
    text: SharedString,
    styled: StyledText,
}

pub(crate) struct Picked {
    handle: TextSelectionHandle,
    run: Option<TextSelectionRun>,
    _moves: Subscription,
}

impl Words {
    pub(crate) fn new(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Self {
        let text = text.into();
        Self { id: id.into(), styled: StyledText::new(text.clone()), text }
    }
}

impl Picked {
    fn new(cx: &mut Context<Self>) -> Self {
        let handle = TextSelectionHandle::new("", cx);
        let me = cx.weak_entity();
        let moves = handle.subscribe(
            move |event, cx| {
                if matches!(event, TextSelectionEvent::SelectionChanged(_)) {
                    let _ = me.update(cx, |_, cx| cx.notify());
                }
            },
            cx,
        );
        let me = cx.weak_entity();
        handle.copy_with(
            move |cx| {
                let Some((handle, run)) = me.upgrade().and_then(|me| me.read(cx).run.clone().map(|run| (me.read(cx).handle.clone(), run))) else { return String::new() };
                picked(&handle, &run, cx).map(|range| run.text()[range].to_owned()).unwrap_or_default()
            },
            cx,
        );
        Self { handle, run: None, _moves: moves }
    }
}

fn picked(handle: &TextSelectionHandle, run: &TextSelectionRun, cx: &mut App) -> Option<Range<usize>> {
    handle.update_runs(std::slice::from_ref(run), cx).ranges().first().cloned().flatten()
}

fn rows(start: Point<Pixels>, end: Point<Pixels>, all: Bounds<Pixels>, line: Pixels) -> Vec<Bounds<Pixels>> {
    if start.y == end.y {
        return vec![Bounds::from_corners(start, point(end.x, end.y + line))];
    }
    let below = start.y + line;
    let mut out = vec![Bounds::from_corners(start, point(all.right(), below))];
    if end.y > below {
        out.push(Bounds::from_corners(point(all.left(), below), point(all.right(), end.y)));
    }
    out.push(Bounds::from_corners(point(all.left(), end.y), point(end.x, end.y + line)));
    out
}

impl IntoElement for Words {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Words {
    type RequestLayoutState = Entity<Picked>;
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, id: Option<&GlobalElementId>, inspector: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, Entity<Picked>) {
        let held = window.use_keyed_state("picked", cx, |_, cx| Picked::new(cx));
        (self.styled.request_layout(id, inspector, window, cx).0, held)
    }

    fn prepaint(&mut self, id: Option<&GlobalElementId>, inspector: Option<&InspectorElementId>, bounds: Bounds<Pixels>, held: &mut Entity<Picked>, window: &mut Window, cx: &mut App) -> Hitbox {
        self.styled.prepaint(id, inspector, bounds, &mut (), window, cx);
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let handle = held.read(cx).handle.clone();
        let here = TextSelectionRegistration::new(hitbox.clone(), bounds).with_text_bounds(vec![bounds]).with_rendered_element(&handle, window, cx);
        handle.register(here, window, cx);
        hitbox
    }

    fn paint(&mut self, id: Option<&GlobalElementId>, inspector: Option<&InspectorElementId>, bounds: Bounds<Pixels>, held: &mut Entity<Picked>, _: &mut Hitbox, window: &mut Window, cx: &mut App) {
        let layout = self.styled.layout().clone();
        let run = TextSelectionRun::new(self.text.clone(), layout.clone(), bounds);
        let handle = held.read(cx).handle.clone();
        let range = picked(&handle, &run, cx);
        held.update(cx, |held, _| held.run = Some(run));
        #[cfg(test)]
        if range.is_some() {
            SHOWN.with(|s| s.replace(range.clone()));
        }
        let ends = range.and_then(|r| layout.position_for_index(r.start).zip(layout.position_for_index(r.end)));
        if let Some((start, end)) = ends {
            let ink = Theme::global(cx).tokens.colors.selection;
            for row in rows(start, end, layout.bounds(), layout.line_height()) {
                window.paint_quad(fill(row, ink));
            }
        }
        self.styled.paint(id, inspector, bounds, &mut (), &mut (), window, cx);
    }
}
