use super::starts::joined;
use super::*;
use crate::theme::ButtonKind;
use gpui_kit::component::Icon;
use tessel_proto::Request;

#[derive(Default)]
pub(crate) struct ToFix {
    of: Option<SessionId>,
    pub(crate) found: Option<tessel_proto::PrFeedback>,
    asked: std::collections::VecDeque<SessionId>,
    left_out: HashSet<String>,
    open: HashSet<String>,
    sending: Option<SessionId>,
}

impl ToFix {
    pub(crate) fn is_open(&self, key: &str) -> bool {
        self.open.contains(key)
    }

    pub(crate) fn toggle(&mut self, key: &str) {
        if !self.open.remove(key) {
            self.open.insert(key.to_owned());
        }
    }
}

struct Fix {
    id: String,
    title: String,
    detail: String,
    body: String,
    url: Option<String>,
}

const CONFLICT: &str = "conflict";

fn to_fix(f: &tessel_proto::PrFeedback) -> Vec<Fix> {
    let mut all = Vec::new();
    if f.conflicts {
        all.push(Fix { id: CONFLICT.into(), title: format!("Conflicts with {}", f.base), detail: String::new(), body: String::new(), url: None });
    }
    all.extend(f.checks.iter().map(|c| Fix { id: c.id.clone(), title: c.name.clone(), detail: "Failed check".into(), body: c.log.trim().to_owned(), url: c.url.clone() }));
    all.extend(f.comments.iter().map(|c| {
        let at = c.path.as_deref().map(|p| c.line.map_or_else(|| p.to_owned(), |l| format!("{p}:{l}"))).unwrap_or_default();
        Fix { id: c.id.clone(), title: c.text.lines().find(|l| !l.trim().is_empty()).unwrap_or("No text").trim().to_owned(), detail: joined(&[c.author.clone(), c.review.as_deref().map(sentence).unwrap_or_default(), at]), body: if c.text.trim().lines().count() > 1 || c.text.chars().count() > 60 { c.text.trim().to_owned() } else { String::new() }, url: c.url.clone() }
    }));
    all
}

impl Shell {
    pub(crate) fn ask_to_fix(&mut self, session: SessionId) {
        if !crate::bridge::STARTS_FROM.load(std::sync::atomic::Ordering::Relaxed) || self.to_fix.asked.contains(&session) {
            return;
        }
        if self.to_fix.of != Some(session) {
            self.to_fix.found = None;
            self.to_fix.left_out.clear();
            self.to_fix.open.clear();
            self.to_fix.of = Some(session);
        }
        self.to_fix.asked.push_back(session);
        self.cmd(Cmd::Ask { tag: "pr.feedback", req: Request::PrFeedback { session } });
    }

    pub(crate) fn fixes_found(&mut self, result: Result<tessel_proto::Response, String>) {
        let asked = self.to_fix.asked.pop_front();
        if asked.is_none() || asked != self.to_fix.of {
            return;
        }
        if let Ok(tessel_proto::Response::PrFeedback { feedback }) = result {
            self.to_fix.found = Some(feedback);
        }
    }

    pub(crate) fn fixes_sent(&mut self, result: Result<tessel_proto::Response, String>) {
        let Some(session) = self.to_fix.sending.take() else { return };
        match result {
            Ok(_) => {
                if self.to_fix.of == Some(session)
                    && let Some(f) = &self.to_fix.found
                {
                    self.to_fix.left_out = to_fix(f).into_iter().map(|x| x.id).collect();
                }
            }
            Err(e) => {
                self.error = Some(e);
                self.ask_to_fix(session);
            }
        }
    }

    pub(crate) fn known_failing(&self, session: SessionId) -> HashSet<String> {
        self.to_fix.found.as_ref().filter(|_| self.to_fix.of == Some(session)).map(|f| f.checks.iter().map(|c| c.name.clone()).collect()).unwrap_or_default()
    }

    pub(crate) fn fixes_waiting(&self, session: SessionId) -> bool {
        self.ws.pr.as_ref().is_none_or(|s| s.pr.is_some()) && self.to_fix.of == Some(session) && self.to_fix.found.as_ref().is_some_and(|f| !to_fix(f).is_empty())
    }

    fn send_to_fix(&mut self, cx: &mut Context<Self>) {
        let (Some(session), Some(found)) = (self.to_fix.of, &self.to_fix.found) else { return };
        let ids: Vec<String> = to_fix(found).into_iter().map(|f| f.id).filter(|id| !self.to_fix.left_out.contains(id)).collect();
        if ids.is_empty() || self.to_fix.sending.is_some() {
            return;
        }
        let queue = self.model.sessions.iter().any(|s| s.id == session && s.run_state.is_busy());
        self.to_fix.sending = Some(session);
        self.cmd(Cmd::Ask { tag: "pr.send", req: Request::PrFeedbackSend { cmd_id: uuid::Uuid::new_v4(), session, ids, text: String::new(), queue } });
        cx.notify();
    }

