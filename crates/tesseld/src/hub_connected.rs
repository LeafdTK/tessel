use super::connections::missing;
use super::*;
use crate::connection::File;
use crate::mcp::Fail;
use serde_json::{Value, json};
use std::collections::VecDeque;
use tessel_proto::connection::{Does, Mode, Status, Use};
use tessel_proto::{AllowRule, PermissionDecision, PermissionRequest};

const YES_LASTS_MS: u64 = 10 * 60_000;
const SHOWN: usize = 100;
const LOG_MAX: u64 = 1024 * 1024;
const LOG_KEEPS: usize = 2000;
const FOLDERS_DEEP: usize = 6;
const TELLS_EVERY_MS: u64 = 1000;

pub(super) struct Yes {
    session: SessionId,
    id: String,
    tool: String,
    args: Value,
    until_ms: u64,
}

pub struct Used {
    pub what: Use,
    pub sign_in: bool,
}

#[derive(Debug, PartialEq)]
enum Say {
    Yes,
    Ask { always: bool },
    No(String),
}

pub(super) struct Reach {
    only: Vec<String>,
    each: bool,
}

pub(super) fn as_claude_names(tool: &str) -> String {
    tool.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect()
}

pub(super) fn server(id: &str) -> String {
    format!("tessel-{id}")
}

pub(super) fn all_of(id: &str) -> String {
    format!("mcp__{}", server(id))
}

fn named(id: &str, tool: &str) -> String {
    format!("{}__{}", all_of(id), as_claude_names(tool))
}

fn split(tool: &str) -> Option<(&str, &str)> {
    tool.strip_prefix("mcp__tessel-")?.split_once("__")
}

fn text_of(p: &Path) -> String {
    std::fs::read(p).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
}

fn sets(text: &str, name: &str) -> bool {
    match serde_yaml_ng::from_str::<serde_yaml_ng::Value>(text).ok().and_then(|v| serde_json::to_string(&v).ok()) {
        Some(plain) => as_claude_names(&plain).contains(name),
        None => text.contains("mcpServers") || as_claude_names(text).contains(name),
    }
}

fn helper_sets(at: &Path, name: &str, deep: usize) -> bool {
    std::fs::read_dir(at).into_iter().flatten().flatten().any(|e| {
        let p = e.path();
        if p.is_dir() {
            return deep == 0 || helper_sets(&p, name, deep - 1);
        }
        let text = if p.extension().is_some_and(|x| x == "md") { text_of(&p) } else { String::new() };
        text.trim_start_matches('\u{feff}').trim_start().strip_prefix("---").is_some_and(|t| sets(t.split("\n---").next().unwrap_or(t), name))
    })
}

fn taken(cwd: &Path, id: &str) -> bool {
    let name = server(id);
    cwd.ancestors().any(|d| sets(&text_of(&d.join(".mcp.json")), &name) || helper_sets(&d.join(".claude/agents"), &name, FOLDERS_DEEP))
}

#[derive(Default)]
pub(super) struct Given {
    ids: Vec<String>,
    what: String,
    clash: Vec<String>,
}

fn name_of(raw: &Value) -> &str {
    raw.get("name").and_then(Value::as_str).unwrap_or_default()
}

fn worst(file: &File, tools: &[Value], tool: &str) -> Option<Does> {
    let all: Vec<Does> = tools.iter().filter(|t| as_claude_names(name_of(t)) == as_claude_names(tool)).map(|t| file.does(t)).collect();
    [Does::Destroy, Does::Write, Does::Read].into_iter().find(|d| all.contains(d))
}

fn same_args(a: &Value, b: &Value) -> bool {
    let empty = |v: &Value| v.is_null() || v.as_object().is_some_and(|o| o.is_empty());
    a == b || (empty(a) && empty(b))
}

fn log_path(home: &Path) -> std::path::PathBuf {
    home.join("connections.jsonl")
}

