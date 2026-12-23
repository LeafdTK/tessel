use super::cards::*;
use super::*;
use crate::ui::hex;
use gpui_kit::component::Icon;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::tooltip::Tooltip;
use tessel_proto::design::{Design, DesignUse, Face, Pattern};
use tessel_proto::{Request, Response};

const ADDING: &str = "design";
const NONE: &str = "none";

#[derive(Default)]
pub(crate) struct Library {
    pub designs: Vec<Design>,
    pub default: Option<String>,
    pub used: Vec<DesignUse>,
}

impl Library {
    fn choices(&self) -> Vec<(String, String)> {
        self.designs.iter().map(|d| (d.slug.clone(), d.name.clone())).collect()
    }
}

pub(crate) struct DesignPage {
    pub library: Option<Library>,
    pub open: Option<String>,
    pub pattern: Option<String>,
    pub busy: bool,
    pub clear: bool,
    pub from: Entity<InputState>,
}

impl DesignPage {
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        Self { library: None, open: None, pattern: None, busy: false, clear: false, from: cx.new(|cx| InputState::new(window, cx).placeholder("github.com/owner/repo, a link to a DESIGN.md, or a folder")) }
    }
}

pub(crate) struct Look {
    pub window: Hsla,
    pub panel: Hsla,
    pub text: Hsla,
    pub quiet: Hsla,
    pub line: Hsla,
    pub selected: Hsla,
    pub primary: Hsla,
    pub on_primary: Hsla,
    pub marks: Vec<Hsla>,
    pub corner: f32,
}

pub(crate) fn look(d: &Design, dark: bool) -> Look {
    let named = |names: &[&str]| names.iter().find_map(|n| d.color(n, dark).and_then(hex));
    let window = named(&["window", "background", "surface", "canvas", "neutral"]).unwrap_or(if dark { gpui_kit::hsla(0., 0., 0.08, 1.) } else { gpui_kit::white() });
    let light = window.l > 0.5;
    let text = named(&["text", "on-background", "on-surface", "ink", "foreground"]).unwrap_or(if light { gpui_kit::black().opacity(0.88) } else { gpui_kit::white().opacity(0.92) });
    let primary = named(&["primary", "accent", "brand", "tertiary"]).unwrap_or(text);
    Look {
        window,
        panel: named(&["panel", "surface-container-low", "surface-container", "surface", "muted"]).unwrap_or(text.opacity(0.04)),
        text,
        quiet: named(&["quiet", "on-surface-variant", "secondary", "muted-foreground"]).unwrap_or(text.opacity(0.6)),
        line: named(&["line", "outline-variant", "border", "outline"]).unwrap_or(text.opacity(0.12)),
        selected: ["selected", "surface-container-high", "secondary-container"].iter().filter_map(|n| named(&[n])).find(|c| (c.l - text.l).abs() > 0.4).unwrap_or(text.opacity(0.08)),
        primary,
        on_primary: named(&["on-primary", "primary-foreground"]).unwrap_or(if primary.l > 0.6 { gpui_kit::black() } else { gpui_kit::white() }),
        marks: ["waiting", "working", "done", "failed"].iter().filter_map(|n| named(&[n])).collect(),
        corner: ["md", "DEFAULT", "default", "sm", "lg"].iter().find_map(|n| d.rounded.iter().find(|t| t.name == *n)).or(d.rounded.first()).and_then(|t| points(&t.value)).unwrap_or(4.).min(14.),
    }
}

fn points(v: &str) -> Option<f32> {
    let v = v.trim();
    let (n, by) = if let Some(n) = v.strip_suffix("rem").or(v.strip_suffix("em")) { (n, 16.) } else { (v.strip_suffix("px").unwrap_or(v), 1.) };
    n.trim().parse::<f32>().ok().map(|n| n * by)
}

fn weight(v: &str) -> FontWeight {
    match v.trim() {
        "bold" => FontWeight::BOLD,
        "normal" | "" => FontWeight::NORMAL,
        n => FontWeight(n.parse::<f32>().unwrap_or(400.).clamp(100., 900.)),
    }
}

const SAME_INK: f32 = 0.07;

fn distinct(inks: impl Iterator<Item = (Hsla, String)>) -> Vec<(Hsla, Vec<String>)> {
    let mut out: Vec<(Hsla, Vec<String>)> = Vec::new();
    for (ink, name) in inks {
        let c = ink.to_rgb();
        let near = |o: &Hsla| {
            let o = o.to_rgb();
            (o.r - c.r).abs().max((o.g - c.g).abs()).max((o.b - c.b).abs()) < SAME_INK
        };
        match out.iter_mut().find(|(o, _)| near(o)) {
            Some((_, names)) => names.push(name),
            None => out.push((ink, vec![name])),
        }
    }
    out
}

