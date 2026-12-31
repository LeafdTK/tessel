use super::flow::Fact;
use super::*;
use crate::board::{self, Next};
use crate::workers::Cmd;
use tessel_proto::task::{FailureClass, Stands, TaskAct, TaskEventKind as Kind, TaskState};

const STEPS_OFF: &str = "the task it started from is done: its agent puts its work on the final version";
const MOST_STEPS_OFF: usize = 3;
const SAY_AGAIN: Duration = Duration::from_secs(5 * 60);

impl Hub {
    pub(super) fn share(&mut self, id: &str, proof: &tessel_proto::proof::Proof, next: &Next) {
        let whole = !proof.skipped && !proof.verify.is_empty() && proof.later.is_empty();
        if !whole || board::problems(proof).len() > board::FEW_LEFT || matches!(next, Next::Land) {
            return;
        }
        let Some((_, ws, _)) = self.task_place(id) else { return };
        if let Some(sha) = board::git(&ws, &["rev-parse", "HEAD"]) {
            self.share_at(id, sha.trim().to_owned());
        }
    }

    pub(super) fn share_at(&mut self, id: &str, sha: String) {
        let Some(t) = self.tasks.get(id).filter(|_| crate::workers::is_worker(&self.cfg.paths.home)) else { return };
        let merges = self.lands_of(id).is_some_and(|l| matches!(board::parse_land(&l), board::Land::Main | board::Land::Branch(_)));
        if !merges || sha.len() < 9 || t.stands.is_some() || t.walk || t.plan || !t.also.is_empty() {
            return;
        }
        let Some((_, ws, _)) = self.task_place(id) else { return };
        let at = format!("{}{id}-{}", crate::worktree::EARLY, &sha[..9]);
        let (tx, task) = (self.tx.clone(), id.to_owned());
        tokio::spawn(async move {
            let mut cmd = tokio::process::Command::new("git");
            cmd.arg("-C").arg(&ws).args(["push", "-q", "origin", &format!("+{sha}:{at}")]).stdin(std::process::Stdio::null()).kill_on_drop(true);
            if tokio::time::timeout(Duration::from_secs(120), cmd.output()).await.is_ok_and(|o| o.is_ok_and(|o| o.status.success())) {
                let _ = tx.send(HubMsg::Shared { task, at });
            }
        });
    }

    pub(super) fn shared(&mut self, id: &str, at: String) {
        if let Some(t) = self.tasks.get_mut(id).filter(|t| !t.state.finished()) {
            t.early = Some(at);
            self.task_saved(id);
        }
    }

    pub(super) fn stand_asked(&mut self, id: &str, on: Stands) -> Result<Response, RpcError> {
        if !crate::workers::is_worker(&self.cfg.paths.home) {
            return Err(RpcError::new(ErrorCode::Invalid, "tessel doesn't know that"));
        }
        let waited = self.tasks.get(id).is_some_and(board::finished_early);
        let Some(t) = self.tasks.get_mut(id) else { return Err(not_found_task(id)) };
        let new = t.state == TaskState::Draft && t.session.is_none();
        if new || t.stands.is_some() {
            t.stands = Some(on.clone());
        }
        let session = t.session;
        if waited
            && on.free
            && let Some(s) = session.filter(|s| self.sessions.get(s).is_some_and(|l| !l.state.turn_open()))
            && self.advance_fact(id, TaskState::Proving, Fact::new(Kind::Resumed, format!("“{}” is done: checking it on the final version", on.title))).is_ok()
        {
            self.bring_up_to_date(id, s);
        }
        self.task_saved(id);
        Ok(Response::Task { task: self.tasks[id].clone() })
    }

    pub(super) fn waits_for_first(&mut self, id: &str) -> bool {
        let Some(on) = self.tasks.get(id).and_then(|t| t.stands.clone()).filter(|s| !s.free) else { return false };
        let said = format!("{}“{}” has landed", board::FINISHED_EARLY, on.title);
        self.note(id, "tessel", said.clone());
        self.record(id, Kind::TurnEnded, said);
        true
    }

    pub(super) fn step_off(&mut self, id: &str, session: SessionId, files: &[String], onto: &str) {
        let Some(t) = self.tasks.get(id).cloned() else { return };
        let Some(on) = &t.stands else { return };
        let tries = t.notes.iter().filter(|n| n.by == "tessel" && n.text.starts_with(STEPS_OFF)).count();
        if tries < MOST_STEPS_OFF && self.tell_agent(session, crate::land::step_off_prompt(onto, on, files)) {
            let said = if files.is_empty() { STEPS_OFF.to_owned() } else { format!("{STEPS_OFF}, merging {}", files.join(", ")) };
            self.note(id, "tessel", said.clone());
            let _ = self.advance(id, TaskState::Running, Kind::Resumed, said);
        } else {
            self.hold(id, FailureClass::EnvBlocked, format!("its work couldn't be put on the final version of “{}”", on.title));
        }
        self.task_saved(id);
    }

    pub(super) fn starts_from(&self, id: &str) -> Option<Stands> {
        let t = self.tasks.get(id)?;
        if let Some(d) = board::stood_on(t, &self.tasks) {
            return Some(Stands { at: d.early.clone()?, task: d.id.clone(), title: d.title.clone(), free: false });
        }
        t.stands.clone().filter(|_| t.resume.is_some()).map(|s| Stands { free: self.tasks.get(&s.task).is_none_or(board::done), ..s })
    }

    pub(super) fn stands_tick(&mut self) {
        let Some(fleet) = self.fleet.clone().filter(|_| !crate::workers::is_worker(&self.cfg.paths.home)) else { return };
        let standing: Vec<String> = self.tasks.values().filter(|t| !t.state.finished() && t.stands.as_ref().is_some_and(|s| !s.free)).map(|t| t.id.clone()).collect();
        for id in standing {
            let (Some(t), Some(at)) = (self.tasks.get(&id).cloned(), self.placed.get(&id).cloned()) else { continue };
            let Some(on) = t.stands.clone() else { continue };
            let first = self.tasks.get(&on.task);
            if first.is_none_or(board::done) {
                if self.let_off.get(&id).is_none_or(|said| said.elapsed() >= SAY_AGAIN) {
                    self.let_off.insert(id.clone(), std::time::Instant::now());
                    let _ = fleet.send(Cmd::Act { worker: at.worker, remote: at.remote, act: TaskAct::Stand { on: Stands { free: true, ..on } } });
                }
            } else if board::finished_early(&t) && first.is_some_and(|d| matches!(d.state, TaskState::Review | TaskState::Landed)) {
                self.wait_for_others(&id);
            }
        }
        self.let_off.retain(|id, _| self.tasks.get(id).is_some_and(|t| !t.state.finished() && t.stands.is_some()));
        let over: Vec<(String, String, String)> = self
            .tasks
            .values()
            .filter(|t| t.state.finished() && board::done(t))
            .filter_map(|t| Some((t.id.clone(), t.repo.clone(), t.early.clone()?)))
            .filter(|(id, _, _)| !self.tasks.values().any(|x| !x.state.finished() && x.stands.as_ref().is_some_and(|s| s.task == *id)))
            .collect();
        for (id, repo, at) in over {
            if let Some(t) = self.tasks.get_mut(&id) {
                t.early = None;
            }
            self.task_saved(&id);
            crate::workers::forget_early(&self.cfg.paths.home, &repo, &at);
        }
    }
}

fn not_found_task(id: &str) -> RpcError {
    RpcError::new(ErrorCode::NotFound, format!("there's no task {id}"))
}
