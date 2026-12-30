use super::*;
use crate::board;
use crate::machine::{self, Bark};
use crate::store::EventRow;
use tessel_proto::task::{FailureClass, TaskEvent, TaskEventKind as Kind, TaskState};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Illegal {
    pub from: TaskState,
    pub to: TaskState,
}

pub(super) struct Fact {
    kind: Kind,
    detail: String,
    failure: Option<FailureClass>,
    cost: Option<f64>,
    extra: serde_json::Value,
}

impl Fact {
    pub(super) fn new(kind: Kind, detail: impl Into<String>) -> Self {
        Self { kind, detail: detail.into(), failure: None, cost: None, extra: serde_json::Value::Null }
    }

    pub(super) fn failed(mut self, class: impl Into<Option<FailureClass>>) -> Self {
        self.failure = class.into();
        self
    }

    pub(super) fn cost(mut self, usd: f64) -> Self {
        self.cost = (usd > 0.0).then_some(usd);
        self
    }

    pub(super) fn extra(mut self, extra: serde_json::Value) -> Self {
        self.extra = extra;
        self
    }

    pub(super) fn text(&self) -> &str {
        &self.detail
    }
}

pub(super) enum Retry {
    Tell { session: SessionId, text: String, at: TaskState, to: TaskState },
    Review(SessionId),
    Prove(SessionId),
    Land,
    Start,
    Place,
}

#[derive(Default)]
pub(super) struct Retrying {
    tries: u32,
    due: Option<(std::time::Instant, Retry)>,
}

pub(super) const CARRY_ON: &str = "tessel restarted while you worked. Carry on with the task where you left off; when it's done, commit, then stop.";
const START_OVER: &str = "You went quiet for a long time, so tessel stopped you. Pick the task up again from where the work stands: look at what's there, finish it, commit, then stop.";
const MOST_REFUSED: u32 = 5;
const REFUSED_WITHIN_MS: Millis = 10 * 60_000;
const NOBODY_ALLOWS: &str = "Nobody is here to approve this, so it's refused. Do it another way that needs no approval. If there is none, end your turn and say exactly what you need allowed and why.";
const NOBODY_ANSWERS: &str = "Nobody is here to answer. Decide it yourself from the task and the code, carry on, and say in your summary what you decided.";
const NUDGE: &str = "Nothing has happened for a while. If something is in your way, say what; otherwise carry on with the task, then commit and stop.";
const AFTER_LIMIT: &str = "The usage limit has reset. Carry on with the task where you left off; when it's done, commit, then stop.";
pub(super) const LIMIT_WAIT: &str = "Waiting for the usage limit to reset: it picks up again";

pub(super) fn limit_wait(now_ms: u64, reset_at: Option<i64>) -> std::time::Duration {
    let ms = match reset_at {
        Some(at) if at > 0 => (at as u64 * 1000).saturating_sub(now_ms) + 60_000,
        _ => 30 * 60_000,
    };
    std::time::Duration::from_millis(ms.clamp(60_000, 6 * 3_600_000))
}

pub(super) fn in_words(wait: std::time::Duration) -> String {
    let mins = wait.as_secs().div_ceil(60);
    match (mins / 60, mins % 60) {
        (0, m) => format!("in {m} min"),
        (h, 0) => format!("in {h} h"),
        (h, m) => format!("in {h} h {m} min"),
    }
}

const AFTER_ERROR: &str = "That turn stopped with an error. Carry on with the task where you left off; when it's done, commit, then stop.";

pub(super) fn with_tokens(kind: Kind, t: &tessel_proto::task::Task, extra: serde_json::Value) -> serde_json::Value {
    let closing = matches!(kind, Kind::Landed | Kind::Merged | Kind::Held | Kind::Escalated | Kind::SetAside | Kind::Dropped | Kind::Review);
    let Some(tokens) = t.tokens.filter(|_| closing) else { return extra };
    let mut out = match extra {
        serde_json::Value::Object(o) => o,
        _ => serde_json::Map::new(),
    };
    out.insert("tokens".into(), serde_json::json!(tokens));
    if let Some(w) = t.week_share {
        out.insert("week_share".into(), serde_json::json!(w));
    }
    serde_json::Value::Object(out)
}

