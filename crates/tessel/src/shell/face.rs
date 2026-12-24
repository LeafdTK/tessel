use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mood {
    Working,
    Needs,
    Waiting,
    Done,
}

const HUES: [f32; 7] = [0.60, 0.68, 0.92, 0.87, 0.50, 0.44, 0.64];
const MAIN: f32 = 0.78;

fn hue(key: &str) -> f32 {
    if key == tessel_proto::MAIN_AGENT { MAIN } else { HUES[(seed(key) % HUES.len() as u64) as usize] }
}

fn seed(key: &str) -> u64 {
    key.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

fn tiles(seed: u64) -> [[bool; 5]; 5] {
    let mut out = [[false; 5]; 5];
    let mut bits = seed >> 8;
    for row in &mut out {
        for x in 0..3 {
            let on = bits & 1 == 1;
            bits >>= 1;
            row[x] = on;
            row[4 - x] = on;
        }
    }
    out
}

pub(crate) fn face(key: &str, size: Pixels, mood: Mood, p: &Palette) -> Div {
    let seed = seed(key);
    let hue = hue(key);
    let dark = p.dark;
    let asks = theme::needs(p);
    let faded = matches!(mood, Mood::Waiting | Mood::Done);
    let base = gpui_kit::hsla(hue, if faded { 0.20 } else { 0.52 }, if dark { 0.60 } else { 0.56 }, if faded { 0.55 } else { 1.0 });
    let tone = gpui_kit::hsla(hue, if faded { 0.20 } else { 0.58 }, if dark { if faded { 0.64 } else { 0.70 } } else { 0.66 }, if faded { 0.55 } else { 1.0 });
    let eyes = if faded && dark { p.label.opacity(0.8) } else { gpui_kit::hsla(hue, 0.35, 0.10, if faded { 0.7 } else { 1.0 }) };
    let marks = tiles(seed);
    div().relative().size(size).flex_shrink_0().child(
        canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                let whole = b.size.width;
                let (at, side) = if mood == Mood::Needs {
                    window.paint_quad(fill(b, asks).corner_radii(whole * 0.28));
                    let edge = whole * 0.1;
                    (point(b.origin.x + edge, b.origin.y + edge), whole - edge * 2.)
                } else {
                    (b.origin, whole)
                };
                window.paint_quad(fill(Bounds::new(at, size_of(side, side)), base).corner_radii(side * 0.24));
                let cell = side / 5.;
                for (y, row) in marks.iter().enumerate() {
                    for (x, on) in row.iter().enumerate() {
                        let corner = (y == 0 || y == 4) && (x == 0 || x == 4);
                        if *on && !corner {
                            window.paint_quad(fill(Bounds::new(point(at.x + cell * x as f32, at.y + cell * y as f32), size_of(cell, cell)), tone));
                        }
                    }
                }
                let open = mood == Mood::Working || mood == Mood::Needs;
                let (w, h) = if open { (side * 0.13, side * 0.26) } else { (side * 0.20, side * 0.08) };
                for x in [0.33, 0.67] {
                    let c = point(at.x + side * x, at.y + side * if open { 0.48 } else { 0.54 });
                    window.paint_quad(fill(Bounds::new(point(c.x - w / 2., c.y - h / 2.), size_of(w, h)), eyes).corner_radii(w.min(h) / 2.));
                }
            },
        )
        .size_full(),
    )
}

fn size_of(w: Pixels, h: Pixels) -> gpui_kit::Size<Pixels> {
    gpui_kit::size(w, h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_face_is_the_same_every_time_and_the_same_on_both_sides() {
        assert_eq!(tiles(seed("t1a2b")), tiles(seed("t1a2b")));
        assert_ne!(tiles(seed("t1a2b")), tiles(seed("t1a2c")));
        for row in tiles(seed("gb05")) {
            assert_eq!((row[0], row[1]), (row[4], row[3]));
        }
    }

    #[test]
    fn nobody_else_has_the_main_agents_colour() {
        assert_eq!(hue(tessel_proto::MAIN_AGENT), MAIN);
        for i in 0..500 {
            assert!((hue(&format!("t{i:x}")) - MAIN).abs() >= 0.08);
        }
    }
}
