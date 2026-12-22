use super::*;
use tessel_proto::LimitWait;

const UNKNOWN_RESET_MS: Millis = 30 * 60_000;
const SAME_RESET_SECS: i64 = 60;
const CARRY_ON: &str = "The usage limit has reset. Carry on where you left off.";

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
struct Held {
    until_ms: Millis,
    #[serde(default)]
    reset_at: Option<i64>,
    #[serde(default)]
    cut: bool,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct Limit {
    #[serde(default)]
    held: Option<Held>,
    #[serde(default)]
    resumed: Option<Option<i64>>,
    #[serde(default)]
    off: bool,
}

fn path(home: &Path) -> std::path::PathBuf {
    home.join("limits.json")
}

pub(super) fn load(home: &Path) -> HashMap<SessionId, Limit> {
    std::fs::read(path(home)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn wait_until(now: Millis, reset_at: Option<i64>, margin: Millis) -> Millis {
    match reset_at {
        Some(at) if at > 0 => (at as u64 * 1000).max(now) + margin,
        _ => now + UNKNOWN_RESET_MS,
    }
}

fn another_limit(resumed: Option<Option<i64>>, reset_at: Option<i64>) -> bool {
    match (resumed, reset_at) {
        (None, _) => true,
        (Some(Some(before)), Some(now)) => now > before + SAME_RESET_SECS,
        _ => false,
    }
}

impl Hub {
    fn change_limit(&mut self, session: SessionId, change: impl FnOnce(&mut Limit)) {
        let was = self.limits.get(&session).cloned().unwrap_or_default();
        let mut limit = was.clone();
        change(&mut limit);
        if limit == was {
            return;
        }
        if limit == Limit::default() {
            self.limits.remove(&session);
        } else {
            self.limits.insert(session, limit);
        }
        self.save_limits();
        self.publish_summary(session, now_ms());
    }

    fn save_limits(&self) {
        if let Ok(b) = serde_json::to_vec(&self.limits) {
            let _ = std::fs::write(path(&self.cfg.paths.home), b);
        }
    }

    pub(super) fn held_at_limit(&self, session: SessionId) -> bool {
        self.limits.get(&session).is_some_and(|l| l.held.is_some())
    }

    pub(super) fn carries_on(&self, session: SessionId) -> bool {
        let said_more = self.queued.get(&session).is_some_and(|q| q.iter().any(|m| m.late));
        self.limits.get(&session).is_some_and(|l| !l.off && !said_more && l.held.as_ref().is_some_and(|h| h.cut))
    }

    pub(super) fn stamp_limit(&self, s: &mut SessionSummary) {
        let Some(limit) = self.limits.get(&s.id) else { return };
        s.carry_on_off = limit.off;
        let Some(held) = &limit.held else { return };
        s.waiting = Some(LimitWait { until_ms: held.until_ms, carries_on: self.carries_on(s.id) || self.task_will_tell(s.id) });
        if matches!(s.run_state, tessel_proto::RunState::Idle | tessel_proto::RunState::Errored) {
            s.run_state = tessel_proto::RunState::Limited { reset_at: held.reset_at };
        }
    }

    pub(super) fn set_carry_on(&mut self, session: SessionId, on: bool) -> Result<Response, RpcError> {
        if !self.sessions.contains_key(&session) {
            return Err(not_found(session));
        }
        self.change_limit(session, |l| l.off = !on);
        Ok(Response::Ack)
    }

    pub(super) fn dont_carry_on(&mut self, session: SessionId) {
        self.change_limit(session, |l| {
            if let Some(h) = &mut l.held {
                h.cut = false;
            }
        });
    }

    fn not_late(&mut self, session: SessionId) {
        for m in self.queued.get_mut(&session).into_iter().flatten() {
            m.late = false;
        }
    }

    pub(super) fn turn_met_limit(&mut self, session: SessionId) -> bool {
        let Some((limited, errored)) = self.sessions.get(&session).map(|l| (l.state.limited(), l.state.errored())) else { return false };
        let Some(reset_at) = limited else {
            self.not_late(session);
            self.change_limit(session, |l| (l.held, l.resumed) = (None, None));
            return false;
        };
        let until_ms = wait_until(now_ms(), reset_at, self.cfg.limit_margin.as_millis() as Millis);
        let own_wait = self.task_works_in(session);
        self.change_limit(session, |l| {
            let cut = errored && !own_wait && another_limit(l.resumed, reset_at);
            l.held = Some(Held { until_ms, reset_at, cut });
        });
        true
    }

    pub(super) fn limits_tick(&mut self) {
        if self.limits.is_empty() {
            return;
        }
        let now = now_ms();
        let gone: Vec<SessionId> = self.limits.keys().filter(|s| !self.sessions.contains_key(s)).copied().collect();
        if !gone.is_empty() {
            self.limits.retain(|s, _| !gone.contains(s));
            self.save_limits();
        }
        let due: Vec<(SessionId, Option<i64>)> = self
            .limits
            .iter()
            .filter_map(|(s, l)| l.held.as_ref().filter(|h| h.until_ms <= now).map(|h| (*s, h.reset_at)))
            .filter(|(s, _)| self.sessions.get(s).is_some_and(|l| !l.state.mid_turn()))
            .filter(|(s, _)| !self.task_will_tell(*s))
            .collect();
        for (session, reset_at) in due {
            let resume = self.carries_on(session);
            self.not_late(session);
            self.change_limit(session, |l| {
                l.held = None;
                l.resumed = resume.then_some(reset_at).or(l.resumed);
            });
            if !resume {
                self.deliver_queued(session);
            } else if let Err(e) = self.send_user(session, Uuid::new_v4(), CARRY_ON.into(), Vec::new()) {
                eprintln!("tesseld: {session} couldn't carry on after the limit: {}", e.message);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_ends_just_after_the_reset_and_half_an_hour_on_when_nobody_says_when() {
        assert_eq!(wait_until(1_000, Some(5), 60_000), 65_000);
        assert_eq!(wait_until(9_000, Some(5), 60_000), 69_000, "a reset already past still waits a little");
        assert_eq!(wait_until(1_000, None, 60_000), 1_000 + UNKNOWN_RESET_MS);
        assert_eq!(wait_until(1_000, Some(0), 60_000), 1_000 + UNKNOWN_RESET_MS);
    }

    #[test]
    fn a_chat_carries_on_once_for_each_limit() {
        assert!(another_limit(None, Some(100)));
        assert!(another_limit(None, None));
        assert!(!another_limit(Some(Some(100)), Some(100)), "the same limit again");
        assert!(!another_limit(Some(Some(100)), Some(130)), "the same limit, said a little differently");
        assert!(another_limit(Some(Some(100)), Some(20_000)), "a later one");
        assert!(!another_limit(Some(None), None), "nobody says it's another");
    }
}
