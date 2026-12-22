use calcard::common::timezone::Tz;
use calcard::common::PartialDateTime;
use calcard::icalendar::{ICalendar, ICalendarComponent, ICalendarComponentType, ICalendarEntry, ICalendarFrequency, ICalendarParameterName, ICalendarParameterValue, ICalendarParticipationStatus, ICalendarProperty, ICalendarRecurrenceRule, ICalendarStatus, ICalendarTransparency, ICalendarValue, Uri};
use calcard::{Entry, Parser};
use chrono::{Datelike, Days, NaiveDate, NaiveDateTime, NaiveTime, Offset, TimeDelta, TimeZone, Timelike};
use std::collections::{HashMap, HashSet};
use std::str::FromStr;
use tessel_proto::calendar::{CalendarEvent, Days as Span};

const MOST_EVENTS: usize = 1000;
const MOST_TITLE: usize = 300;
const MOST_STEPS: usize = 50_000;
const MOST_STEPS_ALL: usize = 2_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Mark {
    at: i64,
    date: NaiveDate,
    whole_day: bool,
}

impl Mark {
    fn hits(&self, other: &Mark) -> bool {
        if self.whole_day || other.whole_day { self.date == other.date } else { self.at == other.at }
    }
}

#[derive(Clone, Debug)]
struct Item {
    uid: String,
    sequence: i64,
    title: String,
    start: NaiveDateTime,
    zone: Tz,
    whole_day: bool,
    lasts: i64,
    rule: Option<Box<ICalendarRecurrenceRule>>,
    also: Vec<Mark>,
    except: Vec<Mark>,
    replaces: Option<Mark>,
    cancelled: bool,
    free: bool,
    declined: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Feed {
    items: Vec<Item>,
}

fn instant(zone: Tz, wall: NaiveDateTime) -> i64 {
    if let Some(t) = zone.from_local_datetime(&wall).earliest() {
        return t.timestamp();
    }
    let hour = TimeDelta::hours(1);
    zone.from_local_datetime(&(wall - hour)).earliest().map_or_else(|| wall.and_utc().timestamp(), |t| t.timestamp() + 3600)
}

fn wall(zone: Tz, at: i64) -> NaiveDateTime {
    let utc = chrono::DateTime::from_timestamp(at, 0).unwrap_or_default().naive_utc();
    zone.from_utc_datetime(&utc).naive_local()
}

pub fn local_zone() -> Tz {
    iana_time_zone::get_timezone().ok().and_then(|n| Tz::from_str(&n).ok()).unwrap_or(Tz::UTC)
}

struct Zones {
    named: HashMap<String, Tz>,
    floating: Tz,
}

impl Zones {
    fn new(cal: &ICalendar, local: Tz) -> Self {
        let named = cal.timezones().filter_map(|z| {
            let id = text(z, &ICalendarProperty::Tzid)?;
            let zone = z.timezone().map(|(_, tz)| tz).or_else(|| alike(cal, z, local))?;
            Some((id.to_owned(), zone))
        }).collect();
        let own = cal.components.iter().filter(|c| c.component_type == ICalendarComponentType::VCalendar).find_map(|c| other(c, "X-WR-TIMEZONE")).and_then(|n| Tz::from_str(n).ok());
        Self { named, floating: own.unwrap_or(local) }
    }