fn title(id: &str) -> String {
    let words = id.replace(['-', '_', '.'], " ");
    let mut letters = words.chars();
    letters.next().map(|c| c.to_uppercase().collect::<String>() + letters.as_str()).unwrap_or_default()
}

fn bar(w: f32, h: f32, ink: Hsla) -> Div {
    div().flex_shrink_0().w(theme::z(w)).h(theme::z(h)).rounded_full().bg(ink)
}

fn tile_picture(d: &Design, dark: bool) -> Div {
    let l = look(d, dark);
    let corner = theme::z((l.corner * 0.6).min(8.));
    let round = theme::z(super::settings::PICTURE_R);
    let row = |on: bool, w: f32| h_flex().h(theme::z(9.)).px(theme::z(4.)).gap(theme::z(4.)).items_center().rounded(corner).when(on, |d| d.bg(l.selected)).child(bar(3., 3., if on { l.primary } else { l.quiet })).child(bar(w, 2.5, if on { l.text } else { l.quiet }));
    h_flex()
        .size_full()
        .rounded(round)
        .bg(l.window)
        .child(v_flex().h_full().w(theme::z(30.)).flex_shrink_0().rounded_l(round).p(theme::z(5.)).gap(theme::z(5.)).bg(l.panel).border_r_1().border_color(l.line).child(bar(16., 3., l.text)).child(bar(12., 2.5, l.quiet)).child(bar(14., 2.5, l.quiet)))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .p(theme::z(6.))
                .gap(theme::z(3.))
                .child(h_flex().items_center().justify_between().child(bar(24., 4., l.text)).child(div().w(theme::z(16.)).h(theme::z(8.)).rounded(corner).bg(l.primary)))
                .child(row(true, 30.))
                .child(row(false, 24.))
                .child(row(false, 34.)),
        )
}

fn face_of<'a>(d: &'a Design, names: &[&str]) -> Option<&'a Face> {
    names.iter().find_map(|n| d.faces.iter().find(|f| f.name == *n)).or(d.faces.first())
}

fn say(text: impl Into<SharedString>, face: Option<&Face>, size: f32, ink: Hsla) -> Div {
    div()
        .truncate()
        .text_size(theme::z(size))
        .line_height(theme::z((size * 1.35).round()))
        .text_color(ink)
        .when_some(face, |d, f| d.when(!f.family.is_empty(), |d| d.font_family(SharedString::from(f.family.split(',').next().unwrap_or_default().trim_matches(['"', '\'', ' ']).to_owned()))).font_weight(weight(&f.weight)))
        .child(text.into())
}

fn sample(d: &Design, dark: bool, all: usize) -> Div {
    let edge = theme::z(theme::R_CONTROL - 1.);
    let l = look(d, dark);
    let corner = theme::z(l.corner);
    let head = face_of(d, &["title", "headline-md", "headline-lg", "headline", "h2", "h1"]);
    let body = face_of(d, &["body", "body-md", "body-lg"]);
    let strong = face_of(d, &["strong", "label-md", "label-lg", "label", "body"]);
    let rows = [("Export everything", "2m"), ("Fix the sign-in link", "14m"), ("Weekly report", "1h")];
    let mark = |i: usize| l.marks.get(i).copied().unwrap_or(l.quiet);
    let mut list = v_flex().p(theme::z(6.)).gap(theme::z(1.));
    for (i, (name, age)) in rows.into_iter().enumerate() {
        list = list.child(
            h_flex()
                .h(theme::z(28.))
                .px(theme::z(8.))
                .gap(theme::z(8.))
                .items_center()
                .rounded(corner)
                .when(i == 0, |d| d.bg(l.selected))
                .child(div().flex_shrink_0().size(theme::z(7.)).rounded_full().bg(mark(i)))
                .child(say(name, body, 12., l.text).flex_1().min_w_0())
                .child(say(age, body, 11., l.quiet).flex_shrink_0()),
        );
    }
    v_flex()
        .flex_1()
        .min_w_0()
        .bg(l.window)
        .when(all == 1 || !dark, |d| d.rounded_l(edge))
        .when(all == 1 || dark, |d| d.rounded_r(edge))
        .child(
            h_flex()
                .h(theme::z(44.))
                .px(theme::z(14.))
                .gap(theme::z(8.))
                .items_center()
                .border_b_1()
                .border_color(l.line)
                .child(say("Tasks", head, 14., l.text).flex_1().min_w_0())
                .child(h_flex().flex_shrink_0().h(theme::z(24.)).px(theme::z(10.)).items_center().rounded(corner).bg(l.primary).child(say("New task", strong, 11.5, l.on_primary))),
        )
        .child(list)
}

