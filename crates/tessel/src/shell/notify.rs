use super::cards::*;
use super::*;
use chrono::Timelike as _;
use gpui_kit::component::{Disableable as _, Icon, popover::Popover, switch::Switch};
use serde_json::{Value, json};
use tessel_proto::Notify;

const SOUND: &str = "Glass";
const STEP_MIN: u16 = 30;

type Event = (&'static str, &'static str, fn(&Notify) -> bool);

const EVENTS: [Event; 5] = [
    ("permission", "Needs permission", |n| n.permission),
    ("question", "Asks a question", |n| n.question),
    ("finished", "Finishes", |n| n.finished),
    ("error", "Stops with an error", |n| n.error),
    ("blocked", "Is blocked on you", |n| n.blocked),
];

fn clock(minute: u16) -> String {
    format!("{}:{:02}", minute / 60, minute % 60)
}

fn words(reason: AttentionReason, note: Option<&str>) -> Option<String> {
    let plain = match reason {
        AttentionReason::NeedsPermission => "Needs your permission",
        AttentionReason::NeedsInput => "Asked you a question",
        AttentionReason::Finished => "Finished",
        AttentionReason::Errored => "Stopped with an error",
        AttentionReason::Blocked => "Is blocked on you",
        AttentionReason::Unknown => return None,
    };
    Some(note.filter(|n| !n.trim().is_empty()).unwrap_or(plain).to_owned())
}

fn script(title: &str, what: &str, sound: bool) -> String {
    let quote = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
    let sound = if sound { format!(" sound name {}", quote(SOUND)) } else { String::new() };
    format!("display notification {} with title {}{sound}", quote(what), quote(title))
}

fn by_script(title: &str, what: &str, sound: bool) {
    let script = script(title, what, sound);
    #[cfg(target_os = "macos")]
    detached(std::process::Command::new("osascript").args(["-e", &script]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()));
    #[cfg(not(target_os = "macos"))]
    let _ = script;
}

#[derive(Clone, Copy, PartialEq)]
enum Leave {
    Given,
    Refused,
    Unavailable,
}

#[cfg(target_os = "macos")]
mod mac {
    use super::Leave;
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use std::sync::Mutex;
    use tokio::sync::oneshot;

    const ALERT_AND_SOUND: usize = 0b110;

    pub(super) fn ask_leave() -> Option<oneshot::Receiver<Leave>> {
        unsafe {
            let bundle: *mut AnyObject = msg_send![AnyClass::get(c"NSBundle")?, mainBundle];
            let id: *mut AnyObject = msg_send![bundle, bundleIdentifier];
            if id.is_null() {
                return None;
            }
            let center: *mut AnyObject = msg_send![AnyClass::get(c"UNUserNotificationCenter")?, currentNotificationCenter];
            if center.is_null() {
                return None;
            }
            let (tx, rx) = oneshot::channel();
            let tx = Mutex::new(Some(tx));
            let done = block2::RcBlock::new(move |granted: Bool, error: *mut AnyObject| {
                let leave = match (granted.as_bool(), error.is_null()) {
                    (true, _) => Leave::Given,
                    (false, true) => Leave::Refused,
                    (false, false) => Leave::Unavailable,
                };
                if let Some(tx) = tx.lock().ok().and_then(|mut t| t.take()) {
                    let _ = tx.send(leave);
                }
            });
            let _: () = msg_send![center, requestAuthorizationWithOptions: ALERT_AND_SOUND, completionHandler: &*done];
            Some(rx)
        }
    }

    pub(super) fn play() {
        let Some(class) = AnyClass::get(c"NSSound") else { return };
        let (Some(text), Ok(name)) = (AnyClass::get(c"NSString"), std::ffi::CString::new(super::SOUND)) else { return };
        unsafe {
            let name: *mut AnyObject = msg_send![text, stringWithUTF8String: name.as_ptr()];
            let sound: *mut AnyObject = msg_send![class, soundNamed: name];
            if !sound.is_null() {
                let _: Bool = msg_send![sound, play];
            }
        }
    }
}

fn banner(id: SessionId, title: &str, what: &str) -> gpui_kit::SystemNotification {
    gpui_kit::SystemNotification { tag: id.to_string().into(), title: title.to_owned().into(), body: what.to_owned().into(), actions: Vec::new() }
}

