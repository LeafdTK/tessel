use super::*;
use crate::peer::Chat;
use tessel_proto::team::split;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum How {
    Read,
    Work,
}

fn shot_of(path: &str) -> Option<SessionId> {
    path.split('/').rev().find_map(|part| part.get(..36)?.parse().ok())
}

impl Hub {
    fn team_id(&self, session: SessionId) -> Option<&str> {
        let meta = self.sessions.get(&session).map(|l| &l.state.meta).or_else(|| self.deleted.get(&session).map(|d| &d.meta))?;
        meta.team.as_deref().map(|t| t.split_once('/').map_or(t, |(id, _)| id))
    }

    fn team_shut(&self, client: ClientId, id: &str, how: How) -> Option<String> {
        if self.is_person(client) {
            return None;
        }
        if let Some(Chat::Under(s)) = self.clients.get(&client).and_then(|c| c.chat)
            && self.team_id(s) == Some(id)
        {
            return None;
        }
        let team = crate::team::load(&self.cfg.paths.home, id);
        let (name, limited, private) = team.map_or_else(|| (id.to_owned(), true, true), |t| (t.name.clone(), t.access.is_some(), t.private()));
        match how {
            How::Work if limited => Some(format!("{name} works with limits: only its own agents and the person can work in its chats")),
            How::Read if private => Some(format!("{name} is private: only its own agents and the person can read its chats")),
            _ => None,
        }
    }

    pub(super) fn shut(&self, client: ClientId, session: SessionId, how: How) -> Option<String> {
        self.team_shut(client, self.team_id(session)?, how)
    }

    pub(super) fn hears(&self, client: ClientId, session: SessionId) -> bool {
        self.shut(client, session, How::Read).is_none()
    }

    pub(super) fn hears_event(&self, client: ClientId, ev: &Event) -> bool {
        let session = match ev {
            Event::SessionUpdated { summary } => Some(summary.id),
            Event::TermUpdated { info } => info.session,
            Event::ItemUpserted { session, .. }
            | Event::ItemDelta { session, .. }
            | Event::PendingChanged { session, .. }
            | Event::BrowserFrame { session, .. }
            | Event::BrowserState { session, .. }
            | Event::BrowserPicked { session, .. }
            | Event::BrowserActivity { session, .. } => Some(*session),
            _ => None,
        };
        session.is_none_or(|s| self.hears(client, s))
    }

    pub(super) fn unheard(&self, client: ClientId) -> HashSet<SessionId> {
        self.sessions.keys().chain(self.deleted.keys()).copied().filter(|s| !self.hears(client, *s)).collect()
    }

    pub(super) fn window_for(&self, window: Option<&str>) -> Option<ClientId> {
        self.clients
            .iter()
            .filter_map(|(id, c)| c.window.as_ref().map(|(n, s)| (*id, n, *s)))
            .filter(|(_, n, _)| window.is_none_or(|w| w == n.as_str()))
            .max_by_key(|(_, _, s)| *s)
            .map(|(id, _, _)| id)
    }

    fn window_reaches(&self, window: Option<&str>, cmd: &str, args: &serde_json::Value) -> Vec<(SessionId, How)> {
        let cmd = cmd.trim();
        let how = match cmd {
            "session.open" | "terminal.look" | "ui.shot" | "ui.ls" => How::Read,
            "session.new" | "session.next" | "model.list" | "model.favorite" | "model.favorites" | "workflow.list" | "workflow.new" | "workflow.run" => return Vec::new(),
            _ if ["app.", "theme.", "host.", "layout.", "pane.", "keys.", "commands.", "factory.", "task.", "daemon."].iter().any(|f| cmd.starts_with(f)) => return Vec::new(),
            _ => How::Work,
        };
        let named = args.get("session").and_then(serde_json::Value::as_str).filter(|s| *s != "@open");
        let Some(named) = named else {
            let open = self.window_for(window).and_then(|w| self.clients.get(&w)).map(|c| c.detail.clone()).unwrap_or_default();
            return open.into_iter().map(|s| (s, how)).collect();
        };
        let by_id: Vec<SessionId> = self.sessions.keys().copied().filter(|s| s.to_string().starts_with(named)).collect();
        if by_id.len() == 1 {
            return vec![(by_id[0], how)];
        }
        let named = named.to_lowercase();
        self.sessions.iter().filter(|(_, l)| l.state.meta.goal.to_lowercase().contains(&named)).map(|(s, _)| (*s, how)).collect()
    }

