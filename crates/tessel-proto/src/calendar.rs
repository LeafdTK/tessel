use serde::{Deserialize, Serialize};

use crate::Millis;

pub const KEY: &str = "calendar";
pub const BAD_LINK: &str = "A calendar link starts with https:// or webcal://";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Calendar {
    #[serde(default)]
    pub connected: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<CalendarEvent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarEvent {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub start_ms: Millis,
    #[serde(default)]
    pub end_ms: Millis,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub days: Option<Days>,
    #[serde(default)]
    pub free: bool,
    #[serde(default)]
    pub declined: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Days {
    pub first: String,
    pub last: String,
}

impl CalendarEvent {
    pub fn on_now(&self, now: Millis) -> bool {
        self.days.is_none() && self.start_ms <= now && now < self.end_ms
    }

    pub fn is_meeting(&self) -> bool {
        self.days.is_none() && !self.free && !self.declined
    }

    fn on_day(&self, day: &str, from: Millis, to: Millis) -> bool {
        match &self.days {
            Some(d) => d.first.as_str() <= day && day <= d.last.as_str(),
            None => self.start_ms < to && (self.end_ms > from || self.start_ms >= from),
        }
    }
}

impl Calendar {
    pub fn on_day(&self, day: &str, from: Millis, to: Millis) -> Vec<&CalendarEvent> {
        let mut found: Vec<&CalendarEvent> = self.events.iter().filter(|e| e.on_day(day, from, to)).collect();
        found.sort_by_key(|e| (e.days.is_none(), e.start_ms, e.end_ms));
        found
    }

    pub fn left(&self, day: &str, from: Millis, to: Millis, now: Millis) -> Vec<&CalendarEvent> {
        self.on_day(day, from, to).into_iter().filter(|e| !e.declined && (e.days.is_some() || e.end_ms > now || e.start_ms >= now)).collect()
    }
}

pub fn link(text: &str) -> Result<String, &'static str> {
    let text = text.trim();
    let (scheme, rest) = text.split_once("://").ok_or(BAD_LINK)?;
    if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("webcal") {
        return Err(BAD_LINK);
    }
    let rest = rest.split('#').next().unwrap_or_default();
    let authority = rest.split(['/', '?']).next().unwrap_or_default();
    let host = authority.split(':').next().unwrap_or_default();
    let host_ok = !host.is_empty() && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    if !host_ok || authority.contains('@') || !rest.chars().all(|c| c.is_ascii_graphic()) {
        return Err("That calendar link isn't complete: copy the whole link again");
    }
    Ok(format!("https://{rest}"))
}

pub fn host(text: &str) -> Option<String> {
    let link = link(text).ok()?;
    let rest = link.strip_prefix("https://")?;
    rest.split(['/', '?', ':']).next().map(str::to_ascii_lowercase)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_and_webcal_links_are_taken() {
        assert_eq!(link(" webcal://cal.example.com/me.ics ").unwrap(), "https://cal.example.com/me.ics");
        assert_eq!(link("HTTPS://cal.example.com/me.ics?k=1#top").unwrap(), "https://cal.example.com/me.ics?k=1");
        for bad in ["http://cal.example.com/me.ics", "file:///etc/passwd", "cal.example.com/me.ics", "", "ftp://x/y"] {
            assert_eq!(link(bad), Err(BAD_LINK), "{bad}");
        }
        for bad in ["https://", "https:///me.ics", "https://a b/me.ics", "https://me:pass@cal.example.com/x", "https://cal.example.com/a\nb"] {
            assert!(link(bad).is_err(), "{bad}");
        }
        assert_eq!(host("webcal://Cal.Example.com:8443/me.ics").as_deref(), Some("cal.example.com"));
    }

    #[test]
    fn a_day_has_its_own_events_and_left_drops_what_ended_and_what_was_declined() {
        let timed = |title: &str, start_ms, end_ms| CalendarEvent { title: title.into(), start_ms, end_ms, ..Default::default() };
        let days = |title: &str, first: &str, last: &str| CalendarEvent { title: title.into(), days: Some(Days { first: first.into(), last: last.into() }), ..Default::default() };
        let c = Calendar {
            connected: true,
            events: vec![timed("late", 190, 210), timed("over", 100, 120), timed("on", 130, 150), timed("tomorrow", 200, 220), CalendarEvent { declined: true, ..timed("no", 160, 170) }, days("trip", "2026-12-20", "2026-12-22"), days("gone", "2026-12-20", "2026-12-20")],
            error: None,
        };
        let names = |v: Vec<&CalendarEvent>| v.iter().map(|e| e.title.clone()).collect::<Vec<_>>();
        assert_eq!(names(c.on_day("2026-12-21", 100, 200)), ["trip", "over", "on", "no", "late"]);
        assert_eq!(names(c.left("2026-12-21", 100, 200, 140)), ["trip", "on", "late"]);
        assert!(c.events[2].on_now(140) && !c.events[2].on_now(150));
    }

    #[test]
    fn an_older_peer_s_calendar_still_reads() {
        let c: Calendar = serde_json::from_str("{}").unwrap();
        assert_eq!(c, Calendar::default());
        let e: CalendarEvent = serde_json::from_str(r#"{"title": "Standup", "later": 1}"#).unwrap();
        assert_eq!(e.title, "Standup");
    }
}
