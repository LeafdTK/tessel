use super::*;
use crate::board;
use crate::workers::{Cmd, Heard};
use tessel_proto::task::{FailureClass, Task, TaskAct, TaskEventKind as Kind, TaskNote, TaskState};

impl Hub {
    pub(super) fn supervise(&mut self) {
        let broken: Vec<(String, String)> = self.placed.keys().filter_map(|id| self.tasks.get(id)).filter_map(|t| broken_box(t, t.state).map(|why| (t.id.clone(), why))).collect();
        for (id, why) in broken {
            self.replace(&id, &why);
        }
        self.stands_tick();
    }

    pub(super) fn let_go(&mut self, id: &str) {
        let Some(at) = self.placed.remove(id) else { return };
        crate::workers::save_placed(&self.cfg.paths.home, &self.placed);
        let keep = Some(crate::workers::Keep { task: id.to_owned(), remote: at.remote.clone(), repo: at.repo.clone() }).filter(|k| !k.repo.is_empty());
        if let Some(fleet) = &self.fleet {
            let _ = fleet.send(Cmd::Retire { worker: at.worker.clone(), keep });
        }
    }

    pub(super) fn wait_for_others(&mut self, id: &str) {
        let Some(t) = self.tasks.get(id).filter(|t| matches!(t.state, TaskState::Running | TaskState::Proving)).cloned() else { return };
        let first: Vec<String> = board::blocked_by(&t, &self.tasks).into_iter().map(|x| format!("{} ({})", x.title, x.id)).collect();
        if first.is_empty() || !self.placed.contains_key(id) {
            return;
        }
        self.let_go(id);
        if let Some(task) = self.tasks.get_mut(id) {
            task.resume = task.branch.clone();
            task.ask = None;
            task.failure = None;
            task.outcome = None;
        }
        let said = format!("waits for {}: its work so far is kept, and it carries on once that has landed", first.join(", "));
        self.note(id, "tessel", said.clone());
        let _ = self.advance(id, TaskState::Ready, Kind::Recovered, said);
        self.task_saved(id);
    }

    pub(super) fn replace(&mut self, id: &str, why: &str) {
        let Some(t) = self.tasks.get(id).cloned() else { return };
        let revive = why.starts_with(REVIVED);
        if !revive && tessel_said(&t, REPLACED).count() >= MOST_REPLACED {
            self.let_go(id);
            self.hold(id, FailureClass::Infra, format!("its sandbox broke {MOST_REPLACED} times ({why}): it needs a look"));
            self.task_saved(id);
            return;
        }
        self.let_go(id);
        if let Some(task) = self.tasks.get_mut(id) {
            task.resume = task.branch.clone();
            task.ask = None;
            task.failure = None;
            task.outcome = None;
        }
        let said = if revive { why.to_owned() } else { format!("{REPLACED}{why}") };
        self.note(id, "tessel", said.clone());
        let state = self.tasks.get(id).map(|t| t.state).unwrap_or_default();
        if matches!(state, TaskState::Landing | TaskState::Checking | TaskState::Planned) {
            let _ = self.advance(id, TaskState::Review, Kind::Recovered, said.clone());
        }
        let _ = self.advance(id, TaskState::Ready, Kind::Recovered, said);
        self.dispatch();
    }

    pub(super) fn worker_for(&self, t: &Task) -> Option<(String, u32)> {
        if t.plan || self.fleet.is_none() || crate::workers::is_worker(&self.cfg.paths.home) {
            return None;
        }
        let cfg = crate::workers::config(&self.cfg.paths.home)?;
        Some((cfg.image_for(&t.repo).filter(|_| crate::workers::can_clone(&t.repo))?, cfg.vcpus))
    }

    pub(super) fn maybe_warm(&mut self, repo: &str, merged: bool) {
        if self.fleet.is_none() || crate::workers::is_worker(&self.cfg.paths.home) || self.warming.contains(repo) {
            return;
        }
        let Some(cfg) = crate::workers::config(&self.cfg.paths.home) else { return };
        let Some(image) = cfg.image_for(repo).filter(|_| crate::workers::can_clone(repo)) else { return };
        if !crate::workers::wants_warm(&image, self.warmed_at.get(repo).copied(), std::time::Instant::now(), merged) {
            return;
        }
        self.warming.insert(repo.to_owned());
        if let Some(fleet) = &self.fleet {
            let _ = fleet.send(Cmd::Warm { repo: repo.to_owned(), image, vcpus: cfg.vcpus });
        }
    }