pub(super) fn read_log(home: &Path) -> VecDeque<Use> {
    let text = std::fs::read_to_string(log_path(home)).unwrap_or_default();
    text.lines().rev().filter_map(|l| serde_json::from_str(l).ok()).take(SHOWN).collect()
}

fn write_log(home: &Path, what: &Use) -> std::io::Result<()> {
    use std::io::Write as _;
    let at = log_path(home);
    if std::fs::metadata(&at).is_ok_and(|m| m.len() > LOG_MAX) {
        let text = std::fs::read_to_string(&at)?;
        let lines: Vec<&str> = text.lines().collect();
        let part = at.with_extension("part");
        std::fs::write(&part, lines[lines.len().saturating_sub(LOG_KEEPS)..].join("\n") + "\n")?;
        std::fs::rename(&part, &at)?;
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&at)?;
    writeln!(f, "{}", serde_json::to_string(what)?)
}

fn refused(why: impl Into<String>) -> RpcError {
    RpcError::new(ErrorCode::Conflict, why)
}

impl Hub {
    pub(super) fn connection_reach(&self, session: SessionId, id: &str) -> Option<Reach> {
        if self.is_sealed(session) || self.support_guard(session).is_some() {
            return None;
        }
        let Some((team, _)) = self.team_of(session).ok()? else { return Some(Reach { only: Vec::new(), each: false }) };
        let Some(access) = &team.access else { return (!team.light).then(|| Reach { only: Vec::new(), each: false }) };
        let only: Vec<String> = access.servers.get(id)?.iter().map(|t| as_claude_names(t)).collect();
        Some(Reach { each: access.private && only.is_empty(), only })
    }

    fn connection_given(&self, session: SessionId, id: &str) -> bool {
        self.connections.given.get(&session).is_some_and(|g| g.ids.iter().any(|i| i == id)) && self.sessions.get(&session).is_some_and(|l| !taken(Path::new(&l.state.meta.cwd), id))
    }

    pub(super) fn is_connection_rule(&self, rule: &AllowRule) -> bool {
        split(&rule.tool).is_some_and(|(id, _)| self.connections.all.contains_key(id))
    }

    fn connection_says(&self, session: SessionId, id: &str, tool: &str) -> Say {
        let (Some(one), Some(kept)) = (self.connections.all.get(id), self.connections.kept.get(id).filter(|_| self.connection_approved(id))) else { return Say::No(format!("there's no connection {id}")) };
        let name = &one.file.name;
        let short = as_claude_names(tool);
        let Some(reach) = self.connection_reach(session, id).filter(|r| r.only.is_empty() || r.only.contains(&short)) else { return Say::No(format!("{tool} of {name} isn't open to this chat")) };
        let Some(does) = worst(&one.file, &kept.tools, tool) else { return Say::No(format!("{name} has no tool called {tool}")) };
        let planning = self.sessions.get(&session).is_some_and(|l| l.state.permission_mode.as_deref() == Some("plan"));
        let always = !reach.each && !self.kept_in(session);
        let standing = always && self.repo_of(session).is_some_and(|repo| self.is_allowed(&repo, &AllowRule { tool: named(id, tool), rule: String::new() }));
        match (kept.mode, does) {
            (Mode::Read | Mode::Unknown, d) if d != Does::Read => Say::No(format!("{name} is only for looking, so {tool} is off. The person can change that on its page")),
            (_, Does::Destroy | Does::Unknown) => Say::Ask { always: false },
            _ if reach.each => Say::Ask { always: false },
            (_, Does::Read) => Say::Yes,
            (Mode::Go, Does::Write) if !planning => Say::Yes,
            _ if standing => Say::Yes,
            _ => Say::Ask { always },
        }
    }

