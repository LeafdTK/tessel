use super::*;
use gpui_kit::component::Icon;
use tessel_proto::Request;
use tessel_proto::task::{Task, TaskAct, TaskState};

type Click = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

const RAIL: f32 = 300.;
const MAT: f32 = 34.;
const MAT_PAD: f32 = 14.;

const BOTHER: [(&str, &str); 5] = [("me", "Bother me for anything"), ("agent", "Only critical decisions"), ("ui", "Only UI choices"), ("full", "Never bother me"), ("custom", "My own rule…")];

pub(crate) enum Focus<'a> {
    Now,
    Map,
    Task(&'a Task),
    All,
    New,
    Issues,
    Rules,
    Talk,
}

impl Shell {
    fn stage_mine(&self, t: &Task) -> bool {
        self.in_board(&t.repo)
    }

    fn stage_list(&self, states: &[TaskState]) -> Vec<&Task> {
        let mut v: Vec<&Task> = self.tasks.iter().filter(|t| states.contains(&t.state) && self.stage_mine(t) && !t.cleared).collect();
        v.sort_by_key(|t| std::cmp::Reverse(t.updated_ms));
        v
    }

    pub(crate) fn stage_focus(&self) -> Focus<'_> {
        match self.stage_pick.as_deref() {
            Some("now") => return Focus::Now,
            Some("map") => return Focus::Map,
            Some("new") => return Focus::New,
            Some("all") => return Focus::All,
            Some("issues") => return Focus::Issues,
            Some("rules") => return Focus::Rules,
            Some("talk") => return Focus::Talk,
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
        self.stage_shot = 0;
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
                .rounded(theme::z(24.))
                .overflow_hidden()
                .border_1()
                .border_color(p.separator)
                .bg(p.raised)
                .child(div().flex_1().min_h_0().w_full().child(if open { self.remarked_diff(state, about.clone(), cx) } else { gpui_kit::component::diff::Diff::new(state).size_full().border_0() }))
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
        let main = match self.stage_focus() {
            Focus::Talk => return self.talk_el(cx),
            Focus::Now => self.now_el(cx),
            Focus::Map => return div().id("stage").test_support().size_full().child(self.map_el(cx)).into_any_element(),
            Focus::Task(t) if self.is_goal(t) => self.goal_page(t, cx),
            Focus::Task(t) => self.stage_task(t, cx),
            Focus::All => return div().id("stage").test_support().size_full().child(self.board_list(cx)).into_any_element(),
            Focus::New => v_flex().w_full().max_w(theme::z(820.)).mx_auto().px(theme::z(48.)).pt(theme::z(56.)).pb(theme::z(48.)).gap(theme::z(36.)).child(self.task_composer(cx)).children(self.task_starts(cx)).into_any_element(),
            Focus::Issues => v_flex().w_full().max_w(theme::z(960.)).mx_auto().px(theme::z(40.)).pt(theme::z(28.)).pb(theme::z(48.)).child(self.issues_tab(cx)).into_any_element(),
            Focus::Rules => v_flex().w_full().max_w(theme::z(960.)).mx_auto().px(theme::z(40.)).pt(theme::z(28.)).pb(theme::z(48.)).child(self.rules_tab(cx)).into_any_element(),
        };
        div().id("stage").test_support().size_full().min_w_0().overflow_x_hidden().overflow_y_scroll().child(main).into_any_element()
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
                    .child(div().flex_1().min_h_0().child(self.stage_rail_body(cx))),
            )
            .child(div().flex_1().min_w_0().h_full().child(self.stage_cached(cx)))
            .into_any_element()
    }

    pub(crate) fn view_switch(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let factory = self.factory_view;
        let needs = self.tasks.iter().filter(|t| t.state == TaskState::Review && !t.cleared).count();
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
            Focus::Task(t) => t.id.clone(),
            Focus::All => "all".into(),
            Focus::New => "new".into(),
            Focus::Issues => "issues".into(),
            Focus::Rules => "rules".into(),
            Focus::Talk => "talk".into(),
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
                .child(Icon::empty().path(format!("icons/{icon}.svg")).size(theme::z(15.)).text_color(p.secondary))
                .child(div().flex_1().min_w_0().truncate().set(Type::Body).text_color(p.label).child(label))
        };
        let now = super::now_ms();
        let needs = self.stage_list(&[TaskState::Review]);
        let need_count = needs.iter().filter(|t| !super::later::asleep_task(t, now)).count() + self.model.sessions.iter().filter(|s| (s.asking.is_some() || super::now::told_you(s)) && !super::later::asleep_session(s, now) && !self.tasks.iter().any(|t| t.session == Some(s.id))).count();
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
        let mut projects = vec![(String::new(), "All projects".to_owned())];
        projects.extend(self.board_projects().into_iter().map(|f| (f.clone(), super::projects::folder_name(&f))));
        let project = self.board_project.clone().unwrap_or_default();
        let project_label = projects.iter().find(|(v, _)| *v == project).map_or_else(|| "All projects".to_owned(), |(_, l)| l.clone());
        let scope = self.select(
            super::select::Select { id: "board-project", label: project_label, options: projects, current: project, width: None, height: theme::SIDE_ROW_H, up: false },
            std::rc::Rc::new(|this: &mut Shell, value: &str, _: &mut Window, _: &mut Context<Shell>| {
                this.board_project = (!value.is_empty()).then(|| value.to_owned());
                this.board_issues = None;
                this.board_rules = None;
            }),
            cx,
        );
        let controls = v_flex().px(theme::z(theme::SIDE_INSET)).pt(theme::z(10.)).gap(theme::z(6.)).child(scope);

        v_flex()
            .id("stage-rail")
            .size_full()
            .child(nav)
            .child(controls)
            .child(div().flex_1())
            .children(self.usage_line())
            .test_support()
            .into_any_element()
    }

    fn usage_line(&self) -> Option<AnyElement> {
        let p = self.palette.get();
        let now = (super::now_ms() / 1000) as i64;
        let w = self.usage.iter().find(|w| w.name == "seven_day")?;
        let used = if w.resets_at.is_some_and(|r| r <= now) { 0.0 } else { w.used.clamp(0.0, 1.0) };
        let cap = self.week_cap();
        let rests = cap.is_some_and(|c| used >= c);
        let tone = if used >= 0.9 { p.failed } else if rests || used >= 0.75 { p.blocked } else { p.secondary };
        let title = if rests { w.resets_at.map_or_else(|| "Resting".to_owned(), |r| format!("Resting until {}", super::composer::resets(r).trim_start_matches("at "))) } else { "This week".to_owned() };
        Some(
            v_flex()
                .id("usage-line")
                .test_support()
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

    #[allow(dead_code)]
    fn usage_block(&self) -> Option<AnyElement> {
        let p = self.palette.get();
        let now = (super::now_ms() / 1000) as i64;
        let mut windows: Vec<&tessel_proto::UsageWindow> = self.usage.iter().collect();
        if windows.is_empty() && self.account.is_none() {
            return None;
        }
        windows.sort_by_key(|w| (w.name != "five_hour", w.name.clone()));
        let mut col = v_flex().id("usage-limits").test_support().flex_shrink_0().mx(theme::z(theme::SIDE_INSET)).px(theme::z(theme::SIDE_PAD)).pt(theme::z(12.)).pb(theme::z(10.)).gap(theme::z(10.)).border_t_1().border_color(p.separator);
        if let Some(a) = &self.account {
            col = col.child(
                v_flex()
                    .id("usage-account")
                    .child(h_flex().gap(theme::z(6.)).items_baseline().child(div().set(Type::Subheadline).font_weight(FontWeight::SEMIBOLD).text_color(p.label).child(if a.plan.is_empty() { "Claude".to_owned() } else { format!("Claude {}", a.plan) })))
                    .child(div().truncate().set(Type::Subheadline).text_color(p.secondary).child(a.email.clone())),
            );
        }
        for w in windows {
            let over = w.resets_at.is_some_and(|r| r <= now);
            let pct = if over { 0 } else { (w.used * 100.0).round().clamp(0.0, 100.0) as u32 };
            let tone = if (!over && w.status == "rejected") || pct >= 95 { p.failed } else if pct >= 70 { p.blocked } else { p.label };
            col = col.child(
                v_flex()
                    .gap(theme::z(5.))
                    .child(
                        h_flex()
                            .items_baseline()
                            .gap(theme::z(8.))
                            .child(div().flex_1().min_w_0().truncate().set(Type::Subheadline).font_weight(FontWeight::MEDIUM).text_color(p.label).child(super::composer::usage_name(&w.name)))
                            .child(div().flex_shrink_0().set(Type::Subheadline).font_features(theme::tabular()).text_color(if pct >= 70 { tone } else { p.secondary }).child(format!("{pct}%"))),
                    )
                    .child(div().h(theme::z(5.)).w_full().rounded_full().bg(p.fill).child(div().h_full().rounded_full().bg(tone).w(relative(pct as f32 / 100.0))))
                    .children(w.resets_at.filter(|_| !over).map(|t| div().set(Type::Subheadline).text_color(p.tertiary).child(format!("Resets {}", super::composer::resets(t))))),
            );
        }
        Some(col.into_any_element())
    }

    #[allow(dead_code)]
    fn bother_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let (mode, rule) = self.daemon_settings.as_ref().map_or_else(|| ("agent".to_owned(), String::new()), |d| (d.autonomy.clone(), d.bother.clone()));
        let label = match mode.as_str() {
            "custom" if !rule.trim().is_empty() => rule.clone(),
            other => BOTHER.iter().find(|(v, _)| *v == other).map_or("Only critical decisions", |(_, l)| l).to_owned(),
        };
        let picker = self.select(
            super::select::Select {
                id: "bother",
                label,
                options: BOTHER.iter().map(|(v, l)| ((*v).to_owned(), (*l).to_owned())).collect(),
                current: mode,
                width: None,
                height: theme::SIDE_ROW_H,
                up: false,
            },
            std::rc::Rc::new(|this: &mut Shell, value: &str, window: &mut Window, cx: &mut Context<Shell>| {
                if value == "custom" {
                    this.editing_bother = true;
                    let rule = this.daemon_settings.as_ref().map(|d| d.bother.clone()).unwrap_or_default();
                    this.bother_input.update(cx, |s, cx| {
                        s.set_value(rule, window, cx);
                        s.focus(window, cx);
                    });
                } else {
                    this.editing_bother = false;
                    if let Err(e) = this.exec("daemon.set", &serde_json::json!({"autonomy": value}), window, cx) {
                        this.error = Some(e);
                    }
                }
            }),
            cx,
        );
        v_flex()
            .w_full()
            .gap(theme::z(8.))
            .child(picker)
            .when(self.editing_bother, |d| {
                d.child(
                    h_flex()
                        .w_full()
                        .h(theme::z(theme::SIDE_ROW_H))
                        .pl(theme::z(theme::SIDE_PAD))
                        .pr(theme::z(4.))
                        .gap(theme::z(6.))
                        .items_center()
                        .rounded(theme::z(theme::by_height(theme::SIDE_ROW_H)))
                        .border_1()
                        .border_color(p.separator)
                        .bg(p.window)
                        .child(div().flex_1().min_w_0().text_size(theme::z(14.)).child(Input::new(&self.bother_input).id("bother-rule").appearance(false)))
                        .child(
                            theme::button(&p, "bother-save", "Save", None, theme::ButtonKind::Primary)
                                .h(theme::z(26.))
                                .px(theme::z(10.))
                                .text_size(theme::z(13.))
                                .rounded(theme::z(theme::nested(theme::by_height(theme::SIDE_ROW_H), 4.)))
                                .on_click(cx.listener(|this, _, window, cx| this.save_bother(window, cx)))
                                .test_support(),
                        ),
                )
            })
            .into_any_element()
    }

    pub(crate) fn save_bother(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rule = self.bother_input.read(cx).value().trim().to_owned();
        if rule.is_empty() {
            return;
        }
        if let Err(e) = self.exec("daemon.set", &serde_json::json!({"autonomy": "custom", "bother": rule}), window, cx) {
            self.error = Some(e);
        }
        self.editing_bother = false;
        cx.notify();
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

    fn stage_task(&self, t: &Task, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let swatched = t.options.iter().any(|o| !o.shots.is_empty());
        let shown = if swatched { self.stage_swatch.unwrap_or(0).min(t.options.len().saturating_sub(1)) } else { 0 };
        let pictures: Vec<String> = if swatched { t.options[shown].shots.clone() } else { t.shots.clone() };
        let at = self.stage_shot.min(pictures.len().saturating_sub(1));
        let _ = task_state(t, &p);
        let cost = self.task_cost(t);
        let header = h_flex()
            .w_full()
            .items_center()
            .gap(theme::z(12.))
            .child(
                v_flex()
                    .min_w_0()
                    .flex_shrink(1.0)
                    .gap(theme::z(6.))
                    .child(div().font_family(theme::DEFAULT_FONT).font_weight(FontWeight::SEMIBOLD).text_size(theme::z(22.)).line_height(theme::z(28.)).text_color(p.label).truncate().child(t.title.clone()))
                    .child(self.trail(self.task_hops(t))),
            )
            .child(div().flex_1())
            .when(cost >= 0.005, |d| d.child(div().text_size(theme::z(14.)).font_features(theme::tabular()).text_color(p.tertiary).child(format!("${cost:.2}"))))
            .child(self.stage_side_actions(t, cx));

        let (status, found) = self.stage_status(t);
        let mut card_el = v_flex()
            .w_full()
            .gap(theme::z(16.))
            .p(theme::z(22.))
            .rounded(theme::z(20.))
            .bg(p.raised)
            .border_1()
            .border_color(p.separator)
            .child(div().max_w(theme::z(820.)).font_family(theme::DEFAULT_FONT).font_weight(FontWeight::SEMIBOLD).text_size(theme::z(18.)).line_height(theme::z(26.)).text_color(if t.state == TaskState::Landed { p.finished } else { p.label }).child(status));
        if let Some(row) = self.stage_answers(t, shown, swatched, false, cx) {
            card_el = card_el.child(row);
        }
        if self.changing_task.as_deref() == Some(t.id.as_str()) {
            card_el = card_el.child(
                v_flex()
                    .w_full()
                    .gap(theme::z(10.))
                    .child(div().w_full().h(theme::z(40.)).px(theme::z(14.)).flex().items_center().rounded(theme::z(theme::by_height(40.))).border_1().border_color(p.separator).bg(p.window).text_size(theme::z(15.)).child(div().w_full().child(Input::new(&self.task_change).id("task-change").appearance(false))))
                    .child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .gap(theme::z(10.))
                            .justify_end()
                            .child(stage_button(&p, "task-change-cancel", "Cancel", theme::ButtonKind::Ghost, false, cx.listener(|this, _, window, cx| this.cancel_answer(window, cx))))
                            .when(!self.dropping_task, |d| d.child(stage_button(&p, "task-change-rule", "Send and Remember", theme::ButtonKind::Secondary, false, cx.listener(|this, _, window, cx| this.change_task_and_teach(window, cx)))))
                            .child(stage_button(&p, "task-change-send", if self.dropping_task { "Drop" } else { "Send" }, theme::ButtonKind::Primary, false, cx.listener(|this, _, window, cx| this.change_task(window, cx)))),
                    ),
            );
        }

        let mut main = v_flex().flex_1().min_w_0().gap(theme::z(28.)).child(card_el);
        if matches!(t.state, TaskState::Running | TaskState::Proving | TaskState::Landing | TaskState::Checking)
            && let Some(feed) = t.session.and_then(|s| self.feed_el(s, 14))
        {
            main = main.child(v_flex().w_full().gap(theme::z(10.)).child(label(&p, "Now")).child(div().w_full().p(theme::z(16.)).rounded(theme::z(16.)).bg(p.raised).border_1().border_color(p.separator).child(feed)));
        }
        if !pictures.is_empty() {
            main = main.child(self.stage_pictures(&pictures, at, &p, cx));
        }
        if !found.trim().is_empty() {
            let key = format!("found-{}", t.id);
            let open = self.stage_open.contains(&key);
            let lines = found.lines().count();
            let long = lines > 8 || found.chars().count() > 700;
            let shown_text = if long && !open { clip(&found, 8, 700) } else { found.clone() };
            let title = if t.state == TaskState::Review { "What it found" } else { "What it did" };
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

        v_flex()
            .w_full()
            .min_w_0()
            .max_w(theme::z(1240.))
            .mx_auto()
            .px(theme::z(40.))
            .pt(theme::z(26.))
            .pb(theme::z(48.))
            .gap(theme::z(24.))
            .child(header)
            .child(h_flex().id(SharedString::from(format!("task-details-{}", t.id))).test_support().w_full().flex_wrap().gap_x(theme::z(36.)).gap_y(theme::z(28.)).items_start().child(main.min_w(theme::z(320.)).flex_basis(theme::z(560.))).child(self.task_rail(t)))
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

    pub(super) fn stage_pictures(&self, pictures: &[String], at: usize, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let shot = self.shot_src(&pictures[at]);
        let name = std::path::Path::new(&pictures[at]).file_stem().map(|s| s.to_string_lossy().replace(['-', '_'], " ")).unwrap_or_default();
        let mut sec = v_flex().w_full().gap(theme::z(10.)).child(h_flex().items_center().gap(theme::z(10.)).child(label(p, "Screenshots")).child(div().set(Type::Subheadline).text_color(p.tertiary).child(name)));
        sec = sec.child(
            div()
                .id("stage-shot")
                .test_support()
                .w_full()
                .h(theme::z(420.))
                .relative()
                .rounded(theme::z(MAT))
                .overflow_hidden()
                .bg(p.fill)
                .child(div().absolute().inset_0().child(self.mat_el(MAT, cx)))
                .child(div().relative().size_full().p(theme::z(MAT_PAD)).child(div().size_full().rounded(theme::z(theme::nested(MAT, MAT_PAD))).overflow_hidden().bg(p.window).shadow_md().when_some(shot, |d, src| d.child(img(src).size_full().object_fit(ObjectFit::Contain))))),
        );
        if pictures.len() > 1 {
            let mut strip = h_flex().gap(theme::z(8.)).flex_wrap();
            for (i, path) in pictures.iter().enumerate() {
                let on = i == at;
                strip = strip.child(
                    div()
                        .id(("stage-thumb", i))
                        .test_support()
                        .w(theme::z(96.))
                        .h(theme::z(60.))
                        .rounded(theme::z(10.))
                        .overflow_hidden()
                        .bg(p.fill)
                        .border_2()
                        .border_color(if on { p.accent } else { p.separator })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.stage_shot = i;
                            cx.notify();
                        }))
                        .when_some(self.shot_src(path), |d, src| d.child(img(src).size_full().object_fit(ObjectFit::Cover))),
                );
            }
            sec = sec.child(strip);
        }
        sec.into_any_element()
    }

    fn stage_checks(&self, t: &Task, p: &Palette) -> Option<AnyElement> {
        let proof = t.session.and_then(|s| self.model.sessions.iter().find(|x| x.id == s)).and_then(|s| s.proof.clone())?;
        if proof.verify.is_empty() && proof.tried.is_empty() {
            return None;
        }
        let total = proof.verify.len() + proof.tried.len();
        let passed = proof.verify.iter().filter(|v| v.ok).count() + proof.tried.iter().filter(|t| t.ok).count();
        let mut chips = h_flex().w_full().flex_wrap().gap(theme::z(8.));
        let chip = |ok: bool, text: String| {
            h_flex()
                .h(theme::z(28.))
                .px(theme::z(10.))
                .gap(theme::z(7.))
                .items_center()
                .rounded(theme::z(14.))
                .bg(if ok { p.fill } else { p.failed.opacity(0.10) })
                .child(div().size(theme::z(7.)).rounded_full().bg(if ok { p.finished } else { p.failed }))
                .child(div().text_size(theme::z(13.)).text_color(if ok { p.label } else { p.failed }).child(text))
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
            let mut out = v_flex().w_full().gap(theme::z(6.)).p(theme::z(14.)).rounded(theme::z(14.)).bg(p.failed.opacity(0.06)).border_1().border_color(p.failed.opacity(0.25));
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
                    .rounded(theme::z(14.))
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
        let title = match findings.len() {
            0 => "Review".to_owned(),
            1 => "1 problem".to_owned(),
            n => format!("{n} problems"),
        };
        let mut sec = v_flex().w_full().gap(theme::z(12.)).child(label(p, &title));
        if let Some(r) = &t.review {
            sec = sec.child(h_flex().w_full().gap(theme::z(14.)).child(div().w(theme::z(3.)).flex_shrink_0().self_stretch().rounded_full().bg(p.accent.opacity(0.5))).child(div().flex_1().min_w_0().max_w(theme::z(800.)).set(Type::Prose).text_color(p.secondary).child(r.clone())));
        }
        for f in findings.into_iter().take(10) {
            let at = match (&f.file, f.line) {
                (Some(file), Some(n)) => format!("{file}:{n}"),
                (Some(file), None) => file.clone(),
                _ => String::new(),
            };
            let tone = if f.severity == Severity::Block { p.failed } else { p.tertiary };
            sec = sec.child(
                h_flex()
                    .w_full()
                    .gap(theme::z(12.))
                    .items_start()
                    .child(div().mt(theme::z(7.)).size(theme::z(7.)).flex_shrink_0().rounded_full().bg(tone))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(theme::z(2.))
                            .child(div().min_w_0().text_size(theme::z(15.)).font_weight(FontWeight::MEDIUM).text_color(p.label).child(f.title.clone()))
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
        let mut row = h_flex().flex_wrap().gap(theme::z(if small { 8. } else { 12. })).items_center();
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
                    row = row.child(
                        v_flex()
                            .id(("stage-swatch", i))
                            .test_support()
                            .aria_label(SharedString::from(o.label.clone()))
                            .w(theme::z(176.))
                            .p(theme::z(6.))
                            .gap(theme::z(8.))
                            .rounded(theme::z(22.))
                            .border_2()
                            .border_color(if on { p.accent } else { p.separator })
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.stage_swatch = Some(i);
                                this.stage_shot = 0;
                                cx.notify();
                            }))
                            .child(div().w_full().h(theme::z(96.)).rounded(theme::z(theme::nested(22., 6.))).overflow_hidden().bg(p.fill).when_some(thumb, |d, src| d.child(img(src).size_full().object_fit(ObjectFit::Cover))))
                            .child(div().px(theme::z(6.)).pb(theme::z(4.)).text_size(theme::z(14.)).font_weight(FontWeight::MEDIUM).text_color(if on { p.label } else { p.secondary }).truncate().child(o.label.clone())),
                    );
                }
                let label = format!("Choose {}", t.options[shown].label);
                let j = id.clone();
                row = row
                    .child(div().w(theme::z(12.)))
                    .child(answer_button(&p, SharedString::from(format!("task-choose-{id}")), &label, theme::ButtonKind::Primary, small, cx.listener(move |this, _, _, cx| this.act_task(&j, TaskAct::Choose { index: shown }, cx))))
                    .child(act("decide", "Let it decide", theme::ButtonKind::Secondary, TaskAct::Decide, cx))
                    .child(ask(id.clone(), "Something Else", theme::ButtonKind::Ghost, cx));
            }
            TaskState::Review if !t.options.is_empty() => {
                for (i, o) in t.options.iter().enumerate() {
                    let j = id.clone();
                    row = row.child(answer_button(&p, SharedString::from(format!("task-choose-{id}-{i}")), &o.label, if i == 0 { theme::ButtonKind::Primary } else { theme::ButtonKind::Secondary }, small, cx.listener(move |this, _, _, cx| this.act_task(&j, TaskAct::Choose { index: i }, cx))));
                }
                row = row.child(act("decide", "Let it decide", theme::ButtonKind::Secondary, TaskAct::Decide, cx)).child(ask(id.clone(), "Something Else", theme::ButtonKind::Ghost, cx));
            }
            TaskState::Review if blocked(t) => {
                row = row.child(ask(id.clone(), "Answer", theme::ButtonKind::Primary, cx));
                if !t.changes.is_empty() {
                    row = row.child(act("land", "Land anyway", theme::ButtonKind::Secondary, TaskAct::Land, cx));
                }
            }
            TaskState::Review if t.changes.is_empty() && t.shots.is_empty() => {
                row = row.child(ask(id.clone(), "Answer", theme::ButtonKind::Primary, cx)).child(act("decide", "Let it decide", theme::ButtonKind::Secondary, TaskAct::Decide, cx));
            }
            TaskState::Review if asks(t) => {
                row = row
                    .child(ask(id.clone(), "Answer", theme::ButtonKind::Primary, cx))
                    .child(act("decide", "Let it decide", theme::ButtonKind::Secondary, TaskAct::Decide, cx))
                    .child(act("land", "Land as it is", theme::ButtonKind::Secondary, TaskAct::Land, cx));
            }
            TaskState::Review if t.failure.is_some() || !self.problems(t).is_empty() => {
                row = row
                    .child(ask(id.clone(), "Ask for changes", theme::ButtonKind::Primary, cx))
                    .child(act("decide", "Let it decide", theme::ButtonKind::Secondary, TaskAct::Decide, cx))
                    .child(act("land", "Land anyway", theme::ButtonKind::Secondary, TaskAct::Land, cx));
            }
            TaskState::Review => {
                row = row
                    .child(act("land", "Land", theme::ButtonKind::Primary, TaskAct::Land, cx))
                    .child(act("decide", "Let it decide", theme::ButtonKind::Secondary, TaskAct::Decide, cx))
                    .child(ask(id.clone(), "Ask for changes", theme::ButtonKind::Secondary, cx));
            }
            TaskState::Draft => {
                row = row.child(act("ready", "Start", theme::ButtonKind::Primary, TaskAct::Ready, cx)).child(act("plan", "Plan", theme::ButtonKind::Secondary, TaskAct::Plan, cx));
            }
            TaskState::Dropped => {
                row = row.child(act("revive", if t.session.is_some() { "Bring Back" } else { "Start Again" }, theme::ButtonKind::Primary, TaskAct::Ready, cx));
            }
            TaskState::Landed => {
                if let Some(why) = draft_reason(t).filter(|_| pr_open(t)) {
                    row = row.child(act("continue", "Finish the Pull Request", theme::ButtonKind::Primary, TaskAct::Change { text: format!("{}: {why}", tessel_proto::task::FINISH_PR) }, cx));
                }
                row = row.child(act("clear", "Clear", theme::ButtonKind::Ghost, TaskAct::Clear, cx));
            }
            _ => {
                row = row.child(ask(id.clone(), "Change", theme::ButtonKind::Secondary, cx));
            }
        }
        if !t.state.finished() {
            let i = id.clone();
            row = row.child(answer_button(&p, SharedString::from(format!("task-drop-{id}")), "Drop", theme::ButtonKind::Ghost, small, cx.listener(move |this, _, window, cx| this.answer_task(&i, true, window, cx))));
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
        if !t.options.is_empty() {
            return answer_button(&p, SharedString::from(format!("row-choose-{id}")), "Choose", theme::ButtonKind::Secondary, true, cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.open_task(id.clone(), cx);
            }));
        }
        let nothing_to_land = t.changes.is_empty() && t.shots.is_empty();
        if t.state == TaskState::Review && !asks(t) && !blocked(t) && !nothing_to_land && t.failure.is_none() && self.problems(t).is_empty() {
            return answer_button(&p, SharedString::from(format!("task-land-{id}")), "Land", theme::ButtonKind::Secondary, true, cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.act_task(&id, TaskAct::Land, cx);
            }));
        }
        let label = if asks(t) || blocked(t) || nothing_to_land { "Answer" } else { "Ask for changes" };
        answer_button(&p, SharedString::from(format!("task-change-{id}")), label, theme::ButtonKind::Secondary, true, cx.listener(move |this, _, window, cx| this.answer_task(&id, false, window, cx)))
    }

    fn stage_side_actions(&self, t: &Task, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let id = t.id.clone();
        let small = |id: SharedString, label: &str, on_click: Click| {
            theme::button(&p, id, label.to_owned(), None, theme::ButtonKind::Ghost).h(theme::z(32.)).px(theme::z(12.)).text_size(theme::z(14.)).rounded(theme::z(16.)).text_color(p.secondary).on_click(on_click).test_support()
        };
        let mut row = h_flex().flex_shrink_0().gap(theme::z(2.)).items_center();
        if let Some(goal) = t.parent.clone().filter(|g| self.tasks.iter().any(|x| &x.id == g)) {
            row = row.child(small(SharedString::from(format!("task-goal-{id}")), "Open goal", Box::new(cx.listener(move |this, _, _, cx| {
                this.stage_pick_now(Some(goal.clone()));
                cx.notify();
            }))));
        }
        if let Some(url) = t.pr.clone() {
            row = row.child(small(SharedString::from(format!("task-pr-{id}")), "Pull Request", Box::new(move |_, _, cx| cx.open_url(&url))));
        }
        if let Some(url) = t.source.clone() {
            row = row.child(small(SharedString::from(format!("task-source-{id}")), if url.contains("slack.com") { "Slack" } else { "Source" }, Box::new(move |_, _, cx| cx.open_url(&url))));
        }
        if let Some(url) = t.issue.clone() {
            let label = url.rsplit('/').next().filter(|n| n.chars().all(|c| c.is_ascii_digit())).map_or_else(|| "Issue".to_owned(), |n| format!("Issue #{n}"));
            row = row.child(small(SharedString::from(format!("task-issue-{id}")), &label, Box::new(move |_, _, cx| cx.open_url(&url))));
        }
        if let Some(s) = t.session {
            row = row.child(small(SharedString::from(format!("task-chat-{id}")), "Open Chat", Box::new(cx.listener(move |this, _, _, cx| {
                this.factory_view = false;
                this.switch_open(s, false, cx);
                cx.notify();
            }))));
        }
        row.into_any_element()
    }
}