    fn of(&self, entry: &ICalendarEntry) -> Option<Tz> {
        let id = entry.tz_id()?;
        self.named.get(id).copied().or_else(|| Tz::from_str(id).ok())
    }
}

fn alike(cal: &ICalendar, zone: &ICalendarComponent, local: Tz) -> Option<Tz> {
    let mut standard: Option<(NaiveDateTime, i32, u32)> = None;
    let mut daylight: Option<(NaiveDateTime, i32, u32)> = None;
    for part in zone.component_ids.iter().filter_map(|id| cal.component_by_id(*id)) {
        let offset = part.property(&ICalendarProperty::Tzoffsetto).and_then(|e| e.values.first()).and_then(|v| match v {
            ICalendarValue::PartialDateTime(d) => offset_of(d),
            _ => None,
        });
        let Some(offset) = offset else { continue };
        let from = date(part, &ICalendarProperty::Dtstart).and_then(PartialDateTime::to_date_time).map(|d| d.date_time)?;
        let month = match part.property(&ICalendarProperty::Rrule).and_then(|e| e.values.first()) {
            Some(ICalendarValue::RecurrenceRule(r)) => r.bymonth.first().map_or(from.month(), |m| u32::from(m.month())),
            _ => from.month(),
        };
        let slot = if part.component_type == ICalendarComponentType::Daylight { &mut daylight } else { &mut standard };
        if slot.is_none_or(|(at, ..)| at <= from) {
            *slot = Some((from, offset, month));
        }
    }
    let (_, plain, _) = standard?;
    let (january, july) = match daylight {
        Some((_, summer, month)) if month <= 6 => (plain, summer),
        Some((_, summer, _)) => (summer, plain),
        None => (plain, plain),
    };
    let year = chrono::Utc::now().year();
    let offset_in = |z: Tz, month: u32| {
        let day = NaiveDate::from_ymd_opt(year, month, 15).unwrap_or_default().and_time(NaiveTime::MIN);
        z.from_utc_datetime(&day).offset().fix().local_minus_utc()
    };
    let fits = |z: &Tz| offset_in(*z, 1) == january && offset_in(*z, 7) == july;
    let known = ["America/New_York", "America/Chicago", "America/Denver", "America/Los_Angeles", "Europe/London", "Europe/Berlin", "Europe/Athens", "Asia/Kolkata", "Asia/Tokyo", "Australia/Sydney"];
    std::iter::once(local)
        .chain(known.iter().filter_map(|n| Tz::from_str(n).ok()))
        .chain(chrono_tz::TZ_VARIANTS.iter().map(|z| Tz::Tz(*z)))
        .find(fits)
}

fn offset_of(d: &PartialDateTime) -> Option<i32> {
    let secs = i32::from(d.tz_hour?) * 3600 + i32::from(d.tz_minute.unwrap_or(0)) * 60;
    Some(if d.tz_minus { -secs } else { secs })
}

fn text<'a>(c: &'a ICalendarComponent, name: &ICalendarProperty) -> Option<&'a str> {
    c.property(name)?.values.first()?.as_text()
}

fn other<'a>(c: &'a ICalendarComponent, name: &str) -> Option<&'a str> {
    c.entries.iter().find(|e| matches!(&e.name, ICalendarProperty::Other(n) if n.eq_ignore_ascii_case(name)))?.values.first()?.as_text()
}

fn date<'a>(c: &'a ICalendarComponent, name: &ICalendarProperty) -> Option<&'a PartialDateTime> {
    match c.property(name)?.values.first()? {
        ICalendarValue::PartialDateTime(d) => Some(d),
        _ => None,
    }
}

fn mark(d: &PartialDateTime, zone: Tz, shown: Tz) -> Option<Mark> {
    let t = d.to_date_time()?;
    let at = match t.offset {
        Some(o) => t.date_time.and_utc().timestamp() - i64::from(o.local_minus_utc()),
        None => instant(zone, t.date_time),
    };
    let date = if t.offset.is_some() { wall(shown, at).date() } else { t.date_time.date() };
    Some(Mark { at, date, whole_day: !d.has_time() })
}

fn marks(c: &ICalendarComponent, name: &ICalendarProperty, zones: &Zones, own: Tz) -> Vec<Mark> {
    use calcard::icalendar::ICalendarPeriod::{Duration, Range};
    c.properties(name)
        .flat_map(|e| {
            let zone = zones.of(e).unwrap_or(own);
            e.values.iter().filter_map(move |v| match v {
                ICalendarValue::PartialDateTime(d) => mark(d, zone, own),
                ICalendarValue::Period(Range { start, .. } | Duration { start, .. }) => mark(start, zone, own),
                _ => None,
            })
        })
        .collect()
}

