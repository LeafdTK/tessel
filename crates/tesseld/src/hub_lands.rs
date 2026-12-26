use super::flow::Fact;
use super::*;
use crate::board::{self, Land};
use tessel_proto::task::{Also, FailureClass, Risk, Task, TaskAct, TaskEventKind as Kind, TaskState, land_asked, land_word};

const COULDNT_OPEN: &str = "couldn't open its pull request";

pub(super) type Opened = Result<Vec<(String, String)>, String>;

fn onto_of(goal: &Task) -> String {
    goal.onto.clone().unwrap_or_else(|| {
        let name: String = crate::worktree::slug(&goal.title).chars().take(40).collect();
        let name = name.trim_matches('-');
        if name.is_empty() { format!("goal/{}", goal.id) } else { format!("goal/{name}-{}", goal.id) }
    })
}

impl Hub {
    fn said_lands(&self, t: &Task) -> Option<String> {
        if let Some(own) = t.land.clone().filter(|l| !l.trim().is_empty()) {
            return Some(own);
        }
        let goal = self.tasks.get(t.parent.as_ref()?)?;
        let land = self.lands(goal);
        if goal.onto.is_some() || self.gathers(goal, &land) { Some(format!("branch:{}", onto_of(goal))) } else { self.said_lands(goal) }
    }

    pub(super) fn lands(&self, t: &Task) -> String {
        self.said_lands(t).unwrap_or_else(|| {
            let f = board::factory(Path::new(&t.repo));
            let merges = f.merge_auto && self.settings.land == "open";
            f.lands.unwrap_or_else(|| if merges { "pr".into() } else { self.settings.land.clone() })
        })
    }

    fn gathers(&self, goal: &Task, land: &str) -> bool {
        match land {
            "open" | "keep" => true,
            "pr" => {
                let f = board::factory(Path::new(&goal.repo));
                !f.decides_itself && !board::merges(None, &f, self.settings.auto_merge, Some(Risk::Low))
            }
            _ => false,
        }
    }

    pub(super) fn finishes(&self, t: &Task) -> String {
        match self.lands(t) {
            l if board::parse_land(&l) == Land::PullRequest => {
                let merges = board::merges(Some(&self.merges_as(t)), &board::factory(Path::new(&t.repo)), self.settings.auto_merge, Some(Risk::Low));
                if merges { "merge".into() } else { "open".into() }
            }
            l => l,
        }
    }

    pub(super) fn listed(&self, t: &Task) -> Task {
        let mut shown = board::for_a_list(t, now_ms());
        if !t.walk && !t.state.finished() {
            shown.finish = Some(self.finishes(t));
        }
        shown
    }

    pub(super) fn lands_of(&self, id: &str) -> Option<String> {
        self.tasks.get(id).map(|t| self.lands(t))
    }

    pub(super) fn merges_as(&self, t: &Task) -> String {
        self.said_lands(t).unwrap_or_else(|| Some(self.lands(t)).filter(|l| l != "main").unwrap_or_else(|| "pr".into()))
    }

    pub(super) fn gather(&mut self, step: &str) {
        let Some(goal) = self.tasks.get(step).filter(|t| t.land.is_none()).and_then(|t| self.tasks.get(t.parent.as_ref()?)) else { return };
        if goal.onto.is_some() || !self.gathers(goal, &self.lands(goal)) {
            return;
        }
        let (id, onto) = (goal.id.clone(), onto_of(goal));
        if let Some(g) = self.tasks.get_mut(&id) {
            g.onto = Some(onto.clone());
        }
        self.record(&id, Kind::Edited, format!("its steps gather on the branch {onto}"));
        self.task_saved(&id);
    }

