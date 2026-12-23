use super::flow::Fact;
use super::*;
use crate::board;
use crate::walk::Next;
use tessel_proto::proof::{Finding, Tried};
use tessel_proto::task::{FailureClass, Task, TaskEventKind as Kind, TaskState};

const SAY_IT: &str = "asked its tester for the answer again";

pub struct Walked {
    pub tried: Vec<Tried>,
    pub found: Vec<Finding>,
    pub shots: Vec<String>,
    pub cost: f64,
    pub usage: tessel_proto::TurnUsage,
}

pub(super) fn walk_prompt(t: &Task) -> String {
    format!("{}\n\n{}", t.spec.trim(), crate::tryout::prompt(&t.accept, cfg!(target_os = "linux"), "$TESSEL_SHOTS", None))
}

const TIDYING: &str = "asked its planner to sort these out: ";

impl Hub {
    pub(super) fn goal_walks(&self, goal: &str) -> bool {
        self.tasks.get(goal).is_some_and(|t| self.walks(t) && !t.accept.is_empty())
    }

    fn planner_tidies(&mut self, goal: &Task, why: &str) -> bool {
        if !crate::board::factory(std::path::Path::new(&goal.repo)).decides_itself {
            return false;
        }
        let said = format!("{TIDYING}{why}");
        if goal.notes.iter().any(|n| n.by == "tessel" && n.text == said) {
            return true;
        }
        let kids: Vec<&Task> = self.tasks.values().filter(|t| t.parent.as_deref() == Some(goal.id.as_str())).collect();
        let text = crate::walk::tidy_prompt(goal, &kids);
        if self.foreman(goal.repo.clone(), text).is_err() {
            return false;
        }
        self.note(&goal.id, "tessel", said.clone());
        self.record(&goal.id, Kind::Edited, said);
        true
    }

    pub(super) fn goal_progress(&mut self, id: &str) {
        let Some(goal) = self.tasks.get(id).cloned() else { return };
        let waiting = goal.state == TaskState::Review && goal.ask.as_deref().is_some_and(|a| a.starts_with(crate::walk::UNMERGED));
        if goal.state != TaskState::Planned && !waiting {
            return;
        }
        let kids: Vec<&Task> = self.tasks.values().filter(|t| t.parent.as_deref() == Some(id)).collect();
        if kids.is_empty() {
            return;
        }
        let next = crate::walk::next(&goal, &kids);
        let last = kids.iter().filter(|t| t.walk && t.state == TaskState::Landed).max_by_key(|t| t.created_ms).map(|t| (t.tried.clone(), t.found.clone(), t.shots.clone()));
        let steps = kids.iter().filter(|t| !t.walk && t.state == TaskState::Landed).count();
        if let (Some((tried, found, shots)), Some(g)) = (last, self.tasks.get_mut(id)) {
            (g.tried, g.found, g.shots) = (tried, found, shots);
        }
        if waiting && !matches!(next, Next::Ask(_)) {
            self.plan_settled(id, "its pull requests merged".into());
        }
        match next {
            Next::Wait => {}
            Next::Walk => self.file_walk(id),
            Next::Fix(all) => {
                let said = format!("the walk found {} to fix: {}", if all.len() == 1 { "one thing".into() } else { format!("{} things", all.len()) }, all.iter().map(|f| f.title.as_str()).collect::<Vec<_>>().join("; "));
                self.note(id, "tessel", said.clone());
                self.record(id, Kind::SentBack, said);
                for f in all {
                    if let Err(e) = self.task_create(goal.repo.clone(), f.title, f.spec, Vec::new(), Some(id.to_owned()), true, None, false, f.accept) {
                        self.hold(id, FailureClass::Infra, format!("couldn't file what the walk found: {}", e.message));
                        break;
                    }
                }
            }
            Next::Ask(why) if waiting && goal.ask.as_deref() == Some(why.as_str()) => {}
            Next::Ask(why) if why.starts_with(crate::walk::UNMERGED) && self.planner_tidies(&goal, &why) => {}
            Next::Ask(why) => {
                let said = format!("{}: {why}", goal.title);
                self.hold(id, FailureClass::EnvBlocked, why);
                let mark = self.tasks.get(id).map(super::snooze::task_mark).unwrap_or_default();
                self.ping_person(said, super::calendar_state::About::Task { id: id.to_owned(), mark });
            }
            Next::Done(said) => {
                if let Some(g) = self.tasks.get_mut(id) {
                    g.landed = Some(format!("{steps} tasks"));
                }
                self.note(id, "tessel", said.clone());
                let _ = self.advance(id, TaskState::Landed, Kind::Landed, said);
                self.ask_rules(&goal);
                self.learn(&goal);
            }
        }
        self.task_saved(id);
    }

