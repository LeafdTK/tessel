use super::support_state::Asked;
use super::*;
use crate::support::{self, Overheard};

const LOOK_EVERY: std::time::Duration = std::time::Duration::from_secs(10);
const LOOK_WHILE_AWAY: std::time::Duration = std::time::Duration::from_secs(60);
const MOST_UNTOLD: usize = 60;

#[derive(Default)]
pub(super) struct Put {
    at: Option<(String, String)>,
    said: Option<String>,
}

impl Hub {
    pub(super) fn threads_look(&mut self) {
        let watched: HashSet<SessionId> = self.clients.values().filter(|c| c.person).flat_map(|c| c.detail.iter().copied()).collect();
        let due: Vec<String> = self.asked.iter().filter(|(_, a)| !a.main && watched.contains(&a.session) && a.look_at.is_none_or(|t| t <= std::time::Instant::now())).map(|(k, _)| k.clone()).collect();
        for key in due {
            let api = self.slack_api();
            let askers = crate::profile::load(&self.cfg.paths.home).slack_askers;
            let (me, tx) = (self.slack_bot.clone(), self.tx.clone());
            let Some(a) = self.asked.get_mut(&key) else { continue };
            a.look_at = Some(std::time::Instant::now() + LOOK_WHILE_AWAY);
            let (ask, seen) = (a.ask.clone(), a.seen.clone());
            tokio::spawn(async move {
                let Some(api) = api.await else { return };
                if let Some(heard) = support::overheard(api.as_ref(), &ask, &seen, me, &askers).await {
                    let _ = tx.send(HubMsg::Overheard { key, heard: Box::new(heard) });
                }
            });
        }
    }

    pub(super) fn overheard(&mut self, key: String, heard: Overheard) {
        if heard.me.is_some() {
            self.slack_bot = heard.me;
        }
        let again = if self.here() { LOOK_EVERY } else { LOOK_WHILE_AWAY };
        let Some(a) = self.asked.get_mut(&key) else { return };
        a.look_at = Some(std::time::Instant::now() + again);
        let session = a.session;
        if self.sessions.get(&session).is_none_or(|l| l.state.turn_open()) {
            return;
        }
        let fresh: Vec<_> = heard.said.into_iter().filter(|(ts, ..)| support::later(ts, &a.seen) && !self.heard_ts.contains(ts)).collect();
        if !support::later(&heard.last, &a.seen) {
            return;
        }
        a.seen = heard.last;
        for (_, who, text) in &fresh {
            a.untold.push(format!("{who}: {text}"));
        }
        let extra = a.untold.len().saturating_sub(MOST_UNTOLD);
        a.untold.drain(..extra);
        self.support_save();
        for (ts, who, text) in fresh {
            let _ = self.apply(session, Input::Overheard { item_id: tessel_proto::ItemId(format!("slack/{ts}")), text: support::follow_up(&who, &text) });
        }
    }

    pub(super) fn with_the_thread(&mut self, session: SessionId, text: String) -> String {
        let untold = match self.asked_by.get(&session).and_then(|k| self.asked.get_mut(k)) {
            Some(a) if !a.untold.is_empty() => std::mem::take(&mut a.untold),
            _ => return text,
        };
        self.support_save();
        format!("{}\n\n{}\n\n---\n{}\n---\n", text.trim_end(), tessel_proto::slack::SINCE, untold.join("\n"))
    }

    pub(super) fn said_from_tessel(&mut self, client: ClientId, session: SessionId, before: u64, text: &str, files: usize) {
        if !self.is_person(client) || !self.answers_as_support(session) {
            return;
        }
        let profile = crate::profile::load(&self.cfg.paths.home);
        let who = Some(profile.slack_me).filter(|m| !m.is_empty()).or_else(|| match profile.slack_askers.as_slice() {
            [one] => Some(one.clone()),
            _ => None,
        });
        let (typed, api) = (tessel_proto::slack::typed(text), self.slack_api());
        let title = self.sessions.get(&session).map(|l| l.state.meta.goal.clone()).unwrap_or_default();
        let Some(a) = self.asked_by.get(&session).and_then(|k| self.asked.get_mut(k)) else { return };
        let ask = a.ask.clone();
        let there = ask.clone();
        let posted = async move {
            let api = api.await?;
            let name = match who {
                Some(id) => support::names(api.as_ref(), [id.clone()]).await.remove(&id),
                None => None,
            };
            support::say(api.as_ref(), &there, &support::from_tessel(name.as_deref(), &typed, files)).await;
            Some(api)
        };
        if a.out.is_some() {
            tokio::spawn(posted);
            return;
        }
        a.out = Some(support::spawn(posted, ask, title));
        (a.since, a.pushed) = (before, std::time::Instant::now());
    }

    pub(super) fn approval_put(&mut self, session: SessionId, request: String, channel: String, ts: String) {
        let waits = self.sessions.get(&session).is_some_and(|l| l.state.pending().iter().any(|p| p.request_id.0 == request));
        let Some(put) = self.asked_by.get(&session).and_then(|k| self.asked.get_mut(k)).and_then(|a| a.put.get_mut(&request)) else { return };
        put.at = Some((channel.clone(), ts.clone()));
        let said = put.said.take();
        if !waits {
            self.approval_reads(channel, ts, said.unwrap_or_else(|| "This was already answered.".into()));
        }
    }

    pub(super) fn answered_in_tessel(&mut self, session: SessionId, request: &str, allow: bool) {
        let said = match allow {
            true if self.in_a_dm(session) => "",
            true => "Approved in tessel.",
            false => "Denied in tessel.",
        };
        let Some(put) = self.asked_by.get(&session).and_then(|k| self.asked.get_mut(k)).and_then(|a| a.put.get_mut(request)) else { return };
        match put.at.clone() {
            Some((channel, ts)) => self.approval_reads(channel, ts, said.into()),
            None => put.said = Some(said.into()),
        }
    }

    pub(super) fn approval_reads(&self, channel: String, ts: String, said: String) {
        let api = self.slack_api();
        tokio::spawn(async move {
            let Some(api) = api.await else { return };
            if said.is_empty() && api.call("chat.delete", &[("channel", channel.clone()), ("ts", ts.clone())]).await.is_ok() {
                return;
            }
            let said = if said.is_empty() { "Approved.".to_owned() } else { said };
            let _ = api.call("chat.update", &[("channel", channel), ("ts", ts), ("text", said.clone()), ("blocks", serde_json::json!([{"type": "section", "text": {"type": "mrkdwn", "text": said}}]).to_string())]).await;
        });
    }
}

impl Asked {
    pub(super) fn new(session: SessionId, ask: crate::support::Ask, main: bool) -> Self {
        Self { session, seen: ask.ts.clone(), ask, out: None, since: 0, pushed: std::time::Instant::now(), api: None, put: HashMap::new(), main, owes: None, untold: Vec::new(), look_at: None }
    }
}
