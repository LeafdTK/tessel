use super::*;
use chrono::{DateTime, Days, NaiveTime, TimeZone};
use gpui_kit::component::Icon;
use tessel_proto::calendar::{Calendar, KEY};
use tessel_proto::keys::KeyInfo;
use tessel_proto::{Request, Response};

const SHOWN: usize = 6;

pub(crate) struct CalendarForm {
    pub link: Entity<InputState>,
    pub email: Entity<InputState>,
}

impl CalendarForm {
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        Self {
            link: cx.new(|cx| InputState::new(window, cx).placeholder("https://… or webcal://…").masked(true)),
            email: cx.new(|cx| InputState::new(window, cx).placeholder("Optional: you@example.com")),
        }
    }
}

#[derive(Debug, PartialEq)]
struct Row {
    when: String,
    title: String,
    until: Option<String>,
}

fn rows<Tz: TimeZone>(calendar: &Calendar, now: &DateTime<Tz>) -> Vec<Row>
where
    Tz::Offset: std::fmt::Display,
{
    let tz = now.timezone();
    let today = now.date_naive();
    let ms = |t: &DateTime<Tz>| t.timestamp_millis().max(0) as u64;
    let midnight = |ahead: u64| {
        let day = today.checked_add_days(Days::new(ahead)).unwrap_or(today);
        (0..4).find_map(|h| tz.from_local_datetime(&day.and_time(NaiveTime::from_hms_opt(h, 0, 0)?)).earliest()).map_or_else(|| ms(now), |t| ms(&t))
    };
    let clock = |at: u64| tz.timestamp_millis_opt(at as i64).earliest().map(|t| t.format("%-H:%M").to_string()).unwrap_or_default();
    let at = ms(now);
    calendar
        .left(&today.to_string(), midnight(0), midnight(1), at)
        .into_iter()
        .map(|e| Row {
            when: if e.days.is_some() { "All day".into() } else { clock(e.start_ms) },
            title: e.title.clone(),
            until: e.on_now(at).then(|| clock(e.end_ms)),
        })
        .collect()
}

fn trouble(why: &str, hosts: &[String]) -> (String, bool) {
    if why.contains("doesn't know this link") {
        return ("This link stopped working.".into(), true);
    }
    if why.contains("doesn't lead to a calendar") {
        return ("This link doesn't lead to a calendar.".into(), true);
    }
    let said = hosts.iter().fold(why.to_owned(), |said, host| match said.strip_prefix(host.as_str()) {
        Some(rest) => format!("The calendar{rest}"),
        None => said.replace(host.as_str(), "the calendar"),
    });
    (format!("{}.", said.trim_end_matches('.')), false)
}

impl Shell {
    pub(crate) fn calendar_answer(&mut self, result: Result<Response, String>) {
        self.calendar = match result {
            Ok(Response::Calendar { calendar }) => calendar,
            _ => Calendar::default(),
        };
    }

    pub(crate) fn today_el(&self) -> Option<AnyElement> {
        let p = self.palette.get();
        let all = rows(&self.calendar, &chrono::Local::now());
        if all.is_empty() {
            return None;
        }
        let more = all.len().saturating_sub(SHOWN);
        let mut list = v_flex()
            .id("now-today")
            .test_support()
            .w_full()
            .child(super::frame::band(&p, Some(h_flex().w(theme::z(22.)).flex_shrink_0().justify_center().child(super::frame::glyph(&p, "calendar"))), "Today", None));
        for (i, row) in all.into_iter().take(SHOWN).enumerate() {
            let on = row.until.is_some();
            list = list.child(
                super::frame::row(&p, format!("now-event-{i}"))
                    .child(div().w(theme::z(56.)).flex_shrink_0().set(Type::Subheadline).font_features(theme::tabular()).text_color(if on { p.label } else { p.secondary }).child(row.when))
                    .child(div().flex_1().min_w_0().set(Type::Body).when(on, |d| d.font_weight(FontWeight::MEDIUM)).text_color(p.label).truncate().child(row.title))
                    .when_some(row.until, |d, until| d.child(div().flex_shrink_0().set(Type::Subheadline).font_features(theme::tabular()).text_color(p.secondary).child(format!("Now, until {until}")))),
            );
        }
        if more > 0 {
            list = list.child(div().pl(theme::z(super::frame::GUTTER + 34.)).py(theme::z(10.)).set(Type::Subheadline).text_color(p.secondary).child(format!("{more} more")));
        }
        Some(list.into_any_element())
    }