    fn learn(&mut self, goal: &Task) {
        if !crate::board::factory(std::path::Path::new(&goal.repo)).decides_itself {
            return;
        }
        let mut steps: Vec<&Task> = self.tasks.values().filter(|t| t.id == goal.id || t.parent.as_deref() == Some(goal.id.as_str())).collect();
        steps.sort_by_key(|t| t.created_ms);
        let backs = crate::learned::gather(steps.into_iter());
        let Some(prompt) = crate::learned::prompt(&goal.title, &backs, &crate::learned::load(&self.cfg.paths.home)) else { return };
        let mut job = tessel_agent::backend::Job::review(prompt, std::path::PathBuf::from(&goal.repo), &self.settings.role("review"));
        job.system = "You work out what a software factory should do differently next time, from what its checks sent back. Believe only what's written there and in the code.".into();
        job.lean = self.settings.lean_for("review");
        let (tx, backend, id, repo) = (self.tx.clone(), self.backend.clone(), goal.id.clone(), goal.repo.clone());
        tokio::spawn(async move {
            let result = match backend.job(job).await {
                Ok(r) => crate::learned::read(&r.text, &backs, &id, &repo, super::now_ms()).ok_or_else(|| "its answer couldn't be read".to_owned()),
                Err(e) => Err(format!("{e:#}")),
            };
            let _ = tx.send(HubMsg::Learned { goal: id, result });
        });
    }

    pub(super) fn learned(&mut self, goal: &str, result: Result<(Vec<tessel_proto::task::Learned>, Vec<String>), String>) {
        let said = match result.and_then(|(new, again)| crate::learned::keep(&self.cfg.paths.home, new, &again)) {
            Ok(0) => return,
            Ok(n) => format!("learned {} for next time from what the checks sent back", if n == 1 { "one thing".to_owned() } else { format!("{n} things") }),
            Err(e) => format!("couldn't learn from what the checks sent back: {e}"),
        };
        self.note(goal, "tessel", said);
        self.task_saved(goal);
    }

    fn ask_rules(&mut self, goal: &Task) {
        let since: Vec<_> = crate::lessons::load(&self.cfg.paths.home, &goal.repo).into_iter().filter(|l| l.at_ms >= goal.created_ms).collect();
        if !since.is_empty() {
            let _ = self.foreman(goal.repo.clone(), crate::lessons::ask_rules(&goal.title, &since));
        }
    }

    fn file_walk(&mut self, goal: &str) {
        let Some(g) = self.tasks.get(goal).cloned() else { return };
        let title: String = format!("Try “{}” from start to finish", g.title.chars().take(50).collect::<String>().trim());
        let spec = "Every step of this goal has landed. Before it counts as done, someone who hasn't seen the code uses the finished app. That's you.".to_owned();
        let made = self.task_create(g.repo.clone(), title, spec, Vec::new(), Some(goal.to_owned()), false, None, false, g.accept.clone());
        let Ok(Response::Task { task }) = made else {
            self.hold(goal, FailureClass::Infra, "couldn't file its final walk");
            return;
        };
        if let Some(t) = self.tasks.get_mut(&task.id) {
            t.walk = true;
        }
        let said = format!("all its steps landed: someone tries the finished app now ({})", task.id);
        self.note(goal, "tessel", said.clone());
        self.record(goal, Kind::Proof, said);
        let _ = self.advance(&task.id, TaskState::Ready, Kind::Ready, "ready to start");
        self.task_saved(&task.id);
        self.dispatch();
    }

