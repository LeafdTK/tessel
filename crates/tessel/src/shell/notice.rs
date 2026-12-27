use super::*;
use gpui_kit::component::Icon;

const LEAST: Duration = Duration::from_secs(8);
const PER_CHAR: Duration = Duration::from_millis(70);
const BELOW_BAR: f32 = 61.;
const TEXT_LEAST: f32 = 220.;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Home {
    Window,
    Settings,
    Overview,
    Stage,
    Pane(String),
}

#[derive(Default)]
pub(crate) struct Notice {
    said: Option<String>,
    left: Duration,
    told: Option<String>,
    about: Option<(String, SessionId)>,
    pub(crate) task: Option<String>,
    pub(crate) layout_closed: bool,
}

const UNDO_FOR: Duration = Duration::from_secs(8);

pub(crate) struct Undo {
    said: String,
    gone: Vec<super::project::Gone>,
    open: Option<SessionId>,
    left: Duration,
    hovered: bool,
}

impl Notice {
    pub fn tick(&mut self, now_says: Option<&str>, looking: bool, passed: Duration) -> bool {
        if self.said.as_deref() != now_says {
            self.said = now_says.map(str::to_owned);
            self.left = now_says.map_or(Duration::ZERO, |s| LEAST.max(PER_CHAR * s.chars().count() as u32));
            return false;
        }
        if self.said.is_none() || !looking {
            return false;
        }
        self.left = self.left.saturating_sub(passed);
        self.left.is_zero()
    }
}

impl Shell {
    pub(crate) fn notice_tick(&mut self) {
        let active = self.window_active;
        if let Some(u) = self.undo.as_mut().filter(|u| active && !u.hovered) {
            u.left = u.left.saturating_sub(Duration::from_secs(1));
        }
        self.undo.take_if(|u| u.left.is_zero());
        let looking = self.window_active && !self.notice_hovered;
        if self.notice.tick(self.error.as_deref(), looking, Duration::from_secs(1)) {
            self.error = None;
            self.notice = Notice { layout_closed: self.notice.layout_closed, ..Default::default() };
        }
    }

    pub(crate) fn can_undo(&mut self, gone: Vec<super::project::Gone>, open: Option<SessionId>) {
        use super::project::Gone;
        let said = match gone.as_slice() {
            [] => return,
            [Gone::Task(id)] => self.tasks.iter().find(|t| &t.id == id).map(|t| t.title.clone()),
            [Gone::Chat(id)] => self.model.summary(*id).map(|s| self.by_name(&tessel_proto::slack::title(&s.goal))),
            many => Some(many.len().to_string()),
        };
        self.undo = Some(Undo { said: said.unwrap_or_default(), gone, open, left: UNDO_FOR, hovered: false });
    }

    fn undo_archive(&mut self, cx: &mut Context<Self>) {
        use super::project::Gone;
        let Some(u) = self.undo.take() else { return };
        for x in u.gone {
            match x {
                Gone::Task(id) => self.act_task(&id, tessel_proto::task::TaskAct::Restore, cx),
                Gone::Chat(id) => self.bring_back(id, u.open == Some(id)),
            }
        }
        cx.notify();
    }