impl Hub {
    fn log(&mut self, id: &str, from: Option<TaskState>, fact: Fact) {
        let Some(to) = self.tasks.get(id).map(|t| t.state) else { return };
        let seq = self.event_seqs.entry(id.to_owned()).or_insert(0);
        *seq += 1;
        self.next_event += 1;
        let event = TaskEvent { id: self.next_event, task_id: id.to_owned(), seq: *seq, at_ms: now_ms(), kind: fact.kind, from, to, detail: fact.detail, cost_usd: fact.cost, failure: fact.failure };
        let extra = match self.tasks.get(id) {
            Some(t) => with_tokens(fact.kind, t, fact.extra),
            None => fact.extra,
        };
        self.unsaved_events.entry(id.to_owned()).or_default().push(EventRow { event, build: self.cfg.build.clone(), extra });
    }

    pub(super) fn created(&mut self, id: &str, detail: impl Into<String>) {
        let extra = self.tasks.get(id).map(|t| serde_json::json!({"title": t.title, "repo": t.repo})).unwrap_or_default();
        self.log(id, None, Fact::new(Kind::Created, detail).extra(extra));
        self.task_saved(id);
    }

    pub(super) fn record(&mut self, id: &str, kind: Kind, detail: impl Into<String>) {
        self.record_fact(id, Fact::new(kind, detail));
    }

    pub(super) fn record_fact(&mut self, id: &str, fact: Fact) {
        let Some(from) = self.tasks.get(id).map(|t| t.state) else { return };
        self.log(id, Some(from), fact);
        self.task_saved(id);
    }

    pub(super) fn advance(&mut self, id: &str, to: TaskState, kind: Kind, detail: impl Into<String>) -> Result<(), Illegal> {
        self.advance_fact(id, to, Fact::new(kind, detail))
    }

    pub(super) fn advance_fact(&mut self, id: &str, to: TaskState, fact: Fact) -> Result<(), Illegal> {
        let Some(from) = self.tasks.get(id).map(|t| t.state) else { return Err(Illegal { from: TaskState::Unknown, to }) };
        if !machine::legal(from, to) {
            let detail = format!("refused to go from {} to {} ({}: {})", from.word(), to.word(), fact.kind.word(), fact.detail);
            eprintln!("tesseld: task {id}: {detail}");
            self.log(id, Some(from), Fact { kind: Kind::Illegal, detail, failure: None, cost: None, extra: serde_json::json!({"wanted": fact.kind.word()}) });
            self.task_saved(id);
            return Err(Illegal { from, to });
        }
        let Some(t) = self.tasks.get_mut(id) else { return Err(Illegal { from, to }) };
        t.state = to;
        if fact.failure.is_some() {
            t.failure = fact.failure;
        } else if matches!(to, TaskState::Ready | TaskState::Running | TaskState::Proving | TaskState::Landing | TaskState::Checking | TaskState::Landed) {
            t.failure = None;
        }
        if to != from {
            self.state_since.insert(id.to_owned(), now_ms());
            self.watch.remove(id);
            if matches!(to, TaskState::Review | TaskState::Landed | TaskState::Dropped | TaskState::Draft) {
                self.retries.remove(id);
                self.redo.remove(id);
            }
            if to.finished() {
                self.relanding.remove(id);
            }
        }
        self.log(id, Some(from), fact);
        self.task_saved(id);
        self.slack_moved(id, from);
        Ok(())
    }

