use super::*;
use std::collections::BTreeMap;
use tessel_proto::task::TaskState;

pub struct Asked {
    pub client: ClientId,
    pub id: u64,
    pub session: SessionId,
    pub may_start: bool,
    pub edits: bool,
    pub tell: Option<String>,
}

pub struct Found {
    pub port: Option<u16>,
    pub running: bool,
    pub routes: BTreeMap<u16, String>,
}

const BLOCK: u16 = 10;
const SETTLES: Millis = 60_000;

pub(super) fn is_dev(id: &str) -> bool {
    matches!(id, "dev" | "serve" | "start" | "web" | "app")
}

pub(super) fn starts_with(scripts: &tessel_proto::WorkspaceScripts, serve: Option<&str>) -> Option<String> {
    let dev = scripts.actions.iter().find(|a| is_dev(&a.id)).or_else(|| scripts.actions.iter().find(|a| a.default));
    dev.map(|a| a.command.clone()).or_else(|| serve.map(|s| format!("export PORT=$TESSEL_PORT; {s}")))
}

pub async fn own_routes(home: &std::path::Path) -> Result<std::collections::BTreeMap<u16, String>, String> {
    let mut routes = crate::door::routes(home);
    if routes.is_empty() {
        let saved = tessel_remote::vercel::Saved::load(home);
        if let Some(name) = saved.me.clone() {
            let sb = tessel_remote::vercel::Sandbox { name: name.clone(), team: saved.team, project: saved.project, vcpus: 2, path: None, persistent: true, image: None };
            let acct = tessel_remote::vercel::Account::load(home, &sb).map_err(|e| format!("{e:#}"))?;
            routes = acct.open_gates(&name).await.map_err(|e| format!("couldn't get a public address: {e:#}"))?;
            crate::door::save_routes(home, &routes).map_err(|e| e.to_string())?;
        }
    }
    Ok(routes)
}

async fn in_block(block: u16) -> Option<u16> {
    for port in block..block.saturating_add(BLOCK) {
        if crate::door::answers(port).await {
            return Some(port);
        }
    }
    None
}

pub(super) async fn listening(block: u16, known: crate::procs::Known, session: SessionId) -> Option<u16> {
    if let Some(port) = in_block(block).await {
        return Some(port);
    }
    let theirs = move || crate::procs::list(&known).0.into_iter().filter(|p| p.session == Some(session)).flat_map(|p| p.ports).collect::<Vec<u16>>();
    for port in tokio::task::spawn_blocking(theirs).await.unwrap_or_default() {
        if crate::door::says_http(port).await {
            return Some(port);
        }
    }
    None
}

async fn found(home: std::path::PathBuf, block: u16, asked: Option<u16>, known: Option<crate::procs::Known>, session: SessionId) -> Result<Found, String> {
    let routes = own_routes(&home).await?;
    if let Some(port) = asked {
        return Ok(Found { port: Some(port), running: crate::door::answers(port).await, routes });
    }
    let port = match known {
        Some(known) => listening(block, known, session).await,
        None => in_block(block).await,
    };
    Ok(Found { port, running: port.is_some(), routes })
}

