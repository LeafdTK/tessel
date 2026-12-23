use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use tessel_proto::{Spent, TurnUsage};

pub const OTHER: &str = "";
const RESET_SLACK_SECS: i64 = 3600;
const KEPT_DAYS: usize = 31;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Meter {
    pub day: String,
    pub today: TurnUsage,
    pub week_today: f64,
    pub week_seen: Option<f64>,
    pub week_resets: Option<i64>,
    pub since: BTreeMap<String, u64>,
    pub spent_by: Vec<Spent>,
}

pub fn file(home: &Path) -> PathBuf {
    home.join("meter.json")
}

pub fn load(home: &Path) -> Meter {
    std::fs::read(file(home)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn save(home: &Path, m: &Meter) {
    let Ok(bytes) = serde_json::to_vec(m) else { return };
    let tmp = file(home).with_extension("json.tmp");
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(tmp, file(home));
    }
}

pub fn day_of(unix_secs: i64) -> String {
    let l = crate::triggers::Local::at(unix_secs);
    format!("{:04}-{:02}-{:02}", l.year, l.month, l.day)
}

pub fn split(delta: f64, since: &BTreeMap<String, u64>) -> Vec<(String, f64)> {
    let total: u64 = since.values().sum();
    if delta <= 0.0 || total == 0 {
        return Vec::new();
    }
    since.iter().filter(|(who, w)| who.as_str() != OTHER && **w > 0).map(|(who, w)| (who.clone(), delta * *w as f64 / total as f64)).collect()
}

impl Meter {
    fn roll(&mut self, day: &str) {
        if self.day != day {
            self.day = day.to_owned();
            self.today = TurnUsage::default();
            self.week_today = 0.0;
        }
    }

    pub fn note(&mut self, day: &str, project: &str, model: &str, used: &TurnUsage) {
        match self.spent_by.iter_mut().rev().take_while(|s| s.day == day).find(|s| s.project == project && s.model == model) {
            Some(s) => s.tokens.add(used),
            None => {
                self.spent_by.push(Spent { day: day.to_owned(), project: project.to_owned(), model: model.to_owned(), tokens: *used });
                let mut days: Vec<&str> = self.spent_by.iter().map(|s| s.day.as_str()).collect();
                days.dedup();
                if days.len() > KEPT_DAYS {
                    let gone = days[0].to_owned();
                    self.spent_by.retain(|s| s.day != gone);
                }
            }
        }
    }

    pub fn spent(&mut self, day: &str, who: Option<&str>, used: &TurnUsage, factory: bool) {
        self.roll(day);
        if factory {
            self.today.add(used);
        }
        let weight = used.weighed();
        if weight > 0 {
            *self.since.entry(who.unwrap_or(OTHER).to_owned()).or_default() += weight;
        }
    }

    pub fn reading(&mut self, day: &str, used: f64, resets_at: Option<i64>) -> Vec<(String, f64)> {
        self.roll(day);
        let Some(seen) = self.week_seen else {
            self.week_seen = Some(used);
            self.week_resets = resets_at;
            self.since.clear();
            return Vec::new();
        };
        let moved = match (self.week_resets, resets_at) {
            (Some(a), Some(b)) => (a - b).abs() > RESET_SLACK_SECS,
            _ => false,
        };
        if moved || (used < seen && (self.week_resets.is_none() || resets_at.is_none())) {
            self.week_seen = Some(used);
            self.week_resets = resets_at.or(self.week_resets);
            self.since.clear();
            return Vec::new();
        }
        if used <= seen {
            return Vec::new();
        }
        let delta = used - seen;
        self.week_today += delta;
        let shares = split(delta, &self.since);
        self.since.clear();
        self.week_seen = Some(used);
        if resets_at.is_some() {
            self.week_resets = resets_at;
        }
        shares
    }

    pub fn today(&self, day: &str) -> (TurnUsage, Option<f64>) {
        if self.day != day {
            return (TurnUsage::default(), self.week_seen.map(|_| 0.0));
        }
        (self.today, self.week_seen.map(|_| self.week_today))
    }
}

pub fn summed<'a>(uses: impl IntoIterator<Item = &'a TurnUsage>) -> TurnUsage {
    let mut out = TurnUsage::default();
    for u in uses {
        out.add(u);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(input: u64, output: u64, cache_read: u64, cache_write: u64) -> TurnUsage {
        TurnUsage { input, output, cache_read, cache_write }
    }

    #[test]
    fn what_was_spent_is_kept_by_day_project_and_model_for_a_month() {
        let mut m = Meter::default();
        m.note("2026-12-01", "shop", "opus", &tokens(1, 2, 3, 4));
        m.note("2026-12-01", "shop", "haiku", &tokens(1, 0, 0, 0));
        m.note("2026-12-01", "shop", "opus", &tokens(1, 0, 0, 0));
        assert_eq!(m.spent_by.len(), 2);
        assert_eq!(m.spent_by[0].tokens, tokens(2, 2, 3, 4));
        for d in 2..=31 {
            m.note(&format!("2026-12-{d:02}"), "shop", "opus", &tokens(1, 0, 0, 0));
        }
        assert_eq!(m.spent_by.first().unwrap().day, "2026-12-01", "31 days are kept");
        m.note("2027-01-01", "site", "opus", &tokens(1, 0, 0, 0));
        assert_eq!(m.spent_by.first().unwrap().day, "2026-12-02");
    }

    #[test]
    fn a_rise_in_the_week_is_split_by_what_each_task_spent_since_the_last_reading() {
        let mut m = Meter::default();
        assert!(m.reading("d", 0.10, Some(1000)).is_empty(), "the first reading is only the baseline");
        m.spent("d", Some("t1"), &tokens(100, 200, 50_000, 700), true);
        m.spent("d", Some("t2"), &tokens(0, 1000, 0, 0), true);
        m.spent("d", None, &tokens(500, 500, 0, 0), false);
        let shares: BTreeMap<String, f64> = m.reading("d", 0.13, Some(1000)).into_iter().collect();
        assert_eq!(shares.len(), 2, "a chat's tokens count against the rise but it's no task's share");
        assert!((shares["t1"] - 0.03 * 1000.0 / 3000.0).abs() < 1e-12, "cache reads don't weigh");
        assert!((shares["t2"] - 0.01).abs() < 1e-12);
        assert!(m.since.is_empty(), "the next rise starts counting afresh");
        assert!((m.today("d").1.unwrap() - 0.03).abs() < 1e-12);
    }

    #[test]
    fn a_reading_that_doesn_t_move_keeps_counting_until_one_does() {
        let mut m = Meter::default();
        m.reading("d", 0.2, Some(1000));
        m.spent("d", Some("t1"), &tokens(10, 0, 0, 0), true);
        assert!(m.reading("d", 0.2, Some(1000)).is_empty());
        m.spent("d", Some("t2"), &tokens(10, 0, 0, 0), true);
        let shares: BTreeMap<String, f64> = m.reading("d", 0.22, Some(1000)).into_iter().collect();
        assert!((shares["t1"] - 0.01).abs() < 1e-12 && (shares["t2"] - 0.01).abs() < 1e-12);
    }

    #[test]
    fn a_reset_or_a_stale_reading_is_never_a_negative_share() {
        let mut m = Meter::default();
        m.reading("d", 0.8, Some(1000));
        m.spent("d", Some("t1"), &tokens(10, 0, 0, 0), true);
        assert!(m.reading("d", 0.79, Some(1000)).is_empty(), "an older reading from another agent");
        assert_eq!(m.week_seen, Some(0.8));
        assert!(m.since.contains_key("t1"), "a stale reading isn't a reset");
        assert!(m.reading("d", 0.01, Some(1000 + 7 * 86_400)).is_empty(), "the week started over");
        assert_eq!(m.week_seen, Some(0.01));
        assert!(m.since.is_empty());
        m.spent("d", Some("t1"), &tokens(10, 0, 0, 0), true);
        let shares = m.reading("d", 0.03, Some(1000 + 7 * 86_400));
        assert!((shares[0].1 - 0.02).abs() < 1e-12);

        let mut blind = Meter::default();
        blind.reading("d", 0.5, None);
        blind.spent("d", Some("t1"), &tokens(10, 0, 0, 0), true);
        assert!(blind.reading("d", 0.1, None).is_empty(), "without a reset time a drop is a reset");
        assert_eq!(blind.week_seen, Some(0.1));
    }

    #[test]
    fn a_rise_nobody_in_tessel_caused_is_no_task_s() {
        let mut m = Meter::default();
        m.reading("d", 0.1, None);
        assert!(m.reading("d", 0.2, None).is_empty());
        assert!(split(0.1, &BTreeMap::new()).is_empty());
        assert!(split(0.1, &BTreeMap::from([(OTHER.to_owned(), 5)])).is_empty());
    }

    #[test]
    fn the_day_starts_over_at_local_midnight() {
        let mut m = Meter::default();
        m.reading("mon", 0.1, None);
        m.spent("mon", Some("t1"), &tokens(1, 2, 3, 4), true);
        m.reading("mon", 0.15, None);
        assert_eq!(m.today("mon").0.total(), 10);
        assert_eq!(m.today("tue"), (TurnUsage::default(), Some(0.0)));
        m.spent("tue", Some("t1"), &tokens(5, 0, 0, 0), true);
        m.spent("tue", None, &tokens(99, 0, 0, 0), false);
        assert_eq!(m.today("tue").0.total(), 5, "only factory work counts in the day's tokens");
        m.reading("tue", 0.2, None);
        assert!((m.today("tue").1.unwrap() - 0.05).abs() < 1e-12);
    }

    #[test]
    fn tokens_add_up_across_turns_and_jobs() {
        let s = summed([tokens(1, 2, 3, 4), tokens(10, 20, 30, 40)].iter());
        assert_eq!(s, tokens(11, 22, 33, 44));
        assert_eq!((s.total(), s.weighed()), (110, 77));
        let dir = tempfile::tempdir().unwrap();
        let mut m = Meter::default();
        m.spent("d", Some("t1"), &s, true);
        save(dir.path(), &m);
        assert_eq!(load(dir.path()), m, "it survives a restart");
    }
}