    pub(super) fn walk_asked(&mut self, id: &str) -> Result<(), RpcError> {
        let refuse = |why: &str| Err(RpcError::new(ErrorCode::Conflict, why));
        if !self.tasks.get(id).is_some_and(|t| self.walks(t)) {
            return refuse("only a goal is walked");
        }
        if !self.goal_walks(id) {
            return refuse("it has no acceptance list to walk: record one first (op accept, items)");
        }
        if self.tasks.values().any(|t| t.parent.as_deref() == Some(id) && !t.state.finished()) {
            return refuse("it still has open steps: it's walked by itself once they've landed");
        }
        match self.tasks[id].state {
            TaskState::Review => self.plan_settled(id, "asked to walk it again".into()),
            TaskState::Planned => {}
            _ => return refuse("it isn't waiting for a walk"),
        }
        self.file_walk(id);
        Ok(())
    }

    pub(super) fn walk_turned(&mut self, id: &str, session: SessionId) {
        let Some(t) = self.tasks.get(id).cloned() else { return };
        let Some(live) = self.sessions.get(&session) else { return };
        let ws = std::path::PathBuf::from(&live.state.meta.cwd);
        let text = live.state.items().iter().rev().find_map(|i| match &i.body {
            tessel_proto::ItemBody::Text { text, .. } if !text.trim().is_empty() => Some(text.clone()),
            _ => None,
        });
        let text = text.unwrap_or_default();
        let told = crate::proof::json_tail(&text).is_some_and(|v| v.get("items").is_some_and(serde_json::Value::is_array));
        if !told && !t.notes.iter().any(|n| n.text == SAY_IT) && self.tell_agent(session, "End with the one ```json block you were asked for, with every item in it: what isn't in there counts as never tried. If you haven't tried them all yet, do that first.".into()) {
            self.note(id, "tessel", SAY_IT);
            self.task_saved(id);
            return;
        }
        let (tried, rough) = crate::tryout::parse(&t.accept, &text);
        if self.advance(id, TaskState::Proving, Kind::TurnEnded, "it tried everything: judging the screens it saw").is_err() {
            return;
        }
        let root = std::path::PathBuf::from(&t.repo);
        let dir = self.agent_shots(session);
        let places = crate::proof::Places {
            shots: Some(dir.clone()),
            look_model: self.settings.role("look"),
            look_lean: self.settings.lean_for("look"),
            taste: board::taste(&self.cfg.paths.home),
            ..Default::default()
        };
        let (tx, backend, task, goal) = (self.tx.clone(), self.backend.clone(), id.to_owned(), t.spec.clone());
        let about: String = t.accept.iter().map(|a| format!("- {}: {}\n", a.title, a.expect)).collect();
        tokio::spawn(async move {
            let shots = crate::proof::collect_shots(&dir);
            let (looked, mut cost, mut usage) = crate::proof::look_over(&backend, &ws, &root, &places, goal.clone(), &shots).await;
            let mut found = rough;
            found.extend(looked);
            let (found, more, tokens) = crate::proof::sort_out(&backend, &ws, &root, &places, &about, found).await;
            cost += more;
            usage.add(&tokens);
            let shots = shots.iter().map(|s| s.to_string_lossy().into_owned()).collect();
            let _ = tx.send(HubMsg::Walked { task, walked: Box::new(Walked { tried, found, shots, cost, usage }) });
        });
        self.task_saved(id);
    }

    pub(super) fn walked(&mut self, id: String, w: Walked) {
        if self.tasks.get(&id).is_none_or(|t| t.state != TaskState::Proving) {
            return;
        }
        let works = w.tried.iter().filter(|t| t.ok).count();
        let said = format!("{works} of {} things work for real", w.tried.len());
        let t = self.tasks.get_mut(&id).unwrap();
        t.summary = Some(w.tried.iter().map(|x| format!("{}: {}. {}", x.title, x.word(), x.said)).collect::<Vec<_>>().join("\n\n"));
        (t.tried, t.found, t.shots) = (w.tried, w.found, w.shots);
        t.landed = Some("walk".into());
        t.proof_cost_usd += w.cost;
        let parent = t.parent.clone();
        self.meter_task(&id, "", &w.usage);
        self.note(&id, "tessel", said.clone());
        let _ = self.advance(&id, TaskState::Landing, Kind::Proof, said.clone());
        let _ = self.advance_fact(&id, TaskState::Landed, Fact::new(Kind::Landed, said));
        self.task_saved(&id);
        if let Some(p) = parent {
            self.parent_progress(&p);
        }
        self.dispatch();
    }
}