    pub(crate) fn undo_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let u = self.undo.as_ref()?;
        let p = self.palette.get();
        Some(
            h_flex()
                .absolute()
                .top(theme::z(BELOW_BAR))
                .right(theme::z(16.))
                .child(
                    h_flex()
                        .id("undo-bar")
                        .test_support()
                        .aria_label(SharedString::from(format!("Archived {}", u.said)))
                        .occlude()
                        .relative()
                        .h(theme::z(36.))
                        .max_w(theme::z(360.))
                        .pl(theme::z(12.))
                        .pr(theme::z(4.))
                        .gap(theme::z(8.))
                        .items_center()
                        .rounded(theme::z(theme::R_CARD))
                        .border_1()
                        .border_color(p.separator)
                        .bg(theme::solid(p.raised))
                        .shadow_md()
                        .set(Type::Body)
                        .child(Icon::empty().path("icons/archive.svg").size(theme::z(13.)).flex_shrink_0().text_color(p.secondary))
                        .child(div().flex_shrink_0().text_color(p.secondary).child("Archived"))
                        .child(div().flex_1().min_w_0().truncate().text_color(p.label).child(u.said.clone()))
                        .child(theme::button(&p, "undo-archive", "Undo", None, theme::ButtonKind::Ghost).h(theme::z(26.)).px(theme::z(10.)).on_click(cx.listener(|this, _, _, cx| this.undo_archive(cx))).test_support())
                        .child(canvas(|b, _, _| super::browser::floating_at(b), |_, _, _, _| {}).absolute().inset_0())
                        .on_hover(cx.listener(|this, on: &bool, _, _| {
                            if let Some(u) = this.undo.as_mut() {
                                u.hovered = *on;
                            }
                        })),
                )
                .into_any_element(),
        )
    }

    pub(crate) fn say(&mut self, what: impl Into<String>) {
        let what = what.into();
        self.notice.told = Some(what.clone());
        self.error = Some(what);
    }

    pub(crate) fn failed_in(&mut self, chat: Option<SessionId>, said: String) {
        self.notice.about = chat.map(|id| (said.clone(), id));
        self.error = Some(said);
    }

    pub(crate) fn about_task(&self, said: String) -> String {
        let Some(t) = self.notice.task.as_ref().and_then(|id| self.tasks.iter().find(|t| &t.id == id)) else { return said };
        let said = of_task(&said, &t.id);
        if self.stage_pick.as_deref() == Some(t.id.as_str()) { said } else { format!("{}: {said}", t.title) }
    }

    pub(crate) fn notice_chat(&self) -> Option<String> {
        self.model.summary(self.notice_about()?).map(|s| s.goal.clone())
    }

    pub(crate) fn notice_home(&self) -> Home {
        if self.sheet.is_some() || self.flow_open() || self.wf_form.is_some() || self.teams_page.form.is_some() {
            Home::Window
        } else if self.settings_open {
            Home::Settings
        } else if self.overview {
            Home::Overview
        } else if self.ui.find(crate::ui::Kind::Panes).is_none() {
            Home::Window
        } else if self.factory_view && self.factory_on() {
            Home::Stage
        } else {
            self.notice_pane().map_or(Home::Window, Home::Pane)
        }
    }

    pub(crate) fn notice_about(&self) -> Option<SessionId> {
        self.notice.about.as_ref().filter(|(said, _)| self.error.as_ref() == Some(said)).map(|(_, id)| *id)
    }

    fn notice_at_its_chat(&self) -> bool {
        match self.notice_home() {
            Home::Pane(id) => self.views.get(&id).map(|v| v.session).or(self.model.open.as_ref().filter(|_| !self.show_new).map(|o| o.id)) == self.notice_about(),
            _ => false,
        }
    }

    pub(crate) fn notice_at(&self, home: Home, cx: &mut Context<Self>) -> Option<Div> {
        (self.notice_home() == home).then(|| self.notices(cx)).flatten().map(|n| div().w_full().flex_shrink_0().px(theme::z(super::frame::GUTTER)).py(theme::z(12.)).child(n))
    }

    pub(crate) fn notice_over(&self, cx: &mut Context<Self>) -> Option<Div> {
        (self.notice_home() == Home::Window).then(|| self.notices(cx)).flatten().map(|n| {
            h_flex().absolute().top(theme::z(BELOW_BAR)).left_0().right_0().px(theme::z(super::frame::GUTTER)).justify_center().child(
                div().relative().w_full().max_w(px(theme::COLUMN_W)).child(n).child(canvas(|b, _, _| super::browser::floating_at(b), |_, _, _, _| {}).absolute().inset_0()),
            )
        })
    }

    pub(crate) fn notices(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette.get();
        let said = self.error.clone().filter(|_| self.ui.find(crate::ui::Kind::Error).is_none());
        let failed = said != self.notice.told;
        let notice = said.map(|said| {
            let ask = said.clone();
            let chat = self.notice_chat().filter(|_| !self.notice_at_its_chat());
            let task = self.tasks.iter().find_map(|t| said.strip_prefix(&t.title)?.strip_prefix(": ").map(|rest| (t.title.clone(), rest.to_owned())));
            let (about, said) = match (chat, task) {
                (Some(chat), _) => (Some(chat), said),
                (None, Some((title, rest))) => (Some(title), rest),
                (None, None) => (None, said),
            };
            let said = spoken(&said);
            let act = failed.then(|| theme::button(&p, "notice-ask", "Ask the agent", None, theme::ButtonKind::Secondary).h(px(24.)).test_support().on_click(cx.listener(move |this, _, window, cx| this.ask_about(&ask, window, cx))).into_any_element());
            let shut = close(&p, "notice-close").on_click(cx.listener(|this, _, _, cx| this.close_notice(cx))).into_any_element();
            notice_card(&p, "notice", about, said, failed, act, shut).on_hover(cx.listener(|this, on: &bool, _, _| this.notice_hovered = *on))
        });
        let layout = self.ui_error.as_deref().filter(|_| !self.notice.layout_closed).map(|e| {
            let act = theme::button(&p, "ui-error-open", "Open ui.json", None, theme::ButtonKind::Secondary).h(px(24.)).test_support().on_click(cx.listener(|this, _, _, cx| this.open_ui_file(cx))).into_any_element();
            let shut = close(&p, "ui-error-close")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.notice.layout_closed = true;
                    cx.notify();
                }))
                .into_any_element();
            notice_card(&p, "ui-error", None, format!("The interface file has a mistake. {}", plainly(e)), true, Some(act), shut)
        });
        (notice.is_some() || layout.is_some()).then(|| v_flex().w_full().min_w_0().gap(px(6.)).children(layout).children(notice).into_any_element())
    }

    fn close_notice(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.notice_hovered = false;
        cx.notify();
    }

    fn ask_about(&mut self, said: &str, window: &mut Window, cx: &mut Context<Self>) {
        let ask = match self.notice_chat() {
            Some(chat) => format!("Tessel said, about the chat \"{chat}\": \"{said}\" Find out why and fix it."),
            None => format!("Tessel said: \"{said}\" Find out why and fix it."),
        };
        if self.factory_view && self.factory_on() {
            self.stage_pick_now(Some("talk".into()));
            self.talk_input.update(cx, |s, cx| s.set_value(ask, window, cx));
            self.talk_focus = true;
        } else if self.show_new || self.model.open.is_none() {
            self.new_append = Some(ask);
        } else {
            self.draft_append = Some(ask);
            self.focus_composer_next = true;
        }
        self.close_notice(cx);
    }
}