fn show(id: SessionId, title: &str, what: &str, sound: bool, cx: &mut Context<Shell>) {
    if cfg!(test) {
        cx.show_system_notification(banner(id, title, what));
        return;
    }
    if std::env::var_os("TESSEL_NO_NOTIFY").is_some() {
        return;
    }
    #[cfg(target_os = "macos")]
    if let Some(leave) = mac::ask_leave() {
        let (title, what) = (title.to_owned(), what.to_owned());
        cx.spawn(async move |_, cx| match leave.await.unwrap_or(Leave::Unavailable) {
            Leave::Given => {
                let _ = cx.update(|cx| cx.show_system_notification(banner(id, &title, &what)));
                if sound {
                    mac::play();
                }
            }
            Leave::Refused => {}
            Leave::Unavailable => by_script(&title, &what, sound),
        })
        .detach();
        return;
    }
    by_script(title, what, sound);
}

impl Shell {
    pub(crate) fn notify_settings_came(&mut self, came: Option<&Notify>) {
        let Some(came) = came else { return };
        match self.notify.as_ref().filter(|mine| mine.changed_ms > came.changed_ms) {
            Some(mine) => self.cmd(Cmd::SetSettings(json!({ "notify": mine }))),
            None => self.notify = Some(came.clone()),
        }
    }

    pub(crate) fn hear_notifications(window: &Window, cx: &mut Context<Self>) {
        let (handle, me) = (window.window_handle(), cx.weak_entity());
        cx.set_app_identity("app.tessel.desktop", "Tessel");
        cx.on_system_notification_response(move |said, cx| {
            let Ok(id) = said.tag.parse::<SessionId>() else { return };
            let _ = handle.update(cx, |_, window, cx| {
                cx.activate(true);
                window.activate_window();
                let _ = me.update(cx, |s, cx| s.open_chat(id, window, cx));
            });
        });
    }

    pub(crate) fn tell_person(&mut self, id: SessionId, goal: &str, reason: AttentionReason, note: Option<&str>, minute: u16, cx: &mut Context<Self>) {
        let chosen = self.notify.clone().unwrap_or_default();
        if !chosen.wants(reason, minute) {
            return;
        }
        let Some(what) = words(reason, note) else { return };
        show(id, goal, &what, chosen.sound, cx);
        #[cfg(test)]
        self.told.push((goal.to_owned(), what, chosen.sound));
    }

    fn set_notify(&mut self, patch: Value, window: &mut Window, cx: &mut Context<Self>) {
        self.run_key("daemon.set", json!({ "notify": patch }), window, cx);
    }

    pub(crate) fn notify_page(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette.get();
        let page = v_flex().gap(theme::z(12.));
        let Some(n) = self.daemon_settings.as_ref().and_then(|d| d.notify.clone()) else {
            return page.child(empty(&p, "Restart the daemon to use this."));
        };
        let any = n.any();
        let toggle = |id: String, on: bool, able: bool, patch: fn(bool) -> Value, cx: &mut Context<Self>| {
            Switch::new(SharedString::from(id)).checked(on).disabled(!able).on_click(cx.listener(move |this, on: &bool, window, cx| this.set_notify(patch(*on), window, cx)))
        };

        let mut events = card_body();
        for (i, (key, label, on)) in EVENTS.into_iter().enumerate() {
            events = events.child(
                line(&p, format!("notify-row-{key}"), i == 0)
                    .child(line_text(&p, label.to_owned(), String::new()))
                    .child(Switch::new(SharedString::from(format!("notify-{key}"))).checked(on(&n)).on_click(cx.listener(move |this, on: &bool, window, cx| this.set_notify(json!({ key: on }), window, cx)))),
            );
        }
        let events = card(&p, "notify-events", "When a chat", vec![]).child(events);

        let sound = card(&p, "notify-sound-card", "Sound", vec![toggle("notify-sound".into(), n.sound, any, |on| json!({ "sound": on }), cx).into_any_element()]);

        let able = any && n.quiet.on;
        let times = card_body()
            .child(line(&p, "quiet-from-row".into(), true).child(line_text(&p, "From".into(), String::new())).child(self.time_picker("quiet-from", n.quiet.from_min, able, |m| json!({ "quiet": { "from_min": m } }), cx)))
            .child(line(&p, "quiet-to-row".into(), false).child(line_text(&p, "To".into(), String::new())).child(self.time_picker("quiet-to", n.quiet.to_min, able, |m| json!({ "quiet": { "to_min": m } }), cx)));
        let quiet = card(&p, "notify-quiet", "Quiet hours", vec![toggle("quiet-on".into(), n.quiet.on, any, |on| json!({ "quiet": { "on": on } }), cx).into_any_element()]).child(times);

        page.child(events).child(sound).child(quiet)
    }