fn address(entry: &ICalendarEntry) -> Option<String> {
    let said = match entry.values.first()? {
        ICalendarValue::Uri(Uri::Location(u)) => u.as_str(),
        ICalendarValue::Text(t) => t.as_str(),
        _ => return None,
    };
    Some(calcard::icalendar::utils::strip_mailto_scheme(said).trim().to_ascii_lowercase())
}

fn declined(c: &ICalendarComponent, me: &HashSet<String>) -> bool {
    c.properties(&ICalendarProperty::Attendee).any(|a| {
        let said_no = a.params.iter().any(|p| p.name == ICalendarParameterName::Partstat && p.value == ICalendarParameterValue::Partstat(ICalendarParticipationStatus::Declined));
        said_no && address(a).is_some_and(|who| me.contains(&who))
    })
}

fn tidy(title: &str) -> String {
    let flat = title.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(MOST_TITLE) {
        Some((cut, _)) => format!("{}…", &flat[..cut]),
        None if flat.is_empty() => "Untitled".into(),
        None => flat,
    }
}

fn item(c: &ICalendarComponent, zones: &Zones, me: &HashSet<String>) -> Option<Item> {
    let replaces_entry = c.property(&ICalendarProperty::RecurrenceId);
    let start_entry = c.property(&ICalendarProperty::Dtstart).or(replaces_entry)?;
    let Some(ICalendarValue::PartialDateTime(from)) = start_entry.values.first() else { return None };
    let told = from.to_date_time()?;
    let whole_day = !from.has_time();
    let zone = match told.offset {
        Some(o) if o.local_minus_utc() == 0 => Tz::UTC,
        Some(o) => Tz::Fixed(o),
        None => zones.of(start_entry).unwrap_or(zones.floating),
    };
    let start = told.date_time;
    let began = instant(zone, start);
    let lasts = if let Some(end) = c.property(&ICalendarProperty::Dtend) {
        let Some(ICalendarValue::PartialDateTime(to)) = end.values.first() else { return None };
        if whole_day { (to.to_date_time()?.date_time.date() - start.date()).num_seconds() } else { mark(to, zones.of(end).unwrap_or(zone), zone)?.at - began }
    } else if let Some(ICalendarValue::Duration(d)) = c.property(&ICalendarProperty::Duration).and_then(|e| e.values.first()) {
        d.as_seconds()
    } else if whole_day {
        86_400
    } else {
        0
    };
    let replaces = replaces_entry.and_then(|e| match e.values.first() {
        Some(ICalendarValue::PartialDateTime(d)) => mark(d, zones.of(e).unwrap_or(zone), zone),
        _ => None,
    });
    let rule = c.property(&ICalendarProperty::Rrule).and_then(|e| e.values.first()).and_then(|v| match v {
        ICalendarValue::RecurrenceRule(r) => Some(r.clone()),
        _ => None,
    });
    Some(Item {
        uid: c.uid().unwrap_or_default().to_owned(),
        sequence: c.property(&ICalendarProperty::Sequence).and_then(|e| e.values.first()).and_then(|v| match v {
            ICalendarValue::Integer(n) => Some(*n),
            _ => None,
        }).unwrap_or(0),
        title: tidy(text(c, &ICalendarProperty::Summary).unwrap_or_default()),
        start,
        zone,
        whole_day,
        lasts: lasts.max(0),
        rule: rule.filter(|_| replaces.is_none()),
        also: marks(c, &ICalendarProperty::Rdate, zones, zone),
        except: marks(c, &ICalendarProperty::Exdate, zones, zone),
        replaces,
        cancelled: c.status() == Some(&ICalendarStatus::Cancelled),
        free: c.transparency() == Some(&ICalendarTransparency::Transparent) || other(c, "X-MICROSOFT-CDO-BUSYSTATUS").is_some_and(|s| s.eq_ignore_ascii_case("FREE") || s.eq_ignore_ascii_case("WORKINGELSEWHERE")),
        declined: declined(c, me),
    })
}

fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| s.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn owners(link: &str) -> HashSet<String> {
    let path = link.split(['?', '#']).next().unwrap_or_default();
    path.split('/').map(unescape).filter(|p| is_address(p)).map(|p| p.to_ascii_lowercase()).collect()
}

fn is_address(s: &str) -> bool {
    s.split_once('@').is_some_and(|(who, host)| !who.is_empty() && host.contains('.') && !s.contains(char::is_whitespace))
}

impl Feed {
    pub fn read(bytes: &[u8], owners: &HashSet<String>, local: Tz) -> Option<Self> {
        let said = String::from_utf8_lossy(bytes);
        let mut parser = Parser::new(&said);
        let mut feed = Feed::default();
        let mut found = false;
        loop {
            match parser.entry() {
                Entry::ICalendar(cal) => {
                    if cal.components.first().is_none_or(|c| c.component_type != ICalendarComponentType::VCalendar) {
                        continue;
                    }
                    found = true;
                    let zones = Zones::new(&cal, local);
                    let mut me = owners.clone();
                    me.extend(cal.components.iter().filter_map(|c| other(c, "X-WR-CALNAME")).map(|n| n.trim().to_ascii_lowercase()).filter(|n| is_address(n)));
                    feed.items.extend(cal.components.iter().filter(|c| c.component_type == ICalendarComponentType::VEvent).filter_map(|c| item(c, &zones, &me)));
                }
                Entry::Eof => break,
                _ => {}
            }
        }
        found.then(|| feed.settled())
    }

    fn settled(mut self) -> Self {
        let mut newest: HashMap<(String, Option<Mark>), i64> = HashMap::new();
        for i in self.items.iter().filter(|i| !i.uid.is_empty()) {
            let n = newest.entry((i.uid.clone(), i.replaces)).or_insert(i.sequence);
            *n = (*n).max(i.sequence);
        }
        self.items.retain(|i| i.uid.is_empty() || newest.get(&(i.uid.clone(), i.replaces)) == Some(&i.sequence));
        self
    }

    pub fn between(&self, from: i64, to: i64) -> Vec<CalendarEvent> {
        let mut moved: HashMap<&str, Vec<Mark>> = HashMap::new();
        for i in &self.items {
            if let Some(m) = i.replaces {
                moved.entry(i.uid.as_str()).or_default().push(m);
            }
        }
        let mut steps = MOST_STEPS_ALL;
        let mut out = Vec::new();
        for i in self.items.iter().filter(|i| !i.cancelled) {
            let elsewhere = if i.replaces.is_none() && !i.uid.is_empty() { moved.get(i.uid.as_str()).map_or(&[][..], Vec::as_slice) } else { &[] };
            for m in i.starts(from, to, &mut steps) {
                if !i.except.iter().chain(elsewhere).any(|x| x.hits(&m)) {
                    out.push(i.event(m));
                }
            }
        }
        out.sort_by(|a, b| (a.start_ms, a.end_ms, &a.title).cmp(&(b.start_ms, b.end_ms, &b.title)));
        out.dedup();
        out.truncate(MOST_EVENTS);
        out
    }
}

impl Item {
    fn mark_at(&self, wall: NaiveDateTime) -> Mark {
        let at = if self.whole_day { wall.and_utc().timestamp() } else { instant(self.zone, wall) };
        Mark { at, date: wall.date(), whole_day: self.whole_day }
    }

    fn starts(&self, from: i64, to: i64, steps: &mut usize) -> Vec<Mark> {
        let near = |m: &Mark| m.at < to && (m.at + self.lasts > from || m.at >= from);
        let first = self.mark_at(self.start);
        let mut all: Vec<Mark> = std::iter::once(first).chain(self.also.iter().map(|m| if self.whole_day { self.mark_at(m.date.and_time(NaiveTime::MIN)) } else { *m })).collect();
        if let Some(rule) = &self.rule {
            all.extend(self.repeats(rule, from, to, steps));
        }
        all.retain(near);
        all.sort_by_key(|m| m.at);
        all.dedup_by_key(|m| m.at);
        all
    }