fn close(p: &theme::Palette, id: &'static str) -> gpui_kit::base::test_support::Observed<Stateful<Div>> {
    let wash = p.hover;
    h_flex()
        .id(id)
        .test_support()
        .aria_label("Close")
        .flex_shrink_0()
        .size(px(24.))
        .justify_center()
        .rounded(px(theme::R_TILE))
        .text_color(p.secondary)
        .cursor_pointer()
        .hover(move |d| d.bg(wash))
        .child(Icon::empty().path("icons/x.svg").size(px(13.)))
}

fn of_task(said: &str, id: &str) -> String {
    let said = match said.strip_prefix(id).and_then(|rest| rest.strip_prefix(' ')) {
        Some(rest) => rest.strip_prefix("is ").and_then(|r| r.split_once(": ")).map_or_else(|| format!("It {rest}"), |(_, why)| super::sentence(why)),
        None => super::sentence(said),
    };
    if said.ends_with(['.', '!', '?']) { said } else { format!("{said}.") }
}

pub(crate) fn spoken(said: &str) -> String {
    let mut out = String::with_capacity(said.len() + 1);
    for part in said.split_inclusive(". ") {
        let first = part.split_whitespace().next().unwrap_or_default().trim_end_matches(['.', ',', ':', ';']);
        let named = super::is_command(first) || first.contains(['.', '_']) || first.contains(|c: char| c.is_ascii_digit());
        let mut chars = part.chars();
        match chars.next() {
            Some(c) if !named && !out.ends_with("e.g. ") && !out.ends_with("i.e. ") => {
                out.extend(c.to_uppercase());
                out.push_str(chars.as_str());
            }
            _ => out.push_str(part),
        }
    }
    if out.contains(". ") && !out.contains('\n') && !out.ends_with(['.', '!', '?', ':']) {
        out.push('.');
    }
    out
}

fn plainly(mistake: &str) -> String {
    let said = mistake.split_once(": ").filter(|(at, _)| !at.contains(' ') || at.starts_with("root")).map_or(mistake, |(_, rest)| rest);
    let first = said.split_once(". ").map_or(said, |(first, _)| first);
    let (first, near) = first.split_once(" (did you mean ").map_or((first, None), |(first, near)| (first, near.strip_suffix("?)")));
    let first = format!("{}.", super::sentence(first.trim_end_matches('.')));
    near.map_or(first.clone(), |near| format!("{first} Did you mean {near}?"))
}

