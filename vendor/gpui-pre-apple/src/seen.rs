use gpui::{Bounds, ScaledPixels, Scene};
use std::cell::RefCell;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Mark {
    pub order: u32,
    pub at: Rect,
    pub clip: Rect,
    pub alpha: f32,
}

#[derive(Clone, Debug, Default)]
pub struct Seen {
    pub glyphs: Vec<Mark>,
    pub boxes: Vec<Mark>,
}

thread_local! {
    static SEEN: RefCell<Option<Seen>> = const { RefCell::new(None) };
}

pub fn watch() {
    SEEN.with(|s| *s.borrow_mut() = Some(Seen::default()));
}

pub fn take() -> Seen {
    SEEN.with(|s| s.borrow_mut().take()).unwrap_or_default()
}

fn rect(b: &Bounds<ScaledPixels>) -> Rect {
    Rect { x: b.origin.x.0, y: b.origin.y.0, w: b.size.width.0, h: b.size.height.0 }
}

pub(crate) fn note(scene: &Scene) {
    SEEN.with(|s| {
        let mut s = s.borrow_mut();
        let Some(seen) = s.as_mut() else { return };
        seen.glyphs.clear();
        seen.boxes.clear();
        for g in &scene.monochrome_sprites {
            seen.glyphs.push(Mark { order: g.order, at: rect(&g.bounds), clip: rect(&g.content_mask.bounds), alpha: g.color.a });
        }
        for g in &scene.subpixel_sprites {
            seen.glyphs.push(Mark { order: g.order, at: rect(&g.bounds), clip: rect(&g.content_mask.bounds), alpha: g.color.a });
        }
        for q in &scene.quads {
            let alpha = q.background.as_solid().map_or(1.0, |c| c.a);
            seen.boxes.push(Mark { order: q.order, at: rect(&q.bounds), clip: rect(&q.content_mask.bounds), alpha });
        }
    });
}
