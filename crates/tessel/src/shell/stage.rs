use super::*;
use gpui_kit::component::Icon;
use tessel_proto::Request;
use tessel_proto::task::{Task, TaskAct, TaskState};

type Click = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

const RAIL: f32 = 300.;
const MAT: f32 = theme::R_CARD;
const MAT_PAD: f32 = 12.;
const SHOT_H: f32 = 480.;
const SHOT_WAIT_H: f32 = 96.;

pub(crate) enum Focus<'a> {
    Now,
    Map,
    Task(&'a Task),
    Team(&'a str),
    All,
    New,
    Issues,
    Rules,
    Talk,
}

impl Shell {
    pub(crate) fn stage_focus(&self) -> Focus<'_> {
        match self.stage_pick.as_deref() {
            Some("now") => return Focus::Now,
            Some("map") => return Focus::Map,
            Some("new") => return Focus::New,
            Some("all") => return Focus::All,
            Some("issues") => return Focus::Issues,
            Some("rules") => return Focus::Rules,
            Some("talk") => return Focus::Talk,
            Some(id) if id.starts_with(super::map::TEAM) => return Focus::Team(&id[super::map::TEAM.len()..]),
            Some(id) => {
                if let Some(t) = self.tasks.iter().find(|t| t.id == id) {
                    return Focus::Task(t);
                }
            }
            None => {}
        }
        Focus::Now
    }

    pub(crate) fn stage_pick_now(&mut self, pick: Option<String>) {
        self.stage_pick = pick;
        self.stage_shot = None;
        self.stage_swatch = None;
        self.changing_task = None;
    }

    pub(crate) fn want_stage_diff(&mut self) {
        let Focus::Task(t) = self.stage_focus() else { return };
        if self.stage_diff_for.as_deref() == Some(t.id.as_str()) {
            return;
        }
        let at = t.landed.clone().filter(|s| s.len() >= 7 && s.chars().all(|c| c.is_ascii_hexdigit()));
        let (id, session, paths) = (t.id.clone(), t.session, t.changes.iter().map(|f| f.path.clone()).collect::<Vec<_>>());
        self.stage_diff_for = Some(id);
        self.stage_diff_parts.clear();
        self.stage_diff = None;
        let Some(session) = session else { return };
        for path in paths {
            self.cmd(Cmd::Ask { tag: "stage.diff", req: Request::GitDiff { session, path, at: at.clone(), index: None } });
        }
    }

    pub(crate) fn stage_diff_answer(&mut self, result: Result<tessel_proto::Response, String>, cx: &mut Context<Self>) {
        use gpui_kit::component::diff::{DiffFile, DiffMode, DiffState};
        let Ok(tessel_proto::Response::Diff { diff }) = result else { return };
        if diff.binary || diff.unified.trim().is_empty() {
            return;
        }
        let order: Vec<String> = self.stage_diff_for.as_ref().and_then(|id| self.tasks.iter().find(|t| &t.id == id)).map(|t| t.changes.iter().map(|f| f.path.clone()).collect()).unwrap_or_default();
        self.stage_diff_parts.retain(|d| d.path != diff.path);
        self.stage_diff_parts.push(diff);
        self.stage_diff_parts.sort_by_key(|d| order.iter().position(|p| p == &d.path).unwrap_or(usize::MAX));
        let unified = self.stage_diff_parts.iter().map(|d| d.unified.trim_end()).collect::<Vec<_>>().join("\n");
        let files = DiffFile::parse(&format!("{unified}\n")).unwrap_or_default();
        match &self.stage_diff {
            Some(state) => state.update(cx, |s, cx| s.set_files(files, cx)),
            None => self.stage_diff = Some(cx.new(|cx| DiffState::new(files, cx).with_mode(DiffMode::Unified))),
        }
        cx.notify();
    }

    pub(crate) fn stage_diff_el(&self, t: &Task, p: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.stage_diff.as_ref()?;
        let about = super::remarks::About::Task(t.id.clone());
        let open = matches!(t.state, TaskState::Review | TaskState::Checking);
        let remarks = self.remarks.height(&about);
        let lines: usize = self.stage_diff_parts.iter().map(|d| d.unified.lines().count()).sum();
        let h = (lines as f32 * 20. + self.stage_diff_parts.len() as f32 * 44. + 16. + remarks).clamp(180., 720.);
        Some(
            v_flex()
                .id("stage-diff")
                .test_support()
                .w_full()
                .h(theme::z(h))
                .rounded(theme::z(theme::R_CARD))
                .overflow_hidden()
                .border_1()
                .border_color(p.separator)
                .bg(p.raised)
                .child(div().flex_1().min_h_0().w_full().child(super::remarks::fitted(if open { self.remarked_diff(state, about.clone(), cx) } else { gpui_kit::component::diff::Diff::new(state).size_full().border_0() }, &self.remarks.width)))
                .children(open.then(|| self.remarks_bar(about, cx)).flatten())
                .into_any_element(),
        )
    }

    pub(crate) fn stage_main(&self, cx: &mut Context<Self>) -> AnyElement {

        if matches!(self.stage_focus(), Focus::New) && (self.slack_channels.is_none() || matches!(self.slack_channels, Some(Err(_))) && super::now_ms().saturating_sub(self.slack_asked_ms) > 30_000) {
            let me = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = me.update(cx, |this, cx| {
                    this.want_slack();
                    cx.notify();
                });
            });
        }
        if matches!(self.stage_focus(), Focus::New)
            && let Some(repo) = self.board_repo()
            && self.board_issues.as_ref().is_none_or(|(r, _)| *r != repo)
        {
            let me = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = me.update(cx, |this, cx| {
                    this.ask_issues();
                    cx.notify();
                });
            });
        }
        if let Focus::Task(t) = self.stage_focus()
            && self.stage_diff_for.as_deref() != Some(t.id.as_str())
        {
            let me = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = me.update(cx, |this, cx| {
                    this.want_stage_diff();
                    cx.notify();
                });
            });
        }
        let bar = self.place_bar(cx);
        let (above, whole, page) = match self.stage_focus() {
            Focus::Talk => (None, true, self.talk_el(cx)),
            Focus::Now => (None, false, self.now_el(cx)),
            Focus::Map => {
                let page = self.map_el(cx);
                (None, true, self.stage_whole(page, cx))
            }
            Focus::Team(repo) => {
                let page = self.team_page(repo, cx);
                (None, true, self.stage_whole(page, cx))
            }
            Focus::Task(t) if self.is_goal(t) => {
                let page = self.goal_page(t, cx);
                (Some(self.goal_facts(t)), true, self.stage_whole(page, cx))
            }
            Focus::Task(t) => (Some(self.task_facts(t)), true, self.stage_task(t, cx)),
            Focus::All => (Some(self.runs_view(cx)), true, self.board_table(cx)),
            Focus::New => (None, false, super::board::page().child(v_flex().w_full().max_w(px(self.transcript_opts.width - 2. * self.transcript_opts.gutter)).mx_auto().gap(theme::z(28.)).child(self.task_composer(cx)).children(self.task_starts(cx).map(|s| div().mx(-theme::z(theme::SIDE_PAD)).child(s)))).into_any_element()),
            Focus::Issues => (None, false, self.issues_tab(cx)),
            Focus::Rules => (None, false, self.rules_tab(cx)),
        };
        let body = if whole {
            div().flex_1().min_h_0().w_full().min_w_0().overflow_hidden().child(page).into_any_element()
        } else {
            div().id("stage-page").flex_1().min_h_0().w_full().min_w_0().overflow_x_hidden().overflow_y_scroll().child(page).into_any_element()
        };
        v_flex().id("stage").test_support().relative().size_full().min_w_0().child(width_of(self.stage_w.clone())).child(bar).children(self.notice_at(super::notice::Home::Stage, cx)).children(above).child(body).into_any_element()
    }

    fn stage_whole(&self, page: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        div().id("stage-whole").relative().size_full().min_w_0().overflow_hidden().child(super::map::placed(self.map_places.clone(), "stage".into())).child(self.zoomed(page, cx)).into_any_element()
    }

    pub(crate) fn stage_cached(&self, cx: &mut Context<Self>) -> AnyElement {
        self.part("stage", cx, |s, cx| s.stage_main(cx))
    }

    pub(crate) fn stage_el(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        h_flex()
            .id("board")
            .size_full()
            .items_start()
            .child(
                v_flex()
                    .w(theme::z(RAIL))
                    .flex_shrink_0()
                    .h_full()
                    .border_r_1()
                    .border_color(p.separator)
                    .when(self.factory_view, |d| d.child(self.drag_region("stage-titlebar", cx).h(px(theme::TOOLBAR_H))).child(self.view_switch(cx)))
                    .child(div().flex_1().min_h_0().child(self.stage_rail_body(cx)))
                    .children(self.gear(cx)),
            )
            .child(div().flex_1().min_w_0().h_full().child(self.stage_cached(cx)))
            .into_any_element()
    }

    pub(crate) fn view_switch(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let factory = self.factory_view;
        let needs = self.needing(|_| true);
        let seg = |id: &'static str, label: &'static str, on: bool, view: &'static str, badge: usize| {
            theme::segment(&p, id, label, on)
                .rounded(theme::z(theme::nested(theme::by_height(theme::SIDE_ROW_H), theme::TRAY_PAD)))
                .flex_1()
                .justify_center()
                .gap(theme::z(6.))
                .h_full()
                .text_size(theme::z(13.))
                .when(badge > 0, |d| d.child(div().text_size(theme::z(12.)).font_features(theme::tabular()).text_color(p.blocked).child(badge.to_string())))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.run_key("app.view", serde_json::json!({"view": view}), window, cx);
                }))
                .test_support()
        };
        div()
            .px(theme::z(theme::SIDE_INSET))
            .pb(theme::z(10.))
            .child(theme::tray(&p).w_full().h(theme::z(theme::SIDE_ROW_H)).rounded(theme::z(theme::by_height(theme::SIDE_ROW_H))).child(seg("view-chats", "Chats", !factory, "chats", 0)).child(seg("view-factory", "Factory", factory, "factory", if factory { 0 } else { needs })))
            .into_any_element()
    }

    pub(crate) fn stage_rail_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let focus_id = match self.stage_focus() {
            Focus::Now => "now".into(),
            Focus::Map => "map".into(),
            Focus::Team(_) => "team".into(),
            Focus::Task(t) if self.in_goal(t) => "team".into(),
            Focus::Task(_) => "all".to_owned(),
            Focus::All => "all".into(),
            Focus::New => "all".into(),
            Focus::Issues => "issues".into(),
            Focus::Rules => "rules".into(),
            Focus::Talk => "now".into(),
        };
        let pick = |pick: &'static str, cx: &mut Context<Self>| -> Click {
            Box::new(cx.listener(move |this: &mut Shell, _: &ClickEvent, _: &mut Window, cx: &mut Context<Shell>| {
                this.stage_pick_now(Some(pick.to_owned()));
                match pick {
                    "issues" => this.ask_issues(),
                    "rules" => this.ask_rules(),
                    "talk" => this.talk_focus = true,
                    _ => {}
                }
                cx.notify();
            }))
        };
        let nav_row = |id: &'static str, icon: &str, label: String, on: bool| {
            theme::side_row(&p, id, on, theme::SIDE_ROW_H)
                .items_center()
                .child(theme::side_icon(&p, icon))
                .child(div().flex_1().min_w_0().truncate().set(Type::Body).text_color(p.label).child(label))
        };
        let need_count = self.needing(|r| self.in_board(r));
        let issues = self.board_issues.as_ref().and_then(|(_, got)| got.as_ref().ok()).map_or(0, |v| v.len());
        let nav = v_flex()
            .flex_shrink_0()
            .gap(theme::z(1.))
            .child(div().mx(theme::z(theme::SIDE_INSET)).mb(theme::z(6.)).child(self.host_picker(cx)))
            .child(nav_row("stage-now", "clock", "Now".into(), focus_id == "now").when(need_count > 0, |d| d.child(div().flex_shrink_0().set(Type::Subheadline).font_weight(FontWeight::SEMIBOLD).font_features(theme::tabular()).text_color(p.blocked).child(need_count.to_string()))).on_click(pick("now", cx)).test_support())
            .child(nav_row("stage-all", "list", "Runs".into(), focus_id == "all").on_click(pick("all", cx)).test_support())
            .child(nav_row("stage-map", "waypoints", "Map".into(), focus_id == "map").on_click(pick("map", cx)).test_support())
            .child(nav_row("board-tab-issues", "circle-dot", "Issues".into(), focus_id == "issues").when(issues > 0, |d| d.child(theme::count_pill(&p, issues.to_string(), false))).on_click(pick("issues", cx)).test_support())
            .child(nav_row("board-tab-rules", "book-open", "Rules".into(), focus_id == "rules").on_click(pick("rules", cx)).test_support())
            ;
        let on = match self.stage_focus() {
            Focus::Team(repo) => Some(repo.to_owned()),
            Focus::Task(t) if self.in_goal(t) => Some(t.repo.clone()),
            _ => None,
        };

        v_flex()
            .id("stage-rail")
            .size_full()
            .child(nav)
            .children(self.project_rows(on.as_deref(), cx))
            .child(div().flex_1())
            .children(self.usage_line())
            .test_support()
            .into_any_element()
    }

    pub(crate) fn resting(&self) -> Option<String> {
        let w = self.usage.iter().find(|w| w.name == "seven_day")?;
        let fresh = w.resets_at.is_some_and(|r| r <= (super::now_ms() / 1000) as i64);
        let rests = !fresh && self.week_cap().is_some_and(|c| w.used >= c);
        let limit = self.week_cap().filter(|c| *c < 1.0).map_or_else(|| "Weekly limit reached".to_owned(), |c| format!("Weekly limit of {:.0}% reached", c * 100.0));
        rests.then(|| w.resets_at.map_or_else(|| limit.clone(), |r| format!("{limit}, back {}", super::composer::resets(r))))
    }

    fn in_goal(&self, t: &Task) -> bool {
        self.is_goal(t) || t.parent.as_ref().is_some_and(|g| self.tasks.iter().any(|x| &x.id == g))
    }

    pub(crate) fn usage_line(&self) -> Option<AnyElement> {
        let p = self.palette.get();
        let now = (super::now_ms() / 1000) as i64;
        let w = self.usage.iter().find(|w| w.name == "seven_day")?;
        let used = if w.resets_at.is_some_and(|r| r <= now) { 0.0 } else { w.used.clamp(0.0, 1.0) };
        let cap = self.week_cap();
        let rests = cap.is_some_and(|c| used >= c);
        let tone = if used >= 0.9 { p.failed } else if rests || used >= 0.75 { p.label } else { p.secondary };
        let title = "Weekly usage";
        let hint = cap.map_or_else(|| "Claude usage".to_owned(), |c| format!("Claude usage this week. The mark is your limit: tasks stop at {:.0}%", c * 100.0));
        Some(
            v_flex()
                .id("usage-line")
                .test_support()
                .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(hint.clone()).build(window, cx))
                .mx(theme::z(theme::SIDE_INSET))
                .px(theme::z(theme::SIDE_PAD))
                .py(theme::z(12.))
                .gap(theme::z(6.))
                .child(h_flex().set(Type::Subheadline).text_color(p.secondary).child(div().flex_1().min_w_0().truncate().child(title)).child(div().font_features(theme::tabular()).text_color(tone).child(format!("{:.0}%", used * 100.0))))
                .child(
                    div()
                        .relative()
                        .h(theme::z(3.))
                        .w_full()
                        .rounded_full()
                        .bg(p.fill)
                        .child(div().h_full().rounded_full().bg(tone).w(relative(used as f32)))
                        .children(cap.map(|c| div().absolute().top(theme::z(-2.)).left(relative(c as f32)).w(theme::z(1.5)).h(theme::z(7.)).rounded_full().bg(p.secondary))),
                )
                .into_any_element(),
        )
    }

    pub(crate) fn stage_doing(&self, t: &Task) -> String {
        if let Some(i) = t.building {
            return format!("Trying option {} of {}", i + 1, t.options.len().max(i + 1));
        }
        self.doing(t)
    }

    pub(crate) fn shot_src(&self, path: &str) -> Option<ImageSource> {
        if std::path::Path::new(path).is_file() {
            Some(std::path::PathBuf::from(path).into())
        } else {
            self.shots.get(path).cloned().flatten().map(ImageSource::from)
        }
    }

    fn shot_shape(&self, path: &str) -> Option<(u32, u32)> {
        if let Some(i) = self.shots.get(path).and_then(Option::as_ref) {
            return png_shape(&i.bytes);
        }
        let mut head = [0u8; 24];
        std::io::Read::read_exact(&mut std::fs::File::open(path).ok()?, &mut head).ok()?;
        png_shape(&head)
    }

    fn stage_task(&self, t: &Task, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let swatched = t.options.iter().any(|o| !o.shots.is_empty());
        let shown = if swatched { self.stage_swatch.unwrap_or(0).min(t.options.len().saturating_sub(1)) } else { 0 };
        let pictures: Vec<String> = if swatched { t.options[shown].shots.clone() } else { t.shots.clone() };
        let (status, found) = self.stage_status(t);
        let mut card_el = super::board::page_card(&p).py(theme::z(14.)).gap(theme::z(12.)).child(div().max_w(theme::z(820.)).set(Type::Prose).text_color(p.label).child(status));
        if let Some(row) = self.stage_answers(t, shown, swatched, true, cx) {
            card_el = card_el.child(row);
        }
        if self.changing_task.as_deref() == Some(t.id.as_str()) {
            card_el = card_el.child(
                v_flex()
                    .w_full()
                    .gap(theme::z(10.))
                    .child(div().w_full().h(theme::z(32.)).flex().items_center().rounded(theme::z(theme::R_CONTROL)).border_1().border_color(p.separator).bg(p.window).set(Type::Body).child(div().w_full().child(Input::new(&self.task_change).id("task-change").appearance(false))))
                    .child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .gap(theme::z(10.))
                            .justify_end()
                            .child(stage_button(&p, "task-change-cancel", "Cancel", theme::ButtonKind::Ghost, false, cx.listener(|this, _, window, cx| this.cancel_answer(window, cx))))
                            .when(!self.dropping_task, |d| d.child(stage_button(&p, "task-change-rule", "Send and remember", theme::ButtonKind::Secondary, false, cx.listener(|this, _, window, cx| this.change_task_and_teach(window, cx)))))
                            .child(stage_button(&p, "task-change-send", if self.dropping_task { "Drop" } else { "Send" }, theme::ButtonKind::Primary, false, cx.listener(|this, _, window, cx| this.change_task(window, cx)))),
                    ),
            );
        }

        let over = t.state == TaskState::Landed && t.landed.is_some() && !pr_open(t);
        let mut main = v_flex().flex_1().min_w_0().gap(theme::z(28.)).when(!over, |d| d.child(card_el));
        if matches!(t.state, TaskState::Running | TaskState::Proving | TaskState::Landing | TaskState::Checking)
            && let Some(feed) = t.session.and_then(|s| self.feed_el(s, 14))
        {
            main = main.child(v_flex().w_full().gap(theme::z(10.)).child(label(&p, "Now")).child(div().w_full().p(theme::z(16.)).rounded(theme::z(theme::R_CARD)).bg(p.raised).border_1().border_color(p.separator).child(feed)));
        }
        if !pictures.is_empty() {
            main = main.children(self.stage_pictures(&pictures, swatched.then(|| t.options[shown].label.as_str()), &p, cx));
        }
        if !found.trim().is_empty() {
            let key = format!("found-{}", t.id);
            let open = self.stage_open.contains(&key);
            let lines = found.lines().count();
            let brief = t.walk.then(|| super::goal::walk_brief(&t.tried)).flatten();
            let long = brief.is_some() || lines > 8 || found.chars().count() > 700;
            let shown_text = match brief {
                Some(brief) if !open => brief,
                _ if long && !open => clip(&found, 8, 700),
                _ => found.clone(),
            };
            let title = if t.changes.is_empty() { "What it found" } else { "What it did" };
            let mut sec = v_flex().w_full().gap(theme::z(10.)).child(label(&p, title)).child(
                div().max_w(theme::z(820.)).set(Type::Prose).text_color(p.secondary).child(gpui_kit::component::text::TextView::markdown(SharedString::from(format!("stage-found-{}-{open}", t.id)), shown_text).selectable(true).style(theme::prose(&p))),
            );
            if long {
                let k = key.clone();
                sec = sec.child(
                    h_flex().child(
                        theme::button(&p, SharedString::from(format!("stage-more-{}", t.id)), if open { "Show less" } else { "Show all" }, None, theme::ButtonKind::Ghost)
                            .h(theme::z(28.))
                            .px(theme::z(10.))
                            .text_size(theme::z(13.))
                            .text_color(p.accent)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.stage_open.remove(&k) {
                                    this.stage_open.insert(k.clone());
                                }
                                cx.notify();
                            }))
                            .test_support(),
                    ),
                );
            }
            main = main.child(sec);
        }
        if let Some(review) = self.stage_review(t, &p) {
            main = main.child(review);
        }
        if let Some(checks) = self.stage_checks(t, &p) {
            main = main.child(checks);
        }
        if let Some(d) = self.stage_diff_el(t, &p, cx) {
            main = main.child(v_flex().w_full().gap(theme::z(10.)).child(label(&p, "Changes")).child(d));
        } else if !t.changes.is_empty() {
            main = main.child(self.stage_files(t, &p));
        }

        let room = self.stage_w.get();
        let rail = self.task_rail(t, cx);
        let beside = rail.is_some() && room >= f32::from(theme::z(SIDE_FROM));
        let column = v_flex().w_full().max_w(theme::z(860.)).mx_auto().px(theme::z(super::frame::GUTTER)).py(theme::z(24.)).gap(theme::z(28.)).child(main);
        div()
            .id(SharedString::from(format!("task-details-{}", t.id)))
            .test_support()
            .relative()
            .size_full()
            .child(if beside {
                h_flex()
                    .size_full()
                    .items_stretch()
                    .child(div().id("task-main").flex_1().min_w_0().h_full().overflow_x_hidden().overflow_y_scroll().child(column))
                    .child(div().id("task-side").w(theme::z(SIDE_W)).flex_shrink_0().h_full().border_l_1().border_color(p.separator).overflow_y_scroll().child(div().w_full().px(theme::z(super::frame::GUTTER)).py(theme::z(24.)).children(rail)))
                    .into_any_element()
            } else {
                div().id("task-main").size_full().overflow_x_hidden().overflow_y_scroll().child(column.children(rail)).into_any_element()
            })
            .into_any_element()
    }

    fn stage_status(&self, t: &Task) -> (String, String) {
        match t.state {
            TaskState::Review => {
                let (head, rest) = needs_split(&t.ask.clone().unwrap_or_else(|| self.outcome(t)));
                let found = if rest.trim().is_empty() { t.summary.clone().unwrap_or_default() } else { rest };
                (first_sentences(&head, 220), found)
            }
            TaskState::Landed => (self.outcome(t), t.summary.clone().unwrap_or_default()),
            TaskState::Draft => (if t.spec.trim().is_empty() { t.title.clone() } else { first_sentences(t.spec.lines().next().unwrap_or_default(), 220) }, String::new()),
            TaskState::Dropped => (self.outcome(t), t.summary.clone().unwrap_or_default()),
            _ => (self.stage_doing(t), String::new()),
        }
    }

    pub(super) fn stage_pictures(&self, pictures: &[String], caption: Option<&str>, p: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pictures: Vec<String> = pictures.iter().filter(|s| !self.shots_gone.contains(*s)).cloned().collect();
        let pictures = pictures.as_slice();
        if pictures.is_empty() {
            return None;
        }
        let screens = screens_of(pictures);
        let at = self.stage_shot.filter(|i| *i < pictures.len()).or(screens.first().copied()).unwrap_or(0);
        let shot = self.shot_src(&pictures[at]);
        let shape = self.shot_shape(&pictures[at]);
        let (screen, wide) = picture_of(&pictures[at]);
        let name = caption.map(str::to_owned).or_else(|| (screens.len() < 2).then(|| screen.clone()));
        let sizes: Vec<(usize, u32)> = pictures.iter().enumerate().filter_map(|(i, s)| picture_of(s).1.map(|w| (i, w))).filter(|(i, _)| picture_of(&pictures[*i]).0 == screen).collect();
        let mut sizes = if sizes.len() > 1 { sizes } else { Vec::new() };
        sizes.sort_by_key(|(_, w)| std::cmp::Reverse(*w));
        let switch = sizes.into_iter().map(|(i, w)| {
            let on = wide == Some(w);
            theme::button(p, format!("stage-size-{i}"), format!("{w}"), None, if on { theme::ButtonKind::Secondary } else { theme::ButtonKind::Ghost })
                .h(theme::z(24.))
                .px(theme::z(8.))
                .when(!on, |b| b.text_color(p.secondary))
                .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(format!("In a window {w} wide")).build(window, cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.stage_shot = Some(i);
                    cx.notify();
                }))
                .test_support()
                .into_any_element()
        });
        let head = h_flex()
            .w_full()
            .h(theme::z(24.))
            .items_center()
            .gap(theme::z(10.))
            .child(label(p, "Screenshots"))
            .child(div().flex_1().min_w_0().truncate().set(Type::Subheadline).text_color(p.secondary).children(name))
            .child(h_flex().flex_shrink_0().gap(theme::z(2.)).children(switch));
        let mut sec = v_flex().w_full().gap(theme::z(8.)).child(head);
        sec = sec.child(
            div()
                .id("stage-shot")
                .test_support()
                .w_full()
                .h(theme::z(if shot.is_some() { SHOT_H } else { SHOT_WAIT_H }))
                .relative()
                .rounded(theme::z(MAT))
                .overflow_hidden()
                .bg(p.fill)
                .when(shot.is_none(), |d| d.flex().items_center().justify_center().set(Type::Subheadline).text_color(p.secondary).child("Loading…"))
                .when(shot.is_some(), |d| d.child(div().absolute().inset_0().child(self.mat_el(MAT, cx))))
                .children(shot.map(|src| {
                    div().absolute().inset_0().flex().items_center().justify_center().p(theme::z(MAT_PAD)).child(
                        div()
                            .relative()
                            .h_full()
                            .map(|d| match shape {
                                Some((w, h)) => d.w(theme::z((SHOT_H - MAT_PAD * 2.) * w as f32 / h.max(1) as f32)).max_w_full(),
                                None => d.w_full(),
                            })
                            .rounded(theme::z(theme::nested(MAT, MAT_PAD)))
                            .overflow_hidden()
                            .bg(p.window)
                            .shadow_md()
                            .child(div().absolute().inset_0().child(img(src).size_full().object_fit(ObjectFit::Contain))),
                    )
                })),
        );
        if screens.len() > 1 {
            let mut strip = h_flex().id("stage-strip").w_full().gap(theme::z(8.)).items_start().overflow_x_scroll();
            for i in screens {
                let path = &pictures[i];
                let called = picture_of(path).0;
                let on = called == screen;
                strip = strip.child(
                    v_flex()
                        .id(("stage-thumb", i))
                        .test_support()
                        .w(theme::z(112.))
                        .flex_shrink_0()
                        .gap(theme::z(4.))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.stage_shot = Some(i);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .w_full()
                                .h(theme::z(70.))
                                .rounded(theme::z(theme::R_TILE))
                                .overflow_hidden()
                                .bg(p.fill)
                                .border_2()
                                .border_color(if on { p.accent } else { p.separator })
                                .when_some(self.shot_src(path), |d, src| d.child(img(src).size_full().object_fit(ObjectFit::Cover))),
                        )
                        .child(div().w_full().truncate().set(Type::Subheadline).text_color(if on { p.label } else { p.secondary }).child(called)),
                );
            }
            sec = sec.child(strip);
        }
        Some(sec.into_any_element())
    }

    fn stage_checks(&self, t: &Task, p: &Palette) -> Option<AnyElement> {
        let proof = t.session.and_then(|s| self.model.sessions.iter().find(|x| x.id == s)).and_then(|s| s.proof.clone())?;
        if proof.verify.is_empty() && proof.tried.is_empty() {
            return None;
        }
        let total = proof.verify.len() + proof.tried.len();
        let passed = proof.verify.iter().filter(|v| v.ok).count() + proof.tried.iter().filter(|t| t.ok).count();
        let mut chips = h_flex().w_full().flex_wrap().gap_x(theme::z(20.)).gap_y(theme::z(8.));
        let chip = |ok: bool, text: String| {
            h_flex()
                .gap(theme::z(8.))
                .items_center()
                .child(super::frame::mark(if ok { super::frame::Mark::Done } else { super::frame::Mark::Failed }, false, p))
                .child(div().set(Type::Callout).text_color(p.label).child(text))
        };
        for v in &proof.verify {
            chips = chips.child(chip(v.ok, check_name(&v.command, v.rule.as_deref())));
        }
        for tr in &proof.tried {
            chips = chips.child(chip(tr.ok, tr.title.clone()));
        }
        let mut sec = v_flex()
            .w_full()
            .gap(theme::z(10.))
            .child(h_flex().items_center().gap(theme::z(10.)).child(label(p, "Checks")).child(div().set(Type::Subheadline).text_color(if passed == total { p.tertiary } else { p.failed }).child(format!("{passed} of {total} pass"))))
            .child(chips);
        for v in proof.verify.iter().filter(|v| !v.ok) {
            let tail: Vec<&str> = v.output.lines().filter(|l| !l.trim().is_empty()).rev().take(6).collect();
            let mut out = v_flex().w_full().gap(theme::z(6.)).p(theme::z(14.)).rounded(theme::z(theme::R_CARD)).bg(p.failed.opacity(0.06)).border_1().border_color(p.failed.opacity(0.25));
            out = out
                .child(div().text_size(theme::z(14.)).font_weight(FontWeight::SEMIBOLD).text_color(p.failed).child(check_name(&v.command, v.rule.as_deref())))
                .child(div().min_w_0().truncate().set(Type::Code).text_color(p.tertiary).child(v.command.clone()));
            for l in tail.into_iter().rev() {
                out = out.child(div().min_w_0().set(Type::Code).text_color(p.secondary).child(l.to_owned()));
            }
            sec = sec.child(out);
        }
        for tr in proof.tried.iter().filter(|t| !t.ok && !t.said.trim().is_empty()) {
            sec = sec.child(
                v_flex()
                    .w_full()
                    .gap(theme::z(4.))
                    .p(theme::z(14.))
                    .rounded(theme::z(theme::R_CARD))
                    .bg(p.failed.opacity(0.06))
                    .child(div().text_size(theme::z(14.)).font_weight(FontWeight::SEMIBOLD).text_color(p.failed).child(tr.title.clone()))
                    .child(div().set(Type::Subheadline).text_color(p.secondary).child(tr.said.trim().to_owned())),
            );
        }
        Some(sec.into_any_element())
    }

    fn stage_review(&self, t: &Task, p: &Palette) -> Option<AnyElement> {
        use tessel_proto::proof::Severity;
        let findings = self.problems(t);
        if t.review.is_none() && findings.is_empty() {
            return None;
        }
        let blocks = findings.iter().filter(|f| f.severity == Severity::Block).count();
        let count = |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
        let said = match (blocks, findings.len()) {
            (_, 0) => None,
            (0, n) => Some((count(n, "note"), p.tertiary)),
            (b, _) => Some((count(b, "problem"), p.failed)),
        };
        let mut sec = v_flex()
            .w_full()
            .gap(theme::z(12.))
            .child(h_flex().items_center().gap(theme::z(10.)).child(label(p, "Review")).children(said.map(|(text, ink)| div().set(Type::Subheadline).text_color(ink).child(text))));
        if let Some(r) = &t.review {
            sec = sec.child(h_flex().w_full().gap(theme::z(14.)).child(div().w(theme::z(3.)).flex_shrink_0().self_stretch().rounded_full().bg(p.accent.opacity(0.5))).child(div().flex_1().min_w_0().max_w(theme::z(800.)).set(Type::Prose).text_color(p.secondary).child(r.clone())));
        }
        for f in findings.into_iter().take(10) {
            let at = match (&f.file, f.line) {
                (Some(file), Some(n)) => format!("{file}:{n}"),
                (Some(file), None) => file.clone(),
                _ => String::new(),
            };
            let kind = if f.severity == Severity::Block { super::frame::Mark::Failed } else { super::frame::Mark::Rest };
            sec = sec.child(
                h_flex()
                    .w_full()
                    .gap(theme::z(8.))
                    .items_start()
                    .child(div().mt(theme::z(2.)).child(super::frame::mark(kind, false, p)))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(theme::z(2.))
                            .child(div().min_w_0().set(Type::Callout).font_weight(FontWeight::MEDIUM).text_color(p.label).child(f.title.clone()))
                            .when(!at.is_empty(), |d| d.child(div().min_w_0().truncate().set(Type::Code).text_color(p.tertiary).child(at.clone())))
                            .when(!f.why.is_empty(), |d| d.child(div().set(Type::Subheadline).text_color(p.secondary).child(f.why.clone()))),
                    ),
            );
        }
        Some(sec.into_any_element())
    }

    fn stage_files(&self, t: &Task, p: &Palette) -> AnyElement {
        let mut sec = v_flex().w_full().gap(theme::z(6.)).child(label(p, "Changes"));
        for f in t.changes.iter().take(12) {
            sec = sec.child(
                h_flex()
                    .gap(theme::z(10.))
                    .text_size(theme::z(13.))
                    .line_height(theme::z(22.))
                    .child(div().flex_1().min_w_0().truncate().font_family(theme::mono()).text_color(p.label).child(f.path.clone()))
                    .child(div().font_features(theme::tabular()).text_color(p.finished).child(if f.added > 0 { format!("+{}", f.added) } else { String::new() }))
                    .child(div().font_features(theme::tabular()).text_color(p.failed).child(if f.removed > 0 { format!("−{}", f.removed) } else { String::new() })),
            );
        }
        if t.changes.len() > 12 {
            sec = sec.child(div().set(Type::Subheadline).text_color(p.tertiary).child(format!("and {} more", t.changes.len() - 12)));
        }
        sec.into_any_element()
    }

    pub(crate) fn stage_answers(&self, t: &Task, shown: usize, swatched: bool, small: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette.get();
        let id = t.id.clone();
        let mut row = h_flex().flex_wrap().gap(theme::z(8.)).items_center();
        let mut looks = h_flex().w_full().flex_wrap().gap(theme::z(12.)).items_start();
        let ask = |j: String, label: &'static str, kind: theme::ButtonKind, cx: &mut Context<Self>| {
            answer_button(&p, SharedString::from(format!("task-change-{j}")), label, kind, small, cx.listener(move |this, _, window, cx| {
                this.answer_task(&j, false, window, cx);
            }))
            .into_any_element()
        };
        let act = |name: &str, label: &str, kind: theme::ButtonKind, a: TaskAct, cx: &mut Context<Self>| {
            let i = id.clone();
            answer_button(&p, SharedString::from(format!("task-{name}-{id}")), label, kind, small, cx.listener(move |this, _, _, cx| {
                this.act_task(&i, a.clone(), cx);
            }))
            .into_any_element()
        };
        match t.state {
            TaskState::Review if swatched => {
                for (i, o) in t.options.iter().enumerate() {
                    let on = i == shown;
                    let thumb = o.shots.first().and_then(|s| self.shot_src(s));
                    looks = looks.child(
                        v_flex()
                            .id(("stage-swatch", i))
                            .test_support()
                            .aria_label(SharedString::from(o.label.clone()))
                            .flex_1()
                            .min_w(theme::z(168.))
                            .max_w(theme::z(260.))
                            .rounded(theme::z(theme::R_CARD))
                            .overflow_hidden()
                            .border_1()
                            .border_color(if on { p.accent } else { p.separator })
                            .cursor_pointer()
                            .hover(|d| d.border_color(if on { p.accent } else { p.tertiary }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.stage_swatch = Some(i);
                                this.stage_shot = None;
                                cx.notify();
                            }))
                            .child(div().w_full().h(theme::z(128.)).rounded_t(theme::z(theme::R_CARD - 1.)).overflow_hidden().bg(p.fill).when_some(thumb, |d, src| d.child(img(src).size_full().rounded_t(theme::z(theme::R_CARD - 1.)).object_fit(ObjectFit::Cover))))
                            .child(
                                div()
                                    .w_full()
                                    .px(theme::z(12.))
                                    .py(theme::z(8.))
                                    .border_t_1()
                                    .border_color(p.separator)
                                    .set(Type::Body)
                                    .font_weight(if on { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                                    .text_color(if on { p.label } else { p.secondary })
                                    .truncate()
                                    .child(o.label.clone()),
                            ),
                    );
                }
                let j = id.clone();
                row = row
                    .child(answer_button(&p, SharedString::from(format!("task-choose-{id}")), "Choose this one", theme::ButtonKind::Primary, small, cx.listener(move |this, _, _, cx| this.act_task(&j, TaskAct::Choose { index: shown }, cx))))
                    .child(act("decide", "Let it decide", theme::ButtonKind::Secondary, TaskAct::Decide, cx))
                    .child(ask(id.clone(), "Something else", theme::ButtonKind::Ghost, cx));
            }
            TaskState::Review if !t.options.is_empty() => {
                for (i, o) in t.options.iter().enumerate() {
                    let j = id.clone();
                    row = row.child(answer_button(&p, SharedString::from(format!("task-choose-{id}-{i}")), &o.label, if i == 0 { theme::ButtonKind::Primary } else { theme::ButtonKind::Secondary }, small, cx.listener(move |this, _, _, cx| this.act_task(&j, TaskAct::Choose { index: i }, cx))));
                }
                row = row.child(act("decide", "Let it decide", theme::ButtonKind::Secondary, TaskAct::Decide, cx)).child(ask(id.clone(), "Something else", theme::ButtonKind::Ghost, cx));
            }
            TaskState::Review if blocked(t) => {
                row = row.child(ask(id.clone(), "Answer", theme::ButtonKind::Primary, cx));
                if !t.changes.is_empty() {
                    row = row.child(act("land", if t.plan { "Mark done" } else { "Merge anyway" }, theme::ButtonKind::Secondary, TaskAct::Land, cx));
                }
            }
            TaskState::Review if lacks(t) => {
                row = row.child(ask(id.clone(), "Answer", theme::ButtonKind::Primary, cx));
            }
            TaskState::Review if t.changes.is_empty() && t.shots.is_empty() => {
                row = row.child(ask(id.clone(), "Answer", theme::ButtonKind::Primary, cx)).child(act("decide", "Let it decide", theme::ButtonKind::Secondary, TaskAct::Decide, cx));
            }
            TaskState::Review if asks(t) => {
                row = row
                    .child(ask(id.clone(), "Answer", theme::ButtonKind::Primary, cx))
                    .child(act("decide", "Let it decide", theme::ButtonKind::Secondary, TaskAct::Decide, cx))
                    .child(act("land", if t.plan { "Mark done" } else { "Merge anyway" }, theme::ButtonKind::Secondary, TaskAct::Land, cx));
            }
            TaskState::Review if t.failure.is_some() || !self.problems(t).is_empty() => {
                row = row
                    .child(ask(id.clone(), "Ask for changes", theme::ButtonKind::Primary, cx))
                    .child(act("decide", "Let it decide", theme::ButtonKind::Secondary, TaskAct::Decide, cx))
                    .child(act("land", if t.plan { "Mark done" } else { "Merge anyway" }, theme::ButtonKind::Secondary, TaskAct::Land, cx));
            }
            TaskState::Review => {
                row = row
                    .child(act("land", if t.plan { "Mark done" } else { "Merge" }, theme::ButtonKind::Primary, TaskAct::Land, cx))
                    .child(act("decide", "Let it decide", theme::ButtonKind::Secondary, TaskAct::Decide, cx))
                    .child(ask(id.clone(), "Ask for changes", theme::ButtonKind::Secondary, cx));
            }
            TaskState::Draft => {
                row = row.child(act("ready", "Start", theme::ButtonKind::Primary, TaskAct::Ready, cx)).child(act("plan", "Plan", theme::ButtonKind::Secondary, TaskAct::Plan, cx));
            }
            TaskState::Dropped => {
                row = row.child(act("revive", if t.session.is_some() { "Bring back" } else { "Start again" }, theme::ButtonKind::Primary, TaskAct::Ready, cx));
            }
            TaskState::Landed => {
                if let Some(why) = draft_reason(t).filter(|_| pr_open(t)) {
                    row = row.child(act("continue", "Finish the pull request", theme::ButtonKind::Primary, TaskAct::Change { text: format!("{}: {why}", tessel_proto::task::FINISH_PR) }, cx));
                }
                row = row.child(act("clear", "Hide", theme::ButtonKind::Ghost, TaskAct::Clear, cx));
            }
            _ => {
                row = row.child(ask(id.clone(), "Change", theme::ButtonKind::Secondary, cx));
            }
        }
        if !t.state.finished() && !self.is_goal(t) {
            let i = id.clone();
            row = row.child(answer_button(&p, SharedString::from(format!("task-drop-{id}")), "Drop", theme::ButtonKind::Ghost, small, cx.listener(move |this, _, window, cx| this.answer_task(&i, true, window, cx))));
        }
        if swatched && t.state == TaskState::Review {
            return Some(v_flex().w_full().gap(theme::z(16.)).child(looks).child(row).into_any_element());
        }
        Some(row.into_any_element())
    }

    pub(crate) fn problems(&self, t: &Task) -> Vec<tessel_proto::proof::Finding> {
        let proof = t.session.and_then(|s| self.model.sessions.iter().find(|x| x.id == s)).and_then(|s| s.proof.as_ref());
        proof.map(|pf| pf.standing().filter(|f| f.severity != tessel_proto::proof::Severity::Note).cloned().collect()).unwrap_or_default()
    }

    pub(crate) fn row_answer(&self, t: &Task, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let id = t.id.clone();
        let brief = t.options.len() <= 3 && t.options.iter().all(|o| o.shots.is_empty() && o.label.chars().count() <= 22);
        if t.options.len() > 1 && brief {
            let picks = t.options.iter().enumerate().map(|(i, o)| {
                let id = id.clone();
                answer_button(&p, SharedString::from(format!("task-choose-{id}-{i}")), &o.label, theme::ButtonKind::Secondary, true, cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.act_task(&id, TaskAct::Choose { index: i }, cx);
                }))
            });
            return h_flex().flex_shrink_0().gap(theme::z(8.)).children(picks).into_any_element();
        }
        if !t.options.is_empty() {
            return answer_button(&p, SharedString::from(format!("row-choose-{id}")), "Choose", theme::ButtonKind::Secondary, true, cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.open_task(id.clone(), cx);
            }));
        }
        if let Some(url) = t.pr.clone().filter(|_| pr_open(t)) {
            return answer_button(&p, SharedString::from(format!("row-pr-{id}")), "Pull request", theme::ButtonKind::Secondary, true, move |_, _, cx| {
                cx.stop_propagation();
                super::open_url(cx, &url);
            });
        }
        let nothing_to_land = t.changes.is_empty() && t.shots.is_empty();
        if t.state == TaskState::Review && !asks(t) && !blocked(t) && !nothing_to_land && t.failure.is_none() && self.problems(t).is_empty() {
            return answer_button(&p, SharedString::from(format!("task-land-{id}")), "Merge", theme::ButtonKind::Secondary, true, cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.act_task(&id, TaskAct::Land, cx);
            }));
        }
        let label = if asks(t) || blocked(t) || nothing_to_land { "Answer" } else { "Ask for changes" };
        answer_button(&p, SharedString::from(format!("task-change-{id}")), label, theme::ButtonKind::Secondary, true, cx.listener(move |this, _, window, cx| this.answer_task(&id, false, window, cx)))
    }

    pub(crate) fn task_acts(&self, t: &Task, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = self.palette.get();
        let id = t.id.clone();
        let small = |id: String, label: &str, on_click: Click| theme::button(&p, SharedString::from(id), label.to_owned(), None, theme::ButtonKind::Secondary).on_click(on_click).test_support().into_any_element();
        let mut out = Vec::new();
        if let Some(url) = t.pr.clone() {
            out.push(small(format!("task-pr-{id}"), "Pull request", Box::new(move |_, _, cx| super::open_url(cx, &url))));
        }
        if let Some(url) = t.source.clone() {
            out.push(small(format!("task-source-{id}"), if url.contains("slack.com") { "Slack" } else { "Source" }, Box::new(move |_, _, cx| super::open_url(cx, &url))));
        }
        if let Some(url) = t.issue.clone() {
            let label = url.rsplit('/').next().filter(|n| n.chars().all(|c| c.is_ascii_digit())).map_or_else(|| "Issue".to_owned(), |n| format!("Issue #{n}"));
            out.push(small(format!("task-issue-{id}"), &label, Box::new(move |_, _, cx| super::open_url(cx, &url))));
        }
        if let Some(s) = t.session {
            out.push(small(format!("task-chat-{id}"), "Open chat", Box::new(cx.listener(move |this, _, _, cx| {
                this.factory_view = false;
                this.switch_open(s, false, cx);
                cx.notify();
            }))));
        }
        if t.state == TaskState::Landed && t.landed.is_some() && !pr_open(t) && !t.cleared {
            out.push(small(format!("task-clear-{id}"), "Hide", Box::new(cx.listener(move |this, _, _, cx| this.act_task(&id, TaskAct::Clear, cx)))));
        }
        out
    }
}