    pub(super) fn retry_or(&mut self, id: &str, class: FailureClass, why: &str, retry: Retry) -> bool {
        if !class.retryable() {
            return false;
        }
        let r = self.retries.entry(id.to_owned()).or_default();
        if r.tries >= machine::MAX_RETRIES {
            return false;
        }
        let wait = machine::backoff(r.tries, machine::jitter());
        r.tries += 1;
        let n = r.tries;
        r.due = Some((std::time::Instant::now() + wait, retry));
        self.record_fact(id, Fact::new(Kind::Retried, format!("{why}: trying again in {} ms ({n} of {})", wait.as_millis(), machine::MAX_RETRIES)).failed(class));
        true
    }

    pub(super) fn place_again(&mut self, id: &str, why: &str) -> bool {
        let r = self.retries.entry(id.to_owned()).or_default();
        if r.tries >= machine::MAX_RETRIES {
            return false;
        }
        r.tries += 1;
        let n = r.tries;
        let wait = self.cfg.place_retry * n;
        r.due = Some((std::time::Instant::now() + wait, Retry::Place));
        self.record_fact(id, Fact::new(Kind::Retried, format!("{why}: trying again in {} s ({n} of {})", wait.as_secs(), machine::MAX_RETRIES)).failed(FailureClass::Infra));
        true
    }

    pub(super) fn wait_for_limit(&mut self, id: &str, session: SessionId, reset_at: Option<i64>) {
        let wait = limit_wait(now_ms(), reset_at);
        let r = self.retries.entry(id.to_owned()).or_default();
        r.due = Some((std::time::Instant::now() + wait, Retry::Tell { session, text: AFTER_LIMIT.into(), at: TaskState::Running, to: TaskState::Running }));
        let said = format!("{LIMIT_WAIT} {}", in_words(wait));
        self.note(id, "tessel", said.clone());
        self.record(id, Kind::Paused, said);
    }

    pub(super) fn task_works_in(&self, session: SessionId) -> bool {
        self.tasks.values().any(|t| t.session == Some(session) && t.state == TaskState::Running)
    }

    pub(super) fn task_will_tell(&self, session: SessionId) -> bool {
        self.tasks.values().filter(|t| t.session == Some(session) && !t.state.finished()).any(|t| self.retries.get(&t.id).is_some_and(|r| r.due.is_some()))
    }

    pub(super) fn wait_to_prove(&mut self, id: &str, session: SessionId) {
        let now = (now_ms() / 1000) as i64;
        let reset_at = self.usage.iter().filter(|w| w.used >= 0.95).filter_map(|w| w.resets_at).filter(|r| *r > now).max();
        let wait = limit_wait(now_ms(), reset_at);
        self.retries.entry(id.to_owned()).or_default().due = Some((std::time::Instant::now() + wait, Retry::Prove(session)));
        let said = format!("its reviewers wait for the usage limit to reset: checked again {}", in_words(wait));
        self.note(id, "tessel", said.clone());
        self.record(id, Kind::Paused, said);
        self.task_saved(id);
    }

    fn retry_tick(&mut self) {
        let now = std::time::Instant::now();
        let due: Vec<String> = self.retries.iter().filter(|(_, r)| r.due.as_ref().is_some_and(|(at, _)| *at <= now)).map(|(id, _)| id.clone()).collect();
        for id in due {
            let Some((_, what)) = self.retries.get_mut(&id).and_then(|r| r.due.take()) else { continue };
            let Some(state) = self.tasks.get(&id).map(|t| t.state) else { continue };
            match what {
                Retry::Tell { session, text, at, to } if state == at => {
                    if self.tell_agent(session, text.clone()) {
                        let _ = self.advance(&id, to, Kind::Retried, "tried again: its agent has it");
                    } else if !self.retry_or(&id, FailureClass::Infra, "its agent couldn't be reached", Retry::Tell { session, text, at, to }) {
                        self.hold(&id, FailureClass::Infra, format!("its agent couldn't be reached after {} tries", machine::MAX_RETRIES));
                    }
                }
                Retry::Review(session) if state == TaskState::Proving => match self.sessions.get(&session).and_then(|l| l.state.proof.clone()) {
                    Some(proof) => self.final_review(&id, session, &proof),
                    None => self.escalate(&id, Some(FailureClass::EnvBlocked), "Its proof is gone, so it can't be reviewed again.".into()),
                },
                Retry::Prove(session) if state == TaskState::Proving && !self.proving.contains(&session) => self.start_proof(session, false, false),
                Retry::Land if state == TaskState::Landing => {
                    self.land_queue.push_back(id.clone());
                    self.pump_land();
                }
                Retry::Start if state == TaskState::Running && self.tasks.get(&id).is_some_and(|t| t.session.is_none()) => self.start_task(&id),
                Retry::Place if state == TaskState::Running && !self.placed.contains_key(&id) => {
                    let _ = self.advance(&id, TaskState::Ready, Kind::Retried, "making another worker for it");
                    self.task_saved(&id);
                    self.dispatch();
                }
                _ => {}
            }
        }
    }