impl Shell {
    pub(crate) fn designs_answer(&mut self, result: Result<Response, String>) {
        let page = &mut self.design_page;
        page.busy = false;
        match result {
            Ok(Response::Designs { designs, default, used, added }) => {
                if let Some(slug) = added {
                    page.open = Some(slug);
                    page.pattern = None;
                    page.clear = true;
                    if self.settings_adding == Some(ADDING) {
                        self.settings_adding = None;
                    }
                }
                if page.open.as_ref().is_some_and(|o| !designs.iter().any(|d| d.slug == *o)) {
                    page.open = None;
                }
                page.library = Some(Library { designs, default, used });
            }
            Ok(_) => {}
            Err(e) => self.error = Some(e),
        }
    }

    fn design_ask(&mut self, req: Request, cx: &mut Context<Self>) {
        self.design_page.busy = true;
        self.cmd(Cmd::Ask { tag: "designs", req });
        cx.notify();
    }

    pub(crate) fn design_add(&mut self, cx: &mut Context<Self>) {
        let from = self.design_page.from.read(cx).value().trim().to_owned();
        if !from.is_empty() && !self.design_page.busy {
            self.design_ask(Request::DesignAdd { from }, cx);
        }
    }

    pub(crate) fn designs_actions(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.settings_adding == Some(ADDING) {
            return Vec::new();
        }
        let add = add_button(&self.palette.get(), "design-new", "Add").on_click(cx.listener(|this, _, window, cx| {
            this.settings_adding = Some(ADDING);
            this.design_page.from.update(cx, |s, cx| s.focus(window, cx));
            cx.notify();
        }));
        vec![add.into_any_element()]
    }

    pub(crate) fn designs_settings(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette.get();
        let page = v_flex().gap(theme::z(12.));
        let state = &self.design_page;
        let Some(library) = &state.library else { return page.child(empty(&p, "Loading…")) };
        let open = state.open.as_deref().or(library.default.as_deref());
        let shown = library.designs.iter().find(|d| Some(d.slug.as_str()) == open).or(library.designs.first());

        let mut page = page;
        if self.settings_adding == Some(ADDING) {
            let able = super::profile::filled(&state.from, cx) && !state.busy;
            page = page.child(
                frame(&p).px(theme::z(16.)).pt(theme::z(12.)).child(
                    inset(&p, "design-form").child(field(&p, "From", input(&p, &state.from, "design-from"))).child(
                        h_flex()
                            .justify_end()
                            .gap(theme::z(8.))
                            .child(button(&p, "design-cancel", "Cancel", None, theme::ButtonKind::Ghost).on_click(cx.listener(|this, _, _, cx| {
                                this.settings_adding = None;
                                cx.notify();
                            })))
                            .child(button(&p, "design-add", if state.busy { "Adding…" } else { "Add design" }, None, theme::when(able, theme::ButtonKind::Primary)).on_click(cx.listener(|this, _, _, cx| this.design_add(cx)))),
                    ),
                ),
            );
        }
        let mut grid = Self::option_grid();
        for d in &library.designs {
            let slug = d.slug.clone();
            let (used, looked_at) = (library.default.as_deref() == Some(d.slug.as_str()), shown.is_some_and(|s| s.slug == d.slug));
            let tile = self
                .option_tile(SharedString::from(format!("design-{slug}")), d.name.clone(), false, tile_picture(d, p.dark))
                .aria_label(SharedString::from(format!("{}{}", d.name, if used { ", used by new apps" } else { "" })))
                .aria_selected(looked_at)
                .pb(theme::z(6.))
                .rounded(theme::z(super::settings::TILE_R))
                .when(looked_at, |x| x.bg(p.selection));
            grid = grid.child(tile.on_click(cx.listener(move |this, _, _, cx| {
                this.design_page.open = Some(slug.clone());
                this.design_page.pattern = None;
                cx.notify();
            })));
        }
        page = page.child(frame(&p).child(div().px(theme::z(16.)).pt(theme::z(16.)).pb(theme::z(12.)).child(grid)).child(card_body().child(self.design_for_new(library, cx))));
        let Some(d) = shown else { return page };
        page.child(self.design_card(d, cx)).child(self.pattern_card(d, cx)).children(self.design_uses(library, cx))
    }