    pub(super) fn place(&mut self, id: &str, image: String, vcpus: u32) {
        let stands = self.starts_from(id);
        if self.advance(id, TaskState::Running, Kind::Dispatched, format!("dispatched: making a {vcpus}-CPU worker from {image}")).is_err() {
            return;
        }
        self.told_late.remove(id);
        self.note(id, "tessel", format!("making a worker for it from {image}"));
        if let Some(on) = stands.as_ref().filter(|s| !s.free) {
            self.note(id, "tessel", format!("started early, on what “{}” has so far: it's checked once that has landed", on.title));
        }
        if let Some(t) = self.tasks.get_mut(id) {
            t.stands = stands;
        }
        self.gather(id);
        let Some(t) = self.tasks.get(id).cloned() else { return };
        self.task_saved(id);
        let mut sent = t.clone();
        sent.land = Some(self.lands(&t));
        let goal = t.parent.as_ref().and_then(|p| self.tasks.get(p));
        let others: Vec<String> = goal.iter().flat_map(|_| self.tasks.values()).filter(|o| !t.walk && o.parent == t.parent && o.id != t.id && !o.walk && !o.state.finished()).map(|o| o.title.clone()).collect();
        sent.spec = spec_to_send(&t, goal, &others);
        if !t.walk {
            sent.spec.push_str(&crate::lessons::brief(&self.cfg.paths.home, &t.repo));
            sent.spec.push_str(&crate::learned::brief(&self.cfg.paths.home, &t.repo, &format!("{} {}", t.title, t.spec)));
            sent.spec.push_str(&self.tripped(&t));
        }
        if let Some(fleet) = &self.fleet {
            let _ = fleet.send(Cmd::Place { task: Box::new(sent), image, vcpus, notes_before: t.notes.len() });
        }
        self.maybe_warm(&t.repo, false);
    }

    pub(super) fn tripped(&self, t: &Task) -> String {
        let steps = self.tasks.values().filter(|o| t.parent.is_some() && o.parent == t.parent && o.id != t.id);
        crate::learned::siblings(steps)
    }

    pub(super) fn placed_act(&mut self, id: &str, act: &TaskAct) -> Option<Result<Response, RpcError>> {
        let at = self.placed.get(id).cloned()?;
        if matches!(act, TaskAct::Clear | TaskAct::Restore | TaskAct::Snooze { .. } | TaskAct::Due { .. }) {
            return None;
        }
        let fleet = self.fleet.clone()?;
        let _ = fleet.send(Cmd::Act { worker: at.worker.clone(), remote: at.remote.clone(), act: act.clone() });
        self.note(id, "you", format!("{}: sent to {}", act_word(act), at.worker));
        self.task_saved(id);
        Some(Ok(Response::Task { task: self.tasks[id].clone() }))
    }