impl Hub {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn app_link(&mut self, client: ClientId, id: u64, task: Option<String>, session: Option<SessionId>, port: Option<u16>, close: bool, edits: bool, routes: Vec<(u16, String)>, see: &str, place: Option<tessel_proto::AppPlace>) -> Option<Result<Response, RpcError>> {
        let refuse = |why: String| Some(Err(RpcError::new(ErrorCode::Conflict, why)));
        let edits = edits && self.asking_agent(client).is_none_or(|me| self.is_foreman(me));
        let mut task = task;
        if let Some(asked) = task.clone() {
            let Some(t) = self.tasks.get(&asked) else {
                return Some(Err(RpcError::new(ErrorCode::NotFound, format!("there's no task {asked}"))));
            };
            let here = self.placed.contains_key(&asked) || t.session.is_some_and(|s| self.sessions.contains_key(&s)) && !t.plan && t.landed.is_none() && t.state != TaskState::Dropped;
            if edits && !close && !here {
                match self.tweak(&asked, self.asking_agent(client), see) {
                    Ok(made) => task = Some(made),
                    Err(e) => return Some(Err(e)),
                }
            }
        }
        if edits
            && !close
            && !see.trim().is_empty()
            && let Some(answer) = self.other_app(client, task.as_deref(), see)
        {
            return Some(Ok(answer));
        }
        let coming = task.clone().filter(|t| edits && self.tasks.get(t).is_some_and(|t| t.tweaks.is_some() && !t.state.finished() && t.state != TaskState::Review));
        if let Some(task) = &coming
            && !self.placed.contains_key(task)
            && self.tasks[task].session.is_none_or(|s| !self.sessions.contains_key(&s))
        {
            return Some(Ok(Response::AppLink { url: None, task: Some(task.clone()), port: 0, running: false, apps: Vec::new() }));
        }
        if let Some(task) = &task
            && let Some((at, fleet)) = self.placed.get(task).cloned().zip(self.fleet.clone())
        {
            let (answer, heard) = tokio::sync::oneshot::channel();
            let _ = fleet.send(crate::workers::Cmd::Link { worker: at.worker, remote: at.remote, port, close, edits, see: see.to_owned(), answer });
            return self.later(client, id, async move {
                let heard = heard.await.unwrap_or_else(|_| Err("its sandbox is gone".into()));
                match (heard, coming) {
                    (Ok(Response::AppLink { url: Some(url), port, running, apps, .. }), task) => Ok(Response::AppLink { url: (running || task.is_none()).then_some(url), task, port, running, apps }),
                    (Err(_), Some(task)) => Ok(Response::AppLink { url: None, task: Some(task), port: 0, running: false, apps: Vec::new() }),
                    (heard, _) => heard,
                }
            });
        }
        let session = session.or_else(|| task.as_ref().and_then(|t| self.tasks[t].session));
        let Some(live) = session.and_then(|s| self.sessions.get(&s)) else {
            return refuse("it has no workspace to run its app in: it hasn't started, or it's finished and cleaned up".into());
        };
        let session = live.state.meta.id;
        if close {
            return Some(self.doors.close(port).map(|_| Response::AppLink { url: None, task: None, port: port.unwrap_or(0), running: false, apps: Vec::new() }).map_err(|e| RpcError::new(ErrorCode::Internal, e)));
        }
        if let Some(place) = &place {
            match self.place_taken(client, session, place, see) {
                Ok(true) => {}
                Ok(false) => return Some(Ok(Response::AppLink { url: None, task: None, port: 0, running: false, apps: Vec::new() })),
                Err(e) => return refuse(e),
            }
        }
        let home = self.cfg.paths.home.clone();
        if !routes.is_empty()
            && let Err(e) = crate::door::save_routes(&home, &routes.into_iter().collect())
        {
            return refuse(format!("couldn't keep its addresses: {e}"));
        }
        let asked = Asked { client, id, session, may_start: self.asking_agent(client).is_none_or(|me| !self.asks_first(me)), edits, tell: None };
        self.find_app(asked, port);
        None
    }

    pub(super) fn find_app(&mut self, asked: Asked, port: Option<u16>) {
        let session = asked.session;
        let Some((cwd, _)) = self.app_folder(session) else { return };
        let home = self.cfg.paths.home.clone();
        let (block, known, tx) = (self.ports.of(&cwd), (!self.has_place(session)).then(|| self.known_procs()), self.tx.clone());
        tokio::spawn(async move {
            let found = found(home, block, port, known, session).await;
            let _ = tx.send(HubMsg::AppFound { asked, found });
        });
    }

    pub(super) fn app_found(&mut self, asked: Asked, found: Result<Found, String>) {
        let result = found.and_then(|f| self.app_opened(&asked, f));
        if let Some(task) = asked.tell {
            let result = match result.and_then(|r| if self.coming_up(asked.session) { Err("its app is still coming up".into()) } else { Ok(r) }) {
                Ok(Response::AppLink { url: Some(url), running: true, apps, .. }) => Ok((url, apps)),
                Err(e) => Err(e),
                _ => Err("its app isn't answering yet".into()),
            };
            return self.tweak_up(&task, result);
        }
        let up = matches!(&result, Ok(Response::AppLink { running: true, .. })) && !self.coming_up(asked.session);
        if asked.edits
            && !up
            && let Some(task) = self.still_coming(asked.session)
        {
            return self.respond(asked.client, asked.id, Ok(Response::AppLink { url: None, task: Some(task), port: 0, running: false, apps: Vec::new() }));
        }
        let result = result.map_err(|e| RpcError::new(ErrorCode::Conflict, e));
        self.respond(asked.client, asked.id, result);
    }