fn label(p: &Palette, text: &str) -> Div {
    super::frame::heading(p, text.to_owned())
}

fn picture_of(path: &str) -> (String, Option<u32>) {
    let stem = std::path::Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = stem.split_once('-').filter(|(id, rest)| id.len() >= 8 && !rest.is_empty() && id.chars().all(|c| c.is_ascii_hexdigit())).map_or(stem.as_str(), |(_, rest)| rest).to_owned();
    let (name, wide) = stem.split_once('@').map_or((stem.as_str(), None), |(n, w)| (n, w.parse().ok()));
    (super::sentence(&name.replace(['-', '_'], " ")), wide)
}

fn screens_of(pictures: &[String]) -> Vec<usize> {
    let mut out: Vec<usize> = Vec::new();
    for (i, path) in pictures.iter().enumerate() {
        let (name, wide) = picture_of(path);
        match out.iter_mut().find(|o| picture_of(&pictures[**o]).0 == name) {
            Some(o) if wide > picture_of(&pictures[*o]).1 => *o = i,
            Some(_) => {}
            None => out.push(i),
        }
    }
    out
}

pub(crate) fn clip(text: &str, lines: usize, chars: usize) -> String {
    let mut out: String = text.lines().take(lines).collect::<Vec<_>>().join("\n");
    if out.chars().count() > chars {
        return whole_words(&out, chars);
    }
    if out.len() < text.trim_end().len() {
        out.push('…');
    }
    out
}

