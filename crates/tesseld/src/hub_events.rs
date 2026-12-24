use super::*;
use crate::connection::Look;
use crate::link::Link;
use crate::mcp::Fail;
use crate::triggers::Fired;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use tessel_proto::connection::{Does, Happening, SignIn, Status};
use tessel_proto::{Trigger, Workflow};

const AT_ONCE: usize = 10;
const ROOM_AGAIN_MS: u64 = 30_000;
const READ_EVERY_MS: u64 = 30_000;

#[derive(Default)]
struct Looked {
    at_ms: u64,
    looking: bool,
    problem: Option<String>,
}

#[derive(Default)]
struct Line {
    waiting: VecDeque<(String, serde_json::Value)>,
    not_before_ms: u64,
}

#[derive(Default)]
pub(super) struct State {
    looks: BTreeMap<String, Looked>,
    lines: BTreeMap<(String, String), Line>,
    read_ms: u64,
}

pub struct Happened {
    connection: String,
    event: crate::connection::Event,
    link: Arc<Link>,
    got: Result<Vec<(String, serde_json::Value)>, Fail>,
}

fn keys_of(name: &str) -> String {
    format!("event:{name}:")
}

fn event_names(w: &Workflow) -> impl Iterator<Item = &str> {
    w.on.iter().filter_map(|t| if let Trigger::Event { event } = t { Some(event.as_str()) } else { None })
}

impl Hub {
    fn fired(&mut self) -> &mut Fired {
        let path = self.fired_path();
        self.triggers.fired.get_or_insert_with(|| Fired::load(&path))
    }

    fn started_by(&self, event: &str) -> Vec<(Workflow, Option<String>)> {
        self.triggers.workflows.iter().filter(|(w, _)| event_names(w).any(|e| e == event)).cloned().collect()
    }

    pub(super) fn events_shown(&self, f: &crate::connection::File) -> Vec<Happening> {
        f.events
            .iter()
            .map(|e| {
                let name = format!("{}/{}", f.id, e.id);
                let looked = self.connections.happenings.looks.get(&name);
                Happening { id: e.id.clone(), name: e.name.clone(), starts: self.started_by(&name).into_iter().map(|(w, _)| w.id).collect(), looked_ms: looked.map(|l| l.at_ms).filter(|at| *at > 0), problem: looked.and_then(|l| l.problem.clone()) }
            })
            .collect()
    }

    fn event_look(&mut self, name: &str, now: u64) {
        let Some((id, what)) = name.split_once('/') else { return };
        let Some((event, link)) = self.connections.all.get(id).and_then(|o| Some((o.file.event(what)?.clone(), o.link.clone()?))) else { return };
        let every = self.cfg.events_every.map_or(event.every_ms, |e| e.as_millis() as u64);
        if self.connections.happenings.looks.get(name).is_some_and(|l| l.looking || now.saturating_sub(l.at_ms) < every) || !self.connection_approved(id) {
            return;
        }
        let status = self.connection_status(id);
        if status != Status::On {
            if !matches!(status, Status::SignIn) && self.connection_due(id, now) {
                self.connection_check(id, async { Ok(()) });
                if matches!(status, Status::Failed { .. }) {
                    self.connections.happenings.looks.entry(name.to_owned()).or_default().at_ms = now;
                }
            }
            return;
        }
        let problem = match &event.look {
            Look::Get(_) => None,
            Look::Tool { name: tool, .. } => match self.connection_does(id, tool) {
                Some(Does::Read) => None,
                Some(_) => Some(format!("{tool} changes something, so tessel doesn't use it to look")),
                None => Some(format!("it has no tool called {tool}")),
            },
        };
        let looked = self.connections.happenings.looks.entry(name.to_owned()).or_default();
        if problem.is_some() {
            self.connections.untold |= looked.problem != problem;
            (looked.at_ms, looked.problem) = (now, problem);
            return;
        }
        looked.looking = true;
        let (tx, connection) = (self.tx.clone(), id.to_owned());
        tokio::spawn(async move {
            let got = match link.look(&event).await {
                Ok(answer) => event.happened(&connection, &answer).map_err(Fail::Said),
                Err(e) => Err(e),
            };
            let _ = tx.send(HubMsg::Happened(Box::new(Happened { connection, event, link, got })));
        });
    }

