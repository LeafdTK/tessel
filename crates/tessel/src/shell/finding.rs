use super::panel::{file_icon, split_path};
use super::*;
use gpui_kit::component::Icon;
use tessel_proto::{FoundFile, Request, Response};

const LINE_H: f32 = 24.;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Found {
    pub text: String,
    pub files: Vec<FoundFile>,
    pub more: bool,
}

pub(crate) fn matches_in(line: &str, text: &str) -> Vec<std::ops::Range<usize>> {
    let (low, want) = (line.to_lowercase(), text.trim().to_lowercase());
    if want.is_empty() || low.len() != line.len() {
        return Vec::new();
    }
    low.match_indices(&want).map(|(i, m)| i..i + m.len()).filter(|r| line.is_char_boundary(r.start) && line.is_char_boundary(r.end)).collect()
}

impl Shell {
    fn find_text(&self, cx: &App) -> Option<String> {
        let text = self.files_search.read(cx).value().trim().to_owned();
        (text.chars().count() >= 2).then_some(text)
    }

    pub(crate) fn find_soon(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        self.find_for = self.find_text(cx);
        if self.find_for.is_none() {
            self.found = None;
            self.finding = None;
            return;
        }
        self.finding = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(120)).await;
            let _ = this.update(cx, |this, cx| {
                if let (Some(session), Some(text)) = (this.ws_session, this.find_text(cx)) {
                    this.cmd(Cmd::Ask { tag: "files.find", req: Request::FsSearch { session, text } });
                }
            });
        }));
    }

    pub(crate) fn found_answer(&mut self, result: Result<Response, String>, cx: &mut Context<Self>) {
        match result {
            Ok(Response::InFiles { text, files, more }) if self.find_text(cx).as_deref() == Some(text.as_str()) => self.found = Some(Found { text, files, more }),
            Ok(_) => {}
            Err(e) => self.error = Some(e),
        }
        cx.notify();
    }

    pub(crate) fn open_first_found(&mut self, cx: &mut Context<Self>) {
        let Some(f) = self.found.as_ref().and_then(|f| f.files.first()) else { return };
        let (path, line) = (f.path.clone(), f.lines.first().map(|l| l.line));
        self.open_found(path, line, cx);
    }

    fn open_found(&mut self, path: String, line: Option<u32>, cx: &mut Context<Self>) {
        let Some(session) = self.ws_session else { return };
        self.file_caret = line.map(|l| (session, path.clone(), l, 1));
        self.open_file(path, cx);
    }

    pub(crate) fn files_search_el(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let typed = !self.files_search.read(cx).value().is_empty();
        h_flex()
            .px_3()
            .py(px(6.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(p.separator)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h(theme::z(theme::CONTROL_H))
                    .px_2()
                    .gap_1()
                    .rounded(theme::z(theme::R_CONTROL))
                    .bg(p.fill)
                    .child(Icon::empty().path("icons/search.svg").size(px(13.)).text_color(p.tertiary))
                    .child(div().flex_1().min_w_0().child(Input::new(&self.files_search).id("files-search").appearance(false).small()))
                    .when(typed, |d| {
                        d.child(
                            div()
                                .id("files-search-clear")
                                .test_support()
                                .aria_label("Clear the search")
                                .cursor_pointer()
                                .child(Icon::empty().path("icons/x.svg").size(px(13.)).text_color(p.tertiary))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.files_search.update(cx, |s, cx| s.set_value("", window, cx));
                                    this.find_soon(cx);
                                })),
                        )
                    }),
            )
            .into_any_element()
    }

    pub(crate) fn found_el(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        self.find_text(cx)?;
        let p = self.palette.get();
        let mut list = v_flex().id("files-found").overflow_y_scroll().py_1();
        let Some(found) = &self.found else { return Some(list) };
        if found.files.is_empty() {
            return Some(list.child(self.quiet("Nothing matches.")));
        }
        let mono = theme::mono();
        for f in &found.files {
            let (name, dir) = split_path(&f.path);
            let open = self.ws.file.as_ref().is_some_and(|o| o.path == f.path);
            let path = f.path.clone();
            list = list.child(
                h_flex()
                    .id(ElementId::from(SharedString::from(format!("found-{}", f.path))))
                    .test_support()
                    .aria_label(SharedString::from(f.path.clone()))
                    .h(px(26.))
                    .mx_1()
                    .px_2()
                    .gap(theme::z(6.))
                    .flex_shrink_0()
                    .rounded(px(theme::R_TILE))
                    .cursor_pointer()
                    .when(open, |d| d.bg(p.selection))
                    .when(!open, |d| d.hover(|d| d.bg(p.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_found(path.clone(), None, cx)))
                    .child(Icon::empty().path(format!("icons/{}.svg", file_icon(name))).size(theme::z(14.)).text_color(p.tertiary))
                    .child(div().flex_shrink_0().max_w(relative(0.7)).truncate().set(Type::Callout).text_color(p.label).child(name.to_owned()))
                    .child(div().flex_1().min_w_0().truncate().set(Type::Subheadline).text_color(p.tertiary).child(dir.to_owned())),
            );
            for l in &f.lines {
                let (path, line) = (f.path.clone(), l.line);
                let bold = matches_in(&l.text, &found.text).into_iter().map(|r| (r, gpui_kit::HighlightStyle { color: Some(p.label), font_weight: Some(FontWeight::SEMIBOLD), background_color: Some(p.selection), ..Default::default() }));
                list = list.child(
                    h_flex()
                        .id(ElementId::from(SharedString::from(format!("found-{}-{}", f.path, l.line))))
                        .test_support()
                        .aria_label(SharedString::from(format!("Line {}: {}", l.line, l.text)))
                        .h(px(LINE_H))
                        .mx_1()
                        .px_2()
                        .gap(theme::z(8.))
                        .flex_shrink_0()
                        .rounded(px(theme::R_TILE))
                        .cursor_pointer()
                        .hover(|d| d.bg(p.hover))
                        .on_click(cx.listener(move |this, _, _, cx| this.open_found(path.clone(), Some(line), cx)))
                        .child(div().w(theme::z(34.)).flex_shrink_0().text_right().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.tertiary).child(l.line.to_string()))
                        .child(div().flex_1().min_w_0().truncate().font_family(mono.clone()).text_size(px(11.5)).text_color(p.secondary).child(gpui_kit::StyledText::new(l.text.clone()).with_highlights(bold))),
                );
            }
        }
        if found.more {
            list = list.child(self.quiet("There's more. Type more to narrow it."));
        }
        Some(list)
    }
}

#[cfg(test)]
mod tests {
    use super::matches_in;

    #[test]
    fn a_match_is_marked_wherever_it_is_and_never_splits_a_letter() {
        assert_eq!(matches_in("let Coupon = coupon;", "coupon"), [4..10, 13..19]);
        assert!(matches_in("İstanbul coupon", "coupon").is_empty());
        assert!(matches_in("anything", "  ").is_empty());
    }
}