    fn reaches(&self, req: &Request) -> Vec<(SessionId, How)> {
        use How::{Read, Work};
        let term = |t: &TermId, how: How| self.terms.get(t).and_then(|t| t.info.session).map(|s| (s, how)).into_iter().collect::<Vec<_>>();
        match req {
            Request::Subscribe { detail, .. } => detail.iter().map(|s| (*s, Read)).collect(),
            Request::Follow { sessions, .. } => sessions.iter().map(|s| (*s, Read)).collect(),
            Request::ItemsBefore { session, .. }
            | Request::ChatImage { session, .. }
            | Request::Scripts { session }
            | Request::Rules { session }
            | Request::GitStatus { session }
            | Request::GitDiff { session, .. }
            | Request::GitLog { session, .. }
            | Request::GitShow { session, .. }
            | Request::GitWorkTree { session }
            | Request::GitSuggestMessage { session }
            | Request::FsIndex { session }
            | Request::FsSearch { session, .. }
            | Request::FsPreview { session, .. }
            | Request::FsBytes { session, .. }
            | Request::FsList { session, .. }
            | Request::FsRead { session, .. }
            | Request::PrStatus { session }
            | Request::PrFeedback { session } => vec![(*session, Read)],
            Request::SessionCreate { parent, .. } => parent.iter().map(|s| (*s, Work)).collect(),
            Request::TaskCreate { from, .. } => from.iter().map(|s| (*s, Work)).collect(),
            Request::AppLink { session, .. } => session.iter().map(|s| (*s, Work)).collect(),
            Request::TermOpen { session, .. } => session.iter().map(|s| (*s, Work)).collect(),
            Request::SessionSend { session, .. }
            | Request::SessionUnqueue { session, .. }
            | Request::SessionQueueMove { session, .. }
            | Request::SessionSendNow { session, .. }
            | Request::SessionSnooze { session, .. }
            | Request::SessionCarryOn { session, .. }
            | Request::SessionArchive { session, .. }
            | Request::PermissionAlways { session, .. }
            | Request::PermissionRespond { session, .. }
            | Request::SessionSetModel { session, .. }
            | Request::SessionSetEffort { session, .. }
            | Request::SessionSetFast { session, .. }
            | Request::SessionSetMode { session, .. }
            | Request::SessionSetVisual { session, .. }
            | Request::SessionSetGoal { session, .. }
            | Request::SessionInterrupt { session, .. }
            | Request::SessionRefreshMcp { session }
            | Request::SessionLinkDir { session, .. }
            | Request::SessionUnlinkDir { session, .. }
            | Request::SessionDelete { session, .. }
            | Request::SessionRestore { session }
            | Request::SessionPurge { session }
            | Request::SessionFork { session, .. }
            | Request::SessionNotify { session, .. }
            | Request::Ask { session, .. }
            | Request::AskAnswer { session, .. }
            | Request::SurfaceOp { session, .. }
            | Request::SurfaceEvent { session, .. }
            | Request::MarkSeen { session, .. }
            | Request::Ship { session, .. }
            | Request::ProofRun { session, .. }
            | Request::TryOut { session }
            | Request::Rewind { session, .. }
            | Request::Browser { session, .. }
            | Request::ScriptsSave { session, .. }
            | Request::GitStage { session, .. }
            | Request::GitUnstage { session, .. }
            | Request::GitStageLines { session, .. }
            | Request::GitCommit { session, .. }
            | Request::GitUndo { session }
            | Request::FsWrite { session, .. }
            | Request::PrMergeWhenReady { session, .. }
            | Request::PrFeedbackSend { session, .. }
            | Request::TermMirror { session, .. } => vec![(*session, Work)],
            Request::TermAttach { term: t } | Request::TermCapture { term: t, .. } | Request::TermProcess { term: t } | Request::TermWait { term: t, .. } => term(t, Read),
            Request::TermInput { term: t, .. } | Request::TermResize { term: t, .. } | Request::TermClose { term: t } | Request::TermKeepOpen { term: t, .. } => term(t, Work),
            Request::Shot { path } => shot_of(path).map(|s| (s, Read)).into_iter().collect(),
            Request::UiExec { window, cmd, args } => self.window_reaches(window.as_deref(), cmd, args),
            Request::Hello { .. }
            | Request::SessionList
            | Request::DeletedSessions
            | Request::AllowedList { .. }
            | Request::AllowedRemove { .. }
            | Request::Seal { .. }
            | Request::ModelList
            | Request::Workflows { .. }
            | Request::WorkflowOptions { .. }
            | Request::WorkflowRun { .. }
            | Request::WorkflowSave { .. }
            | Request::TaskAccept { .. }
            | Request::TaskEdit { .. }
            | Request::TaskAct { .. }
            | Request::TaskActOnce { .. }
            | Request::TaskList
            | Request::TaskEvents { .. }
            | Request::TaskLook { .. }
            | Request::TaskFromIssue { .. }
            | Request::Remember { .. }
            | Request::ClaudeToken { .. }
            | Request::Foreman { .. }
            | Request::Presence
            | Request::Decided { .. }
            | Request::RepoCreate { .. }
            | Request::Designs
            | Request::DesignAdd { .. }
            | Request::DesignRemove { .. }
            | Request::DesignDefault { .. }
            | Request::DesignUse { .. }
            | Request::Teams
            | Request::TeamAdd { .. }
            | Request::TeamSave { .. }
            | Request::TeamRemove { .. }
            | Request::TeamSay { .. }
            | Request::TeamCall { .. }
            | Request::TeamRemember { .. }
            | Request::TeamDraft { .. }
            | Request::TeamDecide { .. }
            | Request::Connections
            | Request::ConnectionAdd { .. }
            | Request::ConnectionNew { .. }
            | Request::ConnectionRemove { .. }
            | Request::ConnectionKey { .. }
            | Request::ConnectionSignIn { .. }
            | Request::ConnectionSignedIn { .. }
            | Request::ConnectionMode { .. }
            | Request::ConnectionTools { .. }
            | Request::ConnectionCall { .. }
            | Request::Lessons { .. }
            | Request::Learned { .. }
            | Request::LearnedRemove { .. }
            | Request::IssueList { .. }
            | Request::StartList { .. }
            | Request::RulesFor { .. }
            | Request::Metrics
            | Request::Checkup { .. }
            | Request::SlackChannels
            | Request::SlackSend { .. }
            | Request::SlackPeople { .. }
            | Request::SlackRead { .. }
            | Request::Download { .. }
            | Request::TaskFile { .. }
            | Request::Triggers
            | Request::TriggerFire { .. }
            | Request::Keys
            | Request::KeySet { .. }
            | Request::KeyRemove { .. }
            | Request::Calendar
            | Request::Find { .. }
            | Request::Profile
            | Request::ProfileSet { .. }
            | Request::DaemonRestart { .. }
            | Request::BrowserHost { .. }
            | Request::BrowserEngine
            | Request::BrowserInstall
            | Request::Usage
            | Request::UsageSpent
            | Request::FolderInfo { .. }
            | Request::DropFile { .. }
            | Request::ProjectMake { .. }
            | Request::Folders { .. }
            | Request::Processes
            | Request::ProcessStop { .. }
            | Request::UiRegister { .. }
            | Request::UiAnswer { .. }
            | Request::UiPublish { .. }
            | Request::UiSubscribe { .. }
            | Request::UiWindows
            | Request::TermList
            | Request::TermDetach { .. }
            | Request::Settings
            | Request::SetSettings { .. }
            | Request::ChecksTaken { .. }
            | Request::ChecksDone { .. }
            | Request::Shutdown
            | Request::Unknown => Vec::new(),
        }
    }

