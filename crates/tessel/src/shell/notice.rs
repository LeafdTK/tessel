use super::*;
use gpui_kit::component::Icon;

const LEAST: Duration = Duration::from_secs(8);
const PER_CHAR: Duration = Duration::from_millis(70);

#[derive(Default)]
pub(crate) struct Notice {
    said: Option<String>,
    left: Duration,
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
            self.notice = Notice::default();
        }
    }

    pub(crate) fn notice_el(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let said = self.error.clone().filter(|_| self.ui.find(crate::ui::Kind::Error).is_none())?;
        let p = self.palette.get();
        let side = self.drawer("sidebar").map_or(0., |d| d.w.value());
        Some(
            h_flex()
                .absolute()
                .top(px(10.))
                .left(px(side))
                .right_0()
                .px_4()
                .justify_center()
                .child(
                    h_flex()
                        .id("notice")
                        .test_support()
                        .aria_label(SharedString::from(said.clone()))
                        .occlude()
                        .items_start()
                        .gap(px(10.))
                        .max_w(px(760.))
                        .pl(px(14.))
                        .pr(px(8.))
                        .py(px(5.))
                        .rounded(px(theme::R_CARD))
                        .border_1()
                        .border_color(p.separator)
                        .bg(p.window)
                        .shadow_md()
                        .set(Type::Callout)
                        .text_color(p.label)
                        .on_hover(cx.listener(|this, on: &bool, _, _| this.notice_hovered = *on))
                        .child(div().min_w_0().py(px(2.)).child(said))
                        .child(
                            h_flex()
                                .id("notice-close")
                                .test_support()
                                .aria_label("Close")
                                .flex_shrink_0()
                                .size(px(22.))
                                .justify_center()
                                .rounded(px(theme::R_TILE))
                                .text_color(p.secondary)
                                .cursor_pointer()
                                .hover(move |d| d.bg(p.hover))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.error = None;
                                    this.notice_hovered = false;
                                    cx.notify();
                                }))
                                .child(Icon::empty().path("icons/x.svg").size(px(13.))),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Duration, Notice};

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