fn label(p: &Palette, text: &str) -> Div {
    div().text_size(theme::z(13.)).font_weight(FontWeight::SEMIBOLD).text_color(p.tertiary).child(text.to_owned())
}

pub(crate) fn clip(text: &str, lines: usize, chars: usize) -> String {
    let mut out: String = text.lines().take(lines).collect::<Vec<_>>().join("\n");
    if out.chars().count() > chars {
        out = out.chars().take(chars).collect::<String>().trim_end().to_owned();
    }
    if out.len() < text.trim_end().len() {
        out.push('…');
    }
    out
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
        cut = text.chars().take(most).collect::<String>();
        cut.push('…');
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

fn answer_button(p: &Palette, id: impl Into<SharedString>, label: &str, kind: theme::ButtonKind, small: bool, on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> AnyElement {
    if !small {
        return stage_button(p, id, label, kind, false, on_click).into_any_element();
    }
    theme::button(p, id, label.to_owned(), None, kind).h(theme::z(28.)).px(theme::z(12.)).text_size(theme::z(13.)).rounded(theme::z(14.)).on_click(on_click).test_support().into_any_element()
}

fn stage_button(p: &Palette, id: impl Into<SharedString>, label: &str, kind: theme::ButtonKind, wide: bool, on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> impl IntoElement {
    theme::button(p, id, label.to_owned(), None, kind).h(theme::z(38.)).px(theme::z(16.)).text_size(theme::z(14.)).rounded(theme::z(19.)).when(wide, |d| d.w_full().justify_center()).on_click(on_click).test_support()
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
        1_000..1_000_000 => format!("{:.1}k", n as f64 / 1e3),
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

pub(crate) fn needs_split(ask: &str) -> (String, String) {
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
    t.options.is_empty() && t.ask.as_deref().is_some_and(|a| needs_split(a).0.trim_end().ends_with('?'))
}

fn blocked(t: &Task) -> bool {
    t.outcome.as_ref().is_some_and(|o| o.confirmed && o.kind == "blocked") && !t.state.finished()
}

pub(crate) fn stuck(t: &Task) -> bool {
    (t.state == TaskState::Review && t.failure.is_some() && t.options.is_empty()) || blocked(t)
}

fn pr_name(url: &str) -> String {
    url.rsplit('/').next().filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())).map_or_else(|| "Pull Request".to_owned(), |n| format!("PR #{n}"))
}

fn task_link(t: &Task) -> Option<(String, String)> {
    match (&t.pr, &t.link, &t.landed) {
        (Some(pr), _, _) => Some((pr_name(pr), pr.clone())),
        (None, Some(url), Some(l)) => Some((l.chars().take(7).collect(), url.clone())),
        _ => None,
    }
}

fn state_mark(tone: Hsla, live: bool, p: &Palette) -> Option<Div> {
    if tone == p.blocked || tone == p.failed || tone == p.accent {
        Some(super::status_dot(tone, false, p))
    } else if live {
        Some(super::status_dot(theme::working(p), true, p))
    } else {
        None
    }
}

pub(crate) fn task_state(t: &Task, p: &Palette) -> (&'static str, Hsla) {
    if let Some(o) = t.outcome.as_ref().filter(|o| o.confirmed) {
        return match o.kind.as_str() {
            "blocked" => ("Blocked", p.failed),
            "cant_reproduce" => ("No repro", p.blocked),
            "already_done" => ("Already done", p.finished),
            "no_root_cause" => ("No root cause", p.failed),
            _ => ("Partial", p.blocked),
        };
    }
    match t.state {
        TaskState::Review if stuck(t) => ("Stuck", p.failed),
        TaskState::Landed if draft_pr(t) => ("Draft PR", p.blocked),
        TaskState::Landed if pr_open(t) => ("Ready to merge", p.accent),
        TaskState::Running if super::board::limit_wait(t).is_some() => ("Waiting", p.secondary),
        TaskState::Running if t.building.is_some() => ("Options", p.info),
        TaskState::Running => ("Working", p.info),
        TaskState::Planned => ("Planned", p.info),
        TaskState::Proving => ("Proving", p.info),
        TaskState::Landing => ("Landing", p.info),
        TaskState::Checking => ("CI", p.info),
        TaskState::Review => ("Needs you", p.blocked),
        TaskState::Ready => ("Queued", p.secondary),
        TaskState::Draft => ("Draft", p.tertiary),
        TaskState::Landed if t.walk && t.tried.iter().any(|c| !c.ok) => ("Found faults", p.failed),
        TaskState::Landed if t.walk => ("All works", p.finished),
        TaskState::Landed => ("Landed", p.finished),
        TaskState::Dropped => ("Dropped", p.tertiary),
        _ => ("Unknown", p.tertiary),
    }
}

fn card(p: &Palette) -> Div {
    v_flex().min_w_0().p(theme::z(18.)).gap(theme::z(10.)).rounded(theme::z(theme::R_PANEL)).border_1().border_color(p.separator).bg(p.raised)
}

fn card_head(p: &Palette, title: &str, count: Option<usize>, hot: bool) -> Div {
    h_flex()
        .gap(theme::z(8.))
        .items_center()
        .child(div().set(Type::Headline).text_color(p.label).child(title.to_owned()))
        .children(count.map(|n| theme::count_pill(p, n.to_string(), hot)))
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
    Running,
    Done,
    All,
}

impl RunsFilter {
    pub(crate) const ALL: [RunsFilter; 5] = [RunsFilter::Active, RunsFilter::Needs, RunsFilter::Running, RunsFilter::Done, RunsFilter::All];

    pub(crate) fn label(self) -> &'static str {
        match self {
            RunsFilter::Active => "Active",
            RunsFilter::Needs => "Needs you",
            RunsFilter::Running => "Running",
            RunsFilter::Done => "Done",
            RunsFilter::All => "All",
        }
    }

    pub(crate) fn id(self) -> &'static str {
        match self {
            RunsFilter::Active => "active",
            RunsFilter::Needs => "needs",
            RunsFilter::Running => "running",
            RunsFilter::Done => "done",
            RunsFilter::All => "all",
        }
    }
}