    pub(super) fn interrupt_session(&mut self, s: SessionId) -> bool {
        let grace = self.cfg.interrupt_grace.as_millis() as Millis;
        let Some(live) = self.sessions.get_mut(&s) else { return false };
        let Some(agent) = &live.agent else { return false };
        if !live.state.turn_open() {
            return false;
        }
        agent.interrupt();
        live.interrupt_deadline = Some(now_ms() + grace);
        true
    }

    pub(super) fn redo_turn(&mut self, id: &str, session: SessionId) -> bool {
        if !self.redo.remove(id) {
            return false;
        }
        if !self.tell_agent(session, START_OVER.into()) {
            self.redispatch(id, "its agent couldn't start over, so it starts again in a fresh workspace");
        }
        true
    }

    pub(super) fn redispatch(&mut self, id: &str, why: &str) {
        let attempts = self.tasks.get(id).map_or(0, |t| t.attempts);
        if attempts >= machine::MAX_RESTARTS {
            self.hold(id, FailureClass::Timeout, format!("{why}, but it has been started {attempts} times already"));
            return;
        }
        if let Some(t) = self.tasks.get_mut(id) {
            t.attempts += 1;
            t.session = None;
        }
        self.note(id, "tessel", why);
        if self.advance(id, TaskState::Ready, Kind::Recovered, why).is_ok() {
            self.dispatch();
        }
    }

