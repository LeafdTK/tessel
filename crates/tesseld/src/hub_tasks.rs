use super::*;
use super::flow::{Fact, Retry};
use crate::board::{self, Next};
use tessel_proto::task::{Accept, FailureClass, Task, TaskAct, TaskEventKind as Kind, TaskNote, TaskOption, TaskState, hands_on};

pub(super) const IN_REVIEW: &str = "in final review";
pub(super) const NOBODY: ClientId = ClientId::MAX;

pub const DEFAULT_PARALLEL: u32 = 3;
const RESHAPE: &str = "asked its planner to run more at once: ";
const SPLIT: &str = "asked its planner to split what's too big: ";
const TIMED: usize = 12;
const DROPPED_REST: &str = "the rest were dropped";
const UNFLAKE: &str = "Fix a flaky test: ";
const MOST_FLAKY: usize = 3;
const CONFLICTED: &str = "main moved on and its pull request conflicts with it: ";
const REBASE: &str = "Main moved on while you worked, and your pull request now conflicts with it. That's normal when others work at the same time. Run `git fetch origin` and `git rebase origin/main` (or merge origin/main if the history makes rebasing painful), resolve each conflict keeping what both sides meant, and commit. Run only the tests for the files you resolved: the whole list runs when you stop. Don't push or open anything: when you stop, it's checked and pushed to the same pull request.";
pub const WORKER_PARALLEL: u32 = 8;

pub(super) const PAUSED: &str = "paused";

pub(super) struct Fix {
    session: SessionId,
    text: String,
    said: String,
}

fn first_problem(p: &tessel_proto::proof::Proof) -> Option<String> {
    if let Some(v) = p.verify.iter().find(|v| !v.ok) {
        return Some(format!("`{}` fails", v.command));
    }
    if let Some(t) = p.tried.iter().find(|t| !t.ok && !t.broken) {
        return Some(format!("{} doesn't work", t.title));
    }
    let blocking: Vec<&tessel_proto::proof::Finding> = p.standing().filter(|f| f.severity == tessel_proto::proof::Severity::Block).collect();
    let first = blocking.first()?;
    let at = first.file.as_ref().map(|f| format!(" in {f}")).unwrap_or_default();
    Some(match blocking.len() {
        1 => format!("{}{at}", first.title),
        n => format!("{}{at}, and {} more", first.title, n - 1),
    })
}
pub(super) const WAITING: &str = "finished while paused: it's checked when the factory resumes";
const HELD: &str = "paused before its next option";

fn lower_first(s: &str) -> String {
    let s = s.trim().trim_end_matches('.');
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_lowercase().chain(c).collect(),
        None => String::new(),
    }
}

const CI_ROUNDS: usize = 2;

const STOPPED: &str = "stopped it to report what it found: ";

const DRAFTED: &str = "shipping it as a draft pull request with what's still open: ";

const RISKY_LATER: &str = "It touches risky code (auth, secrets, migrations or infra): look at that part before you merge";

const OWN_PROOF: &str = "GitHub runs no checks here, and this repository makes its own calls: tessel's own proof is the gate, so it merges";

fn own_proof_merges(t: &Task, everywhere: bool) -> bool {
    let repo = std::path::Path::new(&t.repo);
    let f = board::factory(repo);
    (f.decides_itself || (t.land.as_deref() == Some("merge") && !has_workflows(repo))) && board::merges(t.land.as_deref(), &f, everywhere, t.risk)
}

fn has_workflows(repo: &std::path::Path) -> bool {
    std::fs::read_dir(repo.join(".github/workflows")).is_ok_and(|mut d| d.next().is_some())
}

fn checks_itself(t: &Task) -> bool {
    let repo = std::path::Path::new(&t.repo);
    let f = board::factory(repo);
    f.decides_itself && f.required_checks.is_empty() && !has_workflows(repo)
}

pub(super) fn drafted(t: &Task) -> Option<String> {
    for n in t.notes.iter().rev() {
        if n.by == "you" {
            return None;
        }
        if let Some(why) = n.text.strip_prefix(DRAFTED) {
            return Some(why.to_owned());
        }
    }
    None
}

const DOUBTED: &str = "the check doesn't believe it";
const FINISHING: &str = "Finish: ";

fn told_to_stop(t: &Task) -> bool {
    let last = |start: &str| t.notes.iter().rposition(|n| n.by == "tessel" && n.text.starts_with(start));
    last(STOPPED).is_some_and(|at| last(DOUBTED).is_none_or(|d| d < at))
}

fn still_drafts(kids: &[&Task]) -> Option<String> {
    let open: Vec<String> = kids.iter().filter(|t| t.outcome.is_none()).filter_map(|t| drafted(t).map(|why| format!("{}: {why}", t.title))).collect();
    (!open.is_empty()).then(|| format!("still open as draft pull requests: {}", open.join("; ")))
}

fn gives_up(failure: Option<FailureClass>) -> bool {
    matches!(failure, Some(FailureClass::VerifyFailed | FailureClass::JudgeVeto | FailureClass::Timeout))
}

const TIE: &str = "the tie-breaker is deciding";

const OPEN_PR_POLL_S: u64 = 300;

fn merged_every(base: std::time::Duration, open: usize) -> std::time::Duration {
    (base / 2).max(base / 6 * open as u32)
}

impl Hub {
    pub(super) fn task_saved(&mut self, id: &str) {
        let finish = self.tasks.get(id).filter(|t| !t.walk && !t.state.finished()).map(|t| self.finishes(t));
        let Some(t) = self.tasks.get_mut(id) else { return };
        t.finish = finish.or(t.finish.take());
        t.updated_ms = now_ms();
        t.worker = self.placed.get(id).map(|at| at.worker.clone());
        if t.snoozed.as_ref().is_some_and(|z| z.on != snooze::task_mark(t)) {
            t.snoozed = None;
        }
        let t = t.clone();
        let events = self.unsaved_events.remove(id).unwrap_or_default();
        if let Ok(body) = serde_json::to_string(&t) {
            self.store.save_task(&t.id, body, events.clone());
        }
        self.tell_everyone(Event::TaskUpdated { task: t });
        for row in events {
            self.tell_everyone(Event::TaskEvent { entry: row.event });
        }
    }

    pub(super) fn note(&mut self, id: &str, by: &str, text: impl Into<String>) {
        if let Some(t) = self.tasks.get_mut(id) {
            t.notes.push(TaskNote { at_ms: now_ms(), by: by.to_owned(), text: text.into() });
        }
    }

    pub(super) fn guarded(&mut self, text: &str) {
        let at: Vec<String> = self.tasks.values().filter(|t| matches!(t.state, TaskState::Running | TaskState::Proving)).map(|t| t.id.clone()).collect();
        for id in at {
            self.note(&id, "tessel", text);
            self.task_saved(&id);
        }
    }

    pub(super) fn task_of(&self, session: SessionId) -> Option<String> {
        self.tasks.values().find(|t| t.session == Some(session) && !t.state.finished()).map(|t| t.id.clone())
    }