    pub(super) fn fleet_heard(&mut self, heard: Heard) {
        match heard {
            Heard::Placed { task, at } => {
                self.note(&task, "tessel", format!("running in its own sandbox, {}", at.worker));
                for text in self.told_late.remove(&task).unwrap_or_default() {
                    if let Some(fleet) = &self.fleet {
                        let _ = fleet.send(Cmd::Act { worker: at.worker.clone(), remote: at.remote.clone(), act: TaskAct::Change { text } });
                    }
                }
                self.placed.insert(task.clone(), at);
                crate::workers::save_placed(&self.cfg.paths.home, &self.placed);
                self.record(&task, Kind::Started, "running in its own sandbox");
            }
            Heard::Failed { task, why } => {
                if self.place_again(&task, &format!("couldn't make a worker for it: {why}")) {
                    self.task_saved(&task);
                    return;
                }
                self.note(&task, "tessel", format!("couldn't make a worker for it: {why}"));
                self.hold(&task, FailureClass::Infra, format!("couldn't make a worker for it: {why}"));
                self.task_saved(&task);
            }
            Heard::Mirrored { task, remote } => self.mirror(&task, *remote),
            Heard::Gone { task } => {
                let Some(at) = self.placed.remove(&task) else { return };
                crate::workers::save_placed(&self.cfg.paths.home, &self.placed);
                let _ = tessel_remote::hosts::Hosts::change(&self.cfg.paths.home, |h| h.remove(&at.worker));
                if self.tasks.get(&task).is_some_and(|t| !t.state.finished()) {
                    self.replace(&task, &format!("its sandbox {} stopped answering", at.worker));
                }
            }
            Heard::Kept { task, at } => {
                let repo = self.tasks.get(&task).map(|t| t.repo.clone()).unwrap_or_default();
                self.note(&task, "tessel", format!("its work from the sandbox is kept in {repo} at {at} (git log {at})"));
                self.record(&task, Kind::Recovered, format!("kept its sandbox's work at {at}"));
            }
            Heard::Filed { task, remote } => {
                let Some(t) = self.tasks.get(&task).cloned() else { return };
                let Some(at) = self.placed.get(&task).cloned() else { return };
                if let Some(fleet) = &self.fleet {
                    let _ = fleet.send(Cmd::Act { worker: at.worker.clone(), remote: remote.id.clone(), act: TaskAct::Drop { why: String::new() } });
                }
                let spec = format!("{}\n\nFiled by the agent working on “{}” ({}).", remote.spec.trim(), t.title, t.id);
                if let Ok(Response::Task { task: made }) = self.task_create(t.repo.clone(), remote.title.clone(), spec, if remote.deps.contains(&at.remote) { vec![task.clone()] } else { Vec::new() }, t.parent.clone(), true, remote.budget_usd, false, Vec::new()) {
                    self.note(&made.id, "tessel", format!("filed by {}'s agent in its sandbox, and brought here so it outlives that sandbox", t.id));
                    self.note(&task, "tessel", format!("its agent filed “{}” ({})", made.title, made.id));
                    self.task_saved(&made.id);
                    self.task_saved(&task);
                    self.dispatch();
                }
            }
            Heard::Warmed { repo, image, secs, said } => {
                eprintln!("tesseld: workers for {repo} now start from {image}, made in {} min: {said}", secs / 60);
                self.warming.remove(&repo);
                self.warmed_at.insert(repo, std::time::Instant::now());
            }
            Heard::WarmFailed { repo, why } => {
                eprintln!("tesseld: couldn't warm an image for {repo}: {why}");
                self.warming.remove(&repo);
                self.warmed_at.insert(repo, std::time::Instant::now());
            }
            Heard::Usage { windows } => {
                let newer = super::newer_usage(&self.usage, &windows);
                self.usage_heard(&newer);
            }
            Heard::ActFailed { task, why } => {
                if let Some(id) = self.placed.iter().find(|(_, at)| at.remote == task).map(|(id, _)| id.clone()) {
                    self.note(&id, "tessel", format!("couldn't pass that on: {why}"));
                    self.task_saved(&id);
                }
            }
        }
    }

