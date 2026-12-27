use super::*;
use gpui_kit::component::Icon;
use gpui_kit::component::popover::Popover;
use tessel_proto::Request;

fn why_busy(s: &SessionSummary) -> Option<&'static str> {
    if s.asking.is_some() || matches!(s.run_state, RunState::NeedsPermission | RunState::NeedsInput) {
        Some("It waits on your answer")
    } else if s.run_state.is_busy() {
        Some("It's still working")
    } else if s.background_tasks > 0 || !s.tasks.is_empty() {
        Some("A command is still running")
    } else if !s.queued.is_empty() {
        Some("A message is still to send")
    } else if s.waiting.as_ref().is_some_and(|w| w.carries_on) {
        Some("It carries on at the reset")
    } else if s.run.as_ref().is_some_and(|r| !r.done()) {
        Some("Its workflow is still running")
    } else if s.proof.as_ref().is_some_and(|p| !p.verdict.done()) {
        Some("Its change is being checked")
    } else {
        None
    }
}

impl Shell {
    pub(crate) fn why_not_archive(&self, s: &SessionSummary) -> Option<&'static str> {
        match self.daemon_settings.as_ref().is_some_and(|d| d.notify.is_some()) {
            true => why_busy(s),
            false => Some("The daemon needs a restart"),
        }
    }

    pub(crate) fn archive(&mut self, session: SessionId, on: bool) {
        let tag = if on { "archive.on" } else { "archive.off" };
        self.cmd(Cmd::Ask { tag, req: Request::SessionArchive { cmd_id: uuid::Uuid::new_v4(), session, on } });
    }

    pub(crate) fn bring_back(&mut self, session: SessionId, open: bool) {
        self.talk.returns = (open && self.model.summary(session).is_some_and(|s| self.in_talk(s))).then_some(session);
        let tag = if open && self.talk.returns.is_none() { "archive.off" } else { "archive.back" };
        self.cmd(Cmd::Ask { tag, req: Request::SessionArchive { cmd_id: uuid::Uuid::new_v4(), session, on: false } });
    }

    pub(crate) fn archive_answer(&mut self, tag: &str, result: Result<tessel_proto::Response, String>, cx: &mut Context<Self>) {
        match result {
            Ok(tessel_proto::Response::Session { summary }) => {
                let id = summary.id;
                self.session_came(summary, cx);
                self.reflow_sidebar_as(false, true);
                if tag == "archive.off" {
                    self.open(id, cx);
                }
                if tag == "archive.back" && self.talk.returns.take_if(|s| *s == id).is_some() {
                    self.talk_open(Some(id), cx);
                }
            }
            Ok(_) => {}
            Err(e) => self.error = Some(format!("Couldn't {} it: {e}.", if tag == "archive.on" { "archive" } else { "restore" })),
        }
        cx.notify();
    }

    pub(crate) fn session_came(&mut self, summary: SessionSummary, cx: &mut Context<Self>) -> bool {
        let id = summary.id;
        let leaves = summary.archived_ms.is_some() && self.model.sessions.iter().any(|s| s.id == id);
        let beside = leaves.then(|| self.tab_beside(id)).flatten();
        let newly = self.model.update_session(summary);
        self.reflow_sidebar();
        if leaves {
            self.leave_chat(id, beside, cx);
        }
        newly
    }

    pub(crate) fn tab_beside(&self, id: SessionId) -> Option<SessionId> {
        let tabs = self.tabs_beside(id);
        let at = tabs.iter().position(|s| s.id == id)?;
        tabs.get(at + 1).or(at.checked_sub(1).and_then(|i| tabs.get(i))).map(|s| s.id)
    }

    pub(crate) fn leave_chat(&mut self, id: SessionId, beside: Option<SessionId>, cx: &mut Context<Self>) {
        self.views.retain(|_, v| v.session != id);
        if self.model.open.as_ref().is_none_or(|o| o.id != id) {
            return;
        }
        match beside {
            Some(next) => self.open(next, cx),
            None => self.show_new = true,
        }
    }

    pub(crate) fn archived_el(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.model.open_summary().filter(|s| s.archived_ms.is_some())?;
        let p = self.palette.get();
        let session = s.id;
        Some(
            h_flex()
                .id("archived-chat")
                .test_support()
                .w_full()
                .min_h(theme::z(28.))
                .pl(theme::z(10.5))
                .pr(theme::z(4.))
                .gap(theme::z(8.))
                .child(Icon::empty().path("icons/archive.svg").size(theme::z(13.)).text_color(p.secondary))
                .child(div().flex_1().min_w_0().truncate().set(Type::Subheadline).text_color(p.secondary).child("Archived"))
                .child(theme::button(&p, "archived-chat-restore", "Restore", None, theme::ButtonKind::Secondary).test_support().on_click(cx.listener(move |this, _, _, cx| {
                    this.archive(session, false);
                    cx.notify();
                })))
                .into_any_element(),
        )
    }

    pub(crate) fn archived_row(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.model.archived.is_empty() {
            return None;
        }
        let p = self.palette.get();
        let me = cx.entity().downgrade();
        let popover = Popover::new("archived-popover")
            .rounded(theme::z(theme::R_FLOAT))
            .p_0()
            .anchor(Anchor::BottomLeft)
            .trigger(shelf_trigger(&p, "nav-archived", "archive", "Archived", self.model.archived.len(), !self.show_new && !self.overview && self.model.open_summary().is_some_and(|s| s.archived_ms.is_some())))
            .content(move |_, _, cx| {
                let popover = cx.entity();
                let Some(shell) = me.upgrade() else { return div().into_any_element() };
                let this = shell.read(cx);
                let p = this.palette.get();
                let act = |f: fn(&mut Shell, SessionId, &mut Context<Shell>), id: SessionId, close: bool| {
                    let (me, popover) = (me.clone(), popover.clone());
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        cx.stop_propagation();
                        if close {
                            popover.update(cx, |st, cx| st.dismiss(window, cx));
                        }
                        let _ = me.update(cx, |this, cx| f(this, id, cx));
                    }
                };
                let mut list = v_flex().id("archived-list").max_h(px(420.)).overflow_y_scroll().gap(px(2.));
                for s in &this.model.archived {
                    let id = s.id;
                    let armed = this.confirm_delete == Some(id);
                    let about = format!("{} · archived {}", project_name(s), super::sidebar::ago(s.archived_ms.unwrap_or_default()));
                    list = list.child(
                        shelf_item(format!("archived-{id}"))
                            .cursor_pointer()
                            .hover(|d| d.bg(p.hover))
                            .on_click(act(|this, id, cx| this.open(id, cx), id, true))
                            .test_support()
                            .child(shelf_words(&p, s.goal.clone(), about))
                            .child(theme::button(&p, format!("archived-{id}-restore"), "Restore", None, theme::ButtonKind::Secondary).test_support().on_click(act(|this, id, _| this.archive(id, false), id, true)))
                            .child(
                                theme::delete_button(&p, format!("archived-{id}-delete"), "Delete", armed)
                                    .test_support()
                                    .on_click(act(|this, id, cx| this.delete(id, cx), id, false)),
                            ),
                    );
                }
                v_flex().w(px(540.)).p(px(6.)).child(list).into_any_element()
            });
        Some(popover.into_any_element())
    }
}

