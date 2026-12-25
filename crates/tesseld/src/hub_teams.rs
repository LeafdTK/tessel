use super::*;
use std::collections::{BTreeMap, BTreeSet};
use tessel_proto::team::{Team, split};
use tessel_proto::{ItemBody, Pick, Workflow};

const CHAIN_MAX: usize = 3;
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
const RUNS_A_DAY: u32 = 20;
const SAID_MAX: usize = 4000;

fn leads_path(home: &Path) -> std::path::PathBuf {
    home.join("team-leads.json")
}

fn load_leads(home: &Path) -> BTreeMap<String, SessionId> {
    std::fs::read(leads_path(home)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn no(why: impl Into<String>) -> RpcError {
    RpcError::new(ErrorCode::Conflict, why)
}

fn given(w: &Workflow, with: BTreeMap<String, String>) -> Result<BTreeMap<String, Pick>, RpcError> {
    let mut picked: BTreeMap<String, Pick> =
        w.inputs.iter().filter_map(|i| i.default.as_ref().map(|d| (i.id.clone(), Pick { value: d.clone(), label: crate::workflow::plain(d) }))).collect();
    for (k, v) in with {
        if !w.inputs.iter().any(|i| i.id == k) {
            let takes: Vec<&str> = w.inputs.iter().map(|i| i.id.as_str()).collect();
            return Err(RpcError::new(ErrorCode::Invalid, format!("{} doesn't take \"{k}\". {}", w.id, if takes.is_empty() { "it takes nothing".into() } else { format!("it takes: {}", takes.join(", ")) })));
        }
        picked.insert(k, Pick { value: serde_json::Value::String(v.clone()), label: v });
    }
    Ok(picked)
}

impl Hub {
    pub(super) fn asking_agent(&self, client: ClientId) -> Option<SessionId> {
        self.clients.get(&client).filter(|c| !c.person).and_then(|c| c.chat).map(crate::peer::Chat::session)
    }

    fn a_person(&self, client: ClientId) -> bool {
        self.clients.get(&client).is_some_and(|c| c.person)
    }

    fn named_team(&self, session: SessionId) -> Option<(String, Option<String>)> {
        let team = self.sessions.get(&session)?.state.meta.team.as_deref()?;
        Some(match team.split_once('/') {
            Some((t, by)) => (t.to_owned(), Some(by.to_owned())),
            None => (team.to_owned(), None),
        })
    }

    pub(super) fn team_of(&self, session: SessionId) -> Result<Option<(Team, Option<String>)>, RpcError> {
        let Some((id, by)) = self.named_team(session) else { return Ok(None) };
        let t = crate::team::load(&self.cfg.paths.home, &id).ok_or_else(|| no(format!("the team {id} was taken away, so its chats don't start: add it again first")))?;
        if t.access.is_some() && !t.problems.is_empty() {
            return Err(no(format!("{} has limits, and its file needs fixing first: {}", t.name, t.problems.join("; "))));
        }
        Ok(Some((t, by)))
    }

    pub(super) fn kept_in(&self, session: SessionId) -> bool {
        self.support_guard(session).is_some() || self.named_team(session).is_some_and(|(id, _)| crate::team::load(&self.cfg.paths.home, &id).is_none_or(|t| t.access.is_some()))
    }

    pub(super) fn team_note(&self, session: SessionId, team: Option<&(Team, Option<String>)>) -> String {
        let Some((t, by)) = team else { return String::new() };
        if by.is_none() && self.runs.contains_key(&session) {
            return format!("\n\nThis is a piece of work of the team {}. What the team is for: {}\nThe team's folder is {}.", t.name, t.goal, t.folder);
        }
        crate::team::note(t, by.as_deref(), &crate::team::all(&self.cfg.paths.home))
    }

    pub(super) fn team_may(&self, client: ClientId, req: &Request) -> Result<(), RpcError> {
        let Some(me) = self.asking_agent(client).filter(|s| self.named_team(*s).is_some() && self.kept_in(*s)) else { return Ok(()) };
        let may = match req {
            Request::Hello { .. } | Request::Presence | Request::Teams | Request::TeamCall { .. } | Request::TeamRemember { .. } => true,
            Request::ConnectionTools { id } | Request::ConnectionCall { id, .. } => self.connection_reach(me, id).is_some(),
            Request::Ask { session, .. } | Request::SurfaceOp { session, .. } | Request::SessionNotify { session, .. } => *session == me,
            _ => false,
        };
        if may { Ok(()) } else { Err(no("this team works with limits, and that isn't open to it. say in your reply what's needed instead")) }
    }

    pub(super) fn teams(&mut self, client: ClientId, added: Option<String>) -> Response {
        let mut teams = crate::team::all(&self.cfg.paths.home);
        let leads = load_leads(&self.cfg.paths.home);
        let own = self.asking_agent(client).and_then(|s| self.named_team(s)).map(|(id, _)| id);
        for t in &mut teams {
            t.lead = leads.get(&t.id).copied().filter(|s| self.sessions.contains_key(s));
            if t.private() && !self.a_person(client) && own.as_ref() != Some(&t.id) {
                t.memory.clear();
                t.lead = None;
            }
        }
        let shelf = crate::team::shelf_beside(&teams);
        let mut drafts = if self.a_person(client) || self.asks_as_foreman(client) { crate::team::drafts(&self.cfg.paths.home) } else { Vec::new() };
        self.connections_read();
        let others = self.other_servers();
        for t in teams.iter_mut().chain(drafts.iter_mut().map(|d| &mut d.team)) {
            t.lacks = self.team_lacks(t, &others);
        }
        if let Some(c) = self.clients.get_mut(&client) {
            c.drafts_seen = drafts.iter().map(|d| (d.team.id.clone(), d.at_ms)).collect();
        }
        Response::Teams { teams, shelf, added, drafts }
    }

    fn teams_changed(&mut self) {
        for id in self.sessions.keys().copied().collect::<Vec<_>>() {
            if self.named_team(id).is_some()
                && let Some(l) = self.sessions.get_mut(&id).filter(|l| l.agent.is_some())
            {
                l.restart_when_idle = true;
            }
        }
        self.triggers.loaded_ms = 0;
        self.foremen_current();
        self.tell_everyone(Event::Teams);
    }

    fn tell_chat(&mut self, session: SessionId, text: String) -> Result<(), RpcError> {
        self.dm_owes(session);
        if self.held_at_limit(session) || self.sessions.get(&session).is_some_and(|l| l.state.turn_open()) {
            self.enqueue(session, text, Vec::new());
            return Ok(());
        }
        self.send_user(session, Uuid::new_v4(), text, Vec::new())
    }

    pub(super) fn team_draft(&mut self, client: ClientId, id: &str, yaml: String, workflows: BTreeMap<String, String>, why: String) -> Result<Response, RpcError> {
        if !self.a_person(client) && !self.asks_as_foreman(client) {
            return Err(no("only the person's main agent can propose a team: say in your reply what a team would help with"));
        }
        let draft = crate::team::Draft { yaml, workflows, why, at_ms: now_ms(), by: self.asking_agent(client) };
        crate::team::propose(&self.cfg.paths.home, id, draft).map_err(|e| RpcError::new(ErrorCode::Invalid, e))?;
        self.tell_everyone(Event::Teams);
        Ok(self.teams(client, None))
    }

    pub(super) fn team_decide(&mut self, client: ClientId, id: &str, yes: bool) -> Result<Response, RpcError> {
        self.only_a_person(client)?;
        let home = self.cfg.paths.home.clone();
        let draft = crate::team::draft(&home, id).ok_or_else(|| RpcError::new(ErrorCode::NotFound, format!("nobody proposed a team called {id}, or it was decided already")))?;
        let said = if yes {
            if self.clients.get(&client).and_then(|c| c.drafts_seen.get(id)).is_some_and(|at| *at != draft.at_ms) {
                return Err(no(format!("the proposal for {id} changed since you looked: look at it again first")));
            }
            let t = crate::team::accept(&home, id, &draft).map_err(|e| RpcError::new(ErrorCode::Invalid, e))?;
            self.teams_changed();
            let work = crate::team::listed(&t.workflows.iter().collect::<Vec<_>>());
            format!("The person set up the team {}.{}", t.name, if work.is_empty() { String::new() } else { format!(" Its work, for tessel_team op call:{work}") })
        } else {
            crate::team::decline(&home, id).map_err(|e| RpcError::new(ErrorCode::Internal, e))?;
            self.tell_everyone(Event::Teams);
            let name = crate::team::parse(id, &draft.yaml).map_or_else(|_| id.to_owned(), |t| t.name);
            format!("The person doesn't want the team {name}.")
        };
        if let Some(s) = draft.by.filter(|s| self.sessions.contains_key(s) && self.is_foreman(*s))
            && let Err(e) = self.tell_chat(s, said)
        {
            eprintln!("tesseld: telling the main agent about a team: {}", e.message);
        }
        Ok(self.teams(client, yes.then(|| id.to_owned())))
    }

    pub(super) fn team_change(&mut self, client: ClientId, change: impl FnOnce(&Path) -> Result<Option<String>, String>) -> Result<Response, RpcError> {
        self.only_a_person(client)?;
        let added = change(&self.cfg.paths.home).map_err(|e| RpcError::new(ErrorCode::Invalid, e))?;
        self.teams_changed();
        Ok(self.teams(client, added))
    }

    pub(super) fn team_remember(&mut self, client: ClientId, id: &str, text: &str, forget: bool) -> Result<Response, RpcError> {
        let own = self.asking_agent(client).and_then(|s| self.named_team(s)).is_some_and(|(t, _)| t == id);
        if !own || forget {
            self.only_a_person(client)?;
        }
        crate::team::remember(&self.cfg.paths.home, id, text, forget).map_err(|e| RpcError::new(ErrorCode::Invalid, e))?;
        Ok(self.teams(client, None))
    }

    pub(super) fn team_for(&self, w: &Workflow) -> Result<Option<Team>, RpcError> {
        let Some((id, _)) = split(&w.id) else { return Ok(None) };
        let t = crate::team::load(&self.cfg.paths.home, id).ok_or_else(|| RpcError::new(ErrorCode::NotFound, format!("there's no team {id}")))?;
        if !t.problems.is_empty() {
            return Err(RpcError::new(ErrorCode::Invalid, format!("{} needs fixing first: {}", t.name, t.problems.join("; "))));
        }
        std::fs::create_dir_all(&t.folder).map_err(|e| RpcError::new(ErrorCode::Internal, format!("{}: {e}", t.folder)))?;
        Ok(Some(t))
    }

    pub(super) fn team_say(&mut self, client: ClientId, id: &str, text: String) -> Result<Response, RpcError> {
        let Some(main) = self.asking_agent(client).filter(|_| self.asks_as_foreman(client)) else {
            self.only_a_person(client)?;
            return self.tell_lead(id, text);
        };
        if text.trim().is_empty() {
            return Err(RpcError::new(ErrorCode::Invalid, "say what the team should hear"));
        }
        let Response::Foreman { session: Some(lead), .. } = self.tell_lead(id, crate::team::passed_on(text.trim()))? else {
            return Err(RpcError::new(ErrorCode::Internal, "the team didn't hear it"));
        };
        let (name, private) = crate::team::load(&self.cfg.paths.home, id).map_or_else(|| (id.to_owned(), true), |t| (t.name.clone(), t.private()));
        if private {
            self.team_asks.remove(&lead);
            return Ok(Response::Said { text: format!("passed on to {name}. it's private, so only the person sees what it answers") });
        }
        self.team_asks.insert(lead, main);
        Ok(Response::Said { text: format!("passed on to {name}. you hear when it answers") })
    }

    pub(super) fn lead_answered(&mut self, lead: SessionId) {
        if !self.team_asks.contains_key(&lead) || self.runs.values().any(|r| r.run.caller == Some(lead) && !r.run.done()) {
            return;
        }
        let Some(main) = self.team_asks.remove(&lead).filter(|m| self.sessions.contains_key(m) && self.is_foreman(*m)) else { return };
        let Some(t) = self.named_team(lead).and_then(|(id, _)| crate::team::load(&self.cfg.paths.home, &id)).filter(|t| !t.private()) else { return };
        let Some(live) = self.sessions.get(&lead) else { return };
        let said = live.state.items().iter().rev().take_while(|i| !matches!(i.body, ItemBody::User { .. })).find_map(|i| match &i.body {
            ItemBody::Text { text, .. } if i.parent.is_none() && !text.trim().is_empty() => Some(text.trim().chars().take(SAID_MAX).collect::<String>()),
            _ => None,
        });
        let went = match said {
            _ if live.state.errored() => "stopped with an error".to_owned(),
            Some(said) => format!("answered:\n{said}"),
            None => "finished without saying anything".to_owned(),
        };
        if let Err(e) = self.tell_chat(main, format!("{} {went}\n\nTell the person what matters about it in a line or two.", t.name)) {
            eprintln!("tesseld: telling the main agent what a team answered: {}", e.message);
        }
    }

    fn tell_lead(&mut self, id: &str, text: String) -> Result<Response, RpcError> {
        let t = crate::team::load(&self.cfg.paths.home, id).ok_or_else(|| RpcError::new(ErrorCode::NotFound, format!("there's no team {id}")))?;
        let mut leads = load_leads(&self.cfg.paths.home);
        let live = leads.get(id).copied().filter(|s| self.sessions.contains_key(s));
        let text = text.trim().to_owned();
        if text.is_empty() {
            return Ok(Response::Foreman { session: live, chats: Vec::new() });
        }
        if let Some(s) = live {
            self.tell_chat(s, text)?;
            return Ok(Response::Foreman { session: live, chats: Vec::new() });
        }
        std::fs::create_dir_all(&t.folder).map_err(|e| RpcError::new(ErrorCode::Internal, format!("{}: {e}", t.folder)))?;
        let create = Create {
            cmd_id: Uuid::new_v4(),
            cwd: t.folder.clone(),
            goal: Some(t.name.clone()),
            prompt: Some(text),
            attachments: Vec::new(),
            model: Some(self.settings.role("plan")),
            parent: None,
            fork: None,
            task: None,
            linked: crate::team::folders(&t).into_iter().skip(1).collect(),
            team: Some(t.id.clone()),
        };
        let Response::Session { summary } = self.create_session(create, t.folder.clone(), None)? else { return Err(RpcError::new(ErrorCode::Internal, "the team's chat wasn't made")) };
        leads.insert(t.id, summary.id);
        let kept = serde_json::to_vec_pretty(&leads).map_err(|e| e.to_string()).and_then(|b| std::fs::write(leads_path(&self.cfg.paths.home), b).map_err(|e| e.to_string()));
        if let Err(e) = kept {
            eprintln!("tesseld: keeping who leads a team: {e}");
        }
        Ok(Response::Foreman { session: Some(summary.id), chats: Vec::new() })
    }

    pub(super) fn team_has_room(&self, id: &str) -> Result<(), RpcError> {
        let Some(t) = crate::team::load(&self.cfg.paths.home, id) else { return Err(RpcError::new(ErrorCode::NotFound, format!("there's no team {id}"))) };
        let most = t.runs_a_day.unwrap_or(RUNS_A_DAY);
        let since = now_ms().saturating_sub(DAY_MS);
        let had = self.runs.values().filter(|r| r.run.team() == Some(id) && r.run.started_ms >= since).count();
        if had >= most as usize { Err(no(format!("{} had its {most} runs for a day already", t.name))) } else { Ok(()) }
    }

    fn chain_of(&self, session: SessionId) -> Vec<String> {
        let run = self.runs.values().filter(|r| r.run.head == Some(session) || r.run.steps.iter().any(|s| s.session == Some(session))).max_by_key(|r| r.run.started_ms);
        let Some(run) = run else { return Vec::new() };
        let mut chain = run.run.chain.clone();
        chain.extend(run.run.team().map(str::to_owned));
        chain
    }

    fn call(&mut self, from: SessionId, workflow: &str, with: BTreeMap<String, String>, theirs: BTreeSet<String>) -> Result<SessionId, RpcError> {
        let (id, _) = split(workflow).ok_or_else(|| RpcError::new(ErrorCode::Invalid, "name the team and what it should do, like general/look-into"))?;
        let chain = self.chain_of(from);
        if let Some((own, _)) = self.named_team(from) {
            let t = crate::team::load(&self.cfg.paths.home, &own).ok_or_else(|| no(format!("there's no team {own} any more")))?;
            let leads = own == id && chain.is_empty();
            if !leads && !t.may_call(workflow) {
                return Err(no(format!("{} doesn't call {workflow}. the person can add it to its calls", t.name)));
            }
        }
        if chain.iter().any(|c| c == id) {
            return Err(no(format!("{id} is what started this, so it can't be called from here")));
        }
        if chain.len() >= CHAIN_MAX {
            return Err(no(format!("that would be {} teams calling each other: do this part yourself, or say it's left", chain.len() + 1)));
        }
        let w = crate::team::workflow_named(&self.cfg.paths.home, workflow).ok_or_else(|| RpcError::new(ErrorCode::NotFound, format!("there's no {workflow}")))?;
        self.team_has_room(id)?;
        let picked = given(&w, with)?;
        match self.run_called(w.id.clone(), picked, None, Some(from), chain, theirs)? {
            Response::Session { summary } => Ok(summary.id),
            _ => Err(RpcError::new(ErrorCode::Internal, "it didn't start")),
        }
    }

    fn how_it_went(&self, run: SessionId) -> Option<String> {
        let r = self.runs.get(&run)?;
        let private = r.run.team().and_then(|id| crate::team::load(&self.cfg.paths.home, id)).is_none_or(|t| t.private());
        Some(match (&r.run.failed, r.run.done()) {
            (Some(_), _) if private => "stopped early. it's private, so only the person sees why".into(),
            (Some(why), _) => format!("stopped early: {why}"),
            (None, false) => {
                let step = r.run.steps.get(r.run.at).map(|s| s.name.as_str()).unwrap_or_default();
                if private { "working".into() } else { format!("working: {step}") }
            }
            (None, true) if private => "done. it's private, so only the person sees what came out".into(),
            (None, true) => {
                let said = r.workflow.steps.iter().rev().find_map(|s| r.texts.get(&s.id)).map(|t| t.chars().take(SAID_MAX).collect::<String>()).unwrap_or_default();
                format!("done{}{}", r.run.doc.as_ref().map(|d| format!(", written to {d}")).unwrap_or_default(), if said.is_empty() { String::new() } else { format!(":\n{said}") })
            }
        })
    }

    pub(super) fn team_call(&mut self, client: ClientId, workflow: &str, with: BTreeMap<String, String>) -> Result<Response, RpcError> {
        let Some(from) = self.asking_agent(client) else {
            return Err(RpcError::new(ErrorCode::Invalid, "teams call each other; start a team's work with run"));
        };
        if workflow.is_empty() {
            let mut mine: Vec<(u64, String)> = self
                .runs
                .iter()
                .filter(|(_, r)| r.run.caller == Some(from) || r.run.caller.is_some_and(|c| self.named_team(c).is_some() && self.named_team(c).map(|t| t.0) == self.named_team(from).map(|t| t.0)))
                .filter_map(|(id, r)| Some((r.run.started_ms, format!("{} (started {}): {}", r.workflow.id, crate::triggers::Local::at((r.run.started_ms / 1000) as i64).stamp(), self.how_it_went(*id)?))))
                .collect();
            mine.sort_by_key(|m| std::cmp::Reverse(m.0));
            let said = mine.into_iter().take(10).map(|m| m.1).collect::<Vec<_>>();
            return Ok(Response::Said { text: if said.is_empty() { "nothing was handed to another team yet".into() } else { said.join("\n\n") } });
        }
        let theirs = with.keys().cloned().collect();
        let run = self.call(from, workflow, with, theirs)?;
        let name = self.runs.get(&run).map(|r| r.workflow.name.clone()).unwrap_or_default();
        Ok(Response::Said { text: format!("started: {name}. it works on its own now") })
    }

    pub(super) fn run_asked(&mut self, client: ClientId, workflow: String, picked: BTreeMap<String, Pick>, cwd: Option<String>) -> Result<Response, RpcError> {
        if split(&workflow).is_some()
            && let Some(from) = self.asking_agent(client)
        {
            let with: BTreeMap<String, String> = picked.into_iter().map(|(k, p)| (k, crate::workflow::plain(&p.value))).collect();
            let theirs = with.keys().cloned().collect();
            let run = self.call(from, &workflow, with, theirs)?;
            return Ok(Response::Session { summary: self.stamp(self.sessions[&run].state.summary(now_ms())) });
        }
        self.run_workflow(workflow, picked, cwd)
    }

    pub(super) fn step_calls(&mut self, run: SessionId, to: &str, with: BTreeMap<String, String>, theirs: BTreeSet<String>) -> Result<SessionId, RpcError> {
        self.call(run, to, with, theirs)
    }

    pub(super) fn member_chat(&mut self, run: SessionId, at: usize, by: &str, model: Option<String>) -> Result<SessionId, RpcError> {
        let rl = self.runs.get(&run).ok_or_else(|| not_found(run))?;
        let before = rl.workflow.steps[..at].iter().zip(&rl.run.steps).rev().find(|(s, _)| s.by.as_deref().is_some_and(|b| b.eq_ignore_ascii_case(by))).and_then(|(_, r)| r.session);
        if let Some(s) = before.filter(|s| self.sessions.contains_key(s)) {
            return Ok(s);
        }
        let folder = rl.folder.clone();
        let id = rl.run.team().ok_or_else(|| no("only a team's work has members"))?.to_owned();
        let t = crate::team::load(&self.cfg.paths.home, &id).ok_or_else(|| no(format!("there's no team {id} any more")))?;
        let m = t.member(by).ok_or_else(|| no(format!("{by} isn't in the team {}", t.name)))?;
        let model = m.model.clone().or_else(|| m.roles().map(|r| self.settings.role(r)).find(|r| r != "auto")).or(model);
        let create = Create {
            cmd_id: Uuid::new_v4(),
            cwd: folder.clone(),
            goal: Some(m.name.clone()),
            prompt: None,
            attachments: Vec::new(),
            model,
            parent: Some(run),
            fork: None,
            task: None,
            linked: crate::team::folders(&t),
            team: Some(format!("{}/{}", t.id, m.name)),
        };
        match self.create_session(create, folder, None)? {
            Response::Session { summary } => Ok(summary.id),
            _ => Err(RpcError::new(ErrorCode::Internal, "the member's chat wasn't made")),
        }
    }

    pub(super) fn run_chat_gone(&mut self, session: SessionId) {
        self.team_asks.remove(&session);
        let cut: Vec<SessionId> = self.runs.iter().filter(|(id, r)| !r.run.done() && (**id == session || r.run.steps.get(r.run.at).is_some_and(|s| s.session == Some(session)))).map(|(id, _)| *id).collect();
        for id in cut {
            self.fail_run(id, "its chat was deleted".into());
        }
    }

    pub(super) fn run_over(&mut self, run: SessionId) {
        let Some(r) = self.runs.get(&run) else { return };
        let (caller, failed, name) = (r.run.caller, r.run.failed.is_some(), r.run.name.clone());
        let went = self.how_it_went(run).unwrap_or_default();
        let waiting: Vec<SessionId> = self.runs.iter().filter(|(_, r)| r.waits == Some(run) && !r.run.done()).map(|(id, _)| *id).collect();
        for id in &waiting {
            let Some(rl) = self.runs.get_mut(id) else { continue };
            rl.waits = None;
            if failed {
                self.fail_run(*id, format!("{name} {went}"));
                continue;
            }
            let at = rl.run.at;
            rl.run.steps[at].state = tessel_proto::StepState::Done;
            rl.run.steps[at].finished_ms = Some(now_ms());
            let step = rl.workflow.steps[at].id.clone();
            rl.texts.insert(step, went.clone());
            rl.run.at += 1;
            self.sync_run(*id);
            self.start_step(*id);
        }
        if waiting.is_empty()
            && let Some(lead) = caller.filter(|c| (load_leads(&self.cfg.paths.home).values().any(|l| l == c) || self.is_foreman(*c)) && self.sessions.contains_key(c))
        {
            let text = format!("{name} is {went}\n\nTell the person what matters about it in a line or two.");
            if let Err(e) = self.tell_chat(lead, text) {
                eprintln!("tesseld: telling a lead how it went: {}", e.message);
            }
        }
    }
}