    fn mirror(&mut self, id: &str, r: Task) {
        let Some(at) = self.placed.get(id).cloned() else { return };
        let Some(t) = self.tasks.get_mut(id) else { return };
        let was = t.clone();
        let (from, had_pr, had_landed) = (t.state, t.pr.clone(), t.landed.clone());
        let (repo, before) = (t.repo.clone(), t.tokens);
        t.notes = both_notes(&t.notes, &r.notes, at.notes_before);
        t.summary = r.summary;
        t.ask = r.ask;
        t.outcome = r.outcome;
        t.options = r.options;
        t.failure = r.failure;
        t.pr = r.pr;
        t.landed = r.landed;
        t.link = r.link;
        let spread = t.changes != r.changes;
        t.changes = r.changes;
        t.shots = r.shots;
        t.files = r.files;
        t.starts = r.starts.or(t.starts.take());
        t.tried = r.tried;
        t.found = r.found;
        t.tokens = r.tokens;
        t.proof_cost_usd = r.proof_cost_usd;
        t.attempts = r.attempts;
        t.risk = r.risk;
        t.review = r.review;
        t.building = r.building;
        t.stands = r.stands;
        t.live = r.live;
        let shared = r.early.is_some() && t.early != r.early;
        t.early = r.early.or(t.early.take());
        if r.branch.is_some() {
            t.branch = r.branch;
        }
        t.state = r.state;
        let (to, tokens, moved) = (t.state, t.tokens, *t != was);
        let (pr, landed, parent) = (t.pr.clone(), t.landed.clone(), t.parent.clone());
        let (walk, merges) = (t.walk, t.merges());
        let flaky: Vec<String> = t.notes.iter().filter(|n| n.by == "tessel" && n.text.starts_with(tessel_proto::proof::FLAKY) && !was.notes.iter().any(|w| w.text == n.text)).map(|n| n.text.clone()).collect();
        for text in flaky {
            self.file_flaky(id, &text);
        }
        self.meter_away(&repo, before, tokens);
        if to != from {
            self.state_since.insert(id.to_owned(), now_ms());
            match self.tasks.get(id).and_then(|t| sent_back(t, from)) {
                Some(why) => self.record(id, Kind::SentBack, why),
                None => self.record(id, mirrored_kind(to), format!("in its sandbox: {}", to.word())),
            }
            self.slack_moved(id, from);
        } else if moved && self.tasks.get(id).is_some_and(|t| *t == Task { live: t.live.clone(), ..was.clone() }) {
            self.live_moved(id);
        } else if moved {
            self.task_saved(id);
        }
        if let Some(url) = pr.clone().filter(|_| had_pr.is_none()) {
            self.github_says(id, format!("Opened {url}"));
            self.slack_opened(id, &url);
        }
        if landed.is_some() && had_landed.is_none() && merges {
            let repo = self.tasks.get(id).map(|t| t.repo.clone()).unwrap_or_default();
            self.maybe_warm(&repo, true);
        }
        if let Some(sha) = landed.clone().filter(|_| had_landed.is_none() && pr.is_none() && merges) {
            self.slack_says(id, format!("Merged it ({}).", &sha[..sha.len().min(7)]));
        }
        if let Some(why) = self.tasks.get(id).and_then(|t| broken_box(t, from)) {
            self.replace(id, &why);
            return;
        }
        if spread {
            self.first_look(id, &was.changes);
        }
        if shared || spread {
            self.dispatch();
        }
        let on = self.tasks.get(id).filter(|t| !walk && !t.state.finished()).map(|t| board::blocked_on(t, &self.tasks)).unwrap_or_default();
        if !on.is_empty() {
            if let Some(t) = self.tasks.get_mut(id) {
                t.deps.extend(on.into_iter().filter(|d| !t.deps.contains(d)).collect::<Vec<_>>());
            }
            self.wait_for_others(id);
            self.dispatch();
            return;
        }
        if to != from
            && !walk
            && let Some(said) = self.tasks.get(id).and_then(fell_short)
        {
            let waiting: Vec<String> = self.tasks.values().filter(|t| !t.state.finished() && t.deps.iter().any(|d| d == id)).map(|t| format!("{} ({})", t.id, t.title)).collect();
            let behind = if waiting.is_empty() { String::new() } else { format!("\n\nStill waiting on it: {}.", waiting.join(", ")) };
            self.report_back(id, &format!("{said}{behind}"));
        }
        let done = matches!(to, TaskState::Dropped) || (to == TaskState::Landed && (landed.is_some() || pr.is_some()));
        if done {
            let keep = (to == TaskState::Dropped).then(|| crate::workers::Keep { task: id.to_owned(), remote: at.remote.clone(), repo: at.repo.clone() }).filter(|k| !k.repo.is_empty());
            if let Some(fleet) = &self.fleet {
                let _ = fleet.send(Cmd::Retire { worker: at.worker.clone(), keep });
            }
            self.placed.remove(id);
            crate::workers::save_placed(&self.cfg.paths.home, &self.placed);
            let left = if !merges { String::new() } else { format!(": the work is in {}", pr.or(landed).unwrap_or_else(|| "nothing".into())) };
            self.note(id, "tessel", format!("its sandbox {} is deleted{left}", at.worker));
            self.task_saved(id);
            if let Some(p) = parent {
                self.parent_progress(&p);
            }
            self.dispatch();
        }
    }
}