    fn repeats(&self, rule: &ICalendarRecurrenceRule, from: i64, to: i64, steps: &mut usize) -> Vec<Mark> {
        let shown = if self.whole_day { Tz::UTC } else { self.zone };
        let edge = wall(shown, to);
        let until = rule.until.as_ref().and_then(PartialDateTime::to_date_time).map(|u| match u.offset {
            Some(o) if !self.whole_day => wall(shown, u.date_time.and_utc().timestamp() - i64::from(o.local_minus_utc())),
            _ if rule.until.as_ref().is_some_and(|d| !d.has_time()) => u.date_time.date().and_time(NaiveTime::from_hms_opt(23, 59, 59).unwrap_or_default()),
            _ => u.date_time,
        });
        let last = until.map_or(edge, |u| u.min(edge));
        if last < self.start || (until.is_some() && last + TimeDelta::seconds(self.lasts) + TimeDelta::days(1) < wall(shown, from)) {
            return Vec::new();
        }
        let mut rule = rule.clone();
        rule.until = Some(partial(last, true));
        let most = MOST_STEPS.min(*steps);
        let often = matches!(rule.freq, ICalendarFrequency::Hourly | ICalendarFrequency::Minutely | ICalendarFrequency::Secondly);
        let entry = |name, value| ICalendarEntry { name, params: Vec::new(), values: vec![value] };
        let one = ICalendar {
            components: vec![ICalendarComponent {
                component_type: ICalendarComponentType::VEvent,
                entries: vec![
                    entry(ICalendarProperty::Dtstart, ICalendarValue::PartialDateTime(Box::new(partial(self.start, true)))),
                    entry(ICalendarProperty::Rrule, ICalendarValue::RecurrenceRule(Box::new(rule))),
                ],
                component_ids: Vec::new(),
            }],
        };
        let expanded = one.expand_dates(Tz::Floating, most);
        *steps = steps.saturating_sub(expanded.events.len());
        if often && expanded.events.len() >= most {
            return Vec::new();
        }
        expanded.events.iter().map(|e| self.mark_at(e.start.naive_local())).collect()
    }

    fn event(&self, m: Mark) -> CalendarEvent {
        let days = self.whole_day.then(|| {
            let extra = (self.lasts.max(86_400) - 1) / 86_400;
            let last = m.date.checked_add_days(Days::new(extra as u64)).unwrap_or(m.date);
            Span { first: m.date.to_string(), last: last.to_string() }
        });
        let ms = |s: i64| s.max(0) as u64 * 1000;
        CalendarEvent { title: self.title.clone(), start_ms: ms(m.at), end_ms: ms(m.at + self.lasts), days, free: self.free, declined: self.declined }
    }
}

