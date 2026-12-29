use super::*;
use crate::split::Answer;
use tessel_proto::checks::{CheckRan, ChecksAsk};

const ASK_AGAIN: Duration = Duration::from_secs(10);

pub(super) struct Asked {
    ask: ChecksAsk,
    answers: mpsc::UnboundedSender<Answer>,
    by: Option<ClientId>,
    said: std::time::Instant,
}

impl Hub {
    pub(super) fn helpers(&self) -> Option<crate::split::Helpers> {
        (self.cfg.helped || crate::workers::is_worker(&self.cfg.paths.home)).then(|| crate::split::Helpers::new(self.tx.clone()))
    }

    pub(super) fn checks_ask(&mut self, ask: ChecksAsk, answers: mpsc::UnboundedSender<Answer>) {
        self.tell_everyone(Event::ChecksWanted { ask: ask.clone() });
        self.checks.insert(ask.id.clone(), Asked { ask, answers, by: None, said: std::time::Instant::now() });
    }

    pub(super) fn checks_over(&mut self, id: &str) {
        if self.checks.remove(id).is_some() {
            self.tell_everyone(Event::ChecksOver { id: id.to_owned() });
        }
    }

    pub(super) fn checks_tick(&mut self) {
        let mut again = Vec::new();
        let here = &self.clients;
        for a in self.checks.values_mut().filter(|a| a.by.is_none_or(|c| !here.contains_key(&c)) && a.said.elapsed() >= ASK_AGAIN) {
            a.said = std::time::Instant::now();
            again.push(a.ask.clone());
        }
        for ask in again {
            self.tell_everyone(Event::ChecksWanted { ask });
        }
    }

    pub(super) fn checks_taken(&mut self, client: ClientId, id: &str, yes: bool) -> Result<Response, RpcError> {
        self.only_a_person(client)?;
        let Some(a) = self.checks.get_mut(id) else { return Err(RpcError::new(ErrorCode::NotFound, "nobody waits for those checks any more")) };
        if yes {
            a.by = Some(client);
            let _ = a.answers.send(Answer::Taken);
        } else {
            self.checks.remove(id);
        }
        Ok(Response::Ack)
    }

    pub(super) fn checks_done(&mut self, client: ClientId, id: &str, ran: CheckRan) -> Result<Response, RpcError> {
        self.only_a_person(client)?;
        let Some(a) = self.checks.get(id) else { return Err(RpcError::new(ErrorCode::NotFound, "nobody waits for those checks any more")) };
        let _ = a.answers.send(Answer::Ran(ran));
        Ok(Response::Ack)
    }
}