    pub(super) fn tell_agent(&mut self, session: SessionId, text: String) -> bool {
        self.send_user(session, Uuid::new_v4(), text, Vec::new()).is_ok()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn task_create_from(&mut self, repo: String, title: String, spec: String, deps: Vec<String>, parent: Option<String>, ready: bool, budget_usd: Option<f64>, plan: bool, from: Option<SessionId>, accept: Vec<Accept>) -> Result<Response, RpcError> {
        let planner = from.and_then(|s| self.tasks.values().find(|t| t.plan && t.session == Some(s) && matches!(t.state, TaskState::Running | TaskState::Review | TaskState::Planned)).cloned());
        let Some(p) = planner else {
            let made = self.task_create(repo, title, spec, deps, parent, ready, budget_usd, plan, accept)?;
            let Response::Task { task } = made else { return Ok(made) };
            let Some(by) = from.filter(|s| self.sessions.contains_key(s)) else { return Ok(Response::Task { task }) };
            if let Some(t) = self.tasks.get_mut(&task.id) {
                t.filed_by = Some(by);
            }
            if let Some(o) = self.origin_of(by).filter(|o| o.kind == "slack") {
                self.note(&task.id, "tessel", format!("asked for in {}", o.label));
            }
            self.task_saved(&task.id);
            return Ok(Response::Task { task: self.tasks[&task.id].clone() });
        };
        let accept = crate::accept::pick(&p.accept, &accept).map_err(|e| RpcError::new(ErrorCode::Invalid, e))?;
        let r = self.task_create(p.repo.clone(), title, spec, deps, Some(p.id.clone()), true, budget_usd, false, accept)?;
        if let Response::Task { task } = &r {
            let filed = format!("its planner filed “{}” ({})", task.title, task.id);
            match p.state {
                TaskState::Review if !self.tasks.get(&p.id).is_some_and(|g| self.unlisted(g)) => self.plan_settled(&p.id, filed),
                _ => self.record(&p.id, Kind::Split, filed),
            }
        }
        Ok(r)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn task_create(&mut self, repo: String, title: String, spec: String, deps: Vec<String>, parent: Option<String>, ready: bool, budget_usd: Option<f64>, plan: bool, accept: Vec<Accept>) -> Result<Response, RpcError> {
        let title = title.trim().to_owned();
        if title.is_empty() {
            return Err(RpcError::new(ErrorCode::Invalid, "a task needs a title"));
        }
        let repo = self.repo_for_work(&repo)?;
        if !repo.is_dir() {
            return Err(RpcError::new(ErrorCode::Invalid, format!("{} isn't a folder here", repo.display())));
        }
        if let Some(missing) = deps.iter().chain(parent.iter()).find(|d| !self.tasks.contains_key(*d)) {
            return Err(RpcError::new(ErrorCode::NotFound, format!("there's no task {missing}")));
        }
        let repo = board::repo_root(&repo).to_string_lossy().into_owned();
        let (title, also) = self.also_repos(&title, &repo);
        let (_, more) = self.also_repos(&spec, &repo);
        let mut also = also;
        for a in more {
            if !also.iter().any(|x: &tessel_proto::task::Also| x.repo == a.repo) {
                also.push(a);
            }
        }
        let id = board::new_id(|id| self.tasks.contains_key(id));
        let now = now_ms();
        let naming = crate::titles::wants_title(&title);
        let spec = if naming && spec.trim().is_empty() { title.clone() } else { spec };
        let title = if naming { crate::titles::stand_in(&title) } else { title };
        let task = Task {
            id: id.clone(),
            title,
            spec,
            repo,
            state: if ready { TaskState::Ready } else { TaskState::Draft },
            deps,
            parent,
            session: None,
            notes: Vec::new(),
            plan,
            attempts: 0, troubles: vec![],
            proof_cost_usd: 0.0,
            budget_usd,
            risk: None,
            landed: None,
            pr: None,
            issue: None,
            attachments: Vec::new(),
            land: None,
            ask: None,
            summary: None,
            changes: Vec::new(),
            about: None,
            review: None,
            cleared: false,
            shots: Vec::new(),
            files: Vec::new(),
            options: Vec::new(),
            building: None,
            source: None,
            filed_by: None,
            link: None,
            failure: None,
            tokens: None,
            week_share: None,
            also,
            outcome: None, snoozed: None, branch: None, resume: None, early: None, live: None, stands: None, accept, walk: false, tried: Vec::new(), found: Vec::new(), due_ms: None, onto: None, finish: None,
            tweaks: None, starts: None, worker: None,
            created_ms: now,
            updated_ms: now,
        };
        let said = if ready { "filed, ready to start" } else { "filed as a draft" };
        self.tasks.insert(id.clone(), task);
        self.state_since.insert(id.clone(), now);
        self.created(&id, said);
        if let Some(p) = self.tasks[&id].parent.clone() {
            self.goal_again(&p);
        }
        if naming {
            self.name_task(&id);
        }
        self.dispatch();
        Ok(Response::Task { task: self.tasks[&id].clone() })
    }

    fn linked_brief(&self, t: &Task) -> String {
        let same = |a: &str, b: &str| std::fs::canonicalize(a).ok().zip(std::fs::canonicalize(b).ok()).is_some_and(|(x, y)| x == y) || a == b;
        let Some(home) = self.settings.groups.iter().find(|g| g.repos.iter().any(|r| same(r, &t.repo))) else { return String::new() };
        let mine: Vec<&String> = t.also.iter().map(|a| &a.repo).collect();
        let readable: Vec<String> = self
            .settings
            .groups
            .iter()
            .filter(|g| home.links.iter().any(|l| l.eq_ignore_ascii_case(&g.name)))
            .flat_map(|g| g.repos.iter().filter(|r| !mine.iter().any(|m| same(m, r))).map(move |r| format!("{} ({}) at {r}", std::path::Path::new(r).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default(), g.name)))
            .collect();
        if readable.is_empty() {
            return String::new();
        }
        format!(
            "\n\nRelated repositories you can read for context, but not change in this task: {}. If the task needs a change there, say so in one line and stop: it gets added with +name.",
            readable.join("; ")
        )
    }

    pub(super) fn known_repos(&self) -> Vec<String> {
        let mut all: Vec<String> = self.settings.groups.iter().flat_map(|g| g.repos.clone()).collect();
        all.extend(self.settings.projects.clone().unwrap_or_default());
        all.extend(self.tasks.values().map(|t| t.repo.clone()));
        let chats = self.sessions.values().map(|l| &l.state.meta).filter(|m| m.team.is_none()).map(|m| m.worktree.as_ref().map_or_else(|| m.cwd.clone(), |w| w.repo.clone()));
        let apps = std::fs::read_dir(&self.cfg.apps).into_iter().flatten().flatten().map(|e| e.path().to_string_lossy().into_owned());
        all.extend(chats.chain(apps).filter(|r| Path::new(r).join(".git").is_dir()));
        all.sort();
        all.dedup();
        all
    }

    pub(super) fn also_repos(&self, text: &str, repo: &str) -> (String, Vec<tessel_proto::task::Also>) {
        let known = self.known_repos();
        let mut also = Vec::new();
        let mut kept = Vec::new();
        for word in text.split(' ') {
            let name = word.strip_prefix('+').map(|w| w.trim_end_matches([',', '.', ':', ';']).to_lowercase());
            let hit = name.as_deref().filter(|n| !n.is_empty()).and_then(|n| known.iter().find(|r| r.as_str() != repo && std::path::Path::new(r).file_name().is_some_and(|f| f.to_string_lossy().to_lowercase() == n)));
            match hit {
                Some(r) => {
                    if !also.iter().any(|a: &tessel_proto::task::Also| &a.repo == r) {
                        also.push(tessel_proto::task::Also { repo: r.clone(), ws: None, pr: None });
                    }
                }
                None => kept.push(word),
            }
        }
        (kept.join(" ").split_whitespace().collect::<Vec<_>>().join(" "), also)
    }

    pub(super) fn task_edit(&mut self, id: &str, title: Option<String>, spec: Option<String>, deps: Option<Vec<String>>, note: Option<String>) -> Result<Response, RpcError> {
        if let Some(ds) = &deps
            && let Some(bad) = ds.iter().find(|d| *d == id || !self.tasks.contains_key(*d))
        {
            return Err(RpcError::new(ErrorCode::Invalid, format!("{bad} can't be one it waits on")));
        }
        let Some(t) = self.tasks.get_mut(id) else { return Err(RpcError::new(ErrorCode::NotFound, format!("there's no task {id}"))) };
        let mut changed = Vec::new();
        if let Some(title) = title.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty() && *n != t.title) {
            t.title = title;
            changed.push("its title");
        }
        if let Some(spec) = spec.filter(|s| *s != t.spec) {
            t.spec = spec;
            changed.push("what it asks");
        }
        let waits = deps.filter(|d| *d != t.deps).map(|deps| {
            t.deps = deps;
            changed.push("what it waits for");
        });
        if let Some(n) = note.filter(|n| !n.trim().is_empty()) {
            self.note(id, "agent", n);
            changed.push("a note");
        }
        match changed.as_slice() {
            [] => self.task_saved(id),
            all => self.record(id, Kind::Edited, format!("changed {}", all.join(", "))),
        }
        if waits.is_some() {
            self.wait_for_others(id);
        }
        self.dispatch();
        Ok(Response::Task { task: self.tasks[id].clone() })
    }

    pub(super) fn task_act(&mut self, id: &str, act: TaskAct) -> Result<Response, RpcError> {
        let Some(t) = self.tasks.get(id).cloned() else { return Err(RpcError::new(ErrorCode::NotFound, format!("there's no task {id}"))) };
        if matches!(act, TaskAct::Land) && self.open_again(id) {
            return Ok(Response::Task { task: self.tasks[id].clone() });
        }
        if let TaskAct::Lands { land } = &act {
            return self.lands_asked(id, land);
        }
        if let Some(r) = self.placed_act(id, &act) {
            return r;
        }
        let refuse = |why: &str| Err(RpcError::new(ErrorCode::Conflict, format!("{id} is {:?}: {why}", t.state).to_lowercase()));
        let moved = |r: Result<(), super::flow::Illegal>| r.map_err(|e| RpcError::new(ErrorCode::Conflict, format!("{id} can't go from {} to {}", e.from.word(), e.to.word())));
        match act {
            TaskAct::Ready => {
                let never_started = t.state == TaskState::Review && t.session.is_none() && t.failure == Some(FailureClass::Infra) && !self.placed.contains_key(id);
                if !never_started && !matches!(t.state, TaskState::Draft | TaskState::Dropped) {
                    return refuse("only a draft can be made ready");
                }
                if t.state == TaskState::Dropped && t.session.is_some_and(|s| self.sessions.contains_key(&s)) {
                    moved(self.advance(id, TaskState::Review, Kind::Ready, "brought back by you, with its work"))?;
                } else {
                    let said = if t.state != TaskState::Draft { "started again by you" } else { "started by you" };
                    moved(self.advance(id, TaskState::Ready, Kind::Ready, said))?;
                }
            }
            TaskAct::Plan => {
                if !matches!(t.state, TaskState::Draft | TaskState::Ready) {
                    return refuse("only a task that hasn't started can be planned");
                }
                self.tasks.get_mut(id).unwrap().plan = true;
                moved(self.advance(id, TaskState::Ready, Kind::Plan, "to be planned into smaller tasks first"))?;
            }
            TaskAct::Draft => {
                if t.state != TaskState::Ready {
                    return refuse("only a ready task goes back to draft");
                }
                moved(self.advance(id, TaskState::Draft, Kind::Draft, "put back as a draft"))?;
            }
            TaskAct::Land => {
                if t.state != TaskState::Review {
                    return refuse("it lands from review");
                }
                self.stop_swatches(id);
                match t.pr.clone() {
                    _ if t.plan => {
                        self.note(id, "you", "take it as it is");
                        moved(self.advance(id, TaskState::Landing, Kind::Landing, "you took it as it is"))?;
                        self.tasks.get_mut(id).unwrap().landed.get_or_insert_with(|| "as it is".into());
                        moved(self.advance(id, TaskState::Landed, Kind::Landed, "you took it as it is"))?;
                    }
                    Some(url) if t.notes.iter().rev().find(|n| n.by == "tessel").is_some_and(|n| n.text.starts_with("its checks passed")) => {
                        moved(self.advance(id, TaskState::Checking, Kind::Merging, "you said land: merging its pull request"))?;
                        self.note(id, "tessel", "merging its pull request");
                        self.merge_pr(id, url);
                    }
                    _ => {
                        moved(self.advance(id, TaskState::Landing, Kind::Landing, "you said land"))?;
                        self.note(id, "you", "land it");
                        self.land_queue.push_back(id.to_owned());
                    }
                }
            }
            TaskAct::Pr { url } => {
                let url = url.trim().to_owned();
                if !url.starts_with("https://") || !url.contains("/pull/") {
                    return refuse("that isn't a pull request link");
                }
                let name = url.rsplit('/').next().map_or_else(|| url.clone(), |n| format!("#{n}"));
                if let Some(task) = self.tasks.get_mut(id) {
                    task.pr = Some(url.clone());
                    task.ask = None;
                }
                self.note(id, "you", format!("its work is in pull request {name}"));
                if t.state == TaskState::Review {
                    self.ci_polled.remove(id);
                    moved(self.advance(id, TaskState::Checking, Kind::OpenedPr, format!("you linked pull request {name}: waiting for its checks")))?;
                } else {
                    self.record(id, Kind::Edited, format!("you linked pull request {name}"));
                }
            }
            TaskAct::Outcome { kind, why } => {
                if !tessel_proto::task::OUTCOMES.iter().any(|(k, _)| *k == kind) {
                    return refuse("outcomes are cant_reproduce, already_done, blocked and partial");
                }
                if why.trim().is_empty() {
                    return refuse("say why, and what was tried");
                }
                if t.state != TaskState::Running {
                    return refuse("only its agent reports an outcome, while it works");
                }
                if let Some(task) = self.tasks.get_mut(id) {
                    task.outcome = Some(tessel_proto::task::Outcome { kind: kind.clone(), why: why.trim().to_owned(), confirmed: false });
                }
                self.note(id, "tessel", format!("its agent reports {}: {}", tessel_proto::task::outcome_word(&kind), why.trim()));
            }
            TaskAct::Mark { kind, why } => {
                if !tessel_proto::task::OUTCOMES.iter().any(|(k, _)| *k == kind) {
                    return refuse("marks are cant_reproduce, already_done, blocked and partial");
                }
                let why = if why.trim().is_empty() { "marked by you".to_owned() } else { why.trim().to_owned() };
                if let Some(task) = self.tasks.get_mut(id) {
                    task.outcome = Some(tessel_proto::task::Outcome { kind: kind.clone(), why: why.clone(), confirmed: true });
                    task.ask = None;
                }
                self.note(id, "you", format!("marked it {}: {why}", tessel_proto::task::outcome_word(&kind)));
                if !t.state.finished() {
                    self.stop_swatches(id);
                    if let Some(s) = t.session
                        && let Some(live) = self.sessions.get(&s)
                        && let Some(agent) = &live.agent
                        && live.state.turn_open()
                    {
                        agent.interrupt();
                    }
                    self.land_queue.retain(|x| x != id);
                    if self.landing.as_deref() == Some(id) {
                        self.landing = None;
                    }
                    let to = match kind.as_str() {
                        "blocked" if crate::machine::legal(t.state, TaskState::Review) => Some(TaskState::Review),
                        "blocked" if crate::machine::legal(t.state, TaskState::Draft) => Some(TaskState::Draft),
                        "blocked" => None,
                        _ => Some(TaskState::Dropped),
                    };
                    if to == Some(TaskState::Dropped) {
                        self.drop_task(id, Fact::new(Kind::Edited, format!("you marked it {}", tessel_proto::task::outcome_word(&kind))));
                    } else if let Some(to) = to.filter(|to| *to != t.state) {
                        let _ = self.advance(id, to, Kind::Edited, format!("you marked it {}", tessel_proto::task::outcome_word(&kind)));
                    } else {
                        self.task_saved(id);
                    }
                }
            }
            TaskAct::Decide => {
                if t.state != TaskState::Review {
                    return refuse("only work waiting on you can be decided");
                }
                let why = t.ask.clone().unwrap_or_else(|| "it was waiting on you".into());
                if !self.tiebreak(id, &why) {
                    return refuse("it has no workspace left to decide on");
                }
            }
            TaskAct::Change { text } => {
                if text.trim().is_empty() {
                    return Err(RpcError::new(ErrorCode::Invalid, "say what to change"));
                }
                let open_pr = t.state == TaskState::Landed && t.landed.is_none() && t.pr.is_some();
                if t.state == TaskState::Landed && !open_pr {
                    return refuse("it's merged already: file a new task for more");
                }
                let live = t.session.filter(|s| self.sessions.contains_key(s) && (open_pr || matches!(t.state, TaskState::Review | TaskState::Running | TaskState::Proving)));
                if open_pr && live.is_none() {
                    return refuse("its workspace is gone: file a new task for more");
                }
                let starting = live.is_none() && t.state == TaskState::Running && t.session.is_none() && !self.placed.contains_key(id) && self.worker_for(&t).is_some();
                let to = if live.is_some() || starting { TaskState::Running } else { TaskState::Ready };
                if !crate::machine::legal(t.state, to) {
                    return refuse("it can't be changed now");
                }
                if open_pr {
                    self.ci_polled.remove(id);
                }
                if let Some(task) = self.tasks.get_mut(id) {
                    task.attempts = 0;
                }
                self.stop_swatches(id);
                if let Some(s) = live.filter(|_| t.state == TaskState::Proving) {
                    self.stop_checking(id, s);
                }
                let _ = std::fs::remove_file(crate::proof::settled_at(&self.cfg.paths.home, id));
                self.note(id, "you", text.clone());
                moved(self.advance(id, to, Kind::Changed, format!("you asked for a change: {}", text.trim())))?;
                match live {
                    Some(s) => {
                        self.tell_agent(s, text);
                    }
                    None if starting => self.told_late.entry(id.to_owned()).or_default().push(text),
                    None => {
                        if let Some(task) = self.tasks.get_mut(id) {
                            task.resume = task.branch.clone();
                            task.outcome = None;
                        }
                    }
                }
            }
            TaskAct::Drop { why } => {
                let left_open = t.pr.clone().filter(|_| t.state == TaskState::Landed && t.landed.is_none());
                if t.state.finished() && left_open.is_none() {
                    return refuse("it's finished already");
                }
                if let Some(url) = left_open {
                    self.note(id, "tessel", format!("closing {url}: it isn't needed any more"));
                    let (tx, task, repo) = (self.tx.clone(), id.to_owned(), std::path::PathBuf::from(&t.repo));
                    tokio::spawn(async move {
                        if let Err(e) = crate::ci::close(&repo, &url).await {
                            let _ = tx.send(HubMsg::TaskNote { task, text: format!("couldn't close {url}: {e}") });
                        }
                    });
                }
                if !why.trim().is_empty() {
                    self.note(id, "you", why.trim().to_owned());
                }
                self.drop_task(id, Fact::new(Kind::Dropped, "dropped by you").failed(FailureClass::Cancelled));
            }
            TaskAct::Choose { index } => {
                if t.state != TaskState::Review || t.options.is_empty() {
                    return refuse("only a question with options is answered by choosing");
                }
                let Some(o) = t.options.get(index).cloned() else { return Err(RpcError::new(ErrorCode::Invalid, format!("{id} has no option {}", index + 1))) };
                let live = t.session.and_then(|s| self.sessions.get(&s).map(|l| (s, std::path::PathBuf::from(&l.state.meta.cwd))));
                if let Some(sha) = &o.sha {
                    let Some((s, ws)) = &live else { return refuse("its workspace is gone") };
                    if board::git(ws, &["reset", "--hard", sha]).is_none() {
                        return Err(RpcError::new(ErrorCode::Conflict, format!("couldn't put {id} back to that option")));
                    }
                    self.choose_note(id, &o);
                    self.tasks.get_mut(id).unwrap().options.clear();
                    moved(self.advance(id, TaskState::Proving, Kind::Chose, format!("you chose {}: proving it", o.label)))?;
                    let s = *s;
                    if !self.proving.contains(&s) {
                        self.start_proof(s, false, false);
                    }
                } else {
                    self.choose_note(id, &o);
                    let what = if o.what.trim().is_empty() { String::new() } else { format!(" {}", o.what.trim()) };
                    let told = live.is_some_and(|(s, _)| self.tell_agent(s, format!("The person chose: {}.{what} Make it so, commit, then stop.", o.label)));
                    self.tasks.get_mut(id).unwrap().options.clear();
                    let (to, said) = if told { (TaskState::Running, format!("you chose {}: its agent makes it so", o.label)) } else { (TaskState::Ready, format!("you chose {}: it starts again", o.label)) };
                    moved(self.advance(id, to, Kind::Chose, said))?;
                }
            }
            TaskAct::Clear => {
                if !t.state.finished() {
                    return refuse("only finished work is cleared");
                }
                self.tasks.get_mut(id).unwrap().cleared = true;
                self.record(id, Kind::Cleared, "archived");
            }
            TaskAct::Restore => {
                if !t.cleared {
                    return refuse("it isn't archived");
                }
                self.tasks.get_mut(id).unwrap().cleared = false;
                self.record(id, Kind::Restored, "back on the board");
            }
            TaskAct::Walk => self.walk_asked(id)?,
            TaskAct::Snooze { until_ms } => return self.snooze_task(id, until_ms),
            TaskAct::Due { due_ms } => {
                if t.due_ms != due_ms {
                    self.tasks.get_mut(id).unwrap().due_ms = due_ms;
                    self.record(id, Kind::Edited, if due_ms.is_some() { "its due date was set" } else { "its due date was taken off" });
                }
                return Ok(Response::Task { task: self.tasks[id].clone() });
            }
            TaskAct::Stand { on } => return self.stand_asked(id, on),
            TaskAct::Lands { .. } | TaskAct::Unknown => return Err(RpcError::new(ErrorCode::Invalid, "tessel doesn't know that")),
        }
        if let Some(t) = self.tasks.get_mut(id)
            && t.state != TaskState::Review
        {
            t.ask = None;
        }
        self.task_saved(id);
        self.dispatch();
        self.pump_land();
        Ok(Response::Task { task: self.tasks[id].clone() })
    }

    pub(super) fn asked_act(&mut self, client: ClientId, id: &str, act: TaskAct) -> Result<Response, RpcError> {
        let person = !self.clients.get(&client).is_some_and(|c| c.agent) && !crate::workers::is_worker(&self.cfg.paths.home);
        let lesson = self.tasks.get(id).filter(|_| person).and_then(|t| Some((t.repo.clone(), crate::lessons::from_act(&act, id, &t.title, now_ms())?)));
        let done = self.task_act(id, act)?;
        if let Some((repo, l)) = lesson
            && let Err(e) = crate::lessons::keep(&self.cfg.paths.home, &repo, &l)
        {
            eprintln!("tesseld: couldn't keep what was said about {id}: {e}");
        }
        Ok(done)
    }

    fn choose_note(&mut self, id: &str, o: &TaskOption) {
        let text = if o.what.trim().is_empty() { format!("Chose: {}", o.label) } else { format!("Chose: {} — {}", o.label, o.what.trim()) };
        self.note(id, "you", text);
    }

    pub(super) fn drop_task(&mut self, id: &str, fact: Fact) {
        let Some(t) = self.tasks.get(id).cloned() else { return };
        if !t.state.finished() {
            let why = format!("Dropped “{}”: {}", t.title, fact.text().trim_end_matches('.'));
            self.github_says(id, why.clone());
            self.slack_hears(id, why);
        }
        self.stop_swatches(id);
        if let Some(s) = t.session
            && let Some(live) = self.sessions.get_mut(&s)
            && let Some(agent) = &live.agent
            && live.state.turn_open()
        {
            agent.interrupt();
        }
        self.land_queue.retain(|x| x != id);
        if self.landing.as_deref() == Some(id) {
            self.landing = None;
        }
        let _ = self.advance_fact(id, TaskState::Dropped, fact);
        let waiting: Vec<String> = self.tasks.values().filter(|x| x.deps.iter().any(|d| d == id) && matches!(x.state, TaskState::Ready | TaskState::Draft)).map(|x| x.id.clone()).collect();
        for w in waiting {
            let x = self.tasks.get_mut(&w).unwrap();
            x.deps.retain(|d| d != id);
            let own = x.state == TaskState::Ready && board::factory(std::path::Path::new(&x.repo)).decides_itself;
            let said = format!("“{}”, which it waited for, was dropped", t.title);
            self.note(&w, "tessel", said.clone());
            if !own {
                let _ = self.advance(&w, TaskState::Draft, Kind::Unblocked, said);
            }
        }
        if let Some(p) = t.parent.clone() {
            self.parent_progress(&p);
        }
    }

    pub(super) fn mode(&self) -> &str {
        board::mode(&self.settings.autonomy, &self.settings.bother)
    }

    fn hands_off(&self) -> bool {
        matches!(self.mode(), "full" | "ui")
    }

    fn set_aside(&mut self, id: &str, failure: Option<FailureClass>, why: String) {
        if gives_up(failure) && (self.stop_and_report(id, &why) || self.give_up(id, &why)) {
            return;
        }
        let said = format!("set aside for you: {}", lower_first(&why));
        self.note(id, "tessel", said.clone());
        if let Some(t) = self.tasks.get_mut(id) {
            t.ask = Some(why.clone());
        }
        self.stop_swatches(id);
        self.land_queue.retain(|x| x != id);
        if self.landing.as_deref() == Some(id) {
            self.landing = None;
        }
        let _ = self.advance_fact(id, TaskState::Review, Fact::new(Kind::SetAside, said).failed(failure));
    }

    pub(super) fn hold(&mut self, id: &str, failure: FailureClass, why: impl Into<String>) {
        let why = why.into();
        if gives_up(Some(failure)) && self.stop_and_report(id, &why) {
            return;
        }
        if self.hands_off() {
            self.set_aside(id, Some(failure), why);
            return;
        }
        self.stop_swatches(id);
        self.note(id, "tessel", why.clone());
        if let Some(t) = self.tasks.get_mut(id) {
            t.ask = Some(why.clone());
        }
        let _ = self.advance_fact(id, TaskState::Review, Fact::new(Kind::Held, why).failed(failure));
    }

    pub(super) fn dispatch(&mut self) {
        if self.rests() {
            return;
        }
        let pooled = crate::workers::config(&self.cfg.paths.home).is_some() && !crate::workers::is_worker(&self.cfg.paths.home);
        let parallel = self.settings.parallel.unwrap_or(if pooled { WORKER_PARALLEL } else { DEFAULT_PARALLEL }) as usize;
        let unready = self.tasks.values().filter(|t| self.unlisted(t)).map(|t| t.id.clone()).collect();
        let at_most = self.settings.parallel.unwrap_or(DEFAULT_PARALLEL).min(DEFAULT_PARALLEL) as usize;
        let mut here = if pooled { self.tasks.values().filter(|t| t.state.active() && !t.plan && !hands_on(&t.spec) && self.worker_for(t).is_none()).count() } else { 0 };
        for id in board::pick_but(&self.tasks, parallel, &unready, &self.settled()) {
            let Some(t) = self.tasks.get(&id) else { continue };
            match self.worker_for(t) {
                Some((image, vcpus)) => self.place(&id, image, vcpus),
                None if board::stood_on(t, &self.tasks).is_some() => {}
                None if pooled && !t.plan && !hands_on(&t.spec) && here >= at_most => {}
                None => {
                    here += usize::from(!t.plan && !hands_on(&t.spec));
                    self.start_task(&id);
                }
            }
        }
    }

    pub(super) fn brief_of(&self, t: &Task) -> String {
        let (repo, mut prompt) = (&t.repo, board::task_prompt(t));
        prompt.push_str(&crate::accept::step_brief(&t.accept));
        prompt.push_str(&self.linked_brief(t));
        if std::path::Path::new(repo).join("AGENTS.md").is_file() {
            prompt.push_str("\n\nRead AGENTS.md (and the AGENTS.md of each folder you change) before you change anything, and follow it: its generated-files steps, commit scopes and stable interfaces too.");
        }
        prompt.push_str(&format!("\n\n{}", board::steering(&self.cfg.paths.home).trim()));
        prompt.push_str(&board::taste_brief(&self.cfg.paths.home));
        prompt.push_str(&crate::design::brief(std::path::Path::new(repo)));
        prompt.push_str(&crate::lessons::brief(&self.cfg.paths.home, repo));
        prompt.push_str(&crate::learned::brief(&self.cfg.paths.home, repo, &format!("{} {}", t.title, t.spec)));
        prompt.push_str(&self.tripped(t));
        prompt.push_str(&board::craft_brief(t));
        if t.walk {
            prompt = walk::walk_prompt(t);
        }
        prompt.push_str("\n\n");
        prompt.push_str(&board::machines(std::path::Path::new(repo)));
        if let Some(on) = t.stands.as_ref().filter(|s| !s.free) {
            prompt.push_str(&board::stands_brief(on));
        }
        if let Some(b) = &t.resume {
            prompt.push_str(&format!("\n\nThis task already ran in another sandbox, which is gone. Its work so far should be in this workspace, from {b}: read `git log` and `git status` to see where it got to, then carry on from there; don't start over. If `git log` shows none of it, that work was lost with the sandbox: do the task from the start."));
        }
        prompt
    }

    pub(super) fn start_task(&mut self, id: &str) {
        if let Some(why) = self.task_shut(id) {
            self.back_to_draft(id, FailureClass::EnvBlocked, why);
            self.task_saved(id);
            return;
        }
        if self.tasks.get(id).is_some_and(|t| t.plan) {
            self.start_planner(id);
            return;
        }
        let again = self.tasks.get(id).is_some_and(|t| t.state == TaskState::Running);
        let said = if again { "making its workspace again" } else { "dispatched: making its workspace" };
        if self.advance(id, TaskState::Running, Kind::Dispatched, said).is_err() {
            return;
        }
        let Some(t) = self.tasks.get(id) else { return };
        let (repo, title, prompt) = (t.repo.clone(), t.title.clone(), self.brief_of(t));
        let attachments = crate::board::load_attachments(&self.cfg.paths.home, t);
        let f = board::factory(std::path::Path::new(&repo));
        let create = Create {
            cmd_id: Uuid::new_v4(),
            cwd: repo,
            goal: Some(title.clone()),
            prompt: Some(prompt),
            attachments,
            model: Some(if t.walk { self.settings.role("review") } else { f.model.clone().unwrap_or_else(|| self.settings.role(if hands_on(&t.spec) { "page" } else if tessel_proto::task::tough(&t.spec) { "tough" } else { "build" })) }),
            parent: None,
            fork: None,
            task: Some(id.to_owned()),
            linked: Vec::new(),
            team: None,
        };
        let name = self.free_name(id, &title, &create.cwd);
        let also: Vec<String> = self.tasks.get(id).map(|t| t.also.iter().map(|a| a.repo.clone()).collect()).unwrap_or_default();
        let on_pr = self.tasks.get(id).filter(|t| t.source.as_deref().and_then(crate::mentions::thread_of).is_some_and(|(_, _, pr)| pr));
        let base = match on_pr.and_then(|t| t.land.as_deref()).map(board::parse_land) {
            Some(board::Land::Branch(b)) => Some(b),
            _ => self.tasks.get(id).and_then(|t| t.stands.as_ref()).map(|s| s.at.clone()),
        };
        self.gather(id);
        let lands = self.onto_branch(id);
        let (mut name, mut resume) = (name, None);
        if let Some(b) = self.tasks.get(id).and_then(|t| t.resume.clone()) {
            let same = b.strip_prefix("tessel/").map(str::to_owned).filter(|n| crate::worktree::slug(n) == *n).filter(|n| board::git(std::path::Path::new(&create.cwd), &["show-ref", "--verify", "--quiet", &format!("refs/heads/tessel/{n}")]).is_none());
            if let Some(n) = same {
                name = n;
            }
            resume = Some(b);
        }
        if let Some(t) = self.tasks.get_mut(id) {
            t.session = None;
            t.branch = Some(format!("tessel/{}", crate::worktree::slug(&name)));
        }
        self.make_worktrees(NOBODY, 0, create, WorktreeSpec { base, resume, lands, name: Some(name), ..Default::default() }, also);
    }

    fn free_name(&self, id: &str, title: &str, repo: &str) -> String {
        let base = crate::worktree::slug(&format!("{id}-{}", crate::workflow::slug(title)));
        let short = base.chars().take(29).collect::<String>().trim_end_matches('-').to_owned();
        let repo = std::path::Path::new(repo);
        let dir = self.cfg.paths.workspaces.join(repo.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "repo".into()));
        let taken = |n: &str| dir.join(n).exists() || board::git(repo, &["show-ref", "--verify", "--quiet", &format!("refs/heads/tessel/{n}")]).is_some();
        (1..20).map(|n| if n == 1 { base.clone() } else { format!("{short}-{n}") }).find(|n| !taken(n)).unwrap_or_else(|| format!("{id}-{}", now_ms()))
    }