    fn watchdog_tick(&mut self) {
        const ONE_CHECK_SECS: u64 = 75 * 60;
        let now = now_ms();
        let w = self.settings.watchdog.clone();
        let watched: Vec<(String, TaskState, Option<SessionId>, Millis)> = self
            .tasks
            .values()
            .filter(|t| matches!(t.state, TaskState::Running | TaskState::Proving | TaskState::Landing | TaskState::Checking))
            .filter(|t| !self.shooting.contains(&t.id) && !self.redo.contains(&t.id) && !self.placed.contains_key(&t.id))
            .filter(|t| !board::finished_early(t) || t.session.and_then(|s| self.sessions.get(&s)).is_some_and(|l| l.state.turn_open()))
            .filter(|t| !self.after_setup.values().any(|w| w.0 == t.id))
            .filter(|t| !t.session.is_some_and(|s| self.at_page(s) && self.sessions.get(&s).is_some_and(|l| !l.state.turn_open())))
            .filter(|t| t.session.and_then(|s| self.sessions.get(&s)).is_none_or(|l| l.state.pending().is_empty()))
            .filter(|t| self.retries.get(&t.id).is_none_or(|r| r.due.is_none()))
            .filter(|t| t.state != TaskState::Landing || self.landing.as_deref() == Some(t.id.as_str()))
            .map(|t| (t.id.clone(), t.state, t.session, if t.state == TaskState::Landing { self.landing_at } else { self.state_since.get(&t.id).copied().unwrap_or(t.updated_ms) }))
            .collect();
        for (id, state, session, since) in watched {
            let active = session.and_then(|s| self.sessions.get(&s)).map_or(0, |l| l.state.last_output_ms());
            let mut mark = self.watch.get(&id).copied().unwrap_or_default();
            if mark.nudged.is_some_and(|n| active > n + 1000) {
                mark.nudged = None;
            }
            self.watch.insert(id.clone(), mark);
            let mut w = w.clone();
            if state == TaskState::Landing && w.landing_secs > 0 {
                w.landing_secs += if self.landing_checks { ONE_CHECK_SECS } else { 0 };
            }
            let Some(bark) = machine::watchdog(state, now, since, active, mark, &w) else { continue };
            match (bark, session) {
                (Bark::Nudge, Some(s)) => {
                    self.watch.entry(id.clone()).or_default().nudged = Some(now_ms());
                    let told = self.tell_agent(s, NUDGE.into());
                    let said = if told { "nudged its agent" } else { "its agent couldn't be nudged" };
                    self.record(&id, Kind::Watchdog, format!("nothing happened for {}: {said}", machine::minutes(w.quiet_secs)));
                }
                (Bark::Nudge, None) => {
                    self.watch.entry(id.clone()).or_default().nudged = Some(now_ms());
                    self.record(&id, Kind::Watchdog, format!("its workspace hasn't come in {}", machine::minutes(w.quiet_secs)));
                }
                (Bark::Retry, Some(s)) => {
                    let attempts = self.tasks.get(&id).map_or(0, |t| t.attempts);
                    if attempts >= machine::MAX_RESTARTS {
                        self.record(&id, Kind::Watchdog, format!("its agent went quiet again after {attempts} tries"));
                        self.interrupt_session(s);
                        self.hold(&id, FailureClass::Timeout, format!("its agent kept going quiet ({attempts} tries)"));
                        continue;
                    }
                    self.watch.remove(&id);
                    let quiet = machine::minutes(w.nudge_secs);
                    let how = if self.interrupt_session(s) {
                        self.redo.insert(id.clone());
                        "interrupted its agent to start over"
                    } else if self.tell_agent(s, START_OVER.into()) {
                        "told its agent to start over"
                    } else {
                        self.record(&id, Kind::Watchdog, format!("still nothing {quiet} after the nudge, and its agent can't be reached"));
                        self.redispatch(&id, "its agent stopped answering: starting it again in a fresh workspace");
                        continue;
                    };
                    if let Some(t) = self.tasks.get_mut(&id) {
                        t.attempts += 1;
                    }
                    self.record(&id, Kind::Watchdog, format!("still nothing {quiet} after the nudge: {how} (attempt {})", attempts + 1));
                }
                (Bark::Retry, None) => {
                    self.record(&id, Kind::Watchdog, "its workspace never came");
                    self.hold(&id, FailureClass::Infra, "its workspace never came");
                }
                (Bark::RestartProof, _) => {
                    self.watch.entry(id.clone()).or_default().restarted = Some(now_ms());
                    match session.filter(|s| self.sessions.contains_key(s)) {
                        Some(s) => {
                            self.proof_floor.insert(s, now_ms());
                            self.cancel_proof(s);
                            self.record(&id, Kind::Watchdog, format!("its proof ran over {}: started it again", machine::minutes(w.proving_secs)));
                            self.start_proof(s, false, false);
                        }
                        None => {
                            self.record(&id, Kind::Watchdog, format!("its proof ran over {} and its workspace is gone", machine::minutes(w.proving_secs)));
                            self.hold(&id, FailureClass::EnvBlocked, "its workspace is gone, so it can't be proved");
                        }
                    }
                }
                (Bark::Hold, _) => {
                    let (what, secs) = match state {
                        TaskState::Proving => ("its proof ran over twice", w.proving_secs * 2),
                        TaskState::Landing => ("landing it took too long", w.landing_secs),
                        _ => ("its checks on GitHub took too long", w.checking_secs),
                    };
                    let why = format!("{what} ({})", machine::minutes(secs));
                    self.record(&id, Kind::Watchdog, format!("{why}: held it"));
                    let failure = FailureClass::Timeout;
                    if state == TaskState::Landing && self.landing.as_deref() == Some(id.as_str()) {
                        if let Some(job) = self.land_job.take() {
                            job.abort();
                        }
                        self.landing = None;
                        if let Some(ws) = session.and_then(|s| self.sessions.get(&s)).map(|l| std::path::PathBuf::from(&l.state.meta.cwd)) {
                            tokio::spawn(async move {
                                for op in ["cherry-pick", "rebase", "merge"] {
                                    let _ = tokio::process::Command::new("git").arg("-C").arg(&ws).args([op, "--abort"]).output().await;
                                }
                            });
                        }
                    }
                    if state == TaskState::Proving
                        && let Some(s) = session
                    {
                        self.cancel_proof(s);
                    }
                    if state == TaskState::Checking {
                        self.ci_busy.remove(&id);
                    }
                    self.hold(&id, failure, why);
                    self.pump_land();
                }
            }
        }
    }

