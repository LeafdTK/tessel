use super::*;
use crate::support::{self, Ask, Heard, Op};

pub(super) struct Asked {
    pub session: SessionId,
    pub ask: Ask,
    pub out: Option<tokio::sync::mpsc::UnboundedSender<Op>>,
    pub since: u64,
    pub pushed: std::time::Instant,
    pub api: Option<Arc<dyn crate::slack::Api>>,
    pub put: HashMap<String, super::threads_state::Put>,
    pub main: bool,
    pub owes: Option<u64>,
    pub seen: String,
    pub untold: Vec<String>,
    pub look_at: Option<std::time::Instant>,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Kept {
    #[serde(default)]
    threads: Vec<(Ask, SessionId)>,
    #[serde(default)]
    main: Vec<SessionId>,
    #[serde(default)]
    heard: HashMap<String, (String, Vec<String>)>,
}

const YES_LASTS: std::time::Duration = std::time::Duration::from_secs(600);

pub(super) type Landings = HashMap<SessionId, Vec<(std::time::Instant, serde_json::Value)>>;

const LOST: &str = "\n\nThey sent files that couldn't be opened too. They've been told why.";

impl Hub {
    fn support_file(&self) -> std::path::PathBuf {
        self.cfg.paths.home.join("support.json")
    }