    fn took_here(&self, repo: &str) -> String {
        let mut took: Vec<(Millis, Millis)> = self
            .tasks
            .values()
            .filter(|t| t.repo == repo && t.parent.is_some() && !t.walk && t.state == TaskState::Landed)
            .filter_map(|t| {
                let from = t.notes.iter().find(|n| n.by == "tessel" && n.text.starts_with("making a worker for it"))?.at_ms;
                let to = *self.state_since.get(&t.id)?;
                (to > from).then_some((to, (to - from) / 60_000))
            })
            .collect();
        took.sort_unstable_by_key(|(at, _)| std::cmp::Reverse(*at));
        took.truncate(TIMED);
        board::took_brief(took.into_iter().map(|(_, m)| m).collect())
    }

    fn start_planner(&mut self, id: &str) {
        if self.advance(id, TaskState::Running, Kind::Dispatched, "dispatched to its planner").is_err() {
            return;
        }
        let Some(t) = self.tasks.get(id) else { return };
        let (repo, title, prompt) = (t.repo.clone(), t.title.clone(), format!("{}{}{}\n\n{}{}{}", board::plan_prompt(t), self.took_here(&t.repo), if self.walks(t) { crate::accept::list_brief() } else { String::new() }, board::machines(std::path::Path::new(&t.repo)), board::taste_brief(&self.cfg.paths.home) + &crate::design::brief(std::path::Path::new(&t.repo)), crate::lessons::brief(&self.cfg.paths.home, &t.repo) + &crate::learned::brief(&self.cfg.paths.home, &t.repo, &format!("{} {}", t.title, t.spec))));
        let f = board::factory(std::path::Path::new(&repo));
        let create = Create {
            cmd_id: Uuid::new_v4(),
            cwd: repo.clone(),
            goal: Some(format!("Plan: {title}")),
            prompt: Some(prompt),
            attachments: Vec::new(),
            model: Some(f.model.clone().unwrap_or_else(|| self.settings.role("tough"))),
            parent: None,
            fork: None,
            task: Some(id.to_owned()),
            linked: Vec::new(),
            team: None,
        };
        let result = self.create_session(create, repo, None);
        self.task_started(id, &result);
    }

    pub(super) fn parent_progress(&mut self, parent: &str) {
        if self.goal_walks(parent) {
            self.goal_progress(parent);
            return;
        }
        if self.tasks.get(parent).is_none_or(|p| p.state != TaskState::Planned) {
            return;
        }
        let settled = self.state_since.get(parent).copied().unwrap_or(0);
        let replanned = |t: &Task| t.state == TaskState::Dropped && self.state_since.get(&t.id).is_some_and(|at| *at <= settled);
        let kids: Vec<&Task> = self.tasks.values().filter(|t| t.parent.as_deref() == Some(parent) && !replanned(t)).collect();
        if kids.is_empty() || !kids.iter().all(|t| t.state.finished()) {
            return;
        }
        let landed = kids.iter().filter(|t| t.state == TaskState::Landed).count();
        if let Some(why) = still_drafts(&kids).filter(|_| landed == kids.len()) {
            self.hold(parent, FailureClass::Cancelled, why);
            return;
        }
        if landed == kids.len() {
            self.goal_done(parent, format!("all {landed} of its tasks landed"), landed);
        } else if landed > 0 {
            let dropped: Vec<String> = kids.iter().filter(|t| t.state == TaskState::Dropped).map(|t| format!("“{}”", t.title)).collect();
            self.goal_done(parent, format!("{landed} of its {} tasks landed; dropped: {}", kids.len(), dropped.join(", ")), landed);
        } else {
            self.hold(parent, FailureClass::Cancelled, format!("none of its {} tasks landed; {}", kids.len(), DROPPED_REST));
        }
    }

    fn goals_with_more(&mut self) {
        let on = |t: &Task| !t.state.finished() && t.state != TaskState::Draft;
        let more: HashSet<&String> = self.tasks.values().filter(|t| on(t)).filter_map(|t| t.parent.as_ref()).collect();
        let more: Vec<String> = more.into_iter().filter(|p| self.tasks.get(*p).is_some_and(|g| g.plan && g.state == TaskState::Landed && g.pr.is_none())).cloned().collect();
        for id in more {
            if let Some(g) = self.tasks.get_mut(&id) {
                g.landed = None;
                g.cleared = false;
            }
            self.plan_settled(&id, "it got more tasks".into());
        }
    }

    pub(super) fn goal_again(&mut self, id: &str) {
        let held = |g: &Task| g.plan && g.state == TaskState::Review && g.ask.as_deref().is_some_and(|a| a.contains(DROPPED_REST));
        if self.tasks.get(id).is_some_and(held) {
            self.plan_settled(id, "going on with its steps".into());
            self.parent_progress(id);
        }
    }

    pub(super) fn setup_finished(&mut self, id: &str, session: SessionId, code: i32, cmd_id: uuid::Uuid, prompt: String, attachments: Vec<tessel_proto::Attachment>) {
        if self.tasks.get(id).is_none_or(|t| t.state != TaskState::Running || t.session != Some(session)) {
            return;
        }
        if code != 0 {
            self.hold(id, FailureClass::EnvBlocked, format!("its setup script failed (exit {code}): its terminal has what it said"));
            self.task_saved(id);
            return;
        }
        if prompt.is_empty() && hands_on(&self.tasks[id].spec) {
            self.record(id, Kind::Started, "its setup finished");
            self.open_page(session);
            self.task_saved(id);
            return;
        }
        self.record(id, Kind::Started, "its setup finished: its agent starts now");
        if let Err(e) = self.send_user(session, cmd_id, prompt, attachments) {
            self.hold(id, FailureClass::Infra, format!("its agent couldn't be started after setup: {}", e.message));
        }
        self.task_saved(id);
    }

    pub(super) fn task_started(&mut self, id: &str, result: &Result<Response, RpcError>) {
        match result {
            Ok(Response::Session { summary }) => {
                let linked = self.sessions.get(&summary.id).map(|l| l.state.meta.linked_dirs.clone()).unwrap_or_default();
                let Some(t) = self.tasks.get_mut(id) else { return };
                t.session = Some(summary.id);
                for a in t.also.iter_mut() {
                    let folder = std::path::Path::new(&a.repo).file_name().map(|f| f.to_os_string());
                    a.ws = linked.iter().find(|l| std::path::Path::new(l).parent().and_then(|p| p.file_name()).map(|f| f.to_os_string()) == folder).cloned().or(a.ws.take());
                }
                let (state, page) = (t.state, hands_on(&t.spec));
                if state.finished() {
                    self.interrupt_session(summary.id);
                    self.record(id, Kind::Started, format!("its workspace came after it was {}: its agent was stopped", state.word()));
                } else {
                    self.record(id, Kind::Started, format!("{} in {}", if page { "its workspace is" } else { "its agent started" }, summary.cwd));
                }
            }
            Ok(_) => {}
            Err(e) if self.tasks.get(id).is_some_and(|t| t.resume.is_some()) && e.message.contains("worktree add failed") => {
                let lost = self.tasks.get_mut(id).and_then(|t| t.resume.take()).unwrap_or_default();
                self.note(id, "tessel", format!("its earlier work on {lost} never reached GitHub: starting it from main"));
                self.start_task(id);
            }
            Err(e) => {
                let why = format!("couldn't make its workspace: {}", e.message);
                if self.retry_or(id, FailureClass::Infra, &why, Retry::Start) {
                    return;
                }
                if self.hands_off() {
                    self.set_aside(id, Some(FailureClass::Infra), why);
                } else {
                    self.back_to_draft(id, FailureClass::Infra, why);
                }
            }
        }
        self.task_saved(id);
    }

    pub(super) fn task_turn_ended(&mut self, session: SessionId) -> bool {
        let Some(id) = self.task_of(session) else { return false };
        if crate::workers::is_worker(&self.cfg.paths.home)
            && let Some(live) = self.sessions.get(&session)
        {
            crate::workers::push_work(std::path::PathBuf::from(&live.state.meta.cwd));
        }
        if self.tasks[&id].state != TaskState::Running {
            return true;
        }
        if self.redo_turn(&id, session) {
            return true;
        }
        if self.tasks[&id].plan {
            let kids: Vec<&Task> = self.tasks.values().filter(|t| t.parent.as_deref() == Some(id.as_str()) && t.state != TaskState::Dropped).collect();
            let filed = kids.len();
            let shape = board::shape(&kids);
            let deep = shape.is_none_or(|s| s.tasks >= 6 && s.chain > board::LONGEST_CHAIN);
            let asked = |what: &str| self.tasks[&id].notes.iter().any(|n| n.by == "tessel" && n.text.starts_with(what));
            let mut redo: Vec<(String, String)> = Vec::new();
            if filed > 0 && deep && !asked(RESHAPE) {
                let said = shape.map_or("its tasks wait on each other in a circle".to_owned(), |s| format!("longest chain {} of {}, at most {} at once", s.chain, s.tasks, s.widest));
                redo.push((format!("{RESHAPE}{said}"), board::reshape_prompt(shape)));
            }
            let big = board::oversized(&kids);
            if !big.is_empty() && !asked(SPLIT) {
                let said = big.iter().map(|(t, n)| format!("“{}” has {n} parts", t.title)).collect::<Vec<_>>().join(", ");
                redo.push((format!("{SPLIT}{said}"), board::split_prompt(&big)));
            }
            if !redo.is_empty() {
                let (notes, asks): (Vec<String>, Vec<String>) = redo.into_iter().unzip();
                for n in notes {
                    self.note(&id, "tessel", n);
                }
                self.task_saved(&id);
                if self.tell_agent(session, asks.join("\n\n")) {
                    return true;
                }
            }
            if filed > 0 && self.relist(&id, session) {
                return true;
            }
            if filed == 0 {
                self.hold(&id, FailureClass::NoDiff, "the planner filed no tasks");
            } else {
                let said = match shape {
                    Some(s) => format!("split into {filed} tasks: up to {} at once, longest chain {}", s.widest, s.chain),
                    None => format!("split into {filed} tasks, but some wait on each other in a circle"),
                };
                self.note(&id, "tessel", said.clone());
                let _ = self.advance(&id, TaskState::Planned, Kind::Split, said);
                self.parent_progress(&id);
            }
            self.task_saved(&id);
            self.dispatch();
            return true;
        }
        if self.settings.paused {
            let interrupted = self.tasks[&id].notes.last().is_some_and(|n| n.by == "tessel" && n.text == PAUSED);
            if !interrupted {
                self.note(&id, "tessel", WAITING);
                self.record(&id, Kind::Paused, "its agent finished while the factory was paused: it's proved when it resumes");
            }
            return true;
        }
        if let Some(reset_at) = self.sessions.get(&session).and_then(|l| l.state.limited()) {
            self.wait_for_limit(&id, session, reset_at);
            self.task_saved(&id);
            return true;
        }
        let errored = self.errored(session);
        if self.tasks[&id].building.is_some() {
            self.swatch_turned(&id, session, errored);
            self.task_saved(&id);
            self.dispatch();
            return true;
        }
        if errored {
            self.errored_turn(&id, session);
            self.task_saved(&id);
            self.dispatch();
            return true;
        }
        if self.tasks[&id].walk {
            self.walk_turned(&id, session);
            return true;
        }
        self.files_now(&id, session);
        self.starts_now(&id, session);
        if tessel_proto::task::builds(&self.tasks[&id].spec) {
            self.build_turned(&id, session);
            return true;
        }
        if self.at_page(session) {
            return true;
        }
        if hands_on(&self.tasks[&id].spec) && self.untouched(session) {
            self.page_unchanged(&id, session);
            return true;
        }
        let said = self.sessions.get(&session).and_then(|l| {
            l.state.items().iter().rev().find_map(|i| match &i.body {
                tessel_proto::ItemBody::Text { text, .. } if !text.trim().is_empty() => Some(board::keep_ends(text.trim(), 6000)),
                _ => None,
            })
        });
        let t = self.tasks.get_mut(&id).unwrap();
        if said.is_some() {
            t.summary = said;
        }
        let cost = self.sessions.get(&session).map_or(0.0, |l| l.state.cost_usd());
        if told_to_stop(&self.tasks[&id]) && self.tasks[&id].outcome.is_none() {
            let words = self.tasks[&id].summary.clone().unwrap_or_else(|| "it stopped without saying what it found".into());
            if let Some(task) = self.tasks.get_mut(&id) {
                task.outcome = Some(tessel_proto::task::Outcome { kind: if task.changes.is_empty() { "no_root_cause" } else { "partial" }.into(), why: words, confirmed: false });
            }
        }
        if let Some(o) = self.tasks[&id].outcome.clone().filter(|o| !o.confirmed) {
            let word = tessel_proto::task::outcome_word(&o.kind);
            if self.advance_fact(&id, TaskState::Proving, Fact::new(Kind::TurnEnded, format!("its agent finished: checking that it's really {word}")).cost(cost)).is_ok() {
                self.check_outcome(&id, session);
            }
            return true;
        }
        if self.waits_for_first(&id) {
            self.task_saved(&id);
            return true;
        }
        if self.advance_fact(&id, TaskState::Proving, Fact::new(Kind::TurnEnded, "its agent finished a turn: proving it").cost(cost)).is_ok() && !self.proving.contains(&session) {
            self.bring_up_to_date(&id, session);
        }
        true
    }

    pub(super) fn bring_up_to_date(&mut self, id: &str, session: SessionId) {
        let place = self.task_place(id).filter(|_| self.tasks.get(id).is_some_and(|t| t.also.is_empty() && !t.walk));
        let mode = self.lands_of(id).map(|l| board::parse_land(&l)).filter(|m| *m != board::Land::Keep);
        let (Some((_, ws, root)), Some(mode)) = (place, mode) else {
            self.start_proof(session, false, false);
            return;
        };
        let (tx, task) = (self.tx.clone(), id.to_owned());
        let on = self.tasks.get(id).and_then(|t| t.stands.clone());
        tokio::spawn(async move {
            let within = std::time::Duration::from_secs(180);
            let fresh = match &on {
                Some(on) => tokio::time::timeout(within, crate::land::step_off(&ws, &root, &mode, &on.at)).await.unwrap_or(crate::land::Fresh::Conflict(Vec::new())),
                None => tokio::time::timeout(within, crate::land::freshen(&ws, &root, &mode)).await.unwrap_or(crate::land::Fresh::Same),
            };
            let _ = tx.send(HubMsg::Freshened { task, session, fresh });
        });
    }

    pub(super) fn freshened(&mut self, id: String, session: SessionId, fresh: crate::land::Fresh) {
        use crate::land::Fresh;
        if self.tasks.get(&id).is_none_or(|t| t.state != TaskState::Proving || t.session != Some(session)) || self.proving.contains(&session) {
            return;
        }
        let onto = match self.lands_of(&id).as_deref().map(board::parse_land) {
            Some(board::Land::Branch(b)) => b,
            _ => "main".to_owned(),
        };
        match fresh {
            Fresh::Same => {}
            Fresh::Moved => {
                self.record(&id, Kind::Started, format!("brought up to date with {onto} before it's checked"));
                if crate::workers::is_worker(&self.cfg.paths.home)
                    && let Some((_, ws, _)) = self.task_place(&id)
                {
                    crate::workers::push_work(ws);
                }
            }
            Fresh::Conflict(files) if self.tasks.get(&id).is_some_and(|t| t.stands.is_some()) => {
                self.step_off(&id, session, &files, &onto);
                return;
            }
            Fresh::Conflict(files) => {
                let root = std::path::PathBuf::from(self.tasks.get(&id).map(|t| t.repo.clone()).unwrap_or_default());
                if self.tell_agent(session, crate::land::conflict_prompt(&root, &onto, &files, false)) {
                    let said = format!("others landed on {onto} while it worked: its agent merges {} before it's checked", files.join(", "));
                    self.note(&id, "tessel", said.clone());
                    let _ = self.advance(&id, TaskState::Running, Kind::Resumed, said);
                    self.task_saved(&id);
                    return;
                }
            }
        }
        if let Some(t) = self.tasks.get_mut(&id) {
            t.stands = None;
        }
        self.start_proof(session, false, false);
        self.task_saved(&id);
    }

    fn errored(&self, session: SessionId) -> bool {
        self.sessions.get(&session).and_then(|l| l.state.attention.as_ref()).is_some_and(|a| a.reason == tessel_proto::AttentionReason::Errored)
    }

    pub(super) fn task_changed_from_page(&mut self, id: &str, session: SessionId, said: &str, full: String) -> Result<(), String> {
        let Some(t) = self.tasks.get(id).cloned() else { return Err("its task is gone".into()) };
        let open_pr = t.state == TaskState::Landed && t.landed.is_none() && t.pr.is_some();
        if !open_pr && !matches!(t.state, TaskState::Review | TaskState::Running | TaskState::Proving) {
            return Err(if t.state.finished() { "it's finished: ask for a new link to change more" } else { "it's being merged right now" }.into());
        }
        if open_pr {
            self.ci_polled.remove(id);
        }
        if let Some(task) = self.tasks.get_mut(id) {
            task.attempts = 0;
        }
        self.stop_swatches(id);
        if t.state == TaskState::Proving {
            self.stop_checking(id, session);
        }
        self.note(id, "you", said.to_owned());
        self.advance(id, TaskState::Running, Kind::Changed, format!("you asked for a change on its page: {said}")).map_err(|e| format!("it can't be changed now: it's {}", e.from.word()))?;
        self.task_saved(id);
        if self.tell_agent(session, full) { Ok(()) } else { Err("its agent couldn't be reached".into()) }
    }

