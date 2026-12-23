use super::*;

const SOON: Millis = 10_000;
const WHEN_TIGHT: Millis = 20_000;

impl Hub {
    fn starting(&mut self) -> usize {
        let now = now_ms();
        self.steps_started.retain(|t| now.saturating_sub(*t) < SOON);
        self.steps_started.len()
    }

    fn may_start(&mut self) -> bool {
        let starting = self.starting();
        let alone = starting == 0 && !self.sessions.values().any(|l| l.agent.is_some() && l.state.turn_open());
        alone || (self.cfg.room)(starting)
    }

    pub(super) fn hold_step(&mut self, run: SessionId) -> bool {
        if self.may_start() {
            self.steps_started.push(now_ms());
            return false;
        }
        self.steps_held.insert(run);
        self.sync_run(run);
        true
    }

    pub(super) fn start_held(&mut self) {
        let mut held: Vec<SessionId> = self.steps_held.iter().copied().collect();
        held.sort_by_key(|id| self.runs.get(id).map(|r| r.run.started_ms));
        for run in held {
            if self.runs.get(&run).is_some_and(|r| !r.run.done()) && !self.may_start() {
                return;
            }
            self.steps_held.remove(&run);
            self.start_step(run);
        }
    }

    pub(super) fn reap_after(&self) -> Millis {
        let usual = self.cfg.idle_reap.as_millis() as Millis;
        if (self.cfg.room)(0) { usual } else { usual.min(WHEN_TIGHT) }
    }

    pub(super) fn done_for_now(&self) -> HashSet<SessionId> {
        let mut out = HashSet::new();
        for (head, r) in &self.runs {
            for (n, s) in r.run.steps.iter().enumerate() {
                let Some(session) = s.session.filter(|s| s != head) else { continue };
                let by = r.workflow.steps.get(n).and_then(|s| s.by.as_deref());
                let again = !r.run.done() && r.workflow.steps.iter().enumerate().skip(r.run.at).any(|(m, s)| m == n || (by.is_some() && s.by.as_deref() == by));
                let left_alone = self.sessions.get(&session).is_some_and(|l| s.finished_ms.is_some_and(|f| l.state.updated_ms <= f + SOON));
                if !again && left_alone && !self.runs.contains_key(&session) {
                    out.insert(session);
                }
            }
        }
        out
    }

    pub(super) fn waits_answered(&mut self) {
        let waits: Vec<(SessionId, SessionId)> = self.runs.iter().filter(|(_, r)| !r.run.done()).filter_map(|(id, r)| Some((*id, r.waits?))).collect();
        for (id, on) in waits {
            match self.runs.get(&on).map(|r| r.run.done()) {
                Some(true) => self.run_over(on),
                Some(false) => {}
                None => self.fail_run(id, "the work it waited for is gone".into()),
            }
        }
    }
}