    fn answer_for_nobody(&mut self) {
        if !crate::workers::is_worker(&self.cfg.paths.home) {
            return;
        }
        let alone: Vec<(String, SessionId)> = self
            .tasks
            .values()
            .filter(|t| !t.state.finished())
            .filter_map(|t| Some((t.id.clone(), t.session?)))
            .filter(|(_, s)| !self.clients.values().any(|c| c.detail.contains(s)))
            .collect();
        for (id, session) in alone {
            if self.asks.keys().any(|(s, _)| *s == session) {
                self.let_go_of_asks(session, None, NOBODY_ANSWERS);
                self.record(&id, Kind::Watchdog, "its agent asked a question with nobody there: told it to decide");
            }
            let pending: Vec<tessel_proto::PermissionRequest> = self.sessions.get(&session).map(|l| l.state.pending().to_vec()).unwrap_or_default();
            for req in pending {
                let Some(agent) = self.sessions.get(&session).and_then(|l| l.agent.as_ref()) else { break };
                let question = req.is_question || req.plan.is_some();
                let decision = tessel_proto::PermissionDecision::Deny { message: if question { NOBODY_ANSWERS } else { NOBODY_ALLOWS }.into() };
                agent.answer(&req, &decision);
                let _ = self.apply(session, Input::Answered { request_id: req.request_id.clone(), decision });
                if question {
                    self.record(&id, Kind::Watchdog, "its agent asked a question with nobody there: told it to decide");
                    continue;
                }
                let wanted = crate::support::title(&req.tool, &req.input);
                let now = now_ms();
                let times = self.refused.get(&session).filter(|(_, at)| now.saturating_sub(*at) < REFUSED_WITHIN_MS).map_or(0, |(n, _)| *n) + 1;
                self.refused.insert(session, (times, now));
                self.record(&id, Kind::Watchdog, format!("its agent needs permission with nobody there to give it: {wanted} (refused {times} of {MOST_REFUSED})"));
                if times >= MOST_REFUSED {
                    self.refused.remove(&session);
                    self.interrupt_session(session);
                    self.hold(&id, FailureClass::EnvBlocked, format!("its agent isn't allowed to do what this needs: {wanted}"));
                    break;
                }
            }
        }
    }

    pub(super) fn factory_tick(&mut self) {
        self.answer_for_nobody();
        if self.settings.paused {
            return;
        }
        self.retry_tick();
        self.watchdog_tick();
        self.reads_tick();
        self.checks_tick();
    }

