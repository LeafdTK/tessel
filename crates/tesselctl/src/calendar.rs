use tessel_proto::calendar::{Calendar, CalendarEvent};

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn local(ms: u64) -> anyhow::Result<libc::tm> {
    let t = (ms / 1000) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    anyhow::ensure!(!unsafe { libc::localtime_r(&t, &mut tm) }.is_null(), "this machine's clock can't be read");
    Ok(tm)
}

pub fn today(now: u64) -> anyhow::Result<(String, u64, u64)> {
    let tm = local(now)?;
    let midnight = |more: i32| {
        let mut m = tm;
        (m.tm_hour, m.tm_min, m.tm_sec, m.tm_isdst) = (0, 0, 0, -1);
        m.tm_mday += more;
        unsafe { libc::mktime(&mut m) }.max(0) as u64 * 1000
    };
    Ok((format!("{:04}-{:02}-{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday), midnight(0), midnight(1)))
}

fn hour(ms: u64) -> String {
    local(ms).map(|t| format!("{:02}:{:02}", t.tm_hour, t.tm_min)).unwrap_or_default()
}

pub fn lines(calendar: &Calendar, today: &[&CalendarEvent], now: u64) -> String {
    if !calendar.connected {
        return "no calendar connected: add its private link in Settings › Keys\n".into();
    }
    if today.is_empty() && calendar.error.is_none() {
        return "nothing today\n".into();
    }
    let mut out = String::new();
    for e in today {
        let when = if e.days.is_some() { "all day".to_owned() } else { format!("{}–{}", hour(e.start_ms), hour(e.end_ms)) };
        let more = if e.declined { "  declined" } else if e.on_now(now) { "  now" } else { "" };
        out.push_str(&format!("{when:<12} {}{more}\n", e.title));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn today_s_events_print_one_to_a_line() {
        let now = 1_797_868_800_000;
        let (day, from, to) = today(now).unwrap();
        assert!(from <= now && now < to && day.starts_with("2026-12-2"));
        let c = Calendar {
            connected: true,
            events: vec![
                CalendarEvent { title: "Standup".into(), start_ms: now - 60_000, end_ms: now + 60_000, ..Default::default() },
                CalendarEvent { title: "Trip".into(), days: Some(tessel_proto::calendar::Days { first: day.clone(), last: day.clone() }), ..Default::default() },
            ],
            error: None,
        };
        let said = lines(&c, &c.on_day(&day, from, to), now);
        assert!(said.starts_with("all day      Trip\n") && said.contains(" Standup  now\n"), "{said}");
        assert_eq!(lines(&Calendar { connected: true, ..Calendar::default() }, &[], now), "nothing today\n");
        assert!(lines(&Calendar::default(), &[], now).starts_with("no calendar connected"));
    }
}