fn notice_card(p: &theme::Palette, id: &'static str, about: Option<String>, said: String, failed: bool, act: Option<AnyElement>, shut: AnyElement) -> gpui_kit::base::test_support::Observed<Stateful<Div>> {
    let whole = about.as_ref().map_or_else(|| said.clone(), |a| format!("{a}: {said}"));
    let text = match about {
        Some(a) => gpui::StyledText::new(format!("{a}  {said}")).with_highlights([(0..a.len(), gpui::HighlightStyle { font_weight: Some(FontWeight::SEMIBOLD), ..Default::default() })]),
        None => gpui::StyledText::new(said),
    };
    h_flex()
        .id(id)
        .test_support()
        .aria_label(SharedString::from(whole))
        .occlude()
        .w_full()
        .min_w_0()
        .items_start()
        .gap(px(10.))
        .pl(px(12.))
        .pr(px(6.))
        .py(px(6.))
        .rounded(px(theme::R_CARD))
        .border_1()
        .border_color(if failed { p.failed.opacity(0.45) } else { p.separator })
        .bg(p.raised)
        .set(Type::Callout)
        .text_color(p.label)
        .child(h_flex().h(px(24.)).flex_shrink_0().child(Icon::empty().path(if failed { "icons/circle-alert.svg" } else { "icons/info.svg" }).size(px(14.)).text_color(if failed { p.failed } else { p.secondary })))
        .child(h_flex().flex_1().min_w_0().flex_wrap().items_start().gap_x(px(10.)).gap_y(px(4.)).child(div().flex_1().min_w(px(TEXT_LEAST)).pt(px(4.)).pb(px(3.)).child(text)).children(act))
        .child(shut)
}

#[cfg(test)]
mod tests {
    use super::{Duration, Notice, of_task, plainly, spoken};

    #[test]
    fn a_refusal_reads_as_sentences() {
        assert_eq!(spoken("logo.svg can't be attached. pictures and PDFs can"), "logo.svg can't be attached. Pictures and PDFs can.");
        assert_eq!(spoken("the agent is no longer running"), "The agent is no longer running");
        assert_eq!(spoken("there's no --force here"), "There's no --force here");
        assert_eq!(spoken("git took over two minutes"), "git took over two minutes");
        assert_eq!(spoken("/tmp/shop is not a directory"), "/tmp/shop is not a directory");
        assert_eq!(spoken("pick a name, e.g. shop"), "Pick a name, e.g. shop.");
        assert_eq!(spoken(""), "");
    }

    #[test]
    fn a_layout_mistake_reads_as_a_sentence() {
        let e = crate::ui::parse(r#"{"root": {"type": "row", "children": [{"type": "pannes"}]}}"#).unwrap_err();
        assert_eq!(plainly(&e), "There is no \"pannes\" component. Did you mean \"panel\"?");
        assert_eq!(plainly("theme.size: 3 is out of range. use \"compact\""), "3 is out of range.");
    }

    #[test]
    fn a_refusal_is_said_of_the_task_not_its_id() {
        assert_eq!(of_task("tab12 is landed: it's merged already: file a new task for more", "tab12"), "It's merged already: file a new task for more.");
        assert_eq!(of_task("tab12 can't go from review to landing", "tab12"), "It can't go from review to landing.");
        assert_eq!(of_task("say what to change", "tab12"), "Say what to change.");
    }

    #[test]
    fn a_notice_stays_long_enough_to_read_and_waits_for_you_to_look() {
        let second = Duration::from_secs(1);
        let mut n = Notice::default();
        assert!(!n.tick(Some("No."), true, second), "just said");
        assert_eq!((0..7).filter(|_| n.tick(Some("No."), true, second)).count(), 0);
        assert!((0..60).all(|_| !n.tick(Some("No."), false, second)), "not while you're away");
        assert!(n.tick(Some("No."), true, second), "eight seconds of looking");
        let long = "a".repeat(300);
        assert!(!n.tick(Some(&long), true, second));
        assert_eq!((0..20).filter(|_| n.tick(Some(&long), true, second)).count(), 0, "a long one stays longer");
        assert!(!n.tick(None, true, second));
    }
}
