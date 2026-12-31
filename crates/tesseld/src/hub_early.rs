use super::flow::Fact;
use super::*;
use crate::board::{self, Decision};
use tessel_proto::task::{TaskEventKind as Kind, TaskState};

const WORTH_IT: usize = 150;
const ASK_AGAIN: Duration = Duration::from_secs(5 * 60);
const MEASURE_AGAIN: Duration = Duration::from_secs(3 * 60);

pub(super) type Early = Result<Option<(Decision, f64, tessel_proto::TurnUsage)>, String>;

#[derive(Default)]
pub(super) struct Reads {
    asked: HashMap<String, std::time::Instant>,
    busy: HashSet<String>,
    measured: HashMap<String, std::time::Instant>,
    settled: HashSet<String>,
    left: HashMap<String, String>,
}

async fn suites_there(helpers: &crate::split::Helpers, ws: &Path, root: &Path, session: SessionId, going: Option<String>, quick: Arc<std::sync::atomic::AtomicUsize>, tx: &mpsc::UnboundedSender<HubMsg>) -> Option<String> {
    let verify = crate::rules::at_landing(root, ws).verify;
    let heavy: Vec<String> = crate::split::heavy(ws, &verify).into_iter().map(|h| h.command).collect();
    if heavy.is_empty() {
        return None;
    }
    let Some(mut known) = crate::passed::here(ws).await else {
        return Some("Commit your work and call this again: tessel then runs the whole browser suites too, on other computers, while you carry on.".into());
    };
    if let Some(tree) = going {
        let which = if tree == known.tree { "this commit" } else { "an earlier commit of yours, and aren't stopped for this one" };
        return Some(format!("The browser suites are still running on other computers for {which}. Each failure comes to you as a message when it's found, and one more when all are done: call this again after that."));
    }
    let change = crate::proof::change(ws).await.ok()?;
    crate::reach::settle(ws, &heavy, &change.base, &mut known).await;
    let due = known.due(&heavy);
    if due.is_empty() {
        let skipped = heavy.iter().all(|c| known.already(c).output.starts_with(tessel_proto::proof::NOT_REACHED));
        return Some(if skipped { "Nothing else in the browser suites can notice this change, so they don't run for it.".into() } else { format!("All {} browser suites passed on this exact code already.", heavy.len()) });
    }
    let mut away = helpers.start(ws, root, &crate::land::with_installs(&verify, &due)).await?;
    if !away.lent().await {
        return None;
    }
    let (tree, sha, n) = (known.tree.clone(), change.head.clone(), due.len());
    let suites = crate::split::Suites { ws: ws.to_owned(), root: root.to_owned(), verify, base: change.base, changed: change.paths, sha, known };
    let (ended, done) = tokio::sync::watch::channel(false);
    let (out, at) = (tx.clone(), tree.clone());
    let commands = away.sent();
    let job = tokio::spawn(async move {
        let sha = suites.sha.clone();
        let part = |text: String| drop(out.send(HubMsg::Tried { session, tree: at.clone(), text, over: false, good: None }));
        let (text, problems) = suites.run(away, part).await;
        let good = problems.is_some_and(|n| n + quick.load(std::sync::atomic::Ordering::Relaxed) <= board::FEW_KINDS).then_some(sha);
        let _ = ended.send(true);
        let _ = out.send(HubMsg::Tried { session, tree: at.clone(), text, over: true, good });
    });
    let _ = tx.send(HubMsg::Trying { session, trying: std::sync::Arc::new(crate::split::Trying { tree, commands, done, stop: job.abort_handle() }) });
    Some(format!("{n} browser suites are running on other computers for this commit, usually about 10 minutes. Each failure comes to you as a message when it's found: carry on, and don't run them yourself."))
}

