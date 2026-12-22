use super::*;
use tessel_proto::calendar::{Calendar, KEY};
use tokio::sync::watch;

#[derive(Default)]
pub(super) struct State {
    shown: Calendar,
    round: u64,
    rounds: Option<watch::Sender<u64>>,
}

impl Hub {
    pub(super) fn calendar_follow(&mut self) {
        if crate::workers::is_worker(&self.cfg.paths.home) {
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
        self.calendar_show(heard.calendar);
    }

    pub(super) fn calendar_changed(&mut self) {
        let connected = crate::keys::load(&self.cfg.paths.home).iter().any(|k| k.name == KEY);
        self.calendar.round += 1;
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