    pub(crate) fn to_fix_section(&self, session: SessionId, cx: &mut Context<Self>) -> Option<Div> {
        let found = self.to_fix.found.as_ref().filter(|_| self.to_fix.of == Some(session))?;
        let all = to_fix(found);
        if all.is_empty() {
            return None;
        }
        let p = self.palette.get();
        let picked = all.iter().filter(|f| !self.to_fix.left_out.contains(&f.id)).count();
        let label = if self.to_fix.sending.is_some() {
            "Sending…".to_owned()
        } else if picked == 0 {
            "Send to the agent".to_owned()
        } else {
            format!("Send {picked} to the agent")
        };
        let off = picked == 0 || self.to_fix.sending.is_some();
        let send = theme::button(&p, "fix-send", label, None, theme::when(!off, ButtonKind::Primary))
            .test_support()
            .when(!off, |b| b.on_click(cx.listener(|this, _, _, cx| this.send_to_fix(cx))));
        let mut col = v_flex().flex_shrink_0().child(self.head_row("To fix", Some(send.into_any_element())));
        for f in all {
            let (id, tick, open) = (f.id.clone(), f.id.clone(), self.to_fix.open.contains(&f.id));
            let on = !self.to_fix.left_out.contains(&f.id);
            let more = !f.body.is_empty() || f.url.is_some();
            let mut row = v_flex().child(
                h_flex()
                    .items_start()
                    .px(px(super::proof::EDGE))
                    .py(px(5.))
                    .gap_2()
                    .child(
                        gpui_kit::component::checkbox::Checkbox::new(SharedString::from(format!("fix-tick-{}", f.id))).checked(on).on_click(cx.listener(move |this, _, _, cx| {
                            if !this.to_fix.left_out.remove(&tick) {
                                this.to_fix.left_out.insert(tick.clone());
                            }
                            cx.notify();
                        })),
                    )
                    .child(
                        h_flex()
                            .id(SharedString::from(format!("fix-{}", f.id)))
                            .test_support()
                            .aria_label(SharedString::from(f.title.clone()))
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .when(more, |d| {
                                d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                                    if !this.to_fix.open.remove(&id) {
                                        this.to_fix.open.insert(id.clone());
                                    }
                                    cx.notify();
                                }))
                            })
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(div().truncate().set(Type::Callout).text_color(p.label).child(f.title.clone()))
                                    .when(!f.detail.is_empty(), |d| d.child(div().truncate().set(Type::Subheadline).text_color(p.secondary).child(f.detail.clone()))),
                            )
                            .when(more, |d| d.child(Icon::empty().path(if open { "icons/chevron-down.svg" } else { "icons/chevron-right.svg" }).size(px(12.)).flex_shrink_0().text_color(p.tertiary))),
                    ),
            );
            if open {
                let log = f.detail == "Failed check";
                let mut body = v_flex().ml(px(super::proof::INDENT)).mr_3().mb_2().gap_2();
                if !f.body.is_empty() {
                    let text = div().id(SharedString::from(format!("fix-body-{}", f.id))).test_support().max_h(px(240.)).px_2().py(px(6.)).rounded(px(theme::R_TILE)).bg(p.fill).text_color(p.label);
                    body = body.child(if log {
                        text.overflow_y_scroll().set(Type::Subheadline).font_family(theme::mono()).child(f.body.clone())
                    } else {
                        text.overflow_y_scroll().set(Type::Callout).child(f.body.clone())
                    });
                }
                if let Some(url) = f.url.clone() {
                    body = body.child(h_flex().ml(px(-12.)).child(theme::button(&p, SharedString::from(format!("fix-open-{}", f.id)), "Open on GitHub", None, ButtonKind::Ghost).test_support().on_click(move |_, _, cx| super::open_url(cx, &url))));
                }
                row = row.child(body);
            }
            col = col.child(row);
        }
        Some(col)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn what_to_fix_puts_the_conflict_first_and_names_where_a_comment_is() {
        let f = tessel_proto::PrFeedback {
            base: "main".into(),
            conflicts: true,
            checks: vec![tessel_proto::FailedCheck { id: "c1".into(), name: "unit".into(), log: "boom\n".into(), ..Default::default() }],
            comments: vec![tessel_proto::PrComment { id: "r1".into(), author: "ada".into(), text: "Round down".into(), review: Some("changes requested".into()), path: Some("src/a.rs".into()), line: Some(9), ..Default::default() }],
            ..Default::default()
        };
        let all = to_fix(&f);
        assert_eq!(all.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(), ["conflict", "c1", "r1"]);
        assert_eq!((all[1].body.as_str(), all[2].detail.as_str(), all[2].body.as_str()), ("boom", "ada · Changes requested · src/a.rs:9", ""));
    }
}
