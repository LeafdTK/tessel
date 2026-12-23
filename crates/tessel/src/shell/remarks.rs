use super::*;
use gpui_kit::component::diff::{Diff, DiffAnnotation, DiffLinePosition, DiffLineRange, DiffSide, DiffState};
use gpui_kit::component::input::{Textarea, TextareaState};
use std::{cell::Cell, rc::Rc};
use tessel_proto::task::TaskAct;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum About {
    Chat(SessionId),
    Task(String),
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Remark {
    id: u64,
    #[serde(with = "lines")]
    range: DiffLineRange,
    text: String,
}

mod lines {
    use super::{DiffLineRange, DiffSide};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    struct Lines {
        path: String,
        start: usize,
        start_was: bool,
        end: usize,
        end_was: bool,
    }

    pub fn serialize<S: Serializer>(r: &DiffLineRange, s: S) -> Result<S::Ok, S::Error> {
        let was = |side| side == DiffSide::Original;
        Lines { path: r.path().to_string(), start: r.start(), start_was: was(r.side()), end: r.end(), end_was: was(r.end_side()) }.serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<DiffLineRange, D::Error> {
        let side = |was| if was { DiffSide::Original } else { DiffSide::Modified };
        let l = Lines::deserialize(d)?;
        Ok(DiffLineRange::new(l.path, side(l.start_was), l.start, l.end).with_end_side(side(l.end_was)))
    }
}

struct Writing {
    about: About,
    range: DiffLineRange,
    id: Option<u64>,
}

pub(crate) struct Remarks {
    kept: HashMap<About, Vec<Remark>>,
    writing: Option<Writing>,
    pub(crate) input: Entity<TextareaState>,
    next: u64,
    seen: Rc<Cell<(Pixels, Pixels)>>,
    fresh: Rc<Cell<bool>>,
    pub(crate) width: Rc<Cell<f32>>,
}

impl Remarks {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Shell>) -> Self {
        Self { kept: HashMap::new(), writing: None, input: cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 8).submit_on_enter(true).placeholder("Comment")), next: 1, seen: Default::default(), fresh: Default::default(), width: Default::default() }
    }

    pub(crate) fn of(&self, about: &About) -> &[Remark] {
        self.kept.get(about).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn all(&self) -> impl Iterator<Item = (&About, &[Remark])> {
        self.kept.iter().filter(|(_, r)| !r.is_empty()).map(|(a, r)| (a, r.as_slice()))
    }

    pub(crate) fn put_back(&mut self, kept: impl Iterator<Item = (About, Vec<Remark>)>) {
        self.kept.extend(kept);
        self.next = self.kept.values().flatten().map(|r| r.id + 1).max().unwrap_or(1).max(self.next);
    }

    pub(crate) fn forget(&mut self, about: &About) {
        self.kept.remove(about);
    }

    pub(crate) fn height(&self, about: &About) -> f32 {
        let kept = self.of(about).len() as f32 * 66. + if self.of(about).is_empty() { 0. } else { 44. };
        kept + if self.writing.as_ref().is_some_and(|w| &w.about == about) { 110. } else { 0. }
    }

    pub(crate) fn on_file(&self, about: &About, path: &str) -> usize {
        self.of(about).iter().filter(|r| r.range.path().as_ref() == path).count()
    }
}

fn place(range: &DiffLineRange) -> String {
    let removed = range.side() == DiffSide::Original && range.end_side() == DiffSide::Original;
    let lines = if range.start() == range.end() || range.side() != range.end_side() { range.end().to_string() } else { format!("{}-{}", range.start().min(range.end()), range.start().max(range.end())) };
    format!("`{}:{lines}`{}", range.path(), if removed { " (as it was before)" } else { "" })
}

pub(crate) fn as_message(remarks: &[Remark]) -> String {
    let mut by_place: Vec<&Remark> = remarks.iter().collect();
    by_place.sort_by(|a, b| (a.range.path(), a.range.end(), a.id).cmp(&(b.range.path(), b.range.end(), b.id)));
    by_place.iter().map(|r| format!("{}\n{}", place(&r.range), r.text.trim())).collect::<Vec<_>>().join("\n\n")
}