    pub(super) fn recover_tasks(&mut self) {
        for goal in self.tasks.values().filter(|t| t.plan && t.state == TaskState::Review).map(|t| t.id.clone()).collect::<Vec<_>>() {
            self.goal_again(&goal);
        }
        let building: Vec<String> = self.tasks.values().filter(|t| t.building.is_some()).map(|t| t.id.clone()).collect();
        for id in building {
            self.note(&id, "tessel", "tessel restarted while it tried the options");
            self.record(&id, Kind::Recovered, "tessel restarted while it tried the options: showing what was tried");
            self.swatch_done(&id);
            self.task_saved(&id);
        }
        let open: Vec<(String, TaskState)> = self.tasks.values().filter(|t| !t.state.finished() && !self.placed.contains_key(&t.id)).map(|t| (t.id.clone(), t.state)).collect();
        for (id, state) in open {
            let session = self.tasks.get(&id).and_then(|t| t.session);
            let live = session.filter(|s| self.sessions.get(s).is_some_and(|l| std::path::Path::new(&l.state.meta.cwd).is_dir()));
            match state {
                TaskState::Running => self.recover_running(&id, live),
                TaskState::Proving => match live {
                    Some(s) => {
                        self.record(&id, Kind::Recovered, "tessel restarted while it was being proved: proving it again");
                        if self.tasks.get(&id).is_some_and(|t| t.stands.is_some()) {
                            self.bring_up_to_date(&id, s);
                        } else if !self.proving.contains(&s) {
                            self.start_proof(s, false, false);
                        }
                    }
                    None => self.escalate(&id, Some(FailureClass::EnvBlocked), "tessel restarted while it was being checked, and its workspace is gone".into()),
                },
                TaskState::Landing => match live {
                    Some(_) => {
                        self.record(&id, Kind::Recovered, "tessel restarted while it was landing: checking whether it landed before landing it again");
                        self.relanding.insert(id.clone());
                        if !self.land_queue.contains(&id) {
                            self.land_queue.push_back(id.clone());
                        }
                    }
                    None => self.hold(&id, FailureClass::EnvBlocked, "tessel restarted while it was landing, and its workspace is gone"),
                },
                TaskState::Checking => {
                    self.ci_polled.remove(&id);
                    self.record(&id, Kind::Recovered, "tessel restarted while its checks ran: asking GitHub again");
                }
                TaskState::Planned => self.parent_progress(&id),
                _ => {}
            }
        }
        self.recheck_waiting();
        self.dispatch();
        self.pump_land();
    }

    fn recover_running(&mut self, id: &str, live: Option<SessionId>) {
        let Some(s) = live else {
            self.redispatch(id, "tessel restarted while it ran, and its workspace is gone: starting it again in a fresh one");
            return;
        };
        if self.sessions.get(&s).is_some_and(|l| !l.state.settled()) {
            self.record(id, Kind::Recovered, "tessel restarted while it ran: its agent is still at work");
            return;
        }
        if self.shooting.contains(id) {
            return;
        }
        let last = self.tasks.get(id).and_then(|t| t.notes.iter().rev().find(|n| n.by == "tessel")).map(|n| n.text.clone());
        if self.settings.paused {
            if last.as_deref() != Some(tasks::WAITING) && last.as_deref() != Some(tasks::PAUSED) {
                self.note(id, "tessel", tasks::PAUSED);
            }
            self.record(id, Kind::Recovered, "tessel restarted while it ran: it carries on when the factory resumes");
            return;
        }
        if self.tasks.get(id).is_some_and(board::finished_early) {
            self.record(id, Kind::Recovered, "tessel restarted after its agent finished: it still waits for the task it started from");
            return;
        }
        if last.as_deref() == Some(tasks::WAITING) {
            self.record(id, Kind::Recovered, "tessel restarted after its agent finished: proving it");
            if self.advance(id, TaskState::Proving, Kind::TurnEnded, "its agent had finished: proving it").is_ok() && !self.proving.contains(&s) {
                self.start_proof(s, false, false);
            }
            return;
        }
        if self.tell_agent(s, CARRY_ON.into()) {
            self.record(id, Kind::Recovered, "tessel restarted while its agent worked: told it to carry on");
        } else {
            self.redispatch(id, "tessel restarted while it ran, and its agent couldn't carry on: starting it again in a fresh workspace");
        }
    }

