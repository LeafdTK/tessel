use super::*;
use gpui_kit::component::Icon;

const LEAST: Duration = Duration::from_secs(8);
const PER_CHAR: Duration = Duration::from_millis(70);
const BELOW_BAR: f32 = 52.;

#[derive(Default)]
pub(crate) struct Notice {
    said: Option<String>,
    left: Duration,
    told: Option<String>,
    about: Option<(String, SessionId)>,
    pub(crate) layout_closed: bool,
}

impl Notice {
    pub fn tick(&mut self, now_says: Option<&str>, looking: bool, passed: Duration) -> bool {
        if self.said.as_deref() != now_says {
            self.said = now_says.map(str::to_owned);
            self.left = now_says.map_or(Duration::ZERO, |s| LEAST.max(PER_CHAR * s.chars().count() as u32));
            return false;
        }
        if self.said.is_none() || !looking {
            return false;
        }
        self.left = self.left.saturating_sub(passed);
        self.left.is_zero()
    }
}

impl Shell {
    pub(crate) fn notice_tick(&mut self) {
        let looking = self.window_active && !self.notice_hovered;
        if self.notice.tick(self.error.as_deref(), looking, Duration::from_secs(1)) {
            self.error = None;
            self.notice = Notice { layout_closed: self.notice.layout_closed, ..Default::default() };
        }
    }

    pub(crate) fn say(&mut self, what: impl Into<String>) {
        let what = what.into();
        self.notice.told = Some(what.clone());
        self.error = Some(what);
    }

    pub(crate) fn failed_in(&mut self, chat: Option<SessionId>, said: String) {
        self.notice.about = chat.map(|id| (said.clone(), id));
        self.error = Some(said);
    }

    pub(crate) fn notice_chat(&self) -> Option<String> {
        let (said, id) = self.notice.about.as_ref()?;
        self.model.summary(*id).filter(|_| self.error.as_ref() == Some(said)).map(|s| s.goal.clone())
    }

    pub(crate) fn notice_floats(&self) -> bool {
        self.overview || self.settings_open || self.sheet.is_some() || self.flow_open() || self.wf_form.is_some() || self.ui.find(crate::ui::Kind::Panes).is_none()
    }

    pub(crate) fn with_notices(&self, body: impl IntoElement, cx: &mut Context<Self>) -> Div {
        div()
            .relative()
            .size_full()
            .child(body)
            .children((!self.notice_floats()).then(|| self.notices(cx)).flatten().map(|n| {
                let low = self.factory_view && self.factory_on() && !matches!(self.stage_focus(), super::stage::Focus::Talk);
                h_flex().absolute().map(|d| if low { d.bottom(theme::z(super::frame::GUTTER)) } else { d.top(theme::z(BELOW_BAR)) }).left_0().right_0().px(theme::z(12.)).justify_center().child(
                    div().relative().min_w_0().child(n).child(canvas(|b, _, _| super::browser::floating_at(b), |_, _, _, _| {}).absolute().inset_0()),
                )
            }))
    }

    pub(crate) fn notices(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette.get();
        let said = self.error.clone().filter(|_| self.ui.find(crate::ui::Kind::Error).is_none());
        let failed = said != self.notice.told;
        let notice = said.map(|said| {
            let ask = said.clone();
            notice_card(&p, "notice", self.notice_chat(), said, failed)
                .on_hover(cx.listener(|this, on: &bool, _, _| this.notice_hovered = *on))
                .when(failed, |d| {
                    d.child(theme::button(&p, "notice-ask", "Ask the agent", None, theme::ButtonKind::Secondary).h(px(24.)).test_support().on_click(cx.listener(move |this, _, window, cx| this.ask_about(&ask, window, cx))))
                })
                .child(close(&p, "notice-close").on_click(cx.listener(|this, _, _, cx| this.close_notice(cx))))
        });
        let layout = self.ui_error.as_deref().filter(|_| !self.notice.layout_closed).map(|e| {
            notice_card(&p, "ui-error", Some("Layout file has a mistake".into()), plainly(e), true)
                .child(theme::button(&p, "ui-error-open", "Open ui.json", None, theme::ButtonKind::Secondary).h(px(24.)).test_support().on_click(cx.listener(|this, _, _, cx| this.open_ui_file(cx))))
                .child(close(&p, "ui-error-close").on_click(cx.listener(|this, _, _, cx| {
                    this.notice.layout_closed = true;
                    cx.notify();
                })))
        });
        (notice.is_some() || layout.is_some()).then(|| v_flex().min_w_0().items_center().gap(px(6.)).children(layout).children(notice).into_any_element())
    }

