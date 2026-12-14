use super::*;
use crate::workers::{Cmd, Heard};
use tessel_proto::task::{FailureClass, Task, TaskAct, TaskEventKind as Kind, TaskState};

impl Hub {
    pub(super) fn worker_for(&self, t: &Task) -> Option<(String, u32)> {
        if t.plan || self.fleet.is_none() || crate::workers::is_worker(&self.cfg.paths.home) {
            return None;
        }
        let cfg = crate::workers::config(&self.cfg.paths.home)?;
        Some((cfg.image_for(&t.repo)?, cfg.vcpus))
    }

    pub(super) fn maybe_warm(&mut self, repo: &str, merged: bool) {
        if self.fleet.is_none() || crate::workers::is_worker(&self.cfg.paths.home) || self.warming.contains(repo) {
            return;
        }
        let Some(cfg) = crate::workers::config(&self.cfg.paths.home) else { return };
        let Some(image) = cfg.image_for(repo) else { return };
        if !crate::workers::wants_warm(&image, self.warmed_at.get(repo).copied(), std::time::Instant::now(), merged) {
            return;
        }
        self.warming.insert(repo.to_owned());
        if let Some(fleet) = &self.fleet {
            let _ = fleet.send(Cmd::Warm { repo: repo.to_owned(), image, vcpus: cfg.vcpus });
        }
    }

    pub(super) fn place(&mut self, id: &str, image: String, vcpus: u32) {
        if self.advance(id, TaskState::Running, Kind::Dispatched, format!("dispatched: making a {vcpus}-CPU worker from {image}")).is_err() {
            return;
        }
        self.note(id, "tessel", format!("making a worker for it from {image}"));
        let Some(t) = self.tasks.get(id).cloned() else { return };
        self.task_saved(id);
        let mut sent = t.clone();
        if let Some(goal) = t.parent.as_ref().and_then(|p| self.tasks.get(p)).map(|p| p.spec.trim().to_owned()).filter(|g| !g.is_empty()) {
            sent.spec = with_goal(&t.spec, &goal);
        }
        if let Some(fleet) = &self.fleet {
            let _ = fleet.send(Cmd::Place { task: Box::new(sent), image, vcpus, notes_before: t.notes.len() });
        }
        self.maybe_warm(&t.repo, false);
    }