    pub(super) fn errored_turn(&mut self, id: &str, session: SessionId) {
        if !self.retry_or(id, FailureClass::ProviderTransient, "the agent stopped with an error", Retry::Tell { session, text: AFTER_ERROR.into(), at: TaskState::Running, to: TaskState::Running }) {
            self.hold(id, FailureClass::ProviderTransient, "the agent stopped with an error");
        }
    }

    pub(super) fn find_said(&mut self, client: ClientId, id: u64, text: String, limit: u32) {
        let (tx, store, unheard) = (self.tx.clone(), self.store.clone(), self.unheard(client));
        tokio::spawn(async move {
            let found = store.find(text, if limit == 0 { 30 } else { limit.min(200) }).await;
            let result = found.map(|all| all.into_iter().filter(|m| !unheard.contains(&m.session)).collect()).map(|messages| Response::Found { messages }).map_err(|e| RpcError::new(ErrorCode::Internal, format!("couldn't search the chats: {e:#}")));
            let _ = tx.send(HubMsg::Reply { client, id, result });
        });
    }

    pub(super) fn task_events(&mut self, client: ClientId, id: u64, since: Option<i64>, task: Option<String>, limit: u32) {
        let (tx, store) = (self.tx.clone(), self.store.clone());
        tokio::spawn(async move {
            let result = store.task_events(since, task, limit).await.map(|events| Response::TaskEvents { events }).map_err(|e| RpcError::new(ErrorCode::Internal, format!("couldn't read the task log: {e:#}")));
            let _ = tx.send(HubMsg::Reply { client, id, result });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limited_task_waits_for_the_reset_and_not_forever() {
        let now = 1_000_000_000;
        assert_eq!(limit_wait(now, Some(((now + 3_600_000) / 1000) as i64)), std::time::Duration::from_millis(3_660_000), "until the reset, and a minute more");
        assert_eq!(limit_wait(now, None), std::time::Duration::from_secs(30 * 60), "half an hour when nobody says when");
        assert_eq!(limit_wait(now, Some(1)), std::time::Duration::from_secs(60), "a reset already past: a minute");
        assert_eq!(limit_wait(now, Some(((now + 100 * 3_600_000) / 1000) as i64)), std::time::Duration::from_secs(6 * 3600), "never more than six hours before looking again");
        assert_eq!(in_words(std::time::Duration::from_secs(8040)), "in 2 h 14 min");
        assert_eq!(in_words(std::time::Duration::from_secs(60)), "in 1 min");
        assert_eq!(in_words(std::time::Duration::from_secs(7200)), "in 2 h");
    }

    #[test]
    fn a_task_s_tokens_go_with_the_events_that_close_it() {
        let mut t: tessel_proto::task::Task = serde_json::from_value(serde_json::json!({"id": "t1", "title": "x", "repo": "/r", "created_ms": 0, "updated_ms": 0})).unwrap();
        assert_eq!(with_tokens(Kind::Landed, &t, serde_json::Value::Null), serde_json::Value::Null, "nothing spent, nothing said");
        t.tokens = Some(tessel_proto::TurnUsage { input: 1, output: 2, cache_read: 3, cache_write: 4 });
        t.week_share = Some(0.004);
        let landed = with_tokens(Kind::Landed, &t, serde_json::json!({"verdict": "proven"}));
        assert_eq!(landed["tokens"]["output"], 2);
        assert_eq!(landed["week_share"], 0.004);
        assert_eq!(landed["verdict"], "proven");
        assert_eq!(with_tokens(Kind::Held, &t, serde_json::Value::Null)["tokens"]["cache_write"], 4);
        assert_eq!(with_tokens(Kind::Started, &t, serde_json::Value::Null), serde_json::Value::Null);
    }
}
