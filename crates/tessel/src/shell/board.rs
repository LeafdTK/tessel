use super::*;
use gpui_kit::component::Icon;
use tessel_proto::task::{Task, TaskAct, TaskState};
use tessel_proto::{Request, Response};

const CONTROL: f32 = theme::CONTROL_H;
const ROW: f32 = 40.;

pub(crate) fn clean_title(title: &str) -> String {
    let mut said = title.trim();
    for lead in ["title only:", "title:"] {
        if said.get(..lead.len()).is_some_and(|s| s.eq_ignore_ascii_case(lead)) {
            said = said[lead.len()..].trim();
        }
    }
    let straight = said.matches('"').count();
    let (opens, closes) = (said.matches('“').count(), said.matches('”').count());
    let wrapped = (straight == 2 && said.starts_with('"') && said.ends_with('"')) || (opens == 1 && closes == 1 && said.starts_with('“') && said.ends_with('”'));
    if wrapped || straight % 2 == 1 || opens != closes {
        said = said.trim_matches(['"', '“', '”']).trim();
    }
    if said.is_empty() { title.trim().to_owned() } else { said.to_owned() }
}

impl Shell {
    pub(crate) fn metrics_tick(&mut self) {
        if self.factory_on() {
            self.cmd(Cmd::Ask { tag: "metrics", req: Request::Metrics });
        }
    }

    pub(crate) fn metrics_answer(&mut self, result: Result<Response, String>) {
        if let Ok(Response::Metrics { metrics }) = result {
            self.metrics = Some(metrics);
        }
    }

    pub(crate) fn task_updated(&mut self, mut task: Task) {
        task.title = clean_title(&task.title);
        match self.tasks.iter_mut().find(|t| t.id == task.id) {
            Some(t) => *t = task,
            None => self.tasks.push(task),
        }
        self.sync_follow();
    }

    pub(crate) fn tasks_answer(&mut self, result: Result<Response, String>) {
        if let Ok(Response::Tasks { mut tasks }) = result {
            for t in &mut tasks {
                t.title = clean_title(&t.title);
            }
            self.tasks = tasks;
            self.sync_follow();
        }
    }

    pub(crate) fn task_answer(&mut self, result: Result<Response, String>) {
        self.spots_answered(result.is_ok());
        match result {
            Ok(Response::Task { task }) => self.task_updated(task),
            Ok(_) => {}
            Err(e) => self.error = Some(self.about_task(e)),
        }
    }

    pub(crate) fn groups(&self) -> Vec<tessel_proto::Group> {
        self.daemon_settings.as_ref().map(|d| d.groups.clone()).unwrap_or_default()
    }

    pub(crate) fn board_group(&self) -> Option<tessel_proto::Group> {
        let p = self.board_project.as_ref()?;
        self.groups().into_iter().find(|g| &g.name == p)
    }

    pub(crate) fn in_board(&self, repo: &str) -> bool {
        match (&self.board_project, self.board_group()) {
            (None, _) => true,
            (_, Some(g)) => g.repos.iter().any(|r| r == repo),
            (Some(p), None) => p == repo,
        }
    }

    pub(crate) fn board_repo(&self) -> Option<String> {
        if let Some(g) = self.board_group() {
            return g.repos.first().cloned();
        }
        if let Some(p) = &self.board_project {
            return Some(p.clone());
        }
        self.model
            .open_summary()
            .map(|s| s.worktree.as_ref().map_or_else(|| s.cwd.clone(), |w| w.repo.clone()))
            .or_else(|| self.new_folder())
    }

