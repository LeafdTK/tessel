use super::*;

const UNKNOWN_RESET_MS: Millis = 30 * 60_000;

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Held {
    until_ms: Millis,
    #[serde(default)]
    reset_at: Option<i64>,
}

fn path(home: &Path) -> std::path::PathBuf {
    home.join("limits.json")
}

pub(super) fn load(home: &Path) -> HashMap<SessionId, Held> {
    std::fs::read(path(home)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn wait_until(now: Millis, reset_at: Option<i64>, margin: Millis) -> Millis {
    match reset_at {
        Some(at) if at > 0 => (at as u64 * 1000).max(now) + margin,
        _ => now + UNKNOWN_RESET_MS,
    }
}

impl Hub {
    fn save_limits(&self) {
        if let Ok(b) = serde_json::to_vec(&self.limits) {
            let _ = std::fs::write(path(&self.cfg.paths.home), b);
        }
    }

    pub(super) fn held_at_limit(&self, session: SessionId) -> bool {
        self.limits.contains_key(&session)
    }

    pub(super) fn turn_met_limit(&mut self, session: SessionId) -> bool {
        let Some(reset_at) = self.sessions.get(&session).and_then(|l| l.state.limited()) else {
            if self.limits.remove(&session).is_some() {
                self.save_limits();
                self.publish_summary(session, now_ms());
            }
            return false;
        };
        let until_ms = wait_until(now_ms(), reset_at, self.cfg.limit_margin.as_millis() as Millis);
        self.limits.insert(session, Held { until_ms, reset_at });
        self.save_limits();
        self.publish_summary(session, now_ms());
        true
    }

    pub(super) fn limits_tick(&mut self) {
        if self.limits.is_empty() {
            return;
        }
        let now = now_ms();
        let known = self.limits.len();
        let (sessions, limits) = (&self.sessions, &mut self.limits);
        limits.retain(|s, _| sessions.contains_key(s));
        let due: Vec<SessionId> = self
            .limits
            .iter()
            .filter(|(_, h)| h.until_ms <= now)
            .map(|(s, _)| *s)
            .filter(|s| self.sessions.get(s).is_some_and(|l| !l.state.mid_turn()))
            .filter(|s| !self.task_will_tell(*s))
            .collect();
        for session in &due {
            self.limits.remove(session);
        }
        if self.limits.len() != known {
            self.save_limits();
        }
        for session in due {
            self.deliver_queued(session);
            self.publish_summary(session, now);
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
}
