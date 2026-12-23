use super::cards::*;
use super::*;
use crate::commands::{COMMANDS, Spec};
use gpui_kit::component::{Disableable as _, Icon};
use gpui_kit::{Keystroke, KeystrokeEvent, Subscription};
use serde_json::{Value, json};

const PAGE: &str = "shortcuts";
const REPEAT: Duration = Duration::from_millis(700);

type Group = (&'static str, &'static str, &'static [&'static str]);

const GROUPS: [Group; 7] = [
    ("shortcuts-window", "Window", &["app.", "layout."]),
    ("shortcuts-chats", "Chats", &["session.", "composer.", "workflow."]),
    ("shortcuts-models", "Models", &["model."]),
    ("shortcuts-panes", "Panes", &["pane.", "terminal.new", "files."]),
    ("shortcuts-work", "Workspace", &["workspace.", "proof.", "ship.", "browser."]),
    ("shortcuts-look", "Look", &["theme.", "terminal.look"]),
    ("shortcuts-hosts", "Agents and hosts", &["daemon.", "host."]),
];

enum Step {
    Listening(Option<(String, String)>),
    Held(String, Instant),
}

pub(crate) struct Recording {
    at: usize,
    step: Step,
    _watch: Subscription,
}

fn listed(s: &Spec) -> bool {
    s.palette && s.id != "theme.set"
}

impl Shell {
    pub(crate) fn keys_for(&self, name: &str) -> Option<SharedString> {
        crate::shortcuts::find(name).and_then(|at| self.ui.shortcuts.caps(at)).map(Into::into)
    }

    pub(crate) fn keycaps_for(&self, name: &str) -> Div {
        theme::keycaps(&self.palette.get(), &self.keys_for(name).unwrap_or_default())
    }

    pub(crate) fn run_command(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let s = &COMMANDS[at];
        self.run_key(s.id, serde_json::from_str(s.preset).unwrap_or_else(|_| json!({})), window, cx);
    }

    pub(crate) fn set_shortcut(&mut self, at: usize, keys: Option<&str>, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let refused = match keys {
            Some(k) => self.ui.shortcuts.refusal(at, k),
            None => self.ui.shortcuts.why_not_default(at),
        };
        if let Some(why) = refused {
            return Err(why);
        }
        let value = keys.filter(|k| !crate::shortcuts::is_default(at, k)).map(|k| Value::String(k.to_owned()));
        self.edit_ui(|f| Self::set_in(f, "keys", crate::shortcuts::name(at), value), window, cx);
        Ok(())
    }

    fn record_shortcut(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.listening_for(at).is_some() {
            self.recording = None;
            cx.notify();
            return;
        }
        let me = cx.entity().downgrade();
        let watch = cx.intercept_keystrokes(move |ev: &KeystrokeEvent, window, cx| {
            if me.update(cx, |this, cx| this.key_recorded(&ev.keystroke, window, cx)).unwrap_or(false) {
                cx.stop_propagation();
            }
        });
        self.recording = Some(Recording { at, step: Step::Listening(None), _watch: watch });
        self.settings_focus.focus(window, cx);
        cx.notify();
    }

    fn listening_for(&self, at: usize) -> Option<Option<&(String, String)>> {
        match self.recording.as_ref().filter(|r| r.at == at).map(|r| &r.step) {
            Some(Step::Listening(why)) => Some(why.as_ref()),
            _ => None,
        }
    }

    fn key_recorded(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.settings_open || self.settings_section != PAGE {
            self.recording = None;
            return false;
        }
        let Some(rec) = &mut self.recording else { return false };
        let keys = crate::shortcuts::written(key);
        let now = cx.background_executor().now();
        if let Step::Held(set, last) = &mut rec.step {
            if *set == keys && now.saturating_duration_since(*last) < REPEAT {
                *last = now;
                return true;
            }
            self.recording = None;
            return false;
        }
        cx.notify();
        if crate::shortcuts::only_modifiers(key) {
            return true;
        }
        if keys == "escape" {
            self.recording = None;
            return true;
        }
        let at = rec.at;
        let step = match self.set_shortcut(at, Some(&keys), window, cx) {
            Ok(()) => Step::Held(keys, now),
            Err(why) => Step::Listening(Some((crate::shortcuts::caps(&keys), why))),
        };
        if let Some(rec) = &mut self.recording {
            rec.step = step;
        }
        true
    }