    pub(super) fn events_tick(&mut self) {
        let names: BTreeSet<String> = self.triggers.workflows.iter().flat_map(|(w, _)| event_names(w)).map(str::to_owned).collect();
        self.connections.happenings.looks.retain(|n, _| names.contains(n));
        if names.is_empty() {
            self.connections.happenings.lines.clear();
            return;
        }
        if self.rests() {
            return;
        }
        let now = now_ms();
        if now.saturating_sub(self.connections.happenings.read_ms) >= READ_EVERY_MS {
            self.connections.happenings.read_ms = now;
            self.connections_read();
        }
        for name in &names {
            self.event_look(name, now);
        }
        self.events_start(now);
    }

    pub(super) fn event_happened(&mut self, happened: Happened) {
        let Happened { connection, event, link, got } = happened;
        let name = format!("{connection}/{}", event.id);
        let still = self.connections.all.get(&connection).is_some_and(|o| o.file.event(&event.id) == Some(&event) && o.link.as_ref().is_some_and(|l| Arc::ptr_eq(l, &link)));
        let Some(looked) = self.connections.happenings.looks.get_mut(&name) else { return };
        looked.looking = false;
        if !still {
            return;
        }
        looked.at_ms = now_ms();
        self.connections.untold = true;
        let rows = match got {
            Ok(rows) => {
                looked.problem = None;
                rows
            }
            Err(Fail::Said(why)) => {
                looked.problem = Some(why);
                return;
            }
            Err(Fail::SignIn(_)) => {
                looked.problem = Some("it wants you to sign in again".into());
                self.connection_shut_out(&connection);
                return;
            }
        };
        let asked = format!("{}{:?}{:?}{:?}", link.file.server.as_ref().map(crate::connection::Server::whose).unwrap_or_default(), event.look, event.rows, event.key);
        let now = now_ms();
        let mut changed = false;
        for (w, _) in self.started_by(&name) {
            let mine = format!("{}{}", keys_of(&name), w.path);
            let base = format!("baseline:{mine}:{:x}", crate::triggers::fingerprint(&asked));
            let fired = self.fired();
            let first_look = !fired.still(&base, now, &mut changed);
            if first_look {
                fired.first(&base, now);
                changed = true;
            }
            let place = (name.clone(), w.path.clone());
            let mut line = self.connections.happenings.lines.remove(&place).filter(|_| !first_look).unwrap_or_default();
            for (id, what) in &rows {
                let key = format!("{mine}:{id}");
                let fired = self.fired();
                if fired.still(&key, now, &mut changed) || line.waiting.iter().any(|(k, _)| *k == key) {
                    continue;
                }
                if first_look {
                    fired.first(&key, now);
                } else if line.waiting.len() < AT_ONCE {
                    line.waiting.push_back((key, what.clone()));
                }
            }
            if !line.waiting.is_empty() {
                self.connections.happenings.lines.insert(place, line);
            }
        }
        if changed {
            let path = self.fired_path();
            self.fired().save(&path);
        }
        self.events_start(now);
    }

    fn events_start(&mut self, now: u64) {
        if self.rests() {
            return;
        }
        let places: Vec<(String, String)> = self.connections.happenings.lines.iter().filter(|(_, l)| l.not_before_ms <= now).map(|(p, _)| p.clone()).collect();
        for place in places {
            let (name, path) = &place;
            let on = name.split_once('/').is_some_and(|(id, _)| self.connection_approved(id));
            let Some((w, cwd)) = self.started_by(name).into_iter().find(|(w, _)| w.path == *path).filter(|_| on) else {
                self.connections.happenings.lines.remove(&place);
                continue;
            };
            if self.is_running(&w) {
                continue;
            }
            let room = tessel_proto::team::split(&w.id).map_or(Ok(()), |(team, _)| self.team_has_room(team));
            let Some(line) = self.connections.happenings.lines.get_mut(&place) else { continue };
            if let Err(e) = room {
                line.not_before_ms = now + ROOM_AGAIN_MS;
                self.triggers.last.insert(w.path.clone(), (now, format!("waiting: {}", e.message)));
                continue;
            }
            let Some((key, what)) = line.waiting.pop_front() else {
                self.connections.happenings.lines.remove(&place);
                continue;
            };
            self.fire(&w, cwd, &key, what);
        }
    }

    pub(super) fn connection_lacks(&self, id: &str) -> Option<String> {
        let Some(one) = self.connections.all.get(id) else { return Some(format!("{id} isn't added yet: add it in Connections")) };
        let name = &one.file.name;
        match self.connection_status(id) {
            Status::Off => Some(format!("{name} isn't turned on yet: do that in Connections")),
            Status::SignIn if one.file.sign_in == Some(SignIn::Key) => Some(format!("{name} needs a key: give it one in Connections")),
            Status::SignIn => Some(format!("{name} needs you to sign in, in Connections")),
            _ => None,
        }
    }