    fn time_picker(&self, id: &'static str, now: u16, able: bool, patch: fn(u16) -> Value, cx: &mut Context<Self>) -> impl IntoElement {
        let me = cx.entity().downgrade();
        let trigger = Button::new(SharedString::from(format!("{id}-open")))
            .outline()
            .small()
            .w(theme::z(96.))
            .disabled(!able)
            .child(h_flex().w_full().gap_2().child(div().flex_1().min_w_0().font_features(theme::tabular()).child(clock(now))).child(Icon::empty().path("icons/chevrons-up-down.svg").size(px(12.))));
        if !able {
            return trigger.into_any_element();
        }
        let mut times: Vec<u16> = (0..tessel_proto::notify::DAY_MIN).step_by(STEP_MIN as usize).collect();
        if let Err(at) = times.binary_search(&now) {
            times.insert(at, now);
        }
        let chosen = times.iter().position(|t| *t == now).unwrap_or(0);
        let (scroll, opened) = (self.time_scroll.clone(), self.time_scroll.clone());
        Popover::new(id)
            .rounded(theme::z(theme::R_FLOAT))
            .p_0()
            .anchor(Anchor::TopRight)
            .on_open_change(move |open, _, _| {
                if *open {
                    opened.scroll_to_top_of_item(chosen.saturating_sub(2));
                }
            })
            .trigger(trigger)
            .content(move |_, _, cx| {
                let popover = cx.entity();
                let Some(shell) = me.upgrade() else { return div().into_any_element() };
                let p = shell.read(cx).palette.get();
                let mut list = theme::float_list(&p).id(SharedString::from(format!("{id}-list"))).w(theme::z(120.)).max_h(theme::z(260.)).overflow_y_scroll().track_scroll(&scroll);
                for minute in times.iter().copied() {
                    let (me, popover) = (me.clone(), popover.clone());
                    list = list.child(theme::float_item(&p, SharedString::from(format!("{id}-{minute}")), None, clock(minute), None, minute == now).test_support().on_click(move |_, window, cx| {
                        popover.update(cx, |st, cx| st.dismiss(window, cx));
                        let _ = me.update(cx, |this, cx| this.set_notify(patch(minute), window, cx));
                    }));
                }
                list.into_any_element()
            })
            .into_any_element()
    }
}

pub(crate) fn minute_now() -> u16 {
    let now = chrono::Local::now();
    (now.hour() * 60 + now.minute()) as u16
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_notification_says_the_note_or_what_happened() {
        assert_eq!(words(AttentionReason::Finished, None).as_deref(), Some("Finished"));
        assert_eq!(words(AttentionReason::Blocked, Some("Which bucket is production?")).as_deref(), Some("Which bucket is production?"));
        assert_eq!(words(AttentionReason::Finished, Some("  ")).as_deref(), Some("Finished"));
        assert_eq!(words(AttentionReason::Unknown, Some("x")), None);
    }

    #[test]
    fn a_name_with_quotes_stays_inside_its_quotes_and_sound_is_asked_for() {
        assert_eq!(script(r#"Fix "login" \ auth"#, "Finished", false), r#"display notification "Finished" with title "Fix \"login\" \\ auth""#);
        assert!(script("a", "b", true).ends_with(r#"with title "a" sound name "Glass""#));
    }

    #[test]
    fn times_read_as_a_clock() {
        assert_eq!((clock(0), clock(8 * 60), clock(22 * 60 + 30)), ("0:00".into(), "8:00".into(), "22:30".into()));
    }
}