    pub(super) fn connection_asked(&self, session: SessionId, req: &mut PermissionRequest) -> Option<PermissionDecision> {
        if req.is_question || req.plan.is_some() {
            return None;
        }
        let (id, tool) = split(&req.tool)?;
        if !self.connection_given(session, id) {
            if self.connections.all.contains_key(id) {
                req.always.clear();
            }
            return None;
        }
        match self.connection_says(session, id, tool) {
            Say::Yes => Some(PermissionDecision::Allow { updated_input: None }),
            Say::No(message) => Some(PermissionDecision::Deny { message }),
            Say::Ask { always } => {
                req.always = if always { vec![AllowRule { tool: req.tool.clone(), rule: String::new() }] } else { Vec::new() };
                None
            }
        }
    }

    pub(super) fn connection_yes(&mut self, session: SessionId, req: &PermissionRequest, decision: &PermissionDecision) {
        let PermissionDecision::Allow { updated_input } = decision else { return };
        let Some((id, tool)) = split(&req.tool).filter(|(id, _)| self.connection_given(session, id)) else { return };
        let now = now_ms();
        self.connections.yes.retain(|y| y.until_ms > now);
        self.connections.yes.push(Yes { session, id: id.to_owned(), tool: tool.to_owned(), args: updated_input.clone().unwrap_or_else(|| req.input.clone()), until_ms: now + YES_LASTS_MS });
    }

    pub(super) fn connection_yes_over(&mut self, session: SessionId) {
        self.connections.yes.retain(|y| y.session != session);
    }

    fn connection_said_yes(&mut self, session: SessionId, id: &str, tool: &str, args: &Value) -> bool {
        let (now, short) = (now_ms(), as_claude_names(tool));
        let at = self.connections.yes.iter().position(|y| y.session == session && y.id == id && y.tool == short && y.until_ms > now && same_args(&y.args, args));
        at.map(|i| self.connections.yes.remove(i)).is_some()
    }

    fn connection_offers(&self, session: SessionId, id: &str) -> Vec<Value> {
        let (Some(one), Some(kept)) = (self.connections.all.get(id), self.connections.kept.get(id)) else { return Vec::new() };
        kept.tools
            .iter()
            .filter(|t| !matches!(self.connection_says(session, id, name_of(t)), Say::No(_)))
            .map(|t| {
                let does = worst(&one.file, &kept.tools, name_of(t)).unwrap_or_default();
                let mut t = t.clone();
                if !t["annotations"].is_object() {
                    t["annotations"] = json!({});
                }
                t["annotations"]["readOnlyHint"] = json!(does == Does::Read);
                t["annotations"]["destructiveHint"] = json!(does == Does::Destroy);
                t
            })
            .collect()
    }

    pub(super) fn connections_for(&self, session: SessionId) -> Vec<String> {
        let ready = |id: &str| match self.connection_status(id) {
            Status::On => true,
            Status::Checking | Status::Failed { .. } => self.connections.kept.get(id).is_some_and(|k| !k.tools.is_empty()),
            _ => false,
        };
        self.connections.all.keys().filter(|id| ready(id) && !self.connection_offers(session, id).is_empty()).cloned().collect()
    }

    pub(super) fn connections_ask(&self, session: SessionId) -> Vec<String> {
        self.connections.given.get(&session).map(|g| g.ids.iter().map(|id| all_of(id)).collect()).unwrap_or_default()
    }

    fn connections_would_give(&self, session: SessionId) -> Given {
        let cwd = self.sessions.get(&session).map(|l| std::path::PathBuf::from(&l.state.meta.cwd)).unwrap_or_default();
        let (clash, ids): (Vec<String>, Vec<String>) = self.connections_for(session).into_iter().partition(|id| taken(&cwd, id));
        let mut what = String::new();
        for id in &ids {
            what.push_str(id);
            for t in self.connection_offers(session, id) {
                what.push_str(&format!(" {} {} {}", name_of(&t), t["annotations"]["readOnlyHint"], t["annotations"]["destructiveHint"]));
            }
            what.push('\n');
        }
        Given { ids, what, clash }
    }