    fn connect_calendar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let read = |e: &Entity<InputState>, cx: &Context<Self>| e.read(cx).value().trim().to_owned();
        let (link, email) = (read(&self.calendar_inputs.link, cx), read(&self.calendar_inputs.email, cx));
        if let Err(why) = tessel_proto::calendar::link(&link) {
            self.error = Some(format!("{why}."));
            cx.notify();
            return;
        }
        let hosts = tessel_proto::calendar::host(&link).into_iter().collect();
        let key = KeyInfo { name: KEY.into(), hosts, header: "authorization".into(), format: "Bearer {key}".into(), email: (!email.is_empty()).then_some(email), ..Default::default() };
        self.cmd(Cmd::Ask { tag: "keys", req: Request::KeySet { key, value: Some(link) } });
        self.close_calendar_form(window, cx);
    }

    fn close_calendar_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for input in [self.calendar_inputs.link.clone(), self.calendar_inputs.email.clone()] {
            input.update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.settings_adding = None;
        cx.notify();
    }

    fn open_calendar_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let email = self.keys.as_ref().and_then(|(keys, _)| keys.iter().find(|k| k.name == KEY)).and_then(|k| k.email.clone()).unwrap_or_default();
        self.calendar_inputs.email.update(cx, |s, cx| s.set_value(email, window, cx));
        self.calendar_inputs.link.update(cx, |s, cx| s.focus(window, cx));
        self.settings_adding = Some("calendar");
        cx.notify();
    }

    pub(crate) fn calendar_card(&self, key: Option<&KeyInfo>, cx: &mut Context<Self>) -> AnyElement {
        use super::cards::*;
        let p = self.palette.get();
        let f = &self.calendar_inputs;
        let adding = self.settings_adding == Some("calendar");
        let mut body = card_body();
        if adding {
            body = body.child(
                inset(&p, "calendar-form")
                    .child(h_flex().gap(theme::z(8.)).child(field(&p, "Private link", input(&p, &f.link, "calendar-link"))).child(field(&p, "Your email", input(&p, &f.email, "calendar-email"))))
                    .child(
                        h_flex()
                            .justify_end()
                            .gap(theme::z(8.))
                            .child(button(&p, "calendar-cancel", "Cancel", None, theme::ButtonKind::Ghost).on_click(cx.listener(|this, _, window, cx| this.close_calendar_form(window, cx))))
                            .child(button(&p, "calendar-connect", "Connect", None, theme::ButtonKind::Primary).on_click(cx.listener(|this, _, window, cx| this.connect_calendar(window, cx)))),
                    ),
            );
        }
        let trouble = key.and_then(|k| if k.stored { self.calendar.error.as_deref().map(|why| trouble(why, &k.hosts)) } else { Some(("The link is missing here.".to_owned(), true)) });
        match key {
            Some(k) => {
                body = body.child(
                    line(&p, "calendar-row".into(), true)
                        .child(row_icon(&p, "icons/calendar.svg"))
                        .child(line_text(&p, k.hosts.join(", "), k.email.clone().unwrap_or_default()))
                        .child(icon_button(&p, "calendar-rm".into(), "trash").on_click(cx.listener(|this, _, _, cx| {
                            this.cmd(Cmd::Ask { tag: "keys", req: Request::KeyRemove { name: KEY.into() } });
                            cx.notify();
                        }))),
                );
                if let Some((why, needs_link)) = &trouble {
                    body = body.child(
                        line(&p, "calendar-error".into(), false)
                            .child(Icon::empty().path("icons/circle-alert.svg").size(theme::z(16.)).text_color(if *needs_link { p.blocked } else { p.failed }))
                            .child(div().flex_1().min_w_0().set(Type::Callout).text_color(p.label).child(why.clone()))
                            .when(*needs_link && !adding, |d| {
                                d.child(button(&p, "calendar-relink", "Paste new link", None, theme::ButtonKind::Secondary).on_click(cx.listener(|this, _, window, cx| this.open_calendar_form(window, cx))))
                            }),
                    );
                }
            }
            None if !adding => body = body.child(empty(&p, "Not connected.")),
            None => {}
        }
        let act = (!adding && !trouble.is_some_and(|(_, needs_link)| needs_link)).then(|| {
            button(&p, "calendar-new", if key.is_some() { "Replace" } else { "Add" }, key.is_none().then_some("plus"), theme::ButtonKind::Secondary)
                .on_click(cx.listener(|this, _, window, cx| this.open_calendar_form(window, cx)))
                .into_any_element()
        });
        card(&p, "calendar-card", "Calendar", act.into_iter().collect()).child(body).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use tessel_proto::calendar::{CalendarEvent, Days as Span};

    #[test]
    fn a_dead_link_asks_for_a_new_one_and_nothing_repeats_the_address() {
        let hosts = ["calendar.example.com".to_owned()];
        let said = |why: &str| trouble(why, &hosts);
        assert_eq!(said("calendar.example.com doesn't know this link anymore: copy a new one from your calendar's settings"), ("This link stopped working.".to_owned(), true));
        assert_eq!(said("Couldn't reach calendar.example.com"), ("Couldn't reach the calendar.".to_owned(), false));
        assert_eq!(said("calendar.example.com took too long to answer"), ("The calendar took too long to answer.".to_owned(), false));
    }

    #[test]
    fn today_lists_what_is_left_with_the_current_one_marked() {
        let tz = chrono::FixedOffset::west_opt(5 * 3600).unwrap();
        let at = |d: u32, h: u32, m: u32| tz.with_ymd_and_hms(2026, 12, d, h, m, 0).unwrap();
        let ms = |d: u32, h: u32, m: u32| at(d, h, m).timestamp_millis() as u64;
        let event = |title: &str, start_ms: u64, end_ms: u64| CalendarEvent { title: title.into(), start_ms, end_ms, ..Default::default() };
        let calendar = Calendar {
            connected: true,
            events: vec![
                event("Breakfast", ms(21, 8, 0), ms(21, 9, 0)),
                event("Design review", ms(21, 13, 30), ms(21, 14, 15)),
                event("Late call", ms(21, 23, 30), ms(22, 0, 30)),
                event("Tomorrow", ms(22, 9, 0), ms(22, 10, 0)),
                CalendarEvent { title: "Trip".into(), days: Some(Span { first: "2026-12-21".into(), last: "2026-12-21".into() }), ..Default::default() },
            ],
            error: None,
        };
        let row = |when: &str, title: &str, until: Option<&str>| Row { when: when.into(), title: title.into(), until: until.map(Into::into) };
        assert_eq!(rows(&calendar, &at(21, 14, 0)), vec![row("All day", "Trip", None), row("13:30", "Design review", Some("14:15")), row("23:30", "Late call", None)]);
        assert!(rows(&calendar, &at(23, 9, 0)).is_empty());
        assert!(rows(&Calendar::default(), &at(21, 14, 0)).is_empty());
    }
}
