use super::*;
use tessel_proto::task::TaskAct;
use tessel_proto::workflow::{StepDoes, Workflow};

const WINDOW_RUNS: [&str; 4] = ["terminal.new", "workspace.run", "workspace.setup", "workspace.write_scripts"];
const WINDOW_LOOKS: [&str; 16] = [
    "ui.ls",
    "ui.shot",
    "commands.list",
    "theme.list",
    "model.list",
    "workflow.list",
    "host.list",
    "layout.get",
    "session.open",
    "workspace.scripts",
    "workspace.tab",
    "pane.focus",
    "pane.size",
    "pane.zoom",
    "app.view",
    "factory.show",
];
const CALLS_DEEPEST: usize = 16;

impl Hub {
    pub(super) fn may(&self, client: ClientId, req: &Request) -> Result<(), RpcError> {
        self.support_may(client, req)?;
        self.team_may(client, req)?;
        self.agent_may(client, req)?;
        self.chats_may(client, req)?;
        self.hands_may(client, req)
    }

    pub(super) fn hands_may(&self, client: ClientId, req: &Request) -> Result<(), RpcError> {
        let Some(me) = self.asking_agent(client) else { return Ok(()) };
        if self.is_sealed(me) && !self.stays_sealed(me, req) {
            return Err(RpcError::new(ErrorCode::Conflict, "this chat is sealed, and that would happen outside its seal: use your own tools for it, or ask the person to do it"));
        }
        if self.asks_first(me) && self.runs_commands(req) {
            return Err(RpcError::new(ErrorCode::Conflict, "this chat asks before it runs commands, and that would run them without asking: use your own Bash tool, or ask the person to do it"));
        }
        Ok(())
    }

    pub(super) fn asks_first(&self, session: SessionId) -> bool {
        self.sessions.get(&session).is_some_and(|l| !matches!(l.state.permission_mode.as_deref(), Some("auto" | "bypassPermissions"))) && !self.kept_in(session)
    }

    fn is_mirror(&self, term: &TermId) -> bool {
        self.terms.get(term).is_some_and(|t| t.mirror)
    }

    fn runs_commands(&self, req: &Request) -> bool {
        match req {
            Request::TermOpen { .. } | Request::AppLink { place: Some(_), .. } | Request::ScriptsSave { .. } | Request::DaemonRestart { bin: Some(_), .. } => true,
            Request::TermInput { term, .. } => !self.is_mirror(term),
            Request::WorkflowRun { workflow, cwd, .. } | Request::TriggerFire { workflow, cwd, .. } => self.has_shell(workflow, cwd.as_deref()),
            Request::TeamCall { workflow, .. } => self.has_shell(workflow, None),
            Request::WorkflowSave { name, yaml, .. } => crate::workflow::parse(&crate::workflow::slug(name), "", yaml).is_ok_and(|w| !w.on.is_empty() && self.shell_in(&w, 0)),
            Request::UiExec { cmd, args, .. } => {
                let said = |key: &str| args.get(key).and_then(serde_json::Value::as_str).unwrap_or_default();
                match cmd.trim() {
                    "pane.show" => said("module") == "terminal",
                    "workflow.run" => self.window_runs_shell(said("workflow")),
                    c => WINDOW_RUNS.contains(&c),
                }
            }
            _ => false,
        }
    }

    fn has_shell(&self, workflow: &str, cwd: Option<&str>) -> bool {
        let cwd = cwd.map(crate::projects::expand);
        crate::workflow::find(&self.cfg.paths.home, cwd.as_deref(), workflow).is_some_and(|w| self.shell_in(&w, 0))
    }

    fn shell_in(&self, w: &Workflow, deep: usize) -> bool {
        deep > CALLS_DEEPEST
            || w.steps.iter().any(|s| match &s.does {
                StepDoes::Shell(_) => true,
                StepDoes::Call(to) => crate::team::workflow_named(&self.cfg.paths.home, to).is_none_or(|w| self.shell_in(&w, deep + 1)),
                _ => false,
            })
    }

    fn window_runs_shell(&self, named: &str) -> bool {
        if tessel_proto::team::split(named).is_some() {
            return self.has_shell(named, None);
        }
        let home = &self.cfg.paths.home;
        let mut places: Vec<&str> = self.sessions.values().map(|l| l.state.meta.worktree.as_ref().map_or(l.state.meta.cwd.as_str(), |w| w.repo.as_str())).collect();
        places.extend(self.settings.projects.iter().flatten().map(String::as_str));
        places.sort_unstable();
        places.dedup();
        let known = std::iter::once(None).chain(places.into_iter().map(|p| Some(crate::projects::expand(p)))).flat_map(|p| crate::workflow::load_all(home, p.as_deref()));
        let mut asked = known.filter(|w| w.id == named || w.name.eq_ignore_ascii_case(named)).peekable();
        asked.peek().is_none() || asked.any(|w| self.shell_in(&w, 0))
    }

    fn stays_sealed(&self, me: SessionId, req: &Request) -> bool {
        let own_repo = |repo: &str| self.repo_of(me).is_some_and(|mine| mine == allowed_state::root(repo));
        let own_task = |id: &str| self.tasks.get(id).is_some_and(|t| own_repo(&t.repo));
        match req {
            Request::Hello { .. }
            | Request::Settings
            | Request::Presence
            | Request::SessionList
            | Request::Subscribe { .. }
            | Request::Follow { .. }
            | Request::ItemsBefore { .. }
            | Request::TaskList
            | Request::TaskEvents { .. }
            | Request::TaskLook { .. }
            | Request::Teams
            | Request::TeamRemember { .. }
            | Request::Workflows { .. }
            | Request::Triggers
            | Request::ModelList
            | Request::Usage
            | Request::UsageSpent
            | Request::Metrics
            | Request::Designs
            | Request::UiWindows
            | Request::TermList
            | Request::TermAttach { .. }
            | Request::TermDetach { .. }
            | Request::TermCapture { .. }
            | Request::TermWait { .. } => true,
            Request::TeamCall { workflow, .. } => workflow.is_empty(),
            Request::Ask { session, .. } | Request::SurfaceOp { session, .. } | Request::SessionNotify { session, .. } | Request::TermMirror { session, .. } => *session == me,
            Request::TermInput { term, .. } => self.is_mirror(term),
            Request::UiExec { cmd, .. } => WINDOW_LOOKS.contains(&cmd.trim()),
            Request::TaskCreate { repo, parent, walk: false, .. } => own_repo(repo) && parent.as_deref().is_none_or(own_task),
            Request::TaskEdit { id, .. } | Request::TaskAccept { id, .. } | Request::Decided { id, .. } => own_task(id),
            Request::TaskAct {
                id,
                act: TaskAct::Ready | TaskAct::Draft | TaskAct::Change { .. } | TaskAct::Drop { .. } | TaskAct::Clear | TaskAct::Restore | TaskAct::Choose { .. } | TaskAct::Outcome { .. } | TaskAct::Mark { .. } | TaskAct::Due { .. },
            } => own_task(id),
            _ => false,
        }
    }
}
