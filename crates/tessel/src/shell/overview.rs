use super::*;
use gpui_kit::component::Icon;

const DETAIL_AT: f32 = 620.;
const PROJECT_AT: f32 = 760.;
const TEXT_GAP: f32 = 16.;

fn lane(m: Mark) -> frame::Mark {
    match m {
        Mark::Diamond(_) | Mark::Cross(_) => frame::Mark::Needs,
        Mark::Fix(_) => frame::Mark::Fix,
        Mark::Working(_) | Mark::Dot(_) => frame::Mark::Working,
        Mark::Check(_) | Mark::Ring(_) => frame::Mark::Done,
        Mark::Task(kind) => kind.band(),
    }
}

impl Shell {
    pub fn toggle_overview(&mut self, cx: &mut Context<Self>) {
        if self.overview {
            self.close_overview(None, cx);
        } else {
            self.open_overview(cx);
        }
    }

    pub fn open_overview(&mut self, cx: &mut Context<Self>) {
        self.overview = true;
        self.focus_overview = true;
        self.factory_view = false;
        self.card_order = self.model.cards(self.shown.rows());
        let open = self.model.open.as_ref().map(|o| o.id);
        self.overview_cursor = open.and_then(|id| self.overview_order().iter().position(|c| *c == id)).unwrap_or(0);
        self.overview_fade.to(1.0, SMOOTH);
        cx.notify();
    }

    pub fn close_overview(&mut self, chosen: Option<SessionId>, cx: &mut Context<Self>) {
        if !self.overview {
            return;
        }
        self.leave_overview();
        if let Some(id) = chosen {
            self.open(id, cx);
        }
        cx.notify();
    }

    pub(crate) fn leave_overview(&mut self) {
        if self.overview {
            self.overview = false;
            self.overview_fade.to(0.0, SMOOTH);
        }
    }

    pub fn overview_move(&mut self, by: i32, cx: &mut Context<Self>) {
        if self.overview {
            let last = self.overview_order().len().saturating_sub(1);
            self.overview_cursor = self.overview_cursor.saturating_add_signed(by as isize).min(last);
            cx.notify();
        }
    }

    pub fn overview_open_cursor(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.overview_order().get(self.overview_cursor).copied().filter(|_| self.overview) {
            self.close_overview(Some(id), cx);
        }
    }

    pub(crate) fn chats_needing(&self) -> usize {
        let (p, now) = (self.palette.get(), now_ms());
        self.model.sessions.iter().filter(|s| s.archived_ms.is_none() && !super::later::asleep_session(s, now) && lane(self.chat_state(s, &p)) == frame::Mark::Needs).count()
    }

    fn overview_order(&self) -> Vec<SessionId> {
        let p = self.palette.get();
        let mut all: Vec<((frame::Mark, Millis), SessionId)> = self
            .card_order
            .iter()
            .filter_map(|id| {
                let s = self.model.summary(*id)?;
                let lane = lane(self.chat_state(s, &p));
                let since = if lane == frame::Mark::Needs { wants(s).and_then(|_| crate::model::wants_since(s)).unwrap_or(s.updated_ms.max(s.created_ms)) } else { 0 };
                Some(((lane, since), *id))
            })
            .collect();
        all.sort_by_key(|(at, _)| *at);
        all.into_iter().map(|(_, id)| id).collect()
    }

