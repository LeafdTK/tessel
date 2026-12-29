use super::flow::Fact;
use super::*;
use crate::board::{self, Decision};
use tessel_proto::task::{TaskEventKind as Kind, TaskState};

const WORTH_IT: usize = 150;
const ASK_AGAIN: Duration = Duration::from_secs(5 * 60);

pub(super) type Early = Result<Option<(Decision, f64, tessel_proto::TurnUsage)>, String>;

#[derive(Default)]
pub(super) struct Reads {
    asked: HashMap<String, std::time::Instant>,
    busy: HashSet<String>,
    left: HashMap<String, String>,
}

impl Hub {
    pub(super) fn try_out(&mut self, client: ClientId, id: u64, session: SessionId) -> Option<Result<Response, RpcError>> {
        let Some(live) = self.sessions.get(&session) else { return Some(Err(not_found(session))) };
        if let Some(why) = self.chat_shut(session) {
            return Some(Err(RpcError::new(ErrorCode::Conflict, why)));
        }
        let ws = std::path::PathBuf::from(&live.state.meta.cwd);
        let root = live.state.meta.worktree.as_ref().map_or_else(|| ws.clone(), |w| std::path::PathBuf::from(&w.repo));
        let (tx, no_comments) = (self.tx.clone(), self.settings.no_comments);
        let job = tokio::spawn(async move {
            let text = crate::proof::so_far(&ws, &root, no_comments, now_ms(), crate::proof::QUICK).await.so_far();
            let _ = tx.send(HubMsg::Reply { client, id, result: Ok(Response::Said { text }) });
        });
        let jobs = self.proof_jobs.entry(session).or_default();
        jobs.retain(|j| !j.is_finished());
        jobs.push(job.abort_handle());
        if let Some(task) = self.tasks.values().find(|t| t.session == Some(session)).map(|t| t.id.clone()) {
            self.read_early(&task, true);
        }
        None
    }

    pub(super) fn reads_tick(&mut self) {
        let long = self.cfg.early_ms;
        let now = now_ms();
        let due: Vec<String> = self.tasks.values().filter(|t| t.state == TaskState::Running && now.saturating_sub(self.state_since.get(&t.id).copied().unwrap_or(now)) >= long).map(|t| t.id.clone()).collect();
        for id in due {
            self.read_early(&id, false);
        }
    }

    fn read_early(&mut self, id: &str, asked: bool) {
        if self.reads.busy.contains(id) || (!asked && self.reads.asked.get(id).is_some_and(|at| at.elapsed() < ASK_AGAIN)) || self.mode() == "me" {
            return;
        }
        let Some(t) = self.tasks.get(id).filter(|t| t.state == TaskState::Running && t.attempts == 0 && !t.plan && !t.walk && t.building.is_none() && t.outcome.is_none()).cloned() else { return };
        let had = t.notes.iter().any(|n| n.by == "tessel" && (n.text.starts_with(board::EARLY) || n.text.starts_with(board::EARLY_FINE) || n.text.starts_with(board::SENT_BACK)));
        if had || tessel_proto::task::hands_on(&t.spec) || tessel_proto::task::builds(&t.spec) {
            return;
        }
        let Some(live) = t.session.and_then(|s| self.sessions.get(&s)).filter(|l| l.state.turn_open()) else { return };
        self.reads.asked.insert(id.to_owned(), std::time::Instant::now());
        self.reads.busy.insert(id.to_owned());
        let ws = std::path::PathBuf::from(&live.state.meta.cwd);
        let mut bar = board::bar(&self.cfg.paths.home, Path::new(&t.repo), &ws, &[]);
        bar.trail = Vec::new();
        let (tx, backend, model, lean, task) = (self.tx.clone(), self.backend.clone(), self.settings.role("review"), self.settings.lean_for("review"), id.to_owned());
        tokio::spawn(async move {
            let result = async {
                let change = crate::proof::change(&ws).await?;
                if change.changed < WORTH_IT {
                    return Ok(None);
                }
                let diff = if lean.is_some() { board::lean_diff(&change.diff) } else { change.diff };
                let mut job = tessel_agent::backend::Job::review(board::knowing(&board::machines(Path::new(&t.repo)), &board::final_review_prompt(&t, board::SO_FAR, &diff, "full", "", &bar)), ws, &model);
                job.system = "You look at unfinished work early, so its author doesn't build on a mistake. Name only what would be costly to change later. Be specific and brief.".into();
                job.lean = lean;
                let r = backend.job(job).await.map_err(|e| format!("{e:#}"))?;
                board::decided(&r.text).map(|d| Some((d, r.cost_usd, r.usage)))
            }
            .await;
            let _ = tx.send(HubMsg::Early { task, result });
        });
    }

    pub(super) fn early_read(&mut self, id: String, result: Early) {
        self.reads.busy.remove(&id);
        let Ok(Some((decision, cost, used))) = result else { return };
        let Some(t) = self.tasks.get_mut(&id).filter(|t| !t.state.finished()) else { return };
        t.proof_cost_usd += cost;
        let (state, session) = (t.state, t.session);
        self.meter_task(&id, "", &used);
        let (why, change) = match decision {
            Decision::Change(why, change) => (why, change),
            Decision::Land(why) | Decision::Ask { why, .. } => {
                self.note(&id, "tessel", format!("{}{why}", board::EARLY_FINE));
                self.record_fact(&id, Fact::new(Kind::Review, format!("an early look found nothing to change: {why}")).cost(cost));
                self.task_saved(&id);
                return;
            }
        };
        self.note(&id, "tessel", format!("{}{why}", board::EARLY));
        self.record_fact(&id, Fact::new(Kind::Review, format!("an early look found something to change: {why}")).cost(cost));
        let said = format!("A reviewer read your work so far: {why}\n\n{change}\n\nThey haven't seen what you did since. Fix what's still true as you go on, and carry on with the task.");
        let working = state == TaskState::Running && session.and_then(|s| self.sessions.get(&s)).is_some_and(|l| l.state.turn_open());
        if !working || !session.is_some_and(|s| self.tell_agent(s, said.clone())) {
            self.reads.left.insert(id.clone(), said);
        }
        self.task_saved(&id);
    }

    pub(super) fn found_early(&mut self, id: &str) -> String {
        self.reads.left.remove(id).map(|said| format!("\n\n{said}")).unwrap_or_default()
    }
}
