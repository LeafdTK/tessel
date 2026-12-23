use super::*;
use tessel_proto::calendar::{Calendar, KEY};
use tokio::sync::watch;

#[derive(Default)]
pub(super) struct State {
    shown: Calendar,
    known: bool,
    round: u64,
    rounds: Option<watch::Sender<u64>>,
    held: Vec<Held>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Held {
    text: String,
    about: About,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum About {
    Task { id: String, mark: String },
    Repo { repo: String },
    Week,
    Disk,
}

impl About {
    fn replaces(&self, older: &About) -> bool {
        match (self, older) {
            (About::Task { id: a, .. }, About::Task { id: b, .. }) => a == b,
            _ => self == older,
        }
    }
}

fn path(home: &Path) -> std::path::PathBuf {
    home.join("held-pings.json")
}

pub(super) fn load(home: &Path) -> State {
    let held = std::fs::read(path(home)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    State { held, ..State::default() }
}

impl Hub {
    pub(super) fn calendar_follow(&mut self) {
        if crate::workers::is_worker(&self.cfg.paths.home) {
            self.calendar.known = true;
            return;
        }
        let (rounds, heard) = watch::channel(self.calendar.round);
        self.calendar.rounds = Some(rounds);
        let tx = self.tx.clone();
        tokio::spawn(crate::calendar::follow(self.cfg.paths.home.clone(), self.cfg.calendar.clone(), self.cfg.calendar_every, heard, move |h| tx.send(HubMsg::Calendar(Box::new(h))).is_ok()));
    }

    pub(super) fn calendar_heard(&mut self, heard: crate::calendar::Heard) {
        if heard.round != self.calendar.round {
            return;
        }
        self.calendar.known = true;
        self.calendar_show(heard.calendar);
    }

    pub(super) fn calendar_changed(&mut self) {
        let connected = crate::keys::load(&self.cfg.paths.home).iter().any(|k| k.name == KEY);
        self.calendar.round += 1;
        self.calendar.known = false;
        if let Some(rounds) = &self.calendar.rounds {
            let _ = rounds.send(self.calendar.round);
        }
        self.calendar_show(Calendar { connected, ..Calendar::default() });
    }

    fn calendar_show(&mut self, calendar: Calendar) {
        if self.calendar.shown != calendar {
            self.calendar.shown = calendar.clone();
            self.tell_everyone(Event::Calendar { calendar });
        }
    }

    pub(super) fn calendar_now(&self) -> Response {
        Response::Calendar { calendar: self.calendar.shown.clone() }
    }

    fn can_ping(&self) -> bool {
        let now = now_ms();
        self.calendar.known && !self.calendar.shown.events.iter().any(|e| e.is_meeting() && e.on_now(now))
    }

    pub(super) fn ping_person(&mut self, text: String, about: About) {
        if self.can_ping() {
            self.ping_now(text);
            return;
        }
        self.calendar.held.retain(|h| !about.replaces(&h.about));
        self.calendar.held.push(Held { text, about });
        self.save_held();
    }

    pub(super) fn calendar_tick(&mut self) {
        if self.calendar.held.is_empty() || !self.can_ping() {
            return;
        }
        let held = std::mem::take(&mut self.calendar.held);
        self.save_held();
        let open: Vec<String> = held.into_iter().filter(|h| self.still_open(&h.about)).map(|h| h.text).collect();
        if !open.is_empty() {
            self.ping_now(open.join("\n\n"));
        }
    }

    fn still_open(&self, about: &About) -> bool {
        match about {
            About::Task { id, mark } => self.tasks.get(id).is_some_and(|t| !t.cleared && snooze::task_mark(t) == *mark),
            About::Repo { repo } => self.stopped(repo),
            About::Week => self.rests(),
            About::Disk => self.disk_tight,
        }
    }

    fn save_held(&self) {
        let path = path(&self.cfg.paths.home);
        let saved = if self.calendar.held.is_empty() {
            match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        } else {
            serde_json::to_vec(&self.calendar.held).map_err(std::io::Error::other).and_then(|b| std::fs::write(&path, b))
        };
        if let Err(e) = saved {
            eprintln!("tesseld: keeping Slack messages for after a meeting: {e}");
        }
    }

    pub(super) fn calendar_key(&self, key: &mut tessel_proto::keys::KeyInfo, value: Option<&str>) -> Result<(), RpcError> {
        key.hosts = match value.map(str::trim).filter(|v| !v.is_empty()) {
            Some(v) => {
                tessel_proto::calendar::link(v).map_err(|e| RpcError::new(ErrorCode::Invalid, e))?;
                tessel_proto::calendar::host(v).into_iter().collect()
            }
            None => crate::keys::load(&self.cfg.paths.home).into_iter().find(|k| k.name == KEY).map(|k| k.hosts).ok_or_else(|| RpcError::new(ErrorCode::Invalid, tessel_proto::calendar::BAD_LINK))?,
        };
        key.email = key.email.take().map(|e| e.trim().to_owned()).filter(|e| !e.is_empty());
        (key.env, key.methods, key.paths) = (None, Vec::new(), Vec::new());
        Ok(())
    }
}