    pub(crate) fn overview_layer(&self, now: Millis, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette.get();
        let fade = self.overview_fade.value().clamp(0.0, 1.0);
        let compact = self.ui.theme.compact.unwrap_or(false);
        let shut = self.drawer("sidebar").is_none_or(|d| !d.open);
        let at = self.pane_area.get().unwrap_or(Bounds::new(point(px(0.), px(0.)), size(px(self.viewport.0), px(self.viewport.1))));
        let head = self
            .drag_region("overview-titlebar", cx)
            .flex()
            .items_center()
            .flex_shrink_0()
            .w_full()
            .h(px(panes::HEADER_H))
            .gap(theme::z(8.))
            .pl(px(if shut && !self.fullscreen { theme::WINDOW_BUTTONS_W + 4. } else { 12. }))
            .pr(theme::z(frame::GUTTER))
            .border_b_1()
            .border_color(p.separator)
            .when(self.drawer("sidebar").is_some(), |d| {
                d.child(
                    Button::new("overview-sidebar")
                        .ghost()
                        .small()
                        .icon(Icon::empty().path("icons/panel-left.svg"))
                        .tooltip(if shut { "Show sidebar" } else { "Hide sidebar" })
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx))),
                )
            })
            .child(div().flex_1().min_w_0().px(theme::z(6.)).truncate().set(Type::Body).font_weight(FontWeight::SEMIBOLD).text_color(p.label).child("All chats"))
            .child(theme::button(&p, "overview-new", "New chat", Some("plus"), theme::ButtonKind::Secondary).test_support().on_click(cx.listener(|this, _, _, cx| this.show_new_session(cx))));
        let order = self.overview_order();
        let mut list = v_flex().id("overview-list").flex_1().min_h_0().w_full().overflow_y_scroll();
        if order.is_empty() {
            list = list.child(div().id("overview-empty").test_support().w_full().py(theme::z(48.)).flex().justify_center().set(Type::Body).text_color(p.secondary).child("No chats yet"));
        }
        let many = self.model.sessions.iter().map(project_name).collect::<std::collections::HashSet<_>>().len() > 1;
        let wide = f32::from(at.size.width);
        let lanes: Vec<(frame::Mark, &SessionSummary)> = order.iter().filter_map(|id| self.model.summary(*id)).map(|s| (lane(self.chat_state(s, &p)), s)).collect();
        let mut ix = 0;
        for part in lanes.chunk_by(|a, b| a.0 == b.0) {
            let kind = part[0].0;
            list = list.child(frame::band(&p, Some(frame::mark(kind, false, &p)), kind.name(), Some(part.len())).gap(theme::z(TEXT_GAP)));
            for (_, s) in part {
                list = list.child(self.overview_row(s, self.overview && ix == self.overview_cursor, wide, many, now, cx));
                ix += 1;
            }
        }
        v_flex()
            .id("overview-layer")
            .absolute()
            .left(at.origin.x)
            .top(at.origin.y)
            .w(at.size.width)
            .h(at.size.height)
            .occlude()
            .track_focus(&self.overview_focus)
            .key_context("Overview")
            .on_action(cx.listener(|this, _: &crate::CloseOverview, _, cx| this.close_overview(None, cx)))
            .on_action(cx.listener(|this, _: &crate::OverviewOpen, _, cx| this.overview_open_cursor(cx)))
            .on_action(cx.listener(|this, _: &crate::OverviewLeft, _, cx| this.overview_move(-1, cx)))
            .on_action(cx.listener(|this, _: &crate::OverviewRight, _, cx| this.overview_move(1, cx)))
            .on_action(cx.listener(|this, _: &crate::OverviewUp, _, cx| this.overview_move(-1, cx)))
            .on_action(cx.listener(|this, _: &crate::OverviewDown, _, cx| this.overview_move(1, cx)))
            .when(!compact, |d| d.rounded(px(theme::R_PANEL)).border_1().border_color(p.separator))
            .overflow_hidden()
            .bg(p.window)
            .opacity(fade)
            .child(head)
            .children(self.notice_at(super::notice::Home::Overview, cx))
            .child(list)
    }

    fn overview_row(&self, s: &SessionSummary, focused: bool, wide: f32, many: bool, now: Millis, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let sid = s.id;
        let state = self.chat_state(s, &p);
        let (what, time) = row_lines(s, s.attention.is_some(), now, &self.usage);
        let what = self.with_fixes(s, what);
        let why = card_reason(s).map(|w| w.replace('`', ""));
        let detail = match why {
            Some(why) if wants(s) == Some(Want::Blocked) => why,
            Some(why) if s.asking.is_some() => why,
            Some(why) => format!("{what}: {why}"),
            None => what,
        };
        let code = !matches!(state, Mark::Task(_)) && super::request(s).is_some_and(|(_, code)| code);
        let detail = match state {
            Mark::Task(_) => self.tasks.iter().find(|t| t.session == Some(sid)).map_or(detail, |t| self.run_line(t)),
            _ => detail,
        };
        frame::row(&p, format!("card-{sid}"))
            .aria_label(SharedString::from(format!("{}, {detail}", s.goal)))
            .h(theme::z(frame::ROW_H))
            .gap(theme::z(TEXT_GAP))
            .cursor_pointer()
            .when(focused, |d| d.relative().child(div().absolute().left(theme::z(6.)).right(theme::z(6.)).top(theme::z(3.)).bottom(theme::z(3.)).rounded(theme::z(theme::R_CONTROL)).bg(p.selection)))
            .on_click(cx.listener(move |this, _, _, cx| this.close_overview(Some(sid), cx)))
            .child(mark(state))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(theme::z(10.))
                    .items_center()
                    .child(div().flex_shrink(1.0).min_w_0().truncate().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child(s.goal.clone()))
                    .when(wide >= DETAIL_AT && lane(state) != frame::Mark::Done, |d| d.child(div().flex_1().min_w_0().truncate().set(Type::Subheadline).when(code, |d| d.set(Type::Code)).text_color(p.secondary).child(detail))),
            )
            .when(many && wide >= PROJECT_AT, |d| d.child(div().flex_shrink_0().max_w(theme::z(140.)).truncate().set(Type::Subheadline).text_color(p.secondary).child(project_name(s))))
            .children(self.card_actions(s, cx))
            .child(frame::time(&p, time.unwrap_or_default()))
            .into_any_element()
    }
}