    pub(super) fn event_lacks(&self, event: &str) -> Option<String> {
        let (id, what) = event.split_once('/')?;
        let shelf = if self.connections.all.contains_key(id) { None } else { crate::connection::shelf().into_iter().find(|f| f.id == id) };
        let Some(file) = self.connections.all.get(id).map(|o| &o.file).or(shelf.as_ref()) else { return self.connection_lacks(id) };
        if file.event(what).is_some() {
            return self.connection_lacks(id);
        }
        let has: Vec<&str> = file.events.iter().map(|e| e.id.as_str()).collect();
        Some(format!("{} has no event called {what}. {}", file.name, if has.is_empty() { "its file has none yet: a person can add one".to_owned() } else { format!("it has: {}", has.join(", ")) }))
    }

    pub(super) fn other_servers(&self) -> (HashSet<String>, bool) {
        let profile = crate::profile::load(&self.cfg.paths.home);
        let own = self.own_fresh().or_else(|| self.own_stale());
        let all = own.is_some();
        (profile.mcp.iter().map(|m| m.slug()).chain(own.into_iter().flatten().map(|o| o.found.name)).collect(), all)
    }

    pub(super) fn team_lacks(&self, t: &tessel_proto::team::Team, (others, all): &(HashSet<String>, bool)) -> Vec<String> {
        let sure = |s: &String| self.connections.all.contains_key(s) || (!others.contains(s) && (*all || crate::connection::shelf().iter().any(|f| f.id == *s)));
        let servers = t.access.iter().flat_map(|a| a.servers.keys()).filter(|s| sure(s)).filter_map(|s| self.connection_lacks(s));
        let events = t.workflows.iter().flat_map(event_names).filter_map(|e| self.event_lacks(e));
        let mut out: Vec<String> = Vec::new();
        for why in servers.chain(events) {
            if !out.contains(&why) {
                out.push(why);
            }
        }
        out
    }

    pub(super) fn connections_brief(&self) -> String {
        let events = |f: &crate::connection::File| if f.events.is_empty() { String::new() } else { format!(" [events: {}]", f.events.iter().map(|e| format!("{}/{} ({})", f.id, e.id, e.name)).collect::<Vec<_>>().join(", ")) };
        let mut out = String::from("\n\nConnections are the outside services agents can use through tessel. Only the person adds one, signs in, or changes what it may do.");
        for (id, one) in &self.connections.all {
            let lacks = self.connection_lacks(id).map(|_| "; waits for the person, so it can't be used yet").unwrap_or_default();
            out.push_str(&format!("\n- {} ({id}){}{}{lacks}", one.file.name, if one.file.about.is_empty() { String::new() } else { format!(": {}", one.file.about) }, events(&one.file)));
        }
        let shelf: Vec<String> = crate::connection::shelf().iter().filter(|f| !self.connections.all.contains_key(&f.id)).map(|f| format!("{}{}", f.id, events(f))).collect();
        if !shelf.is_empty() {
            out.push_str(&format!("\nReady for the person to add: {}. Any other MCP server can be added by its address or command.", shelf.join(", ")));
        }
        out.push_str("\nWork that should start when something happens there starts on that event: `on: {event: ID/EVENT}`. A team may be proposed before its connection is there: say in why what the person has to add. A team with access reaches a connection only when access.servers names it.");
        out
    }

    pub(super) fn events_forget(&mut self, connection: &str) {
        let mine = format!("{connection}/");
        self.connections.happenings.looks.retain(|n, _| !n.starts_with(&mine));
        self.connections.happenings.lines.retain(|(n, _), _| !n.starts_with(&mine));
        let (keys, bases) = (format!("event:{mine}"), format!("baseline:event:{mine}"));
        let path = self.fired_path();
        let fired = self.fired();
        let had = fired.keys.len();
        fired.keys.retain(|k, _| !k.starts_with(&keys) && !k.starts_with(&bases));
        if fired.keys.len() != had {
            fired.save(&path);
        }
    }

    fn runs_of(&self, session: SessionId) -> impl Iterator<Item = &RunLive> {
        self.runs.iter().filter(move |(id, r)| **id == session || r.run.steps.iter().any(|s| s.session == Some(session))).map(|(_, r)| r)
    }

    pub(super) fn outside_of(&self, session: SessionId) -> Option<String> {
        self.runs_of(session).find_map(|r| r.outside.clone())
    }

    pub(super) fn by_files(&self, session: SessionId) -> bool {
        self.runs_of(session).any(|r| r.by_files)
    }
}
