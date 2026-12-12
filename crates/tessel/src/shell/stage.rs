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
        let first = |states: &[TaskState]| self.stage_list(states).into_iter().next();
        if let Some(t) = first(&[TaskState::Review]) {
            return Focus::Task(t);
        }
        if first(&[TaskState::Running, TaskState::Proving, TaskState::Landing, TaskState::Checking, TaskState::Planned]).is_some() {
            return Focus::All;
        }
        Focus::New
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

    pub(crate) fn stage_diff_el(&self, p: &Palette) -> Option<AnyElement> {
        let state = self.stage_diff.as_ref()?;
        let lines: usize = self.stage_diff_parts.iter().map(|d| d.unified.lines().count()).sum();
        let h = (lines as f32 * 20. + self.stage_diff_parts.len() as f32 * 44. + 16.).clamp(180., 720.);
        Some(
            div()
                .id("stage-diff")
                .test_support()
                .w_full()
                .h(theme::z(h))
                .rounded(theme::z(24.))
                .overflow_hidden()
                .border_1()
                .border_color(p.separator)
                .bg(p.raised)
                .child(gpui_kit::component::diff::Diff::new(state).size_full().border_0())
                .into_any_element(),
        )
    }

    pub(crate) fn stage_main(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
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
            Focus::Task(t) => self.stage_task(t, cx),
            Focus::All => self.board_list(cx),
            Focus::New => v_flex().w_full().max_w(theme::z(820.)).mx_auto().px(theme::z(48.)).pt(theme::z(56.)).pb(theme::z(48.)).gap(theme::z(36.)).child(self.task_composer(cx)).children(self.task_starts(cx)).into_any_element(),
            Focus::Issues => v_flex().w_full().max_w(theme::z(880.)).mx_auto().px(theme::z(48.)).pt(theme::z(36.)).pb(theme::z(48.)).child(self.issues_tab(cx)).into_any_element(),
            Focus::Rules => v_flex().w_full().max_w(theme::z(880.)).mx_auto().px(theme::z(48.)).pt(theme::z(36.)).pb(theme::z(48.)).child(self.rules_tab(cx)).into_any_element(),
        };
        div().id("stage").test_support().size_full().min_w_0().overflow_x_hidden().overflow_y_scroll().bg(p.window).child(main).into_any_element()
    }

    pub(crate) fn stage_el(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        h_flex()
            .id("board")
            .size_full()
            .items_start()
            .child(div().w(theme::z(RAIL)).flex_shrink_0().h_full().border_r_1().border_color(p.separator).child(self.stage_rail_body(cx)))
            .child(div().flex_1().min_w_0().h_full().child(self.stage_main(cx)))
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
                    let _ = this.exec("app.view", &serde_json::json!({"view": view}), window, cx);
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
        let paused = self.factory_paused();
        let focus_id = match self.stage_focus() {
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
        let needs = self.stage_list(&[TaskState::Review]);
        let busy = self.stage_list(&[TaskState::Running, TaskState::Proving, TaskState::Landing, TaskState::Checking, TaskState::Planned]);
        let next = self.stage_list(&[TaskState::Ready]);
        let landed: Vec<&Task> = self.stage_list(&[TaskState::Landed]).into_iter().take(12).collect();
        let drafts = self.stage_list(&[TaskState::Draft]);
        let issues = self.board_issues.as_ref().and_then(|(_, got)| got.as_ref().ok()).map_or(0, |v| v.len());
        let nav = v_flex()
            .flex_shrink_0()
            .gap(theme::z(1.))
            .child(div().mx(theme::z(theme::SIDE_INSET)).mb(theme::z(6.)).child(self.host_picker(cx)))
            .child(nav_row("stage-all", "layout-grid", "All work".into(), focus_id == "all").on_click(pick("all", cx)).test_support())
            .child(nav_row("stage-new", "square-pen", "New task".into(), focus_id == "new").on_click(pick("new", cx)).test_support())
            .child(nav_row("stage-talk", "message-square", "Talk to the factory".into(), focus_id == "talk").on_click(pick("talk", cx)).test_support())
            .child(nav_row("board-tab-issues", "circle-dot", "Issues".into(), focus_id == "issues").when(issues > 0, |d| d.child(theme::count_pill(&p, issues.to_string(), false))).on_click(pick("issues", cx)).test_support())
            .child(nav_row("board-tab-rules", "book-open", "Rules".into(), focus_id == "rules").on_click(pick("rules", cx)).test_support())
            .child(
                nav_row("board-pause", if paused { "play" } else { "pause" }, if paused { "Resume".into() } else { "Pause".into() }, false)
                    .when(paused, |d| d.child(div().flex_shrink_0().set(Type::Subheadline).text_color(p.blocked).child("Paused")))
                    .on_click(cx.listener(move |this, _, window, cx| this.set_paused(!paused, window, cx)))
                    .test_support(),
            );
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
        let controls = v_flex().px(theme::z(theme::SIDE_INSET)).pt(theme::z(10.)).gap(theme::z(6.)).child(scope).child(self.bother_picker(cx));

        let row = |id: String, pick: String, body: Div, cx: &mut Context<Self>| {
            let on = focus_id == pick;
            theme::side_row(&p, SharedString::from(id), on, theme::SIDE_TWO_H)
                .items_center()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.stage_pick_now(Some(pick.clone()));
                    cx.notify();
                }))
                .test_support()
                .child(body)
        };
        let heading = |text: &str| div().px(theme::z(theme::SIDE_INSET + theme::SIDE_PAD)).pt(theme::z(16.)).pb(theme::z(4.)).set(Type::Subheadline).font_weight(FontWeight::SEMIBOLD).text_color(p.secondary).child(text.to_owned());
        let title = |t: &Task, color: Hsla| div().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(color).truncate().child(t.title.clone());
        let sub = |text: String, color: Hsla| div().set(Type::Subheadline).text_color(color).truncate().child(text);
        let dotted = |t: &Task, core: Hsla, live: bool, line: String, line_color: Hsla| {
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(theme::z(2.))
                .child(title(t, p.label))
                .child(h_flex().gap(theme::z(6.)).items_center().child(div().w(theme::z(12.)).flex_shrink_0().flex().justify_center().child(super::status_dot(core, live, &p))).child(div().flex_1().min_w_0().child(sub(line, line_color))))
        };
        let mut list = v_flex().pb(theme::z(12.));
        if !needs.is_empty() {
            list = list.child(heading("Needs you"));
            for t in needs {
                let line = if t.options.is_empty() { "Waiting on you".to_owned() } else { format!("{} options", t.options.len()) };
                list = list.child(row(format!("stage-task-{}", t.id), t.id.clone(), dotted(t, p.blocked, false, line, p.secondary), cx));
            }
        }
        if !busy.is_empty() {
            list = list.child(heading("Working"));
            for t in busy {
                let line = self.stage_doing(t);
                list = list.child(row(format!("stage-task-{}", t.id), t.id.clone(), dotted(t, p.info, true, line, p.secondary), cx));
            }
        }
        if !next.is_empty() {
            list = list.child(heading("Next"));
            for t in next {
                let line = if t.deps.is_empty() { "Queued".to_owned() } else { "After another task".into() };
                list = list.child(row(format!("stage-task-{}", t.id), t.id.clone(), dotted(t, p.tertiary, false, line, p.tertiary), cx));
            }
        }
        if !landed.is_empty() {
            let ids: Vec<String> = landed.iter().map(|t| t.id.clone()).collect();
            list = list.child(
                h_flex()
                    .pr(theme::z(theme::SIDE_INSET))
                    .items_end()
                    .child(heading("Landed").flex_1())
                    .child(
                        theme::button(&p, "board-clear-done", "Clear", None, theme::ButtonKind::Ghost)
                            .h(theme::z(24.))
                            .px(theme::z(8.))
                            .rounded(theme::z(theme::by_height(24.)))
                            .text_color(p.secondary)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                for id in &ids {
                                    this.cmd(Cmd::Ask { tag: "task", req: Request::TaskAct { id: id.clone(), act: TaskAct::Clear } });
                                }
                                cx.notify();
                            }))
                            .test_support(),
                    ),
            );
            for t in landed {
                let mark = t.landed.as_deref().map(|s| if s.starts_with("http") { "Pull request merged".to_owned() } else if s.contains('/') { format!("Kept on {s}") } else { s.chars().take(7).collect() }).unwrap_or_default();
                list = list.child(row(format!("stage-task-{}", t.id), t.id.clone(), dotted(t, p.finished, false, mark, p.tertiary), cx));
            }
        }
        if !drafts.is_empty() {
            list = list.child(heading("Drafts"));
            for t in drafts {
                let line = if t.spec.trim().is_empty() { "Not started".to_owned() } else { t.spec.lines().next().unwrap_or_default().to_owned() };
                list = list.child(row(format!("stage-task-{}", t.id), t.id.clone(), dotted(t, p.quaternary, false, line, p.tertiary), cx));
            }
        }
        v_flex()
            .id("stage-rail")
            .size_full()
            .child(nav)
            .child(controls)
            .when(focus_id != "all", |d| d.child(div().id("stage-rail-list").flex_1().min_h_0().overflow_y_scroll().child(list)).children(self.usage_block()))
            .test_support()
            .into_any_element()
    }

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
        let mut col = v_flex().w_full().min_w_0().max_w(theme::z(1180.)).mx_auto().px(theme::z(48.)).pt(theme::z(28.)).pb(theme::z(48.)).gap(theme::z(20.));
        col = col.child(
            h_flex()
                .items_center()
                .gap(theme::z(6.))
                .child(div().flex_1().min_w_0().font_family(theme::DEFAULT_FONT).font_weight(FontWeight::SEMIBOLD).text_size(theme::z(17.)).text_color(p.secondary).truncate().child(t.title.clone()))
                .when(self.task_cost(t) >= 0.005, |d| d.child(div().pr(theme::z(8.)).text_size(theme::z(14.)).font_features(theme::tabular()).text_color(p.tertiary).child(format!("${:.2}", self.task_cost(t)))))
                .child(self.stage_side_actions(t, cx)),
        );
        let (headline, detail) = match t.state {
            TaskState::Review => needs_split(&t.ask.clone().unwrap_or_else(|| self.outcome(t))),
            TaskState::Landed => (self.outcome(t), String::new()),
            TaskState::Draft => (if t.spec.trim().is_empty() { t.title.clone() } else { t.spec.lines().next().unwrap_or_default().to_owned() }, String::new()),
            _ => (self.stage_doing(t), String::new()),
        };
        let long = headline.chars().count() > 70;
        col = col.child(
            div()
                .max_w(theme::z(if long { 760. } else { 900. }))
                .font_family(theme::DEFAULT_FONT)
                .font_weight(if long { FontWeight::SEMIBOLD } else { FontWeight::BOLD })
                .text_size(theme::z(if long { 21. } else { 32. }))
                .line_height(theme::z(if long { 29. } else { 38. }))
                .text_color(if t.state == TaskState::Landed { p.finished } else { p.label })
                .child(headline),
        );
        if !detail.is_empty() {
            col = col.child(
                div()
                    .max_w(theme::z(760.))
                    .set(Type::Prose)
                    .text_color(p.secondary)
                    .child(gpui_kit::component::text::TextView::markdown(SharedString::from(format!("stage-ask-{}", t.id)), detail).selectable(true).style(theme::prose(&p))),
            );
        }
        if matches!(t.state, TaskState::Running | TaskState::Proving | TaskState::Landing | TaskState::Checking)
            && let Some(feed) = t.session.and_then(|s| self.feed_el(s, 14))
        {
            col = col.child(div().w_full().p(theme::z(18.)).rounded(theme::z(theme::outer(theme::by_height(26.), 18.))).bg(p.raised).border_1().border_color(p.separator).child(feed));
        }
        if let Some(r) = t.review.clone().filter(|_| t.state == TaskState::Landed) {
            col = col.child(div().max_w(theme::z(720.)).text_size(theme::z(15.)).line_height(theme::z(22.)).text_color(p.secondary).child(r));
        }
        if let Some(row) = self.stage_answers(t, shown, swatched, cx) {
            col = col.child(row);
        }
        if self.changing_task.as_deref() == Some(t.id.as_str()) {
            col = col.child(
                v_flex()
                    .w_full()
                    .gap(theme::z(10.))
                    .child(div().w_full().h(theme::z(44.)).px(theme::z(16.)).flex().items_center().rounded(theme::z(theme::by_height(44.))).border_1().border_color(p.separator).bg(p.raised).text_size(theme::z(15.)).child(div().w_full().child(Input::new(&self.task_change).id("task-change").appearance(false))))
                    .child(
                        h_flex()
                            .w_full()
                            .gap(theme::z(10.))
                            .justify_end()
                            .child(stage_button(&p, "task-change-rule", "Send and Remember", theme::ButtonKind::Secondary, false, cx.listener(|this, _, window, cx| this.change_task_and_teach(window, cx))))
                            .child(stage_button(&p, "task-change-send", "Send", theme::ButtonKind::Primary, false, cx.listener(|this, _, window, cx| this.change_task(window, cx)))),
                    ),
            );
        }
        let diff = self.stage_diff_el(&p);
        let empty = t.changes.is_empty() && pictures.is_empty();
        if pictures.is_empty() {
            if !empty && let Some(row) = self.stage_checks_row(t, &p) {
                col = col.child(row);
            }
            if diff.is_none()
                && !empty
                && let Some(e) = self.stage_evidence(t, &p)
            {
                col = col.child(div().w_full().rounded(theme::z(24.)).bg(p.raised).border_1().border_color(p.separator).p(theme::z(20.)).child(e));
            }
        } else {
            let evidence = self.stage_evidence(t, &p);
            let shot = self.shot_src(&pictures[at]);
            let mat = div()
                .w_full()
                .h(theme::z(400.))
                .relative()
                .rounded(theme::z(MAT))
                .overflow_hidden()
                .bg(p.fill)
                .child(div().absolute().inset_0().child(self.mat_el(MAT, cx)))
                .child(
                    h_flex()
                        .relative()
                        .size_full()
                        .p(theme::z(MAT_PAD))
                        .gap(theme::z(MAT_PAD))
                        .child(
                            div()
                                .id("stage-shot")
                                .test_support()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .rounded(theme::z(theme::nested(MAT, MAT_PAD)))
                                .overflow_hidden()
                                .bg(p.window)
                                .shadow_lg()
                                .when_some(shot, |d, src| d.child(img(src).size_full().object_fit(ObjectFit::Cover))),
                        )
                        .when_some(evidence, |d, e| d.child(div().w(theme::z(340.)).flex_shrink_0().h_full().rounded(theme::z(theme::nested(MAT, MAT_PAD))).bg(p.window.opacity(0.94)).p(theme::z(18.)).overflow_hidden().child(e))),
                );
            col = col.child(mat);
            if pictures.len() > 1 {
                let mut strip = h_flex().gap(theme::z(8.)).flex_wrap();
                for (i, path) in pictures.iter().enumerate() {
                    let on = i == at;
                    strip = strip.child(
                        div()
                            .id(("stage-thumb", i))
                            .test_support()
                            .w(theme::z(104.))
                            .h(theme::z(66.))
                            .rounded(theme::z(12.))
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
                col = col.child(strip);
            }
        }
        col = col.child(self.task_details(t));
        if let Some(d) = diff {
            col = col.child(d);
        }
        col.into_any_element()
    }

    fn stage_checks_row(&self, t: &Task, p: &Palette) -> Option<AnyElement> {
        let proof = t.session.and_then(|s| self.model.sessions.iter().find(|x| x.id == s)).and_then(|s| s.proof.clone())?;
        let mut items: Vec<(Hsla, String)> = Vec::new();
        for v in &proof.verify {
            items.push((if v.ok { p.finished } else { p.failed }, v.command.clone()));
        }
        for tr in &proof.tried {
            items.push((if tr.ok { p.finished } else { p.failed }, tr.title.clone()));
        }
        for f in proof.standing().filter(|f| f.severity != tessel_proto::proof::Severity::Note).take(4) {
            items.push((p.blocked, f.title.clone()));
        }
        if items.is_empty() {
            return None;
        }
        let mut row = h_flex().w_full().flex_wrap().gap_x(theme::z(18.)).gap_y(theme::z(6.));
        for (color, text) in items {
            row = row.child(h_flex().gap(theme::z(8.)).items_center().child(div().size(theme::z(6.)).rounded_full().bg(color)).child(div().text_size(theme::z(13.)).text_color(if color == p.finished { p.secondary } else { color }).child(text)));
        }
        Some(row.into_any_element())
    }

    fn stage_evidence(&self, t: &Task, p: &Palette) -> Option<AnyElement> {
        let proof = t.session.and_then(|s| self.model.sessions.iter().find(|x| x.id == s)).and_then(|s| s.proof.clone());
        if t.changes.is_empty() && proof.is_none() {
            return None;
        }
        let label = |text: &str| div().pb(theme::z(8.)).text_size(theme::z(13.)).font_weight(FontWeight::SEMIBOLD).text_color(p.secondary).child(text.to_owned());
        let line = |text: String, color: Hsla| div().text_size(theme::z(13.)).line_height(theme::z(20.)).text_color(color).child(text);
        let check = |ok: bool, text: String| h_flex().gap(theme::z(10.)).items_center().child(div().size(theme::z(6.)).rounded_full().flex_shrink_0().bg(if ok { p.finished } else { p.failed })).child(div().flex_1().min_w_0().truncate().text_size(theme::z(13.)).line_height(theme::z(20.)).text_color(if ok { p.secondary } else { p.failed }).child(text));
        let mut col = v_flex().w_full().gap(theme::z(4.));
        if !t.changes.is_empty() {
            col = col.child(label("Changes"));
            for f in t.changes.iter().take(8) {
                col = col.child(
                    h_flex()
                        .gap(theme::z(8.))
                        .text_size(theme::z(12.5))
                        .line_height(theme::z(20.))
                        .child(div().flex_1().min_w_0().truncate().font_family(theme::mono()).text_color(p.label).child(f.path.clone()))
                        .child(div().font_features(theme::tabular()).text_color(p.finished).child(if f.added > 0 { format!("+{}", f.added) } else { String::new() }))
                        .child(div().font_features(theme::tabular()).text_color(p.failed).child(if f.removed > 0 { format!("−{}", f.removed) } else { String::new() })),
                );
            }
            if t.changes.len() > 8 {
                col = col.child(line(format!("and {} more", t.changes.len() - 8), p.tertiary));
            }
        }
        if let Some(proof) = proof {
            col = col.child(div().h(theme::z(14.))).child(label("Checks"));
            let mut any = false;
            for v in proof.verify.iter() {
                any = true;
                col = col.child(check(v.ok, v.command.clone()));
            }
            for tr in proof.tried.iter() {
                any = true;
                col = col.child(check(tr.ok, tr.title.clone()));
            }
            for f in proof.standing().filter(|f| f.severity != tessel_proto::proof::Severity::Note).take(4) {
                any = true;
                col = col.child(h_flex().gap(theme::z(10.)).items_center().child(div().size(theme::z(6.)).rounded_full().flex_shrink_0().bg(p.blocked)).child(div().flex_1().min_w_0().text_size(theme::z(13.)).line_height(theme::z(20.)).text_color(p.blocked).child(f.title.clone())));
            }
            if !any {
                col = col.child(line("The reviewers found nothing".into(), p.secondary));
            }
        }
        Some(col.into_any_element())
    }

    fn stage_answers(&self, t: &Task, shown: usize, swatched: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette.get();
        let id = t.id.clone();
        let mut row = h_flex().w_full().flex_wrap().gap(theme::z(12.)).items_end();
        let ask = |j: String, label: &'static str, kind: theme::ButtonKind, cx: &mut Context<Self>| {
            stage_button(&p, SharedString::from(format!("task-change-{j}")), label, kind, false, cx.listener(move |this, _, window, cx| {
                this.changing_task = Some(j.clone());
                this.task_change.update(cx, |s, cx| s.focus(window, cx));
                cx.notify();
            }))
            .into_any_element()
        };
        let act = |name: &str, label: &str, kind: theme::ButtonKind, a: TaskAct, cx: &mut Context<Self>| {
            let i = id.clone();
            stage_button(&p, SharedString::from(format!("task-{name}-{id}")), label, kind, false, cx.listener(move |this, _, _, cx| {
                let drop = matches!(a, TaskAct::Drop);
                this.act_task(&i, a.clone(), cx);
                if drop {
                    this.stage_pick_now(None);
                }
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
                    .child(stage_button(&p, SharedString::from(format!("task-choose-{id}")), &label, theme::ButtonKind::Primary, false, cx.listener(move |this, _, _, cx| this.act_task(&j, TaskAct::Choose { index: shown }, cx))))
                    .child(act("decide", "Let It Decide", theme::ButtonKind::Secondary, TaskAct::Decide, cx))
                    .child(ask(id.clone(), "Something Else", theme::ButtonKind::Ghost, cx));
            }
            TaskState::Review if !t.options.is_empty() => {
                for (i, o) in t.options.iter().enumerate() {
                    let j = id.clone();
                    row = row.child(stage_button(&p, SharedString::from(format!("task-choose-{id}-{i}")), &o.label, if i == 0 { theme::ButtonKind::Primary } else { theme::ButtonKind::Secondary }, false, cx.listener(move |this, _, _, cx| this.act_task(&j, TaskAct::Choose { index: i }, cx))));
                }
                row = row.child(act("decide", "Let It Decide", theme::ButtonKind::Secondary, TaskAct::Decide, cx)).child(ask(id.clone(), "Something Else", theme::ButtonKind::Ghost, cx));
            }
            TaskState::Review if t.changes.is_empty() && t.shots.is_empty() => {
                row = row.child(ask(id.clone(), "Tell It What to Do", theme::ButtonKind::Primary, cx)).child(act("decide", "Let It Decide", theme::ButtonKind::Secondary, TaskAct::Decide, cx));
            }
            TaskState::Review => {
                row = row
                    .child(act("land", "Land", theme::ButtonKind::Primary, TaskAct::Land, cx))
                    .child(act("decide", "Let It Decide", theme::ButtonKind::Secondary, TaskAct::Decide, cx))
                    .child(ask(id.clone(), "Ask for Changes", theme::ButtonKind::Secondary, cx));
            }
            TaskState::Draft => {
                row = row.child(act("ready", "Start", theme::ButtonKind::Primary, TaskAct::Ready, cx)).child(act("plan", "Plan", theme::ButtonKind::Secondary, TaskAct::Plan, cx));
            }
            TaskState::Dropped => {
                row = row.child(act("revive", if t.session.is_some() { "Bring Back" } else { "Start Again" }, theme::ButtonKind::Primary, TaskAct::Ready, cx));
            }
            TaskState::Landed => {
                if let Some(why) = draft_reason(t).filter(|_| pr_open(t)) {
                    row = row.child(act("continue", "Finish the Pull Request", theme::ButtonKind::Primary, TaskAct::Change { text: format!("Finish what's still open in this pull request: {why}") }, cx));
                }
                row = row.child(act("clear", "Clear", theme::ButtonKind::Ghost, TaskAct::Clear, cx));
            }
            _ => {
                row = row.child(ask(id.clone(), "Change", theme::ButtonKind::Secondary, cx));
            }
        }
        if !t.state.finished() {
            row = row.child(act("drop", "Drop", theme::ButtonKind::Ghost, TaskAct::Drop, cx));
        }
        Some(row.into_any_element())
    }

    fn stage_side_actions(&self, t: &Task, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let id = t.id.clone();
        let small = |id: SharedString, label: &str, on_click: Click| {
            theme::button(&p, id, label.to_owned(), None, theme::ButtonKind::Ghost).h(theme::z(32.)).px(theme::z(12.)).text_size(theme::z(14.)).rounded(theme::z(16.)).text_color(p.secondary).on_click(on_click).test_support()
        };
        let mut row = h_flex().flex_shrink_0().gap(theme::z(2.)).items_center();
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

fn stage_button(p: &Palette, id: impl Into<SharedString>, label: &str, kind: theme::ButtonKind, wide: bool, on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> impl IntoElement {
    theme::button(p, id, label.to_owned(), None, kind).h(theme::z(44.)).px(theme::z(18.)).text_size(theme::z(15.)).rounded(theme::z(22.)).when(wide, |d| d.w_full().justify_center()).on_click(on_click).test_support()
}

pub(crate) fn short_id(id: &str) -> String {
    id.chars().take(6).collect()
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

fn tokens(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

fn pr_open(t: &Task) -> bool {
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
        TaskState::Running if t.building.is_some() => ("Options", p.info),
        TaskState::Running | TaskState::Planned => ("Working", p.info),
        TaskState::Proving => ("Proving", p.info),
        TaskState::Landing => ("Landing", p.info),
        TaskState::Checking => ("CI", p.info),
        TaskState::Review => ("Needs you", p.blocked),
        TaskState::Ready => ("Queued", p.secondary),
        TaskState::Draft => ("Draft", p.tertiary),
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

fn section(p: &Palette, title: &str) -> Div {
    v_flex().w_full().gap(theme::z(8.)).child(div().set(Type::Subheadline).font_weight(FontWeight::SEMIBOLD).text_color(p.secondary).child(title.to_owned()))
}

const COLS: [(&str, Option<f32>); 8] = [("ID", Some(72.)), ("Task", None), ("State", Some(112.)), ("Age", Some(52.)), ("Now", None), ("Cost", Some(76.)), ("Diff", Some(96.)), ("Link", Some(104.))];

fn col(i: usize) -> Div {
    match COLS[i].1 {
        Some(w) => div().w(theme::z(w)).flex_shrink_0().px(theme::z(8.)),
        None => div().flex_1().min_w_0().px(theme::z(8.)),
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
        let now = super::now_ms();
        let tasks = self.board_tasks();
        let count = |f: &dyn Fn(&Task) -> bool| tasks.iter().filter(|t| f(t)).count();
        let mut badges = h_flex().gap(theme::z(6.)).flex_wrap();
        for (n, word, tone) in [
            (count(&|t| t.state == TaskState::Review && !stuck(t)), "need you", p.blocked),
            (count(&|t| stuck(t)), "stuck", p.failed),
            (count(&|t| matches!(t.state, TaskState::Running | TaskState::Planned)), "working", p.info),
            (count(&|t| matches!(t.state, TaskState::Proving | TaskState::Landing | TaskState::Checking)), "checking", p.info),
            (count(&|t| t.state == TaskState::Ready), "queued", p.secondary),
            (count(&|t| t.state == TaskState::Draft), "drafts", p.tertiary),
        ] {
            if n > 0 {
                badges = badges.child(theme::badge(format!("{n} {word}"), tone));
            }
        }
        let head = h_flex()
            .w_full()
            .gap(theme::z(16.))
            .items_center()
            .child(div().flex_shrink_0().font_family(theme::DEFAULT_FONT).font_weight(FontWeight::BOLD).text_size(theme::z(26.)).text_color(p.label).child("All work"))
            .child(div().flex_shrink_0().set(Type::Body).text_color(p.secondary).child(self.board_label()))
            .child(div().flex_1().min_w_0().child(badges))
            .child(
                theme::button(&p, "board-talk", "Talk to the Factory", Some("message-square"), theme::ButtonKind::Secondary)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.stage_pick_now(Some("talk".into()));
                        this.talk_focus = true;
                        cx.notify();
                    }))
                    .test_support(),
            )
            .child(
                theme::button(&p, "board-new", "New Task", Some("square-pen"), theme::ButtonKind::Primary)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.stage_pick_now(Some("new".into()));
                        cx.notify();
                    }))
                    .test_support(),
            );
        v_flex()
            .id("board-list")
            .test_support()
            .w_full()
            .min_w_0()
            .max_w(theme::z(1280.))
            .mx_auto()
            .px(theme::z(40.))
            .pt(theme::z(28.))
            .pb(theme::z(48.))
            .gap(theme::z(24.))
            .child(head)
            .child(self.board_status(&tasks, now, cx))
            .child(self.board_table(&tasks, now, cx))
            .into_any_element()
    }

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
                .child(theme::badge(if paused { "Paused" } else { "Running" }, if paused { p.blocked } else { p.finished })),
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

    fn board_table(&self, tasks: &[&Task], now: u64, cx: &mut Context<Self>) -> Div {
        let p = self.palette.get();
        let mut head = h_flex().w_full().h(theme::z(34.)).px(theme::z(8.)).items_center().border_b_1().border_color(p.separator).set(Type::Subheadline).font_weight(FontWeight::MEDIUM).text_color(p.tertiary);
        for (i, (name, _)) in COLS.iter().enumerate() {
            head = head.child(col(i).truncate().child(*name));
        }
        let mut rows = v_flex().w_full();
        for t in tasks {
            let (word, tone) = task_state(t, &p);
            let now_text = match t.state {
                TaskState::Review | TaskState::Draft => String::new(),
                TaskState::Landed | TaskState::Dropped => self.outcome(t),
                TaskState::Ready if !t.deps.is_empty() => format!("After {}", t.deps.iter().map(|d| short_id(d)).collect::<Vec<_>>().join(", ")),
                _ => self.stage_doing(t),
            };
            let (added, removed) = t.changes.iter().fold((0u32, 0u32), |(a, r), f| (a + f.added, r + f.removed));
            let on = self.stage_pick.as_deref() == Some(t.id.as_str());
            let ask = (t.state == TaskState::Review).then(|| needs_split(&t.ask.clone().unwrap_or_else(|| self.outcome(t))).0).filter(|a| !a.is_empty());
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
            rows = rows.child(
                h_flex()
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
                    .child(col(0).set(Type::Code).text_color(p.tertiary).truncate().child(short_id(&t.id)))
                    .child(
                        col(1)
                            .child(div().truncate().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child(title))
                            .children(ask.map(|a| div().truncate().set(Type::Subheadline).text_color(tone).child(a))),
                    )
                    .child(col(2).flex().child(theme::badge(word, tone)))
                    .child(col(3).set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(age(t.created_ms, now)))
                    .child(col(4).truncate().set(Type::Subheadline).text_color(p.secondary).child(now_text))
                    .child(col(5).set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(self.cost_text(t)))
                    .child(
                        col(6)
                            .child(
                                h_flex()
                                    .gap(theme::z(6.))
                                    .set(Type::Subheadline)
                                    .font_features(theme::tabular())
                                    .when(added + removed > 0, |d| d.child(div().text_color(p.finished).child(format!("+{added}"))).child(div().text_color(p.failed).child(format!("−{removed}"))))
                                    .when(added + removed == 0, |d| d.child(div().text_color(p.quaternary).child("–"))),
                            ),
                    )
                    .child(col(7).children(link)),
            );
        }
        if tasks.is_empty() {
            rows = rows.child(div().w_full().py(theme::z(32.)).flex().justify_center().set(Type::Body).text_color(p.secondary).child("No tasks yet. Start one with New Task, or ask the factory."));
        }
        card(&p).w_full().p(theme::z(10.)).gap(theme::z(0.)).child(head).child(rows)
    }

    fn talk_el(&self, cx: &mut Context<Self>) -> AnyElement {
        use tessel_proto::item::ItemBody;
        let p = self.palette.get();
        let items = self.foreman.and_then(|s| self.items_of(s)).map(|i| i.to_vec()).unwrap_or_default();
        let plain = |text: &str| -> String {
            let text = if text.starts_with("You run the software factory") { text.rsplit("\n\n").next().unwrap_or(text) } else { text };
            let text = text.split("\n\nTasks mentioned:").next().unwrap_or(text);
            text.split("\n\nThe task selected on screen").next().unwrap_or(text).trim().to_owned()
        };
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
            .flex_shrink_0()
            .w_full()
            .px(theme::z(40.))
            .pt(theme::z(28.))
            .pb(theme::z(12.))
            .gap(theme::z(12.))
            .items_center()
            .border_b_1()
            .border_color(p.separator)
            .child(div().flex_shrink_0().font_family(theme::DEFAULT_FONT).font_weight(FontWeight::BOLD).text_size(theme::z(26.)).text_color(p.label).child("Factory agent"))
            .when(busy, |d| d.child(theme::badge("Working", p.info)))
            .child(div().flex_1())
            .children(self.factory_said.clone().filter(|(_, s)| !s.is_empty()).map(|(ok, said)| div().max_w(theme::z(420.)).truncate().set(Type::Subheadline).text_color(if ok { p.secondary } else { p.failed }).child(said)));
        let field = h_flex()
            .w_full()
            .max_w(theme::z(820.))
            .mx_auto()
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
            .child(head)
            .child(div().id("talk-log").flex_1().min_h_0().flex().flex_col().justify_end().overflow_y_scroll().child(log))
            .child(div().flex_shrink_0().w_full().px(theme::z(40.)).pt(theme::z(12.)).pb(theme::z(24.)).child(field))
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

    fn task_details(&self, t: &Task) -> AnyElement {
        use tessel_proto::proof::{Severity, Verdict};
        use tessel_proto::task::TaskEventKind;
        let p = self.palette.get();
        let id = t.id.clone();
        let proof = t.session.and_then(|s| self.model.sessions.iter().find(|x| x.id == s)).and_then(|s| s.proof.clone());
        let small = |text: String, color: Hsla| div().set(Type::Subheadline).text_color(color).child(text);
        let mono = |text: String, color: Hsla| div().min_w_0().truncate().set(Type::Code).text_color(color).child(text);
        let mut meta = vec![format!("{} old", age(t.created_ms, super::now_ms()))];
        if let Some(n) = self.task_tokens(t) {
            meta.push(format!("{} tokens", tokens(n)));
        }
        if let Some(w) = t.week_share.filter(|w| *w > 0.0) {
            meta.push(format!("{:.2}% of the week", w * 100.0));
        }
        if !t.also.is_empty() {
            meta.push(format!("also in {}", t.also.iter().map(|a| super::projects::folder_name(&a.repo)).collect::<Vec<_>>().join(", ")));
        }
        let (word, tone) = task_state(t, &p);

        let mut left = v_flex().flex_1().min_w_0().gap(theme::z(16.));
        let mut pr = section(&p, "Pull request");
        let ci: Vec<&tessel_proto::task::TaskEvent> = self.task_events.iter().filter(|e| e.task_id == t.id && matches!(e.kind, TaskEventKind::Ci | TaskEventKind::OpenedPr | TaskEventKind::Merging | TaskEventKind::Merged)).collect();
        match &t.pr {
            Some(url) => {
                let (ci_word, ci_tone) = match t.state {
                    TaskState::Checking => ("CI running", p.info),
                    TaskState::Landed if t.landed.is_some() => ("Merged", p.finished),
                    TaskState::Landing => ("Merging", p.info),
                    _ if ci.last().is_some_and(|e| e.detail.contains('✗') || e.detail.to_lowercase().contains("fail")) => ("CI failed", p.failed),
                    _ => ("Open", p.secondary),
                };
                let open = url.clone();
                pr = pr.child(
                    h_flex()
                        .gap(theme::z(10.))
                        .items_center()
                        .child(theme::button(&p, SharedString::from(format!("task-detail-pr-{id}")), pr_name(url), Some("git-pull-request"), theme::ButtonKind::Secondary).on_click(move |_, _, cx| cx.open_url(&open)).test_support())
                        .child(theme::badge(ci_word, ci_tone)),
                );
                for e in ci.iter().rev().take(4).rev() {
                    for l in e.detail.lines().filter(|l| !l.trim().is_empty()).take(6) {
                        pr = pr.child(h_flex().gap(theme::z(10.)).child(div().w(theme::z(40.)).flex_shrink_0().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.tertiary).child(clock(e.at_ms))).child(div().flex_1().min_w_0().set(Type::Subheadline).text_color(if l.contains('✗') { p.failed } else { p.secondary }).child(l.to_owned())));
                    }
                }
            }
            None => {
                let dest = t.land.clone().unwrap_or_else(|| self.daemon_settings.as_ref().map_or_else(|| "main".into(), |d| d.land.clone()));
                let text = match &t.landed {
                    Some(sha) => format!("No pull request: committed {} straight to {dest}.", sha.chars().take(7).collect::<String>()),
                    None if dest == "pr" => "It opens a pull request when it lands.".to_owned(),
                    None => format!("No pull request: it commits straight to {dest} when it lands."),
                };
                pr = pr.child(small(text, p.secondary));
                if let Some(url) = t.link.clone() {
                    pr = pr.child(h_flex().child(theme::button(&p, SharedString::from(format!("task-detail-commit-{id}")), "Commit", Some("git-commit-horizontal"), theme::ButtonKind::Secondary).on_click(move |_, _, cx| cx.open_url(&url)).test_support()));
                }
            }
        }
        left = left.child(card(&p).w_full().child(pr));

        let mut verdict = section(&p, "Verdict");
        match &proof {
            Some(pf) => {
                let (v, vt) = match pf.verdict {
                    Verdict::Proven => ("Proven", p.finished),
                    Verdict::Concerns => ("Concerns", p.blocked),
                    Verdict::Failed => ("Failed", p.failed),
                    Verdict::Proving => ("Proving", p.info),
                    Verdict::Broken => ("Broken", p.failed),
                };
                let standing = pf.standing().filter(|f| f.severity != Severity::Note).count();
                verdict = verdict.child(h_flex().gap(theme::z(10.)).items_center().flex_wrap().child(theme::badge(v, vt)).child(small(format!("{} reviewers · {} open findings · {} checks · {} scenarios", pf.reviewers.len(), standing, pf.verify.len(), pf.tried.len()), p.secondary)));
            }
            None if t.session.is_some() => verdict = verdict.child(small("Not proven yet.".into(), p.secondary)),
            None => verdict = verdict.child(small("Not started.".into(), p.tertiary)),
        }
        if let Some(r) = t.review.clone().filter(|_| t.state != TaskState::Landed) {
            verdict = verdict.child(div().set(Type::Prose).text_color(p.secondary).child(r));
        }
        if let Some(pf) = &proof {
            if !pf.verify.is_empty() {
                let mut checks = section(&p, "Checks run").pt(theme::z(8.));
                for v in &pf.verify {
                    checks = checks.child(
                        h_flex()
                            .gap(theme::z(10.))
                            .items_center()
                            .child(theme::badge(if v.ok { "Pass" } else { "Fail" }, if v.ok { p.finished } else { p.failed }))
                            .child(div().flex_1().min_w_0().child(mono(v.command.clone(), p.label)))
                            .child(div().flex_shrink_0().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.tertiary).child(format!("{:.1}s", v.ms as f64 / 1000.0))),
                    );
                    if !v.ok {
                        let tail: Vec<&str> = v.output.lines().filter(|l| !l.trim().is_empty()).rev().take(4).collect();
                        for l in tail.into_iter().rev() {
                            checks = checks.child(div().pl(theme::z(54.)).child(mono(l.to_owned(), p.secondary)));
                        }
                    }
                }
                verdict = verdict.child(checks);
            }
            if !pf.tried.is_empty() {
                let mut tried = section(&p, "Tried like a user").pt(theme::z(8.));
                for tr in &pf.tried {
                    tried = tried.child(h_flex().gap(theme::z(10.)).items_center().child(theme::badge(if tr.ok { "Pass" } else { "Fail" }, if tr.ok { p.finished } else { p.failed })).child(div().flex_1().min_w_0().set(Type::Body).text_color(p.label).child(tr.title.clone())));
                    if !tr.said.trim().is_empty() {
                        tried = tried.child(div().pl(theme::z(54.)).set(Type::Subheadline).text_color(p.secondary).child(tr.said.trim().to_owned()));
                    }
                }
                verdict = verdict.child(tried);
            }
            let findings: Vec<&tessel_proto::proof::Finding> = pf.standing().filter(|f| f.severity != Severity::Note).collect();
            if !findings.is_empty() {
                let mut list = section(&p, "Findings").pt(theme::z(8.));
                for f in findings.into_iter().take(10) {
                    let at = match (&f.file, f.line) {
                        (Some(file), Some(n)) => format!("{file}:{n}"),
                        (Some(file), None) => file.clone(),
                        _ => String::new(),
                    };
                    list = list.child(
                        v_flex()
                            .gap(theme::z(2.))
                            .child(h_flex().gap(theme::z(10.)).items_center().child(theme::badge(f.lens.clone(), if f.severity == Severity::Block { p.failed } else { p.blocked })).child(div().flex_1().min_w_0().set(Type::Body).text_color(p.label).child(f.title.clone())))
                            .when(!at.is_empty(), |d| d.child(div().pl(theme::z(4.)).child(mono(at.clone(), p.tertiary))))
                            .when(!f.why.is_empty(), |d| d.child(div().pl(theme::z(4.)).set(Type::Subheadline).text_color(p.secondary).child(f.why.clone()))),
                    );
                }
                verdict = verdict.child(list);
            }
        }
        left = left.child(card(&p).w_full().child(verdict));

        let mut right = v_flex().w(theme::z(380.)).flex_shrink_0().gap(theme::z(16.));
        let mut facts = section(&p, "Task").child(h_flex().gap(theme::z(8.)).items_center().flex_wrap().child(theme::badge(word, tone)).child(mono(short_id(&t.id), p.tertiary))).child(small(meta.join(" · "), p.secondary));
        if let Some(o) = &t.outcome {
            let by = if t.notes.iter().any(|n| n.by == "you" && n.text.starts_with("marked it")) { "marked by you" } else if o.confirmed { "checked" } else { "being checked" };
            facts = facts.child(h_flex().gap(theme::z(8.)).items_center().child(div().set(Type::Subheadline).font_weight(FontWeight::SEMIBOLD).text_color(p.label).child(super::sentence(&tessel_proto::task::outcome_word(&o.kind).to_lowercase()))).child(small(format!("({by})"), p.tertiary)));
            if !o.why.is_empty() && t.ask.as_deref().is_none_or(|a| a.trim() != o.why.trim()) {
                facts = facts.child(small(needs_split(&o.why).0, p.secondary));
            }
        }
        right = right.child(card(&p).w_full().child(facts));
        if !t.spec.trim().is_empty() {
            let mut spec = section(&p, "Spec");
            for l in t.spec.lines().take(24) {
                spec = spec.child(div().set(Type::Subheadline).text_color(p.label).child(l.to_owned()));
            }
            right = right.child(card(&p).w_full().child(spec));
        }
        if !t.notes.is_empty() {
            let mut history = section(&p, "History");
            for n in t.notes.iter().rev().take(20) {
                history = history.child(h_flex().gap(theme::z(10.)).items_start().child(div().w(theme::z(40.)).flex_shrink_0().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.tertiary).child(clock(n.at_ms))).child(div().flex_1().min_w_0().set(Type::Subheadline).text_color(if n.by == "you" { p.label } else { p.secondary }).child(super::sentence(&n.text))));
            }
            right = right.child(card(&p).w_full().child(history));
        }
        h_flex().id(SharedString::from(format!("task-details-{id}"))).test_support().w_full().gap(theme::z(16.)).items_start().child(left).child(right).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::needs_split;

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
