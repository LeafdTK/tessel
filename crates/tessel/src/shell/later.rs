use super::*;
use chrono::{Datelike, Duration as Days, Local, NaiveTime, TimeZone};
use tessel_proto::task::{Task, TaskAct};
use tessel_proto::SessionSummary;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Later {
    Session(SessionId),
    Task(String),
}

pub(crate) fn asleep_session(s: &SessionSummary, now: u64) -> bool {
    s.snoozed_until.is_some_and(|u| u > now)
}

pub(crate) fn asleep_task(t: &Task, now: u64) -> bool {
    t.snoozed.as_ref().is_some_and(|z| z.until_ms > now)
}

fn at_nine<Tz: TimeZone>(day: chrono::NaiveDate, tz: &Tz) -> u64 {
    let nine = day.and_time(NaiveTime::from_hms_opt(9, 0, 0).unwrap_or_default());
    tz.from_local_datetime(&nine).earliest().map_or(0, |d| d.timestamp_millis().max(0) as u64)
}

pub(crate) fn choices<Tz: TimeZone>(now: chrono::DateTime<Tz>) -> [(&'static str, u64); 3] {
    let tz = now.timezone();
    let ms = now.timestamp_millis().max(0) as u64;
    let tomorrow = now.date_naive() + Days::days(1);
    let mut monday = now.date_naive() + Days::days(i64::from(7 - now.weekday().num_days_from_monday()));
    if monday <= tomorrow {
        monday += Days::days(7);
    }
    [("1 hour", ms + 3_600_000), ("Tomorrow", at_nine(tomorrow, &tz)), ("Next week", at_nine(monday, &tz))]
}

pub(crate) fn until_label<Tz: TimeZone>(until_ms: u64, now: chrono::DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let Some(at) = now.timezone().timestamp_millis_opt(until_ms as i64).single() else { return String::new() };
    let days = (at.date_naive() - now.date_naive()).num_days();
    let clock = at.format("%-H:%M");
    match days {
        0 => format!("until {clock}"),
        1 => format!("until tomorrow {clock}"),
        2..=6 => format!("until {} {clock}", at.format("%a")),
        _ => format!("until {}", at.format("%b %-d")),
    }
}

impl Shell {
    pub(crate) fn snooze(&mut self, what: &Later, until_ms: Option<u64>, cx: &mut Context<Self>) {
        match what {
            Later::Session(s) => self.cmd(Cmd::Snooze { session: *s, until_ms }),
            Later::Task(id) => self.act_task(id, TaskAct::Snooze { until_ms }, cx),
        }
        self.snoozing = None;
        cx.notify();
    }

    pub(crate) fn later_el(&self, what: Later, key: &str, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let quiet = |id: String, label: &'static str| theme::button(&p, SharedString::from(id), label, None, theme::ButtonKind::Ghost).h(theme::z(28.)).px(theme::z(12.)).text_size(theme::z(13.)).rounded(theme::z(14.)).text_color(p.secondary).test_support();
        if self.snoozing.as_ref() != Some(&what) {
            return quiet(format!("later-{key}"), "Later")
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.snoozing = Some(what.clone());
                    cx.notify();
                }))
                .into_any_element();
        }
        let mut row = h_flex().flex_shrink_0().gap(theme::z(2.)).items_center();
        for (i, (label, until)) in choices(Local::now()).into_iter().enumerate() {
            let what = what.clone();
            row = row.child(quiet(format!("later-{key}-{i}"), label).on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.snooze(&what, Some(until), cx);
            })));
        }
        row.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{choices, until_label};
    use chrono::{FixedOffset, TimeZone};

    fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> chrono::DateTime<FixedOffset> {
        FixedOffset::west_opt(5 * 3600).unwrap().with_ymd_and_hms(y, m, d, h, min, 0).unwrap()
    }

    #[test]
    fn later_is_an_hour_tomorrow_morning_or_next_monday_morning() {
        let mon = at(2026, 12, 14, 15, 30);
        let [hour, tomorrow, week] = choices(mon);
        assert_eq!(hour.1 - mon.timestamp_millis() as u64, 3_600_000);
        assert_eq!(until_label(tomorrow.1, mon), "until tomorrow 9:00");
        assert_eq!(until_label(week.1, mon), "until Dec 21");
        let sun = at(2026, 12, 20, 22, 0);
        let [_, tomorrow, week] = choices(sun);
        assert_eq!(until_label(tomorrow.1, sun), "until tomorrow 9:00");
        assert!(week.1 > tomorrow.1 + 6 * 86_400_000, "on a sunday next week isn't tomorrow");
        assert_eq!(until_label(mon.timestamp_millis() as u64 + 3_600_000, mon), "until 16:30");
        assert_eq!(until_label(at(2026, 12, 17, 9, 0).timestamp_millis() as u64, mon), "until Thu 9:00");
    }
}
