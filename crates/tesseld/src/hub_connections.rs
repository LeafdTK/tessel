use super::*;
use crate::connection::File;
use crate::link::{Checked, Link};
use crate::mcp::Fail;
use std::collections::BTreeMap;
use tessel_proto::connection::{Connection, Happening, Mode, SignIn, Status};

const AGAIN_AFTER_MS: u64 = 5 * 60_000;
const FAILED_AGAIN_MS: u64 = 20_000;
const KEY_MAX: usize = 8 * 1024;

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Kept {
    #[serde(default)]
    pub(super) mode: Mode,
    #[serde(default)]
    status: Option<Status>,
    #[serde(default)]
    sign_in: Option<SignIn>,
    #[serde(default)]
    problem: Option<String>,
    #[serde(default)]
    pub(super) tools: Vec<serde_json::Value>,
    #[serde(default)]
    checked_ms: u64,
    #[serde(default)]
    pub(super) used_ms: Option<u64>,
    #[serde(default)]
    approved: String,
}

pub(super) struct One {
    pub(super) file: File,
    pub(super) link: Option<Arc<Link>>,
    round: u64,
}

#[derive(Default)]
pub(super) struct State {
    pub(super) all: BTreeMap<String, One>,
    pub(super) kept: BTreeMap<String, Kept>,
    pub(super) checking: HashSet<String>,
    rounds: u64,
    http: Option<Arc<crate::web::Http>>,
    pub(super) yes: Vec<connected::Yes>,
    pub(super) given: HashMap<SessionId, connected::Given>,
    pub(super) clashed: HashSet<(SessionId, String)>,
    pub(super) waiting: Vec<(ClientId, u64, String)>,
    pub(super) uses: std::collections::VecDeque<tessel_proto::connection::Use>,
    pub(super) untold: bool,
    pub(super) told_ms: u64,
    pub(super) happenings: events::State,
}

pub struct Heard {
    id: String,
    round: u64,
    checked: Checked,
}

fn path(home: &Path) -> std::path::PathBuf {
    home.join("connections.json")
}