pub(crate) fn group_runs(kept: &[&Task]) -> Vec<(String, u8)> {
    let ids: std::collections::HashSet<&str> = kept.iter().map(|t| t.id.as_str()).collect();
    let mut out = Vec::with_capacity(kept.len());
    for t in kept {
        if t.parent.as_deref().is_some_and(|p| ids.contains(p)) {
            continue;
        }
        out.push((t.id.clone(), 0));
        for c in kept.iter().filter(|c| c.parent.as_deref() == Some(t.id.as_str())) {
            out.push((c.id.clone(), 1));
        }
    }
    out
}

const COLS: [(&str, Option<f32>); 8] = [("From", Some(150.)), ("Task", None), ("State", Some(124.)), ("Age", Some(52.)), ("Now", None), ("Cost", Some(76.)), ("Diff", Some(96.)), ("Link", Some(104.))];

fn col(i: usize) -> Div {
    match COLS[i].1 {
        Some(w) => div().w(theme::z(w)).flex_shrink_0().px(theme::z(8.)),
        None => {
            let mut d = div().flex_1().min_w(theme::z(if COLS[i].0 == "Task" { 180. } else { 120. })).px(theme::z(8.));
            d.style().flex_grow = Some(if COLS[i].0 == "Task" { 2. } else { 1. });
            d
        }
    }
}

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

    fn cost_text(&self, t: &Task) -> String {
        let cost = self.task_cost(t);
        if cost >= 0.005 {
            return format!("${cost:.2}");
        }
        self.task_tokens(t).map_or_else(|| "–".to_owned(), |n| format!("{} tok", tokens(n)))
    }

    fn board_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let paused = self.factory_paused();
        let roomy = self.runs_w.get() >= f32::from(theme::z(560.));
        let head = h_flex()
            .w_full()
            .gap(theme::z(12.))
            .items_center()
            .child(div().flex_shrink_0().set(Type::Title).text_color(p.label).child("Runs"))
            .child(div().min_w_0().truncate().set(Type::Subheadline).text_color(p.secondary).child(self.board_label()))
            .child(div().flex_1())
            .child(
                theme::button(&p, "runs-new", if roomy { "New Task" } else { "" }, Some("plus"), theme::ButtonKind::Secondary)
                    .flex_shrink_0()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.stage_pick_now(Some("new".into()));
                        cx.notify();
                    }))
                    .test_support(),
            )
            .child(
                theme::button(&p, "board-pause", if !roomy { "" } else if paused { "Resume" } else { "Pause" }, Some(if paused { "play" } else { "pause" }), theme::ButtonKind::Secondary)
                    .flex_shrink_0()
                    .on_click(cx.listener(move |this, _, window, cx| this.set_paused(!paused, window, cx)))
                    .test_support(),
            );
        let pool = self.runs_pool();
        let mut chips = h_flex().gap(theme::z(4.)).items_center().flex_wrap();
        for f in RunsFilter::ALL {
            let on = self.runs_filter == f;
            let n = pool.iter().filter(|t| self.runs_keeps(t, f)).count();
            chips = chips.child(
                h_flex()
                    .id(SharedString::from(format!("runs-filter-{}", f.id())))
                    .test_support()
                    .h(theme::z(28.))
                    .px(theme::z(12.))
                    .gap(theme::z(6.))
                    .items_center()
                    .rounded(theme::z(14.))
                    .cursor_pointer()
                    .when(on, |d| d.bg(p.selection))
                    .when(!on, |d| d.hover(|d| d.bg(p.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.runs_filter = f;
                        cx.notify();
                    }))
                    .child(div().set(Type::Subheadline).font_weight(if on { FontWeight::SEMIBOLD } else { FontWeight::NORMAL }).text_color(if on { p.label } else { p.secondary }).child(f.label()))
                    .child(div().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.tertiary).child(n.to_string())),
            );
        }
        let search = h_flex()
            .w(theme::z(220.))
            .flex_shrink_0()
            .h(theme::z(30.))
            .px(theme::z(10.))
            .gap(theme::z(6.))
            .items_center()
            .rounded(theme::z(15.))
            .bg(p.fill)
            .child(Icon::empty().path("icons/search.svg").size(theme::z(13.)).text_color(p.tertiary))
            .child(div().flex_1().min_w_0().text_size(theme::z(13.)).child(Input::new(&self.runs_query).id("runs-search").appearance(false)));
        let bar = h_flex().w_full().gap(theme::z(12.)).items_center().child(div().flex_1().min_w_0().child(chips)).child(search);
        v_flex()
            .id("board-list")
            .test_support()
            .size_full()
            .min_w_0()
            .max_w(theme::z(1280.))
            .mx_auto()
            .px(theme::z(40.))
            .pt(theme::z(28.))
            .pb(theme::z(24.))
            .gap(theme::z(16.))
            .child(head)
            .child(bar)
            .child(self.board_table(cx))
            .into_any_element()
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
        let now = super::now_ms();
        match f {
            RunsFilter::Active => !t.state.finished() || now.saturating_sub(t.updated_ms) < 86_400_000 || t.parent.as_ref().is_some_and(|p| self.tasks.iter().any(|x| &x.id == p && !x.state.finished())),
            RunsFilter::Needs => t.state == TaskState::Review || self.plan_stalled(t),
            RunsFilter::Running => matches!(t.state, TaskState::Running | TaskState::Proving | TaskState::Landing | TaskState::Checking | TaskState::Planned | TaskState::Ready),
            RunsFilter::Done => t.state == TaskState::Landed,
            RunsFilter::All => true,
        }
    }

    pub(crate) fn runs_rows(&self, cx: &App) -> Vec<(String, u8)> {
        let query = self.runs_query.read(cx).value().trim().to_lowercase();
        let kept: Vec<&Task> = self
            .runs_pool()
            .into_iter()
            .filter(|t| self.runs_keeps(t, self.runs_filter))
            .filter(|t| query.is_empty() || t.title.to_lowercase().contains(&query) || t.id.to_lowercase().starts_with(&query) || super::projects::folder_name(&t.repo).to_lowercase().contains(&query))
            .collect();
        group_runs(&kept)
    }

    #[allow(dead_code)]
    fn board_status(&self, tasks: &[&Task], now: u64, cx: &mut Context<Self>) -> Div {
        let p = self.palette.get();
        let need: Vec<&Task> = tasks.iter().copied().filter(|t| t.state == TaskState::Review && !stuck(t)).collect();
        let stuck_ones: Vec<&Task> = tasks.iter().copied().filter(|t| stuck(t)).collect();
        let entry = |prefix: &str, t: &Task, tone: Hsla, cx: &mut Context<Self>| {
            let id = t.id.clone();
            v_flex()
                .id(SharedString::from(format!("{prefix}-{}", t.id)))
                .test_support()
                .w_full()
                .px(theme::z(10.))
                .py(theme::z(8.))
                .gap(theme::z(2.))
                .rounded(theme::z(theme::R_CONTROL))
                .cursor_pointer()
                .hover(|d| d.bg(p.hover))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.stage_pick_now(Some(id.clone()));
                    cx.notify();
                }))
                .child(
                    h_flex()
                        .gap(theme::z(8.))
                        .items_center()
                        .child(div().size(theme::z(7.)).flex_shrink_0().rounded_full().bg(tone))
                        .child(div().flex_1().min_w_0().truncate().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child(t.title.clone()))
                        .child(div().flex_shrink_0().set(Type::Code).text_color(p.tertiary).child(short_id(&t.id))),
                )
                .child(div().pl(theme::z(15.)).set(Type::Subheadline).text_color(p.secondary).truncate().child(needs_split(&t.ask.clone().unwrap_or_else(|| self.outcome(t))).0))
        };
        let mut needs = card(&p).flex_1().child(card_head(&p, "Needs you", Some(need.len()), !need.is_empty()));
        if need.is_empty() {
            needs = needs.child(div().set(Type::Subheadline).text_color(p.secondary).child("Nothing waits on you right now."));
        }
        for t in need.iter().take(5) {
            needs = needs.child(entry("board-need", t, p.blocked, cx));
        }
        if need.len() > 5 {
            needs = needs.child(div().px(theme::z(10.)).set(Type::Subheadline).text_color(p.tertiary).child(format!("and {} more below", need.len() - 5)));
        }
        let mut stuck_card = card(&p).flex_1().child(card_head(&p, "Stuck or blocked", Some(stuck_ones.len()), false));
        if stuck_ones.is_empty() {
            stuck_card = stuck_card.child(div().set(Type::Subheadline).text_color(p.secondary).child("Nothing is stuck."));
        }
        for t in stuck_ones.iter().take(5) {
            stuck_card = stuck_card.child(entry("board-stuck", t, p.failed, cx));
        }
        h_flex().w_full().gap(theme::z(16.)).items_start().child(needs).child(stuck_card).child(self.limits_card(now))
    }

    fn limits_card(&self, now: u64) -> Div {
        let p = self.palette.get();
        let paused = self.factory_paused();
        let mut c = card(&p).w(theme::z(300.)).flex_shrink_0().child(
            h_flex()
                .gap(theme::z(8.))
                .items_center()
                .child(div().flex_1().set(Type::Headline).text_color(p.label).child("Limits"))
                .child(theme::badge(if paused { "Paused" } else if self.week_rests() { "Resting" } else { "Running" }, if paused || self.week_rests() { p.blocked } else { p.finished })),
        );
        let mut any = false;
        for (name, word) in [("five_hour", "5 hours"), ("seven_day", "This week")] {
            let Some(w) = self.usage.iter().find(|w| w.name == name) else { continue };
            any = true;
            let over = w.resets_at.is_some_and(|r| (r as u64) * 1000 <= now);
            let used = if over { 0.0 } else { w.used.clamp(0.0, 1.0) };
            let tone = if used >= 0.9 { p.failed } else if used >= 0.7 { p.blocked } else { p.finished };
            let resets = w.resets_at.filter(|_| !over).map(|r| format!("resets in {}", age(now, (r as u64) * 1000))).unwrap_or_default();
            c = c.child(
                v_flex()
                    .gap(theme::z(5.))
                    .child(
                        h_flex()
                            .gap(theme::z(8.))
                            .items_baseline()
                            .child(div().flex_1().set(Type::Subheadline).font_weight(FontWeight::MEDIUM).text_color(p.label).child(word))
                            .child(div().set(Type::Subheadline).text_color(p.tertiary).child(resets))
                            .child(div().w(theme::z(36.)).flex_shrink_0().flex().justify_end().set(Type::Subheadline).font_features(theme::tabular()).text_color(tone).child(format!("{:.0}%", used * 100.0))),
                    )
                    .child(div().h(theme::z(5.)).w_full().rounded_full().bg(p.fill).child(div().h_full().rounded_full().bg(tone).w(relative(used as f32)))),
            );
        }
        if !any {
            c = c.child(div().set(Type::Subheadline).text_color(p.secondary).child("No usage known yet."));
        }
        if let Some(m) = &self.metrics {
            let n = m.tokens_today.input + m.tokens_today.output + m.tokens_today.cache_write;
            let week = m.week_today.map_or_else(String::new, |w| format!(", {:.1}% of the week", w * 100.0));
            c = c.child(div().set(Type::Subheadline).text_color(p.secondary).child(format!("Today: {} tokens of factory work{week}", tokens(n))));
        }
        c
    }

    fn runs_columns(&self) -> ([bool; 8], bool) {
        let w = self.runs_w.get();
        let wide = |v: f32| w >= f32::from(theme::z(v));
        ([true, true, true, true, wide(640.), wide(1060.), wide(940.), true], !wide(880.))
    }

    fn board_row(&self, t: &Task, depth: u8, now: u64, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let (show, narrow_from) = self.runs_columns();
        let cell = |i: usize| if i == 0 && narrow_from { div().w(theme::z(36.)).flex_shrink_0().px(theme::z(8.)) } else { col(i) };
            let (word, tone) = task_state(t, &p);
            let quiet = if tone == p.blocked || tone == p.failed { tone } else { p.secondary };
            let from = self.task_hops(t).into_iter().next().map(|h| {
                h_flex()
                    .min_w_0()
                    .gap(theme::z(6.))
                    .items_center()
                    .child(Icon::empty().path(format!("icons/{}.svg", h.icon)).size(theme::z(13.)).text_color(p.tertiary))
                    .when(!narrow_from, |d| d.child(div().min_w_0().truncate().set(Type::Subheadline).text_color(p.secondary).child(h.label)))
            });
            let now_text = match t.state {
                TaskState::Review => super::now::lead_of(&needs_split(&t.ask.clone().unwrap_or_else(|| self.outcome(t))).0).0.replace('`', ""),
                TaskState::Draft => String::new(),
                TaskState::Landed | TaskState::Dropped => self.outcome(t),
                TaskState::Ready if !t.deps.is_empty() => format!("After {}", t.deps.iter().map(|d| short_id(d)).collect::<Vec<_>>().join(", ")),
                TaskState::Ready => self.file_wait(t).map(|(o, path)| format!("Waits for {}: both change {path}", short_id(&o))).unwrap_or_default(),
                _ => self.stage_doing(t),
            };
            let (added, removed) = t.changes.iter().fold((0u32, 0u32), |(a, r), f| (a + f.added, r + f.removed));
            let on = self.stage_pick.as_deref() == Some(t.id.as_str());
            let title = if t.also.is_empty() { t.title.clone() } else { format!("{} +{}", t.title, t.also.iter().map(|a| super::projects::folder_name(&a.repo)).collect::<Vec<_>>().join(" +")) };
            let id = t.id.clone();
            let link = task_link(t).map(|(text, url)| {
                theme::button(&p, SharedString::from(format!("board-link-{}", t.id)), text, Some("arrow-up-right"), theme::ButtonKind::Ghost)
                    .h(theme::z(24.))
                    .px(theme::z(8.))
                    .text_color(p.accent)
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        cx.open_url(&url);
                    })
                    .test_support()
            });
            let row = h_flex()
                    .id(SharedString::from(format!("board-row-{}", t.id)))
                    .test_support()
                    .w_full()
                    .min_h(theme::z(44.))
                    .py(theme::z(6.))
                    .px(theme::z(8.))
                    .items_center()
                    .border_b_1()
                    .border_color(p.separator.opacity(0.6))
                    .cursor_pointer()
                    .when(on, |d| d.bg(p.selection))
                    .when(!on, |d| d.hover(|d| d.bg(p.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.stage_pick_now(Some(id.clone()));
                        cx.notify();
                    }))
                    .child(cell(0).children(from))
                    .child(
                        col(1)
                            .flex()
                            .items_center()
                            .gap(theme::z(8.))
                            .when(depth > 0, |d| d.pl(theme::z(8. + 18. * depth as f32)).child(div().w(theme::z(10.)).h(theme::z(1.)).flex_shrink_0().bg(p.separator)))
                            .child(div().min_w_0().truncate().set(Type::Body).font_weight(if depth > 0 { FontWeight::NORMAL } else { FontWeight::MEDIUM }).text_color(p.label).child(title)),
                    )
                    .child(col(2).flex().items_center().gap(theme::z(11.)).child(div().size(px(8.)).flex_shrink_0().children(state_mark(tone, self.task_live(t), &p))).child(div().truncate().set(Type::Subheadline).text_color(if quiet == p.secondary { p.label } else { quiet }).child(word)))
                    .child(col(3).set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(age(t.created_ms, now)))
                    .when(show[4], |d| d.child(col(4).truncate().set(Type::Subheadline).text_color(p.secondary).child(now_text)))
                    .when(show[5], |d| d.child(col(5).set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(self.cost_text(t))))
                    .when(show[6], |d| d.child(
                        col(6)
                            .child(
                                h_flex()
                                    .gap(theme::z(6.))
                                    .set(Type::Subheadline)
                                    .font_features(theme::tabular())
                                    .when(added + removed > 0, |d| d.child(div().text_color(p.secondary).child(format!("+{added}"))).child(div().text_color(p.secondary).child(format!("−{removed}"))))
                                    .when(added + removed == 0, |d| d.child(div().text_color(p.quaternary).child("–"))),
                            ),
                    ))
                    .child(col(7).children(link))
                    .into_any_element();
        row
    }

    fn board_table(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = self.palette.get();
        let (show, narrow_from) = self.runs_columns();
        let cell = |i: usize| if i == 0 && narrow_from { div().w(theme::z(36.)).flex_shrink_0().px(theme::z(8.)) } else { col(i) };
        let mut head = h_flex().w_full().flex_shrink_0().h(theme::z(34.)).px(theme::z(8.)).items_center().border_b_1().border_color(p.separator).set(Type::Subheadline).font_weight(FontWeight::MEDIUM).text_color(p.tertiary);
        for (i, (name, _)) in COLS.iter().enumerate() {
            if show[i] {
                head = head.child(cell(i).truncate().child(if i == 0 && narrow_from { "" } else { *name }));
            }
        }
        let rows = std::rc::Rc::new(self.runs_rows(cx));
        let count = rows.len();
        let body: AnyElement = if count == 0 {
            let empty = if self.tasks.is_empty() { "No tasks yet. Ask on Now, or start one with New Task." } else { "Nothing here." };
            div().w_full().py(theme::z(32.)).flex().justify_center().set(Type::Body).text_color(p.secondary).child(empty).into_any_element()
        } else {
            let list = rows.clone();
            let part = super::holding();
            uniform_list(
                "runs-list",
                count,
                cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                    let now = super::now_ms();
                    super::held_by(part, || {
                        range
                            .filter_map(|i| {
                                let (id, depth) = list.get(i)?;
                                let t = this.tasks.iter().find(|t| &t.id == id)?.clone();
                                Some(this.board_row(&t, *depth, now, cx))
                            })
                            .collect()
                    })
                }),
            )
            .flex_1()
            .min_h_0()
            .into_any_element()
        };
        let seen = self.runs_w.clone();
        let measure = canvas(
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
        .size_full();
        card(&p).id("runs-card").relative().w_full().flex_1().min_h_0().p(theme::z(10.)).gap(theme::z(0.)).child(measure).child(head).child(body)
    }

    fn talk_el(&self, cx: &mut Context<Self>) -> AnyElement {
        use tessel_proto::item::ItemBody;
        let p = self.palette.get();
        let items = self.foreman.and_then(|s| self.items_of(s)).map(|i| i.to_vec()).unwrap_or_default();
        let plain = foreman_plain;
        let busy = self.foreman.and_then(|s| self.model.sessions.iter().find(|x| x.id == s)).is_some_and(|s| matches!(s.run_state, tessel_proto::RunState::Starting | tessel_proto::RunState::Working));
        let mut log = v_flex().w_full().max_w(theme::z(820.)).mx_auto().px(theme::z(40.)).py(theme::z(20.)).gap(theme::z(16.));
        if items.is_empty() {
            log = log.child(
                v_flex()
                    .w_full()
                    .py(theme::z(40.))
                    .gap(theme::z(6.))
                    .items_center()
                    .child(div().set(Type::Headline).text_color(p.label).child("Ask the factory anything"))
                    .child(div().max_w(theme::z(480.)).set(Type::Subheadline).text_color(p.secondary).child("It files tasks, reads Slack, changes settings and explains how things work. Name a task with @ and its id.")),
            );
        }
        let start = items.len().saturating_sub(80);
        for it in &items[start..] {
            match &it.body {
                ItemBody::User { text, .. } => {
                    log = log.child(h_flex().w_full().justify_end().child(div().max_w(theme::z(560.)).px(theme::z(14.)).py(theme::z(10.)).rounded(theme::z(theme::R_CARD)).bg(p.selection).set(Type::Prose).text_color(p.label).child(plain(text))));
                }
                ItemBody::Text { text, .. } if it.parent.is_none() && !text.trim().is_empty() => {
                    log = log.child(div().w_full().set(Type::Prose).text_color(p.label).child(text.trim().to_owned()));
                }
                ItemBody::Tool { tool, input, .. } if it.parent.is_none() => {
                    let (_, verb, what, _) = super::tool_parts(tool, input);
                    log = log.child(h_flex().w_full().gap(theme::z(8.)).items_center().child(div().flex_shrink_0().set(Type::Subheadline).font_weight(FontWeight::MEDIUM).text_color(p.secondary).child(verb)).child(div().flex_1().min_w_0().truncate().set(Type::Subheadline).text_color(p.tertiary).child(what)));
                }
                _ => {}
            }
        }
        let head = h_flex()
            .w_full()
            .max_w(theme::z(820.))
            .mx_auto()
            .h_full()
            .px(theme::z(40.))
            .gap(theme::z(12.))
            .items_center()
            .child(div().flex_shrink_0().set(Type::Title).text_color(p.label).child("Conversation"))
            .when(busy, |d| d.child(theme::badge("Working", p.info)))
            .child(div().flex_1())
            .children(self.factory_said.clone().filter(|(_, s)| !s.is_empty()).map(|(ok, said)| div().max_w(theme::z(420.)).truncate().set(Type::Subheadline).text_color(if ok { p.secondary } else { p.failed }).child(said)));
        let field = h_flex()
            .w_full()
            .h(theme::z(44.))
            .pl(theme::z(16.))
            .pr(theme::z(6.))
            .gap(theme::z(8.))
            .items_center()
            .rounded(theme::z(theme::by_height(44.)))
            .border_1()
            .border_color(p.separator)
            .bg(p.raised)
            .child(div().flex_1().min_w_0().text_size(theme::z(14.)).child(Input::new(&self.talk_input).id("talk-input").appearance(false)))
            .child(
                theme::button(&p, "talk-send", "Send", Some("arrow-up"), theme::ButtonKind::Primary)
                    .h(theme::z(32.))
                    .rounded(theme::z(16.))
                    .on_click(cx.listener(|this, _, window, cx| this.talk_send(window, cx)))
                    .test_support(),
            );
        v_flex()
            .id("talk")
            .test_support()
            .size_full()
            .min_w_0()
            .bg(p.window)
            .child(div().flex_shrink_0().w_full().h(theme::z(72.)).border_b_1().border_color(p.separator).child(head))
            .child(div().id("talk-log").flex_1().min_h_0().flex().flex_col().justify_end().overflow_y_scroll().child(log))
            .child(div().flex_shrink_0().w_full().max_w(theme::z(820.)).mx_auto().px(theme::z(40.)).pt(theme::z(12.)).pb(theme::z(24.)).child(field))
            .on_click(cx.listener(|this, _, _, cx| {
                this.talk_focus = true;
                cx.notify();
            }))
            .into_any_element()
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

    fn task_rail(&self, t: &Task) -> AnyElement {
        use tessel_proto::task::TaskEventKind;
        let p = self.palette.get();
        let id = t.id.clone();
        let row = |name: &str, value: AnyElement| h_flex().w_full().min_h(theme::z(30.)).gap(theme::z(10.)).items_center().child(div().w(theme::z(84.)).flex_shrink_0().set(Type::Subheadline).text_color(p.tertiary).child(name.to_owned())).child(div().flex_1().min_w_0().child(value));
        let text = |s: String, c: Hsla| div().min_w_0().truncate().set(Type::Subheadline).text_color(c).child(s).into_any_element();
        let mut facts = v_flex().w_full().gap(theme::z(2.));
        facts = facts.child(row("Project", text(super::projects::folder_name(&t.repo), p.secondary)));
        match &t.pr {
            Some(url) => {
                let ci: Vec<&tessel_proto::task::TaskEvent> = self.task_events.iter().filter(|e| e.task_id == t.id && matches!(e.kind, TaskEventKind::Ci | TaskEventKind::OpenedPr | TaskEventKind::Merging | TaskEventKind::Merged)).collect();
                let (ci_word, ci_tone) = match t.state {
                    TaskState::Checking => ("CI running", p.info),
                    TaskState::Landed if t.landed.is_some() => ("Merged", p.finished),
                    TaskState::Landing => ("Merging", p.info),
                    _ if ci.last().is_some_and(|e| e.detail.contains('✗') || e.detail.to_lowercase().contains("fail")) => ("CI failed", p.failed),
                    _ => ("Open", p.secondary),
                };
                let open = url.clone();
                facts = facts.child(row(
                    "Pull request",
                    h_flex()
                        .gap(theme::z(8.))
                        .items_center()
                        .child(theme::button(&p, SharedString::from(format!("task-detail-pr-{id}")), pr_name(url), Some("arrow-up-right"), theme::ButtonKind::Ghost).h(theme::z(26.)).px(theme::z(6.)).text_color(p.accent).on_click(move |_, _, cx| cx.open_url(&open)).test_support())
                        .child(theme::badge(ci_word, ci_tone))
                        .into_any_element(),
                ));
            }
            None => {
                let dest = t.land.clone().unwrap_or_else(|| self.daemon_settings.as_ref().map_or_else(|| "main".into(), |d| d.land.clone()));
                let value = match &t.landed {
                    Some(sha) => format!("committed {} to {dest}", sha.chars().take(7).collect::<String>()),
                    None if dest == "pr" => "opens one when it lands".to_owned(),
                    None => format!("commits to {dest}"),
                };
                facts = facts.child(row("Pull request", text(value, p.tertiary)));
            }
        }
        if let Some(o) = &t.outcome {
            let by = if o.confirmed { "checked" } else { "being checked" };
            facts = facts.child(row("Outcome", text(format!("{} · {by}", super::sentence(&tessel_proto::task::outcome_word(&o.kind).to_lowercase())), p.secondary)));
        }
        facts = facts.child(row("Age", text(age(t.created_ms, super::now_ms()), p.secondary)));
        if let Some(n) = self.task_tokens(t) {
            let week = t.week_share.filter(|w| *w > 0.0).map(|w| format!(" · {:.2}% of the week", w * 100.0)).unwrap_or_default();
            facts = facts.child(row("Tokens", text(format!("{}{week}", tokens(n)), p.secondary)));
        }
        if !t.also.is_empty() {
            facts = facts.child(row("Also in", text(t.also.iter().map(|a| super::projects::folder_name(&a.repo)).collect::<Vec<_>>().join(", "), p.secondary)));
        }
        let mut rail = v_flex().w(theme::z(300.)).flex_shrink_0().gap(theme::z(26.)).child(facts);
        if !t.spec.trim().is_empty() {
            rail = rail.child(v_flex().w_full().gap(theme::z(8.)).child(label(&p, "Asked")).child(div().set(Type::Subheadline).text_color(p.secondary).child(clip(t.spec.trim(), 10, 900))));
        }
        if !t.notes.is_empty() {
            let mut history = v_flex().w_full().gap(theme::z(8.)).child(label(&p, "History"));
            for n in t.notes.iter().rev().take(14) {
                history = history.child(
                    h_flex()
                        .gap(theme::z(10.))
                        .items_start()
                        .child(div().w(theme::z(40.)).flex_shrink_0().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.tertiary).child(clock(n.at_ms)))
                        .child(div().flex_1().min_w_0().set(Type::Subheadline).text_color(if n.by == "you" { p.label } else { p.secondary }).child(first_sentences(&super::sentence(&n.text), 160))),
                );
            }
            rail = rail.child(history);
        }
        rail.into_any_element()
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
    fn a_blocked_task_leads_with_what_it_needs() {
        let ask = "Local checks pass, but I can't reach it.\n\nWhat I couldn't do:\n- No credentials.\n\nNeeded: an Orchard API token, and the reporter's domain.";
        let (head, rest) = needs_split(ask);
        assert_eq!(head, "Needs an Orchard API token, and the reporter's domain.");
        assert!(rest.starts_with("Local checks pass") && rest.contains("- No credentials.") && !rest.contains("Needed:"));
        assert_eq!(needs_split("Which color?\n\nIt could be red or blue."), ("Which color?".to_owned(), "It could be red or blue.".to_owned()));
        assert_eq!(needs_split("Just one line."), ("Just one line.".to_owned(), String::new()));
    }
}