    pub(crate) fn add_task(&mut self, ready: bool, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.task_title.read(cx).value().trim().to_owned();
        if text.is_empty() && self.board_attachments.is_empty() {
            return;
        }
        let Some(repo) = self.board_repo() else {
            self.say("Open a chat in the repository the task is for.");
            cx.notify();
            return;
        };
        if let Some(channel) = self.slack_mention(&text) {
            self.slack_channel = Some(channel.id.clone());
            self.slack_run = Some(None);
            let since = super::slack::since_in(&text, chrono::Local::now());
            self.cmd(Cmd::Ask { tag: "slack.read", req: Request::SlackRead { repo, channel: channel.id, since, note: text, ready } });
            self.task_title.update(cx, |s, cx| s.set_value("", window, cx));
            cx.notify();
            return;
        }
        let attachments = std::mem::take(&mut self.board_attachments);
        let files = std::mem::take(&mut self.board_files);
        let with_files = |mut spec: String| {
            if !files.is_empty() {
                if !spec.is_empty() {
                    spec.push_str("\n\n");
                }
                spec.push_str(&format!("Look at: {}", files.iter().map(|f| format!("`{f}`")).collect::<Vec<_>>().join(", ")));
            }
            spec
        };
        let land = self.board_land.clone().map(|l| if l == "branch" { format!("branch:{}", self.board_branch.read(cx).value().trim()) } else { l }).filter(|l| l != "branch:");
        let create = |title: String, spec: String, plan: bool, attachments: Vec<Attachment>| Request::TaskCreate { about: String::new(), repo: repo.clone(), title, spec, deps: Vec::new(), parent: None, ready, budget_usd: None, plan, from: None, attachments, land: land.clone(), accept: Vec::new(), walk: false };
        match split_tasks(&text) {
            Split::Issue(issue) => self.cmd(Cmd::Ask { tag: "task", req: Request::TaskFromIssue { repo: repo.clone(), issue, ready } }),
            Split::One(title) => self.cmd(Cmd::Ask { tag: "task", req: create(if title.is_empty() { "Look at the attached".into() } else { title }, with_files(String::new()), false, attachments) }),
            Split::Plan { title, spec } => self.cmd(Cmd::Ask { tag: "task", req: create(title, with_files(spec), true, attachments) }),
            Split::List { context, items } => {
                for (i, item) in items.into_iter().enumerate() {
                    let spec = with_files(if context.is_empty() { String::new() } else { format!("Context for this and the tasks filed with it:\n{context}") });
                    self.cmd(Cmd::Ask { tag: "task", req: create(item, spec, false, if i == 0 { attachments.clone() } else { Vec::new() }) });
                }
            }
        }
        self.task_title.update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    pub(crate) fn board_paste(&mut self, item: &ClipboardItem, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(paths) = crate::drops::clipboard_files() {
            self.board_attach_paths(paths, cx);
            return true;
        }
        let mut took = false;
        for entry in item.entries() {
            if let ClipboardEntry::Image(image) = entry {
                let media = match image.format {
                    ImageFormat::Png => "image/png",
                    ImageFormat::Jpeg => "image/jpeg",
                    ImageFormat::Gif => "image/gif",
                    ImageFormat::Webp => "image/webp",
                    _ => continue,
                };
                if image.bytes.len() as u64 > super::composer::MAX_IMAGE {
                    self.say("That image is too big to attach.");
                } else {
                    use base64::Engine as _;
                    let n = self.board_attachments.len() + 1;
                    self.board_attachments.push(Attachment { name: format!("Pasted image {n}.{}", media.rsplit('/').next().unwrap_or("png")), media_type: media.into(), data: base64::engine::general_purpose::STANDARD.encode(&image.bytes), element: None });
                }
                took = true;
            }
        }
        let _ = window;
        cx.notify();
        took
    }

    pub(crate) fn pick_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        super::outside();
        let pick = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Attach".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = pick.await else { return };
            let _ = this.update(cx, |this, cx| this.board_attach_paths(paths, cx));
        })
        .detach();
    }

    pub(crate) fn board_attach_paths(&mut self, paths: Vec<std::path::PathBuf>, cx: &mut Context<Self>) {
        use base64::Engine as _;
        for path in paths {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
            match super::composer::media_type(&path) {
                Some(media) => match std::fs::read(&path) {
                    Ok(bytes) if bytes.len() as u64 <= super::composer::MAX_IMAGE * 4 => {
                        self.board_attachments.push(Attachment { name, media_type: media.into(), data: base64::engine::general_purpose::STANDARD.encode(bytes), element: None });
                    }
                    Ok(_) => self.say(format!("{name} is too big to attach.")),
                    Err(e) => self.error = Some(format!("Couldn't read {name}: {e}.")),
                },
                None if self.on_host() => self.say(format!("{name} is on this Mac, not on the box: attach pictures and PDFs, or put the file in the project.")),
                None => self.board_files.push(path.to_string_lossy().into_owned()),
            }
        }
        cx.notify();
    }

    pub(crate) fn act_task(&mut self, id: &str, act: TaskAct, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.notice.task = Some(id.to_owned());
        self.cmd(Cmd::Ask { tag: "task", req: Request::TaskAct { id: id.to_owned(), act } });
        cx.notify();
    }

    pub(crate) fn answer_task(&mut self, id: &str, dropping: bool, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if self.stage_pick.as_deref() != Some(id) && !self.in_thread(id) {
            self.stage_pick_now(Some(id.to_owned()));
        }
        let steers = !dropping && self.steering().is_some_and(|t| t.id == id);
        self.changing_task = (!steers).then(|| id.to_owned());
        self.dropping_task = dropping;
        self.draft_follows(window, cx);
        self.answer_prompt(window, cx);
        self.task_change.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    pub(crate) fn cancel_answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.changing_task.take().is_none() {
            self.answer_off = self.open_question();
            cx.notify();
            return;
        }
        self.task_change.update(cx, |s, cx| s.set_value("", window, cx));
        self.answer_prompt(window, cx);
        cx.notify();
    }

    pub(crate) fn change_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dropping = self.dropping_task && self.changing_task.is_some();
        let text = self.task_change.read(cx).value().trim().to_owned();
        if text.is_empty() && !dropping {
            self.task_change.update(cx, |s, cx| s.focus(window, cx));
            return;
        }
        let Some(id) = self.changing_task.take().or_else(|| self.open_question()).or_else(|| self.steering().map(|t| t.id.clone())) else { return };
        self.task_change.update(cx, |s, cx| s.set_value("", window, cx));
        self.answer_prompt(window, cx);
        if dropping {
            self.act_task(&id, TaskAct::Drop { why: text }, cx);
            self.stage_pick_now(None);
        } else {
            self.act_task(&id, TaskAct::Change { text }, cx);
        }
        cx.notify();
    }

    pub(crate) fn change_task_and_teach(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.task_change.read(cx).value().trim().to_owned();
        let repo = self.changing_task.as_ref().and_then(|id| self.tasks.iter().find(|t| &t.id == id)).map(|t| t.repo.clone());
        self.change_task(window, cx);
        if let (false, Some(repo)) = (text.is_empty(), repo) {
            self.teach_from_review(repo, text, cx);
        }
    }

    pub(crate) fn task_cost(&self, t: &Task) -> f64 {
        t.proof_cost_usd + t.session.and_then(|s| self.model.sessions.iter().find(|x| x.id == s)).map_or(0.0, |s| s.cost_usd)
    }


    fn when_done(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let default = self.daemon_settings.as_ref().map_or_else(|| "main".to_owned(), |d| d.land.clone());
        let chosen = self.board_land.clone().unwrap_or(default.clone());
        let label = if chosen == "branch" { "Merge into a branch".to_owned() } else { tessel_proto::task::land_word(&chosen) };
        let picker = self.select(
            super::select::Select {
                id: "board-land".into(),
                label,
                options: [("main", "Merge into main"), ("pr", "Open a pull request"), ("branch", "Merge into a branch"), ("keep", "Keep the branch")].iter().map(|(v, l)| ((*v).to_owned(), (*l).to_owned())).collect(),
                current: chosen.clone(),
                width: Some(176.),
                height: CONTROL,
                up: false,
            },
            std::rc::Rc::new(|this: &mut Shell, value: &str, _: &mut Window, _: &mut Context<Shell>| this.board_land = Some(value.to_owned())),
            cx,
        );
        h_flex()
            .gap(theme::z(8.))
            .items_center()
            .child(picker)
            .when(chosen == "branch", |d| {
                d.child(div().w(theme::z(180.)).h(theme::z(CONTROL)).flex().items_center().rounded(theme::z(theme::by_height(CONTROL))).border_1().border_color(p.separator).set(Type::Body).child(div().w_full().child(Input::new(&self.board_branch).id("board-branch").appearance(false))))
            })
            .into_any_element()
    }

    pub(crate) fn task_composer(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let typed = self.task_title.read(cx).value().to_string();
        let (start_label, draft_label) = match (self.slack_mention(&typed), split_tasks(&typed)) {
            (Some(c), _) => (format!("Read #{}", c.name), "Read into drafts".to_owned()),
            (None, split) => match split {
            Split::List { items, .. } => (format!("Start {} tasks", items.len()), format!("Save {} as drafts", items.len())),
            Split::Plan { .. } => ("Plan it".to_owned(), "Save as draft".to_owned()),
            _ => ("Start".to_owned(), "Save as draft".to_owned()),
            },
        };
        let mut chips = h_flex().flex_wrap().gap(theme::z(8.));
        for (i, a) in self.board_attachments.iter().enumerate() {
            chips = chips.child(self.board_chip(&p, format!("board-att-{i}"), "image", a.name.clone(), cx.listener(move |this, _, _, cx| {
                if i < this.board_attachments.len() {
                    this.board_attachments.remove(i);
                }
                cx.notify();
            })));
        }
        for (i, f) in self.board_files.iter().enumerate() {
            let name = std::path::Path::new(f).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| f.clone());
            chips = chips.child(self.board_chip(&p, format!("board-file-{i}"), "file-text", name, cx.listener(move |this, _, _, cx| {
                if i < this.board_files.len() {
                    this.board_files.remove(i);
                }
                cx.notify();
            })));
        }
        let has_chips = !self.board_attachments.is_empty() || !self.board_files.is_empty();
        let repo = self.board_repo();
        let projects: Vec<(String, String)> = self.board_projects().into_iter().map(|f| (f.clone(), super::projects::folder_name(&f))).collect();
        let project = self.select(
            super::select::Select {
                id: "task-project".into(),
                label: repo.as_deref().map(super::projects::folder_name).unwrap_or_else(|| "Choose a project".into()),
                options: projects,
                current: repo.clone().unwrap_or_default(),
                width: Some(150.),
                height: CONTROL,
                up: false,
            },
            std::rc::Rc::new(|this: &mut Shell, value: &str, _: &mut Window, _: &mut Context<Shell>| {
                this.board_project = Some(value.to_owned());
                this.board_issues = None;
                this.board_rules = None;
            }),
            cx,
        );
        let attach = h_flex()
            .id("task-attach")
            .size(theme::z(CONTROL))
            .flex_shrink_0()
            .justify_center()
            .rounded(theme::z(theme::by_height(CONTROL)))
            .cursor_pointer()
            .text_color(p.secondary)
            .hover(|d| d.bg(p.hover).text_color(p.label))
            .on_click(cx.listener(|this, _, window, cx| this.pick_files(window, cx)))
            .test_support()
            .child(Icon::empty().path("icons/paperclip.svg").size(theme::z(16.)));
        let empty = self.task_title.read(cx).value().trim().is_empty() && self.board_attachments.is_empty();
        let composer = super::composer::message_box(&p)
            .children(super::composer::box_glass())
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.board_attach_paths(paths.paths().to_vec(), cx)))
            .child(div().w_full().min_h(theme::z(24.)).ml(theme::z(-12.)).text_size(theme::z(15.)).line_height(theme::z(22.)).child({
                let me = cx.entity().downgrade();
                gpui_kit::component::input::Textarea::new(&self.task_title).appearance(false).text_size(theme::z(15.)).line_height(theme::z(22.)).on_paste(move |item, window, cx| me.update(cx, |this, cx| this.board_paste(item, window, cx)).unwrap_or(false))
            }))
            .when(has_chips, |d| d.child(chips))
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .gap(theme::z(8.))
                    .items_center()
                    .child(project)
                    .child(self.when_done(cx))
                    .child(attach)
                    .child(div().flex_1())
                    .child(big_button(&p, "task-draft", &draft_label, theme::when(!empty, theme::ButtonKind::Ghost), cx.listener(|this, _, window, cx| this.add_task(false, window, cx))))
                    .child(big_button(&p, "task-start", &start_label, theme::when(!empty, theme::ButtonKind::Primary), cx.listener(|this, _, window, cx| this.add_task(true, window, cx)))),
            )
            .children(self.slack_status());
        composer.into_any_element()
    }

    pub(crate) fn task_starts(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette.get();
        let repo = self.board_repo()?;
        let name = super::projects::folder_name(&repo);
        let heading = |text: String| super::frame::heading(&p, text).pb(theme::z(6.)).px(theme::z(theme::SIDE_PAD));
        let row = |id: SharedString| {
            h_flex()
                .id(id)
                .w_full()
                .h(theme::z(ROW))
                .px(theme::z(theme::SIDE_PAD))
                .gap(theme::z(12.))
                .items_center()
                .rounded(theme::z(theme::by_height(ROW)))
                .hover(|d| d.bg(p.hover))
        };
        let mut col = v_flex().w_full().gap(theme::z(28.));
        if let Some((for_repo, Ok(issues))) = &self.board_issues
            && *for_repo == repo
            && !issues.is_empty()
        {
            let mut group = v_flex().w_full().child(heading(format!("Open issues in {name}")));
            for (i, issue) in issues.iter().take(5).enumerate() {
                let filed = self.tasks.iter().find(|t| t.issue.as_deref() == Some(issue.url.as_str()) && t.state != TaskState::Dropped);
                let (url, r) = (issue.url.clone(), repo.clone());
                group = group.child(
                    row(SharedString::from(format!("start-issue-{i}")))
                        .child(div().w(theme::z(40.)).flex_shrink_0().font_features(theme::tabular()).text_color(p.tertiary).set(Type::Body).child(format!("#{}", issue.number)))
                        .child(div().flex_1().min_w_0().truncate().set(Type::Body).text_color(p.label).child(issue.title.clone()))
                        .child(if filed.is_some() {
                            div().flex_shrink_0().set(Type::Subheadline).text_color(p.secondary).child(filed.map_or("", |t| self.mark_of(t).name())).into_any_element()
                        } else {
                            small_button(&p, format!("start-issue-go-{i}"), "Start", cx.listener(move |this, _, _, cx| {
                                this.cmd(Cmd::Ask { tag: "task", req: Request::TaskFromIssue { repo: r.clone(), issue: url.clone(), ready: true } });
                                cx.notify();
                            }))
                            .into_any_element()
                        }),
                );
            }
            if issues.len() > 5 {
                group = group.child(
                    row(SharedString::from("start-issues-all"))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.stage_pick = Some("issues".into());
                            cx.notify();
                        }))
                        .child(div().flex_1().set(Type::Body).text_color(p.secondary).child(format!("All {} issues", issues.len()))),
                );
            }
            col = col.child(group);
        }
        let checking = self.checkup.as_ref().filter(|(r, _)| *r == repo).map(|(_, got)| got.clone());
        let (line, action) = match &checking {
            Some(None) => (format!("Looking through {name} for bugs and rough edges"), None),
            Some(Some(Ok(0))) => (format!("Looked through {name} and found nothing to fix"), Some("Check again")),
            Some(Some(Ok(n))) => (format!("Looked through {name} and filed {n} task{}", if *n == 1 { "" } else { "s" }), Some("Check again")),
            Some(Some(Err(e))) => (e.clone(), Some("Try again")),
            None => (format!("Look through {name} for bugs and rough edges"), Some("Check")),
        };
        let r = repo.clone();
        col = col.child(
            v_flex().w_full().child(heading("Find work".into())).child(
                row(SharedString::from("start-checkup"))
                    .child(div().flex_1().min_w_0().truncate().set(Type::Body).text_color(if matches!(checking, Some(Some(Err(_)))) { p.failed } else { p.label }).child(line))
                    .when(matches!(checking, Some(None)), |d| d.child(super::live_dot(p.info, &p)))
                    .when_some(action, |d, a| {
                        d.child(small_button(&p, "start-checkup-go", a, cx.listener(move |this, _, _, cx| {
                            this.checkup = Some((r.clone(), None));
                            this.cmd(Cmd::Ask { tag: "checkup", req: Request::Checkup { repo: r.clone() } });
                            cx.notify();
                        })))
                    }),
            ),
        );
        if matches!(&self.slack_channels, Some(Ok(c)) if !c.is_empty()) {
            col = col.child(v_flex().w_full().gap(theme::z(4.)).child(heading("Slack".into())).child(div().px(theme::z(theme::SIDE_PAD)).child(self.slack_card(&repo, cx))));
        }
        Some(col.into_any_element())
    }

    pub(crate) fn checkup_answer(&mut self, result: Result<Response, String>) {
        let Some((_, got)) = self.checkup.as_mut() else { return };
        *got = Some(match result {
            Ok(Response::Checkup { filed, .. }) => Ok(filed.len()),
            Ok(_) => Ok(0),
            Err(e) => Err(e),
        });
    }

    pub(crate) fn plan_steps(&self, t: &Task) -> Vec<&Task> {
        self.tasks.iter().filter(|x| x.parent.as_deref() == Some(t.id.as_str())).collect()
    }

    pub(crate) fn file_wait(&self, t: &Task) -> Option<(String, String)> {
        let mine = tessel_proto::task::owns(&t.spec);
        if mine.is_empty() {
            return None;
        }
        self.tasks.iter().filter(|o| o.id != t.id && o.state.active()).find_map(|o| {
            let mut theirs = tessel_proto::task::owns(&o.spec);
            theirs.extend(o.changes.iter().map(|f| f.path.clone()));
            tessel_proto::task::clash(&mine, &theirs).map(|p| (o.id.clone(), p.to_owned()))
        })
    }

    pub(crate) fn task_live(&self, t: &Task) -> bool {
        if self.factory_paused() {
            return false;
        }
        match t.state {
            TaskState::Running => limit_wait(t).is_none(),
            TaskState::Proving | TaskState::Landing | TaskState::Checking => true,
            TaskState::Planned => self.plan_steps(t).iter().any(|k| k.state == TaskState::Ready || self.task_live(k)),
            _ => false,
        }
    }

    pub(crate) fn plan_stalled(&self, t: &Task) -> bool {
        if t.state != TaskState::Planned {
            return false;
        }
        let kids = self.plan_steps(t);
        kids.iter().any(|k| k.state == TaskState::Draft) && !kids.iter().any(|k| k.state == TaskState::Review || k.state == TaskState::Ready || self.task_live(k))
    }

    pub(crate) fn doing(&self, t: &Task) -> String {
        if self.factory_paused() && super::live::busy(t.state) && limit_wait(t).is_none() {
            return format!("Paused while {}", super::goal::Lane::of(t).name().to_lowercase());
        }
        match t.state {
            TaskState::Running if limit_wait(t).is_some() => limit_wait(t).unwrap_or_default(),
            TaskState::Running if t.plan => "Planning".into(),
            TaskState::Running if t.session.is_none() && t.worker.is_none() => "Starting".into(),
            TaskState::Running => t.session.and_then(|s| self.model.sessions.iter().find(|x| x.id == s)).and_then(|s| s.activity.clone()).map(|a| super::sentence(&a)).unwrap_or_else(|| "Building".into()),
            TaskState::Proving if t.notes.last().is_some_and(|n| n.text == "in final review") => "Final review".into(),
            TaskState::Proving => "Checking".into(),
            TaskState::Landing => "Merging".into(),
            TaskState::Checking => "Waiting for CI".into(),
            TaskState::Planned => {
                let kids: Vec<&Task> = self.plan_steps(t).into_iter().filter(|k| k.state != TaskState::Dropped).collect();
                let steps = kids.iter().filter(|k| !k.walk).count();
                let done = kids.iter().filter(|k| !k.walk && k.state == TaskState::Landed).count();
                let drafts = kids.iter().filter(|k| k.state == TaskState::Draft).count();
                if let Some(k) = kids.iter().find(|k| k.state == TaskState::Review) {
                    format!("Waiting on you: {}", k.title)
                } else if let Some(k) = kids.iter().find(|k| self.task_live(k)) {
                    if k.walk { "Trying it out".to_owned() } else { format!("Step {} of {steps}: {}", (done + 1).min(steps), self.doing(k)) }
                } else if drafts > 0 && !kids.iter().any(|k| k.state == TaskState::Ready) {
                    format!("{drafts} {} waiting for you to start", if drafts == 1 { "step" } else { "steps" })
                } else {
                    format!("{done} of {steps} done")
                }
            }
            TaskState::Draft => "Draft".into(),
            TaskState::Ready if !t.deps.is_empty() => "Waiting for another task".into(),
            TaskState::Ready => match self.file_wait(t) {
                Some((other, path)) => format!("Waits for {}: both change {path}", super::stage::short_id(&other)),
                None => "Queued".into(),
            },
            _ => String::new(),
        }
    }

    pub(crate) fn outcome(&self, t: &Task) -> String {
        match t.state {
            TaskState::Review => t.ask.clone().unwrap_or_else(|| t.notes.iter().rev().find(|n| n.by == "tessel").map(|n| super::sentence(&n.text)).unwrap_or_default()),
            TaskState::Landed if t.landed.is_none() && t.pr.is_some() => "Waiting for you to merge".into(),
            TaskState::Landed => {
                let to = t.landed.clone().unwrap_or_default();
                if to.starts_with("http") {
                    "Pull request merged".into()
                } else if to.contains('/') {
                    format!("Kept on {to}")
                } else {
                    let into = t.notes.iter().rev().find_map(|n| n.text.strip_prefix("Merged into ").map(|b| b.trim_end_matches('.').to_owned())).unwrap_or_else(|| "main".into());
                    format!("Merged into {into} as {to}")
                }
            }
            TaskState::Draft => String::new(),
            _ => self.doing(t),
        }
    }

    pub(crate) fn issues_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        use super::frame;
        let p = self.palette.get();
        let quiet = |t: String| page_note(&p, t);
        let Some((repo, got)) = self.board_issues.clone() else { return quiet("Pick a project to see its issues".into()) };
        let issues = match got {
            Err(e) => return quiet(e),
            Ok(issues) if issues.is_empty() => return quiet(if self.issues_loading { "Asking GitHub…" } else { "No open issues" }.into()),
            Ok(issues) => issues,
        };
        let mut list = v_flex().w_full();
        for (i, issue) in issues.into_iter().enumerate() {
            let filed = self.tasks.iter().find(|t| t.issue.as_deref() == Some(issue.url.as_str()) && t.state != TaskState::Dropped);
            let (url, repo, open) = (issue.url.clone(), repo.clone(), issue.url.clone());
            let lead = filed.map_or_else(|| frame::mark(frame::Mark::Rest, false, &p), |t| self.mark_for(t));
            let doing = filed.map(|t| (t.id.clone(), self.mark_of(t).name()));
            list = list.child(
                frame::row(&p, format!("board-issue-row-{i}"))
                    .on_click(cx.listener(move |_, _, _, cx| super::open_url(cx, &open)))
                    .child(frame::lead(lead))
                    .child(div().w(theme::z(44.)).flex_shrink_0().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(format!("#{}", issue.number)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .set(Type::Body)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.label)
                            .child(issue.title.clone()),
                    )
                    .children(issue.labels.iter().take(3).map(|l| frame::chip(&p, None, l.clone()).text_color(p.secondary)))
                    .child(h_flex().w(theme::z(88.)).flex_shrink_0().justify_end().child(match doing {
                        Some((task, word)) => theme::button(&p, format!("board-issue-{i}"), word, None, theme::ButtonKind::Ghost)
                            .text_color(p.secondary)
                            .mr(theme::z(-12.))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.open_task(task.clone(), cx);
                            }))
                            .test_support()
                            .into_any_element(),
                        None => small_button(&p, format!("board-issue-{i}"), "Start", cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.cmd(Cmd::Ask { tag: "task", req: Request::TaskFromIssue { repo: repo.clone(), issue: url.clone(), ready: true } });
                            cx.notify();
                        }))
                        .into_any_element(),
                    })),
            );
        }
        list.into_any_element()
    }

    pub(crate) fn ask_rules(&mut self) {
        if let Some(repo) = self.board_repo() {
            self.board_rules = Some((repo.clone(), None));
            self.board_lessons.clear();
            self.cmd(Cmd::Ask { tag: "board.rules", req: Request::RulesFor { repo } });
            self.ask_lessons();
        }
    }

    pub(crate) fn ask_lessons(&mut self) {
        if let Some(repo) = self.board_repo() {
            self.cmd(Cmd::Ask { tag: "board.lessons", req: Request::Learned { repo: Some(repo) } });
        }
    }

    pub(crate) fn rules_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let quiet = |t: String| page_note(&p, t);
        let typed = !self.board_teach.read(cx).value().trim().is_empty();
        let teach = h_flex()
            .w_full()
            .pl(theme::z(4.))
            .pr(theme::z(8.))
            .py(theme::z(8.))
            .gap(theme::z(12.))
            .items_center()
            .rounded(theme::z(theme::R_CARD))
            .bg(p.raised)
            .border_1()
            .border_color(p.separator)
            .child(div().flex_1().min_w_0().set(Type::Body).child(Input::new(&self.board_teach).id("board-teach").appearance(false)))
            .child(
                theme::button(&p, "board-teach-go", "Add rule", None, theme::when(typed, theme::ButtonKind::Secondary))
                    .on_click(cx.listener(|this, _, window, cx| this.add_rule(window, cx)))
                    .test_support(),
            );
        let Some((_, got)) = self.board_rules.clone() else { return quiet("Pick a project to see its rules".into()) };
        let mut page = v_flex().w_full().child(div().w_full().p(theme::z(super::frame::GUTTER)).child(teach));
        let book = match got {
            None => return page.child(quiet("Reading the rules…".into())).into_any_element(),
            Some(Err(e)) => return page.child(quiet(e)).into_any_element(),
            Some(Ok(book)) => book,
        };
        let repo = self.board_rules.as_ref().map(|(r, _)| r.clone()).unwrap_or_default();
        let how = |c: &tessel_proto::proof::Check| match c {
            tessel_proto::proof::Check::Judge => "Checked by a reviewer",
            tessel_proto::proof::Check::Run { .. } => "Checked by a command",
            tessel_proto::proof::Check::Match { .. } => "Checked by text search",
            tessel_proto::proof::Check::Look => "Checked by screenshots",
            tessel_proto::proof::Check::Unknown => "",
        };
        let rules: Vec<_> = book.rules.iter().filter(|r| !r.builtin).map(|r| (r.title.clone(), how(&r.check).to_owned(), r.path.clone(), r.body.clone())).collect();
        let knowledge: Vec<_> = book.knowledge.iter().map(|k| (k.title.clone(), String::new(), k.path.clone(), k.body.clone())).collect();
        let scenarios: Vec<_> = book.scenarios.iter().map(|s| (s.title.clone(), if s.holdout { "Hidden from agents".into() } else if s.run.is_some() { "Checked by a script".into() } else { "Checked by a tester".into() }, s.path.clone(), if s.body.trim().is_empty() { s.run.as_ref().map(|r| format!("`{r}`")).unwrap_or_default() } else { s.body.clone() })).collect();
        let lessons: Vec<_> = self
            .board_lessons
            .iter()
            .map(|l| {
                let times = match l.seen {
                    0 | 1 => "Came up once".to_owned(),
                    n => format!("Came up {n} times"),
                };
                (l.lesson.clone(), if l.here { format!("Only in {} · {}", super::projects::folder_name(&repo), times.to_lowercase()) } else { times }, String::new(), format!("When {}.", l.when.trim_start_matches("When ").trim_start_matches("when ").trim_end_matches('.')))
            })
            .collect();
        if rules.is_empty() && knowledge.is_empty() && scenarios.is_empty() && lessons.is_empty() {
            return page.child(quiet("No rules yet".into())).into_any_element();
        }
        for (title, rows) in [("House rules", rules), ("Knowledge", knowledge), ("Scenarios", scenarios), ("Lessons", lessons)] {
            if rows.is_empty() {
                continue;
            }
            page = page.child(super::frame::band(&p, None, title, Some(rows.len())));
            for (i, (name, how, path, body)) in rows.into_iter().enumerate() {
                let at = (title != "Lessons" && !self.on_host()).then(|| rule_file(&self.hosts.home, &repo, &path)).flatten();
                let file = path.rsplit('/').next().unwrap_or(&path).to_owned();
                let key = format!("rule-{title}-{i}");
                let body = body.trim().to_owned();
                let open = !body.is_empty() && self.stage_open.contains(&key);
                let k = key.clone();
                let line = if body.is_empty() {
                    super::frame::line(&p, key.clone())
                } else {
                    super::frame::row(&p, key.clone()).on_click(cx.listener(move |this, _, _, cx| {
                        if !this.stage_open.remove(&k) {
                            this.stage_open.insert(k.clone());
                        }
                        cx.notify();
                    }))
                };
                page = page.child(
                    line.when(open, |d| d.border_color(gpui::transparent_black()))
                        .child(div().flex_1().min_w_0().when(!open, |d| d.line_clamp(2).text_ellipsis()).set(Type::Body).text_color(p.label).child(name))
                        .when(title != "Lessons", |d| d.child(div().w(theme::z(180.)).flex_shrink_0().truncate().set(Type::Code).text_color(p.secondary).child(file)))
                        .child(div().min_w(theme::z(176.)).flex_shrink_0().text_right().set(Type::Subheadline).text_color(p.secondary).child(how))
                        .child(h_flex().w(theme::z(14.)).flex_shrink_0().when(!body.is_empty(), |d| d.child(Icon::empty().path(if open { "icons/chevron-down.svg" } else { "icons/chevron-right.svg" }).size(theme::z(14.)).text_color(p.secondary)))),
                );
                if open {
                    let forget = (title == "Lessons").then(|| self.board_lessons.get(i).map(|l| l.id.clone())).flatten();
                    page = page.child(
                        v_flex()
                            .w_full()
                            .px(theme::z(super::frame::GUTTER))
                            .pb(theme::z(16.))
                            .gap(theme::z(12.))
                            .items_start()
                            .border_b_1()
                            .border_color(p.separator.opacity(0.7))
                            .child(div().max_w(theme::z(720.)).set(Type::Subheadline).text_color(p.secondary).child(TextView::markdown(SharedString::from(format!("{key}-body")), body).selectable(true).style(theme::prose(&p))))
                            .children(at.map(|at| small_button(&p, format!("file-{key}"), "Open file", cx.listener(move |this, _, _, _| this.edit_workflow_file(&at)))))
                            .children(forget.map(|id| {
                                small_button(&p, format!("lesson-rm-{id}"), "Remove", cx.listener(move |this, _, _, cx| {
                                    this.stage_open.retain(|k| !k.starts_with("rule-Lessons-"));
                                    this.cmd(Cmd::Ask { tag: "board.lesson.gone", req: Request::LearnedRemove { id: id.clone() } });
                                    cx.notify();
                                }))
                            })),
                    );
                }
            }
        }
        page.into_any_element()
    }

    pub(crate) fn issues_answer(&mut self, result: Result<Response, String>) {
        self.issues_loading = false;
        if let Some((_, slot)) = &mut self.board_issues {
            *slot = match result {
                Ok(Response::IssueList { issues }) => Ok(issues),
                Ok(_) => Err("GitHub's answer didn't make sense".into()),
                Err(e) => Err(e),
            };
        }
    }

    pub(crate) fn ask_issues(&mut self) {
        let Some(repo) = self.board_repo() else { return };
        self.board_issues = Some((repo.clone(), Ok(Vec::new())));
        self.issues_loading = true;
        self.cmd(Cmd::Ask { tag: "issues", req: Request::IssueList { repo } });
    }

    pub(crate) fn board_rules_answer(&mut self, result: Result<Response, String>) {
        if let Some((_, slot)) = &mut self.board_rules {
            *slot = Some(match result {
                Ok(Response::Rules { rulebook }) => Ok(rulebook),
                Ok(_) => Err("the answer didn't make sense".into()),
                Err(e) => Err(e),
            });
        }
    }

    pub(crate) fn add_rule(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.board_teach.read(cx).value().trim().is_empty() {
            self.board_teach.update(cx, |s, cx| s.focus(window, cx));
            return;
        }
        self.teach_board(window, cx);
        self.ask_rules();
    }

    pub(crate) fn teach_board(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.board_teach.read(cx).value().trim().to_owned();
        let Some(repo) = self.board_repo() else { return };
        if text.is_empty() {
            return;
        }
        self.board_teach.update(cx, |s, cx| s.set_value("", window, cx));
        self.cmd(Cmd::Create { cwd: repo, worktree: false, from: None, prompt: super::proof::teach_prompt(&text), attachments: Vec::new(), model: Some("sonnet".into()) });
        cx.notify();
    }

    pub(crate) fn board_chip(&self, p: &Palette, id: String, icon: &str, name: String, remove: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> AnyElement {
        h_flex()
            .h(theme::z(32.))
            .pl(theme::z(10.))
            .pr(theme::z(4.))
            .gap(theme::z(7.))
            .items_center()
            .rounded_full()
            .bg(p.fill)
            .child(Icon::empty().path(format!("icons/{icon}.svg")).size(theme::z(14.)).text_color(p.secondary))
            .child(div().max_w(theme::z(220.)).truncate().text_size(theme::z(13.)).text_color(p.label).child(name))
            .child(h_flex().id(SharedString::from(id)).test_support().aria_label("Remove").size(theme::z(24.)).justify_center().rounded_full().cursor_pointer().text_color(p.secondary).hover(|d| d.bg(p.hover)).on_click(remove).child(Icon::empty().path("icons/x.svg").size(theme::z(12.))))
            .into_any_element()
    }

    pub(crate) fn week_cap(&self) -> Option<f64> {
        self.daemon_settings.as_ref()?.week_cap.map(|c| f64::from(c) / 100.0)
    }

    pub(crate) fn factory_paused(&self) -> bool {
        self.daemon_settings.as_ref().is_some_and(|d| d.paused)
    }

    pub(crate) fn set_paused(&mut self, paused: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(e) = self.exec("daemon.set", &serde_json::json!({"paused": paused}), window, cx) {
            self.error = Some(e);
        }
        cx.notify();
    }

    pub(crate) fn board_projects(&self) -> Vec<String> {
        let mut all = self.project_list();
        for t in &self.tasks {
            if !all.contains(&t.repo) {
                all.push(t.repo.clone());
            }
        }
        all.retain(|r| self.crew_at(r).is_none());
        all
    }

}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Split {
    Issue(String),
    One(String),
    Plan { title: String, spec: String },
    List { context: String, items: Vec<String> },
}