    fn close_notice(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.notice_hovered = false;
        cx.notify();
    }

    fn ask_about(&mut self, said: &str, window: &mut Window, cx: &mut Context<Self>) {
        let ask = match self.notice_chat() {
            Some(chat) => format!("Tessel said, about the chat \"{chat}\": \"{said}\" Find out why and fix it."),
            None => format!("Tessel said: \"{said}\" Find out why and fix it."),
        };
        if self.factory_view && self.factory_on() {
            self.stage_pick_now(Some("talk".into()));
            self.talk_input.update(cx, |s, cx| s.set_value(ask, window, cx));
            self.talk_focus = true;
        } else if self.show_new || self.model.open.is_none() {
            self.new_append = Some(ask);
        } else {
            self.draft_append = Some(ask);
            self.focus_composer_next = true;
        }
        self.close_notice(cx);
    }
}

fn close(p: &theme::Palette, id: &'static str) -> gpui_kit::base::test_support::Observed<Stateful<Div>> {
    let wash = p.hover;
    h_flex()
        .id(id)
        .test_support()
        .aria_label("Close")
        .flex_shrink_0()
        .size(px(24.))
        .justify_center()
        .rounded(px(theme::R_TILE))
        .text_color(p.secondary)
        .cursor_pointer()
        .hover(move |d| d.bg(wash))
        .child(Icon::empty().path("icons/x.svg").size(px(13.)))
}

fn plainly(mistake: &str) -> String {
    let said = mistake.split_once(": ").filter(|(at, _)| !at.contains(' ') || at.starts_with("root")).map_or(mistake, |(_, rest)| rest);
    let first = said.split_once(". ").map_or(said, |(first, _)| first);
    format!("{}.", super::sentence(first.trim_end_matches('.')))
}

fn notice_card(p: &theme::Palette, id: &'static str, lead: Option<String>, said: String, failed: bool) -> gpui_kit::base::test_support::Observed<Stateful<Div>> {
    h_flex()
        .id(id)
        .test_support()
        .aria_label(SharedString::from(said.clone()))
        .occlude()
        .items_start()
        .gap(px(10.))
        .max_w(px(900.))
        .min_w_0()
        .pl(px(12.))
        .pr(px(6.))
        .py(px(6.))
        .rounded(px(theme::R_CARD))
        .border_1()
        .border_color(if failed { p.failed.opacity(0.45) } else { p.separator })
        .bg(p.raised)
        .shadow_lg()
        .set(Type::Callout)
        .text_color(p.label)
        .when(failed, |d| d.child(h_flex().h(px(24.)).flex_shrink_0().child(Icon::empty().path("icons/circle-alert.svg").size(px(14.)).text_color(p.failed))))
        .child({
            let ink = if lead.is_some() { p.secondary } else { p.label };
            v_flex().flex_1().min_w_0().py(px(3.)).gap(px(2.)).children(lead.map(|l| div().w_full().truncate().font_weight(FontWeight::MEDIUM).child(l))).child(div().text_color(ink).child(said))
        })
}

#[cfg(test)]
mod tests {
    use super::{Duration, Notice, plainly};

    #[test]
    fn a_layout_mistake_reads_as_a_sentence() {
        let e = crate::ui::parse(r#"{"root": {"type": "row", "children": [{"type": "pannes"}]}}"#).unwrap_err();
        assert_eq!(plainly(&e), "There is no \"pannes\" component (did you mean \"panel\"?).");
        assert_eq!(plainly("theme.size: 3 is out of range. use \"compact\""), "3 is out of range.");
    }

    #[test]
    fn a_notice_stays_long_enough_to_read_and_waits_for_you_to_look() {
        let second = Duration::from_secs(1);
        let mut n = Notice::default();
        assert!(!n.tick(Some("No."), true, second), "just said");
        assert_eq!((0..7).filter(|_| n.tick(Some("No."), true, second)).count(), 0);
        assert!((0..60).all(|_| !n.tick(Some("No."), false, second)), "not while you're away");
        assert!(n.tick(Some("No."), true, second), "eight seconds of looking");
        let long = "a".repeat(300);
        assert!(!n.tick(Some(&long), true, second));
        assert_eq!((0..20).filter(|_| n.tick(Some(&long), true, second)).count(), 0, "a long one stays longer");
        assert!(!n.tick(None, true, second));
    }
}