    pub(super) fn factory_paused(&mut self, paused: bool) {
        let running: Vec<(String, Option<SessionId>)> = self.tasks.values().filter(|t| t.state == TaskState::Running).map(|t| (t.id.clone(), t.session)).collect();
        if paused {
            for (id, session) in running {
                let open = session.and_then(|s| self.sessions.get(&s)).is_some_and(|l| l.agent.is_some() && l.state.turn_open());
                if open {
                    if let Some(agent) = session.and_then(|s| self.sessions.get(&s)).and_then(|l| l.agent.as_ref()) {
                        agent.interrupt();
                    }
                    self.note(&id, "tessel", PAUSED);
                    self.record(&id, Kind::Paused, "the factory paused: its agent was interrupted");
                }
            }
            return;
        }
        for (id, session) in running {
            let Some(s) = session else { continue };
            let last = self.tasks[&id].notes.last().filter(|n| n.by == "tessel").map(|n| n.text.clone());
            if self.sessions.get(&s).is_some_and(|l| l.state.turn_open()) || self.shooting.contains(&id) {
                continue;
            }
            if self.tasks[&id].building.is_some() && matches!(last.as_deref(), Some(WAITING) | Some(HELD)) {
                if last.as_deref() == Some(WAITING) {
                    let errored = self.errored(s);
                    self.swatch_turned(&id, s, errored);
                } else {
                    self.swatch_go(&id);
                }
                self.task_saved(&id);
                continue;
            }
            match last.as_deref() {
                Some(WAITING) => {}
                _ if self.sessions.get(&s).is_some_and(|l| l.agent.is_none()) || last.as_deref() == Some(PAUSED) => {
                    self.note(&id, "tessel", "resumed");
                    if self.tell_agent(s, "The factory was paused while you worked. Carry on with the task where you left off.".into()) {
                        self.record(&id, Kind::Resumed, "the factory resumed: its agent carries on");
                    } else {
                        self.hold(&id, FailureClass::Infra, "its agent couldn't carry on after the pause");
                    }
                }
                _ => {}
            }
            if last.as_deref() == Some(WAITING) && self.advance(&id, TaskState::Proving, Kind::Resumed, "the factory resumed: proving what its agent finished").is_ok() && !self.proving.contains(&s) {
                self.start_proof(s, false, false);
            }
            self.task_saved(&id);
        }
        self.recheck_waiting();
        self.dispatch();
        self.pump_land();
    }

    pub(super) fn task_proved(&mut self, session: SessionId, proof: &tessel_proto::proof::Proof) {
        let Some(id) = self.task_of(session) else { return };
        let mut t = self.tasks[&id].clone();
        t.land = Some(self.lands(&t));
        if t.state != TaskState::Proving {
            return;
        }
        if proof.skipped {
            self.wait_to_prove(&id, session);
            return;
        }
        let mut f = board::factory(std::path::Path::new(&t.repo));
        f.land.get_or_insert_with(|| board::parse_land(&self.settings.land));
        let unchanged = !proof.fingerprint.is_empty() && self.seen_heads.insert(id.clone(), proof.fingerprint.clone()).is_some_and(|h| h == proof.fingerprint);
        let seen = board::problems(proof);
        let shrinking = board::shrinking(&t.troubles, &seen);
        let closer = if seen.len() < t.troubles.len() { "fewer problems than before" } else { "the last problems are fixed" };
        let next = board::after_proof(&t, proof, &f, shrinking);
        {
            let t = self.tasks.get_mut(&id).unwrap();
            t.proof_cost_usd += proof.cost_usd;
            t.troubles = seen;
            t.risk = Some(board::risk(proof));
            t.changes = proof.changes.clone();
            t.shots = proof.shots.clone();
            t.tried = proof.tried.iter().filter(|x| t.accept.iter().any(|a| a.id == x.id)).cloned().collect();
        }
        self.share(&id, proof, &next);
        for v in proof.verify.iter().filter(|v| v.ok && v.output.starts_with(tessel_proto::proof::FLAKY)) {
            self.saw_flaky(&id, v.output.clone());
        }
        let word = crate::proof::verdict_word(proof);
        let problem = first_problem(proof).map(|p| format!(": {p}")).unwrap_or_default();
        self.record_fact(&id, Fact::new(Kind::Proof, format!("proved: {word}{problem}")).cost(proof.cost_usd).extra(serde_json::json!({"verdict": proof.verdict})));
        match next {
            Next::Fix(_) if unchanged && !self.tie_broken(&id) && self.tiebreak(&id, &format!("Its agent changed nothing and says the findings are wrong: {}", first_problem(proof).unwrap_or_else(|| word.clone()))) => {}
            Next::Fix(text) => {
                self.tasks.get_mut(&id).unwrap().attempts += 1;
                let said = format!("{word}: sent back to fix ({}){problem}", if board::more_rounds(t.attempts, &f, false) { format!("{} of {}", t.attempts + 1, f.fix_rounds.min(board::MOST_ROUNDS)) } else { format!("{}, {closer}", t.attempts + 1) });
                let fix = Fix { session, text, said };
                match (!proof.reviewers.is_empty() && self.mode() != "me").then(|| self.read_change(&id, session, proof, true)).flatten() {
                    Some(round) => {
                        self.fixing.retain(|r, _| self.reviewing.values().any(|x| x == r));
                        self.fixing.insert(round, fix);
                    }
                    None => self.send_to_fix(&id, fix),
                }
            }
            Next::Review(why) => {
                let (failure, why) = match why {
                    Some(w) if proof.verdict == tessel_proto::proof::Verdict::Failed => (Some(FailureClass::VerifyFailed), format!("It still fails its checks after {} tries: {}", t.attempts, first_problem(proof).unwrap_or(w))),
                    Some(w) if w == board::UNTESTED => (Some(FailureClass::EnvBlocked), w),
                    Some(w) => (Some(FailureClass::EnvBlocked), format!("It couldn't be checked: {w}")),
                    None => (None, word),
                };
                self.escalate(&id, failure, why);
            }
            Next::Land => {
                if board::untested(proof) {
                    self.note(&id, "tessel", board::UNTESTED);
                }
                self.final_review(&id, session, proof);
            }
        }
        self.task_saved(&id);
        self.dispatch();
        self.pump_land();
    }

    fn send_to_fix(&mut self, id: &str, fix: Fix) {
        let Fix { session, mut text, said } = fix;
        text.push_str(&self.found_early(id));
        self.note(id, "tessel", said.clone());
        if self.tell_agent(session, text.clone()) {
            let _ = self.advance(id, TaskState::Running, Kind::SentBack, said);
        } else if !self.retry_or(id, FailureClass::Infra, "couldn't send it back to its agent", Retry::Tell { session, text, at: TaskState::Proving, to: TaskState::Running }) {
            self.hold(id, FailureClass::Infra, "couldn't send it back to its agent");
        }
    }

    fn read_along(&mut self, id: &str, mut fix: Fix, result: Result<(board::Decision, f64, tessel_proto::TurnUsage), String>) {
        if let Ok((decision, cost, used)) = result {
            self.tasks.get_mut(id).unwrap().proof_cost_usd += cost;
            self.meter_task(id, "", &used);
            if let board::Decision::Change(why, change) = decision {
                self.note(id, "tessel", format!("{}{why}", board::ALSO));
                self.record_fact(id, Fact::new(Kind::Review, format!("the reviewer wants more than the checks found: {why}")).cost(cost));
                fix.text.push_str(&format!("\n\nThe final reviewer read it too. Fix this in the same go: {why}\n\n{change}"));
            }
        }
        self.send_to_fix(id, fix);
    }

    pub(super) fn escalate(&mut self, id: &str, failure: Option<FailureClass>, why: String) {
        let deadlock = matches!(failure, Some(FailureClass::VerifyFailed | FailureClass::JudgeVeto));
        if deadlock && self.mode() != "me" && !self.tie_broken(id) && self.tiebreak(id, &why) {
            return;
        }
        if gives_up(failure) && (self.stop_and_report(id, &why) || self.give_up(id, &why)) {
            return;
        }
        if self.hands_off() {
            self.set_aside(id, failure, why);
            return;
        }
        self.bring(id, Fact::new(Kind::Escalated, why).failed(failure));
    }

    fn give_up(&mut self, id: &str, why: &str) -> bool {
        let Some(t) = self.tasks.get(id).cloned() else { return false };
        let stopped = t.notes.iter().any(|n| n.by == "tessel" && n.text.starts_with(STOPPED));
        if !stopped || t.outcome.is_some() || (!t.changes.is_empty() && !self.commands_fail(id)) {
            return false;
        }
        let why = lower_first(why.trim().trim_end_matches('.'));
        if let Some(task) = self.tasks.get_mut(id) {
            task.outcome = Some(tessel_proto::task::Outcome { kind: "no_root_cause".into(), why: why.clone(), confirmed: true });
        }
        self.report_back(id, &format!("NO ROOT CAUSE: {why}"));
        self.drop_task(id, Fact::new(Kind::SetAside, format!("no root cause found: {why}")));
        true
    }

    fn stop_and_report(&mut self, id: &str, why: &str) -> bool {
        let Some(t) = self.tasks.get(id).cloned() else { return false };
        if t.outcome.is_some() || t.notes.iter().any(|n| n.text.starts_with(STOPPED)) {
            return false;
        }
        let Some(session) = t.session.filter(|s| self.sessions.contains_key(s)) else { return false };
        if !crate::machine::legal(t.state, TaskState::Running) {
            return false;
        }
        let why = lower_first(why.trim().trim_end_matches('.'));
        self.stop_swatches(id);
        self.land_queue.retain(|x| x != id);
        if self.landing.as_deref() == Some(id) {
            self.landing = None;
        }
        let told = self.tell_agent(
            session,
            format!(
                "Stop changing code: after these attempts it still doesn't pass ({why}). Don't add more commits. Report what you found with tessel_task op outcome:\n\
- kind no_root_cause if you never found the cause: what you suspect, the evidence for and against, and what you would measure next.\n\
- kind partial if part of it is done and works on its own: what's done and what's left. Revert anything else first.\n\
- kind blocked if something only the person can give is missing even after you built the closest thing yourself (a local copy of the service, its dependencies and its cluster, your own test accounts and secrets): start with one line `Needed: ` saying exactly what to give you, then what you built and why it wasn't enough.\n\
- kind cant_reproduce or already_done if one of those is what you found.\n\
Then stop."
            ),
        );
        if !told {
            return false;
        }
        self.note(id, "tessel", format!("{STOPPED}{why}"));
        let _ = self.advance(id, TaskState::Running, Kind::SentBack, format!("{STOPPED}{why}"));
        true
    }

    fn ship_anyway(&mut self, id: &str, why: &str) -> bool {
        let Some(t) = self.tasks.get(id).cloned() else { return false };
        if t.pr.is_some() || drafted(&t).is_some() || t.changes.is_empty() || !t.session.is_some_and(|s| self.sessions.contains_key(&s)) {
            return false;
        }
        let why = lower_first(why.trim().trim_end_matches('.'));
        self.stop_swatches(id);
        self.note(id, "tessel", format!("{DRAFTED}{why}"));
        self.report_back(id, &format!("shipped as a draft pull request, with what's still open: {why}"));
        if let Some(task) = self.tasks.get_mut(id) {
            task.ask = None;
        }
        if t.state != TaskState::Landing && self.advance(id, TaskState::Landing, Kind::Landing, format!("{DRAFTED}{why}")).is_err() {
            return false;
        }
        if !self.land_queue.contains(&id.to_owned()) {
            self.land_queue.push_back(id.to_owned());
        }
        self.pump_land();
        true
    }

    fn pr_ready(&mut self, id: &str, why: &str) {
        self.note(id, "tessel", why.to_owned());
        if let Some(task) = self.tasks.get_mut(id) {
            task.ask = None;
        }
        let _ = self.advance_fact(id, TaskState::Landed, Fact::new(Kind::OpenedPr, why.to_owned()));
        if let Some(p) = self.tasks.get(id).and_then(|t| t.parent.clone()) {
            self.parent_progress(&p);
        }
    }

    fn check_outcome(&mut self, id: &str, session: SessionId) {
        let Some(t) = self.tasks.get(id).cloned() else { return };
        let Some(o) = t.outcome.clone() else { return };
        let Some(ws) = self.sessions.get(&session).map(|l| std::path::PathBuf::from(&l.state.meta.cwd)) else { return };
        self.record(id, Kind::Reviewing, format!("checking that it's really {}", tessel_proto::task::outcome_word(&o.kind)));
        let (tx, backend, model, task) = (self.tx.clone(), self.backend.clone(), self.settings.role("review"), id.to_owned());
        let lean = self.settings.lean_for("review");
        tokio::spawn(async move {
            let diff = crate::proof::change(&ws).await.map(|c| c.diff).unwrap_or_default();
            let changes = crate::proof::file_stats(&diff);
            let mut job = tessel_agent::backend::Job::review(board::knowing(&board::machines(std::path::Path::new(&t.repo)), &board::outcome_prompt(&t, &o.kind, &o.why, &diff)), ws, &model);
            job.system = "You check claims agents make about their work. Believe only what the code and the evidence show.".into();
            job.lean = lean;
            let result = backend
                .job(job)
                .await
                .map(|r| {
                    let (true_, why, next) = board::read_checked(&r.text);
                    board::Checked { true_, why, next, changes, cost: r.cost_usd, usage: r.usage }
                })
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(HubMsg::OutcomeChecked { task, result });
        });
    }

    pub(super) fn outcome_checked(&mut self, id: String, result: Result<board::Checked, String>) {
        let Some(t) = self.tasks.get(&id).cloned() else { return };
        if t.state != TaskState::Proving {
            return;
        }
        let Some(o) = t.outcome.clone() else { return };
        let word = tessel_proto::task::outcome_word(&o.kind);
        let session = t.session;
        let checked = match result {
            Ok(c) => c,
            Err(e) => {
                self.note(&id, "tessel", format!("couldn't check what its agent reports ({e}): proving it as it is"));
                if let Some(task) = self.tasks.get_mut(&id) {
                    task.outcome = None;
                }
                if let Some(s) = session {
                    self.start_proof(s, false, false);
                }
                return;
            }
        };
        self.tasks.get_mut(&id).unwrap().proof_cost_usd += checked.cost;
        self.meter_task(&id, "", &checked.usage);
        if !checked.true_ {
            let doubts = t.notes.iter().filter(|n| n.text.starts_with(DOUBTED)).count();
            let said = format!("{DOUBTED}'s {word} yet: {}", checked.why);
            self.note(&id, "tessel", said.clone());
            if let Some(task) = self.tasks.get_mut(&id) {
                task.outcome = None;
            }
            let stopped = t.notes.iter().any(|n| n.text.starts_with(STOPPED));
            let told = doubts < 2
                && session.is_some_and(|s| {
                    self.tell_agent(s, format!("A check doesn't believe it's {word} yet: {}\n\nTry this: {}\n\nIf it's still true after that, report it again with the evidence; otherwise finish the task.", checked.why, checked.next))
                });
            if told {
                let _ = self.advance(&id, TaskState::Running, Kind::SentBack, said);
            } else if stopped && t.changes.is_empty() {
                if let Some(task) = self.tasks.get_mut(&id) {
                    task.outcome = Some(tessel_proto::task::Outcome { kind: "no_root_cause".into(), why: format!("{} (the check still doubts it: {})", o.why, checked.why), confirmed: true });
                }
                self.report_back(&id, &format!("NO ROOT CAUSE: {}", o.why));
                self.drop_task(&id, Fact::new(Kind::SetAside, format!("no root cause found: {}", o.why)));
            } else if let Some(s) = session {
                self.start_proof(s, false, false);
            }
            self.task_saved(&id);
            return;
        }
        if let Some(task) = self.tasks.get_mut(&id) {
            task.outcome = Some(tessel_proto::task::Outcome { confirmed: true, ..o.clone() });
            if !checked.changes.is_empty() {
                task.changes = checked.changes.clone();
            }
        }
        if let Some(s) = session.filter(|_| o.kind == "already_done" && !self.tasks[&id].changes.is_empty()) {
            if let Some(task) = self.tasks.get_mut(&id) {
                task.outcome = None;
            }
            self.note(&id, "tessel", "it's done, and its own work isn't on main yet: proving it to land it");
            self.start_proof(s, false, false);
            self.task_saved(&id);
            return;
        }
        let said = format!("checked: it is {}. {}", word.to_lowercase(), if checked.why.is_empty() { o.why.clone() } else { checked.why.clone() });
        self.note(&id, "tessel", said.clone());
        self.record(&id, Kind::Review, said.clone());
        let shipped = o.kind == "partial" && !checked.changes.is_empty() && self.ship_anyway(&id, &format!("{word}: {}", o.why));
        if !shipped {
            self.report_back(&id, &format!("{word}: {}", o.why));
            match o.kind.as_str() {
                "blocked" | "partial" => {
                    if let Some(task) = self.tasks.get_mut(&id) {
                        task.ask = Some(if checked.why.trim().is_empty() { o.why.clone() } else { format!("{}\n\n{}", checked.why.trim(), o.why.trim()) });
                    }
                    let _ = self.advance(&id, TaskState::Review, Kind::Held, said);
                }
                _ => self.drop_task(&id, Fact::new(Kind::SetAside, said)),
            }
        }
        self.task_saved(&id);
        self.dispatch();
    }

    pub(super) fn report_back(&mut self, id: &str, text: &str) {
        self.github_says(id, text.to_owned());
        self.slack_hears(id, text.to_owned());
        let Some(t) = self.tasks.get(id).cloned() else { return };
        let all = foreman::current(&self.cfg.paths.home);
        let filed = t.filed_by.or_else(|| t.parent.as_ref().and_then(|p| self.tasks.get(p)).and_then(|p| p.filed_by)).filter(|s| self.is_foreman(*s));
        let group: Vec<String> = self.settings.groups.iter().find(|g| g.repos.contains(&t.repo)).map(|g| g.repos.clone()).unwrap_or_else(|| vec![t.repo.clone()]);
        let text = format!("Report from task {} ({}): {text}\n\nIf there's follow-up work worth doing, file it; otherwise just note it in one line.", t.id, t.title);
        match filed.filter(|s| self.sessions.contains_key(s)).or_else(|| group.iter().find_map(|r| all.get(r).copied())).filter(|s| self.sessions.contains_key(s)) {
            Some(s) => {
                self.dm_owes(s);
                let _ = self.send_user(s, Uuid::new_v4(), text, Vec::new());
            }
            None if t.parent.is_some() && board::factory(std::path::Path::new(&t.repo)).decides_itself => {
                let _ = self.foreman(t.repo.clone(), text);
            }
            None => {}
        }
    }

    fn commands_fail(&self, id: &str) -> bool {
        self.tasks.get(id).and_then(|t| t.session).and_then(|s| self.sessions.get(&s)).and_then(|l| l.state.proof.as_ref()).is_some_and(|p| p.verify.iter().any(|v| !v.ok))
    }

