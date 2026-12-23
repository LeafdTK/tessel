use super::*;
use tessel_proto::TurnUsage;
use tessel_proto::task::TaskState;

impl Hub {
    pub(super) fn meter_day(&self) -> String {
        crate::meter::day_of((now_ms() / 1000) as i64)
    }

    fn task_metered(&self, session: SessionId) -> Option<String> {
        let mine = || self.tasks.values().filter(|t| t.session == Some(session));
        mine().find(|t| !t.state.finished()).or_else(|| mine().next()).map(|t| t.id.clone())
    }

    pub(super) fn meter_task(&mut self, id: &str, model: &str, used: &TurnUsage) {
        if used.is_zero() {
            return;
        }
        let Some(t) = self.tasks.get_mut(id) else { return };
        t.tokens.get_or_insert_with(TurnUsage::default).add(used);
        let repo = t.repo.clone();
        let day = self.meter_day();
        self.meter.note(&day, &repo, model, used);
        self.meter.spent(&day, Some(id), used, true);
        crate::meter::save(&self.cfg.paths.home, &self.meter);
        self.task_saved(id);
    }

    pub(super) fn meter_session(&mut self, session: SessionId, used: &TurnUsage, factory: bool) {
        if used.is_zero() {
            return;
        }
        let (place, model) = self.sessions.get(&session).map_or_else(Default::default, |l| {
            let m = &l.state.meta;
            let place = m.team.as_ref().map_or_else(|| m.worktree.as_ref().map_or(&m.cwd, |w| &w.repo).clone(), |t| team_place(t));
            (place, if factory { String::new() } else { l.state.model.clone().unwrap_or_default() })
        });
        match self.task_metered(session) {
            Some(id) => self.meter_task(&id, &model, used),
            None => {
                let day = self.meter_day();
                self.meter.note(&day, &place, &model, used);
                self.meter.spent(&day, None, used, factory);
                crate::meter::save(&self.cfg.paths.home, &self.meter);
            }
        }
    }

    pub(super) fn meter_away(&mut self, repo: &str, before: Option<TurnUsage>, now: Option<TurnUsage>) {
        let (Some(now), before) = (now, before.unwrap_or_default()) else { return };
        let more = TurnUsage {
            input: now.input.saturating_sub(before.input),
            output: now.output.saturating_sub(before.output),
            cache_read: now.cache_read.saturating_sub(before.cache_read),
            cache_write: now.cache_write.saturating_sub(before.cache_write),
        };
        if !more.is_zero() {
            let day = self.meter_day();
            self.meter.note(&day, repo, "", &more);
            crate::meter::save(&self.cfg.paths.home, &self.meter);
        }
    }

    pub(super) fn meter_job(&mut self, repo: &str, used: &TurnUsage) {
        if used.is_zero() {
            return;
        }
        let day = self.meter_day();
        self.meter.note(&day, repo, "", used);
        self.meter.spent(&day, None, used, true);
        crate::meter::save(&self.cfg.paths.home, &self.meter);
    }

    pub(super) fn usage_heard(&mut self, windows: &[tessel_proto::UsageWindow]) {
        let merged = super::merge_usage(&self.usage, windows);
        if merged == self.usage {
            return;
        }
        self.usage = merged;
        if let Ok(text) = serde_json::to_string(&self.usage) {
            let _ = std::fs::write(self.cfg.paths.home.join("usage.json"), text);
        }
        self.tell_everyone(Event::Usage { windows: self.usage.clone(), account: self.account.clone() });
        self.meter_week();
        self.rest_tick();
    }

    fn week_spent(&self) -> Option<tessel_proto::UsageWindow> {
        if crate::workers::is_worker(&self.cfg.paths.home) {
            return None;
        }
        over_cap(&self.usage, self.settings.week_cap, (now_ms() / 1000) as i64)
    }

    pub(super) fn rests(&self) -> bool {
        self.settings.paused || self.disk_tight || self.week_spent().is_some()
    }

    pub(super) fn rest_tick(&mut self) {
        let spent = self.week_spent();
        if spent.is_some() == self.resting {
            return;
        }
        self.resting = spent.is_some();
        let waiting = self.tasks.values().filter(|t| !t.state.finished() && t.state != TaskState::Draft).count();
        match spent {
            Some(w) => {
                let until = w.resets_at.map_or_else(|| "until the limit resets".to_owned(), |r| format!("until the limit resets {}", days(r - (now_ms() / 1000) as i64)));
                eprintln!("tesseld: {:.0}% of the week is used: nothing new starts {until}", w.used * 100.0);
                if waiting > 0 {
                    self.ping_person(format!("{:.0}% of your weekly Claude usage is spent, and you capped it at {}%. What's running finishes; nothing new starts {until}.", w.used * 100.0, self.settings.week_cap.unwrap_or(100)), super::calendar_state::About::Week);
                }
            }
            None => {
                eprintln!("tesseld: under the weekly cap: starting what waits");
                self.dispatch();
            }
        }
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

fn team_place(team: &str) -> String {
    format!("team:{}", team.split('/').next().unwrap_or(team))
}

fn over_cap(usage: &[tessel_proto::UsageWindow], cap: Option<u32>, now_secs: i64) -> Option<tessel_proto::UsageWindow> {
    let cap = f64::from(cap?) / 100.0;
    usage.iter().find(|w| w.name == "seven_day" && w.used >= cap && w.resets_at.is_none_or(|r| r > now_secs)).cloned()
}

fn days(secs: i64) -> String {
    let hours = (secs.max(0) as u64).div_ceil(3600);
    match hours {
        0..=1 => "within the hour".into(),
        2..=47 => format!("in {hours} hours"),
        _ => format!("in {} days", hours / 24),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn week(used: f64, resets_at: Option<i64>) -> Vec<tessel_proto::UsageWindow> {
        vec![tessel_proto::UsageWindow { name: "five_hour".into(), used: 0.99, resets_at: Some(500), status: String::new() }, tessel_proto::UsageWindow { name: "seven_day".into(), used, resets_at, status: String::new() }]
    }

    #[test]
    fn the_cap_is_on_the_week_and_ends_with_it() {
        assert!(over_cap(&week(0.6, Some(200)), Some(60), 100).is_some());
        assert!(over_cap(&week(0.59, Some(200)), Some(60), 100).is_none(), "the five-hour limit isn't this one");
        assert!(over_cap(&week(0.6, Some(100)), Some(60), 100).is_none(), "a week that started over is empty");
        assert!(over_cap(&week(0.99, Some(200)), None, 100).is_none(), "no cap unless you set one");
        assert_eq!((days(1800), days(5 * 3600), days(3 * 86400 + 60)), ("within the hour".into(), "in 5 hours".into(), "in 3 days".into()));
    }

    #[test]
    fn a_worker_with_an_old_reading_doesnt_undo_a_newer_one() {
        let newer = |known: &[tessel_proto::UsageWindow], heard: &[tessel_proto::UsageWindow]| super::super::newer_usage(known, heard).len();
        assert_eq!(newer(&week(0.5, Some(200)), &week(0.4, Some(200))), 0);
        assert_eq!(newer(&week(0.5, Some(200)), &week(0.6, Some(200))), 1);
        assert_eq!(newer(&week(0.5, Some(200)), &week(0.01, Some(900))), 1, "the week started over");
        assert_eq!(newer(&week(0.5, Some(200)), &week(0.9, None)), 0, "no idea which week that was");
    }
}