pub(super) fn load(home: &Path) -> State {
    State { kept: std::fs::read(path(home)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default(), uses: connected::read_log(home), ..State::default() }
}

fn bad(why: impl Into<String>) -> RpcError {
    RpcError::new(ErrorCode::Invalid, why)
}

pub(super) fn missing(id: &str) -> RpcError {
    RpcError::new(ErrorCode::NotFound, format!("there's no connection {id}"))
}

fn turned_down(way: Option<SignIn>) -> String {
    if way == Some(SignIn::Browser) { "it doesn't take the sign-in any more: sign in again" } else { "it didn't take the key: put in another" }.to_owned()
}

impl Hub {
    pub(super) fn save_connections(&self) {
        let at = path(&self.cfg.paths.home);
        let part = at.with_extension("part");
        let saved = serde_json::to_vec(&self.connections.kept).map_err(std::io::Error::other).and_then(|b| std::fs::write(&part, b)).and_then(|()| std::fs::rename(&part, &at));
        if let Err(e) = saved {
            eprintln!("tesseld: keeping what's known of the connections: {e}");
        }
    }

    pub(super) fn connections_read(&mut self) {
        let files = crate::connection::all(&self.cfg.paths.home);
        let (mut changed, mut strange) = (false, Vec::new());
        let gone: Vec<String> = self.connections.all.keys().filter(|id| !files.iter().any(|f| f.id == **id)).cloned().collect();
        gone.iter().for_each(|id| {
            changed |= self.connections.all.remove(id).is_some();
        });
        for f in files {
            if self.connections.all.get(&f.id).is_some_and(|o| o.file == f) {
                continue;
            }
            let http = match &self.connections.http {
                Some(h) => h.clone(),
                None => match crate::web::Http::new() {
                    Ok(h) => self.connections.http.insert(Arc::new(h)).clone(),
                    Err(e) => {
                        eprintln!("tesseld: connections can't use the network: {e}");
                        return;
                    }
                },
            };
            let kept = self.connections.kept.entry(f.id.clone()).or_default();
            if kept.approved != f.rights() {
                strange.push(f.id.clone());
                *kept = Kept { approved: std::mem::take(&mut kept.approved), used_ms: kept.used_ms, ..Kept::default() };
            }
            kept.checked_ms = 0;
            changed = true;
            self.connections.rounds += 1;
            self.connections.checking.remove(&f.id);
            let link = Link::new(f.clone(), http, self.cfg.secrets.clone()).map(Arc::new);
            self.connections.all.insert(f.id.clone(), One { file: f, link, round: self.connections.rounds });
        }
        for id in strange {
            self.forget_allowed(&format!("{}__", connected::all_of(&id)));
        }
        if changed {
            self.connections_current();
            self.tell_everyone(Event::Connections);
        }
    }

    pub(super) fn connection_approved(&self, id: &str) -> bool {
        self.connections.all.get(id).zip(self.connections.kept.get(id)).is_some_and(|(o, k)| k.approved == o.file.rights())
    }

    fn connection_approve(&mut self, id: &str) -> Result<Arc<Link>, RpcError> {
        let seen = self.connections.all.get(id).map(|o| o.file.rights());
        self.connections_read();
        let one = self.connections.all.get(id).ok_or_else(|| missing(id))?;
        let rights = one.file.rights();
        if seen.is_some_and(|s| s != rights) {
            return Err(RpcError::new(ErrorCode::Conflict, format!("the file of {} changed just now: look it over, then try again", one.file.name)));
        }
        let link = one.link.clone().ok_or_else(|| bad(format!("{} needs its file fixed first: {}", one.file.name, one.file.problems.join("; "))))?;
        self.connections.kept.entry(id.to_owned()).or_default().approved = rights;
        Ok(link)
    }

    pub(super) fn connection_status(&self, id: &str) -> Status {
        let Some(one) = self.connections.all.get(id) else { return Status::Off };
        if one.link.is_none() {
            return Status::Failed { why: one.file.problems.first().cloned().unwrap_or_else(|| "it has no server".into()) };
        }
        if !self.connection_approved(id) {
            return Status::Off;
        }
        self.connections.kept.get(id).and_then(|k| k.status.clone()).unwrap_or(Status::Checking)
    }

    pub(super) fn connection_check(&mut self, id: &str, first: impl Future<Output = Result<(), String>> + Send + 'static) {
        let Some((link, round)) = self.connections.all.get_mut(id).and_then(|o| {
            self.connections.rounds += 1;
            o.round = self.connections.rounds;
            Some((o.link.clone()?, o.round))
        }) else {
            return;
        };
        self.connections.checking.insert(id.to_owned());
        let (tx, id) = (self.tx.clone(), id.to_owned());
        tokio::spawn(async move {
            let checked = match first.await {
                Ok(()) => link.check().await,
                Err(why) => Checked { tools: Err(Fail::Said(why)), signed: true, sign_in: link.file.sign_in },
            };
            let _ = tx.send(HubMsg::Connection(Box::new(Heard { id, round, checked })));
        });
    }

    pub(super) fn connection_due(&self, id: &str, now: u64) -> bool {
        self.connections.all.get(id).is_some_and(|o| o.link.is_some())
            && self.connection_approved(id)
            && !self.connections.checking.contains(id)
            && self.connections.kept.get(id).is_none_or(|k| {
                let rest = if matches!(k.status, Some(Status::Failed { .. })) { FAILED_AGAIN_MS } else { AGAIN_AFTER_MS };
                now.saturating_sub(k.checked_ms) >= rest
            })
    }

    pub(super) fn connection_does(&self, id: &str, tool: &str) -> Option<tessel_proto::connection::Does> {
        let raw = self.connections.kept.get(id)?.tools.iter().find(|t| t["name"] == tool)?;
        Some(self.connections.all.get(id)?.file.does(raw))
    }

    pub(super) fn connections_look(&mut self) {
        let now = now_ms();
        let due: Vec<String> = self.connections.all.keys().filter(|id| self.connection_due(id, now)).cloned().collect();
        for id in due {
            self.connection_check(&id, async { Ok(()) });
        }
    }

    pub(super) fn connection_heard(&mut self, heard: Heard) {
        let Heard { id, round, checked } = heard;
        if self.connections.all.get(&id).is_none_or(|o| o.round != round) {
            return;
        }
        self.connections.checking.remove(&id);
        let Some(kept) = self.connections.kept.get_mut(&id) else { return };
        let before = (kept.status.clone(), kept.problem.clone(), kept.sign_in);
        kept.checked_ms = now_ms();
        kept.sign_in = checked.sign_in.or(kept.sign_in);
        kept.problem = None;
        let mut moved = false;
        kept.status = Some(match checked.tools {
            Ok(tools) => {
                moved = tools != kept.tools;
                kept.tools = tools;
                Status::On
            }
            Err(Fail::SignIn(_)) => {
                let again = before.1.clone().filter(|_| matches!(before.0, Some(Status::SignIn)));
                kept.problem = checked.signed.then(|| turned_down(kept.sign_in)).or(again);
                Status::SignIn
            }
            Err(Fail::Said(why)) => Status::Failed { why },
        });
        let same = before == (kept.status.clone(), kept.problem.clone(), kept.sign_in) && !moved;
        self.save_connections();
        self.connection_waited(&id);
        if !same {
            self.connections_current();
            self.tell_everyone(Event::Connections);
        }
    }

    pub(super) fn connection_shut_out(&mut self, id: &str) {
        let Some(k) = self.connections.kept.get_mut(id) else { return };
        if k.status == Some(Status::On) {
            (k.status, k.problem) = (Some(Status::SignIn), Some(turned_down(k.sign_in)));
            self.connections_current();
        }
        if !self.connections.checking.contains(id) {
            self.connection_check(id, async { Ok(()) });
        }
    }

    fn connection_shown(&self, one: &One, teams: &[tessel_proto::team::Team]) -> Connection {
        let f = &one.file;
        let kept = self.connections.kept.get(&f.id).cloned().unwrap_or_default();
        let mut problems = f.problems.clone();
        problems.extend(kept.problem.clone());
        if one.link.is_some() && !self.connection_approved(&f.id) {
            problems.push(if kept.approved.is_empty() { "nobody has turned it on yet: look its file over first" } else { "its file changed: look it over, and turn it on again" }.to_owned());
        }
        Connection {
            sign_in: f.sign_in.or(kept.sign_in).unwrap_or_default(),
            mode: kept.mode,
            status: self.connection_status(&f.id),
            tools: kept.tools.iter().map(|t| f.tool(t)).collect(),
            teams: teams.iter().filter(|t| t.access.as_ref().is_some_and(|a| a.servers.contains_key(&f.id))).map(|t| t.id.clone()).collect(),
            used_ms: kept.used_ms,
            events: self.events_shown(f),
            problems,
            path: f.path.clone(),
            ..on_the_shelf(f)
        }
    }

    pub(super) fn connections(&mut self, client: ClientId, added: Option<String>) -> Response {
        self.connections_read();
        self.connections_look();
        let teams = crate::team::all(&self.cfg.paths.home);
        let connections: Vec<Connection> = self.connections.all.values().map(|o| self.connection_shown(o, &teams)).collect();
        let uses = if self.is_person(client) { self.connections.uses.iter().cloned().collect() } else { Vec::new() };
        let shelf = crate::connection::shelf().iter().filter(|f| !self.connections.all.contains_key(&f.id)).map(on_the_shelf).collect();
        Response::Connections { connections, shelf, uses, added }
    }

    fn connections_changed(&mut self) {
        self.save_connections();
        self.connections_current();
        self.tell_everyone(Event::Connections);
    }

    pub(super) fn connection_change(&mut self, client: ClientId, change: impl FnOnce(&Path) -> Result<String, String>) -> Result<Response, RpcError> {
        self.only_a_person(client)?;
        let added = change(&self.cfg.paths.home).map_err(bad)?;
        self.connections.kept.remove(&added);
        self.connections_read();
        self.connection_approve(&added)?;
        self.connections_changed();
        Ok(self.connections(client, Some(added)))
    }

    pub(super) fn connection_remove(&mut self, client: ClientId, id: u64, which: &str) -> Option<Result<Response, RpcError>> {
        if let Err(e) = self.only_a_person(client) {
            return Some(Err(e));
        }
        if let Err(e) = crate::connection::remove(&self.cfg.paths.home, which) {
            return Some(Err(RpcError::new(ErrorCode::NotFound, e)));
        }
        let link = self.connections.all.remove(which).and_then(|o| o.link);
        self.connections.kept.remove(which);
        self.connections.checking.remove(which);
        self.forget_allowed(&format!("{}__", connected::all_of(which)));
        self.connection_waited(which);
        self.events_forget(which);
        self.connections_changed();
        let (secrets, name, left) = (self.cfg.secrets.clone(), crate::link::named(which), self.connections(client, None));
        self.later(client, id, async move {
            match link {
                Some(l) => l.forget().await,
                None => tokio::task::spawn_blocking(move || secrets.forget(&name)).await.map_err(|e| e.to_string())?,
            }
            Ok(left)
        })
    }

    pub(super) fn connection_key(&mut self, client: ClientId, id: &str, key: &str) -> Result<Response, RpcError> {
        self.only_a_person(client)?;
        let key = key.trim();
        if key.is_empty() || key.len() > KEY_MAX || key.chars().any(char::is_control) {
            return Err(bad("a key is one line, and not an empty one"));
        }
        let link = self.connection_approve(id)?;
        if link.file.sign_in == Some(SignIn::None) {
            return Err(bad(format!("{} doesn't take a key. if it should, say how in its file: key: {{ env: NAME }}", link.file.name)));
        }
        let secret = link.key(key);
        if let Some(k) = self.connections.kept.get_mut(id) {
            (k.status, k.problem) = (Some(Status::Checking), None);
        }
        self.connection_check(id, async move { link.keep(secret).await });
        self.connections_changed();
        Ok(self.connections(client, None))
    }

    pub(super) fn connection_sign_in(&mut self, client: ClientId, req: u64, id: &str, back: String) -> Option<Result<Response, RpcError>> {
        let link = match self.only_a_person(client).and_then(|()| self.connection_approve(id)) {
            Ok(l) => l,
            Err(e) => return Some(Err(e)),
        };
        self.connections_changed();
        self.later(client, req, async move { link.start_sign_in(&back).await.map(|url| Response::ConnectionUrl { url }) })
    }

    pub(super) fn connection_signed_in(&mut self, client: ClientId, req: u64, id: String, code: String, state: String) -> Option<Result<Response, RpcError>> {
        if let Err(e) = self.only_a_person(client) {
            return Some(Err(e));
        }
        let Some(link) = self.connections.all.get(&id).and_then(|o| o.link.clone()) else { return Some(Err(missing(&id))) };
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let result = link.end_sign_in(&code, &state).await;
            let _ = tx.send(HubMsg::ConnectionSigned { client, req, id, link, result });
        });
        None
    }

    pub(super) fn connection_signed(&mut self, client: ClientId, req: u64, id: &str, link: Arc<Link>, result: Result<(), String>) {
        let still = self.connections.all.get(id).and_then(|o| o.link.as_ref()).is_some_and(|l| Arc::ptr_eq(l, &link));
        let result = if still {
            result
        } else {
            if result.is_ok() {
                tokio::spawn(async move { link.forget().await });
            }
            Err("it was changed or taken away while you signed in: look it over, then sign in again".into())
        };
        if let Err(why) = result {
            self.respond(client, req, Err(RpcError::new(ErrorCode::Conflict, why)));
            return;
        }
        if let Some(k) = self.connections.kept.get_mut(id) {
            (k.status, k.problem) = (Some(Status::Checking), None);
        }
        self.connection_check(id, async { Ok(()) });
        self.connections_changed();
        let all = self.connections(client, None);
        self.respond(client, req, Ok(all));
    }

    pub(super) fn connection_mode(&mut self, client: ClientId, id: &str, mode: Mode) -> Result<Response, RpcError> {
        self.only_a_person(client)?;
        if mode == Mode::Unknown {
            return Err(bad("a connection is on read, ask or go"));
        }
        self.connection_approve(id)?;
        if let Some(k) = self.connections.kept.get_mut(id) {
            k.mode = mode;
        }
        self.connections_changed();
        Ok(self.connections(client, None))
    }
}

fn on_the_shelf(f: &File) -> Connection {
    Connection {
        id: f.id.clone(),
        name: f.name.clone(),
        about: f.about.clone(),
        kind: f.kind.clone(),
        icon: f.icon.clone(),
        server: f.said.clone(),
        sign_in: f.sign_in.unwrap_or_default(),
        key_from: f.key.from.clone(),
        events: f.events.iter().map(|e| Happening { id: e.id.clone(), name: e.name.clone(), ..Default::default() }).collect(),
        problems: f.problems.clone(),
        ..Default::default()
    }
}
