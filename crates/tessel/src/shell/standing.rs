use super::*;
use gpui_kit::component::Icon;
use tessel_proto::{AllowRule, LimitWait, Request, Response};
use uuid::Uuid;

pub(crate) fn when(ms: u64, now: u64) -> String {
    use chrono::TimeZone as _;
    let Some(at) = chrono::Local.timestamp_millis_opt(ms as i64).single() else { return String::new() };
    at.format(if ms.saturating_sub(now) > 20 * 3_600_000 { "%a %H:%M" } else { "%H:%M" }).to_string()
}

pub(crate) fn limit_hit<'a>(wait: &LimitWait, usage: &'a [tessel_proto::UsageWindow]) -> Option<&'a tessel_proto::UsageWindow> {
    let off = |w: &tessel_proto::UsageWindow| w.resets_at.map_or(u64::MAX, |t| (t.max(0) as u64 * 1000).abs_diff(wait.until_ms));
    let near = usage.iter().filter(|w| off(w) < 10 * 60_000).min_by_key(|w| off(w));
    near.or_else(|| usage.iter().find(|w| w.status == "rejected"))
}

pub(crate) fn wait_words(limit: &str, wait: &LimitWait, queued: usize, now: u64) -> String {
    let at = when(wait.until_ms, now);
    match (queued, wait.carries_on) {
        (0, true) => format!("{limit} reached. Resumes at {at}"),
        (0, false) => format!("{limit} reached. Resets at {at}"),
        (1, _) => format!("{limit} reached. Your message goes at {at}"),
        (n, _) => format!("{limit} reached. Your {n} messages go at {at}"),
    }
}

impl Shell {
    pub(crate) fn send_now(&mut self, session: SessionId, index: usize, text: String, cx: &mut Context<Self>) {
        self.cmd(Cmd::Ask { tag: "standing", req: Request::SessionSendNow { cmd_id: Uuid::new_v4(), session, index, text } });
        cx.notify();
    }

    pub(crate) fn send_draft_now(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(s) = self.model.open_summary().filter(|s| s.run_state.is_busy() && s.waiting.is_none()) else { return false };
        let (session, text) = (s.id, self.composer.read(cx).value().trim().to_owned());
        if text.is_empty() && self.attachments.is_empty() {
            return false;
        }
        let attachments = std::mem::take(&mut self.attachments);
        self.cmd(Cmd::Send { session, text, attachments, queue: false });
        self.draft_to_set = Some(String::new());
        self.scroller.update(cx, |s, cx| s.scroll_to_end(cx));
        cx.notify();
        true
    }

    pub(crate) fn standing_answer(&mut self, result: Result<Response, String>) {
        match result {
            Ok(Response::Allowed { allowed }) => self.allowed = allowed,
            Ok(_) => {}
            Err(e) => self.error = Some(e),
        }
    }

    pub(crate) fn waiting_el(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.model.open_summary()?;
        let wait = s.waiting.as_ref()?;
        let p = self.palette.get();
        let (session, on) = (s.id, !s.carry_on_off);
        let limit = limit_hit(wait, &self.usage).map_or_else(|| "Usage limit".to_owned(), |w| super::composer::usage_name(&w.name));
        Some(
            h_flex()
                .id("limit-wait")
                .test_support()
                .w_full()
                .min_h(theme::z(28.))
                .pl(theme::z(10.5))
                .pr(theme::z(4.))
                .gap(theme::z(8.))
                .child(Icon::empty().path("icons/gauge.svg").size(theme::z(13.)).text_color(p.secondary))
                .child(div().flex_1().min_w_0().truncate().set(Type::Subheadline).text_color(p.secondary).child(wait_words(&limit, wait, s.queued.len(), now_ms())))
                .children(s.queued.is_empty().then(|| {
                    theme::button(&p, "limit-carry-on", if on { "Don't resume" } else { "Resume then" }, None, theme::ButtonKind::Ghost).test_support().on_click(cx.listener(move |this, _, _, cx| {
                        this.cmd(Cmd::Ask { tag: "standing", req: Request::SessionCarryOn { cmd_id: Uuid::new_v4(), session, on: !on } });
                        cx.notify();
                    }))
                }))
                .into_any_element(),
        )
    }

