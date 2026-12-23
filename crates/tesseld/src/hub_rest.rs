use super::*;

const SOON: Millis = 10_000;
const WHEN_TIGHT: Millis = 20_000;
const TOLD_AGAIN: Millis = 6 * 3_600_000;

pub(super) const TMP_NOTE: &str = "\nWhat you download or build only to check something goes in $TMPDIR, not /tmp: it's cleared when this work is over.";

fn clear(dir: &Path) {
    if std::fs::remove_dir_all(dir).is_err() {
        let _ = std::process::Command::new("chmod").args(["-R", "u+rwX"]).arg(dir).stderr(std::process::Stdio::null()).status();
        let _ = std::fs::remove_dir_all(dir);
    }
}

impl Hub {
    fn starting(&mut self) -> usize {
        let now = now_ms();
        self.steps_started.retain(|t| now.saturating_sub(*t) < SOON);
        self.steps_started.len()
    }

    fn may_start(&mut self) -> bool {
        if self.disk_tight {
            return false;
        }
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

    pub(super) fn disk_tick(&mut self) {
        let (free, total) = (self.cfg.disk)(&self.cfg.paths.home);
        let tight = tessel_proto::views::tight(free, total) && !crate::workers::is_worker(&self.cfg.paths.home);
        if tight == self.disk_tight {
            return;
        }
        self.disk_tight = tight;
        if !tight {
            eprintln!("tesseld: there is disk space again: starting what waits");
            self.dispatch();
            return;
        }
        let left = format!("{:.1} GB", free as f64 / 1e9);
        eprintln!("tesseld: {left} of disk left: nothing new starts");
        if now_ms().saturating_sub(self.disk_told) > TOLD_AGAIN {
            self.disk_told = now_ms();
            self.ping_person(format!("The computer your agents run on has {left} of disk space left. What's running carries on; nothing new starts until there's more."), super::calendar_state::About::Disk);
        }
    }

    fn run_with(&self, session: SessionId) -> Option<SessionId> {
        self.runs.iter().find(|(head, r)| **head == session || r.run.steps.iter().any(|s| s.session == Some(session))).map(|(head, _)| *head)
    }

    fn tmp_of(&self, run: SessionId) -> std::path::PathBuf {
        self.cfg.paths.home.join("tmp").join(&run.to_string()[..8])
    }

    pub(super) fn run_tmp(&self, session: SessionId) -> Option<std::path::PathBuf> {
        let dir = self.tmp_of(self.run_with(session)?);
        std::fs::create_dir_all(&dir).ok().map(|()| dir)
    }

    pub(super) fn sweep_tmp(&self) {
        let keep: HashSet<std::path::PathBuf> = self.runs.iter().filter(|(_, r)| !r.run.done()).map(|(head, _)| self.tmp_of(*head)).collect();
        let Ok(all) = std::fs::read_dir(self.cfg.paths.home.join("tmp")) else { return };
        let old: Vec<_> = all.flatten().map(|e| e.path()).filter(|p| p.is_dir() && !keep.contains(p)).collect();
        if !old.is_empty() {
            tokio::task::spawn_blocking(move || old.iter().for_each(|p| clear(p)));
        }
    }

    pub(super) fn drop_tmp(&self, session: SessionId) {
        let Some(run) = self.run_with(session) else { return };
        let Some(r) = self.runs.get(&run).filter(|r| r.run.done()) else { return };
        let busy = |s: &SessionId| *s != session && self.sessions.get(s).is_some_and(|l| l.agent.is_some());
        if busy(&run) || r.run.steps.iter().filter_map(|s| s.session.as_ref()).any(busy) {
            return;
        }
        let dir = self.tmp_of(run);
        if dir.is_dir() {
            tokio::task::spawn_blocking(move || clear(&dir));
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