    pub(super) fn lands_asked(&mut self, id: &str, land: &str) -> Result<Response, RpcError> {
        let refuse = |why: String| Err(RpcError::new(ErrorCode::Conflict, why));
        let land = land_asked(land).map_err(|e| RpcError::new(ErrorCode::Invalid, e))?;
        let Some(t) = self.tasks.get(id).cloned() else { return Err(RpcError::new(ErrorCode::NotFound, format!("there's no task {id}"))) };
        let opened = t.pr.is_some() && matches!(t.state, TaskState::Checking | TaskState::Landed);
        match (t.state, land.as_deref()) {
            _ if t.walk => return refuse("it only tries what was built: there's nothing to merge".into()),
            (TaskState::Dropped, _) => return refuse("it was dropped".into()),
            (TaskState::Landed, _) if !opened || t.landed.is_some() => return refuse("it's already finished".into()),
            (TaskState::Landing, _) => return refuse("it's finishing right now".into()),
            (_, Some(l)) if opened && (l == "keep" || l.starts_with("branch:")) => return refuse("its pull request is already open: merge it, leave it open, or drop the task".into()),
            (_, Some(l)) if l.starts_with("branch:") && t.onto.is_some() => return refuse(format!("its steps already gather on {}", onto_of(&t))),
            _ => {}
        }
        if t.land != land {
            if let Some(task) = self.tasks.get_mut(id) {
                task.land = land;
            }
            let now = self.tasks.get(id).map(|t| self.finishes(t)).unwrap_or_default();
            self.record(id, Kind::Edited, format!("when it's done: {}", land_word(&now).to_lowercase()));
            self.ci_polled.remove(id);
            let steps: Vec<String> = self.tasks.values().filter(|k| k.id == id || (k.parent.as_deref() == Some(id) && k.land.is_none() && !k.state.finished())).map(|k| k.id.clone()).collect();
            for step in steps {
                if let (Some(at), Some(fleet), Some(land)) = (self.placed.get(&step), &self.fleet, self.lands_of(&step)) {
                    let _ = fleet.send(crate::workers::Cmd::Act { worker: at.worker.clone(), remote: at.remote.clone(), act: TaskAct::Lands { land } });
                }
            }
        }
        self.open_again(id);
        self.task_saved(id);
        self.dispatch();
        Ok(Response::Task { task: self.tasks[id].clone() })
    }

    pub(super) fn open_again(&mut self, id: &str) -> bool {
        let stuck = self.tasks.get(id).is_some_and(|t| t.onto.is_some() && t.state == TaskState::Review && t.ask.as_deref().is_some_and(|a| a.starts_with(COULDNT_OPEN)));
        if stuck {
            self.plan_settled(id, "trying again to open its pull request".into());
            self.parent_progress(id);
        }
        stuck
    }