fn whole_words(text: &str, most: usize) -> String {
    let short: String = text.chars().take(most).collect();
    let end = if text.chars().count() > most { short.rfind(char::is_whitespace).unwrap_or(short.len()) } else { short.len() };
    format!("{}…", short[..end].trim_end_matches([' ', ',', ':', ';', '(']))
}

pub(crate) fn first_sentences(text: &str, most: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= most {
        return text.to_owned();
    }
    let mut cut = String::new();
    for part in text.split_inclusive(". ") {
        if cut.chars().count() + part.chars().count() > most {
            break;
        }
        cut.push_str(part);
    }
    if cut.trim().is_empty() {
        cut = whole_words(text, most);
    }
    cut.trim().to_owned()
}

pub(crate) fn check_name(command: &str, rule: Option<&str>) -> String {
    if let Some(r) = rule {
        return super::sentence(&r.replace(['-', '_'], " "));
    }
    let c = command.to_ascii_lowercase();
    let named = [
        ("the new tests fail without the change", "New tests fail first"),
        ("generate", "Generated files"),
        ("format", "Format"),
        ("fmt", "Format"),
        ("clippy", "Clippy"),
        ("lint", "Lint"),
        ("typecheck", "Types"),
        ("tsc", "Types"),
        ("install", "Install"),
        ("go test ./cmd", "CLI parity"),
        ("e2e", "End to end"),
        ("playwright", "End to end"),
        ("build", "Build"),
        ("test", "Tests"),
        ("audit", "Audit"),
    ];
    for (needle, name) in named {
        if c.contains(needle) {
            return name.to_owned();
        }
    }
    let first = command.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
    if first.chars().count() > 24 { first.chars().take(24).collect::<String>() + "…" } else { first }
}