    fn still_coming(&self, session: SessionId) -> Option<String> {
        let id = self.task_of(session)?;
        let t = self.tasks.get(&id).filter(|t| t.state == TaskState::Running && tessel_proto::task::hands_on(&t.spec))?;
        let since = self.state_since.get(&id).copied().unwrap_or(t.updated_ms);
        let busy = self.sessions.get(&session).is_some_and(|l| l.state.turn_open());
        (busy || self.coming_up(session) || now_ms().saturating_sub(since) < SETTLES).then_some(id)
    }

    fn app_opened(&mut self, asked: &Asked, found: Found) -> Result<Response, String> {
        let port = match found.port {
            Some(p) => p,
            None => self.start_app(asked)?,
        };
        let bare = found.routes.is_empty() && !asked.edits;
        let start = self.start_of(asked.session).ok().map(|(_, s)| s);
        let apps = if asked.edits { self.apps_beside(asked.session, start.as_ref()) } else { Vec::new() };
        let at = start.map(|s| s.at).unwrap_or_default();
        let url = if bare { format!("http://localhost:{port}{at}") } else { super::open_state::at_page(self.doors.open(port, &found.routes, asked.session, asked.edits)?, &at) };
        let task = self.task_of(asked.session).filter(|t| self.tasks.get(t).is_some_and(|t| t.tweaks.is_some()));
        Ok(Response::AppLink { url: Some(url), task, port, running: found.running, apps })
    }

    fn start_app(&mut self, asked: &Asked) -> Result<u16, String> {
        let (cwd, _) = self.app_folder(asked.session).ok_or("its workspace is gone")?;
        if !asked.may_start && !self.start_running(asked.session) {
            return Err("no dev server is running there: start it on $TESSEL_PORT first, then ask again".into());
        }
        self.app_started(asked.session)?;
        Ok(self.ports.of(&cwd))
    }

    fn start_running(&self, session: SessionId) -> bool {
        self.start_of(session).is_ok_and(|(_, s)| self.running_it(session, &s.run).is_some())
    }

    pub(super) fn running_it(&self, session: SessionId, run: &str) -> Option<TermId> {
        self.terms.iter().find(|(_, t)| t.info.session == Some(session) && t.info.exited.is_none() && t.info.command.first().is_some_and(|c| c == run)).map(|(id, _)| *id)
    }

    pub(super) fn start_of(&self, session: SessionId) -> Result<(String, tessel_proto::task::Start), String> {
        if let Some(own) = self.place_starts_with(session) {
            return own;
        }
        let live = self.sessions.get(&session).ok_or("its workspace is gone")?;
        let cwd = live.state.meta.cwd.clone();
        let root = live.state.meta.worktree.as_ref().map_or_else(|| cwd.clone(), |w| w.repo.clone());
        let task = self.tasks.values().find(|t| t.session == Some(session));
        let start = super::open_state::how(task, std::path::Path::new(&cwd), std::path::Path::new(&root))
            .ok_or("no dev server is running there, and the repository doesn't say how to start one: have its agent start it on $TESSEL_PORT and add [scripts.run.dev] to .tessel/settings.toml, then ask again")?;
        Ok((cwd, start))
    }

    pub(super) fn app_started(&mut self, session: SessionId) -> Result<(TermId, tessel_proto::task::Start), String> {
        if self.being_set_up(session) {
            return Err("its setup script is still running: ask again when it's done".into());
        }
        if self.has_place(session) {
            return self.place_started(session);
        }
        let (cwd, start) = self.start_of(session)?;
        if let Some(term) = self.running_it(session, &start.run) {
            return Ok((term, start));
        }
        let made = self.open_term(Some(session), cwd, vec![start.run.clone()], 100, 30, true).map_err(|e| e.message)?;
        Ok((made.id, start))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dev_script_starts_the_app_before_the_default_one_and_serve_is_the_last_resort() {
        let run = |id: &str, default| tessel_proto::ScriptAction { id: id.into(), command: format!("run {id}"), icon: None, default };
        let with = |actions| tessel_proto::WorkspaceScripts { setup: None, archive: None, actions, copy: vec![], concurrent: true, from: vec![] };
        assert_eq!(starts_with(&with(vec![run("test", true), run("dev", false)]), Some("serve")).as_deref(), Some("run dev"));
        assert_eq!(starts_with(&with(vec![run("site", true)]), Some("serve")).as_deref(), Some("run site"));
        assert_eq!(starts_with(&with(vec![]), Some("npx serve")).as_deref(), Some("export PORT=$TESSEL_PORT; npx serve"));
        assert_eq!(starts_with(&with(vec![run("test", false)]), None), None, "tests aren't an app");
    }
}