    pub(super) fn placed_act(&mut self, id: &str, act: &TaskAct) -> Option<Result<Response, RpcError>> {
        let at = self.placed.get(id).cloned()?;
        if matches!(act, TaskAct::Clear | TaskAct::Snooze { .. }) {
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
                self.placed.insert(task.clone(), at);
                crate::workers::save_placed(&self.cfg.paths.home, &self.placed);
                self.record(&task, Kind::Started, "running in its own sandbox");
            }
            Heard::Failed { task, why } => {
                self.note(&task, "tessel", format!("couldn't make a worker for it: {why}"));
                self.hold(&task, FailureClass::Infra, format!("couldn't make a worker for it: {why}"));
                self.task_saved(&task);
            }
            Heard::Mirrored { task, remote } => self.mirror(&task, *remote),
            Heard::Gone { task } => {
                let Some(at) = self.placed.remove(&task) else { return };
                crate::workers::save_placed(&self.cfg.paths.home, &self.placed);
                let mut hosts = tessel_remote::hosts::Hosts::load(&self.cfg.paths.home);
                if hosts.remove(&at.worker) {
                    let _ = hosts.save(&self.cfg.paths.home);
                }
                if self.tasks.get(&task).is_some_and(|t| !t.state.finished()) {
                    self.hold(&task, FailureClass::Infra, format!("its sandbox {} is gone, with its work: start it again or drop it", at.worker));
                    self.task_saved(&task);
                }
            }
            Heard::Kept { task, at } => {
                let repo = self.tasks.get(&task).map(|t| t.repo.clone()).unwrap_or_default();
                self.note(&task, "tessel", format!("its work from the sandbox is kept in {repo} at {at} (git log {at})"));
                self.record(&task, Kind::Recovered, format!("kept its sandbox's work at {at}"));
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
        let (from, had_pr, had_landed) = (t.state, t.pr.clone(), t.landed.clone());
        let mut notes: Vec<_> = t.notes.iter().take(at.notes_before).cloned().collect();
        notes.extend(r.notes.iter().cloned());
        notes.extend(t.notes.iter().skip(at.notes_before).filter(|n| n.by == "you" && !r.notes.iter().any(|m| m.text == n.text)).cloned());
        notes.sort_by_key(|n| n.at_ms);
        t.notes = notes;
        t.summary = r.summary;
        t.ask = r.ask;
        t.outcome = r.outcome;
        t.options = r.options;
        t.failure = r.failure;
        t.pr = r.pr;
        t.landed = r.landed;
        t.link = r.link;
        t.changes = r.changes;
        t.shots = r.shots;
        t.tokens = r.tokens;
        t.proof_cost_usd = r.proof_cost_usd;
        t.attempts = r.attempts;
        t.risk = r.risk;
        t.review = r.review;
        t.building = r.building;
        t.state = r.state;
        let to = t.state;
        let (pr, landed, parent) = (t.pr.clone(), t.landed.clone(), t.parent.clone());
        if to != from {
            self.state_since.insert(id.to_owned(), now_ms());
            self.record(id, mirrored_kind(to), format!("in its sandbox: {}", to.word()));
        } else {
            self.task_saved(id);
        }
        if let Some(url) = pr.clone().filter(|_| had_pr.is_none()) {
            let title = self.tasks.get(id).map(|t| t.title.clone()).unwrap_or_default();
            self.github_says(id, format!("Opened {url}"));
            self.slack_says(id, format!("Opened <{url}|a pull request> for {title}. It's tested and waiting for your review."));
        }
        if landed.is_some() && had_landed.is_none() {
            let repo = self.tasks.get(id).map(|t| t.repo.clone()).unwrap_or_default();
            self.maybe_warm(&repo, true);
        }
        if let Some(sha) = landed.clone().filter(|_| had_landed.is_none() && pr.is_none()) {
            self.slack_says(id, format!("Landed it ({}).", &sha[..sha.len().min(7)]));
        }
        let done = matches!(to, TaskState::Dropped) || (to == TaskState::Landed && (landed.is_some() || pr.is_some()));
        if done {
            let keep = (to == TaskState::Dropped).then(|| crate::workers::Keep { task: id.to_owned(), remote: at.remote.clone(), repo: at.repo.clone() }).filter(|k| !k.repo.is_empty());
            if let Some(fleet) = &self.fleet {
                let _ = fleet.send(Cmd::Retire { worker: at.worker.clone(), keep });
            }
            self.placed.remove(id);
            crate::workers::save_placed(&self.cfg.paths.home, &self.placed);
            self.note(id, "tessel", format!("its sandbox {} is deleted: the work is in {}", at.worker, pr.or(landed).unwrap_or_else(|| "nothing".into())));
            self.task_saved(id);
            if let Some(p) = parent {
                self.parent_progress(&p);
            }
            self.dispatch();
        }
    }
}

pub(super) fn with_goal(spec: &str, goal: &str) -> String {
    format!("{}\n\nThis task is one step of a larger goal. The whole goal, as the person gave it:\n\n{goal}", spec.trim())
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
        TaskAct::Drop => "drop it",
        TaskAct::Change { .. } => "a change",
        TaskAct::Choose { .. } => "an answer",
        TaskAct::Decide => "let it decide",
        _ => "an action",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_of_a_plan_carries_the_whole_goal() {
        let s = with_goal("Write the spec file.", "What: a countdown page.\nAcceptance: it ticks.");
        assert!(s.starts_with("Write the spec file."));
        assert!(s.contains("Acceptance: it ticks."));
    }

    #[test]
    fn a_mirrored_state_is_logged_as_what_happened_there() {
        assert!(matches!(mirrored_kind(TaskState::Checking), Kind::OpenedPr));
        assert!(matches!(mirrored_kind(TaskState::Review), Kind::Review));
        assert!(matches!(mirrored_kind(TaskState::Running), Kind::Resumed));
    }
}
