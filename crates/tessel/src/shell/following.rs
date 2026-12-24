use super::frame::{self, Mark};
use super::*;
use gpui_kit::component::Icon;
use tessel_proto::{PrStanding, PrWatch};

fn mark_of(s: PrStanding) -> Option<Mark> {
    match s {
        PrStanding::Running => Some(Mark::Checking),
        PrStanding::Passed | PrStanding::Merged => Some(Mark::Done),
        PrStanding::Failed | PrStanding::Conflicts => Some(Mark::Failed),
        _ => None,
    }
}

pub(crate) fn standing_words(w: &PrWatch) -> String {
    let n = w.number;
    match w.standing {
        PrStanding::Merged => format!("#{n} merged"),
        PrStanding::Closed => format!("#{n} closed"),
        PrStanding::Failed => format!("#{n} failed"),
        PrStanding::Conflicts => format!("#{n} conflicts"),
        _ if w.merge => format!("#{n} merges when ready"),
        _ => format!("#{n}"),
    }
}

pub(crate) fn on_its_way(w: &PrWatch) -> bool {
    match w.standing {
        PrStanding::Running => true,
        PrStanding::Merged | PrStanding::Closed | PrStanding::Failed | PrStanding::Conflicts => false,
        _ => w.merge,
    }
}

pub(crate) fn trouble(w: &PrWatch) -> Option<String> {
    let n = w.number;
    match w.standing {
        PrStanding::Failed => Some(match w.failed.as_slice() {
            [] => format!("A check failed on #{n}"),
            [one] => format!("{one} failed on #{n}"),
            all if all.iter().take(2).map(|f| f.chars().count()).sum::<usize>() > 28 => format!("{} checks failed on #{n}", all.len()),
            [a, b] => format!("{a} and {b} failed on #{n}"),
            [a, b, rest @ ..] => format!("{a}, {b} and {} more failed on #{n}", rest.len()),
        }),
        PrStanding::Conflicts => Some(format!("#{n} conflicts with its base branch")),
        _ => None,
    }
}

impl Shell {
    pub(crate) fn fix_pr(&mut self, session: SessionId, cx: &mut Context<Self>) {
        self.cmd(Cmd::Ask { tag: "pr.fix", req: tessel_proto::Request::PrFeedbackSend { cmd_id: uuid::Uuid::new_v4(), session, ids: Vec::new(), text: String::new(), queue: true } });
        if let Some(a) = self.model.summary(session).and_then(|s| s.attention.as_ref()) {
            let seq = a.seq;
            self.cmd(Cmd::MarkSeen { session, seq });
        }
        cx.notify();
    }

    pub(crate) fn pr_chip(&self, tight: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.show_new {
            return None;
        }
        let w = self.model.open_summary()?.pr.clone()?;
        let p = self.palette.get();
        let lead = match mark_of(w.standing) {
            Some(m) => frame::mark(m, false, &p),
            None => div().child(Icon::empty().path("icons/git-pull-request.svg").size(theme::z(12.)).text_color(p.secondary)),
        };
        let words = if tight || trouble(&w).is_some() { format!("#{}", w.number) } else { standing_words(&w) };
        Some(
            h_flex()
                .id("pr-chip")
                .test_support()
                .aria_label(SharedString::from(standing_words(&w)))
                .h(theme::z(24.))
                .px(theme::z(8.))
                .flex_shrink_0()
                .gap(theme::z(6.))
                .rounded(theme::z(theme::R_TILE))
                .border_1()
                .border_color(p.separator)
                .cursor_pointer()
                .hover(|d| d.bg(p.hover))
                .on_click(cx.listener(move |_, _, _, cx| super::open_url(cx, &w.url)))
                .child(lead)
                .child(div().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(words))
                .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new("Open the pull request").build(window, cx))
                .into_any_element(),
        )
    }

    pub(crate) fn pr_strip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.model.open_summary().filter(|s| !self.show_new && !s.run_state.is_busy() && !self.checks_visible())?;
        let w = s.pr.as_ref()?;
        let text = trouble(w)?;
        let conflicts = w.standing == PrStanding::Conflicts;
        let id = s.id;
        let kind = if self.task_asks(s).is_some() { theme::ButtonKind::Secondary } else { theme::ButtonKind::Primary };
        let p = self.palette.get();
        Some(
            h_flex()
                .id("pr-strip")
                .test_support()
                .pb(theme::z(8.))
                .gap(theme::z(8.))
                .items_center()
                .set(Type::Callout)
                .child(frame::mark(Mark::Failed, false, &p))
                .child(div().flex_1().min_w_0().truncate().text_color(p.label).child(text))
                .child(theme::button(&p, "pr-look", "Show checks", None, theme::ButtonKind::Ghost).test_support().on_click(cx.listener(|this, _, _, cx| this.show_checks(cx))))
                .child(theme::button(&p, "pr-fix", if conflicts { "Fix conflicts" } else { "Fix checks" }, None, kind).test_support().on_click(cx.listener(move |this, _, _, cx| this.fix_pr(id, cx))))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{on_its_way, standing_words, trouble};
    use tessel_proto::{PrStanding, PrWatch};

    #[test]
    fn a_followed_pull_request_says_what_is_wrong_in_a_line() {
        let w = |standing, failed: &[&str], merge| PrWatch { url: "https://github.com/a/b/pull/42".into(), number: 42, standing, failed: failed.iter().map(|f| f.to_string()).collect(), merge };
        assert_eq!(trouble(&w(PrStanding::Failed, &["test"], false)).as_deref(), Some("test failed on #42"));
        assert_eq!(trouble(&w(PrStanding::Failed, &["test", "lint", "e2e"], false)).as_deref(), Some("test, lint and 1 more failed on #42"));
        assert_eq!(trouble(&w(PrStanding::Running, &[], true)), None);
        assert_eq!(standing_words(&w(PrStanding::Running, &[], true)), "#42 merges when ready");
        assert_eq!(standing_words(&w(PrStanding::Merged, &[], false)), "#42 merged");
        assert!(on_its_way(&w(PrStanding::Running, &[], false)) && on_its_way(&w(PrStanding::Passed, &[], true)));
        assert!(!on_its_way(&w(PrStanding::Passed, &[], false)), "nothing moves until you merge it");
        assert!(!on_its_way(&w(PrStanding::Merged, &[], true)) && !on_its_way(&w(PrStanding::Failed, &["test"], true)));
    }
}