#[cfg(test)]
pub(crate) fn split_for_test(text: &str) -> Split {
    split_tasks(text)
}

fn bullet(line: &str) -> Option<String> {
    let t = line.trim_start();
    let rest = ["- [ ] ", "- [x] ", "- ", "* ", "• "].iter().find_map(|m| t.strip_prefix(m)).or_else(|| {
        let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
        (digits > 0 && digits < 4).then(|| t[digits..].strip_prefix(". ").or_else(|| t[digits..].strip_prefix(") "))).flatten()
    })?;
    let item = rest.trim();
    (!item.is_empty()).then(|| item.to_owned())
}

pub(crate) fn split_tasks(text: &str) -> Split {
    let text = text.trim();
    if is_issue(text) {
        return Split::Issue(text.to_owned());
    }
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let items: Vec<String> = lines.iter().filter_map(|l| bullet(l)).collect();
    if items.len() >= 2 {
        let first = lines.iter().position(|l| bullet(l).is_some()).unwrap_or(0);
        return Split::List { context: lines[..first].join("\n"), items };
    }
    if lines.len() >= 2 || text.chars().count() > 200 {
        let head = lines.first().copied().unwrap_or(text).trim().trim_start_matches('#').trim();
        let cut = head.find(". ").map_or(head, |i| &head[..i]);
        let title: String = cut.chars().take(80).collect();
        return Split::Plan { title, spec: text.to_owned() };
    }
    Split::One(text.to_owned())
}