    fn asks_as(&self, t: &Task) -> String {
        let f = board::factory(std::path::Path::new(&t.repo));
        if f.decides_itself && !board::theirs_to_land(&f, t.risk) { "full".into() } else { self.settings.autonomy.clone() }
    }

    fn tie_broken(&self, id: &str) -> bool {
        self.tasks.get(id).is_some_and(|t| t.notes.iter().any(|n| n.by == "tessel" && n.text.starts_with(TIE)))
    }

    fn stop_checking(&mut self, id: &str, session: SessionId) {
        self.proof_floor.insert(session, now_ms() + 1);
        self.cancel_proof(session);
        self.reviewing.remove(id);
        self.retries.remove(id);
    }

    fn review_begins(&mut self, id: &str) -> Uuid {
        let round = Uuid::new_v4();
        self.reviewing.insert(id.to_owned(), round);
        round
    }

    pub(super) fn tiebreak(&mut self, id: &str, why: &str) -> bool {
        let Some(t) = self.tasks.get(id).cloned() else { return false };
        let Some(session) = t.session.filter(|s| self.sessions.contains_key(s)) else { return false };
        let ws = std::path::PathBuf::from(&self.sessions[&session].state.meta.cwd);
        let report = self.sessions[&session].state.proof.as_ref().map(|p| p.report()).unwrap_or_default();
        let shots = self.task_shots(session, self.sessions[&session].state.proof.as_ref());
        let mut bar = board::bar(&self.cfg.paths.home, std::path::Path::new(&t.repo), &ws, &shots);
        bar.trail = board::trail(self.sessions[&session].state.items(), 80);
        let dirs = self.shot_dirs(session, &shots);
        if t.state != TaskState::Proving && self.advance(id, TaskState::Proving, Kind::Reviewing, format!("{TIE}: {}", lower_first(why))).is_err() {
            return false;
        }
        let f = board::factory(std::path::Path::new(&t.repo));
        if let Some(task) = self.tasks.get_mut(id) {
            task.attempts = f.fix_rounds.min(board::MOST_ROUNDS).saturating_sub(1);
            task.ask = None;
        }
        self.note(id, "tessel", format!("{TIE}: {}", lower_first(why)));
        self.record(id, Kind::Reviewing, format!("{TIE}: {}", lower_first(why)));
        let deadlock = if self.commands_fail(id) { format!("{why} Its check commands fail, so it can't land until they pass: find why from their output and the code, and say exactly what to change.") } else { why.to_owned() };
        let (tx, backend, model, task, autonomy, bother) = (self.tx.clone(), self.backend.clone(), self.settings.role("tough"), id.to_owned(), self.asks_as(&t), self.settings.bother.clone());
        let lean = self.settings.lean_for("review");
        let round = self.review_begins(id);
        tokio::spawn(async move {
            let diff = crate::proof::change(&ws).await.map(|c| c.diff).unwrap_or_default();
            let diff = if lean.is_some() { board::lean_diff(&diff) } else { diff };
            let mut job = tessel_agent::backend::Job::review(board::knowing(&board::machines(std::path::Path::new(&t.repo)), &board::tiebreak_prompt(&t, &report, &diff, &autonomy, &bother, &deadlock, &bar)), ws, &model);
            job.system = "You settle disagreements about finished work, for a person who trusts you to. Be decisive and brief.".into();
            job.lean = lean;
            job.dirs = dirs;
            let result = backend.job(job).await.map_err(|e| format!("{e:#}")).and_then(|r| board::decided(&r.text).map(|d| (d, r.cost_usd, r.usage)));
            let _ = tx.send(HubMsg::Reviewed { task, round, result });
        });
        true
    }

    fn bring(&mut self, id: &str, fact: Fact) {
        self.stop_swatches(id);
        let why = fact.text().to_owned();
        if let Some(t) = self.tasks.get_mut(id) {
            t.ask = Some(why.clone());
        }
        self.note(id, "tessel", why);
        let _ = self.advance_fact(id, TaskState::Review, fact);
    }

    pub(super) fn final_review(&mut self, id: &str, session: SessionId, proof: &tessel_proto::proof::Proof) {
        if self.mode() == "me" {
            self.escalate(id, None, "Done and checked. You review finished work yourself (Factory settings).".into());
            return;
        }
        if !self.sessions.contains_key(&session) {
            self.escalate(id, Some(FailureClass::EnvBlocked), "Its workspace is gone.".into());
            return;
        }
        self.note(id, "tessel", IN_REVIEW);
        self.read_change(id, session, proof, false);
    }

    fn read_change(&mut self, id: &str, session: SessionId, proof: &tessel_proto::proof::Proof, along: bool) -> Option<Uuid> {
        let t = self.tasks.get(id).cloned()?;
        let ws = self.sessions.get(&session).map(|l| std::path::PathBuf::from(&l.state.meta.cwd))?;
        self.record(id, Kind::Reviewing, if along { "the final reviewer reads it too, before it goes back" } else { "in final review" });
        let (tx, backend, model, report, task, autonomy, bother) = (self.tx.clone(), self.backend.clone(), self.settings.role("review"), format!("{}{}", if along { board::ALONG } else { "" }, proof.report()), id.to_owned(), self.asks_as(&t), self.settings.bother.clone());
        let shots = self.task_shots(session, Some(proof));
        let mut bar = board::bar(&self.cfg.paths.home, std::path::Path::new(&t.repo), &ws, &shots);
        bar.trail = self.sessions.get(&session).map(|l| board::trail(l.state.items(), 80)).unwrap_or_default();
        let dirs = self.shot_dirs(session, &shots);
        let lean = self.settings.lean_for("review");
        let round = self.review_begins(id);
        let settled = crate::proof::settled_at(&self.cfg.paths.home, id);
        tokio::spawn(async move {
            let mut diff = crate::proof::change(&ws).await.map(|c| c.diff).unwrap_or_default();
            let mut report = report;
            if let Some(files) = crate::proof::since_approved(&settled, &diff) {
                report.push_str(&board::only_merged(&files));
                diff = crate::proof::only_files(&diff, &files);
            }
            let diff = if lean.is_some() { board::lean_diff(&diff) } else { diff };
            let mut job = tessel_agent::backend::Job::review(board::knowing(&board::machines(std::path::Path::new(&t.repo)), &board::final_review_prompt(&t, &report, &diff, &autonomy, &bother, &bar)), ws, &model);
            job.system = "You decide whether finished work lands, for a person who trusts you to hold it to their bar. Be skeptical, specific and brief.".into();
            job.lean = lean;
            job.dirs = dirs;
            let result = backend.job(job).await.map_err(|e| format!("{e:#}")).and_then(|r| board::decided(&r.text).map(|d| (d, r.cost_usd, r.usage)));
            let _ = tx.send(HubMsg::Reviewed { task, round, result });
        });
        Some(round)
    }

