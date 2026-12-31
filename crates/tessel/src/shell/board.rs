use super::*;
use gpui_kit::component::Icon;
use tessel_proto::task::{Task, TaskAct, TaskState};
use tessel_proto::{Request, Response};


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
        self.tasks.iter().filter(|o| o.id != t.id && o.state.active()).find_map(|o| tessel_proto::task::in_the_way(&mine, o).map(|p| (o.id.clone(), p)))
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
            TaskState::Running if t.live.as_ref().is_some_and(|l| !l.says.is_empty()) => t.live.as_ref().map(|l| l.says.clone()).unwrap_or_default(),
            TaskState::Running => t.session.and_then(|s| self.model.sessions.iter().find(|x| x.id == s)).and_then(|s| s.activity.clone()).map(|a| super::sentence(&a)).unwrap_or_else(|| "Building".into()),
            TaskState::Proving if t.notes.last().is_some_and(|n| n.text == "in final review") => "Final review".into(),
            TaskState::Proving => t.live.as_ref().and_then(super::progress::checking).map_or_else(|| "Checking".into(), |c| format!("Checking: {c}")),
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
                if tessel_proto::task::builds(&t.spec) {
                    return "Ready to download".into();
                }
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

    pub(crate) fn issues_tab(&self, repo: &str, cx: &mut Context<Self>) -> AnyElement {
        use super::frame;
        let p = self.palette.get();
        let quiet = |t: String| page_note(&p, t);
        let Some((repo, got)) = self.board_issues.clone().filter(|(r, _)| r == repo) else { return quiet("Asking GitHub…".into()) };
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

    pub(crate) fn ask_rules(&mut self, repo: &str) {
        if self.board_rules.as_ref().is_none_or(|(r, got)| r != repo || !matches!(got, Some(Ok(_)))) {
            self.board_rules = Some((repo.to_owned(), None));
            self.board_lessons.clear();
        }
        self.cmd(Cmd::Ask { tag: "board.rules", req: Request::RulesFor { repo: repo.to_owned() } });
        self.ask_lessons();
    }

    pub(crate) fn ask_lessons(&mut self) {
        if let Some((repo, _)) = self.board_rules.clone() {
            self.cmd(Cmd::Ask { tag: "board.lessons", req: Request::Learned { repo: Some(repo) } });
        }
    }

    pub(crate) fn rules_tab(&self, repo: &str, cx: &mut Context<Self>) -> AnyElement {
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
        let got = self.board_rules.clone().filter(|(r, _)| r == repo).and_then(|(_, got)| got);
        let mut page = v_flex().w_full().child(div().w_full().p(theme::z(super::frame::GUTTER)).child(teach));
        let book = match got {
            None => return page.child(quiet("Reading the rules…".into())).into_any_element(),
            Some(Err(e)) => return page.child(quiet(e)).into_any_element(),
            Some(Ok(book)) => book,
        };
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
                (l.lesson.clone(), if l.here { format!("Only in {} · {}", super::projects::folder_name(repo), times.to_lowercase()) } else { times }, String::new(), format!("When {}.", l.when.trim_start_matches("When ").trim_start_matches("when ").trim_end_matches('.')))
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
                let at = (title != "Lessons" && !self.on_host()).then(|| rule_file(&self.hosts.home, repo, &path)).flatten();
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

    pub(crate) fn ask_issues(&mut self, repo: &str) {
        if self.board_issues.as_ref().is_none_or(|(r, got)| r != repo || got.is_err()) {
            self.board_issues = Some((repo.to_owned(), Ok(Vec::new())));
        }
        self.issues_loading = true;
        self.cmd(Cmd::Ask { tag: "issues", req: Request::IssueList { repo: repo.to_owned() } });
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
        if let Some((repo, _)) = self.board_rules.clone() {
            self.ask_rules(&repo);
        }
    }

    pub(crate) fn teach_board(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.board_teach.read(cx).value().trim().to_owned();
        let Some((repo, _)) = self.board_rules.clone() else { return };
        if text.is_empty() {
            return;
        }
        self.board_teach.update(cx, |s, cx| s.set_value("", window, cx));
        self.cmd(Cmd::Create { cwd: repo, worktree: false, from: None, prompt: super::proof::teach_prompt(&text), attachments: Vec::new(), model: Some(tessel_proto::MEDIUM.into()) });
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