    pub(super) fn chats_may(&self, client: ClientId, req: &Request) -> Result<(), RpcError> {
        if self.is_person(client) {
            return Ok(());
        }
        let by_team = match req {
            Request::TriggerFire { workflow, .. } => split(workflow).map(|(id, _)| (id, How::Work)),
            Request::WorkflowRun { workflow, .. } if self.clients.get(&client).is_none_or(|c| c.chat.is_none()) => split(workflow).map(|(id, _)| (id, How::Work)),
            Request::WorkflowOptions { workflow, .. } => split(workflow).map(|(id, _)| (id, How::Read)),
            _ => None,
        };
        let why = by_team.and_then(|(id, how)| self.team_shut(client, id, how)).or_else(|| self.reaches(req).into_iter().find_map(|(s, how)| self.shut(client, s, how)));
        why.map_or(Ok(()), |w| Err(RpcError::new(ErrorCode::Conflict, w)))
    }

    pub(super) fn child_team(&self, parent: Option<SessionId>, cwd: &str) -> Result<Option<String>, RpcError> {
        let Some(live) = parent.and_then(|p| self.sessions.get(&p)) else { return Ok(None) };
        let team = live.state.meta.team.clone();
        let Some(id) = team.as_deref().map(|t| t.split_once('/').map_or(t, |(id, _)| id)) else { return Ok(None) };
        let t = crate::team::load(&self.cfg.paths.home, id).ok_or_else(|| RpcError::new(ErrorCode::Conflict, format!("the team {id} was taken away, so nothing new starts in it")))?;
        if t.access.is_some() {
            let real = |p: &str| Path::new(p).canonicalize().unwrap_or_else(|_| Path::new(p).to_path_buf());
            let at = real(cwd);
            if !crate::team::folders(&t).iter().chain([&live.state.meta.cwd]).any(|f| at.starts_with(real(f))) {
                return Err(RpcError::new(ErrorCode::Conflict, format!("{} works in its own folders, and {cwd} isn't one of them", t.name)));
            }
        }
        Ok(team)
    }
}