fn partial(at: NaiveDateTime, time: bool) -> PartialDateTime {
    let part = |n: u32| time.then_some(n as u8);
    PartialDateTime {
        year: u16::try_from(at.year()).ok(),
        month: Some(at.month() as u8),
        day: Some(at.day() as u8),
        hour: part(at.hour()),
        minute: part(at.minute()),
        second: part(at.second()),
        tz_hour: None,
        tz_minute: None,
        tz_minus: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zone(name: &str) -> Tz {
        Tz::from_str(name).unwrap()
    }

    fn at(zone_name: &str, when: &str) -> u64 {
        let wall = NaiveDateTime::parse_from_str(when, "%Y-%m-%d %H:%M").unwrap();
        instant(zone(zone_name), wall) as u64 * 1000
    }

    fn feed(events: &str) -> Feed {
        let said = format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nX-WR-CALNAME:sam@example.com\r\n{}\r\nEND:VCALENDAR\r\n", events.trim().replace('\n', "\r\n"));
        Feed::read(said.as_bytes(), &HashSet::new(), zone("America/New_York")).unwrap()
    }

    fn on(f: &Feed, from: &str, to: &str) -> Vec<CalendarEvent> {
        f.between(at("UTC", from) as i64 / 1000, at("UTC", to) as i64 / 1000)
    }

    fn starts(events: &[CalendarEvent]) -> Vec<u64> {
        events.iter().map(|e| e.start_ms).collect()
    }

    #[test]
    fn folded_lines_and_escaped_text_read_as_written() {
        let f = feed("BEGIN:VEVENT\nUID:a\nDTSTART:20261221T150000Z\nDTEND:20261221T153000Z\nSUMMARY:Plan\\, review\\; ship \\\\ and a title that is\n  folded here\\nand here\nEND:VEVENT");
        let e = on(&f, "2026-12-21 00:00", "2026-12-22 00:00");
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].title, "Plan, review; ship \\ and a title that is folded here and here");
        assert_eq!((e[0].start_ms, e[0].end_ms), (at("UTC", "2026-12-21 15:00"), at("UTC", "2026-12-21 15:30")));
        assert!(e[0].is_meeting());
    }

    #[test]
    fn times_are_read_in_the_zone_they_name() {
        let f = feed(
            "BEGIN:VTIMEZONE\nTZID:Office\nBEGIN:STANDARD\nDTSTART:16011028T030000\nTZOFFSETFROM:+0200\nTZOFFSETTO:+0100\nRRULE:FREQ=YEARLY;BYDAY=-1SU;BYMONTH=10\nEND:STANDARD\nBEGIN:DAYLIGHT\nDTSTART:16010325T020000\nTZOFFSETFROM:+0100\nTZOFFSETTO:+0200\nRRULE:FREQ=YEARLY;BYDAY=-1SU;BYMONTH=3\nEND:DAYLIGHT\nEND:VTIMEZONE\n\
BEGIN:VEVENT\nUID:iana\nSUMMARY:iana\nDTSTART;TZID=America/Los_Angeles:20260701T090000\nDURATION:PT45M\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:win\nSUMMARY:windows\nDTSTART;TZID=Tokyo Standard Time:20260701T090000\nDTEND;TZID=Tokyo Standard Time:20260701T100000\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:own\nSUMMARY:own\nDTSTART;TZID=Office:20260701T090000\nDTEND;TZID=Office:20260701T100000\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:float\nSUMMARY:floating\nDTSTART:20260701T090000\nDTEND:20260701T100000\nEND:VEVENT",
        );
        let e = on(&f, "2026-06-30 00:00", "2026-07-03 00:00");
        let find = |t: &str| e.iter().find(|x| x.title == t).unwrap();
        assert_eq!(find("iana").start_ms, at("America/Los_Angeles", "2026-07-01 09:00"));
        assert_eq!(find("iana").end_ms, at("America/Los_Angeles", "2026-07-01 09:45"));
        assert_eq!(find("windows").start_ms, at("Asia/Tokyo", "2026-07-01 09:00"));
        assert_eq!(find("own").start_ms, at("Europe/Berlin", "2026-07-01 09:00"));
        assert_eq!(find("floating").start_ms, at("America/New_York", "2026-07-01 09:00"));
    }

    #[test]
    fn all_day_events_keep_their_days_and_are_never_meetings() {
        let f = feed("BEGIN:VEVENT\nUID:a\nSUMMARY:Trip\nDTSTART;VALUE=DATE:20261220\nDTEND;VALUE=DATE:20261223\nEND:VEVENT\nBEGIN:VEVENT\nUID:b\nSUMMARY:Birthday\nDTSTART;VALUE=DATE:20001221\nRRULE:FREQ=YEARLY\nEND:VEVENT");
        let e = on(&f, "2026-12-21 00:00", "2026-12-22 00:00");
        assert_eq!(e.iter().map(|x| (x.title.as_str(), x.days.clone().unwrap())).collect::<Vec<_>>(), vec![
            ("Trip", Span { first: "2026-12-20".into(), last: "2026-12-22".into() }),
            ("Birthday", Span { first: "2026-12-21".into(), last: "2026-12-21".into() }),
        ]);
        assert!(e.iter().all(|x| !x.is_meeting() && !x.on_now(at("UTC", "2026-12-21 12:00"))));
    }

    #[test]
    fn a_weekly_event_keeps_its_wall_time_across_a_clock_change() {
        let f = feed("BEGIN:VEVENT\nUID:a\nSUMMARY:Standup\nDTSTART;TZID=Europe/Berlin:20260302T093000\nDTEND;TZID=Europe/Berlin:20260302T100000\nRRULE:FREQ=WEEKLY;BYDAY=MO,WE\nEND:VEVENT");
        let e = on(&f, "2026-03-25 00:00", "2026-03-31 00:00");
        assert_eq!(starts(&e), [at("UTC", "2026-03-25 08:30"), at("UTC", "2026-03-30 07:30")]);
        assert!(e.iter().all(|x| x.end_ms - x.start_ms == 30 * 60_000));
    }

    #[test]
    fn taken_out_moved_and_cancelled_instances_are_respected() {
        let f = feed(
            "BEGIN:VEVENT\nUID:a\nSEQUENCE:0\nSUMMARY:Daily\nDTSTART;TZID=America/New_York:20261214T100000\nDTEND;TZID=America/New_York:20261214T103000\nRRULE:FREQ=DAILY\nEXDATE;TZID=America/New_York:20261222T100000,20261223T100000\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:a\nSEQUENCE:3\nSUMMARY:Daily\\, later\nRECURRENCE-ID:20261221T150000Z\nDTSTART;TZID=America/New_York:20261221T160000\nDTEND;TZID=America/New_York:20261221T163000\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:a\nSEQUENCE:1\nSTATUS:CANCELLED\nSUMMARY:Daily\nRECURRENCE-ID;TZID=America/New_York:20261224T100000\nDTSTART;TZID=America/New_York:20261224T100000\nDTEND;TZID=America/New_York:20261224T103000\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:b\nSUMMARY:Other\nDTSTART;TZID=America/New_York:20261221T100000\nDTEND;TZID=America/New_York:20261221T103000\nRRULE:FREQ=DAILY;COUNT=2\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:c\nSUMMARY:Called off\nSTATUS:CANCELLED\nDTSTART:20261221T120000Z\nDTEND:20261221T130000Z\nEND:VEVENT",
        );
        let e = on(&f, "2026-12-21 00:00", "2026-12-26 00:00");
        let ny = |t: &str| at("America/New_York", t);
        assert_eq!(e.iter().map(|x| (x.title.as_str(), x.start_ms)).collect::<Vec<_>>(), vec![
            ("Other", ny("2026-12-21 10:00")),
            ("Daily, later", ny("2026-12-21 16:00")),
            ("Other", ny("2026-12-22 10:00")),
            ("Daily", ny("2026-12-25 10:00")),
        ]);
    }

    #[test]
    fn a_rule_ends_on_its_last_day_in_the_events_own_zone() {
        let f = feed(
            "BEGIN:VEVENT\nUID:a\nSUMMARY:east\nDTSTART;TZID=Asia/Tokyo:20261201T090000\nDTEND;TZID=Asia/Tokyo:20261201T100000\nRRULE:FREQ=DAILY;UNTIL=20261222T000000Z\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:b\nSUMMARY:west\nDTSTART;TZID=America/Los_Angeles:20261201T200000\nDTEND;TZID=America/Los_Angeles:20261201T210000\nRRULE:FREQ=DAILY;UNTIL=20261222T040000Z\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:c\nSUMMARY:done\nDTSTART;TZID=America/Los_Angeles:20200101T200000\nRRULE:FREQ=DAILY;UNTIL=20200201\nEND:VEVENT",
        );
        let e = on(&f, "2026-12-20 00:00", "2026-12-28 00:00");
        let last = |t: &str| e.iter().filter(|x| x.title == t).map(|x| x.start_ms).max();
        assert_eq!(last("east"), Some(at("Asia/Tokyo", "2026-12-22 09:00")));
        assert_eq!(last("west"), Some(at("America/Los_Angeles", "2026-12-21 20:00")));
        assert_eq!(last("done"), None);
    }

    #[test]
    fn only_busy_events_you_said_yes_to_are_meetings() {
        let one = |uid: &str, more: &str| format!("BEGIN:VEVENT\nUID:{uid}\nSUMMARY:{uid}\nDTSTART:20261221T150000Z\nDTEND:20261221T160000Z\n{more}\nEND:VEVENT");
        let f = feed(&[
            one("busy", "TRANSP:OPAQUE"),
            one("free", "TRANSP:TRANSPARENT"),
            one("outlook free", "X-MICROSOFT-CDO-BUSYSTATUS:FREE"),
            one("mine no", "ATTENDEE;PARTSTAT=DECLINED;CN=Sam:mailto:Sam@example.com"),
            one("their no", "ATTENDEE;PARTSTAT=DECLINED:mailto:kim@example.com\nATTENDEE;PARTSTAT=ACCEPTED:mailto:sam@example.com"),
        ].join("\n"));
        let e = on(&f, "2026-12-21 00:00", "2026-12-22 00:00");
        let mut meetings: Vec<&str> = e.iter().filter(|x| x.is_meeting()).map(|x| x.title.as_str()).collect();
        meetings.sort_unstable();
        assert_eq!(meetings, ["busy", "their no"]);
        assert!(e.iter().any(|x| x.title == "mine no" && x.declined));
        assert_eq!(owners("https://calendar.example.com/ical/Sam%40example.com/private-1/basic.ics"), HashSet::from(["sam@example.com".to_owned()]));
    }

    #[test]
    fn a_time_the_clocks_skip_still_has_an_instant() {
        let f = feed("BEGIN:VEVENT\nUID:a\nSUMMARY:Night\nDTSTART;TZID=America/New_York:20260306T023000\nDTEND;TZID=America/New_York:20260306T030000\nRRULE:FREQ=DAILY;COUNT=4\nEND:VEVENT");
        let e = on(&f, "2026-03-08 00:00", "2026-03-09 00:00");
        assert_eq!(starts(&e), [at("UTC", "2026-03-08 07:30")]);
    }

    #[test]
    fn what_is_not_a_calendar_is_refused_and_a_broken_event_costs_only_itself() {
        let read = |s: &str| Feed::read(s.as_bytes(), &HashSet::new(), Tz::UTC);
        assert!(read("<!doctype html><title>Sign in</title>").is_none());
        assert!(read("").is_none());
        assert!(read("BEGIN:VCALENDAR\nEND:VCALENDAR\n").is_some());
        let f = feed("garbage\n;;::\nBEGIN:VEVENT\nUID:a\nSUMMARY:No start\nEND:VEVENT\nBEGIN:VEVENT\nUID:b\nSUMMARY:Bad rule\nDTSTART:20261221T150000Z\nRRULE:FREQ=SOMETIMES\nEND:VEVENT\nBEGIN:VEVENT\nUID:c\nSUMMARY:Every second\nDTSTART:19700101T000000Z\nRRULE:FREQ=SECONDLY\nEND:VEVENT\nBEGIN:VEVENT\nUID:d\nSUMMARY:Good\nDTSTART:20261221T160000Z\nDTEND:20261221T170000Z\nEND:VEVENT");
        let e = on(&f, "2026-12-21 00:00", "2026-12-22 00:00");
        assert_eq!(e.iter().map(|x| x.title.as_str()).collect::<Vec<_>>(), ["Bad rule", "Good"]);
    }
}