fn told_history(notes: &[tessel_proto::task::TaskNote]) -> Vec<(&tessel_proto::task::TaskNote, String)> {
    let mut out: Vec<(&tessel_proto::task::TaskNote, String)> = Vec::new();
    for n in notes {
        let Some(said) = (if n.by == "tessel" { told(&n.text) } else { Some(if n.by == "decided" { super::now::decision(&n.text) } else { super::sentence(&n.text) }) }) else { continue };
        out.push((n, said));
    }
    let mut kept: Vec<(&tessel_proto::task::TaskNote, String, usize)> = Vec::new();
    for (n, said) in out {
        let times = match kept.iter().position(|(_, had, _)| *had == said) {
            Some(i) if n.by == "tessel" => kept.remove(i).2 + 1,
            _ => 1,
        };
        kept.push((n, said, times));
    }
    kept.into_iter().map(|(n, said, times)| (n, if times > 1 { format!("{} ({times} times)", said.trim_end_matches('.')) } else { said })).collect()
}

fn told(text: &str) -> Option<String> {
    const CHATTER: [&str; 13] = [
        "its sandbox ",
        "making a worker for it",
        "in final review",
        "in its sandbox",
        "running in its own sandbox",
        "its work from the sandbox is kept",
        "its checks passed: merging",
        "its pull request is green",
        "GitHub runs no checks here",
        "couldn't ask GitHub",
        "couldn't pass that on",
        "asked GitHub to merge it",
        "Updated its open pull request",
    ];
    const SAID: [(&str, &str); 8] = [
        ("sent back by the reviewer: ", "Sent back: "),
        ("started again in a fresh sandbox after its checks dropped it: ", "Started again: "),
        ("started again in a fresh sandbox: ", "Started again: "),
        ("set aside for you: ", "Waiting on you: "),
        ("the tie-breaker is deciding: ", "Deciding by itself: "),
        ("stopped it to report what it found: ", "Stopped to report: "),
        ("Opened a pull request into ", "Opened a pull request"),
        ("its pull request is ready", "Its pull request is ready"),
    ];
    let text = text.trim();
    if CHATTER.iter().any(|c| text.starts_with(c)) {
        return None;
    }
    if let Some((_, what)) = text.split_once(": sent back to fix") {
        let what = what.split_once("): ").map(|(_, w)| w.trim_end_matches('.'));
        return Some(what.map_or_else(|| "Sent back to fix its checks".to_owned(), |w| format!("Sent back: {w}")));
    }
    if let Some(name) = text.strip_prefix("stopped ").filter(|t| t.contains("this computer's memory")).and_then(|t| t.split(" at ").next()) {
        return Some(format!("Stopped {name}, which was using too much memory"));
    }
    for (start, word) in SAID {
        if let Some(rest) = text.strip_prefix(start) {
            return Some(if word.ends_with(": ") { format!("{word}{}", rest.trim_end_matches('.')) } else { word.to_owned() });
        }
    }
    let one = text.trim_end_matches('.');
    Some(super::sentence(if one.contains(". ") { text } else { one }))
}