    pub(super) fn task_shots(&self, session: SessionId, proof: Option<&tessel_proto::proof::Proof>) -> Vec<String> {
        let mut theirs: Vec<std::path::PathBuf> = std::fs::read_dir(self.agent_shots(session))
            .map(|d| d.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png"))).collect())
            .unwrap_or_default();
        theirs.sort_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
        let skip = theirs.len().saturating_sub(8);
        let mut all: Vec<String> = theirs.into_iter().skip(skip).map(|p| p.to_string_lossy().into_owned()).collect();
        all.extend(proof.map(|p| p.shots.clone()).unwrap_or_default());
        all
    }

    fn shot_dirs(&self, session: SessionId, shots: &[String]) -> Vec<std::path::PathBuf> {
        let mut dirs: Vec<std::path::PathBuf> = shots.iter().filter_map(|s| std::path::Path::new(s).parent().map(std::path::Path::to_path_buf)).collect();
        dirs.push(self.cfg.paths.home.join("shots").join(session.to_string()));
        dirs.sort();
        dirs.dedup();
        dirs.retain(|d| d.is_dir());
        dirs
    }

    pub(super) fn task_reviewed(&mut self, id: String, round: Uuid, result: Result<(board::Decision, f64, tessel_proto::TurnUsage), String>) {
        if self.reviewing.get(&id) != Some(&round) {
            return;
        }
        self.reviewing.remove(&id);
        let Some(mut t) = self.tasks.get(&id).cloned() else { return };
        t.land = Some(self.lands(&t));
        let fix = self.fixing.remove(&round);
        if t.state != TaskState::Proving {
            return;
        }
        if let Some(fix) = fix {
            self.read_along(&id, fix, result);
            self.task_saved(&id);
            self.dispatch();
            return;
        }
        let mut f = board::factory(std::path::Path::new(&t.repo));
        f.land.get_or_insert_with(|| board::parse_land(&self.settings.land));
        let tie = t.notes.iter().rev().find(|n| n.by == "tessel").is_some_and(|n| n.text.starts_with(TIE));
        let risky = board::theirs_to_land(&f, t.risk);
        let later = risky && self.mode() != "me" && board::merged_by_someone_later(&t, &f);
        let theirs = risky && !later && matches!(self.mode(), "me" | "agent" | "ui");
        match result {
            Err(e) => {
                let why = format!("The final review couldn't finish: {e}");
                let retried = t.session.is_some_and(|s| self.retry_or(&id, FailureClass::ProviderTransient, &why, Retry::Review(s)));
                if !retried {
                    self.escalate(&id, Some(FailureClass::ProviderTransient), why);
                }
            }
            Ok((decision, cost, used)) => {
                self.tasks.get_mut(&id).unwrap().proof_cost_usd += cost;
                self.meter_task(&id, "", &used);
                let said = match &decision {
                    board::Decision::Land(why) => format!("the reviewer would land it: {why}"),
                    board::Decision::Change(why, _) => format!("the reviewer wants a change: {why}"),
                    board::Decision::Ask { why, .. } => format!("the reviewer has a question: {why}"),
                };
                self.record_fact(&id, Fact::new(Kind::Review, said).cost(cost));
                let decision = match decision {
                    board::Decision::Land(why) if self.commands_fail(&id) => board::Decision::Change(why, "Make the failing check commands pass.".into()),
                    board::Decision::Ask { why, visual, .. } if (self.asks_as(&t) == "full" || (self.mode() == "ui" && !visual)) && self.commands_fail(&id) => board::Decision::Change(why, "Decide this yourself, the most proven way, and make the failing check commands pass.".into()),
                    d => d,
                };
                match decision {
                    board::Decision::Land(why) if theirs => {
                        self.tasks.get_mut(&id).unwrap().review = Some(why.clone());
                        self.escalate(&id, None, format!("It touches risky code (auth, secrets, migrations or infra), so it's yours to merge. The reviewer says: {why}"));
                    }
                    board::Decision::Land(why) => {
                        if later {
                            self.note(&id, "tessel", RISKY_LATER);
                        }
                        self.approve(&id, why);
                    }
                    board::Decision::Ask { why, .. } if f.decides_itself && !theirs && !t.changes.is_empty() => {
                        self.note(&id, "decided", format!("Merged with this still open: {why}"));
                        self.approve(&id, why);
                    }
                    board::Decision::Ask { why, visual, .. } if self.mode() == "full" || (self.mode() == "ui" && !visual) => self.approve(&id, why),
                    board::Decision::Change(why, change) if (board::review_rounds(&t) < f.review_rounds || tie) && t.session.is_some_and(|s| self.sessions.contains_key(&s)) => {
                        let session = t.session.unwrap();
                        let task = self.tasks.get_mut(&id).unwrap();
                        task.review = Some(why.clone());
                        if tie {
                            task.attempts += 1;
                        }
                        self.note(&id, "tessel", format!("{}{why}", board::SENT_BACK));
                        if self.tell_agent(session, format!("The final review sent this back: {why}\n\nChange: {change}\n\nMake the change, commit, then stop: it's checked again.")) {
                            let _ = self.advance(&id, TaskState::Running, Kind::SentBack, format!("sent back by the reviewer: {why}"));
                        } else {
                            self.escalate(&id, Some(FailureClass::Infra), why);
                        }
                    }
                    board::Decision::Change(why, change) if f.decides_itself && !theirs && self.tie_broken(&id) && !self.commands_fail(&id) && !t.changes.is_empty() => self.approve_with_rest(&id, &why, &change),
                    board::Decision::Change(why, _) => self.escalate(&id, Some(FailureClass::JudgeVeto), format!("The reviewer still wants changes after {}: {why}", match board::review_rounds(&t) { 1 => "1 round".to_owned(), n => format!("{n} rounds") })),
                    board::Decision::Ask { why, options, visual } => self.ask_with(&id, why, options, visual),
                }
            }
        }
        self.task_saved(&id);
        self.dispatch();
        self.pump_land();
    }

    pub(super) fn land_step(&mut self, id: String, step: crate::land::Step) {
        use crate::land::Step;
        if self.landing.as_deref() == Some(id.as_str()) {
            self.landing_at = now_ms();
            self.landing_checks = matches!(step, Step::Checking);
        }
        if let Step::Flaky(text) = step {
            self.saw_flaky(&id, text);
            self.task_saved(&id);
        }
    }

    pub(super) fn saw_flaky(&mut self, id: &str, text: String) {
        if self.tasks.get(id).is_none_or(|t| t.notes.iter().any(|n| n.by == "tessel" && n.text == text)) {
            return;
        }
        self.note(id, "tessel", text.clone());
        self.file_flaky(id, &text);
    }

    pub(super) fn file_flaky(&mut self, id: &str, text: &str) {
        let Some(t) = self.tasks.get(id).filter(|_| !crate::workers::is_worker(&self.cfg.paths.home)).cloned() else { return };
        let how = text.rsplit(": ").next().unwrap_or_default();
        for (at, tests) in crate::surely::named(text).into_iter().take(MOST_FLAKY) {
            let title = format!("{UNFLAKE}{}", crate::surely::short(&at));
            if t.title.starts_with(UNFLAKE) || self.tasks.values().any(|x| x.repo == t.repo && x.title == title && x.state != TaskState::Landed) {
                continue;
            }
            let ready = t.parent.is_some() || board::factory(std::path::Path::new(&t.repo)).decides_itself;
            let spec = format!("While “{}” was checked, this {how}, so it wasn't held against that work:\n\n{}\n\nFind out why. Run it many times, alone and with the tests around it, on a busy machine too, until you've seen it fail. Then fix the cause: when the product is what's unreliable, fix the product; when the test is, make it wait for what it really needs. Never skip it, add retries, or only raise a timeout. Done when it passes 20 times in a row, and you've said what the cause was.\n\nParts: this test", t.title, tests.iter().map(|x| format!("- {x}")).collect::<Vec<_>>().join("\n"));
            if let Ok(Response::Task { task: made }) = self.task_create(t.repo.clone(), title, spec, Vec::new(), t.parent.clone(), ready, None, false, Vec::new()) {
                if let Some(m) = self.tasks.get_mut(&made.id) {
                    m.land = t.land.clone().filter(|l| l.starts_with("branch:"));
                }
                self.task_saved(&made.id);
            }
        }
    }

    fn approve_with_rest(&mut self, id: &str, why: &str, change: &str) {
        let Some(t) = self.tasks.get(id).cloned() else { return };
        let left = lower_first(why.trim().trim_end_matches('.'));
        if !t.title.starts_with(FINISHING) {
            let spec = format!("“{}” landed with its checks passing and this still open:\n\n{}\n\nWhat to change: {}\n\nChange only that.", t.title, why.trim(), change.trim());
            if let Ok(Response::Task { task: made }) = self.task_create(t.repo.clone(), format!("{FINISHING}{}", t.title), spec, vec![id.to_owned()], t.parent.clone(), true, None, false, Vec::new()) {
                self.approve(id, format!("its checks pass; what's left is its own task ({}): {left}", made.id));
                return;
            }
        }
        self.approve(id, format!("its checks pass; still open: {left}"));
    }

    fn approve(&mut self, id: &str, why: String) {
        self.tasks.get_mut(id).unwrap().review = Some(why.clone());
        self.note(id, "tessel", format!("{}{why}", board::APPROVED));
        if self.advance(id, TaskState::Landing, Kind::Approved, format!("{}{why}", board::APPROVED)).is_ok() {
            self.approved_now.insert(id.to_owned());
            self.land_queue.push_back(id.to_owned());
        }
    }

    pub(super) fn task_place(&self, id: &str) -> Option<(SessionId, std::path::PathBuf, std::path::PathBuf)> {
        let s = self.tasks.get(id)?.session?;
        let live = self.sessions.get(&s)?;
        let ws = std::path::PathBuf::from(&live.state.meta.cwd);
        let root = live.state.meta.worktree.as_ref().map_or_else(|| ws.clone(), |w| std::path::PathBuf::from(&w.repo));
        Some((s, ws, root))
    }

    fn ask_with(&mut self, id: &str, why: String, options: Vec<(String, String)>, visual: bool) {
        let options: Vec<TaskOption> = options.into_iter().map(|(label, what)| TaskOption { label, what, ..Default::default() }).collect();
        let offers = matches!(self.mode(), "agent" | "ui" | "custom");
        let place = self.task_place(id).filter(|(_, ws, _)| ws.is_dir());
        let base = place
            .as_ref()
            .filter(|(_, _, root)| visual && offers && !options.is_empty() && !crate::rules::config(root).look.is_empty())
            .and_then(|(_, ws, _)| board::git(ws, &["rev-parse", "HEAD"]));
        let Some(base) = base else {
            self.bring(id, Fact::new(Kind::Asked, why));
            if offers && let Some(t) = self.tasks.get_mut(id) {
                t.options = options;
            }
            return;
        };
        board::save_swatch(&self.cfg.paths.home, id, &board::Swatch { base, why });
        let n = options.len();
        let t = self.tasks.get_mut(id).unwrap();
        t.options = options;
        t.building = Some(0);
        let said = format!("the reviewer has a question: trying its {n} options so you can see them");
        self.note(id, "tessel", said.clone());
        if self.advance(id, TaskState::Running, Kind::Options, said).is_ok() {
            self.swatch_go(id);
        }
    }

    fn swatch_go(&mut self, id: &str) {
        let Some(t) = self.tasks.get(id).cloned() else { return };
        let (Some(i), Some(s)) = (t.building, t.session) else { return };
        let (Some(o), Some(sw)) = (t.options.get(i).cloned(), board::load_swatch(&self.cfg.paths.home, id)) else {
            self.swatch_done(id);
            return;
        };
        if self.settings.paused {
            if t.notes.last().is_none_or(|n| n.text != HELD) {
                self.note(id, "tessel", HELD);
            }
            return;
        }
        self.note(id, "tessel", format!("trying option {}: {}", i + 1, o.label));
        if !self.tell_agent(s, board::option_prompt(&sw.base, &o.label, &o.what)) {
            self.note(id, "tessel", "its agent couldn't try the options");
            self.swatch_done(id);
        }
    }

    fn swatch_turned(&mut self, id: &str, session: SessionId, errored: bool) {
        let Some(i) = self.tasks.get(id).and_then(|t| t.building) else { return };
        let base = board::load_swatch(&self.cfg.paths.home, id).map(|s| s.base);
        let place = self.task_place(id);
        let head = place.as_ref().and_then(|(_, ws, _)| board::git(ws, &["rev-parse", "HEAD"]));
        let failed = if errored {
            Some("the agent stopped with an error")
        } else if head.is_none() || head == base {
            Some("nothing was committed")
        } else {
            None
        };
        if let Some(why) = failed {
            self.note(id, "tessel", format!("option {} didn't work out: {why}", i + 1));
            self.swatch_next(id);
            return;
        }
        let (Some((_, ws, root)), Some(sha)) = (place, head) else { return };
        if let Some(o) = self.tasks.get_mut(id).and_then(|t| t.options.get_mut(i)) {
            o.sha = Some(sha);
        }
        self.shooting.insert(id.to_owned());
        let home = self.cfg.paths.home.clone();
        let dir = home.join("shots").join(session.to_string()).join(format!("option-{i}"));
        let (tx, task) = (self.tx.clone(), id.to_owned());
        tokio::spawn(async move {
            let result = crate::proof::shoot(&home, &ws, &root, &dir).await.map(|shots| shots.iter().map(|p| p.to_string_lossy().into_owned()).collect());
            let _ = tx.send(HubMsg::Swatch { task, index: i, result });
        });
    }

    pub(super) fn swatch_shot(&mut self, id: String, index: usize, result: Result<Vec<String>, String>) {
        self.shooting.remove(&id);
        if self.tasks.get(&id).is_none_or(|t| t.building != Some(index) || t.state != TaskState::Running) {
            return;
        }
        match result {
            Ok(shots) => {
                if let Some(o) = self.tasks.get_mut(&id).and_then(|t| t.options.get_mut(index)) {
                    o.shots = shots;
                }
            }
            Err(e) => self.note(&id, "tessel", format!("option {} has no screenshots: {e}", index + 1)),
        }
        self.swatch_next(&id);
        self.task_saved(&id);
        self.dispatch();
    }

    fn swatch_next(&mut self, id: &str) {
        let Some(t) = self.tasks.get_mut(id) else { return };
        let next = t.building.map_or(0, |i| i + 1);
        if next >= t.options.len() {
            self.swatch_done(id);
            return;
        }
        t.building = Some(next);
        self.swatch_go(id);
    }

    pub(super) fn swatch_done(&mut self, id: &str) {
        let home = self.cfg.paths.home.clone();
        let sw = board::load_swatch(&home, id);
        if let (Some(sw), Some((_, ws, _))) = (&sw, self.task_place(id)) {
            board::git(&ws, &["reset", "--hard", &sw.base]);
        }
        board::forget_swatch(&home, id);
        self.shooting.remove(id);
        if let Some(t) = self.tasks.get_mut(id) {
            t.building = None;
        }
        let why = sw.map(|s| s.why).unwrap_or_else(|| "The reviewer has a question.".into());
        let options = self.tasks.get(id).map(|t| t.options.clone()).unwrap_or_default();
        self.bring(id, Fact::new(Kind::Asked, why));
        if let Some(t) = self.tasks.get_mut(id).filter(|t| t.state == TaskState::Review) {
            t.options = options;
        }
    }

    fn stop_swatches(&mut self, id: &str) {
        let Some(t) = self.tasks.get_mut(id) else { return };
        t.options.clear();
        if t.building.take().is_none() {
            return;
        }
        let home = self.cfg.paths.home.clone();
        let quiet = !self.shooting.remove(id) && self.task_place(id).is_some_and(|(s, _, _)| self.sessions.get(&s).is_some_and(|l| !l.state.turn_open()));
        if quiet
            && let (Some(sw), Some((_, ws, _))) = (board::load_swatch(&home, id), self.task_place(id))
        {
            board::git(&ws, &["reset", "--hard", &sw.base]);
        }
        board::forget_swatch(&home, id);
    }

    pub(super) fn pump_land(&mut self) {
        if self.landing.is_some() || self.settings.paused {
            return;
        }
        while let Some(id) = self.land_queue.pop_front() {
            let Some(t) = self.tasks.get(&id).filter(|t| t.state == TaskState::Landing).cloned() else { continue };
            let Some(ws) = t.session.and_then(|s| self.sessions.get(&s)).map(|l| l.state.meta.cwd.clone()) else {
                self.hold(&id, FailureClass::EnvBlocked, "its workspace is gone, so there's nothing to merge");
                continue;
            };
            if let Some(on) = &t.stands {
                self.hold(&id, FailureClass::EnvBlocked, format!("it can't merge before it sits on the final version of “{}”", on.title));
                continue;
            }
            let root = std::path::PathBuf::from(&t.repo);
            let (pr, issue) = (t.pr.clone(), t.issue.clone());
            let concerns = drafted(&t);
            let mut proof = t.session.and_then(|s| self.sessions.get(&s)).and_then(|l| l.state.proof.clone());
            let settled = crate::proof::settled_at(&self.cfg.paths.home, &id);
            let shots = t.session.map(|s| self.task_shots(s, proof.as_ref())).unwrap_or_default();
            let web = crate::ship::web_url(&t.repo);
            let rounds = board::review_rounds(&t);
            let format = crate::evidence::format_for(&root, &self.settings.pr_format);
            let verify = crate::rules::at_landing(&root, std::path::Path::new(&ws)).verify;
            let mode = match board::parse_land(&self.lands(&t)) {
                board::Land::PullRequest if board::git(&root, &["remote"]).is_some_and(|r| r.is_empty()) => {
                    if concerns.is_none() && self.finishes(&t) == "merge" { board::Land::Main } else { board::Land::Keep }
                }
                mode => mode,
            };
            self.landing = Some(id.clone());
            self.landing_at = now_ms();
            self.landing_checks = false;
            let since = self.relanding.remove(&id).then(|| self.state_since.get(&id).copied().unwrap_or(t.updated_ms));
            let first = self.approved_now.remove(&id);
            let proved = t.session.and_then(|s| self.sessions.get(&s)).and_then(|l| l.state.proof.as_ref()).map(|p| p.fingerprint.clone()).filter(|f| first && !f.is_empty());
            let checked = proof.as_ref().filter(|p| p.lab.is_none() && !p.fingerprint.is_empty() && p.verify.iter().all(|v| v.ok)).map(|p| (p.fingerprint.clone(), p.verify.iter().filter(|v| v.rule.is_none()).map(|v| v.command.clone()).collect::<Vec<String>>()));
            let (tx, backend, helpers) = (self.tx.clone(), self.backend.clone(), self.helpers());
            let job = tokio::spawn(async move {
                let ws = std::path::Path::new(&ws);
                let change = crate::proof::change(ws).await.ok();
                let now = change.as_ref().map(crate::proof::Change::fingerprint);
                if let Some(p) = proof.as_mut().filter(|_| concerns.is_none()) {
                    p.verify.append(&mut p.later);
                }
                let as_pr = mode == board::Land::PullRequest || (concerns.is_some() && mode != board::Land::Keep);
                let evidence = match &web {
                    Some(web) if as_pr => {
                        let placed = crate::evidence::publish(&root, web, &id, &shots).await;
                        Some(crate::evidence::body(&format, &t, proof.as_ref(), &placed, rounds))
                    }
                    None if as_pr => Some(crate::evidence::body(&format, &t, proof.as_ref(), &[], rounds)),
                    _ => None,
                };
                if since.is_none()
                    && let Some(proved) = proved
                    && now.as_deref() != Some(proved.as_str())
                {
                    let _ = tx.send(HubMsg::Landed { task: id, result: Err(crate::land::Stuck::Changed) });
                    return;
                }
                let mut prs: Vec<String> = Vec::new();
                for a in t.also.iter() {
                    let Some(aws) = a.ws.as_deref().map(std::path::Path::new) else { continue };
                    let aroot = std::path::PathBuf::from(&a.repo);
                    let averify = crate::rules::at_landing(&aroot, aws).verify;
                    let folder = aroot.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
                    match crate::land::land(backend.clone(), aws, &aroot, &t.title, &averify, mode.clone(), a.pr.as_deref(), None, concerns.as_deref(), evidence.as_deref()).await {
                        Ok(crate::land::Landed::Opened { url, .. }) => {
                            prs.push(url.clone());
                            let _ = tx.send(HubMsg::AlsoLanded { task: id.clone(), repo: a.repo.clone(), pr: url });
                        }
                        Ok(_) | Err(crate::land::Stuck::Nothing | crate::land::Stuck::Changed) => {}
                        Err(crate::land::Stuck::Conflict(files)) => {
                            let _ = tx.send(HubMsg::Landed { task: id, result: Err(crate::land::Stuck::Conflict(files.into_iter().map(|f| format!("{folder}/{f}")).collect())) });
                            return;
                        }
                        Err(crate::land::Stuck::Checks(c)) => {
                            let _ = tx.send(HubMsg::Landed { task: id, result: Err(crate::land::Stuck::Checks(format!("{folder}: {c}"))) });
                            return;
                        }
                        Err(crate::land::Stuck::Blocked(b)) => {
                            let _ = tx.send(HubMsg::Landed { task: id, result: Err(crate::land::Stuck::Blocked(format!("{folder}: {b}"))) });
                            return;
                        }
                        Err(crate::land::Stuck::Other(o) | crate::land::Stuck::Moved(o)) => {
                            let _ = tx.send(HubMsg::Landed { task: id, result: Err(crate::land::Stuck::Other(format!("{folder}: {o}"))) });
                            return;
                        }
                    }
                }
                let passed = checked.filter(|(at, _)| now.as_ref() == Some(at)).map(|(_, commands)| commands).unwrap_or_default();
                let already = crate::land::already(ws, &root, &mode, since.unwrap_or(u64::MAX)).await;
                let result = match already {
                    Some(done) => Ok(done),
                    None => crate::land::land_proven(backend, ws, &root, &t.title, &verify, mode, pr.as_deref(), issue.as_deref(), concerns.as_deref(), evidence.as_deref(), &passed, helpers.as_ref(), &|step| drop(tx.send(HubMsg::LandStep { task: id.clone(), step }))).await,
                };
                if let Ok(crate::land::Landed::Opened { url, .. }) = &result {
                    prs.push(url.clone());
                }
                match (&result, change) {
                    (Err(crate::land::Stuck::Conflict(files)), Some(c)) if concerns.is_none() => crate::proof::settle(&settled, &c, files),
                    (Err(crate::land::Stuck::Checks(_)), Some(c)) if concerns.is_none() => crate::proof::settle(&settled, &c, &[]),
                    _ => drop(std::fs::remove_file(&settled)),
                }
                if prs.len() > 1 {
                    crate::ci::link_prs(&root, &prs).await;
                }
                let _ = tx.send(HubMsg::Landed { task: id, result });
            });
            self.land_job = Some(job.abort_handle());
            return;
        }
    }

    pub(super) fn task_landed(&mut self, id: String, result: Result<crate::land::Landed, crate::land::Stuck>) {
        use crate::land::{Landed, Stuck};
        if self.landing.as_deref() == Some(id.as_str()) {
            self.landing = None;
        }
        let Some(state) = self.tasks.get(&id).map(|t| t.state) else { return };
        match (&result, state) {
            (_, TaskState::Landing) => {}
            (Ok(_), TaskState::Review) => {
                let _ = self.advance(&id, TaskState::Landing, Kind::Recovered, "its landing finished after all");
            }
            (late, state) => {
                let what = match late {
                    Ok(Landed::Merged { sha, .. }) => Some(format!("landed {sha} after it was {}", state.word())),
                    Ok(Landed::Kept { branch, .. }) => Some(format!("kept on {branch} after it was {}", state.word())),
                    Ok(Landed::Opened { url, .. }) => Some(format!("opened {url} after it was {}", state.word())),
                    Err(_) => None,
                };
                if let Some(what) = what {
                    self.record(&id, Kind::Landed, what);
                }
                self.dispatch();
                self.pump_land();
                return;
            }
        }
        let parent = self.tasks.get(&id).and_then(|t| t.parent.clone());
        let session = self.tasks.get(&id).and_then(|t| t.session);
        match result {
            Ok(Landed::Merged { sha, said }) => {
                let t = self.tasks.get_mut(&id).unwrap();
                t.link = crate::ship::web_url(&t.repo).map(|u| format!("{u}/commit/{sha}"));
                t.landed = Some(sha.clone());
                self.note(&id, "tessel", said.clone());
                let _ = self.advance_fact(&id, TaskState::Landed, Fact::new(Kind::Landed, format!("{said} ({sha})")).extra(serde_json::json!({"sha": sha})));
                if let Some(link) = self.tasks.get(&id).and_then(|t| t.link.clone()) {
                    let what = self.tasks.get(&id).and_then(|t| t.summary.clone()).map(|s| crate::mentions::lead(&s)).unwrap_or_default();
                    self.github_says(&id, format!("Pushed [{}]({link}). {what}", &sha[..sha.len().min(7)]));
                    self.slack_says(&id, format!("Pushed <{link}|{}>. {what}", &sha[..sha.len().min(7)]));
                }
                self.grade_landed(&id);
            }
            Ok(Landed::Kept { branch, said }) => {
                let t = self.tasks.get_mut(&id).unwrap();
                t.link = crate::ship::web_url(&t.repo).map(|u| format!("{u}/tree/{branch}"));
                t.landed = Some(branch.clone());
                self.note(&id, "tessel", said.clone());
                let title = self.tasks.get(&id).map(|t| t.title.clone()).unwrap_or_default();
                self.slack_says(&id, format!("“{title}” is done. It's on the branch {branch}, not merged."));
                let _ = self.advance_fact(&id, TaskState::Landed, Fact::new(Kind::Landed, said).extra(serde_json::json!({"branch": branch})));
            }
            Ok(Landed::Opened { url, said }) => {
                if let Some(old) = self.tasks.get(&id).and_then(|t| t.pr.clone()).filter(|old| *old != url) {
                    let repo = std::path::PathBuf::from(&self.tasks[&id].repo);
                    self.note(&id, "tessel", format!("closed {old}: {url} replaces it"));
                    tokio::spawn(async move {
                        let _ = tokio::process::Command::new("gh").args(["pr", "close", &old]).current_dir(repo).stdin(std::process::Stdio::null()).output().await;
                    });
                }
                self.tasks.get_mut(&id).unwrap().pr = Some(url.clone());
                self.ci_polled.remove(&id);
                self.github_says(&id, format!("Opened {url}"));
                self.slack_opened(&id, &url);
                self.note(&id, "tessel", format!("{said} Waiting for its checks."));
                let _ = self.advance_fact(&id, TaskState::Checking, Fact::new(Kind::OpenedPr, format!("{said} {url}")).extra(serde_json::json!({"pr": url})));
            }
            Err(Stuck::Changed) => {
                let said = "it changed after it was proved: proving it again before it lands";
                self.note(&id, "tessel", said);
                if self.advance(&id, TaskState::Review, Kind::SentBack, said).is_ok()
                    && self.advance(&id, TaskState::Proving, Kind::Resumed, said).is_ok()
                    && let Some(s) = session
                {
                    self.start_proof(s, false, false);
                }
            }
            Err(Stuck::Nothing) if parent.is_none() && self.lands_of(&id).is_some_and(|l| matches!(board::parse_land(&l), board::Land::Branch(_))) => {
                let said = "nothing was left to change on that branch";
                self.note(&id, "tessel", said);
                let what = self.tasks.get(&id).and_then(|t| t.summary.clone()).map(|s| crate::mentions::lead(&s)).unwrap_or_default();
                self.github_says(&id, format!("Nothing was left to change here. {what}"));
                if self.advance(&id, TaskState::Review, Kind::Review, said).is_ok() {
                    let _ = self.advance(&id, TaskState::Dropped, Kind::Dropped, said);
                }
            }
            Err(stuck) => {
                let onto = match self.lands_of(&id).as_deref().map(board::parse_land) {
                    Some(board::Land::Branch(b)) => b,
                    _ => "main".to_owned(),
                };
                let root = std::path::PathBuf::from(self.tasks.get(&id).map(|t| t.repo.clone()).unwrap_or_default());
                let (class, said, ask) = match stuck {
                    Stuck::Conflict(files) => (
                        FailureClass::LandConflict,
                        format!("conflicts with {onto} in {}", files.join(", ")),
                        Some(crate::land::conflict_prompt(&root, &onto, &files, true)),
                    ),
                    Stuck::Checks(out) => {
                        self.check_all.insert(id.clone());
                        (FailureClass::VerifyFailed, format!("checks failed on top of {onto}"), Some(format!("On top of {onto} the checks fail:\n\n{out}\n\nRun `git fetch origin` and `git rebase origin/{onto}`, fix it, commit, then stop.")))
                    }
                    Stuck::Nothing => (FailureClass::NoDiff, "there's nothing to merge".to_owned(), None),
                    Stuck::Changed => (FailureClass::Infra, "it changed after it was proved".to_owned(), None),
                    Stuck::Moved(e) => (FailureClass::Infra, e, None),
                    Stuck::Blocked(e) => (FailureClass::EnvBlocked, e, None),
                    Stuck::Other(e) => (FailureClass::Infra, e, None),
                };
                let sent = match (ask, session) {
                    (Some(text), Some(s)) => self.tell_agent(s, text),
                    _ => false,
                };
                if sent {
                    self.note(&id, "tessel", format!("couldn't merge: {said}"));
                    let _ = self.advance_fact(&id, TaskState::Running, Fact::new(Kind::SentBack, format!("couldn't merge: {said}: sent back to fix")).failed(class));
                } else if !self.retry_or(&id, class, &format!("couldn't merge: {said}"), Retry::Land) {
                    self.hold(&id, class, format!("couldn't merge: {said}"));
                }
            }
        }
        self.task_saved(&id);
        if let Some(p) = parent {
            self.parent_progress(&p);
        }
        self.dispatch();
        self.pump_land();
    }

    fn grade_landed(&mut self, id: &str) {
        let Some(t) = self.tasks.get(id) else { return };
        let Some(proof) = t.session.and_then(|s| self.sessions.get(&s)).and_then(|l| l.state.proof.clone()) else { return };
        let mut book = crate::grades::load(&self.cfg.paths.home);
        crate::grades::landed(&mut book, &t.repo, &proof);
        crate::grades::save(&self.cfg.paths.home, &book);
    }

    fn merge_pr(&mut self, id: &str, url: String) {
        let Some(t) = self.tasks.get(id) else { return };
        self.ci_busy.insert(id.to_owned());
        let (tx, repo, task, issue) = (self.tx.clone(), std::path::PathBuf::from(&t.repo), id.to_owned(), t.issue.clone());
        let first: Vec<(String, String)> = t.also.iter().filter_map(|a| Some((a.repo.clone(), a.pr.clone()?))).collect();
        tokio::spawn(async move {
            for (arepo, aurl) in &first {
                if matches!(crate::ci::poll(std::path::Path::new(arepo), aurl, &[]).await, Ok(crate::ci::Ci::Merged(_))) {
                    continue;
                }
                match crate::ci::merge(std::path::Path::new(arepo), aurl, None).await {
                    Ok(crate::ci::Ci::Merged(_)) => {}
                    Ok(_) => {
                        let _ = tx.send(HubMsg::Ci { task, result: Ok(crate::ci::Ci::Merging), why: String::new() });
                        return;
                    }
                    Err(e) => {
                        let _ = tx.send(HubMsg::Ci { task, result: Err(format!("{aurl}: {e}")), why: String::new() });
                        return;
                    }
                }
            }
            let closes = match &issue {
                Some(u) => crate::issues::closes(&repo, u).await,
                None => None,
            };
            let result = crate::ci::merge(&repo, &url, closes).await;
            let _ = tx.send(HubMsg::Ci { task, result, why: String::new() });
        });
    }

    fn poll_pr_feedback(&mut self) {
        if crate::workers::is_worker(&self.cfg.paths.home) {
            return;
        }
        let due: Vec<(String, String, String)> = self
            .tasks
            .values()
            .filter(|t| t.state == TaskState::Landed && t.landed.is_none() && !t.cleared)
            .filter(|t| self.pr_followed.get(&t.id).is_none_or(|f| f.wakes < crate::prwatch::MAX_WAKES))
            .filter(|t| self.pr_polled.get(&t.id).is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(OPEN_PR_POLL_S)))
            .filter_map(|t| Some((t.id.clone(), t.repo.clone(), t.pr.clone()?)))
            .collect();
        for (id, repo, url) in due {
            self.pr_polled.insert(id.clone(), std::time::Instant::now());
            let seen = self.pr_followed.get(&id).map(|f| f.seen.clone()).unwrap_or_default();
            let tx = self.tx.clone();
            tokio::spawn(async move {
                let result = crate::prwatch::read(std::path::Path::new(&repo), &url, &seen).await;
                let _ = tx.send(HubMsg::PrFeedback { task: id, result });
            });
        }
    }