    fn design_card(&self, d: &Design, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let both = d.colors.iter().any(|t| t.name.starts_with("dark.")) && d.colors.iter().any(|t| t.name.starts_with("light."));
        let samples = if both { vec![sample(d, false, 2), sample(d, true, 2)] } else { vec![sample(d, p.dark, 1)] };
        let mut swatches = h_flex().flex_wrap().gap(theme::z(4.));
        for (i, (ink, names)) in distinct(d.colors.iter().filter_map(|t| Some((hex(&t.value)?, format!("{} {}", title(&t.name), t.value))))).into_iter().enumerate() {
            let tip = SharedString::from(names.join(", "));
            swatches = swatches.child(
                div()
                    .id(SharedString::from(format!("design-colour-{i}")))
                    .size(theme::z(20.))
                    .rounded(theme::z(theme::R_TILE))
                    .border_1()
                    .border_color(p.separator)
                    .bg(ink)
                    .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx)),
            );
        }
        let mut families: Vec<String> = Vec::new();
        for f in &d.faces {
            if !f.family.is_empty() && !families.contains(&f.family) {
                families.push(f.family.clone());
            }
        }
        let corners = d.rounded.iter().map(|t| if points(&t.value).is_some_and(|n| n > 200.) { "round".to_owned() } else { t.value.clone() }).collect::<Vec<_>>();
        let fact = |label: &'static str, value: AnyElement| h_flex().items_start().gap(theme::z(12.)).child(div().w(theme::z(72.)).flex_shrink_0().py(theme::z(2.)).set(Type::Callout).text_color(p.secondary).child(label)).child(div().flex_1().min_w_0().child(value));
        let words = |v: String| div().py(theme::z(2.)).set(Type::Callout).text_color(p.label).child(v).into_any_element();
        let slug = d.slug.clone();
        frame(&p)
            .id("design-shown")
            .test_support()
            .child(
                h_flex()
                    .min_h(theme::z(48.))
                    .px(theme::z(16.))
                    .py(theme::z(8.))
                    .gap(theme::z(8.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(theme::z(2.))
                            .child(div().set(Type::Headline).text_color(p.label).truncate().child(d.name.clone()))
                            .when(!d.about.is_empty(), |x| x.child(div().set(Type::Subheadline).text_color(p.secondary).line_clamp(3).child(d.about.clone()))),
                    )
                    .when(!d.builtin, |x| x.child(icon_button(&p, format!("design-rm-{slug}"), "trash").aria_label("Remove").on_click(cx.listener(move |this, _, _, cx| this.design_ask(Request::DesignRemove { slug: slug.clone() }, cx))))),
            )
            .child(h_flex().mx(theme::z(16.)).items_stretch().rounded(theme::z(theme::R_CONTROL)).border_1().border_color(p.separator).overflow_hidden().children(samples))
            .child(
                v_flex()
                    .p(theme::z(16.))
                    .gap(theme::z(8.))
                    .child(fact("Colors", swatches.into_any_element()))
                    .when(!families.is_empty(), |x| x.child(fact("Type", words(families.join(", ")))))
                    .when(!corners.is_empty(), |x| x.child(fact("Corners", words(corners.join(", ")))))
                    .when(!d.problems.is_empty(), |x| x.child(fact("Left out", words(d.problems.join("\n")))))
                    .when(!d.from.is_empty(), |x| x.child(fact("From", div().py(theme::z(2.)).set(Type::Callout).text_color(p.label).truncate().child(super::projects::tilde(&d.from)).into_any_element()))),
            )
            .into_any_element()
    }

    fn pattern_card(&self, d: &Design, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let mut body = card_body();
        for (i, pattern) in d.patterns.iter().enumerate() {
            let open = self.design_page.pattern.as_deref() == Some(pattern.id.as_str());
            let id = pattern.id.clone();
            body = body.child(
                line(&p, format!("pattern-{id}"), i == 0)
                    .cursor_pointer()
                    .aria_expanded(open)
                    .child(line_text(&p, pattern.name.clone(), if open { String::new() } else { pattern.when.clone() }))
                    .child(Icon::empty().path(if open { "icons/chevron-down.svg" } else { "icons/chevron-right.svg" }).size(theme::z(14.)).text_color(p.secondary))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let page = &mut this.design_page;
                        page.pattern = (page.pattern.as_ref() != Some(&id)).then(|| id.clone());
                        cx.notify();
                    })),
            );
            if open {
                body = body.child(self.pattern_open(pattern));
            }
        }
        card(&p, "design-patterns", "Patterns", vec![]).child(body).into_any_element()
    }

    fn pattern_open(&self, pattern: &Pattern) -> AnyElement {
        let p = self.palette.get();
        let group = |label: &'static str, ink: Hsla, items: &[String]| {
            (!items.is_empty()).then(|| {
                v_flex().gap(theme::z(4.)).child(div().set(Type::Subheadline).font_weight(FontWeight::MEDIUM).text_color(ink).child(label)).children(
                    items.iter().map(|i| {
                        h_flex()
                            .items_start()
                            .gap(theme::z(8.))
                            .child(div().flex_shrink_0().mt(theme::z(6.)).size(theme::z(4.)).rounded_full().bg(ink))
                            .child(div().flex_1().min_w_0().set(Type::Callout).text_color(p.label).child(i.clone()))
                    }),
                )
            })
        };
        inset(&p, "pattern-open")
            .gap(theme::z(12.))
            .child(div().set(Type::Callout).text_color(p.label).child(pattern.when.clone()))
            .children(group("Always", p.finished, &pattern.holds))
            .children(group("Up to the app", p.secondary, &pattern.free))
            .children(group("Never", p.failed, &pattern.never))
            .into_any_element()
    }

    fn design_for_new(&self, library: &Library, cx: &mut Context<Self>) -> AnyElement {
        let current = library.default.as_ref().and_then(|slug| library.designs.iter().find(|d| d.slug == *slug)).map_or_else(|| "None".to_owned(), |d| d.name.clone());
        let mut choices = library.choices();
        choices.push((NONE.into(), "None".into()));
        let menu = self.design_menu("design-default".into(), current, choices, |value| Request::DesignDefault { slug: (value != NONE).then_some(value) }, cx);
        let p = self.palette.get();
        line(&p, "design-use-new".into(), false).child(line_text(&p, "New apps use".into(), String::new())).child(menu).into_any_element()
    }

    fn design_uses(&self, library: &Library, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette.get();
        let choices = library.choices();
        let mut body = card_body();
        let mut repos: Vec<String> = self.daemon_settings.iter().flat_map(|s| &s.groups).flat_map(|g| &g.repos).cloned().collect();
        repos.sort_by_key(|r| (crate::model::folder_name(r).to_lowercase(), r.clone()));
        repos.dedup();
        if repos.is_empty() {
            return None;
        }
        for (i, repo) in repos.into_iter().enumerate() {
            let used = library.used.iter().find(|u| u.repo == repo).map_or_else(|| "None".to_owned(), |u| u.name.clone());
            let to = repo.clone();
            body = body.child(
                line(&p, format!("design-use-{repo}"), i == 0)
                    .child(line_text(&p, crate::model::folder_name(&repo).to_owned(), super::projects::tilde(&repo)))
                    .child(self.design_menu(format!("design-of-{repo}"), used, choices.clone(), move |slug| Request::DesignUse { repo: to.clone(), slug }, cx)),
            );
        }
        Some(card(&p, "design-uses", "Projects", vec![]).child(body).into_any_element())
    }

    fn design_menu(&self, id: String, current: String, choices: Vec<(String, String)>, ask: impl Fn(String) -> Request + 'static, cx: &mut Context<Self>) -> AnyElement {
        let me = cx.entity().downgrade();
        let ask = std::rc::Rc::new(ask);
        Popover::new(SharedString::from(format!("{id}-menu")))
            .rounded(theme::z(theme::R_FLOAT))
            .p_0()
            .anchor(Anchor::TopRight)
            .trigger(super::select::face(&self.palette.get(), SharedString::from(id.clone()), current.clone(), theme::CONTROL_H).w(theme::z(168.)))
            .content(move |_, _, cx| {
                let popover = cx.entity();
                let Some(shell) = me.upgrade() else { return div().into_any_element() };
                let p = shell.read(cx).palette.get();
                let mut list = theme::float_list(&p).id(SharedString::from(format!("{id}-list"))).w(theme::z(200.)).max_h(theme::z(9. * theme::FLOAT_ITEM_H)).overflow_y_scroll();
                for (value, name) in choices.iter().cloned() {
                    let (me, popover, ask) = (me.clone(), popover.clone(), ask.clone());
                    list = list.child(theme::float_item(&p, SharedString::from(format!("{id}-{value}")), None, name.clone(), None, name == current).test_support().on_click(move |_, window, cx| {
                        popover.update(cx, |st, cx| st.dismiss(window, cx));
                        let _ = me.update(cx, |this, cx| this.design_ask(ask(value.clone()), cx));
                    }));
                }
                list.into_any_element()
            })
            .into_any_element()
    }
}