fn answer_button(p: &Palette, id: impl Into<SharedString>, label: &str, kind: theme::ButtonKind, small: bool, on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> AnyElement {
    if !small {
        return stage_button(p, id, label, kind, false, on_click).into_any_element();
    }
    theme::button(p, id, label.to_owned(), None, kind).on_click(on_click).test_support().into_any_element()
}

fn stage_button(p: &Palette, id: impl Into<SharedString>, label: &str, kind: theme::ButtonKind, wide: bool, on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> impl IntoElement {
    theme::button(p, id, label.to_owned(), None, kind).when(wide, |d| d.w_full().justify_center()).on_click(on_click).test_support()
}

pub(crate) fn short_id(id: &str) -> String {
    id.chars().take(6).collect()
}

pub(crate) fn age_of(ms: u64, now: u64) -> String {
    age(ms, now)
}

fn age(ms: u64, now: u64) -> String {
    let s = now.saturating_sub(ms) / 1000;
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        3600..86_400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86_400),
    }
}

fn clock(ms: u64) -> String {
    use chrono::TimeZone as _;
    chrono::Local.timestamp_millis_opt(ms as i64).single().map(|d| d.format("%H:%M").to_string()).unwrap_or_default()
}

pub(super) fn tokens(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..100_000 => format!("{:.1}k", n as f64 / 1e3),
        100_000..1_000_000 => format!("{:.0}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

pub(super) fn pr_open(t: &Task) -> bool {
    t.state == TaskState::Landed && t.landed.is_none() && t.pr.is_some()
}

fn draft_reason(t: &Task) -> Option<String> {
    for n in t.notes.iter().rev() {
        if n.by == "you" || n.text.starts_with("its pull request is ready") || n.text.starts_with("Pushed the fix") {
            return None;
        }
        if let Some(why) = n.text.strip_prefix("shipping it as a draft pull request with what's still open: ") {
            return Some(why.to_owned());
        }
    }
    None
}

fn draft_pr(t: &Task) -> bool {
    pr_open(t) && draft_reason(t).is_some()
}

fn png_shape(bytes: &[u8]) -> Option<(u32, u32)> {
    let side = |at: usize| bytes.get(at..at + 4).and_then(|b| b.try_into().ok()).map(u32::from_be_bytes).filter(|n| *n > 0);
    bytes.starts_with(b"\x89PNG").then(|| Some((side(16)?, side(20)?))).flatten()
}

fn walk_ask(ask: &str) -> Option<(String, String)> {
    let (count, rest) = ask.trim().split_once(" things on its list work for real.")?;
    let (said, more) = rest.split_once("\n\n").unwrap_or((rest, ""));
    let mut lead = format!("{count} things work.");
    let mut why: Vec<String> = Vec::new();
    match said.trim().split_once(" rounds of fixes: ").filter(|(head, _)| head.starts_with("Still not working after ")) {
        Some((head, items)) => {
            let rounds = head.trim_start_matches("Still not working after ");
            let mut names: Vec<String> = Vec::new();
            for item in items.split('“').skip(1) {
                let Some((name, reason)) = item.split_once('”') else { continue };
                names.push(format!("“{name}”"));
                let reason = reason.trim().trim_start_matches('(').trim_end_matches([')', '.', ',', ' ']);
                let whole = match reason.strip_suffix('…') {
                    Some(cut) => cut.rfind(". ").map_or("", |i| &cut[..i + 1]),
                    None => reason,
                };
                if !whole.is_empty() {
                    why.push(format!("**{name}**: {whole}"));
                }
            }
            lead.push_str(&format!(" {} still {} after {rounds} rounds of fixes.", names.join(", "), if names.len() == 1 { "fails" } else { "fail" }));
        }
        None => {
            lead.push(' ');
            lead.push_str(&said.trim().replace("” still doesn't after", "” still fails after").replace("” still don't after", "” still fail after"));
        }
    }
    if !more.trim().is_empty() {
        why.push(more.trim().to_owned());
    }
    Some((lead.trim().to_owned(), why.join("\n\n")))
}

pub(crate) fn needs_split(ask: &str) -> (String, String) {
    if let Some(split) = walk_ask(ask) {
        return split;
    }
    let lines: Vec<&str> = ask.lines().collect();
    let need = lines.iter().position(|l| {
        let l = l.trim().trim_start_matches(['*', '-', ' ']);
        ["Needed:", "Needs:", "Need:", "Blocked on:"].iter().any(|k| l.starts_with(k))
    });
    if let Some(at) = need {
        let line = lines[at].trim().trim_start_matches(['*', '-', ' ']);
        let what = line.split_once(':').map_or(line, |(_, w)| w).trim().trim_matches('*').trim();
        let rest: Vec<&str> = lines.iter().enumerate().filter(|(i, _)| *i != at).map(|(_, l)| *l).collect();
        return (format!("Needs {what}"), rest.join("\n").trim().to_owned());
    }
    match ask.trim().split_once("\n\n") {
        Some((head, rest)) => (head.trim().to_owned(), rest.trim().to_owned()),
        None => (ask.trim().to_owned(), String::new()),
    }
}

pub(crate) fn asks(t: &Task) -> bool {
    t.options.is_empty() && t.ask.as_deref().is_some_and(|a| {
        let lead = needs_split(a).0;
        lead.trim_end().ends_with('?') || lead.contains("? ")
    })
}

pub(crate) fn blocked(t: &Task) -> bool {
    t.outcome.as_ref().is_some_and(|o| o.confirmed && o.kind == "blocked") && !t.state.finished()
}

pub(crate) fn lacks(t: &Task) -> bool {
    let ask = needs_split(t.ask.as_deref().unwrap_or_default()).0.to_lowercase();
    ["needs a ", "needs an ", "needs the ", "needs your ", "blocked"].iter().any(|k| ask.starts_with(k))
}

pub(crate) fn stuck(t: &Task) -> bool {
    (t.state == TaskState::Review && t.failure.is_some() && t.options.is_empty()) || blocked(t)
}

fn pr_name(url: &str) -> String {
    url.rsplit('/').next().filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())).map_or_else(|| "Pull request".to_owned(), |n| format!("PR #{n}"))
}

fn task_link(t: &Task) -> Option<(String, String)> {
    match (&t.pr, &t.link, &t.landed) {
        (Some(pr), _, _) => Some((pr_name(pr), pr.clone())),
        (None, Some(url), Some(l)) => Some((l.chars().take(7).collect(), url.clone())),
        _ => None,
    }
}

pub(crate) fn task_state(t: &Task, p: &Palette) -> (&'static str, Hsla) {
    if let Some(o) = t.outcome.as_ref().filter(|o| o.confirmed) {
        return match o.kind.as_str() {
            "blocked" => ("Needs you", p.blocked),
            "cant_reproduce" => ("No repro", p.blocked),
            "already_done" => ("Already done", p.finished),
            "no_root_cause" => ("No root cause", p.blocked),
            _ => ("Partial", p.blocked),
        };
    }
    match t.state {
        TaskState::Review if stuck(t) => ("Needs you", p.blocked),
        TaskState::Landed if draft_pr(t) => ("Draft PR", p.blocked),
        TaskState::Landed if pr_open(t) => ("Ready to merge", p.accent),
        TaskState::Running => ("Working", p.info),
        TaskState::Planned => ("Working", p.info),
        TaskState::Proving => ("Checking", p.info),
        TaskState::Landing => ("Checking", p.info),
        TaskState::Checking => ("Checking", p.info),
        TaskState::Review => ("Needs you", p.blocked),
        TaskState::Ready => ("To do", p.secondary),
        TaskState::Draft => ("Draft", p.tertiary),
        TaskState::Landed if t.walk && t.tried.iter().any(|c| !c.ok) => ("Found faults", p.failed),
        TaskState::Landed => ("Done", p.finished),
        TaskState::Dropped => ("Dropped", p.tertiary),
        _ => ("Unknown", p.tertiary),
    }
}