    pub(crate) fn shortcuts_page(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette.get();
        let query = self.shortcut_search.read(cx).value().trim().to_lowercase();
        let mut page = v_flex().gap(theme::z(12.)).child(
            edge(&p)
                .h(theme::z(theme::CONTROL_H))
                .px(theme::z(10.))
                .flex()
                .items_center()
                .gap(theme::z(6.))
                .child(Icon::empty().path("icons/search.svg").size(theme::z(14.)).text_color(p.secondary))
                .child(div().flex_1().min_w_0().child(Input::new(&self.shortcut_search).id("shortcut-search").appearance(false).small()))
                .when(!query.is_empty(), |d| {
                    d.child(
                        div()
                            .id("shortcut-search-clear")
                            .test_support()
                            .aria_label("Clear the search")
                            .cursor_pointer()
                            .child(Icon::empty().path("icons/x.svg").size(theme::z(13.)).text_color(p.tertiary))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.shortcut_search.update(cx, |s, cx| s.set_value("", window, cx));
                                cx.notify();
                            })),
                    )
                }),
        );
        let named = |at: usize| COMMANDS[at].title.to_lowercase().contains(&query);
        let by_name = (0..COMMANDS.len()).any(|at| listed(&COMMANDS[at]) && named(at));
        let mut any = false;
        for (id, title, starts) in GROUPS {
            let mut rows: Vec<usize> = (0..COMMANDS.len())
                .filter(|at| listed(&COMMANDS[*at]) && starts.iter().any(|s| COMMANDS[*at].id.starts_with(s)))
                .filter(|at| if by_name { named(*at) } else { title.to_lowercase().contains(&query) })
                .collect();
            if rows.is_empty() {
                continue;
            }
            any = true;
            rows.sort_by_key(|at| COMMANDS[*at].keys.is_none());
            let mut body = card_body();
            for (i, at) in rows.into_iter().enumerate() {
                body = body.child(self.shortcut_row(at, i == 0, cx));
            }
            page = page.child(card(&p, id, title, vec![]).child(body));
        }
        page.when(!any, |d| d.child(empty(&p, "Nothing matches.")))
    }

    fn shortcut_row(&self, at: usize, first: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette.get();
        let name = crate::shortcuts::name(at);
        let listening = self.listening_for(at);
        let shown = self.ui.shortcuts.caps(at);
        let label = match (&listening, &shown) {
            (Some(Some((keys, _))), _) => theme::keycaps(&p, keys).into_any_element(),
            (Some(None), _) => div().set(Type::Callout).text_color(p.secondary).child("Press keys").into_any_element(),
            (None, Some(keys)) => theme::keycaps(&p, keys).into_any_element(),
            (None, None) => div().set(Type::Callout).text_color(p.tertiary).child("None").into_any_element(),
        };
        let blocked = self.ui.shortcuts.why_not_default(at);
        let clash = listening.flatten().map(|(_, why)| why.clone());
        line(&p, format!("shortcut-row-{name}"), first)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(theme::z(2.))
                    .child(div().set(Type::Body).text_color(p.label).truncate().child(COMMANDS[at].title))
                    .children(blocked.clone().filter(|_| clash.is_none() && self.ui.shortcuts.is_changed(at)).map(|why| div().set(Type::Subheadline).text_color(p.secondary).truncate().child(why)))
                    .children(clash.as_ref().map(|why| div().set(Type::Subheadline).text_color(p.failed).child(why.clone()))),
            )
            .when(self.ui.shortcuts.is_changed(at), |d| {
                d.child(
                    Button::new(SharedString::from(format!("shortcut-reset-{name}")))
                        .ghost()
                        .small()
                        .icon(Icon::empty().path("icons/rotate-ccw.svg"))
                        .tooltip(blocked.clone().unwrap_or_else(|| "Back to default".into()))
                        .disabled(blocked.is_some())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.recording = None;
                            this.run_key("keys.set", json!({ "command": name }), window, cx);
                        })),
                )
            })
            .child(
                Button::new(SharedString::from(format!("shortcut-{name}")))
                    .outline()
                    .small()
                    .w(theme::z(132.))
                    .when(clash.is_some(), |b| b.border_color(p.failed))
                    .child(label)
                    .on_click(cx.listener(move |this, _, window, cx| this.record_shortcut(at, window, cx))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn every_command_people_see_is_on_the_page_once() {
        for s in COMMANDS.iter().filter(|s| listed(s)) {
            let groups = GROUPS.iter().filter(|(_, _, starts)| starts.iter().any(|p| s.id.starts_with(p))).count();
            assert_eq!(groups, 1, "{}", s.id);
        }
    }
}