    pub(super) fn pr_feedback(&mut self, id: String, result: Result<Option<crate::prwatch::Feedback>, String>) {
        let Ok(Some(f)) = result else { return };
        let Some(t) = self.tasks.get(&id).cloned() else { return };
        let followed = self.pr_followed.entry(id.clone()).or_default();
        followed.seen.extend(f.ids.iter().cloned());
        followed.wakes += 1;
        let last = followed.wakes >= crate::prwatch::MAX_WAKES;
        crate::prwatch::save(&self.cfg.paths.home, &self.pr_followed);
        let live = t.session.is_some_and(|s| self.sessions.contains_key(&s));
        if live && self.task_act(&id, TaskAct::Change { text: f.text.clone() }).is_ok() {
            self.note(&id, "tessel", format!("new feedback on PR #{} went to its agent", f.number));
        } else {
            let spec = format!("{}\n\nThe task that opened it:\n{}", f.text, t.spec);
            if let Ok(Response::Task { task }) = self.task_create(t.repo.clone(), format!("Address feedback on PR #{}", f.number), spec, Vec::new(), None, false, t.budget_usd, false, Vec::new()) {
                if let Some(n) = self.tasks.get_mut(&task.id) {
                    n.land = Some(format!("branch:{}", f.head));
                    n.source = t.pr.clone();
                    n.filed_by = t.filed_by;
                }
                let _ = self.advance(&task.id, TaskState::Ready, Kind::Ready, format!("works on PR #{}'s own branch", f.number));
                self.dispatch();
                self.note(&id, "tessel", format!("new feedback on PR #{} went to {}", f.number, task.id));
            }
        }
        if last {
            self.note(&id, "tessel", format!("that's {} rounds of feedback on its PR: it stops following it now", crate::prwatch::MAX_WAKES));
        }
        self.record(&id, Kind::Changed, format!("feedback on PR #{} passed on", f.number));
    }

    fn poll_open_prs(&mut self) {
        let here = !crate::workers::is_worker(&self.cfg.paths.home);
        let paused = self.settings.paused;
        let open: Vec<&Task> = self
            .tasks
            .values()
            .filter(|t| t.landed.is_none() && t.pr.is_some())
            .filter(|t| match t.state {
                TaskState::Landed => true,
                TaskState::Review => here,
                TaskState::Checking => paused,
                _ => false,
            })
            .collect();
        let every = merged_every(self.cfg.pr_every, open.iter().filter(|t| !t.cleared).count());
        let put_away = every.max(std::time::Duration::from_secs(OPEN_PR_POLL_S));
        let due: Vec<(String, String, String, bool)> = open
            .into_iter()
            .filter(|t| !self.ci_busy.contains(&t.id))
            .filter(|t| self.ci_polled.get(&t.id).is_none_or(|at| at.elapsed() >= if t.cleared { put_away } else { every }))
            .filter_map(|t| Some((t.id.clone(), t.repo.clone(), t.pr.clone()?, t.state == TaskState::Landed)))
            .collect();
        for (id, repo, url, ready) in due {
            self.ci_polled.insert(id.clone(), std::time::Instant::now());
            self.ci_busy.insert(id.clone());
            let tx = self.tx.clone();
            tokio::spawn(async move {
                use crate::ci::Ci;
                let result = match crate::ci::poll(std::path::Path::new(&repo), &url, &[]).await {
                    Ok(Ci::Merged(sha)) => Ok(Ci::Merged(sha)),
                    _ if !ready => Ok(Ci::Pending),
                    other => other,
                };
                let _ = tx.send(HubMsg::Ci { task: id, result, why: String::new() });
            });
        }
    }

    fn pr_settled(&mut self, id: &str, result: Result<crate::ci::Ci, String>) {
        use crate::ci::Ci;
        let Some(mut t) = self.tasks.get(id).cloned() else { return };
        t.land = Some(self.merges_as(&t));
        match result {
            Ok(Ci::Merged(sha)) => {
                let landed = if sha.is_empty() { t.pr.clone().unwrap_or_default() } else { sha };
                let task = self.tasks.get_mut(id).unwrap();
                task.landed = Some(landed.clone());
                if !landed.starts_with("http") {
                    task.link = crate::ship::web_url(&task.repo).map(|u| format!("{u}/commit/{landed}"));
                }
                self.note(id, "tessel", "Merged on GitHub.");
                self.maybe_warm(&t.repo, true);
                self.record_fact(id, Fact::new(Kind::Merged, format!("its pull request was merged on GitHub ({landed})")).extra(serde_json::json!({"sha": landed})));
                self.grade_landed(id);
                if let Some(p) = t.parent.clone() {
                    self.parent_progress(&p);
                }
                self.dispatch();
            }
            Ok(Ci::NoChecks) if drafted(&t).is_none() && !self.merge_asked.contains(id) && own_proof_merges(&t, self.settings.auto_merge) => {
                self.merge_asked.insert(id.to_owned());
                self.note(id, "tessel", OWN_PROOF);
                self.record(id, Kind::Merging, OWN_PROOF);
                self.merge_pr(id, t.pr.clone().unwrap_or_default());
            }
            Ok(Ci::Passed) if drafted(&t).is_none() && !self.merge_asked.contains(id) && board::merges(t.land.as_deref(), &board::factory(std::path::Path::new(&t.repo)), self.settings.auto_merge, t.risk) => {
                self.merge_asked.insert(id.to_owned());
                self.note(id, "tessel", "its pull request is green and this repository merges its own work: merging");
                self.record(id, Kind::Merging, "its pull request is green: merging");
                self.merge_pr(id, t.pr.clone().unwrap_or_default());
            }
            Ok(Ci::Closed) => {
                self.note(id, "tessel", "its pull request was closed on GitHub without merging");
                let _ = self.advance_fact(id, TaskState::Dropped, Fact::new(Kind::Dropped, "its pull request was closed on GitHub without merging").failed(FailureClass::Cancelled));
                if let Some(p) = t.parent.clone() {
                    self.parent_progress(&p);
                }
            }
            _ => {}
        }
    }