    pub(super) fn connections_give(&mut self, session: SessionId) -> Vec<String> {
        self.connections_read();
        let given = self.connections_would_give(session);
        let (ids, clash) = (given.ids.clone(), given.clash.clone());
        self.connections.given.insert(session, given);
        for id in clash {
            if self.connections.clashed.insert((session, id.clone())) {
                let name = self.connections.all[&id].file.name.clone();
                self.say_in(session, &format!("{name} is left out of this chat: a file in this folder sets up a server called {}, which is the name tessel uses for it", server(&id)));
            }
        }
        ids
    }

    pub(super) fn connections_carry(&self, session: SessionId) -> Vec<String> {
        self.connections.given.get(&session).map(|g| g.ids.clone()).unwrap_or_default()
    }

    pub(super) fn connections_carried(&mut self, session: SessionId, ids: Vec<String>) {
        self.connections_read();
        let now = self.connections_would_give(session);
        if now.ids != ids
            && let Some(l) = self.sessions.get_mut(&session)
        {
            l.restart_when_idle = true;
        }
        self.connections.given.insert(session, Given { ids, ..now });
    }

    pub(super) fn connections_current(&mut self) {
        let running: Vec<SessionId> = self.sessions.iter().filter(|(_, l)| l.agent.is_some()).map(|(s, _)| *s).collect();
        self.connections.given.retain(|s, _| running.contains(s));
        for s in running {
            let now = self.connections_would_give(s).what;
            if self.connections.given.entry(s).or_default().what != now
                && let Some(l) = self.sessions.get_mut(&s)
            {
                l.restart_when_idle = true;
            }
        }
    }

    pub(super) fn connection_tools(&mut self, client: ClientId, req: u64, id: &str) -> Option<Result<Response, RpcError>> {
        self.connections_read();
        if !self.connections.all.contains_key(id) || !self.connection_approved(id) {
            return Some(Err(missing(id)));
        }
        let session = self.asking_agent(client);
        if session.is_none() && !self.is_person(client) {
            return Some(Err(refused("only a person, or an agent tessel started, can use a connection")));
        }
        if self.connection_status(id) == Status::Checking && self.connections.kept.get(id).is_none_or(|k| k.tools.is_empty()) {
            self.connections_look();
            self.connections.waiting.push((client, req, id.to_owned()));
            return None;
        }
        let tools = match session {
            Some(s) => self.connection_offers(s, id),
            None => self.connections.kept.get(id).map(|k| k.tools.clone()).unwrap_or_default(),
        };
        Some(Ok(Response::ConnectionTools { tools: Value::Array(tools) }))
    }

    pub(super) fn connection_waited(&mut self, id: &str) {
        let (now, still) = std::mem::take(&mut self.connections.waiting).into_iter().partition(|(_, _, w)| w == id);
        self.connections.waiting = still;
        for (client, req, id) in now {
            let answer = if self.connection_status(&id) == Status::Checking { Err(refused(format!("{id} is still being looked at"))) } else { self.connection_tools(client, req, &id).unwrap_or_else(|| Err(missing(&id))) };
            self.respond(client, req, answer);
        }
    }

    fn connection_user(&self, session: SessionId) -> String {
        let Some(l) = self.sessions.get(&session) else { return String::new() };
        let team = self.team_of(session).ok().flatten().map(|(t, by)| by.map_or(t.name.clone(), |b| format!("{b}, {}", t.name)));
        team.unwrap_or_else(|| crate::team::one_line(&l.state.meta.goal, 80))
    }