pub(crate) fn width_of(seen: std::rc::Rc<std::cell::Cell<f32>>) -> impl IntoElement {
    canvas(
        move |b, window, _| {
            let w = f32::from(b.size.width);
            if (seen.get() - w).abs() > 1.0 {
                seen.set(w);
                window.refresh();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

fn own_command(cmd: &str) -> Option<&'static str> {
    let mut words = cmd.split_whitespace().skip_while(|w| !w.ends_with("tesselctl")).skip(1).filter(|w| !w.starts_with('-'));
    let what = words.next()?;
    Some(match (what, words.next().unwrap_or_default()) {
        ("task", "ls" | "show" | "events" | "time" | "tree") => "Looked at the tasks",
        ("task", "add" | "new" | "create" | "split") => "Started a task",
        ("task", "change") => "Sent a change to the task",
        ("task", "land") => "Merged the task",
        ("task", _) => "Updated a task",
        ("slack", _) => "Looked in Slack",
        ("rule" | "rules", _) => "Looked at the rules",
        ("settings", _) => "Changed a setting",
        _ => "Checked on tessel",
    })
}

pub(crate) fn foreman_plain(text: &str) -> String {
    let text = if text.starts_with("You run the software factory") { text.rsplit("\n\n").next().unwrap_or(text) } else { text };
    let text = text.split("\n\nTasks mentioned:").next().unwrap_or(text);
    text.split("\n\nThe task selected on screen").next().unwrap_or(text).trim().to_owned()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RunsFilter {
    Active,
    Needs,
    Done,
    Dropped,
    All,
}

impl RunsFilter {
    pub(crate) const ALL: [RunsFilter; 5] = [RunsFilter::Active, RunsFilter::Needs, RunsFilter::Done, RunsFilter::Dropped, RunsFilter::All];

    pub(crate) fn label(self) -> &'static str {
        match self {
            RunsFilter::Active => "Active",
            RunsFilter::Needs => "Needs you",
            RunsFilter::Done => "Done",
            RunsFilter::Dropped => "Dropped",
            RunsFilter::All => "All",
        }
    }

    pub(crate) fn id(self) -> &'static str {
        match self {
            RunsFilter::Active => "active",
            RunsFilter::Needs => "needs",
            RunsFilter::Done => "done",
            RunsFilter::Dropped => "dropped",
            RunsFilter::All => "all",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Listed {
    Band(super::frame::Mark, usize),
    Task(String),
    Chat(SessionId),
}

const SIDE_W: f32 = 300.;
const SIDE_FROM: f32 = 820.;

impl Shell {
    pub(crate) fn board_tasks(&self) -> Vec<&Task> {
        let rank = |s: TaskState| match s {
            TaskState::Review => 0,
            TaskState::Running | TaskState::Planned => 1,
            TaskState::Proving | TaskState::Landing | TaskState::Checking => 2,
            TaskState::Ready => 3,
            TaskState::Draft => 4,
            TaskState::Landed => 5,
            TaskState::Dropped => 6,
            _ => 7,
        };
        let now = super::now_ms();
        let mut v: Vec<&Task> = self.tasks.iter().filter(|t| !t.cleared && self.in_board(&t.repo)).filter(|t| t.state != TaskState::Dropped || now.saturating_sub(t.updated_ms) < 86_400_000).collect();
        v.sort_by_key(|t| (rank(t.state), std::cmp::Reverse(t.updated_ms)));
        v
    }

    pub(crate) fn find_task(&self, word: &str) -> Option<String> {
        let w = word.trim().trim_start_matches(['#', '@']).to_lowercase();
        if let Some(t) = self.tasks.iter().find(|t| t.id.to_lowercase() == w) {
            return Some(t.id.clone());
        }
        if w.len() < 2 {
            return None;
        }
        let hits: Vec<&Task> = self.tasks.iter().filter(|t| t.id.to_lowercase().starts_with(&w)).collect();
        (hits.len() == 1).then(|| hits[0].id.clone())
    }

    pub(crate) fn picked_task(&self) -> Option<&Task> {
        let id = self.stage_pick.as_deref()?;
        self.tasks.iter().find(|t| t.id == id)
    }

    pub(crate) fn task_tokens(&self, t: &Task) -> Option<u64> {
        if let Some(u) = &t.tokens {
            let n = u.input + u.output + u.cache_write;
            if n > 0 {
                return Some(n);
            }
        }
        let total: u64 = self
            .items_of(t.session?)?
            .iter()
            .filter_map(|it| match &it.body {
                tessel_proto::item::ItemBody::Turn { usage: Some(u), .. } => Some(u.input + u.output + u.cache_write),
                _ => None,
            })
            .sum();
        (total > 0).then_some(total)
    }

    pub(crate) fn used_text<'a>(&self, all: impl Iterator<Item = &'a Task>) -> Option<String> {
        let (mut used, mut cost) = (0u64, 0f64);
        for t in all {
            used += self.task_tokens(t).unwrap_or(0);
            cost += self.task_cost(t).max(0.0);
        }
        if used > 0 {
            return Some(format!("{} tokens", tokens(used)));
        }
        let counted = self.tasks.iter().any(|t| t.tokens.is_some());
        (cost >= 0.005 && !counted).then(|| format!("${cost:.2}"))
    }

    fn runs_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let pool = self.runs_pool();
        let chats: Vec<&SessionSummary> = self.run_chats().filter(|s| self.in_board(super::map::chat_repo(s))).collect();
        let mut tabs = h_flex().flex_1().min_w_0().gap(theme::z(4.)).ml(theme::z(-8.)).items_center();
        for f in RunsFilter::ALL {
            let on = self.runs_filter == f;
            let n = pool.iter().filter(|t| self.runs_keeps(t, f)).count() + chats.iter().filter(|s| self.runs_keeps_chat(s, f)).count();
            tabs = tabs.child(
                h_flex()
                    .id(SharedString::from(format!("runs-filter-{}", f.id())))
                    .test_support()
                    .aria_selected(on)
                    .flex_shrink_0()
                    .h(theme::z(26.))
                    .px(theme::z(8.))
                    .gap(theme::z(6.))
                    .items_center()
                    .rounded(theme::z(theme::R_TILE))
                    .cursor_pointer()
                    .when(on, |d| d.bg(p.selection))
                    .when(!on, |d| d.hover(|d| d.bg(p.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.runs_filter = f;
                        cx.notify();
                    }))
                    .child(div().set(Type::Callout).font_weight(FontWeight::MEDIUM).text_color(if on { p.label } else { p.secondary }).child(f.label()))
                    .child(div().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(n.to_string())),
            );
        }
        let search = h_flex()
            .w(theme::z(200.))
            .flex_shrink_0()
            .h(theme::z(28.))
            .px(theme::z(8.))
            .gap(theme::z(6.))
            .items_center()
            .rounded(theme::z(theme::R_TILE))
            .bg(p.fill)
            .child(Icon::empty().path("icons/search.svg").size(theme::z(13.)).text_color(p.secondary))
            .child(div().flex_1().min_w_0().ml(theme::z(-10.)).set(Type::Body).child(Input::new(&self.runs_query).id("runs-search").appearance(false)));
        self.view_bar().child(tabs).child(search).into_any_element()
    }

    fn runs_pool(&self) -> Vec<&Task> {
        let rank = |s: TaskState| match s {
            TaskState::Review => 0,
            TaskState::Running | TaskState::Planned => 1,
            TaskState::Proving | TaskState::Landing | TaskState::Checking => 2,
            TaskState::Ready => 3,
            TaskState::Draft => 4,
            TaskState::Landed => 5,
            TaskState::Dropped => 6,
            _ => 7,
        };
        let mut v: Vec<&Task> = self.tasks.iter().filter(|t| !t.cleared && self.in_board(&t.repo)).collect();
        v.sort_by_key(|t| (rank(t.state), std::cmp::Reverse(t.updated_ms)));
        v
    }

    fn runs_keeps(&self, t: &Task, f: RunsFilter) -> bool {
        use super::frame::Mark;
        match f {
            RunsFilter::Active => !t.state.finished() || self.wants_you(t),
            RunsFilter::Needs => self.mark_of(t) == Mark::Needs,
            RunsFilter::Done => self.mark_of(t) == Mark::Done,
            RunsFilter::Dropped => self.mark_of(t) == Mark::Dropped,
            RunsFilter::All => true,
        }
    }

    fn runs_keeps_chat(&self, s: &SessionSummary, f: RunsFilter) -> bool {
        use super::frame::Mark;
        let mark = self.chat_mark(s);
        match f {
            RunsFilter::Active => mark != Mark::Done,
            RunsFilter::Needs => mark == Mark::Needs,
            RunsFilter::Done => mark == Mark::Done,
            RunsFilter::Dropped => mark == Mark::Dropped,
            RunsFilter::All => true,
        }
    }

    pub(crate) fn runs_rows(&self, cx: &App) -> Vec<Listed> {
        let query = self.runs_query.read(cx).value().trim().to_lowercase();
        let hit = |title: &str, id: &str, repo: &str| query.is_empty() || title.to_lowercase().contains(&query) || id.to_lowercase().starts_with(&query) || super::projects::folder_name(repo).to_lowercase().contains(&query);
        let tasks = self.runs_pool().into_iter().filter(|t| self.runs_keeps(t, self.runs_filter) && hit(&t.title, &t.id, &t.repo)).map(|t| (self.mark_of(t), Listed::Task(t.id.clone())));
        let chats = self
            .run_chats()
            .filter(|s| self.in_board(super::map::chat_repo(s)) && self.runs_keeps_chat(s, self.runs_filter) && hit(&s.goal, &s.id.to_string(), super::map::chat_repo(s)))
            .map(|s| (self.chat_mark(s), Listed::Chat(s.id)));
        let mut marked: Vec<(super::frame::Mark, Listed)> = tasks.chain(chats).collect();
        marked.sort_by_key(|(m, _)| *m);
        let mut out = Vec::with_capacity(marked.len() + 7);
        for part in marked.chunk_by(|a, b| a.0 == b.0) {
            out.push(Listed::Band(part[0].0, part.len()));
            out.extend(part.iter().map(|(_, l)| l.clone()));
        }
        out
    }

    fn chat_row(&self, s: &SessionSummary, now: u64, cx: &mut Context<Self>) -> AnyElement {
        use super::frame::{self, Mark};
        let p = self.palette.get();
        let w = self.runs_w.get();
        let wide = |v: f32| w >= f32::from(theme::z(v));
        let (id, mark) = (s.id, self.chat_mark(s));
        let mood = match mark {
            Mark::Needs => super::face::Mood::Needs,
            Mark::Working => super::face::Mood::Working,
            Mark::Snoozed => super::face::Mood::Waiting,
            _ => super::face::Mood::Done,
        };
        let said = match mark {
            Mark::Done => String::new(),
            Mark::Needs if s.asking.is_none() => s.attention.as_ref().and_then(|a| a.note.clone()).unwrap_or_default(),
            _ => s.activity.as_deref().map(super::sentence).unwrap_or_default(),
        };
        frame::row(&p, format!("board-chat-{id}"))
            .h(theme::z(frame::BAND_H))
            .min_h(theme::z(frame::BAND_H))
            .py(px(0.))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| this.open_agent(super::map::Opens::Chat(id), cx)))
            .child(frame::lead(frame::mark(mark, mark == Mark::Working, &p)))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(theme::z(10.))
                    .items_center()
                    .child(div().flex_shrink(1.0).min_w(theme::z(120.)).truncate().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child(s.goal.clone()))
                    .when(wide(620.), |d| d.child(div().flex_1().min_w_0().truncate().set(Type::Subheadline).when(s.asking.is_some(), |d| d.set(Type::Code)).text_color(p.secondary).child(said.replace('`', "").replace('\n', " ")))),
            )
            .children((mark == Mark::Needs).then(|| if s.asking.is_some() && wide(900.) && said.chars().count() <= super::now::ALLOW_IN_A_ROW { self.allow_or_deny(id, "board", cx) } else { self.chat_answer(s, "board", cx) }))
            .when(wide(1000.), |d| d.child(div().w(theme::z(76.)).flex_shrink_0()))
            .when(wide(900.), |d| d.child(h_flex().w(theme::z(if wide(1000.) { 92. } else { 76. })).flex_shrink_0().justify_end().child(frame::chip(&p, Some(frame::glyph(&p, "message-square")), "Chat").text_color(p.secondary))))
            .child(super::face::face(&id.to_string(), theme::z(20.), mood, &p))
            .child(frame::time(&p, age(s.attention.as_ref().map(|a| a.since_ms).or(s.activity_since_ms).unwrap_or(s.updated_ms), now)))
            .into_any_element()
    }

    fn board_row(&self, t: &Task, now: u64, cx: &mut Context<Self>) -> AnyElement {
        use super::frame;
        let p = self.palette.get();
        let w = self.runs_w.get();
        let wide = |v: f32| w >= f32::from(theme::z(v));
        let now_text = match t.state {
            TaskState::Review => super::now::lead_of(&needs_split(&t.ask.clone().unwrap_or_else(|| self.outcome(t))).0).0.replace('`', ""),
            TaskState::Draft => String::new(),
            TaskState::Landed | TaskState::Dropped => self.outcome(t),
            TaskState::Ready if !t.deps.is_empty() => format!("After {}", self.names_of(&t.deps)),
            TaskState::Ready => self.file_wait(t).map(|(o, path)| format!("Waits for {}: both change {path}", self.names_of(&[o]))).unwrap_or_default(),
            _ => self.stage_doing(t),
        };
        let (added, removed) = t.changes.iter().fold((0u32, 0u32), |(a, r), f| (a + f.added, r + f.removed));
        let title = if t.also.is_empty() { t.title.clone() } else { format!("{} +{}", t.title, t.also.iter().map(|a| super::projects::folder_name(&a.repo)).collect::<Vec<_>>().join(" +")) };
        let goal = t.parent.as_ref().and_then(|g| self.tasks.iter().find(|x| &x.id == g)).map(|g| g.title.clone());
        let from = self.task_hops(t).into_iter().find(|h| h.icon != "git-pull-request" || t.pr.is_none());
        let id = t.id.clone();
        let agent = self.agent_of(t);
        let quiet = |text: String| div().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(text);
        let link = task_link(t).map(|(text, url)| {
            frame::chip(&p, Some(frame::glyph(&p, "git-pull-request")), text)
                .id(SharedString::from(format!("board-link-{}", t.id)))
                .test_support()
                .text_color(p.secondary)
                .cursor_pointer()
                .hover(|d| d.bg(p.hover).text_color(p.label))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    super::open_url(cx, &url);
                })
        });
        let answer = (self.mark_of(t) == frame::Mark::Needs).then(|| self.need_answer(t, "board", cx));
        frame::row(&p, format!("board-row-{}", t.id))
            .h(theme::z(frame::BAND_H))
            .min_h(theme::z(frame::BAND_H))
            .py(px(0.))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.stage_pick_now(Some(id.clone()));
                cx.notify();
            }))
            .child(frame::lead(self.mark_for(t)))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(theme::z(10.))
                    .items_center()
                    .child(div().flex_shrink(1.0).min_w(theme::z(120.)).truncate().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child(title))
                    .when(wide(620.), |d| d.child(div().flex_1().min_w_0().truncate().set(Type::Subheadline).text_color(p.secondary).child(now_text))),
            )
            .children(answer)
            .when(wide(760.), |d| d.children(link))
            .when(wide(900.), |d| d.children(goal.map(|g| div().w(theme::z(if wide(1100.) { 220. } else { 150. })).flex_shrink_0().truncate().set(Type::Subheadline).text_color(p.secondary).child(g))))
            .when(wide(900.), |d| d.children(from.map(|h| frame::chip(&p, Some(frame::glyph(&p, h.icon)), h.label).text_color(p.secondary))))
            .when(wide(840.), |d| d.child(h_flex().w(theme::z(76.)).flex_shrink_0().justify_end().gap(theme::z(6.)).when(added + removed > 0, |d| d.child(quiet(format!("+{added}"))).child(quiet(format!("−{removed}"))))))
            .when(wide(1000.), |d| d.child(quiet(self.used_whole(t).unwrap_or_default()).w(theme::z(92.)).flex_shrink_0().text_right()))
            .child(super::face::face(&agent.key, theme::z(20.), agent.mood, &p))
            .child(frame::time(&p, age(self.goal_since(t), now)))
            .into_any_element()
    }

    pub(crate) fn names_of(&self, ids: &[String]) -> String {
        ids.iter().map(|id| self.tasks.iter().find(|t| &t.id == id).map_or_else(|| short_id(id), |t| t.title.clone())).collect::<Vec<_>>().join(", ")
    }

    fn board_table(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let rows = std::rc::Rc::new(self.runs_rows(cx));
        let count = rows.len();
        let body: AnyElement = if count == 0 {
            let empty = if self.tasks.is_empty() { "No tasks yet" } else { "Nothing here" };
            div().w_full().py(theme::z(48.)).flex().justify_center().set(Type::Body).text_color(p.secondary).child(empty).into_any_element()
        } else {
            let list = rows.clone();
            let part = super::holding();
            uniform_list(
                "runs-list",
                count,
                cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                    let now = super::now_ms();
                    let p = this.palette.get();
                    super::held_by(part, || {
                        range
                            .filter_map(|i| match list.get(i)? {
                                Listed::Band(m, n) => Some(super::frame::band(&p, Some(super::frame::lead(super::frame::mark(*m, false, &p))), m.name(), Some(*n)).into_any_element()),
                                Listed::Task(id) => {
                                    let t = this.tasks.iter().find(|t| &t.id == id)?.clone();
                                    Some(this.board_row(&t, now, cx))
                                }
                                Listed::Chat(id) => {
                                    let s = this.model.summary(*id)?.clone();
                                    Some(this.chat_row(&s, now, cx))
                                }
                            })
                            .collect()
                    })
                }),
            )
            .size_full()
            .into_any_element()
        };
        div().id("board-list").test_support().relative().size_full().child(width_of(self.runs_w.clone())).child(body).into_any_element()
    }

    fn talk_el(&self, cx: &mut Context<Self>) -> AnyElement {
        use tessel_proto::item::ItemBody;
        let p = self.palette.get();
        let items = self.foreman.and_then(|s| self.items_of(s)).map(|i| i.to_vec()).unwrap_or_default();
        let plain = foreman_plain;
        let t = self.transcript_opts;
        let mut log = v_flex().w_full().max_w(px(t.width)).mx_auto().px(px(t.gutter)).py(theme::z(20.)).gap(theme::z(16.));
        if items.is_empty() {
            log = log.child(
                v_flex()
                    .w_full()
                    .py(theme::z(40.))
                    .gap(theme::z(6.))
                    .items_center()
                    .child(div().set(Type::Body).text_color(p.secondary).child("Nothing said yet")),
            );
        }
        let start = items.len().saturating_sub(80);
        for it in &items[start..] {
            match &it.body {
                ItemBody::User { text, .. } => {
                    log = log.child(h_flex().w_full().justify_end().child(div().max_w(relative(0.8)).px(px(16.)).py(px(10.)).rounded(px(18.)).bg(p.fill).set(Type::Prose).text_color(p.label).child(self.by_name(&plain(text)))));
                }
                ItemBody::Text { text, .. } if it.parent.is_none() && !text.trim().is_empty() => {
                    let said = gpui_kit::component::text::TextView::markdown(SharedString::from(format!("talk-{}", it.id)), self.by_name(text.trim()));
                    log = log.child(div().w_full().set(Type::Prose).text_color(p.label).child(said.selectable(true).style(theme::prose(&p))));
                }
                ItemBody::Tool { tool, input, .. } if it.parent.is_none() => {
                    if let Some(did) = input.get("command").and_then(|c| c.as_str()).and_then(own_command) {
                        log = log.child(div().w_full().truncate().set(Type::Subheadline).text_color(p.tertiary).child(did));
                        continue;
                    }
                    let (_, verb, what, _) = super::tool_parts(tool, input);
                    log = log.child(h_flex().w_full().gap(theme::z(8.)).items_center().child(div().flex_shrink_0().set(Type::Subheadline).font_weight(FontWeight::MEDIUM).text_color(p.secondary).child(verb)).child(div().flex_1().min_w_0().truncate().set(Type::Subheadline).text_color(p.tertiary).child(what)));
                }
                _ => {}
            }
        }
        let field = h_flex()
            .w_full()
            .h(theme::z(44.))
            .pl(theme::z(6.))
            .pr(theme::z(6.))
            .gap(theme::z(8.))
            .items_center()
            .rounded(theme::z(theme::by_height(44.)))
            .border_1()
            .border_color(p.separator)
            .bg(p.raised)
            .child(div().flex_1().min_w_0().text_size(theme::z(14.)).child(Input::new(&self.talk_input).id("talk-input").appearance(false)))
            .child(
                super::composer::submit(&p, "talk-send", "Send", !self.talk_input.read(cx).value().trim().is_empty())
                    .on_click(cx.listener(|this, _, window, cx| this.talk_send(window, cx)))
                    .test_support(),
            );
        v_flex()
            .id("talk")
            .test_support()
            .size_full()
            .min_w_0()
            .child(div().id("talk-log").flex_1().min_h_0().flex().flex_col().justify_end().overflow_y_scroll().child(log))
            .child(div().flex_shrink_0().w_full().max_w(px(t.width)).mx_auto().px(px(t.gutter)).pt(theme::z(12.)).pb(theme::z(24.)).child(field))
            .on_click(cx.listener(|this, _, _, cx| {
                this.talk_focus = true;
                cx.notify();
            }))
            .into_any_element()
    }

    pub(crate) fn talk_said(&self) -> Option<AnyElement> {
        let p = self.palette.get();
        let busy = self.foreman.and_then(|s| self.model.sessions.iter().find(|x| x.id == s)).is_some_and(|s| matches!(s.run_state, tessel_proto::RunState::Starting | tessel_proto::RunState::Working));
        if busy {
            return Some(h_flex().gap(theme::z(8.)).items_center().child(super::frame::mark(super::frame::Mark::Working, true, &p)).child(div().set(Type::Subheadline).text_color(p.secondary).child("Working")).into_any_element());
        }
        let (ok, said) = self.factory_said.clone().filter(|(_, s)| !s.is_empty())?;
        Some(div().max_w(theme::z(420.)).truncate().set(Type::Subheadline).text_color(if ok { p.secondary } else { p.failed }).child(said).into_any_element())
    }

    pub(crate) fn by_name(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find(|c: char| c.is_ascii_alphanumeric()) {
            let (before, from) = rest.split_at(at);
            let end = from.find(|c: char| !c.is_ascii_alphanumeric() && c != '-').unwrap_or(from.len());
            let (word, after) = from.split_at(end);
            let named = self.tasks.iter().find(|t| t.id == word);
            match named {
                Some(t) if before.ends_with('(') && after.starts_with(')') && out.contains(&t.title) => {
                    out.push_str(before.trim_end_matches('(').trim_end());
                    rest = &after[1..];
                }
                Some(t) => {
                    let quoted = t.title.contains(' ');
                    out.push_str(before.strip_suffix('@').or_else(|| before.strip_suffix('`')).unwrap_or(before));
                    out.push_str(if quoted { "“" } else { "" });
                    out.push_str(&t.title);
                    out.push_str(if quoted { "”" } else { "" });
                    rest = after.strip_prefix('`').filter(|_| before.ends_with('`')).unwrap_or(after);
                }
                None => {
                    out.push_str(before);
                    out.push_str(word);
                    rest = after;
                }
            }
        }
        out.push_str(rest);
        out
    }

    pub(crate) fn talk_send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.talk_input.read(cx).value().trim().to_owned();
        if typed.is_empty() {
            return;
        }
        let mut text = typed.clone();
        let refs: Vec<String> = typed.split_whitespace().filter(|w| w.starts_with('@')).filter_map(|w| self.find_task(w.trim_end_matches([',', '.', ':', ';', '?', '!']))).collect();
        if !refs.is_empty() {
            let named: Vec<String> = refs.iter().filter_map(|id| self.tasks.iter().find(|t| &t.id == id)).map(|t| format!("{} ({}, {:?})", t.id, t.title, t.state)).collect();
            text.push_str(&format!("\n\nTasks mentioned: {}", named.join("; ")));
        }
        if self.ask_foreman(text) {
            self.talk_input.update(cx, |s, cx| s.set_value("", window, cx));
            self.factory_said = None;
        } else {
            self.factory_said = Some((false, "Pick a project first.".into()));
        }
        cx.notify();
    }

    pub(crate) fn ask_foreman(&mut self, text: String) -> bool {
        let Some(repo) = self.board_repo() else { return false };
        self.cmd(Cmd::Ask { tag: "foreman", req: Request::Foreman { repo, text } });
        true
    }

    pub(crate) fn foreman_answer(&mut self, result: Result<tessel_proto::Response, String>) {
        match result {
            Ok(tessel_proto::Response::Foreman { session }) => {
                self.foreman = session;
                if self.factory_said.as_ref().is_some_and(|(ok, _)| !ok) {
                    self.factory_said = None;
                }
            }
            Ok(_) => {}
            Err(e) => self.factory_said = Some((false, e)),
        }
    }

    pub(crate) fn task_facts(&self, t: &Task) -> AnyElement {
        use super::frame::{chip, glyph, mark};
        use tessel_proto::task::TaskEventKind;
        let p = self.palette.get();
        let (word, _) = task_state(t, &p);
        let mut bar = self.view_bar().child(chip(&p, Some(mark(self.mark_of(t), self.task_live(t), &p)), word));
        if let Some(url) = t.pr.clone() {
            let ci: Vec<&tessel_proto::task::TaskEvent> = self.task_events.iter().filter(|e| e.task_id == t.id && matches!(e.kind, TaskEventKind::Ci | TaskEventKind::OpenedPr | TaskEventKind::Merging | TaskEventKind::Merged)).collect();
            let how = match t.state {
                TaskState::Checking => "CI running",
                TaskState::Landed if t.landed.is_some() => "Merged",
                TaskState::Landing => "Merging",
                _ if ci.last().is_some_and(|e| e.detail.contains('✗') || e.detail.to_lowercase().contains("fail")) => "CI failed",
                _ => "Open",
            };
            bar = bar.child(
                chip(&p, Some(glyph(&p, "git-pull-request")), format!("{} · {how}", pr_name(&url)))
                    .id(SharedString::from(format!("task-detail-pr-{}", t.id)))
                    .test_support()
                    .cursor_pointer()
                    .hover(|d| d.border_color(p.tertiary))
                    .on_click(move |_, _, cx| super::open_url(cx, &url)),
            );
        } else if let Some(sha) = t.landed.as_ref().filter(|_| !t.walk) {
            bar = bar.child(chip(&p, Some(glyph(&p, "git-merge")), short_id(sha)));
        }
        if let Some(from) = self.task_hops(t).into_iter().find(|h| !matches!(h.icon, "git-pull-request" | "git-merge")) {
            bar = bar.child(chip(&p, Some(glyph(&p, from.icon)), from.label));
        }
        if !t.also.is_empty() {
            bar = bar.child(chip(&p, Some(glyph(&p, "folder")), format!("Also in {}", t.also.iter().map(|a| super::projects::folder_name(&a.repo)).collect::<Vec<_>>().join(", "))));
        }
        if let Some(used) = self.used_text(std::iter::once(t)) {
            bar = bar.child(chip(&p, Some(glyph(&p, "gauge")), used));
        }
        let took = if t.state.finished() { format!("Took {}", age(t.created_ms, self.goal_since(t))) } else { format!("Started {} ago", age(t.created_ms, super::now_ms())) };
        bar.child(chip(&p, Some(glyph(&p, "clock")), took)).overflow_hidden().into_any_element()
    }

    fn task_rail(&self, t: &Task, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette.get();
        let asked = !t.walk && !t.spec.trim().is_empty();
        if !asked && t.notes.is_empty() {
            return None;
        }
        let mut rail = v_flex().w_full().pt(theme::z(4.)).gap(theme::z(24.));
        if asked {
            let key = format!("task-asked-{}", t.id);
            let open = self.stage_open.contains(&key);
            let spec = t.spec.trim().to_owned();
            let short = clip(&spec, 6, 320);
            let long = short.len() < spec.len();
            rail = rail.child(
                v_flex()
                    .w_full()
                    .gap(theme::z(8.))
                    .child(label(&p, "Request"))
                    .child(div().set(Type::Subheadline).text_color(p.secondary).child(gpui_kit::component::text::TextView::markdown(SharedString::from(format!("{key}-{open}")), if open { spec } else { short }).selectable(true).style(theme::prose(&p))))
                    .when(long, |d| d.child(h_flex().ml(theme::z(-8.)).child(self.goal_more(key, open, "Show all", "Show less", cx)))),
            );
        }
        if !t.notes.is_empty() {
            let mut history = v_flex().w_full().gap(theme::z(8.)).child(label(&p, "History"));
            for (n, said) in told_history(&t.notes).into_iter().rev().take(14) {
                let short = first_sentences(&said, 160);
                let key = format!("said-{}-{}", t.id, n.at_ms);
                let (long, open) = (short.len() < said.trim().len(), self.stage_open.contains(&key));
                history = history.child(
                    h_flex()
                        .id(SharedString::from(key.clone()))
                        .when(long, |d| {
                            d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                                if !this.stage_open.remove(&key) {
                                    this.stage_open.insert(key.clone());
                                }
                                cx.notify();
                            }))
                        })
                        .gap(theme::z(10.))
                        .items_start()
                        .child(div().w(theme::z(40.)).flex_shrink_0().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.tertiary).child(clock(n.at_ms)))
                        .child(div().flex_1().min_w_0().set(Type::Subheadline).text_color(if n.by == "you" { p.label } else { p.secondary }).when(long, |d| d.hover(|d| d.text_color(p.label))).child(self.by_name(if open { &said } else { &short }))),
                );
            }
            rail = rail.child(history);
        }
        Some(rail.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::needs_split;

    #[test]
    fn checks_read_as_names_not_shell() {
        use super::check_name;
        assert_eq!(check_name("pnpm install --frozen-lockfile --prefer-offline --silent", None), "Install");
        assert_eq!(check_name("before=$(git status --porcelain); pnpm --filter docs generate >/dev/null", None), "Generated files");
        assert_eq!(check_name("cd apps/cli && go test ./cmd/", None), "CLI parity");
        assert_eq!(check_name("the new tests fail without the change (a.test.ts)", None), "New tests fail first");
        assert_eq!(check_name("pnpm format:check", None), "Format");
        assert_eq!(check_name("make it", Some("no-comments")), "No comments");
    }

    #[test]
    fn a_tasks_history_says_what_happened_not_how_the_machines_got_on() {
        use super::told;
        for quiet in ["its sandbox w-t9b6ff is deleted: the work is in https://x/pull/1", "making a worker for it from warm-ports-1c93b5f", "in final review", "GitHub runs no checks here, and this repository makes its own calls"] {
            assert_eq!(told(quiet), None, "{quiet}");
        }
        assert_eq!(told("failed, 1 blocking: sent back to fix (1 of 3): `scripts/look.sh` fails").as_deref(), Some("Sent back: `scripts/look.sh` fails"));
        assert_eq!(told("failed, 2 blocking: sent back to fix (1 of 3)").as_deref(), Some("Sent back to fix its checks"));
        assert_eq!(told("sent back by the reviewer: The table leaves out two keys.").as_deref(), Some("Sent back: The table leaves out two keys"));
        assert_eq!(told("stopped python3 at 13.2 GB: it was about to use up this computer's memory").as_deref(), Some("Stopped python3, which was using too much memory"));
        assert_eq!(told("Opened a pull request into main. Waiting for its checks.").as_deref(), Some("Opened a pull request"));
        assert_eq!(told("Merged its pull request.").as_deref(), Some("Merged its pull request"));
        let note = |at_ms, text: &str| tessel_proto::task::TaskNote { at_ms, by: "tessel".into(), text: text.into() };
        let twice = [note(1, "stopped python3 at 13.2 GB: it was about to use up this computer's memory"), note(2, "stopped python3 at 13.4 GB: it was about to use up this computer's memory"), note(3, "in final review")];
        assert_eq!(super::told_history(&twice).len(), 1, "the same thing over and over is said once");
        assert_eq!(super::told_history(&twice)[0].1, "Stopped python3, which was using too much memory (2 times)");
        let own = [tessel_proto::task::TaskNote { at_ms: 4, by: "decided".into(), text: "This repository makes its own calls, so it decided: “It touches risky code (auth, secrets, migrations or infra), so it's yours to land. The reviewer says: it works.”. Keep it, or tell it what to change.".into() }];
        assert_eq!(super::told_history(&own)[0].1, "Merged, though it touches risky code. The reviewer says: it works.");
    }

    #[test]
    fn a_picture_is_named_for_what_it_shows() {
        assert_eq!(super::picture_of("/kept/t9b6ff/ee330b09bf9a-confirm@1100.png"), ("Confirm".into(), Some(1100)));
        assert_eq!(super::picture_of("/x/cart-empty.png"), ("Cart empty".into(), None));
        assert_eq!(super::picture_of("option-1.png"), ("Option 1".into(), None));
        let two = ["a/list@1100.png", "a/list@1440.png", "a/stop@1440.png", "a/stop@1100.png"].map(str::to_owned);
        assert_eq!(super::screens_of(&two), [1, 2], "a screen is shown once, at its widest");
    }

    #[test]
    fn a_blocked_task_leads_with_what_it_needs() {
        let ask = "Local checks pass, but I can't reach it.\n\nWhat I couldn't do:\n- No credentials.\n\nNeeded: an Orchard API token, and the reporter's domain.";
        let (head, rest) = needs_split(ask);
        assert_eq!(head, "Needs an Orchard API token, and the reporter's domain.");
        assert!(rest.starts_with("Local checks pass") && rest.contains("- No credentials.") && !rest.contains("Needed:"));
        assert_eq!(needs_split("Which color?\n\nIt could be red or blue."), ("Which color?".to_owned(), "It could be red or blue.".to_owned()));
        let walked = "11 of 12 things on its list work for real.\nStill not working after 3 rounds of fixes: “Root-owned listener” (In this sandbox my normal user has every Linux capability, and run that way Ports killed the root process on 8125. So I relaunched Ports with all capabilities dropped (setpriv). Run that way, 8125 wa…).";
        let (head, rest) = needs_split(walked);
        assert_eq!(head, "11 of 12 things work. “Root-owned listener” still fails after 3 rounds of fixes.");
        assert_eq!(rest, "**Root-owned listener**: In this sandbox my normal user has every Linux capability, and run that way Ports killed the root process on 8125. So I relaunched Ports with all capabilities dropped (setpriv).");
        let (head, rest) = needs_split("1 of 2 things on its list work for real. “Read a log” still doesn't after 3 rounds of fixes.\n\n**Read a log**: what's on screen is made up");
        assert_eq!((head.as_str(), rest.as_str()), ("1 of 2 things work. “Read a log” still fails after 3 rounds of fixes.", "**Read a log**: what's on screen is made up"));
        assert_eq!(needs_split("Just one line."), ("Just one line.".to_owned(), String::new()));
    }
}
