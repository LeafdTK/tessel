use super::*;
use tessel_proto::TurnUsage;

impl Hub {
    fn meter_day(&self) -> String {
        crate::meter::day_of((now_ms() / 1000) as i64)
    }

    fn task_metered(&self, session: SessionId) -> Option<String> {
        let mine = || self.tasks.values().filter(|t| t.session == Some(session));
        mine().find(|t| !t.state.finished()).or_else(|| mine().next()).map(|t| t.id.clone())
    }

    pub(super) fn meter_task(&mut self, id: &str, used: &TurnUsage) {
        if used.is_zero() {
            return;
        }
        let Some(t) = self.tasks.get_mut(id) else { return };
        t.tokens.get_or_insert_with(TurnUsage::default).add(used);
        let day = self.meter_day();
        self.meter.spent(&day, Some(id), used, true);
        crate::meter::save(&self.cfg.paths.home, &self.meter);
        self.task_saved(id);
    }

    pub(super) fn meter_session(&mut self, session: SessionId, used: &TurnUsage, factory: bool) {
        if used.is_zero() {
            return;
        }
        match self.task_metered(session) {
            Some(id) => self.meter_task(&id, used),
            None => {
                let day = self.meter_day();
                self.meter.spent(&day, None, used, factory);
                crate::meter::save(&self.cfg.paths.home, &self.meter);
            }
        }
    }

    pub(super) fn meter_job(&mut self, used: &TurnUsage) {
        if used.is_zero() {
            return;
        }
        let day = self.meter_day();
        self.meter.spent(&day, None, used, true);
        crate::meter::save(&self.cfg.paths.home, &self.meter);
    }

    pub(super) fn meter_week(&mut self) {
        let Some(week) = self.usage.iter().find(|w| w.name == "seven_day").cloned() else { return };
        let day = self.meter_day();
        let shares = self.meter.reading(&day, week.used, week.resets_at);
        crate::meter::save(&self.cfg.paths.home, &self.meter);
        for (id, share) in shares {
            if let Some(t) = self.tasks.get_mut(&id) {
                *t.week_share.get_or_insert(0.0) += share;
                self.task_saved(&id);
            }
        }
    }

    pub(super) fn meter_today(&self) -> (TurnUsage, Option<f64>) {
        self.meter.today(&self.meter_day())
    }
}