impl Hub {
    pub(super) fn try_out(&mut self, client: ClientId, id: u64, session: SessionId) -> Option<Result<Response, RpcError>> {
        let Some(live) = self.sessions.get(&session) else { return Some(Err(not_found(session))) };
        if let Some(why) = self.chat_shut(session) {
            return Some(Err(RpcError::new(ErrorCode::Conflict, why)));
        }
        let ws = std::path::PathBuf::from(&live.state.meta.cwd);
        let root = live.state.meta.worktree.as_ref().map_or_else(|| ws.clone(), |w| std::path::PathBuf::from(&w.repo));
        let (tx, no_comments, helpers) = (self.tx.clone(), self.settings.no_comments, self.helpers());
        let going = self.tries.get(&session).filter(|t| !*t.done.borrow()).map(|t| t.tree.clone());
        let job = tokio::spawn(async move {
            let quick = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let heavy = match &helpers {
                Some(h) => suites_there(h, &ws, &root, session, going, quick.clone(), &tx).await,
                None => None,
            };
            let so_far = crate::proof::so_far(&ws, &root, no_comments, now_ms(), crate::proof::QUICK, helpers.is_none() || heavy.is_none()).await;
            quick.store(board::problems(&so_far).len(), std::sync::atomic::Ordering::Relaxed);
            let mut text = so_far.so_far();
            if let Some(heavy) = heavy {
                text = format!("{}\n\n{heavy}", text.trim_end());
            }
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

    pub(super) fn tried(&mut self, session: SessionId, tree: &str, text: String, over: bool, good: Option<String>) {
        if self.tries.get(&session).is_none_or(|t| t.tree != tree) {
            return;
        }
        if over {
            self.tries.remove(&session);
        }
        if let Some((sha, id)) = good.zip(self.tasks.values().find(|t| t.session == Some(session) && !t.state.finished()).map(|t| t.id.clone())) {
            self.share_at(&id, sha);
        }
        let working = self.tasks.values().any(|t| t.session == Some(session) && t.state == TaskState::Running) && self.sessions.get(&session).is_some_and(|l| l.state.turn_open());
        if working {
            self.tell_agent(session, text);
        }
    }

    pub(super) fn footprint(&mut self, id: &str, changes: Vec<tessel_proto::task::FileStat>) {
        if let Some(t) = self.tasks.get_mut(id).filter(|t| t.state == TaskState::Running && t.attempts == 0 && t.changes != changes) {
            let before = std::mem::replace(&mut t.changes, changes);
            self.task_saved(id);
            self.first_look(id, &before);
        }
    }

    fn measure(&mut self) {
        let (now, settles) = (now_ms(), self.cfg.settles_ms);
        let (tasks, reads) = (&self.tasks, &mut self.reads);
        reads.measured.retain(|id, _| tasks.get(id).is_some_and(|t| t.state == TaskState::Running));
        let due: Vec<(String, std::path::PathBuf)> = tasks
            .values()
            .filter(|t| t.state == TaskState::Running && t.attempts == 0 && !t.plan && !t.walk && !tessel_proto::task::hands_on(&t.spec) && !self.placed.contains_key(&t.id))
            .filter(|t| now.saturating_sub(self.state_since.get(&t.id).copied().unwrap_or(now)) >= settles && reads.measured.get(&t.id).is_none_or(|at| at.elapsed() >= MEASURE_AGAIN))
            .filter_map(|t| Some((t.id.clone(), std::path::PathBuf::from(&self.sessions.get(&t.session?)?.state.meta.cwd))))
            .collect();
        for (task, ws) in due {
            reads.measured.insert(task.clone(), std::time::Instant::now());
            let tx = self.tx.clone();
            tokio::spawn(async move {
                if let Ok(change) = crate::proof::change(&ws).await {
                    let _ = tx.send(HubMsg::Footprint { task, changes: crate::proof::file_stats(&change.diff) });
                }
            });
        }
    }

    pub(super) fn settled(&self) -> HashSet<String> {
        let (now, settles) = (now_ms(), self.cfg.settles_ms + MEASURE_AGAIN.as_millis() as u64 / 2);
        self.tasks.values().filter(|t| t.state == TaskState::Running && now.saturating_sub(self.state_since.get(&t.id).copied().unwrap_or(now)) >= settles).map(|t| t.id.clone()).collect()
    }

    pub(super) fn reads_tick(&mut self) {
        self.measure();
        let settled = self.settled();
        if settled != self.reads.settled {
            self.reads.settled = settled;
            self.dispatch();
        }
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
                let _ = tx.send(HubMsg::Footprint { task: task.clone(), changes: crate::proof::file_stats(&change.diff) });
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