fn spec_to_send(t: &Task, goal: Option<&Task>, others: &[String]) -> String {
    let own = if t.walk { t.spec.clone() } else { format!("{}{}", t.spec, crate::board::asked_since(t)) };
    match goal {
        Some(goal) => crate::board::as_a_step(&own, &goal.spec, others),
        None => own,
    }
}

fn fell_short(t: &Task) -> Option<String> {
    if !t.state.finished() && t.state != TaskState::Review {
        return None;
    }
    if t.state != TaskState::Dropped && let Some(why) = super::tasks::drafted(t) {
        return Some(format!("shipped as a draft pull request, with what's still open: {why}"));
    }
    let o = t.outcome.as_ref().filter(|o| o.confirmed)?;
    Some(format!("{}: {}", tessel_proto::task::outcome_word(&o.kind), o.why))
}

pub(super) const REPLACED: &str = "started again in a fresh sandbox: ";
const REVIVED: &str = "started again in a fresh sandbox after its checks dropped it: ";
const MOST_REPLACED: usize = 3;

fn both_notes(ours: &[TaskNote], theirs: &[TaskNote], before: usize) -> Vec<TaskNote> {
    let mut notes: Vec<TaskNote> = ours.iter().take(before).cloned().collect();
    notes.extend(theirs.iter().cloned());
    notes.extend(ours.iter().skip(before).filter(|n| (n.by == "you" || n.by == "decided" || n.text == super::page_state::FIRST_LOOK) && !theirs.iter().any(|m| m.text == n.text && m.by == n.by)).cloned());
    notes.sort_by_key(|n| n.at_ms);
    notes
}

fn tessel_said<'a>(t: &'a Task, start: &str) -> impl Iterator<Item = &'a TaskNote> {
    t.notes.iter().filter(move |n| n.by == "tessel" && n.text.starts_with(start))
}

pub(super) fn broken_box(t: &Task, was: TaskState) -> Option<String> {
    let full = |s: &str| ["No space left on device", "ENOSPC", "disk is full", "disk full"].iter().any(|w| s.contains(w));
    let fresh = t.notes.iter().rposition(|n| n.by == "tessel" && (n.text.starts_with(REPLACED) || n.text.starts_with(REVIVED))).map_or(0, |i| i + 1);
    let recent: Vec<&str> = t.notes[fresh..].iter().rev().take(4).map(|n| n.text.as_str()).collect();
    if !t.state.finished() && (t.failure == Some(FailureClass::Infra) || t.ask.as_deref().is_some_and(full) || recent.iter().any(|n| full(n))) {
        return Some(if t.ask.as_deref().is_some_and(full) || recent.iter().any(|n| full(n)) { "its sandbox ran out of disk".into() } else { "its sandbox broke".into() });
    }
    let by_you = t.notes.iter().any(|n| n.by == "you" && n.text.starts_with("drop it"));
    if t.state == TaskState::Dropped && was != TaskState::Dropped && t.parent.is_some() && t.branch.is_some() && !by_you && tessel_said(t, REVIVED).next().is_none() {
        return Some(format!("{REVIVED}{}", t.notes.iter().rev().find(|n| n.by == "tessel" && !n.text.starts_with("its sandbox")).map(|n| n.text.clone()).unwrap_or_default()));
    }
    None
}

fn sent_back(t: &Task, from: TaskState) -> Option<String> {
    if t.state != TaskState::Running || !matches!(from, TaskState::Proving | TaskState::Review | TaskState::Landing | TaskState::Checking) {
        return None;
    }
    let last = t.notes.iter().rev().find(|n| n.by == "tessel")?;
    (last.text.contains(": sent back to fix") || last.text.starts_with(crate::board::SENT_BACK)).then(|| last.text.clone())
}

fn mirrored_kind(to: TaskState) -> Kind {
    match to {
        TaskState::Proving => Kind::Proof,
        TaskState::Review => Kind::Review,
        TaskState::Landing => Kind::Landing,
        TaskState::Checking => Kind::OpenedPr,
        TaskState::Landed => Kind::Landed,
        TaskState::Dropped => Kind::Dropped,
        _ => Kind::Resumed,
    }
}