impl Shell {
    pub(crate) fn remark_on(&mut self, about: About, range: &DiffLineRange, window: &mut Window, cx: &mut Context<Self>) {
        self.keep_remark(window, cx);
        self.remarks.writing = Some(Writing { about, range: range.clone(), id: None });
        self.remarks.fresh.set(true);
        self.remarks.input.update(cx, |s, cx| {
            s.set_value("", window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    fn edit_remark(&mut self, about: About, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.keep_remark(window, cx);
        let Some(r) = self.remarks.of(&about).iter().find(|r| r.id == id).cloned() else { return };
        self.remarks.writing = Some(Writing { about, range: r.range, id: Some(id) });
        self.remarks.fresh.set(true);
        self.remarks.input.update(cx, |s, cx| {
            s.set_value(r.text, window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn keep_remark(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = self.remarks.writing.take() else { return };
        let text = self.remarks.input.read(cx).value().trim().to_owned();
        self.remarks.input.update(cx, |s, cx| s.set_value("", window, cx));
        let kept = self.remarks.kept.entry(w.about).or_default();
        match (w.id, text.is_empty()) {
            (Some(id), true) => kept.retain(|r| r.id != id),
            (Some(id), false) => {
                if let Some(r) = kept.iter_mut().find(|r| r.id == id) {
                    r.text = text;
                }
            }
            (None, true) => {}
            (None, false) => {
                kept.push(Remark { id: self.remarks.next, range: w.range, text });
                self.remarks.next += 1;
            }
        }
        self.save_unsent_soon(cx);
        cx.notify();
    }

    pub(crate) fn stop_remark(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.remarks.writing = None;
        self.remarks.input.update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    fn drop_remark(&mut self, about: &About, id: u64, cx: &mut Context<Self>) {
        if let Some(kept) = self.remarks.kept.get_mut(about) {
            kept.retain(|r| r.id != id);
        }
        self.save_unsent_soon(cx);
        cx.notify();
    }

    pub(crate) fn send_remarks(&mut self, about: &About, window: &mut Window, cx: &mut Context<Self>) {
        if self.remarks.writing.as_ref().is_some_and(|w| &w.about == about && w.id.is_some()) {
            self.keep_remark(window, cx);
        }
        let Some(kept) = self.remarks.kept.remove(about).filter(|k| !k.is_empty()) else { return };
        self.save_unsent_soon(cx);
        let text = as_message(&kept);
        match about {
            About::Chat(session) => {
                let queue = self.model.sessions.iter().any(|s| s.id == *session && s.run_state.is_busy());
                self.cmd(Cmd::Send { session: *session, text, attachments: Vec::new(), queue });
                self.scroller.update(cx, |s, cx| s.scroll_to_end(cx));
            }
            About::Task(id) => self.act_task(id, TaskAct::Change { text }, cx),
        }
        cx.notify();
    }

    pub(crate) fn remarked_diff(&self, state: &Entity<DiffState>, about: About, cx: &mut Context<Self>) -> Diff {
        let p = self.palette.get();
        let me = cx.entity().downgrade();
        let writing = self.remarks.writing.as_ref().filter(|w| w.about == about);
        let editing = writing.and_then(|w| w.id);
        let kept: Rc<Vec<Remark>> = Rc::new(self.remarks.of(&about).to_vec());
        let at = |r: &DiffLineRange| DiffLinePosition::new(r.path().clone(), r.end_side(), r.end());
        let name = |id: Option<u64>| ElementId::from(SharedString::from(id.map_or("remark-new".to_owned(), |id| format!("remark-{id}"))));
        let mut notes: Vec<DiffAnnotation> = kept.iter().map(|r| DiffAnnotation::line(name(Some(r.id)), at(&r.range))).collect();
        if let Some(w) = writing.filter(|w| w.id.is_none()) {
            notes.push(DiffAnnotation::line(name(None), at(&w.range)));
        }
        let input = self.remarks.input.clone();
        let seen = self.remarks.seen.clone();
        let shown = writing.map(|w| Shown { fresh: self.remarks.fresh.clone(), diff: state.clone(), at: at(&w.range) });
        let (adds, about_add) = (me.clone(), about.clone());
        Diff::new(state)
            .size_full()
            .border_0()
            .annotations(notes)
            .on_add_annotation(move |range, window, cx| {
                let _ = adds.update(cx, |this, cx| this.remark_on(about_add.clone(), range, window, cx));
            })
            .render_annotation(move |note, _, _| {
                let remark = kept.iter().find(|r| *note.id() == name(Some(r.id)));
                in_view(&seen, match remark.filter(|r| editing != Some(r.id)) {
                    Some(r) => kept_el(&p, r, &about, &me),
                    None => all_of_it(shown.clone(), writing_el(&p, &input, editing.is_some(), &me)),
                })
            })
    }

    pub(crate) fn remarks_bar(&self, about: About, cx: &mut Context<Self>) -> Option<AnyElement> {
        let words = match self.remarks.of(&about).len() {
            0 => return None,
            1 => "1 comment".to_owned(),
            n => format!("{n} comments"),
        };
        let (said, send) = if matches!(about, About::Task(_)) { (words, "Ask for changes".to_owned()) } else { (String::new(), format!("Send {words}")) };
        let p = self.palette.get();
        let dropped = about.clone();
        Some(
            h_flex()
                .id("remarks-bar")
                .test_support()
                .flex_shrink_0()
                .h(theme::z(44.))
                .px_3()
                .gap_2()
                .border_t_1()
                .border_color(p.separator)
                .child(div().flex_1().min_w_0().truncate().set(Type::Callout).text_color(p.secondary).child(said))
                .child(theme::button(&p, "remarks-clear", "Discard", None, theme::ButtonKind::Ghost).test_support().on_click(cx.listener(move |this, _, window, cx| {
                    this.remarks.kept.remove(&dropped);
                    if this.remarks.writing.as_ref().is_some_and(|w| w.about == dropped) {
                        this.stop_remark(window, cx);
                    }
                    cx.notify();
                })))
                .child(theme::button(&p, "remarks-send", send, None, theme::ButtonKind::Primary).test_support().on_click(cx.listener(move |this, _, window, cx| this.send_remarks(&about, window, cx))))
                .into_any_element(),
        )
    }
}

const NOTE_PAD: f32 = 12.;
const NUMBERS_FROM: f32 = 500.;

pub(crate) fn fitted(diff: Diff, width: &Rc<Cell<f32>>) -> AnyElement {
    div()
        .relative()
        .size_full()
        .child(super::stage::width_of(width.clone()))
        .child(diff.soft_wrap(true).line_number(width.get() >= NUMBERS_FROM))
        .into_any_element()
}

fn in_view(seen: &Rc<Cell<(Pixels, Pixels)>>, note: AnyElement) -> AnyElement {
    let (from, wide) = seen.get();
    let seen = seen.clone();
    let measure = canvas(
        move |bounds, window, _| {
            let clip = window.content_mask().bounds;
            let now = ((clip.left() - bounds.left()).round(), clip.size.width.round());
            if seen.replace(now) != now {
                window.request_animation_frame();
            }
        },
        |_, _, _, _| {},
    );
    div()
        .relative()
        .w_full()
        .child(measure.absolute().inset_0())
        .child(div().relative().map(|d| if wide > px(2. * NOTE_PAD) { d.left(from + px(NOTE_PAD)).w(wide - px(2. * NOTE_PAD)) } else { d.w_full() }).child(note))
        .into_any_element()
}

#[derive(Clone)]
struct Shown {
    fresh: Rc<Cell<bool>>,
    diff: Entity<DiffState>,
    at: DiffLinePosition,
}

fn all_of_it(shown: Option<Shown>, note: AnyElement) -> AnyElement {
    let Some(shown) = shown else { return note };
    let measure = canvas(
        move |bounds, window, cx| {
            if !shown.fresh.replace(false) || bounds.bottom() <= window.content_mask().bounds.bottom() {
                return;
            }
            let shown = shown.clone();
            window.defer(cx, move |_, cx| shown.diff.update(cx, |d, cx| d.scroll_to_line(shown.at, cx)));
        },
        |_, _, _, _| {},
    );
    div().relative().w_full().child(measure.absolute().inset_0()).child(note).into_any_element()
}

fn kept_el(p: &Palette, r: &Remark, about: &About, me: &WeakEntity<Shell>) -> AnyElement {
    let (edit, drop) = (me.clone(), me.clone());
    let (about_edit, about_drop) = (about.clone(), about.clone());
    let id = r.id;
    let tool = |id: String, icon: &'static str, name: &'static str| {
        super::cards::icon_button(p, id, icon).aria_label(name).tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(name).build(w, cx))
    };
    h_flex()
        .w_full()
        .items_start()
        .pl(theme::z(12.))
        .pr(theme::z(6.))
        .py(theme::z(6.))
        .rounded(theme::z(theme::R_CONTROL))
        .border_1()
        .border_color(p.separator)
        .bg(p.raised)
        .child(div().flex_1().min_w_0().py(theme::z(4.)).pr(theme::z(8.)).set(Type::Body).text_color(p.label).child(r.text.clone()))
        .child(tool(format!("remark-edit-{id}"), "pencil", "Edit").on_click(move |_, window, cx| {
            let _ = edit.update(cx, |this, cx| this.edit_remark(about_edit.clone(), id, window, cx));
        }))
        .child(tool(format!("remark-drop-{id}"), "trash", "Delete").on_click(move |_, _, cx| {
            let _ = drop.update(cx, |this, cx| this.drop_remark(&about_drop, id, cx));
        }))
        .into_any_element()
}

fn writing_el(p: &Palette, input: &Entity<TextareaState>, editing: bool, me: &WeakEntity<Shell>) -> AnyElement {
    let (keep, stop, close) = (me.clone(), me.clone(), me.clone());
    v_flex()
        .id("remark-writing")
        .test_support()
        .key_context("Remark")
        .on_action(move |_: &crate::CloseRemark, window, cx| {
            let _ = close.update(cx, |this, cx| this.stop_remark(window, cx));
        })
        .w_full()
        .gap_2()
        .child(div().w_full().px(theme::z(8.)).py(theme::z(6.)).rounded(theme::z(theme::R_CONTROL)).border_1().border_color(p.separator).bg(p.raised).child(Textarea::new(input).appearance(false)))
        .child(
            h_flex()
                .w_full()
                .justify_end()
                .gap_2()
                .child(theme::button(p, "remark-cancel", "Cancel", None, theme::ButtonKind::Ghost).test_support().on_click(move |_, window, cx| {
                    let _ = stop.update(cx, |this, cx| this.stop_remark(window, cx));
                }))
                .child(theme::button(p, "remark-keep", if editing { "Save" } else { "Add comment" }, None, theme::ButtonKind::Secondary).test_support().on_click(move |_, window, cx| {
                    let _ = keep.update(cx, |this, cx| this.keep_remark(window, cx));
                })),
        )
        .into_any_element()
}
