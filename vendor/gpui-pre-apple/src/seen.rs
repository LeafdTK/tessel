use gpui::{AtlasTile, Bounds, FontId, GlyphId, Hsla, LineLayout, RenderGlyphParams, ScaledPixels, Scene};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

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
    pub look: u64,
}

#[derive(Clone, Debug)]
pub struct Letter {
    pub said: String,
    pub size: f32,
    pub mark: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Seen {
    pub glyphs: Vec<Mark>,
    pub boxes: Vec<Mark>,
    pub letters: Vec<Letter>,
}

#[derive(Default)]
struct Known {
    said: HashMap<(FontId, GlyphId), String>,
    tiles: HashMap<(u32, u32), (FontId, GlyphId, f32)>,
    lines: HashSet<String>,
}

static READING: AtomicBool = AtomicBool::new(false);

thread_local! {
    static SEEN: RefCell<Option<Seen>> = const { RefCell::new(None) };
    static KNOWN: RefCell<Known> = RefCell::default();
}

pub fn read() {
    READING.store(true, Ordering::Relaxed);
}

pub fn lines() -> Vec<String> {
    KNOWN.with(|k| k.borrow().lines.iter().cloned().collect())
}

pub fn watch() {
    SEEN.with(|s| *s.borrow_mut() = Some(Seen::default()));
}

pub fn take() -> Seen {
    SEEN.with(|s| s.borrow_mut().take()).unwrap_or_default()
}

pub(crate) fn laid(text: &str, line: &LineLayout) {
    if !READING.load(Ordering::Relaxed) || text.trim().is_empty() {
        return;
    }
    let mut starts: Vec<usize> = line.runs.iter().flat_map(|r| r.glyphs.iter().map(|g| g.index)).collect();
    starts.sort_unstable();
    starts.dedup();
    KNOWN.with(|k| {
        let mut k = k.borrow_mut();
        k.lines.insert(text.to_owned());
        for run in &line.runs {
            for g in &run.glyphs {
                let end = starts.get(starts.partition_point(|s| *s <= g.index)).copied().unwrap_or(text.len());
                if let Some(said) = text.get(g.index..end) {
                    k.said.entry((run.font_id, g.id)).or_insert_with(|| said.to_owned());
                }
            }
        }
    });
}

pub(crate) fn drawn(params: &RenderGlyphParams, tile: &AtlasTile) {
    if READING.load(Ordering::Relaxed) {
        KNOWN.with(|k| k.borrow_mut().tiles.insert((tile.texture_id.index, tile.tile_id.0), (params.font_id, params.glyph_id, f32::from(params.font_size))));
    }
}

fn rect(b: &Bounds<ScaledPixels>) -> Rect {
    Rect { x: b.origin.x.0, y: b.origin.y.0, w: b.size.width.0, h: b.size.height.0 }
}

fn tint(c: Hsla) -> u64 {
    [c.h, c.s, c.l, c.a].iter().fold(0, |n, v| (n << 8) | (v * 255.0) as u64)
}

pub(crate) fn note(scene: &Scene) {
    SEEN.with(|s| {
        let mut s = s.borrow_mut();
        let Some(seen) = s.as_mut() else { return };
        seen.glyphs.clear();
        seen.boxes.clear();
        seen.letters.clear();
        let known = KNOWN.with(|k| std::mem::take(&mut *k.borrow_mut()));
        for g in &scene.monochrome_sprites {
            let tile = (g.tile.texture_id.index, g.tile.tile_id.0);
            if let Some((font, id, size)) = known.tiles.get(&tile)
                && let Some(said) = known.said.get(&(*font, *id))
            {
                seen.letters.push(Letter { said: said.clone(), size: *size, mark: seen.glyphs.len() });
            }
            seen.glyphs.push(Mark { order: g.order, at: rect(&g.bounds), clip: rect(&g.content_mask.bounds), alpha: g.color.a, look: tint(g.color) ^ (u64::from(tile.0) << 52) ^ (u64::from(tile.1) << 32) });
        }
        KNOWN.with(|k| *k.borrow_mut() = known);
        for g in &scene.subpixel_sprites {
            seen.glyphs.push(Mark { order: g.order, at: rect(&g.bounds), clip: rect(&g.content_mask.bounds), alpha: g.color.a, look: tint(g.color) });
        }
        for q in &scene.quads {
            let solid = q.background.as_solid();
            seen.boxes.push(Mark { order: q.order, at: rect(&q.bounds), clip: rect(&q.content_mask.bounds), alpha: solid.map_or(1.0, |c| c.a), look: solid.map_or(0, tint) ^ tint(q.border_color).rotate_left(32) });
        }
    });
}