fn act_word(act: &TaskAct) -> &'static str {
    match act {
        TaskAct::Land => "land it",
        TaskAct::Drop { .. } => "drop it",
        TaskAct::Change { .. } => "a change",
        TaskAct::Choose { .. } => "an answer",
        TaskAct::Decide => "let it decide",
        _ => "an action",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(state: TaskState) -> Task {
        serde_json::from_value(serde_json::json!({"id": "t1", "title": "Shell", "repo": "/r", "created_ms": 1, "updated_ms": 1, "parent": "plan", "branch": "tessel/t1-shell"})).map(|mut t: Task| {
            t.state = state;
            t
        }).unwrap()
    }

    fn said(t: &mut Task, by: &str, text: &str) {
        t.notes.push(tessel_proto::task::TaskNote { at_ms: 1, by: by.into(), text: text.into() });
    }

    #[test]
    fn a_new_sandbox_is_told_what_you_asked_for_since() {
        let mut t = task(TaskState::Ready);
        t.spec = "Add notes.".into();
        said(&mut t, "you", "a change: sent to w-t1");
        said(&mut t, "you", "land it");
        assert_eq!(spec_to_send(&t, None, &[]), "Add notes.", "only what's left to do");
        said(&mut t, "you", "Polish it on the same pull request");
        let mut goal = task(TaskState::Running);
        goal.spec = "A calmer app.".into();
        let sent = spec_to_send(&t, Some(&goal), &["Search".into()]);
        let at = |part: &str| sent.find(part).unwrap_or_else(|| panic!("{part}: {sent}"));
        assert!(at("Add notes.") < at("Polish it on the same pull request") && at("Polish it") < at("- Search") && at("- Search") < at("A calmer app."), "{sent}");
    }

    #[test]
    fn what_was_decided_here_stays_on_a_task_its_worker_keeps_reporting_on() {
        let note = |at_ms: u64, by: &str, text: &str| TaskNote { at_ms, by: by.into(), text: text.into() };
        let ours = [note(1, "tessel", "making a worker"), note(3, "tessel", "in its sandbox"), note(4, "decided", "it decided: keep going"), note(5, "you", "let it decide")];
        let theirs = [note(2, "tessel", "at work"), note(5, "you", "let it decide")];
        let shown = note(9, "tessel", crate::hub::page_state::FIRST_LOOK);
        assert!(both_notes(&[ours.to_vec(), vec![shown.clone()]].concat(), &theirs, 1).iter().any(|n| n.text == shown.text), "what was shown once isn't shown again after the next sync");
        let both = both_notes(&ours, &theirs, 1);
        assert_eq!(both.iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), ["making a worker", "at work", "it decided: keep going", "let it decide"], "so its two calls are counted, not forgotten each time the worker reports");
    }

    #[test]
    fn a_step_that_fell_short_in_its_sandbox_is_reported_when_it_stops() {
        let mut t = task(TaskState::Landing);
        said(&mut t, "tessel", "shipping it as a draft pull request with what's still open: root's ports can't be stopped");
        assert_eq!(fell_short(&t), None, "not while it's still going");
        t.state = TaskState::Landed;
        assert_eq!(fell_short(&t).as_deref(), Some("shipped as a draft pull request, with what's still open: root's ports can't be stopped"));
        let mut blocked = task(TaskState::Review);
        assert_eq!(fell_short(&blocked), None, "a plain question goes to the person");
        blocked.outcome = Some(tessel_proto::task::Outcome { kind: "blocked".into(), why: "Needed: a key".into(), confirmed: true });
        assert!(fell_short(&blocked).unwrap().ends_with(": Needed: a key"));
        assert_eq!(fell_short(&task(TaskState::Landed)), None, "a finished step needs no word");
    }

    #[test]
    fn a_sandbox_that_broke_is_replaced_and_a_step_its_checks_dropped_gets_one_more_go() {
        let mut full = task(TaskState::Review);
        full.ask = Some("couldn't merge: fatal: Unable to create index.lock: No space left on device".into());
        assert_eq!(broken_box(&full, TaskState::Landing).as_deref(), Some("its sandbox ran out of disk"));
        let mut replaced = task(TaskState::Running);
        said(&mut replaced, "tessel", "set aside for you: couldn't merge: No space left on device");
        said(&mut replaced, "tessel", &format!("{REPLACED}its sandbox ran out of disk"));
        said(&mut replaced, "tessel", "running in its own sandbox, w-t1");
        assert_eq!(broken_box(&replaced, TaskState::Running), None, "the last box's full disk isn't held against the new one");
        said(&mut replaced, "agent", "Bash failed: ENOSPC");
        assert_eq!(broken_box(&replaced, TaskState::Running).as_deref(), Some("its sandbox ran out of disk"), "but the new one filling up is");
        let mut infra = task(TaskState::Review);
        infra.failure = Some(FailureClass::Infra);
        assert_eq!(broken_box(&infra, TaskState::Running).as_deref(), Some("its sandbox broke"));
        assert_eq!(broken_box(&task(TaskState::Running), TaskState::Running), None, "a healthy one is left alone");

        let mut dropped = task(TaskState::Dropped);
        said(&mut dropped, "tessel", "the check doesn't believe it's NO ROOT CAUSE yet: it's built");
        assert!(broken_box(&dropped, TaskState::Proving).is_some_and(|w| w.contains("NO ROOT CAUSE")), "its work on its branch gets one more go");
        assert_eq!(broken_box(&dropped, TaskState::Dropped), None, "only when it was just dropped");
        let mut yours = dropped.clone();
        said(&mut yours, "you", "drop it: sent to w-t1");
        assert_eq!(broken_box(&yours, TaskState::Proving), None, "what you dropped stays dropped");
        let mut again = dropped.clone();
        said(&mut again, "tessel", &format!("{REVIVED}once already"));
        assert_eq!(broken_box(&again, TaskState::Proving), None, "one more go, not forever");
        let mut alone = dropped.clone();
        alone.parent = None;
        assert_eq!(broken_box(&alone, TaskState::Proving), None, "a task you filed yourself isn't revived behind your back");
    }

    #[test]
    fn what_an_agent_files_in_its_sandbox_is_brought_to_the_hub_once() {
        let mk = |id: &str, state: TaskState| -> Task {
            let mut t: Task = serde_json::from_value(serde_json::json!({"id": id, "title": id, "repo": "/r", "created_ms": 1, "updated_ms": 1})).unwrap();
            t.state = state;
            t
        };
        let mut rerun = mk("rerun", TaskState::Ready);
        rerun.deps = vec!["placed".into()];
        let mut asked = mk("asked", TaskState::Ready);
        asked.filed_by = Some(tessel_proto::SessionId(uuid::Uuid::new_v4()));
        let listed = [mk("placed", TaskState::Running), rerun, asked, mk("old", TaskState::Landed), mk("placed-before", TaskState::Running)];
        let mut seen = std::collections::HashSet::new();
        let got: Vec<String> = crate::workers::adopt(&listed, "placed", &mut seen).into_iter().map(|t| t.id).collect();
        assert_eq!(got, ["rerun", "asked"], "the task it runs, one the hub sent before, and finished ones stay where they are");
        assert!(crate::workers::adopt(&listed, "placed", &mut seen).is_empty(), "and nothing is brought twice");
    }

    #[test]
    fn work_sent_back_in_a_sandbox_is_logged_with_its_reason() {
        let mut t = task(TaskState::Running);
        let why = "failed: sent back to fix (1 of 3): Export an empty table doesn't work";
        said(&mut t, "tessel", why);
        assert_eq!(sent_back(&t, TaskState::Proving).as_deref(), Some(why));
        assert_eq!(sent_back(&t, TaskState::Ready), None, "an agent that starts wasn't sent back");
        said(&mut t, "tessel", &format!("{}the export breaks on empty rows", crate::board::SENT_BACK));
        assert!(sent_back(&t, TaskState::Proving).is_some_and(|w| w.ends_with("the export breaks on empty rows")));
        said(&mut t, "tessel", "asked again after a restart");
        assert_eq!(sent_back(&t, TaskState::Proving), None);
    }

    #[test]
    fn a_mirrored_state_is_logged_as_what_happened_there() {
        assert!(matches!(mirrored_kind(TaskState::Checking), Kind::OpenedPr));
        assert!(matches!(mirrored_kind(TaskState::Review), Kind::Review));
        assert!(matches!(mirrored_kind(TaskState::Running), Kind::Resumed));
    }
}