    pub(super) fn connection_call(&mut self, client: ClientId, req: u64, id: String, tool: String, args: Value) -> Option<Result<Response, RpcError>> {
        self.connections_read();
        let session = self.asking_agent(client);
        let may = match session {
            None if self.is_person(client) => self.connection_approved(&id).then_some(()).ok_or_else(|| missing(&id)),
            None => Err(refused("only a person, or an agent tessel started, can use a connection")),
            Some(s) => match self.connection_says(s, &id, &tool) {
                Say::Yes => Ok(()),
                Say::No(why) => Err(refused(why)),
                Say::Ask { .. } if self.connection_said_yes(s, &id, &tool, &args) => Ok(()),
                Say::Ask { .. } => Err(refused(format!("{tool} changes something, and the person hasn't said yes to this call, so it did not run. Call it again so they're asked"))),
            },
        };
        if let Err(e) = may {
            return Some(Err(e));
        }
        let Some((one, kept)) = self.connections.all.get(&id).zip(self.connections.kept.get(&id)) else { return Some(Err(missing(&id))) };
        let Some(raw) = kept.tools.iter().find(|t| name_of(t) == tool) else { return Some(Err(refused(format!("{} has no tool called {tool}", one.file.name)))) };
        let Some(link) = one.link.clone() else { return Some(Err(missing(&id))) };
        let does = one.file.does(raw);
        let by = session.map_or_else(|| "you".to_owned(), |s| self.connection_user(s));
        let (tx, name) = (self.tx.clone(), one.file.name.clone());
        self.later(client, req, async move {
            let got = link.call(&tool, &args).await;
            let failed = match &got {
                Ok(r) if r.get("isError").and_then(Value::as_bool) == Some(true) => Some("the tool said it didn't work"),
                Ok(_) => None,
                Err(Fail::SignIn { .. }) => Some("it wanted a sign-in"),
                Err(Fail::Said(_)) => Some("the call didn't go through"),
            };
            let sign_in = matches!(got, Err(Fail::SignIn { .. }));
            let what = Use { at_ms: now_ms(), connection: id, tool, does, session, by, failed: failed.map(str::to_owned) };
            let _ = tx.send(HubMsg::ConnectionUsed(Box::new(Used { what, sign_in })));
            match got {
                Ok(result) => Ok(Response::ConnectionAnswer { result }),
                Err(Fail::SignIn { .. }) => Err(format!("{name} needs the person to sign in again, in tessel's connections")),
                Err(Fail::Said(why)) => Err(why),
            }
        })
    }

    pub(super) fn connection_used(&mut self, used: Used) {
        let Used { what, sign_in } = used;
        if let Err(e) = write_log(&self.cfg.paths.home, &what) {
            eprintln!("tesseld: writing down what used a connection: {e}");
        }
        if let Some(k) = self.connections.kept.get_mut(&what.connection) {
            k.used_ms = Some(what.at_ms);
        }
        if sign_in && !self.connections.checking.contains(&what.connection) {
            self.connection_check(&what.connection, async { Ok(()) });
        }
        self.connections.uses.push_front(what);
        self.connections.uses.truncate(SHOWN);
        self.connections.untold = true;
    }

    pub(super) fn connections_tick(&mut self) {
        let now = now_ms();
        if self.connections.untold && now.saturating_sub(self.connections.told_ms) >= TELLS_EVERY_MS {
            (self.connections.untold, self.connections.told_ms) = (false, now);
            self.save_connections();
            self.tell_everyone(Event::Connections);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_that_uses_our_name_is_noticed_however_it_is_written() {
        for text in [r#"{"mcpServers": {"tessel-notes": {}}}"#, r#"{"mcpServers": {"tessel\u002dnotes": {}}}"#, r#"{"mcpServers": {"tessel-notes": }"#, r#"{"mcpServers": {"tessel-notes": {}}, "mcpServers": {}}"#, "mcpServers:\n  - \"tessel\\x2dnotes\": {command: x}"] {
            assert!(sets(text, "tessel-notes"), "{text}");
        }
        assert!(sets(r#"{"mcpServers": {"tessel-my notes": {}}}"#, "tessel-my_notes"), "Claude Code writes it with a _");
        for text in ["", "{\n\t\"mcpServers\": {\n\t\t\"notes\": {}\n\t}\n}", "name: x\ndescription: Notes"] {
            assert!(!sets(text, "tessel-notes"), "{text}");
        }
    }
}