fn is_issue(text: &str) -> bool {
    let t = text.trim();
    let number = |n: &str| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit());
    t.strip_prefix('#').is_some_and(number) || (t.contains("github.com/") && t.split('/').collect::<Vec<_>>().windows(2).any(|w| w[0] == "issues" && number(w[1].split(['?', '#']).next().unwrap_or(""))))
}


pub(crate) fn page() -> Div {
    v_flex().w_full().min_w_0().px(theme::z(super::frame::GUTTER)).pt(theme::z(20.)).pb(theme::z(48.)).gap(theme::z(16.))
}

pub(crate) fn page_card(p: &Palette) -> Div {
    super::cards::frame(p).w_full().px(theme::z(14.))
}

pub(super) fn page_row(p: &Palette, i: usize) -> Div {
    h_flex().w_full().min_h(theme::z(44.)).py(theme::z(8.)).gap(theme::z(12.)).items_center().when(i > 0, |d| d.border_t_1().border_color(p.separator))
}

pub(super) fn page_note(p: &Palette, text: String) -> AnyElement {
    div().w_full().py(theme::z(32.)).flex().justify_center().set(Type::Body).text_color(p.secondary).child(text).into_any_element()
}

fn big_button(p: &Palette, id: impl Into<SharedString>, label: &str, kind: theme::ButtonKind, on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> impl IntoElement {
    theme::button(p, id, label.to_owned(), None, kind).on_click(on_click).test_support()
}

pub(super) fn small_button(p: &Palette, id: impl Into<SharedString>, label: &str, on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> impl IntoElement {
    theme::button(p, id, label.to_owned(), None, theme::ButtonKind::Secondary).on_click(on_click).test_support()
}

fn rule_file(home: &std::path::Path, repo: &str, path: &str) -> Option<String> {
    if repo.is_empty() || path.is_empty() {
        return None;
    }
    let at = match path.strip_prefix("holdout/") {
        Some(hidden) => home.join("holdouts").join(super::projects::folder_name(repo)).join(hidden),
        None => std::path::Path::new(repo).join(path),
    };
    Some(at.to_string_lossy().into_owned())
}

pub(crate) fn limit_wait(t: &Task) -> Option<String> {
    let last = t.notes.iter().rev().find(|n| n.by == "tessel")?;
    let when = last.text.strip_prefix("Waiting for the usage limit to reset: it picks up again ")?;
    let mins = wait_minutes(when)?;
    let left = (last.at_ms + mins * 60_000).saturating_sub(super::now_ms()).div_ceil(60_000);
    Some(match (left / 60, left % 60) {
        (0, 0) => "Usage limit, back any moment".to_owned(),
        (0, m) => format!("Usage limit, back in {m} min"),
        (h, 0) => format!("Usage limit, back in {h} h"),
        (h, m) => format!("Usage limit, back in {h} h {m} min"),
    })
}

fn wait_minutes(when: &str) -> Option<u64> {
    let words: Vec<&str> = when.strip_prefix("in ")?.split_whitespace().collect();
    let mut mins = 0;
    for pair in words.chunks(2) {
        let n: u64 = pair.first()?.parse().ok()?;
        mins += match pair.get(1).copied() {
            Some("h") => n * 60,
            Some("min") => n,
            _ => return None,
        };
    }
    Some(mins)
}

#[cfg(test)]
mod limit_tests {
    use super::wait_minutes;

    #[test]
    fn the_wait_is_read_back_from_what_the_daemon_wrote() {
        assert_eq!(wait_minutes("in 2 h 14 min"), Some(134));
        assert_eq!(wait_minutes("in 3 h"), Some(180));
        assert_eq!(wait_minutes("in 5 min"), Some(5));
        assert_eq!(wait_minutes("soon"), None);
    }
}

#[cfg(test)]
mod tests {
    use super::{clean_title, rule_file};

    #[test]
    fn a_rule_opens_the_file_it_is_written_in() {
        let at = |path: &str| rule_file(std::path::Path::new("/home/.tessel"), "/work/shop", path);
        assert_eq!(at(".tessel/rules/money.md").as_deref(), Some("/work/shop/.tessel/rules/money.md"));
        assert_eq!(at("holdout/scenarios/refund.md").as_deref(), Some("/home/.tessel/holdouts/shop/scenarios/refund.md"));
        assert_eq!(at(""), None);
    }

    #[test]
    fn a_title_never_shows_what_the_model_was_told() {
        assert_eq!(clean_title("Title only: \"Release fixed server and verify access headers"), "Release fixed server and verify access headers");
        assert_eq!(clean_title("Title: “Coupons at checkout”"), "Coupons at checkout");
        assert_eq!(clean_title("\"Coupons at checkout\""), "Coupons at checkout");
        assert_eq!(clean_title("Fix status page showing \"Failed to fetch\""), "Fix status page showing \"Failed to fetch\"");
        assert_eq!(clean_title("Add a /health endpoint that answers {\"ok\": true} as JSON"), "Add a /health endpoint that answers {\"ok\": true} as JSON");
        assert_eq!(clean_title("Titles in the sidebar are cut"), "Titles in the sidebar are cut");
    }
}