    pub(super) fn goal_done(&mut self, id: &str, said: String, steps: usize) -> bool {
        let Some(goal) = self.tasks.get(id).cloned() else { return false };
        if self.goals_opening.contains(id) {
            return false;
        }
        let land = self.lands(&goal);
        let web = crate::ship::web_url(&goal.repo);
        let Some(onto) = goal.onto.clone().filter(|_| land != "keep" && web.is_some()) else {
            if let Some(g) = self.tasks.get_mut(id) {
                g.landed = Some(goal.onto.clone().unwrap_or_else(|| format!("{steps} tasks")));
                g.link = goal.onto.as_ref().zip(web.as_ref()).map(|(b, u)| format!("{u}/tree/{b}")).or(g.link.take());
            }
            self.note(id, "tessel", said.clone());
            if let Some(b) = &goal.onto {
                let kept = format!("Everything is on the branch {b}, not merged.");
                self.note(id, "tessel", kept.clone());
                self.slack_says(id, kept);
            }
            let _ = self.advance(id, TaskState::Landed, Kind::Landed, said);
            return true;
        };
        self.goals_opening.insert(id.to_owned());
        let kids: Vec<&Task> = self.tasks.values().filter(|t| t.parent.as_deref() == Some(id) && !t.walk && t.state == TaskState::Landed).collect();
        let mut repos = vec![goal.repo.clone()];
        for a in kids.iter().flat_map(|k| &k.also) {
            if !repos.contains(&a.repo) {
                repos.push(a.repo.clone());
            }
        }
        let shots: Vec<String> = if goal.shots.is_empty() { kids.iter().flat_map(|k| k.shots.iter().cloned()).collect() } else { goal.shots.clone() };
        let mut told = goal.clone();
        let list: String = kids.iter().map(|k| format!("- {}\n", k.title)).collect();
        told.summary = Some([goal.about.clone().unwrap_or_default(), list].join("\n\n").trim().to_owned());
        let proof = tessel_proto::proof::Proof { tried: goal.tried.clone(), ..Default::default() };
        let (tx, goal) = (self.tx.clone(), id.to_owned());
        let format = crate::evidence::format_for(Path::new(&told.repo), &self.settings.pr_format);
        tokio::spawn(async move {
            let shots = crate::evidence::publish(Path::new(&told.repo), &web.unwrap_or_default(), &told.id, &shots).await;
            let body = crate::evidence::body(&format, &told, Some(&proof), &shots, 0);
            let mut opened = Vec::new();
            let mut result = Ok(());
            for repo in repos {
                match crate::ship::open_from(Path::new(&repo), &onto, &told.title, &body).await {
                    Ok(url) => opened.push((repo, url)),
                    Err(e) => {
                        result = Err(e);
                        break;
                    }
                }
            }
            if opened.len() > 1 {
                let urls: Vec<String> = opened.iter().map(|(_, u)| u.clone()).collect();
                crate::ci::link_prs(Path::new(&told.repo), &urls).await;
            }
            let _ = tx.send(HubMsg::GoalOpened { goal, said, result: result.map(|()| opened) });
        });
        false
    }

    pub(super) fn goal_opened(&mut self, id: &str, said: String, result: Opened) {
        self.goals_opening.remove(id);
        let Some(goal) = self.tasks.get(id).filter(|t| t.state == TaskState::Planned).cloned() else { return };
        match result {
            Err(e) => self.hold(id, FailureClass::EnvBlocked, format!("{COULDNT_OPEN}: {}. Everything is on the branch {}.", e.lines().last().unwrap_or(&e).trim().trim_end_matches('.'), onto_of(&goal))),
            Ok(opened) => {
                let mut opened = opened.into_iter();
                let Some((_, url)) = opened.next() else { return };
                if let Some(g) = self.tasks.get_mut(id) {
                    g.pr = Some(url.clone());
                    g.also = opened.map(|(repo, pr)| Also { repo, ws: None, pr: Some(pr) }).collect();
                }
                self.ci_polled.remove(id);
                self.note(id, "tessel", said);
                self.github_says(id, format!("Opened {url}"));
                self.slack_opened(id, &url);
                let _ = self.advance_fact(id, TaskState::Landed, Fact::new(Kind::OpenedPr, format!("Opened one pull request with everything: {url}")).extra(serde_json::json!({"pr": url})));
                self.goal_learns(&goal);
            }
        }
        self.task_saved(id);
        self.dispatch();
    }

    pub(super) fn onto_branch(&self, id: &str) -> Option<String> {
        match board::parse_land(&self.lands_of(id)?) {
            Land::Branch(b) => Some(b),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_goals_branch_is_named_after_it_and_keeps_its_name() {
        let mut goal: Task = serde_json::from_value(serde_json::json!({"id": "tab12", "title": "Notes on deployments, databases and scheduled jobs", "repo": "/r", "created_ms": 1, "updated_ms": 1})).unwrap();
        let name = onto_of(&goal);
        assert!(name.starts_with("goal/notes-on-deployments") && name.ends_with("-tab12"), "{name}");
        assert_eq!(land_asked(&format!("branch:{name}")).unwrap().as_deref(), Some(format!("branch:{name}").as_str()));
        goal.onto = Some(name.clone());
        goal.title = "Something else".into();
        assert_eq!(onto_of(&goal), name);
    }
}