    pub(crate) fn always_el(&self, ix: usize, req: &PermissionRequest, cx: &mut Context<Self>) -> Option<AnyElement> {
        if req.always.is_empty() {
            return None;
        }
        let p = self.palette.get();
        let session = self.model.open.as_ref()?.id;
        let (request_id, rules) = (req.request_id.clone(), req.always.clone());
        let shown = |r: &AllowRule| div().px(theme::z(6.)).py(theme::z(2.)).rounded(theme::z(6.)).bg(p.label.opacity(0.05)).set(Type::Code).text_color(p.secondary).child(r.said());
        let repo = self.model.open_summary().map(crate::model::project_name).unwrap_or_default();
        Some(
            h_flex()
                .pl(px(22.))
                .gap(theme::z(6.))
                .flex_wrap()
                .set(Type::Subheadline)
                .text_color(p.tertiary)
                .child(theme::button(&p, format!("always-{ix}"), "Always allow", None, theme::ButtonKind::Secondary).test_support().on_click(cx.listener(move |this, _, _, cx| {
                    this.cmd(Cmd::Ask { tag: "standing", req: Request::PermissionAlways { cmd_id: Uuid::new_v4(), session, request_id: request_id.clone(), rules: rules.clone() } });
                    cx.notify();
                })))
                .children(req.always.iter().map(shown))
                .child(format!("in {repo}"))
                .into_any_element(),
        )
    }

    pub(crate) fn allowed_card(&self, cx: &mut Context<Self>) -> AnyElement {
        use super::cards::*;
        let p = self.palette.get();
        let mut body = card_body();
        if self.allowed.is_empty() {
            body = body.child(empty(&p, "Nothing yet."));
        }
        for (i, a) in self.allowed.iter().enumerate() {
            let id = a.id.clone();
            let icon = match a.rule.tool.as_str() {
                "Bash" => "icons/square-terminal.svg",
                "WebSearch" | "WebFetch" => "icons/globe.svg",
                _ => "icons/plug.svg",
            };
            let repo = a.repo.rsplit('/').next().unwrap_or(&a.repo).to_owned();
            body = body.child(line(&p, format!("allowed-{}", a.id), i == 0).child(row_icon(&p, icon)).child(line_code(&p, a.rule.said(), repo)).child(icon_button(&p, format!("allowed-rm-{}", a.id), "trash").on_click(cx.listener(move |this, _, _, cx| {
                this.cmd(Cmd::Ask { tag: "standing", req: Request::AllowedRemove { cmd_id: Uuid::new_v4(), id: id.clone() } });
                cx.notify();
            }))));
        }
        card(&p, "allowed-card", "Always allowed", Vec::new()).child(body).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_wait_says_what_goes_and_when() {
        let wait = |carries_on| LimitWait { until_ms: 3_600_000, carries_on };
        let said = |carries_on, queued| wait_words("5-hour limit", &wait(carries_on), queued, 0);
        assert!(said(true, 0).starts_with("5-hour limit reached. Resumes at "));
        assert!(said(false, 0).contains("Resets at"));
        assert!(said(true, 1).contains("Your message goes at") && said(true, 3).contains("Your 3 messages go at"));
        let window = |name: &str, resets_at, status: &str| tessel_proto::UsageWindow { name: name.into(), used: 0.5, resets_at: Some(resets_at), status: status.into() };
        let usage = [window("five_hour", 3_590, "rejected"), window("seven_day", 90_000, "allowed_warning")];
        assert_eq!(limit_hit(&wait(true), &usage).unwrap().name, "five_hour", "the one that lets it go on is the one it hit");
        assert_eq!(limit_hit(&LimitWait { until_ms: 90_000_000, carries_on: true }, &usage).unwrap().name, "seven_day");
        assert!(when(3 * 86_400_000, 0).len() > when(3_600_000, 0).len(), "a day is named when it isn't today");
    }
}