pub(crate) fn shelf_trigger(p: &Palette, id: &'static str, icon: &str, label: &'static str, n: usize, on: bool) -> Button {
    let row = h_flex()
        .id(id)
        .test_support()
        .w_full()
        .h(theme::z(30.))
        .px(theme::z(theme::SIDE_PAD))
        .gap(theme::z(theme::SIDE_GAP))
        .rounded(theme::z(theme::by_height(30.)))
        .aria_selected(on)
        .when(on, |d| d.bg(p.selection))
        .child(theme::side_icon(p, icon))
        .child(div().flex_1().set(Type::Body).font_weight(FontWeight::NORMAL).text_color(p.label).child(label))
        .child(theme::count_pill(p, n.to_string(), false));
    Button::new(SharedString::from(format!("{id}-open"))).ghost().w_full().h_auto().p_0().rounded(theme::z(theme::by_height(30.))).child(row)
}

pub(crate) fn shelf_item(id: String) -> gpui_kit::Stateful<Div> {
    h_flex().id(SharedString::from(id)).px(px(8.)).py(px(6.)).gap(px(8.)).rounded(px(theme::R_TILE))
}

pub(crate) fn shelf_words(p: &Palette, title: String, about: String) -> Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .child(div().truncate().set(Type::Body).text_color(p.label).child(title))
        .child(div().truncate().set(Type::Subheadline).text_color(p.tertiary).child(about))
}
