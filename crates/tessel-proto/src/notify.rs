use crate::{AttentionReason, Millis};
use serde::{Deserialize, Serialize};

pub const DAY_MIN: u16 = 24 * 60;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Notify {
    pub permission: bool,
    pub question: bool,
    pub finished: bool,
    pub error: bool,
    pub blocked: bool,
    pub sound: bool,
    pub quiet: QuietHours,
    pub changed_ms: Millis,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct QuietHours {
    pub on: bool,
    pub from_min: u16,
    pub to_min: u16,
}

impl Default for Notify {
    fn default() -> Self {
        Self { permission: true, question: true, finished: true, error: true, blocked: true, sound: false, quiet: QuietHours::default(), changed_ms: 0 }
    }
}

impl Default for QuietHours {
    fn default() -> Self {
        Self { on: false, from_min: 22 * 60, to_min: 8 * 60 }
    }
}

impl QuietHours {
    pub fn holds(&self, minute: u16) -> bool {
        self.on
            && if self.from_min < self.to_min {
                (self.from_min..self.to_min).contains(&minute)
            } else {
                minute >= self.from_min || minute < self.to_min
            }
    }

    pub fn valid(&self) -> bool {
        self.from_min < DAY_MIN && self.to_min < DAY_MIN
    }
}

impl Notify {
    pub fn about(&self, reason: AttentionReason) -> bool {
        match reason {
            AttentionReason::NeedsPermission => self.permission,
            AttentionReason::NeedsInput => self.question,
            AttentionReason::Finished => self.finished,
            AttentionReason::Errored => self.error,
            AttentionReason::Blocked => self.blocked,
            AttentionReason::Unknown => false,
        }
    }

    pub fn any(&self) -> bool {
        self.permission || self.question || self.finished || self.error || self.blocked
    }

    pub fn wants(&self, reason: AttentionReason, minute: u16) -> bool {
        self.about(reason) && !self.quiet.holds(minute)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_hours_run_past_midnight_and_end_on_the_minute() {
        let night = QuietHours { on: true, ..Default::default() };
        assert!(night.holds(22 * 60) && night.holds(0) && night.holds(8 * 60 - 1));
        assert!(!night.holds(8 * 60) && !night.holds(22 * 60 - 1));
        let lunch = QuietHours { on: true, from_min: 12 * 60, to_min: 13 * 60 };
        assert!(lunch.holds(12 * 60) && !lunch.holds(13 * 60) && !lunch.holds(0));
        let all_day = QuietHours { on: true, from_min: 600, to_min: 600 };
        assert!((0..DAY_MIN).all(|m| all_day.holds(m)));
        assert!(!QuietHours::default().holds(0), "off until it's turned on");
    }

    #[test]
    fn only_the_chosen_events_notify() {
        let n = Notify { finished: false, ..Default::default() };
        assert!(!n.wants(AttentionReason::Finished, 600) && n.wants(AttentionReason::NeedsPermission, 600));
        let n = Notify { quiet: QuietHours { on: true, ..Default::default() }, ..Default::default() };
        assert!(!n.wants(AttentionReason::NeedsPermission, 0) && n.wants(AttentionReason::NeedsPermission, 600));
        assert!(!Notify::default().wants(AttentionReason::Unknown, 600));
    }

    #[test]
    fn a_missing_part_is_what_it_always_was() {
        let n: Notify = serde_json::from_str(r#"{"finished": false, "quiet": {"on": true}, "later": 1}"#).unwrap();
        assert_eq!(n, Notify { finished: false, quiet: QuietHours { on: true, ..Default::default() }, ..Default::default() });
        let old: crate::DaemonSettings = serde_json::from_str(r#"{"agent_tools": true}"#).unwrap();
        assert_eq!(old.notify, None, "a daemon from before it says nothing");
    }
}
