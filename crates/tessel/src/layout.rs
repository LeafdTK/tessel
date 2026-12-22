#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    fn meet(&self, o: &Rect) -> Rect {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        Rect { x, y, w: (self.right().min(o.right()) - x).max(0.0), h: (self.bottom().min(o.bottom()) - y).max(0.0) }
    }

    fn area(&self) -> f32 {
        self.w * self.h
    }

    fn holds(&self, o: &Rect) -> bool {
        self.x <= o.x + 0.5 && self.y <= o.y + 0.5 && self.right() + 0.5 >= o.right() && self.bottom() + 0.5 >= o.bottom()
    }

    fn mid(&self) -> f32 {
        self.y + self.h / 2.0
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Mark {
    pub order: u32,
    pub at: Rect,
    pub clip: Rect,
    pub alpha: f32,
}

#[derive(Clone, Debug)]
pub struct Part {
    pub path: Vec<String>,
    pub at: Rect,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub kind: &'static str,
    pub at: Rect,
    pub near: String,
    pub said: String,
}

const CUT: f32 = 1.5;
const LINE: f32 = 60.0;
const TOUCH: f32 = 0.45;
const COLLIDE: usize = 3;
const SOLID: f32 = 0.9;

fn near(parts: &[Part], at: &Rect) -> String {
    let (cx, cy) = (at.x + at.w / 2.0, at.mid());
    parts
        .iter()
        .filter(|p| p.at.x <= cx && p.at.right() >= cx && p.at.y <= cy && p.at.bottom() >= cy && p.at.area() > 0.0)
        .min_by(|a, b| a.at.area().total_cmp(&b.at.area()))
        .and_then(|p| p.path.last().cloned())
        .unwrap_or_else(|| "the window".into())
}

fn scrolls(marks: &[Mark]) -> Vec<f32> {
    let mut edges: Vec<f32> = marks.iter().filter(|m| m.clip.h > LINE).flat_map(|m| [m.clip.y, m.clip.bottom()]).collect();
    edges.sort_by(f32::total_cmp);
    edges.dedup_by(|a, b| (*a - *b).abs() < 0.3);
    edges
}

pub fn cut(glyphs: &[Mark], boxes: &[Mark], parts: &[Part], window: &Rect) -> Vec<Problem> {
    let mut out: Vec<Problem> = Vec::new();
    let mut edges = scrolls(glyphs);
    edges.extend(scrolls(boxes));
    for g in glyphs.iter().filter(|g| g.alpha > 0.05 && g.at.area() > 1.0) {
        let clip = g.clip.meet(window);
        let seen = g.at.meet(&clip);
        if seen.area() <= 0.5 {
            continue;
        }
        let side = (clip.x - g.at.x).max(g.at.right() - clip.right());
        let tall = (clip.y - g.at.y).max(g.at.bottom() - clip.bottom());
        let edge = if clip.y - g.at.y > g.at.bottom() - clip.bottom() { clip.y } else { clip.bottom() };
        let scrolled = edges.iter().any(|e| (e - edge).abs() < 0.6);
        let said = if side > CUT {
            format!("{side:.0} px of something is cut off at the side")
        } else if tall > CUT && clip.h <= LINE && !scrolled {
            format!("{tall:.0} px of something is cut off in a {:.0} px tall box", clip.h)
        } else {
            continue;
        };
        out.push(Problem { kind: "cut off", at: g.at, near: near(parts, &g.at), said });
    }
    once(out)
}

pub fn overlaps(glyphs: &[Mark], boxes: &[Mark], parts: &[Part], window: &Rect) -> Vec<Problem> {
    let mut seen: Vec<(Rect, u32)> = glyphs.iter().filter(|g| g.alpha > 0.05).map(|g| (g.at.meet(&g.clip).meet(window), g.order)).filter(|(r, _)| r.w > 2.0 && r.h > 2.0).collect();
    seen.sort_by(|a, b| a.0.x.total_cmp(&b.0.x));
    let mut out = Vec::new();
    for (i, (a, ao)) in seen.iter().enumerate() {
        for (b, bo) in seen[i + 1..].iter().take_while(|(b, _)| b.x < a.right()) {
            let share = a.meet(b).area() / a.area().min(b.area());
            if share < TOUCH || (a.h - b.h).abs() < 0.6 && (a.y - b.y).abs() < 0.6 && share < 0.7 {
                continue;
            }
            let (low, high, top) = if ao <= bo { (*ao, *bo, b) } else { (*bo, *ao, a) };
            if boxes.iter().any(|q| q.alpha >= SOLID && q.order >= low && q.order <= high && q.at.meet(&q.clip).holds(top)) {
                continue;
            }
            out.push(Problem { kind: "overlap", at: a.meet(b), near: near(parts, b), said: format!("drawn over {}", near(parts, a)) });
        }
    }
    let spots: Vec<Rect> = out.iter().map(|p| p.at).collect();
    out.retain(|p| spots.iter().filter(|o| (o.x - p.at.x).abs() < 60.0 && (o.y - p.at.y).abs() < 12.0).count() >= COLLIDE);
    once(out)
}

pub fn uneven(parts: &[Part]) -> Vec<Problem> {
    let leaf = |p: &&Part| p.at.h >= 18.0 && p.at.h <= 60.0 && p.at.w >= 12.0 && !parts.iter().any(|o| o.path.len() > p.path.len() && o.path.starts_with(&p.path));
    let small: Vec<&Part> = parts.iter().filter(leaf).collect();
    let mut out = Vec::new();
    for (i, a) in small.iter().enumerate() {
        let next = small.iter().enumerate().filter(|(j, b)| *j != i && b.path.len() == a.path.len() && b.path[..b.path.len() - 1] == a.path[..a.path.len() - 1] && b.at.x >= a.at.right() - 0.5 && b.at.x - a.at.right() < 40.0 && (b.at.mid() - a.at.mid()).abs() < 12.0).min_by(|x, y| x.1.at.x.total_cmp(&y.1.at.x));
        let Some((_, b)) = next else { continue };
        let (tall, off) = ((a.at.h - b.at.h).abs(), (a.at.mid() - b.at.mid()).abs());
        let name = |p: &Part| p.path.last().cloned().unwrap_or_default();
        if tall > 0.9 {
            out.push(Problem { kind: "uneven", at: b.at, near: name(b), said: format!("{:.0} px tall, next to {} at {:.0}", b.at.h, name(a), a.at.h) });
        } else if off > 0.9 {
            out.push(Problem { kind: "uneven", at: b.at, near: name(b), said: format!("{off:.1} px off the line of {}", name(a)) });
        }
    }
    out
}

fn once(mut all: Vec<Problem>) -> Vec<Problem> {
    let mut kept: Vec<Problem> = Vec::new();
    all.sort_by(|a, b| a.at.y.total_cmp(&b.at.y).then(a.at.x.total_cmp(&b.at.x)));
    for p in all {
        if !kept.iter().any(|k| k.near == p.near && (k.at.y - p.at.y).abs() < 14.0) {
            kept.push(p);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: Rect = Rect { x: 0.0, y: 0.0, w: 400.0, h: 300.0 };

    fn r(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    fn mark(order: u32, at: Rect, clip: Rect) -> Mark {
        Mark { order, at, clip, alpha: 1.0 }
    }

    fn part(path: &[&str], at: Rect) -> Part {
        Part { path: path.iter().map(|s| (*s).to_owned()).collect(), at }
    }

    #[test]
    fn a_letter_past_its_box_is_cut_off_and_a_scrolled_one_isnt() {
        let parts = [part(&["root", "drop"], r(180.0, 90.0, 60.0, 30.0))];
        let side = cut(&[mark(1, r(196.0, 100.0, 8.0, 10.0), r(0.0, 0.0, 200.0, 300.0))], &[], &parts, &WINDOW);
        assert_eq!((side.len(), side[0].near.as_str()), (1, "drop"));
        assert!(cut(&[mark(1, r(20.0, 296.0, 8.0, 10.0), WINDOW)], &[], &parts, &WINDOW).is_empty(), "the end of what scrolls is always cut somewhere");
        assert_eq!(cut(&[mark(1, r(20.0, 16.0, 8.0, 10.0), r(0.0, 0.0, 200.0, 20.0))], &[], &parts, &WINDOW).len(), 1, "a line too tall for its box");
        let row = mark(1, r(20.0, 196.0, 8.0, 10.0), r(0.0, 190.0, 200.0, 10.0));
        assert!(cut(&[row], &[mark(1, r(0.0, 0.0, 200.0, 400.0), r(0.0, 0.0, 200.0, 200.0))], &parts, &WINDOW).is_empty(), "a row half scrolled away");
        assert!(cut(&[mark(1, r(210.0, 100.0, 8.0, 10.0), r(0.0, 0.0, 200.0, 300.0))], &[], &parts, &WINDOW).is_empty(), "nobody sees it at all");
    }

    #[test]
    fn text_over_text_is_a_problem_unless_something_covers_it() {
        let word = |order: u32, x: f32, y: f32| (0..4).map(move |i| mark(order, r(x + 9.0 * i as f32, y, 8.0, 10.0), WINDOW));
        let two: Vec<Mark> = word(1, 10.0, 10.0).chain(word(9, 12.0, 13.0)).collect();
        assert!(overlaps(&two[..5], &[], &[], &WINDOW).is_empty(), "a comma under a letter");
        assert_eq!(overlaps(&two, &[], &[], &WINDOW).len(), 1);
        assert!(overlaps(&two, &[mark(5, r(0.0, 0.0, 100.0, 100.0), WINDOW)], &[], &WINDOW).is_empty(), "a menu over a page");
        let kerned = [mark(1, r(10.0, 10.0, 8.0, 10.0), WINDOW), mark(1, r(17.0, 10.0, 8.0, 10.0), WINDOW)];
        assert!(overlaps(&kerned, &[], &[], &WINDOW).is_empty(), "letters that touch");
    }

    #[test]
    fn buttons_side_by_side_are_one_height_on_one_line() {
        let row = |h: f32, y: f32| [part(&["row", "a"], r(10.0, 10.0, 60.0, 28.0)), part(&["row", "b"], r(78.0, y, 60.0, h))];
        assert!(uneven(&row(28.0, 10.0)).is_empty());
        assert_eq!(uneven(&row(32.0, 8.0)).len(), 1, "taller");
        assert_eq!(uneven(&row(28.0, 13.0)).len(), 1, "lower");
        let apart = [part(&["row", "a"], r(10.0, 10.0, 60.0, 28.0)), part(&["other", "b"], r(78.0, 12.0, 60.0, 32.0))];
        assert!(uneven(&apart).is_empty(), "not in the same row");
    }
}