    pub(super) fn support_load(&mut self) {
        let kept: Kept = std::fs::read(self.support_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        for (ask, session) in kept.threads {
            if self.sessions.contains_key(&session) {
                self.asked_by.insert(session, ask.key());
                let mut a = Asked::new(session, ask, kept.main.contains(&session));
                if let Some((seen, untold)) = kept.heard.get(&a.ask.key()) {
                    (a.seen, a.untold) = (seen.clone(), untold.clone());
                }
                self.asked.insert(a.ask.key(), a);
                self.support_named(session);
            }
        }
    }

    fn support_named(&self, session: SessionId) {
        let Some(l) = self.sessions.get(&session).filter(|l| l.state.meta.goal.starts_with(tessel_proto::slack::UNNAMED) && !l.state.turn_open()) else { return };
        let items = l.state.items();
        let Some(answer) = support::answer(items, 0) else { return };
        let asked = items.iter().find_map(|i| if let tessel_proto::ItemBody::User { text, .. } = &i.body { Some(text.as_str()) } else { None }).unwrap_or_default();
        let part = |s: &str, most: usize| s.chars().take(most).collect::<String>();
        self.name_session(session, l.state.meta.goal.clone(), format!("{}\n\nWhat came of it:\n{}", part(asked, 700), part(&answer, 1200)));
    }

    pub(super) fn is_thread(&self, session: SessionId) -> bool {
        self.sessions.contains_key(&session) && self.asked_by.contains_key(&session)
    }

    fn asked_in_tessel(&self, session: SessionId) -> bool {
        let said = self.sessions.get(&session).and_then(|l| l.state.items().iter().rev().find_map(|i| if let tessel_proto::ItemBody::User { text, .. } = &i.body { Some(text) } else { None }));
        self.asked_in(session).is_some_and(|a| a.out.is_none()) && said.is_some_and(|t| tessel_proto::slack::read(t).who.is_none())
    }

    pub(super) fn support_save(&self) {
        let kept = Kept { threads: self.asked.values().map(|a| (a.ask.clone(), a.session)).collect(), main: self.asked.values().filter(|a| a.main).map(|a| a.session).collect(), heard: self.asked.iter().filter(|(_, a)| !a.main).map(|(k, a)| (k.clone(), (a.seen.clone(), a.untold.clone()))).collect() };
        if let Ok(b) = serde_json::to_vec(&kept) {
            let _ = std::fs::write(self.support_file(), b);
        }
    }

    pub(super) fn support_listen(&self) {
        if self.cfg.slack.is_some() || crate::workers::is_worker(&self.cfg.paths.home) {
            return;
        }
        let (heard_tx, mut heard_rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(support::listen(self.cfg.paths.home.clone(), heard_tx));
        let tx = self.tx.clone();
        tokio::spawn(async move {
            while let Some(h) = heard_rx.recv().await {
                if tx.send(HubMsg::SlackHeard(Box::new(h))).is_err() {
                    return;
                }
            }
        });
    }

    pub(super) fn slack_heard(&mut self, heard: Heard) {
        let ask = match heard {
            Heard::Stop { channel, thread } => {
                let key = format!("{channel}:{thread}");
                if let Some(s) = self.asked.get(&key).map(|a| a.session)
                    && let Some(agent) = self.sessions.get(&s).and_then(|l| l.agent.as_ref())
                {
                    agent.interrupt();
                }
                return;
            }
            Heard::Pressed { user, allow, value, channel, ts } => return self.support_pressed(user, allow, value, channel, ts),
            Heard::Ask(a) => a,
        };
        if self.heard_ts.contains(&ask.ts) {
            return;
        }
        self.heard_ts.push_back(ask.ts.clone());
        if self.heard_ts.len() > 500 {
            self.heard_ts.pop_front();
        }
        let profile = crate::profile::load(&self.cfg.paths.home);
        if !support::allowed(&ask.user, &profile.slack_askers) {
            eprintln!("tesseld: slack: {} isn't in Who Can Ask, so tessel didn't answer", ask.user);
            return;
        }
        if self.asked.get(&ask.key()).is_some_and(|a| a.main) && !profile.is_me(&ask.user) {
            let api = self.slack_api();
            tokio::spawn(async move {
                if let Some(api) = api.await {
                    support::say(api.as_ref(), &ask, &format!("{} answers here once this account is picked for its DMs, in tessel's Settings › Agents.", tessel_proto::MAIN_AGENT)).await;
                }
            });
            return;
        }
        let (home, stub, tx) = (self.cfg.paths.home.clone(), self.cfg.slack.clone(), self.tx.clone());
        let known = self.asked.contains_key(&ask.key());
        let seen = self.asked.get(&ask.key()).filter(|a| !a.main).map(|a| a.seen.clone());
        let (me, askers) = (self.slack_bot.clone(), profile.slack_askers.clone());
        tokio::spawn(async move {
            let Ok(api) = crate::slack::connect(home, stub).await else { return };
            let mut ask = ask;
            if !known {
                support::place(api.as_ref(), &mut ask).await;
            }
            if let Some(seen) = &seen
                && let Some(heard) = support::overheard(api.as_ref(), &ask, seen, me, &askers).await
            {
                let _ = tx.send(HubMsg::Overheard { key: ask.key(), heard: Box::new(heard) });
            }
            let (asker, thread) = if known {
                (support::replied(api.as_ref(), &mut ask).await, String::new())
            } else {
                match support::thread(api.as_ref(), &mut ask).await {
                    Ok(t) => t,
                    Err(e) => {
                        support::say(api.as_ref(), &ask, &format!("I couldn't read this thread: {}", e.sentence())).await;
                        return;
                    }
                }
            };
            let brought = crate::slack_files::bring(api.as_ref(), &ask.files).await;
            if !brought.missed.is_empty() {
                support::say(api.as_ref(), &ask, &brought.missed.join("\n")).await;
            }
            let _ = tx.send(HubMsg::SupportRead { ask: Box::new(ask), asker, thread, brought: Box::new(brought), api });
        });
    }

    pub(super) fn support_read(&mut self, mut ask: Ask, asker: String, thread: String, brought: crate::slack_files::Brought, api: Arc<dyn crate::slack::Api>) {
        let key = ask.key();
        if let Some(before) = self.asked.get(&key) {
            if ask.place.is_empty() {
                ask.place = before.ask.place.clone();
            }
            if ask.link.is_empty() {
                ask.link = before.ask.link.clone();
            }
        }
        let title = format!("{}{}", tessel_proto::slack::UNNAMED, crate::activity::truncate(if ask.text.trim().is_empty() { "debug this" } else { ask.text.trim() }));
        let existing = self.asked.get(&key).map(|a| a.session).filter(|s| self.sessions.contains_key(s));
        let main = existing.map_or_else(|| ask.dm && crate::profile::load(&self.cfg.paths.home).is_me(&ask.user), |s| self.in_a_dm(s));
        if main {
            return self.dm_read(ask, existing, &thread, brought, api);
        }
        let crate::slack_files::Brought { files, words, missed } = brought;
        let lost = if missed.is_empty() { "" } else { LOST };
        let said = support::with_shared(&ask);
        let (session, text) = match existing {
            Some(s) => (s, support::follow_up(&asker, &said)),
            None => {
                let cwd = self.cfg.paths.home.join("support");
                let _ = std::fs::create_dir_all(&cwd);
                let cwd = cwd.to_string_lossy().into_owned();
                let mut linked = self.known_roots();
                linked.retain(|r| Path::new(r).is_dir());
                let c = Create { cmd_id: Uuid::new_v4(), cwd: cwd.clone(), goal: Some(title.clone()), prompt: None, attachments: Vec::new(), model: Some(self.settings.role("support")), parent: None, fork: None, task: None, linked, team: None };
                let Ok(Response::Session { summary }) = self.create_session(c, cwd, None) else { return };
                (summary.id, support::prompt(&asker, &said, &thread))
            }
        };
        let since = self.sessions.get(&session).and_then(|l| l.state.items().iter().map(|i| i.seq).max()).unwrap_or(0);
        let out = Some(support::spawn(std::future::ready(Some(api.clone())), ask.clone(), title));
        self.asked_by.insert(session, key.clone());
        let mut a = Asked { out, since, api: Some(api), ..Asked::new(session, ask, false) };
        if let Some(before) = self.asked.remove(&key) {
            (a.put, a.seen, a.untold, a.look_at) = (before.put, before.seen, before.untold, before.look_at);
        }
        self.asked.insert(key, a);
        self.support_save();
        if let Err(e) = self.send_user(session, Uuid::new_v4(), format!("{}{words}{lost}", text.trim_end()), files) {
            self.support_says(session, format!("I couldn't start: {}", e.message));
        }
    }

    fn dm_read(&mut self, ask: Ask, existing: Option<SessionId>, thread: &str, brought: crate::slack_files::Brought, api: Arc<dyn crate::slack::Api>) {
        let crate::slack_files::Brought { files, words, missed } = brought;
        let whole = support::with_shared(&ask);
        if whole.is_empty() && files.is_empty() && words.is_empty() {
            return;
        }
        let said = if existing.is_some() { whole } else { support::first_dm(&whole, thread) };
        let lost = if missed.is_empty() { "" } else { LOST };
        let text = format!("{said}{words}{lost}").trim().to_owned();
        let about = if ask.text.trim().is_empty() { ask.files.first().map(|f| f.name.clone()).unwrap_or_default() } else { ask.text.trim().to_owned() };
        let key = ask.key();
        let since = existing.map_or(0, |s| self.last_item(s));
        let out = support::spawn(std::future::ready(Some(api.clone())), ask.clone(), crate::activity::truncate(&about));
        let asked = |session, out| Asked { out: Some(out), since, api: Some(api), ..Asked::new(session, ask, true) };
        if let Some(s) = existing {
            self.asked.insert(key, asked(s, out));
            self.support_save();
            if let Err(e) = self.foreman_dm(Some(s), text, files) {
                self.support_says(s, format!("I couldn't start: {}", e.message));
            }
            return;
        }
        match self.foreman_dm(None, text, files) {
            Ok(s) => {
                self.asked_by.insert(s, key.clone());
                self.asked.insert(key, asked(s, out));
                self.support_save();
                self.publish_summary(s, now_ms());
            }
            Err(e) => {
                let _ = out.send(Op::Done { text: format!("I couldn't start: {}", e.message), steps: Vec::new() });
            }
        }
    }

    pub(super) fn last_item(&self, session: SessionId) -> u64 {
        self.sessions.get(&session).and_then(|l| l.state.items().iter().map(|i| i.seq).max()).unwrap_or(0)
    }

    pub(super) fn slack_api(&self) -> impl Future<Output = Option<Arc<dyn crate::slack::Api>>> + Send + 'static {
        let (home, stub) = (self.cfg.paths.home.clone(), self.cfg.slack.clone());
        async move { crate::slack::connect(home, stub).await.ok() }
    }

    fn asked_in(&self, session: SessionId) -> Option<&Asked> {
        self.asked_by.get(&session).and_then(|k| self.asked.get(k))
    }

    pub(super) fn in_a_dm(&self, session: SessionId) -> bool {
        self.foreman_from_slack || self.asked_in(session).is_some_and(|a| a.main)
    }

    pub(super) fn answers_as_support(&self, session: SessionId) -> bool {
        self.asked_by.contains_key(&session) && !self.in_a_dm(session)
    }

    pub(super) fn dm_owes(&mut self, session: SessionId) {
        let last = self.last_item(session);
        if let Some(a) = self.asked_by.get(&session).and_then(|k| self.asked.get_mut(k)).filter(|a| a.main) {
            a.owes = Some(last);
        }
    }

    fn dm_opens(&mut self, session: SessionId) {
        let Some(since) = self.asked_in(session).filter(|a| a.main && a.out.is_none()).and_then(|a| a.owes) else { return };
        let Some(live) = self.sessions.get(&session) else { return };
        if !live.state.turn_open() || !live.state.items().iter().any(|i| i.seq > since && matches!(i.body, tessel_proto::ItemBody::User { .. })) {
            return;
        }
        let (title, api) = (live.state.meta.goal.clone(), self.slack_api());
        let Some(a) = self.asked_by.get(&session).and_then(|k| self.asked.get_mut(k)) else { return };
        a.out = Some(support::spawn(api, a.ask.clone(), title));
        (a.since, a.owes, a.pushed) = (since, None, std::time::Instant::now());
    }

    pub(super) fn dm_asks(&self, session: SessionId) -> Vec<String> {
        if !self.in_a_dm(session) {
            return Vec::new();
        }
        let profile = crate::profile::load(&self.cfg.paths.home);
        let found = if profile.claude_servers { self.own_fresh().or_else(|| self.own_stale()).unwrap_or_default() } else { Vec::new() };
        let servers = profile.mcp.iter().map(|m| m.slug()).chain(found.into_iter().map(|o| o.found.name)).filter(|n| !n.is_empty()).map(|n| format!("mcp__{}", connected::as_claude_names(&n)));
        support::asks_in_a_dm().into_iter().chain(servers).collect()
    }

    fn dm_judge(&self, req: &tessel_proto::PermissionRequest) -> support::Judged {
        support::judge_dm(&req.tool, &req.input, |id| self.title_by(id))
    }

    fn title_by(&self, id: &str) -> Option<String> {
        let id = id.trim_start_matches('@').to_lowercase();
        let mut hits = self.tasks.values().filter(|t| !id.is_empty() && t.id.starts_with(&id));
        hits.next().filter(|_| hits.next().is_none()).map(|t| t.title.clone())
    }

    pub(super) fn landing_yes(&mut self, session: SessionId, req: &tessel_proto::PermissionRequest, decision: &tessel_proto::PermissionDecision) {
        if req.tool == support::TASK && matches!(decision, tessel_proto::PermissionDecision::Allow { .. }) && self.answers_as_support(session) {
            let yes = self.landings.entry(session).or_default();
            yes.retain(|(at, _)| at.elapsed() < YES_LASTS);
            yes.push((std::time::Instant::now(), req.input.clone()));
        }
    }

    fn may_land(&self, session: SessionId, op: &str, same: impl Fn(&dyn Fn(&str) -> String) -> bool) -> bool {
        self.landings.get(&session).into_iter().flatten().filter(|(at, _)| at.elapsed() < YES_LASTS).any(|(_, input)| {
            let said = |k: &str| input[k].as_str().unwrap_or_default().trim().to_owned();
            said("op") == op && same(&said)
        })
    }

    pub(super) fn dm_answers(&self, session: SessionId, req: &tessel_proto::PermissionRequest) -> Option<tessel_proto::PermissionDecision> {
        let a = self.asked_in(session).filter(|a| a.main)?;
        match self.dm_judge(req) {
            support::Judged::Allow => Some(tessel_proto::PermissionDecision::Allow { updated_input: None }),
            support::Judged::Deny(message) if a.out.is_some() => Some(tessel_proto::PermissionDecision::Deny { message }),
            support::Judged::Ask(_) if matches!(req.tool.as_str(), "Edit" | "MultiEdit" | "Write" | "NotebookEdit") => {
                let path = req.input["file_path"].as_str().or(req.input["notebook_path"].as_str()).unwrap_or_default();
                crate::glance::in_a_checkout(path, &self.own_places(session)).then_some(tessel_proto::PermissionDecision::Allow { updated_input: None })
            }
            _ => None,
        }
    }

    fn own_places(&self, session: SessionId) -> Vec<std::path::PathBuf> {
        let cwd = self.sessions.get(&session).map(|l| std::path::PathBuf::from(&l.state.meta.cwd));
        cwd.into_iter().chain([self.cfg.paths.workspaces.clone(), self.cfg.apps.clone(), self.cfg.projects.clone(), "/tmp".into()]).collect()
    }

    pub(super) fn glances(&mut self, session: SessionId, generation: u64, req: &tessel_proto::PermissionRequest) -> bool {
        if req.tool != "Bash" || !self.asked_by.contains_key(&session) {
            return false;
        }
        let judged = if self.in_a_dm(session) { self.dm_judge(req) } else { support::judge(&req.tool, &req.input) };
        let Some(ask) = matches!(judged, support::Judged::Ask(_)).then(|| crate::glance::ask(req.input["command"].as_str().unwrap_or_default())).flatten() else { return false };
        self.glancing.insert((session, req.request_id.clone()), (generation, req.clone()));
        let (backend, tx, request) = (self.backend.clone(), self.tx.clone(), req.request_id.clone());
        tokio::spawn(async move {
            let kind = crate::glance::at(backend, ask).await;
            let _ = tx.send(HubMsg::Glanced { session, generation, request, kind });
        });
        true
    }

    pub(super) fn glanced(&mut self, session: SessionId, generation: u64, request: tessel_proto::RequestId, kind: crate::glance::Kind) {
        use crate::glance::Kind;
        let Some((was, req)) = self.glancing.remove(&(session, request)) else { return };
        let Some(live) = self.sessions.get(&session).filter(|l| was == generation && l.generation == generation) else { return };
        if kind == Kind::Looks || kind == Kind::Works && self.in_a_dm(session) {
            if let Some(agent) = &live.agent {
                eprintln!("tesseld: slack: {session} ran without asking ({kind:?}): {}", support::short(req.input["command"].as_str().unwrap_or_default(), 200));
                agent.answer(&req, &tessel_proto::PermissionDecision::Allow { updated_input: None });
            }
            return;
        }
        let _ = self.apply(session, Input::Agent(tessel_proto::AgentEvent::PermissionRequested { request: req }));
    }

    fn support_says(&mut self, session: SessionId, text: String) {
        let Some(key) = self.asked_by.get(&session).cloned() else { return };
        if let Some(out) = self.asked.get_mut(&key).and_then(|a| a.out.take()) {
            let _ = out.send(Op::Done { text, steps: Vec::new() });
        }
    }

    pub(super) fn support_kubeconfig(&self) -> Option<String> {
        let k = self.cfg.paths.home.join("support").join(".kube").join("config");
        k.is_file().then(|| k.to_string_lossy().into_owned())
    }

    pub(super) fn support_permits(&mut self, session: SessionId) {
        let Some(key) = self.asked_by.get(&session).cloned() else { return };
        let main = self.in_a_dm(session);
        let here = self.asked_in_tessel(session);
        if main && self.asked.get(&key).is_none_or(|a| a.out.is_none()) {
            return;
        }
        let pending: Vec<tessel_proto::PermissionRequest> = self.sessions.get(&session).map(|l| l.state.pending().to_vec()).unwrap_or_default();
        for req in pending {
            match if main { self.dm_judge(&req) } else { support::judge_in_thread(&req.tool, &req.input, |id| self.title_by(id)) } {
                support::Judged::Allow => self.support_answer(session, &req, tessel_proto::PermissionDecision::Allow { updated_input: None }),
                support::Judged::Deny(message) => self.support_answer(session, &req, tessel_proto::PermissionDecision::Deny { message }),
                support::Judged::Ask(_) if here => {}
                support::Judged::Ask(what) => {
                    let later = self.slack_api();
                    let Some(a) = self.asked.get_mut(&key) else { continue };
                    if a.put.contains_key(&req.request_id.0) {
                        continue;
                    }
                    a.put.insert(req.request_id.0.clone(), Default::default());
                    let api = a.api.clone();
                    if api.is_none() && a.out.is_none() && !main {
                        self.support_answer(session, &req, tessel_proto::PermissionDecision::Deny { message: "Nobody's there to approve it: say what you'd do in your reply instead.".into() });
                        continue;
                    }
                    let ask = a.ask.clone();
                    let value = format!("{session}|{}", req.request_id.0);
                    let (request, tx) = (req.request_id.0.clone(), self.tx.clone());
                    tokio::spawn(async move {
                        let Some(api) = (match api {
                            Some(api) => Some(api),
                            None => later.await,
                        }) else { return };
                        let names = support::names(api.as_ref(), [ask.user.clone()]).await;
                        let who = names.get(&ask.user).cloned().unwrap_or_else(|| "Hey".into());
                        let blocks = support::approval(&who, &what, &value);
                        let put = api.call("chat.postMessage", &[("channel", ask.channel.clone()), ("thread_ts", ask.thread.clone()), ("text", format!("May I {what}?")), ("blocks", blocks.to_string())]).await;
                        if let Some(ts) = put.ok().and_then(|v| v["ts"].as_str().map(str::to_owned)) {
                            let _ = tx.send(HubMsg::ApprovalPut { session, request, channel: ask.channel, ts });
                        }
                    });
                }
            }
        }
    }

    fn support_answer(&mut self, session: SessionId, req: &tessel_proto::PermissionRequest, decision: tessel_proto::PermissionDecision) {
        self.connection_yes(session, req, &decision);
        let Some(agent) = self.sessions.get(&session).and_then(|l| l.agent.as_ref()) else { return };
        agent.answer(req, &decision);
        let _ = self.apply(session, Input::Answered { request_id: req.request_id.clone(), decision });
    }

    fn support_pressed(&mut self, user: String, allow: bool, value: String, channel: String, ts: String) {
        let profile = crate::profile::load(&self.cfg.paths.home);
        let Some((session, request)) = value.split_once('|') else { return };
        let Ok(session) = session.parse::<SessionId>() else { return };
        let Some(main) = self.asked_in(session).map(|a| a.main) else { return };
        let api = self.slack_api();
        if !(if main { profile.is_me(&user) } else { support::allowed(&user, &profile.slack_askers) }) {
            tokio::spawn(async move {
                let Some(api) = api.await else { return };
                let _ = api.call("chat.postEphemeral", &[("channel", channel), ("user", user), ("text", "Only people in tessel's Who Can Ask list can approve this.".into())]).await;
            });
            return;
        }
        let req = self.sessions.get(&session).and_then(|l| l.state.pending().iter().find(|p| p.request_id.0 == request).cloned());
        let said = match &req {
            Some(_) if allow && main => String::new(),
            Some(r) => format!("<@{user}> {}: {}", if allow { "approved" } else { "denied" }, support::in_a_line(&r.tool, &r.input)),
            None => "This was already answered.".to_owned(),
        };
        if let Some(req) = req {
            let decision = if allow { tessel_proto::PermissionDecision::Allow { updated_input: None } } else { tessel_proto::PermissionDecision::Deny { message: "They denied it in Slack: don't do it, and say what you'd suggest instead.".into() } };
            self.landing_yes(session, &req, &decision);
            self.support_answer(session, &req, decision);
        }
        self.approval_reads(channel, ts, said);
    }

    pub(super) fn origin_of(&self, session: SessionId) -> Option<tessel_proto::Origin> {
        if let Some(a) = self.asked_by.get(&session).and_then(|k| self.asked.get(k)) {
            let label = if a.ask.place.is_empty() { (if a.ask.dm { "Slack DM" } else { "Slack thread" }).to_owned() } else { a.ask.place.clone() };
            return Some(tessel_proto::Origin { kind: "slack".into(), label, link: (!a.ask.link.is_empty()).then(|| a.ask.link.clone()), thread: true });
        }
        if let Some(t) = self.tasks.values().find(|t| t.session == Some(session)) {
            if let Some(o) = t.source.as_deref().or(t.issue.as_deref()).and_then(tessel_proto::Origin::of_link) {
                return Some(o);
            }
            if let Some(by) = t.filed_by {
                if let Some(o) = self.origin_of(by) {
                    return Some(o);
                }
                let label = self.sessions.get(&by).map(|l| l.state.meta.goal.clone()).unwrap_or_else(|| "an agent".into());
                return Some(tessel_proto::Origin { kind: "agent".into(), label, link: None, thread: false });
            }
            return Some(tessel_proto::Origin { kind: "you".into(), label: "You".into(), link: None, thread: false });
        }
        self.sessions.get(&session).and_then(|l| l.state.meta.parent).map(|p| tessel_proto::Origin { kind: "agent".into(), label: self.sessions.get(&p).map(|l| l.state.meta.goal.clone()).unwrap_or_default(), link: None, thread: false })
    }

    pub(super) fn stamp(&self, mut s: SessionSummary) -> SessionSummary {
        s.origin = self.origin_of(s.id);
        s.queued = self.queued.get(&s.id).map(|q| q.iter().map(|m| m.text.clone()).collect()).unwrap_or_default();
        self.stamp_limit(&mut s);
        s.pr = self.follows.get(&s.id).map(|f| f.watch.clone());
        s.archived_ms = self.archived.get(&s.id).copied();
        s.snoozed_until = self.snoozed.get(&s.id).filter(|z| z.on == snooze::session_mark(&s)).map(|z| z.until_ms);
        s
    }

    pub(super) fn slack_hears(&self, id: &str, text: String) {
        if !self.tasks.get(id).and_then(|t| t.filed_by).is_some_and(|s| self.in_a_dm(s)) {
            self.slack_says(id, text);
        }
    }

    pub(super) fn slack_says(&self, id: &str, text: String) {
        self.slack_shows(id, text, Vec::new());
    }

    pub(super) fn slack_opened(&self, id: &str, url: &str) {
        let Some(t) = self.tasks.get(id) else { return };
        let mine = t.filed_by.is_some_and(|s| self.in_a_dm(s));
        let shots = t.shots.iter().filter(|_| mine).filter_map(|s| crate::slack_files::may_send(&self.cfg.paths.home, Path::new(s)).ok()).take(3).collect();
        self.slack_shows(id, format!("Opened <{url}|a pull request> for {}. It's tested and waiting for your review.", t.title), shots);
    }

    fn slack_shows(&self, id: &str, text: String, shots: Vec<std::path::PathBuf>) {
        let Some(t) = self.tasks.get(id) else { return };
        let Some(ask) = t.filed_by.and_then(|s| self.asked_by.get(&s)).and_then(|k| self.asked.get(k)).map(|a| a.ask.clone()) else { return };
        let api = self.slack_api();
        tokio::spawn(async move {
            let Some(api) = api.await else { return };
            if shots.is_empty() || crate::slack_files::send(api.as_ref(), &ask.channel, &ask.thread, &shots, &text).await.is_err() {
                support::say(api.as_ref(), &ask, &text).await;
            }
        });
    }

    pub(super) fn slack_moved(&self, id: &str, from: tessel_proto::task::TaskState) {
        use tessel_proto::task::TaskState;
        let Some(t) = self.tasks.get(id).filter(|t| t.state != from && !t.walk) else { return };
        let Some(by) = t.filed_by.or_else(|| self.tasks.get(t.parent.as_ref()?)?.filed_by).filter(|s| self.in_a_dm(*s)) else { return };
        let text = match (t.state, &t.ask) {
            (TaskState::Review, Some(why)) if !t.plan => format!("“{}” needs you: {}", t.title, support::brief(why)),
            (TaskState::Landed, _) if t.plan && t.pr.is_none() => format!("“{}” is done.", t.title),
            _ => return,
        };
        let Some(ask) = self.asked_in(by).map(|a| a.ask.clone()) else { return };
        let api = self.slack_api();
        tokio::spawn(async move {
            if let Some(api) = api.await {
                support::say(api.as_ref(), &ask, &text).await;
            }
        });
    }

    pub(super) fn slack_send(&mut self, client: ClientId, id: u64, text: String, files: Vec<String>, task: Option<String>) -> Option<Result<Response, RpcError>> {
        let no = |why: String| Some(Err(RpcError::new(ErrorCode::Conflict, why)));
        let Some(session) = self.asking_agent(client).filter(|_| self.asks_as_foreman(client)) else {
            return no(format!("only {} writes to the person in Slack", tessel_proto::MAIN_AGENT));
        };
        let me = crate::profile::load(&self.cfg.paths.home).slack_me;
        if me.is_empty() {
            return no("tessel doesn't know which Slack account is theirs: they pick it under Escher DMs in Settings › Agents, or tell you their member ID (their Slack profile, ⋮, Copy member ID) for you to set as slack_me".into());
        }
        let mut paths: Vec<std::path::PathBuf> = files.iter().map(|f| crate::projects::expand(f)).collect();
        if let Some(task) = &task {
            let Some(t) = self.tasks.get(task) else { return no(format!("there's no task {task}")) };
            let steps = self.tasks.values().filter(|k| t.plan && k.parent.as_ref() == Some(task)).flat_map(|k| k.shots.iter());
            let shots: Vec<std::path::PathBuf> = t.shots.iter().chain(steps).map(std::path::PathBuf::from).filter(|p| p.is_file()).collect();
            if shots.is_empty() && paths.is_empty() {
                return no(format!("“{}” has no screenshots", t.title));
            }
            paths.extend(shots);
        }
        if paths.is_empty() && text.trim().is_empty() {
            return no("say what to send: text, files, or the id of a task for its screenshots".into());
        }
        let left = paths.len().saturating_sub(crate::slack_files::MOST);
        paths.truncate(crate::slack_files::MOST);
        for p in &mut paths {
            match crate::slack_files::may_send(&self.cfg.paths.home, p) {
                Ok(real) => *p = real,
                Err(why) => return no(why),
            }
        }
        let there = self.asked_in(session).filter(|a| a.main).map(|a| a.ask.clone());
        let title = self.sessions.get(&session).map(|l| l.state.meta.goal.clone()).unwrap_or_default();
        let (api, tx) = (self.slack_api(), self.tx.clone());
        tokio::spawn(async move {
            let done = |ask: Option<Ask>, api, result| {
                let _ = tx.send(HubMsg::SlackSent { client, id, session, ask: ask.map(Box::new), api, result });
            };
            let Some(api) = api.await else { return done(None, None, Err(crate::slack::NOT_CONNECTED.into())) };
            let (ask, fresh) = match there {
                Some(ask) => (ask, false),
                None => {
                    let first = if text.trim().is_empty() { title.clone() } else { text.trim().to_owned() };
                    let made = api.call("chat.postMessage", &[("channel", me.clone()), ("text", first)]).await;
                    let made = match made {
                        Ok(v) => v,
                        Err(e) => return done(None, None, Err(e.sentence())),
                    };
                    let (Some(channel), Some(ts)) = (made["channel"].as_str(), made["ts"].as_str()) else { return done(None, None, Err("Slack didn't say where it put the message".into())) };
                    let mut ask = Ask { channel: channel.into(), thread: ts.into(), ts: ts.into(), user: me, team: String::new(), text: title, dm: true, place: String::new(), link: String::new(), files: Vec::new(), shared: String::new() };
                    support::place(api.as_ref(), &mut ask).await;
                    (ask, true)
                }
            };
            let sent = match (paths.is_empty(), fresh) {
                (true, true) => Ok(()),
                (true, false) => api.call("chat.postMessage", &[("channel", ask.channel.clone()), ("thread_ts", ask.thread.clone()), ("text", text)]).await.map(|_| ()).map_err(|e| e.sentence()),
                (false, _) => crate::slack_files::send(api.as_ref(), &ask.channel, &ask.thread, &paths, if fresh { "" } else { &text }).await,
            };
            let more = if left > 0 { format!(" {left} more pictures weren't: ten at a time.") } else { String::new() };
            let result = sent.map(|()| format!("sent.{more}{}", if fresh { support::FROM_SLACK } else { "" }));
            done(fresh.then_some(ask), Some(api), result);
        });
        None
    }

    pub(super) fn slack_sent(&mut self, client: ClientId, id: u64, session: SessionId, ask: Option<Ask>, api: Option<Arc<dyn crate::slack::Api>>, result: Result<String, String>) {
        if let Some(ask) = ask.filter(|_| self.sessions.contains_key(&session)) {
            let (key, last) = (ask.key(), self.last_item(session));
            self.asked_by.insert(session, key.clone());
            self.asked.insert(key, Asked { since: last, api, ..Asked::new(session, ask, true) });
            self.support_save();
            self.tell_allowed(session);
            self.publish_summary(session, now_ms());
        }
        self.respond(client, id, result.map(|text| Response::Said { text }).map_err(|e| RpcError::new(ErrorCode::Conflict, e)));
    }

    pub(super) fn support_guard(&self, session: SessionId) -> Option<tessel_agent::backend::Guard> {
        self.answers_as_support(session).then(|| tessel_agent::backend::Guard { note: support::NOTE.to_owned(), allow: support::allow(), ask: support::ask(), deny: support::deny(), strict: false, only: Vec::new() })
    }

    pub(super) fn support_asks(&self, client: ClientId) -> Option<SessionId> {
        let c = self.clients.get(&client).filter(|c| !c.person)?;
        c.chat.map(crate::peer::Chat::session).filter(|s| self.answers_as_support(*s))
    }

    pub(super) fn support_may(&self, client: ClientId, req: &Request) -> Result<(), RpcError> {
        use tessel_proto::task::TaskAct;
        let Some(me) = self.support_asks(client) else { return Ok(()) };
        let filed = |id: &str| self.tasks.get(id).is_some_and(|t| t.filed_by == Some(me));
        let named = |said: &dyn Fn(&str) -> String, id: &str| Some(said("id").trim_start_matches('@').to_lowercase()).is_some_and(|p| !p.is_empty() && id.starts_with(&p));
        let may = match req {
            Request::Hello { .. } | Request::Settings | Request::TaskList | Request::SessionList | Request::Presence => true,
            Request::TaskCreate { from, land, walk: false, attachments, title, spec, .. } => {
                let past = land.as_deref().filter(|l| support::past_review(l));
                *from == Some(me) && attachments.is_empty() && past.is_none_or(|l| self.may_land(me, "add", |said| said("land") == l && said("title") == title.trim() && said("spec") == spec.trim()))
            }
            Request::TaskAct { id, act: TaskAct::Land } => filed(id) && self.may_land(me, "land", |said| named(said, id)),
            Request::TaskAct { id, act: TaskAct::Lands { land } } => filed(id) && (!support::past_review(land) || self.may_land(me, "finish", |said| said("land") == *land && named(said, id))),
            Request::TaskAct { id, act: TaskAct::Ready | TaskAct::Change { .. } } => filed(id),
            Request::TaskEdit { id, title: None, spec: None, resume: None, .. } => filed(id),
            Request::Ask { session, .. } | Request::SurfaceOp { session, .. } | Request::SessionNotify { session, .. } => *session == me,
            _ => false,
        };
        if may { Ok(()) } else { Err(RpcError::new(ErrorCode::Conflict, "an agent answering in Slack can't do that: file a task for it, or say it in your reply")) }
    }

    pub(super) fn support_progress(&mut self, session: SessionId, ended: bool) {
        self.dm_opens(session);
        let Some(key) = self.asked_by.get(&session).cloned() else { return };
        let Some(live) = self.sessions.get(&session) else { return };
        let Some(a) = self.asked.get_mut(&key) else { return };
        let Some(out) = a.out.clone() else { return };
        let items = live.state.items();
        let steps = support::steps(items, a.since);
        if ended {
            let waits = a.main && live.state.limited().is_some();
            let text = if waits { "I've hit the usage limit. I'll answer here once it resets.".to_owned() } else { support::answer(items, a.since).unwrap_or_else(|| "I stopped before I had an answer.".into()) };
            let last = items.iter().map(|i| i.seq).max().unwrap_or(0);
            let told = |since: u64| items.iter().any(|i| i.seq > since && matches!(i.body, tessel_proto::ItemBody::User { .. }));
            a.owes = if waits { Some(last) } else { a.owes.filter(|o| !told(*o)) };
            let _ = out.send(Op::Done { text, steps });
            a.out = None;
            self.support_named(session);
        } else if a.pushed.elapsed() >= std::time::Duration::from_millis(1500) && !steps.is_empty() {
            a.pushed = std::time::Instant::now();
            let _ = out.send(Op::Steps(steps));
        }
    }
}
