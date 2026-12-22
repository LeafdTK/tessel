use super::*;
use crate::theme::{ButtonKind, CONTROL_H, R_CARD, R_CONTROL};
use gpui_kit::base::test_support::Observed;
use gpui_kit::component::Icon;

pub(crate) fn card_bg(p: &Palette) -> Hsla {
    if crate::glass::liquid() && p.dark {
        p.fill
    } else {
        p.raised
    }
}

pub(crate) fn frame(p: &Palette) -> Div {
    v_flex().flex_shrink_0().rounded(theme::z(R_CARD)).border_1().border_color(p.separator).bg(card_bg(p))
}

pub(crate) fn card(p: &Palette, id: &'static str, title: &'static str, actions: Vec<AnyElement>) -> Observed<Stateful<Div>> {
    frame(p)
        .id(id)
        .test_support()
        .child(
            h_flex()
                .min_h(theme::z(48.))
                .px(theme::z(16.))
                .gap(theme::z(8.))
                .child(div().flex_1().min_w_0().set(Type::Headline).text_color(p.label).child(title))
                .children(actions),
        )
}

pub(crate) fn card_body() -> Div {
    v_flex().px(theme::z(16.)).pb(theme::z(4.))
}

pub(crate) fn rows(all: Div) -> Div {
    v_flex().overflow_hidden().child(div().mt(px(-1.)).child(all))
}

pub(crate) fn line(p: &Palette, id: String, first: bool) -> Observed<Stateful<Div>> {
    h_flex().id(ElementId::from(SharedString::from(id))).test_support().min_h(theme::z(48.)).py(theme::z(8.)).gap(theme::z(12.)).when(!first, |d| d.border_t_1().border_color(p.separator))
}

pub(crate) fn line_text(p: &Palette, title: String, detail: String) -> Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .gap(theme::z(2.))
        .child(div().set(Type::Body).text_color(p.label).truncate().child(title))
        .when(!detail.is_empty(), |d| d.child(div().set(Type::Subheadline).text_color(p.secondary).truncate().child(detail)))
}

pub(crate) fn line_code(p: &Palette, code: String, detail: String) -> Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .gap(theme::z(2.))
        .child(div().set(Type::Code).text_color(p.label).truncate().child(code))
        .child(div().set(Type::Subheadline).text_color(p.secondary).truncate().child(detail))
}

pub(crate) fn button(p: &Palette, id: impl Into<SharedString>, label: &'static str, icon: Option<&str>, kind: ButtonKind) -> Observed<Stateful<Div>> {
    theme::button(p, id, label, icon, kind).test_support()
}

pub(crate) fn icon_button(p: &Palette, id: String, icon: &str) -> Observed<Stateful<Div>> {
    theme::button(p, id, "", Some(icon), ButtonKind::Ghost).w(theme::z(CONTROL_H)).px_0().text_color(p.secondary).test_support()
}

pub(crate) fn empty(p: &Palette, text: &'static str) -> Div {
    div().pb(theme::z(12.)).set(Type::Subheadline).text_color(p.secondary).child(text)
}

pub(crate) fn inset(p: &Palette, id: &'static str) -> Observed<Stateful<Div>> {
    v_flex()
        .id(id)
        .test_support()
        .flex_shrink_0()
        .mb(theme::z(12.))
        .p(theme::z(12.))
        .gap(theme::z(10.))
        .rounded(theme::z(theme::nested(R_CARD, 4.)))
        .bg(p.fill)
}

pub(crate) fn field(p: &Palette, label: &'static str, input: impl IntoElement) -> Div {
    v_flex().flex_1().min_w_0().gap(theme::z(4.)).child(div().set(Type::Subheadline).font_weight(FontWeight::MEDIUM).text_color(p.secondary).child(label)).child(input)
}

pub(crate) fn input(p: &Palette, state: &Entity<InputState>, id: impl Into<SharedString>) -> Input {
    Input::new(state).id(id.into()).small().min_h(theme::z(CONTROL_H)).rounded(theme::z(R_CONTROL)).bg(p.window).border_color(p.separator).set(Type::Body)
}

pub(crate) fn code_input(p: &Palette, state: &Entity<InputState>, id: impl Into<SharedString>) -> Input {
    input(p, state, id).set(Type::Code)
}

pub(crate) fn badge(p: &Palette, text: &'static str) -> Div {
    div().flex_shrink_0().px(theme::z(8.)).h(theme::z(20.)).flex().items_center().rounded(theme::z(theme::by_height(20.))).bg(p.fill).set(Type::Subheadline).text_color(p.secondary).child(text)
}

pub(crate) fn edge(p: &Palette) -> Div {
    div().rounded(theme::z(R_CONTROL)).border_1().border_color(p.separator).bg(p.window)
}

pub(crate) fn add_button(p: &Palette, id: &'static str, label: &'static str) -> Observed<Stateful<Div>> {
    button(p, id, label, Some("plus"), ButtonKind::Secondary)
}

pub(crate) fn row_icon(p: &Palette, icon: &'static str) -> Icon {
    Icon::empty().path(icon).size(theme::z(16.)).text_color(p.secondary)
}

pub(crate) const DIALOG_PAD: f32 = 20.;

pub(crate) fn dialog_head(p: &Palette, title: impl Into<SharedString>, end: Option<AnyElement>) -> Div {
    h_flex()
        .h(theme::z(52.))
        .flex_shrink_0()
        .px(theme::z(DIALOG_PAD))
        .gap(theme::z(12.))
        .border_b_1()
        .border_color(p.separator)
        .child(div().flex_1().min_w_0().truncate().set(Type::Title).text_color(p.label).child(title.into()))
        .children(end)
}

pub(crate) fn dialog_body(id: &'static str, body: impl IntoElement) -> Stateful<Div> {
    v_flex().id(id).flex_shrink(1.).min_h_0().overflow_y_scroll().p(theme::z(DIALOG_PAD)).child(body)
}

pub(crate) fn dialog_foot() -> Div {
    h_flex().flex_shrink_0().justify_end().gap(theme::z(8.)).px(theme::z(DIALOG_PAD)).pb(theme::z(DIALOG_PAD))
}

pub(crate) fn pick_card(p: &Palette, id: SharedString, icon: &str, name: &'static str, about: &'static str, on: bool) -> Observed<Stateful<Div>> {
    h_flex()
        .id(id)
        .test_support()
        .flex_1()
        .min_w_0()
        .items_start()
        .p(theme::z(12.))
        .gap(theme::z(8.))
        .rounded(theme::z(R_CARD))
        .border_1()
        .border_color(if on { p.accent } else { p.separator })
        .when(on, |d| d.bg(p.accent.opacity(0.06)))
        .when(!on, |d| d.hover(|d| d.bg(p.hover)))
        .child(Icon::empty().path(format!("icons/{icon}.svg")).size(theme::z(16.)).flex_shrink_0().text_color(p.secondary))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(theme::z(2.))
                .child(div().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child(name))
                .child(div().set(Type::Subheadline).text_color(p.secondary).child(about)),
        )
}