    fn poll_ci(&mut self) {
        self.poll_open_prs();
        if self.settings.paused {
            return;
        }
        type Due = (String, String, String, Vec<(String, String)>);
        let due: Vec<Due> = self
            .tasks
            .values()
            .filter(|t| t.state == TaskState::Checking && !self.ci_busy.contains(&t.id))
            .filter(|t| self.ci_polled.get(&t.id).is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(60)))
            .filter_map(|t| Some((t.id.clone(), t.repo.clone(), t.pr.clone()?, t.also.iter().filter_map(|a| Some((a.repo.clone(), a.pr.clone()?))).collect())))
            .collect();
        for (id, repo, url, also) in due {
            let required = |r: &str| board::factory(std::path::Path::new(r)).required_checks;
            let mine = required(&repo);
            let also: Vec<(String, String, Vec<String>)> = also.into_iter().map(|(r, u)| (required(&r), r, u)).map(|(q, r, u)| (r, u, q)).collect();
            self.ci_polled.insert(id.clone(), std::time::Instant::now());
            self.ci_busy.insert(id.clone());
            let tx = self.tx.clone();
            tokio::spawn(async move {
                use crate::ci::Ci;
                let repo = std::path::PathBuf::from(repo);
                let (mut result, theirs) = match crate::ci::poll_ours(&repo, &url, &mine).await {
                    Ok((ci, theirs)) => (Ok(ci), theirs),
                    Err(e) => (Err(e), Vec::new()),
                };
                let left = if theirs.is_empty() { String::new() } else { format!("{}{}", crate::ci::THEIRS, theirs.join(", ")) };
                let mut why = match &result {
                    Ok(Ci::Failed(failed)) => format!("{}{}", crate::ci::why(&repo, failed).await, if left.is_empty() { String::new() } else { format!("\n\nLeave this alone, it {left}") }),
                    _ => left,
                };
                for (arepo, aurl, theirs_required) in also {
                    let arepo = std::path::PathBuf::from(arepo);
                    let folder = arepo.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
                    let theirs = crate::ci::poll(&arepo, &aurl, &theirs_required).await;
                    result = match (result, theirs) {
                        (Err(e), _) | (_, Err(e)) => Err(e),
                        (Ok(Ci::Closed), _) | (_, Ok(Ci::Closed)) => Ok(Ci::Closed),
                        (Ok(Ci::Failed(mut mine)), Ok(Ci::Failed(other))) => {
                            why.push_str(&format!("\n{folder}:\n{}", crate::ci::why(&arepo, &other).await));
                            mine.extend(other.into_iter().map(|(n, l)| (format!("{folder}: {n}"), l)));
                            Ok(Ci::Failed(mine))
                        }
                        (Ok(Ci::Failed(mine)), _) => Ok(Ci::Failed(mine)),
                        (_, Ok(Ci::Failed(other))) => {
                            why.push_str(&format!("\n{folder}:\n{}", crate::ci::why(&arepo, &other).await));
                            Ok(Ci::Failed(other.into_iter().map(|(n, l)| (format!("{folder}: {n}"), l)).collect()))
                        }
                        (Ok(Ci::Pending), _) | (_, Ok(Ci::Pending)) => Ok(Ci::Pending),
                        (Ok(Ci::NoChecks), _) | (_, Ok(Ci::NoChecks)) => Ok(Ci::NoChecks),
                        (Ok(mine), _) => Ok(mine),
                    };
                }
                let _ = tx.send(HubMsg::Ci { task: id, result, why });
            });
        }
    }

    fn checking_ms(&self, t: &Task) -> u64 {
        now_ms().saturating_sub(self.state_since.get(&t.id).copied().unwrap_or(t.updated_ms))
    }

    pub(super) fn task_ci(&mut self, id: String, result: Result<crate::ci::Ci, String>, why: String) {
        use crate::ci::Ci;
        self.ci_busy.remove(&id);
        let Some(mut t) = self.tasks.get(&id).cloned() else { return };
        t.land = Some(self.merges_as(&t));
        if t.state == TaskState::Landed && t.landed.is_none() {
            self.pr_settled(&id, result);
            return;
        }
        if t.state == TaskState::Review && t.landed.is_none() && matches!(result, Ok(Ci::Merged(_))) {
            if let Some(task) = self.tasks.get_mut(&id) {
                task.ask = None;
                task.options.clear();
            }
            self.let_go(&id);
            let _ = self.advance(&id, TaskState::Checking, Kind::Ci, "its pull request was merged on GitHub while it waited on you");
        } else if t.state != TaskState::Checking {
            return;
        }
        match result {
            Err(e) if e == "auto-merge on" => self.pr_ready(&id, "its pull request merges by itself once GitHub's review passes (auto-merge is on)"),
            Err(e) if e.starts_with("review wanted") => self.pr_ready(&id, "its pull request is ready: GitHub wants a review before it merges"),
            Err(e) if ["not mergeable", "prohibits", "review is required", "approving review"].iter().any(|w| e.contains(w)) => {
                if board::merges(t.land.as_deref(), &board::factory(std::path::Path::new(&t.repo)), self.settings.auto_merge, t.risk)
                    && let Some(url) = t.pr.clone()
                {
                    let (tx, repo, task) = (self.tx.clone(), std::path::PathBuf::from(&t.repo), id.clone());
                    self.ci_busy.insert(id.clone());
                    tokio::spawn(async move {
                        let result = match crate::ci::enable_auto(&repo, &url).await {
                            Ok(()) => Err("auto-merge on".to_owned()),
                            Err(e) => Err(format!("review wanted: {e}")),
                        };
                        let _ = tx.send(HubMsg::Ci { task, result, why: String::new() });
                    });
                } else {
                    self.pr_ready(&id, "its pull request is ready: GitHub wants a review before it merges");
                }
            }

            Err(e) => {
                if t.notes.last().is_none_or(|n| !n.text.starts_with("couldn't ask GitHub")) {
                    self.note(&id, "tessel", format!("couldn't ask GitHub about its pull request: {e}"));
                    self.record_fact(&id, Fact::new(Kind::Ci, format!("couldn't ask GitHub about its pull request: {e}")).failed(FailureClass::Infra));
                }
            }
            Ok(ci) if !(ci == Ci::NoChecks && !self.merge_asked.contains(&id) && checks_itself(&t)) && crate::ci::wait(&ci, self.checking_ms(&t), self.merge_asked.contains(&id)) => return,
            Ok(Ci::Pending) => return,
            Ok(Ci::NoChecks) if own_proof_merges(&t, self.settings.auto_merge) && drafted(&t).is_none() => {
                self.note(&id, "tessel", OWN_PROOF);
                self.record(&id, Kind::Merging, OWN_PROOF);
                self.merge_pr(&id, t.pr.clone().unwrap_or_default());
            }
            Ok(Ci::NoChecks) => self.pr_ready(&id, "its pull request is ready, but GitHub ran no checks on it: nothing tested it there"),
            Ok(Ci::Merging) => {
                if self.merge_asked.insert(id.clone()) {
                    self.note(&id, "tessel", "asked GitHub to merge it: waiting for the merge to happen");
                }
            }
            Ok(Ci::Merged(sha)) => {
                self.merge_asked.remove(&id);
                let task = self.tasks.get_mut(&id).unwrap();
                let landed = if sha.is_empty() { task.pr.clone().unwrap_or_default() } else { sha };
                task.landed = Some(landed.clone());
                self.note(&id, "tessel", "Merged its pull request.");
                let _ = self.advance_fact(&id, TaskState::Landed, Fact::new(Kind::Merged, format!("merged its pull request ({landed})")).extra(serde_json::json!({"sha": landed})));
                self.grade_landed(&id);
                if let Some(p) = t.parent.clone() {
                    self.parent_progress(&p);
                }
            }
            Ok(Ci::Closed) => {
                self.merge_asked.remove(&id);
                self.note(&id, "tessel", "its pull request was closed on GitHub");
                let _ = self.advance_fact(&id, TaskState::Dropped, Fact::new(Kind::Dropped, "its pull request was closed on GitHub").failed(FailureClass::Cancelled));
                if let Some(p) = t.parent.clone() {
                    self.parent_progress(&p);
                }
            }
            Ok(Ci::Passed) if drafted(&t).is_some() => self.pr_ready(&id, "its draft pull request is ready: its checks pass, and what's still open is in its description"),
            Ok(Ci::Passed) => {
                let f = board::factory(std::path::Path::new(&t.repo));
                let theirs: Vec<&str> = why.strip_prefix(crate::ci::THEIRS).into_iter().flat_map(|n| n.split(", ")).collect();
                if !theirs.is_empty() {
                    self.note(&id, "tessel", format!("{} on GitHub {}", theirs.join(", "), "fails without this change too, so it isn't sent back for it"));
                }
                if theirs.iter().any(|n| f.required_checks.iter().any(|r| r == n)) {
                    self.pr_ready(&id, &format!("its pull request is ready, but {} has to pass and fails without this change too", theirs.join(", ")));
                } else if board::merges(t.land.as_deref(), &f, self.settings.auto_merge, t.risk) {
                    self.note(&id, "tessel", "its checks passed: merging");
                    self.record(&id, Kind::Merging, "its checks passed: merging");
                    self.merge_pr(&id, t.pr.clone().unwrap_or_default());
                } else {
                    self.pr_ready(&id, "its pull request is ready: its checks pass");
                }
            }
            Ok(Ci::Conflicts) => {
                self.merge_asked.remove(&id);
                let rounds = t.notes.iter().filter(|n| n.by == "tessel" && n.text.starts_with(CONFLICTED)).count();
                let sent = rounds < CI_ROUNDS + 1 && t.session.is_some_and(|s| self.tell_agent(s, REBASE.to_owned()));
                if sent {
                    self.tasks.get_mut(&id).unwrap().attempts += 1;
                    let said = format!("{CONFLICTED}sent back to rebase onto main");
                    self.note(&id, "tessel", said.clone());
                    let _ = self.advance_fact(&id, TaskState::Running, Fact::new(Kind::Ci, said).failed(FailureClass::VerifyFailed));
                } else {
                    self.hold(&id, FailureClass::VerifyFailed, "its pull request conflicts with main and rebasing it didn't settle it: it needs a look");
                }
            }
            Ok(Ci::Failed(failed)) => {
                self.merge_asked.remove(&id);
                let names: Vec<String> = failed.iter().map(|(n, _)| n.clone()).collect();
                let ci_rounds = t.notes.iter().filter(|n| n.by == "tessel" && n.text.starts_with("its checks failed (")).count();
                let sent = ci_rounds < CI_ROUNDS
                    && t.session.is_some_and(|s| {
                        self.tell_agent(
                            s,
                            format!("The pull request's checks failed on GitHub:\n\n{why}\n\nFix it, commit, then stop: it's checked and pushed again."),
                        )
                    });
                if sent {
                    self.tasks.get_mut(&id).unwrap().attempts += 1;
                    let said = format!("its checks failed ({}): sent back to fix", names.join(", "));
                    self.note(&id, "tessel", said.clone());
                    let _ = self.advance_fact(&id, TaskState::Running, Fact::new(Kind::Ci, said).failed(FailureClass::VerifyFailed));
                } else if !self.stop_and_report(&id, &format!("its pull request's checks still fail on GitHub: {}", names.join(", "))) {
                    self.hold(&id, FailureClass::VerifyFailed, format!("its pull request's checks still fail on GitHub: {}", names.join(", ")));
                }
            }
        }
        self.task_saved(&id);
        self.dispatch();
    }

    pub(super) fn checkup(&mut self, repo: &str, reply: Option<(ClientId, u64)>) -> Result<(), RpcError> {
        let path = std::path::Path::new(repo);
        if !path.is_dir() {
            return Err(RpcError::new(ErrorCode::Invalid, format!("{repo} isn't a folder here")));
        }
        let root = board::repo_root(path);
        if let Some(why) = self.seal_shut(repo, &root.to_string_lossy()) {
            return Err(RpcError::new(ErrorCode::Conflict, why));
        }
        let key = root.to_string_lossy().into_owned();
        if !self.checkups.insert(key.clone()) {
            return Err(RpcError::new(ErrorCode::Conflict, "a checkup of it is running already"));
        }
        let places = crate::proof::Places {
            holdouts: Some(crate::rules::holdouts(&self.cfg.paths.home, &root)),
            shots: Some(self.cfg.paths.home.join("shots").join(format!("checkup-{}", root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()))),
            home: std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()),
            tessel_home: self.cfg.paths.home.clone(),
            no_comments: self.settings.no_comments,
            check_model: self.settings.role("check"),
            look_model: self.settings.role("look"),
            test_model: self.settings.role("test"),
            check_lean: self.settings.lean_for("check"),
            look_lean: self.settings.lean_for("look"),
            test_lean: self.settings.lean_for("test"),
            focus: None,
            also: Vec::new(),
            port: 0,
            pages: Vec::new(),
            accept: Vec::new(),
            strict: false,
            screen: cfg!(target_os = "linux"),
            taste: board::taste(&self.cfg.paths.home),
            later: Vec::new(),
            suites_last: false,
            settled: None,
            patience_ms: crate::proof::PATIENCE_MS,
            helpers: None,
            trying: None,
        };
        let room = crate::proof::room(&self.usage, (now_ms() / 1000) as i64, false);
        let (tx, backend) = (self.tx.clone(), self.backend.clone());
        tokio::spawn(async move {
            let (proof, failures) = crate::checkup::run(backend, root, places, room, now_ms).await;
            let _ = tx.send(HubMsg::CheckedUp { repo: key, proof: Box::new(proof), failures, reply });
        });
        Ok(())
    }

    pub(super) fn checked_up(&mut self, repo: String, proof: tessel_proto::proof::Proof, failures: Vec<crate::checkup::Failure>, reply: Option<(ClientId, u64)>) {
        self.checkups.remove(&repo);
        let _ = std::fs::create_dir_all(self.cfg.paths.home.join("checkups"));
        let name = std::path::Path::new(&repo).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if let Ok(b) = serde_json::to_vec_pretty(&proof) {
            let _ = std::fs::write(self.cfg.paths.home.join("checkups").join(format!("{name}.json")), b);
        }
        let f = board::factory(std::path::Path::new(&repo));
        let mut filed = Vec::new();
        for fail in failures {
            let open = self.tasks.values().any(|t| t.repo == repo && !t.state.finished() && t.title == fail.title);
            if open || filed.len() >= 5 {
                continue;
            }
            if let Ok(Response::Task { task }) = self.task_create(repo.clone(), fail.title, fail.spec, Vec::new(), None, f.checkup_ready, None, false, Vec::new()) {
                filed.push(task.id);
            }
        }
        if let Some((client, id)) = reply {
            self.respond(client, id, Ok(Response::Checkup { proof, filed }));
        }
    }

    pub(super) fn task_about(&mut self, made: Response, about: &str) -> Response {
        let (Response::Task { task }, Some(about)) = (&made, crate::titles::about(about)) else { return made };
        let id = task.id.clone();
        let Some(t) = self.tasks.get_mut(&id) else { return made };
        t.about = Some(about);
        self.task_saved(&id);
        Response::Task { task: self.tasks[&id].clone() }
    }

    pub(super) fn task_attach(&mut self, id: &str, attachments: Vec<tessel_proto::Attachment>, ready: bool) -> Result<Response, RpcError> {
        let names = crate::board::save_attachments(&self.cfg.paths.home, id, &attachments).map_err(|e| RpcError::new(ErrorCode::Internal, format!("couldn't keep the attachments: {e}")))?;
        if let Some(t) = self.tasks.get_mut(id) {
            t.attachments = names;
        }
        if ready && self.tasks.get(id).is_some_and(|t| t.state != TaskState::Ready) {
            let _ = self.advance(id, TaskState::Ready, Kind::Ready, "ready to start");
        }
        self.task_saved(id);
        self.dispatch();
        Ok(Response::Task { task: self.tasks[id].clone() })
    }

    pub(super) fn issue_fetched(&mut self, repo: String, result: Result<crate::issues::Issue, String>, ready: bool, reply: Option<(ClientId, u64)>) {
        let answer = match result {
            Ok(issue) => self.task_from(repo, issue, ready),
            Err(e) => Err(RpcError::new(ErrorCode::Invalid, e)),
        };
        if let Some((client, id)) = reply {
            self.respond(client, id, answer);
        }
    }

    pub(super) fn task_from(&mut self, repo: String, issue: crate::issues::Issue, ready: bool) -> Result<Response, RpcError> {
        if let Some(t) = self.tasks.values().find(|t| t.issue.as_deref() == Some(issue.url.as_str()) && t.state != TaskState::Dropped) {
            return Ok(Response::Task { task: t.clone() });
        }
        let spec = crate::issues::spec(&issue);
        let Ok(Response::Task { task }) = self.task_create(repo, issue.title.clone(), spec, Vec::new(), None, false, None, false, Vec::new()) else {
            return Err(RpcError::new(ErrorCode::Invalid, format!("couldn't file #{}", issue.number)));
        };
        let id = task.id;
        if let Some(t) = self.tasks.get_mut(&id) {
            t.issue = Some(issue.url.clone());
        }
        self.note(&id, "tessel", format!("from #{}", issue.number));
        self.record_fact(&id, Fact::new(Kind::Filed, format!("filed from issue #{}", issue.number)).extra(serde_json::json!({"issue": issue.url})));
        if ready {
            let _ = self.advance(&id, TaskState::Ready, Kind::Ready, "ready to start");
        }
        self.dispatch();
        Ok(Response::Task { task: self.tasks[&id].clone() })
    }

    fn poll_issues(&mut self) {
        if self.settings.paused {
            return;
        }
        if self.issues_polled.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(60)) {
            return;
        }
        self.issues_polled = Some(std::time::Instant::now());
        for repo in self.known_roots() {
            let root = std::path::PathBuf::from(&repo);
            let Some(label) = board::factory(&root).issues else { continue };
            let known: Vec<String> = self.tasks.values().filter_map(|t| t.issue.clone()).collect();
            let tx = self.tx.clone();
            tokio::spawn(async move {
                if let Ok(found) = crate::issues::labeled(&root, &label).await {
                    let issues: Vec<crate::issues::Issue> = found.into_iter().filter(|i| !known.contains(&i.url)).collect();
                    if !issues.is_empty() {
                        let _ = tx.send(HubMsg::Issues { repo, issues });
                    }
                }
            });
        }
    }

    pub(super) fn known_roots(&self) -> Vec<String> {
        let mut roots: Vec<String> = self.tasks.values().map(|t| t.repo.clone()).collect();
        roots.extend(self.sessions.values().filter_map(|l| l.state.meta.worktree.as_ref().map(|w| w.repo.clone())));
        roots.sort();
        roots.dedup();
        roots
    }

    fn poll_mentions(&mut self) {
        if crate::workers::is_worker(&self.cfg.paths.home) {
            return;
        }
        if self.settings.paused || self.mentions_polled.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(60)) {
            return;
        }
        self.mentions_polled = Some(std::time::Instant::now());
        let askers = crate::profile::load(&self.cfg.paths.home).github_askers;
        let dir = self.cfg.paths.home.join("mentions");
        for repo in self.known_roots() {
            let (tx, askers, dir) = (self.tx.clone(), askers.clone(), dir.clone());
            tokio::spawn(async move {
                let root = std::path::PathBuf::from(&repo);
                let Some(slug) = crate::issues::slug(&root).await else { return };
                for (mention, thread) in crate::mentions::poll(&root, &slug, &dir, &askers).await {
                    let _ = tx.send(HubMsg::Mention { repo: repo.clone(), mention: Box::new(mention), thread: Box::new(thread) });
                }
            });
        }
    }

    pub(super) fn mentioned(&mut self, repo: String, m: crate::mentions::Mention, thread: crate::mentions::Thread) {
        let on = |t: &tessel_proto::task::Task| {
            t.issue.as_deref() == Some(m.thread.as_str())
                || t.pr.as_deref() == Some(m.thread.as_str())
                || t.source.as_deref().and_then(crate::mentions::thread_of).is_some_and(|(u, ..)| u == m.thread)
        };
        let mut open: Vec<&tessel_proto::task::Task> = self
            .tasks
            .values()
            .filter(|t| on(t) && t.state != TaskState::Dropped && (!t.state.finished() || (t.landed.is_none() && t.pr.is_some())))
            .collect();
        open.sort_by_key(|t| std::cmp::Reverse(t.updated_ms));
        if let Some(id) = open.first().map(|t| t.id.clone())
            && self.task_act(&id, TaskAct::Change { text: format!("{} on GitHub ({}): {}", m.author, m.url, m.text) }).is_ok()
        {
            return;
        }
        let spec = crate::mentions::spec(&m, &thread);
        let title = if thread.title.trim().is_empty() { m.text.lines().next().unwrap_or("From GitHub").to_owned() } else { thread.title.clone() };
        let Ok(Response::Task { task }) = self.task_create(repo, title, spec, Vec::new(), None, false, None, false, Vec::new()) else { return };
        let id = task.id;
        let on_branch = thread.head.clone().filter(|_| m.pr && thread.open && thread.same_repo);
        if let Some(t) = self.tasks.get_mut(&id) {
            t.source = Some(m.url.clone());
            match &on_branch {
                Some(head) => t.land = Some(format!("branch:{head}")),
                None if !m.pr && thread.open => t.issue = Some(m.thread.clone()),
                None => {}
            }
        }
        let said = match &on_branch {
            Some(head) => format!("asked by {} on #{}: working on its branch {head}", m.author, m.number),
            None => format!("asked by {} on #{}", m.author, m.number),
        };
        self.note(&id, "tessel", said.clone());
        self.record_fact(&id, Fact::new(Kind::Filed, said).extra(serde_json::json!({"github": m.url})));
        let _ = self.advance(&id, TaskState::Ready, Kind::Ready, "ready to start");
        self.task_saved(&id);
        self.dispatch();
    }

    pub(super) fn github_says(&self, id: &str, text: String) {
        let Some(t) = self.tasks.get(id) else { return };
        let Some((_, number, _)) = t.source.as_deref().and_then(crate::mentions::thread_of) else { return };
        let Some(slug) = t.source.as_deref().and_then(|u| u.strip_prefix("https://github.com/")).map(|r| r.split('/').take(2).collect::<Vec<_>>().join("/")) else { return };
        let root = std::path::PathBuf::from(&t.repo);
        tokio::spawn(async move {
            if let Err(e) = crate::mentions::reply(&root, &slug, number, &text).await {
                eprintln!("tesseld: couldn't answer on {slug}#{number}: {e}");
            }
        });
    }

    pub(super) fn tasks_tick(&mut self) {
        self.supervise();
        self.poll_ci();
        self.poll_pr_feedback();
        self.poll_issues();
        self.poll_mentions();
        self.rest_tick();
        self.goals_with_more();
        self.factory_tick();
        let over: Vec<(String, SessionId)> = self
            .tasks
            .values()
            .filter(|t| t.state == TaskState::Running)
            .filter_map(|t| {
                let s = t.session?;
                let budget = t.budget_usd?;
                let spent = self.sessions.get(&s).map_or(0.0, |l| l.state.cost_usd()) + t.proof_cost_usd;
                (spent >= budget).then(|| (t.id.clone(), s))
            })
            .collect();
        for (id, s) in over {
            if let Some(live) = self.sessions.get_mut(&s)
                && let Some(agent) = &live.agent
            {
                agent.interrupt();
            }
            self.hold(&id, FailureClass::Cancelled, "stopped: it reached its budget");
        }
        if self.tasks.values().any(|t| t.state == TaskState::Ready) {
            self.dispatch();
        }
    }

    pub(super) fn recheck_waiting(&mut self) {
        if self.settings.paused {
            return;
        }
        let old: Vec<(String, SessionId)> = self
            .tasks
            .values()
            .filter(|t| t.state == TaskState::Review && t.ask.is_none())
            .filter_map(|t| Some((t.id.clone(), t.session?)))
            .filter(|(_, s)| self.sessions.get(s).is_some_and(|l| std::path::Path::new(&l.state.meta.cwd).is_dir()))
            .collect();
        for (id, s) in old {
            self.note(&id, "tessel", "checking it again for the final review");
            if self.advance(&id, TaskState::Proving, Kind::Resumed, "checking it again for the final review").is_ok() && !self.proving.contains(&s) {
                self.start_proof(s, false, false);
            }
        }
    }
}

impl Hub {
    pub(super) fn key_secrets(&self) -> Vec<(tessel_proto::keys::KeyInfo, String)> {
        let home = &self.cfg.paths.home;
        crate::keys::load(home).into_iter().map(|k| {
            let s = crate::keys::secret(home, &k.name).unwrap_or_default();
            (k, s)
        }).collect()
    }

    pub(super) fn agent_keys(&self) -> Vec<(tessel_proto::keys::KeyInfo, String)> {
        self.key_secrets().into_iter().filter(|(k, _)| crate::keys::for_agents(k)).collect()
    }

    pub(super) fn keys_response(&self) -> Response {
        let uses = self.egress.as_ref().map(|e| e.uses()).unwrap_or_default();
        let keys = self
            .key_secrets()
            .into_iter()
            .map(|(k, s)| {
                let n = uses.iter().filter(|u| u.allowed && u.key.as_deref() == Some(k.name.as_str())).count() as u32;
                tessel_proto::keys::KeyInfo { stored: !s.is_empty(), uses: n, ..k }
            })
            .collect();
        let recent = uses.into_iter().rev().take(100).collect();
        Response::Keys { keys, uses: recent, certificate: self.egress.as_ref().map(|e| e.certificate().to_string_lossy().into_owned()).unwrap_or_default() }
    }

    pub(super) fn key_set(&mut self, mut key: tessel_proto::keys::KeyInfo, value: Option<String>) -> Result<Response, RpcError> {
        let calendar = key.name == tessel_proto::calendar::KEY;
        if calendar {
            self.calendar_key(&mut key, value.as_deref())?;
        }
        crate::keys::check(&key).map_err(|e| RpcError::new(ErrorCode::Invalid, e))?;
        let home = self.cfg.paths.home.clone();
        if let Some(v) = value.filter(|v| !v.trim().is_empty()) {
            crate::keys::store(&home, &key.name, v.trim()).map_err(|e| RpcError::new(ErrorCode::Internal, e))?;
        }
        let mut all = crate::keys::load(&home);
        all.retain(|k| k.name != key.name);
        all.push(key);
        crate::keys::save(&home, &all).map_err(|e| RpcError::new(ErrorCode::Internal, e.to_string()))?;
        if let Some(e) = &self.egress {
            e.set_keys(self.agent_keys());
        }
        if calendar {
            self.calendar_changed();
        }
        Ok(self.keys_response())
    }

    pub(super) fn key_remove(&mut self, name: &str) -> Result<Response, RpcError> {
        let home = self.cfg.paths.home.clone();
        let mut all = crate::keys::load(&home);
        let before = all.len();
        all.retain(|k| k.name != name);
        if all.len() == before {
            return Err(RpcError::new(ErrorCode::NotFound, format!("there's no key {name}")));
        }
        crate::keys::forget(&home, name);
        crate::keys::save(&home, &all).map_err(|e| RpcError::new(ErrorCode::Internal, e.to_string()))?;
        if let Some(e) = &self.egress {
            e.set_keys(self.agent_keys());
        }
        if name == tessel_proto::calendar::KEY {
            self.calendar_changed();
        }
        Ok(self.keys_response())
    }

    pub(super) fn egress_for(&self, session: SessionId, cwd: &str, repo: &str) -> Result<(Vec<(String, String)>, Option<String>), String> {
        if let Some(why) = self.seal_shut(cwd, repo) {
            return Err(why);
        }
        let Some(eg) = &self.egress else { return Ok((Vec::new(), None)) };
        let root = crate::held::sealed_root(std::path::Path::new(cwd), std::path::Path::new(repo));
        if let Some(root) = &root {
            crate::held::keep(&self.cfg.paths.home, root, std::path::Path::new(cwd))?;
        }
        let repo = root.as_deref().unwrap_or(std::path::Path::new(repo));
        let sb = crate::sandbox::Sandbox { sealed: root.is_some(), ..crate::sandbox::config(std::path::Path::new(cwd), repo) };
        let keys: Vec<_> = crate::keys::load(&self.cfg.paths.home).into_iter().filter(crate::keys::for_agents).collect();
        let brokered = keys.iter().any(|k| crate::keys::secret(&self.cfg.paths.home, &k.name).is_some());
        if !brokered && !sb.sealed {
            if eg.sealed(session) {
                eg.scope(crate::egress::Scope { session: Some(session), sealed: false, allow: Vec::new() });
            }
            let placeholders = keys.iter().filter_map(|k| k.env.clone().map(|e| (e, k.placeholder()))).collect();
            return Ok((placeholders, None));
        }
        let token = eg.scope(crate::egress::Scope { session: Some(session), sealed: sb.sealed, allow: sb.allow });
        let env = eg.env(&token, sb.sealed, &keys);
        let profile = (sb.sealed && cfg!(target_os = "macos")).then(|| {
            let home = std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default());
            crate::sandbox::profile(std::path::Path::new(cwd), repo, &home, &self.cfg.paths.home, &eg.open_ports())
        });
        Ok((env, profile))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_goal_waits_for_draft_pull_requests() {
        let task = |title: &str, notes: serde_json::Value| -> Task {
            serde_json::from_value(serde_json::json!({"id": title, "title": title, "repo": "/r", "state": "landed", "created_ms": 1, "updated_ms": 1, "notes": notes})).unwrap()
        };
        let said = |by: &str, text: String| serde_json::json!({"at_ms": 1, "by": by, "text": text});
        let merged = task("Search", serde_json::json!([]));
        let open = task("Export", serde_json::json!([said("tessel", format!("{DRAFTED}empty rows break"))]));
        let taken = task("Import", serde_json::json!([said("tessel", format!("{DRAFTED}slow")), said("you", "fine".into())]));
        assert_eq!(still_drafts(&[&merged, &taken]), None);
        assert_eq!(still_drafts(&[&merged, &open]).as_deref(), Some("still open as draft pull requests: Export: empty rows break"));
    }

    #[test]
    fn a_task_told_to_stop_that_is_doubted_carries_on() {
        let task = |notes: &[String]| -> Task {
            let notes: Vec<_> = notes.iter().map(|n| serde_json::json!({"at_ms": 1, "by": "tessel", "text": n})).collect();
            serde_json::from_value(serde_json::json!({"id": "t", "title": "t", "repo": "/r", "state": "running", "created_ms": 1, "updated_ms": 1, "notes": notes})).unwrap()
        };
        let stop = format!("{STOPPED}misses zero");
        let doubt = format!("{DOUBTED}'s partial yet: it's all there");
        assert!(!told_to_stop(&task(&[])));
        assert!(told_to_stop(&task(std::slice::from_ref(&stop))));
        assert!(!told_to_stop(&task(&[stop.clone(), doubt.clone()])), "it was told to finish instead");
        assert!(told_to_stop(&task(&[doubt, stop])));
    }
}
