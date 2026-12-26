use super::face::{Mood, face};
use super::frame::{Mark, mark};
use super::stage::Focus;
use super::*;
use gpui_kit::component::Icon;
use gpui_kit::component::tooltip::Tooltip;
use std::collections::HashSet;
use tessel_proto::item::ItemBody;
use tessel_proto::slack::{self, ON_SCREEN, Said};
use tessel_proto::task::{Task, TaskState};
use tessel_proto::{Item, Request, Response, RunState};

pub(crate) const NAME: &str = tessel_proto::MAIN_AGENT;
const STARTS: [&str; 3] = ["What needs me today?", "Build a new app", "Set up a team for work that repeats"];
const LISTED: usize = 6;
const QUOTED: (usize, usize) = (4, 320);
pub(crate) const PLUS_OUT: f32 = -7.5;
const LOADED: usize = 80;
const STEPS_SAID: usize = 2;

#[derive(Default)]
pub(crate) struct Talk {
    pub chats: Vec<SessionId>,
    pub fresh: bool,
    pub about: Option<String>,
    pub sent: Option<String>,
    pub back: Option<String>,
    pub hint: String,
    pub all: bool,
    pub open: HashSet<String>,
}

enum Part<'a> {
    Told(String),
    You { id: &'a Item, said: Said, about: Option<String>, files: &'a [String] },
    Says(&'a Item, &'a str),
    Did(String, Vec<(String, String)>),
    Drew(&'a str, &'a serde_json::Value),
    Work(Vec<&'a Task>),
}

fn own_command(cmd: &str) -> Option<&'static str> {
    let mut words = cmd.split_whitespace().skip_while(|w| !w.ends_with("tesselctl")).skip(1).filter(|w| !w.starts_with('-'));
    let what = words.next()?;
    Some(match (what, words.next().unwrap_or_default()) {
        ("task", op) => task_op(op),
        ("slack", _) => "Looked in Slack",
        ("rule" | "rules", _) => "Looked at the rules",
        ("settings", _) => "Changed a setting",
        _ => "Checked on tessel",
    })
}

fn task_op(op: &str) -> &'static str {
    match op {
        "ls" | "list" | "show" | "events" | "time" | "tree" => "Looked at the tasks",
        "add" | "new" | "create" | "split" => "Started a task",
        "change" | "tell" => "Sent a change to the task",
        "land" => "Merged the task",
        "drop" => "Dropped a task",
        "clear" => "Archived a task",
        "restore" => "Brought a task back",
        "settings" => "Changed a setting",
        "repo" => "Made a repository",
        "remember" => "Saved how you like it",
        "decide" => "Noted a decision",
        "walk" => "Asked for a test run",
        "presence" => "Checked if you're around",
        _ => "Updated a task",
    }
}

fn starts_work(tool: &str, input: &serde_json::Value) -> bool {
    let s = |k: &str| input.get(k).and_then(|v| v.as_str()).unwrap_or_default();
    (tool.ends_with("tessel_task") && s("op") == "add") || own_command(s("command")) == Some("Started a task")
}

pub(crate) fn plain(text: &str) -> String {
    let text = ON_SCREEN.iter().fold(text, |t, end| t.split(end).next().unwrap_or(t));
    let text = if text.starts_with(&format!("Your name is {NAME}. You run the software factory")) || text.starts_with("You run the software factory") { text.rsplit("\n\n").next().unwrap_or(text) } else { text };
    text.trim().to_owned()
}

fn is_thread(s: &SessionSummary) -> bool {
    s.origin.as_ref().is_some_and(|o| o.thread)
}

fn about_of(text: &str) -> Option<String> {
    let line = ON_SCREEN[1..].iter().rev().find_map(|k| text.split(&format!("{k}: ")).nth(1))?.lines().next()?;
    Some(line.rsplit_once(" (").map_or(line, |(name, _)| name).to_owned()).filter(|n| !n.is_empty())
}

impl Shell {
    pub(crate) fn is_escher(&self, session: SessionId) -> bool {
        self.talk.chats.contains(&session) || self.foreman == Some(session) && !self.model.summary(session).is_some_and(is_thread)
    }

    pub(crate) fn in_talk(&self, s: &SessionSummary) -> bool {
        is_thread(s) || self.is_escher(s.id)
    }

    pub(crate) fn talk_hint(&self) -> String {
        let place = self.escher().filter(|s| is_thread(s) && !self.is_escher(s.id) && matches!(self.stage_focus(), Focus::Talk)).and_then(|s| s.origin.as_ref()).map(|o| o.label.as_str());
        match place {
            Some(p) if p.starts_with('#') => format!("Reply in {p}"),
            Some(_) => "Reply in Slack".to_owned(),
            None => format!("Tell {NAME} what you want done"),
        }
    }

    pub(crate) fn own_chat(&self) -> Option<SessionId> {
        self.foreman.filter(|s| self.is_escher(*s))
    }

    pub(crate) fn escher_chats(&self) -> Vec<&SessionSummary> {
        let mut all: Vec<&SessionSummary> = self.model.sessions.iter().filter(|s| s.archived_ms.is_none() && self.in_talk(s)).collect();
        all.sort_by_key(|s| std::cmp::Reverse((s.updated_ms, s.created_ms)));
        all
    }

    fn escher(&self) -> Option<&SessionSummary> {
        self.foreman.and_then(|s| self.model.summary(s))
    }

    fn chatting(s: &SessionSummary) -> bool {
        matches!(s.run_state, RunState::Starting | RunState::Working)
    }

    pub(crate) fn escher_busy(&self) -> bool {
        self.talk.sent.is_some() || self.escher().is_some_and(Self::chatting)
    }

    pub(crate) fn escher_mood(&self) -> Mood {
        if self.escher_chats().iter().any(|s| crate::model::asks_you(s)) { Mood::Needs } else { Mood::Working }
    }

    fn escher_says(&self) -> String {
        let chats = self.escher_chats();
        let working: Vec<&&SessionSummary> = chats.iter().filter(|s| Self::chatting(s)).collect();
        match working.as_slice() {
            _ if chats.iter().any(|s| crate::model::asks_you(s)) => "Has a question for you".to_owned(),
            [] => "Here when you need me".to_owned(),
            [s] => s.activity.as_deref().map_or_else(|| "Thinking".to_owned(), sentence),
            many => format!("Working in {} chats", many.len()),
        }
    }

    pub(crate) fn talk_new(&mut self, about: Option<String>, cx: &mut Context<Self>) {
        self.foreman = None;
        self.talk.fresh = true;
        self.talk.sent = None;
        self.talk.about = about;
        self.stage_pick_now(Some("talk".into()));
        self.talk_focus = true;
        cx.notify();
    }

    pub(crate) fn talk_open(&mut self, session: Option<SessionId>, cx: &mut Context<Self>) {
        let session = session.or(self.foreman).or_else(|| self.last_chat(None));
        let Some(id) = session.filter(|_| self.talk.sent.is_none() || session != self.foreman) else {
            self.stage_pick_now(Some("talk".into()));
            self.talk_focus = true;
            cx.notify();
            return;
        };
        self.foreman = Some(id);
        self.talk.fresh = false;
        self.talk.sent = None;
        self.talk.about = None;
        self.stage_pick_now(Some("talk".into()));
        self.talk_focus = true;
        self.ask_chats();
        cx.notify();
    }

    fn last_chat(&self, but: Option<SessionId>) -> Option<SessionId> {
        let all = self.escher_chats();
        let mut left = all.iter().filter(|s| Some(s.id) != but);
        left.clone().find(|s| self.is_escher(s.id)).or_else(|| left.next()).map(|s| s.id)
    }

    fn talk_archive(&mut self, id: SessionId, cx: &mut Context<Self>) {
        self.archive(id, true);
        if self.foreman == Some(id) {
            self.foreman = self.last_chat(Some(id));
            self.talk.fresh = self.foreman.is_none();
        }
        cx.notify();
    }

    pub(crate) fn escher_row(&self, on: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let asks = self.escher_mood() == Mood::Needs;
        let head = theme::side_row(&p, "stage-escher", on && self.escher().is_none(), 48.)
            .aria_label(NAME)
            .items_center()
            .rounded(theme::z(theme::R_CARD))
            .gap(theme::z(10.))
            .child(face(NAME, theme::z(30.), self.escher_mood(), &p))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().set(Type::Body).font_weight(FontWeight::SEMIBOLD).text_color(p.label).child(NAME))
                    .child(div().truncate().set(Type::Subheadline).text_color(if asks { theme::needs(&p) } else { p.secondary }).child(self.escher_says())),
            )
            .child(self.side_plus("stage-escher-new", "New chat", |this, _, cx| this.talk_new(None, cx), cx))
            .on_click(cx.listener(|this, _, _, cx| this.talk_open(None, cx)))
            .test_support();
        let chats = self.escher_chats();
        let more = chats.len() > LISTED;
        let shown = if self.talk.all { chats.len() } else { LISTED };
        let rows: Vec<AnyElement> = chats.iter().take(shown).map(|s| self.chat_line(s, on && self.foreman == Some(s.id), cx)).collect();
        let more = more.then(|| {
            theme::side_row(&p, "stage-chats-more", false, 26.)
                .test_support()
                .items_center()
                .pl(theme::z(48.))
                .child(div().set(Type::Subheadline).text_color(p.secondary).child(if self.talk.all { "Show fewer" } else { "Show all" }))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.talk.all = !this.talk.all;
                    cx.notify();
                }))
        });
        v_flex()
            .w_full()
            .mb(theme::z(10.))
            .gap(theme::z(1.))
            .child(head)
            .when(!rows.is_empty(), |d| d.child(div().id("stage-chats").w_full().max_h(theme::z(27. * 9.)).overflow_x_hidden().overflow_y_scroll().child(v_flex().w_full().gap(theme::z(1.)).children(rows))))
            .children(more)
            .into_any_element()
    }

    pub(crate) fn side_plus(&self, id: &'static str, label: &'static str, on: impl Fn(&mut Shell, &mut Window, &mut Context<Shell>) + 'static, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        h_flex()
            .id(id)
            .test_support()
            .aria_label(label)
            .size(theme::z(24.))
            .mr(theme::z(PLUS_OUT))
            .flex_shrink_0()
            .justify_center()
            .rounded(theme::z(theme::by_height(24.)))
            .cursor_pointer()
            .text_color(p.secondary)
            .hover(move |d| d.bg(p.hover).text_color(p.label))
            .tooltip(move |w, cx| Tooltip::new(label).build(w, cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                on(this, window, cx);
            }))
            .child(Icon::empty().path("icons/plus.svg").size(theme::z(15.)))
            .into_any_element()
    }

    fn chat_line(&self, s: &SessionSummary, on: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let id = s.id;
        let group = SharedString::from(format!("escher-chat-{id}"));
        let state = match self.chat_mark(s) {
            Mark::Working => Some(div().size(theme::z(6.)).rounded_full().bg(theme::working(&p))),
            Mark::Needs => Some(div().size(theme::z(6.)).rounded_full().bg(theme::needs(&p))),
            _ => None,
        };
        let can = self.why_not_archive(s).is_none();
        let place = s.origin.as_ref().filter(|o| o.thread).map(|o| o.label.clone());
        let slot = h_flex()
            .relative()
            .size(theme::z(20.))
            .flex_shrink_0()
            .justify_center()
            .children(state.map(|m| m.when(can, |m| m.group_hover(group.clone(), |d| d.invisible()))))
            .when(can, |d| {
                d.child(
                    h_flex()
                        .id(SharedString::from(format!("escher-archive-{id}")))
                        .test_support()
                        .aria_label("Archive")
                        .absolute()
                        .inset_0()
                        .justify_center()
                        .rounded(theme::z(6.))
                        .text_color(p.secondary)
                        .invisible()
                        .group_hover(group.clone(), |d| d.visible())
                        .hover(move |d| d.bg(p.hover).text_color(p.label))
                        .tooltip(|w, cx| Tooltip::new("Archive").build(w, cx))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.talk_archive(id, cx);
                        }))
                        .child(Icon::empty().path("icons/archive.svg").size(theme::z(13.))),
                )
            });
        theme::side_row(&p, format!("escher-chat-{id}"), on, 26.)
            .test_support()
            .group(group)
            .relative()
            .when_some(place.clone(), |d, place| d.tooltip(move |w, cx| Tooltip::new(place.clone()).build(w, cx)))
            .items_center()
            .pl(theme::z(48.))
            .pr(theme::z(4.))
            .children(place.is_some().then(|| h_flex().absolute().left(theme::z(theme::SIDE_PAD)).top_0().h_full().w(theme::z(30.)).justify_center().child(Icon::empty().path("icons/slack.svg").size(theme::z(13.)).text_color(p.secondary))))
            .child(div().flex_1().min_w_0().truncate().set(Type::Body).text_color(if on { p.label } else { p.secondary }).child(self.by_name(&slack::title(&s.goal))))
            .child(slot)
            .on_click(cx.listener(move |this, _, _, cx| this.talk_open(Some(id), cx)))
            .into_any_element()
    }

    fn escher_hello(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        v_flex()
            .id("escher-hello")
            .test_support()
            .w_full()
            .gap(theme::z(16.))
            .items_center()
            .child(face(NAME, theme::z(56.), Mood::Working, &p))
            .child(div().set(Type::Title).text_color(p.label).child(NAME))
            .when(self.talk.about.is_none(), |d| {
                d.child(h_flex().flex_wrap().justify_center().gap(theme::z(8.)).children(STARTS.iter().enumerate().map(|(i, said)| {
                    theme::button(&p, format!("escher-start-{i}"), *said, None, theme::ButtonKind::Secondary)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.talk_input.update(cx, |s, cx| s.set_value(STARTS[i], window, cx));
                            this.talk_focus = true;
                            cx.notify();
                        }))
                        .test_support()
                })))
            })
            .into_any_element()
    }

    pub(crate) fn talk_mood(&self) -> Mood {
        if self.escher().is_some_and(crate::model::asks_you) { Mood::Needs } else { Mood::Working }
    }

    pub(crate) fn talk_title(&self) -> String {
        self.escher().map_or_else(|| "New chat".to_owned(), |s| self.by_name(&slack::title(&s.goal)))
    }

    pub(crate) fn talk_from(&self) -> Option<AnyElement> {
        let from = self.escher().filter(|s| is_thread(s))?.origin.as_ref()?;
        Some(div().id("talk-from").test_support().flex_shrink_0().set(Type::Subheadline).text_color(self.palette.get().secondary).child(from.label.clone()).into_any_element())
    }

    pub(crate) fn talk_acts(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = self.palette.get();
        let mut out = Vec::new();
        if let Some(url) = self.escher().filter(|s| is_thread(s)).and_then(|s| s.origin.as_ref()?.link.clone()) {
            out.push(theme::button(&p, "talk-slack", "Open in Slack", None, theme::ButtonKind::Ghost).on_click(move |_, _, cx| super::open_url(cx, &url)).test_support().into_any_element());
        }
        if let Some(id) = self.escher().filter(|s| self.why_not_archive(s).is_none()).map(|s| s.id) {
            out.push(theme::button(&p, "talk-archive", "Archive", None, theme::ButtonKind::Ghost).on_click(cx.listener(move |this, _, _, cx| this.talk_archive(id, cx))).test_support().into_any_element());
        }
        if self.escher().is_some() {
            out.push(theme::button(&p, "talk-new", "New chat", Some("plus"), theme::ButtonKind::Secondary).on_click(cx.listener(|this, _, _, cx| this.talk_new(None, cx))).test_support().into_any_element());
        }
        out
    }

    fn parts<'a>(&'a self, items: &'a [Item]) -> Vec<Part<'a>> {
        let mine: Vec<&Task> = self.foreman.map(|f| self.tasks.iter().filter(|t| t.filed_by == Some(f)).collect()).unwrap_or_default();
        let from = items.len().saturating_sub(LOADED);
        let shown = &items[from..];
        let starts: Vec<(usize, u64)> = shown.iter().enumerate().filter(|(_, it)| matches!(it.body, ItemBody::User { .. })).map(|(i, it)| (i, it.created_ms)).collect();
        let work = |k: usize| -> Vec<&'a Task> {
            let (since, until) = (starts[k].1, starts.get(k + 1).map_or(u64::MAX, |n| n.1));
            let here = |t: &&&Task| (since..until).contains(&t.created_ms);
            let ids: HashSet<&str> = mine.iter().filter(here).map(|t| t.id.as_str()).collect();
            let mut all: Vec<&Task> = mine.iter().filter(here).filter(|t| t.parent.as_deref().is_none_or(|g| !ids.contains(g))).copied().collect();
            all.sort_by_key(|t| (t.created_ms, t.id.clone()));
            all
        };
        let mut out: Vec<Part> = Vec::new();
        let mut turn: Option<usize> = None;
        let mut cards: Vec<&Task> = Vec::new();
        for (i, it) in shown.iter().enumerate() {
            if let ItemBody::User { text, attachments } = &it.body {
                if !cards.is_empty() {
                    out.push(Part::Work(std::mem::take(&mut cards)));
                }
                turn = starts.iter().position(|(at, _)| *at == i);
                cards = turn.map(work).unwrap_or_default();
                out.push(match super::feed::engine_told(text) {
                    Some(told) => Part::Told(told),
                    None => {
                        let said = slack::read(&plain(text));
                        Part::You { id: it, said: Said { text: self.by_name(&said.text), ..said }, about: about_of(text), files: attachments }
                    }
                });
                continue;
            }
            match &it.body {
                ItemBody::Text { text, .. } if it.parent.is_none() && !text.trim().is_empty() => out.push(Part::Says(it, text.trim())),
                ItemBody::Surface { surface, node, .. } if !node.is_null() => out.push(Part::Drew(surface, node)),
                ItemBody::Tool { tool, input, .. } if it.parent.is_none() && !tool.ends_with("tessel_ask") => {
                    if turn.is_some() && !cards.is_empty() && starts_work(tool, input) {
                        continue;
                    }
                    let step = self.step_words(tool, input);
                    match out.last_mut() {
                        Some(Part::Did(_, steps)) => {
                            if steps.last() != Some(&step) {
                                steps.push(step);
                            }
                        }
                        _ => out.push(Part::Did(it.id.to_string(), vec![step])),
                    }
                }
                _ => {}
            }
        }
        if !cards.is_empty() {
            out.push(Part::Work(cards));
        }
        out
    }

    fn step_words(&self, tool: &str, input: &serde_json::Value) -> (String, String) {
        let s = |k: &str| input.get(k).and_then(|v| v.as_str()).unwrap_or_default();
        if let Some(did) = own_command(s("command")) {
            return (did.to_owned(), String::new());
        }
        if tool.ends_with("tessel_task") {
            return (task_op(s("op")).to_owned(), String::new());
        }
        if tool.ends_with("tessel_slack") {
            return ("Looked in Slack".to_owned(), String::new());
        }
        if let Some(told) = self.handed(input) {
            return told;
        }
        let (_, verb, what, _) = super::tool_parts(tool, input);
        (verb, what)
    }

    fn talk_log(&self, items: &[Item], cx: &mut Context<Self>) -> Div {
        let p = self.palette.get();
        let t = self.transcript_opts;
        let mut log = v_flex().w_full().max_w(px(t.width)).mx_auto().px(px(t.gutter)).py(theme::z(20.)).gap(theme::z(16.));
        let live = self.escher_busy();
        let threaded = self.escher().is_some_and(is_thread);
        let parts = self.parts(items);
        let last = parts.len().saturating_sub(1);
        for (i, part) in parts.into_iter().enumerate() {
            log = match part {
                Part::Told(told) => log.child(h_flex().w_full().justify_center().set(Type::Subheadline).text_color(p.secondary).child(told)),
                Part::You { id, said, about, files } => {
                    let quoted = [("shared", "Forwarded", &said.shared), ("before", "Earlier in the thread", &said.before)];
                    log.children(quoted.into_iter().filter(|(_, _, t)| !t.is_empty()).map(|(key, name, t)| self.quoted(format!("{}-{key}", id.id), name, t, cx)).collect::<Vec<_>>()).child(self.you_said(&said, about, files))
                }
                Part::Says(it, text) => {
                    let said = gpui_kit::component::text::TextView::markdown(SharedString::from(format!("talk-{}", it.id)), self.by_name(&if threaded { slack::marks(text) } else { text.to_owned() }));
                    log.child(div().w_full().set(Type::Prose).text_color(p.label).child(said.selectable(true).style(theme::prose(&p))))
                }
                Part::Did(id, steps) => log.child(self.did_el(id, steps, live && i == last, cx)),
                Part::Drew(surface, node) => log.children(self.foreman.map(|s| self.element(surface, s, node))),
                Part::Work(tasks) => log.child(self.work_card(&tasks, cx)),
            };
        }
        log
    }

    fn quoted(&self, id: String, name: &'static str, text: &str, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let short: String = text.lines().take(QUOTED.0).collect::<Vec<_>>().join("\n").chars().take(QUOTED.1).collect();
        let (long, open) = (short.len() < text.len(), self.talk.open.contains(&id));
        let shown = if long && !open { format!("{}…", short.trim_end()) } else { text.to_owned() };
        v_flex()
            .w_full()
            .pl(theme::z(12.))
            .border_l_2()
            .border_color(p.separator)
            .gap(theme::z(4.))
            .child(div().set(Type::Subheadline).font_weight(FontWeight::MEDIUM).text_color(p.secondary).child(name))
            .children(shown.lines().map(|l| div().w_full().set(Type::Body).text_color(p.label).child(l.to_owned())))
            .when(long, |d| {
                d.child(
                    div()
                        .id(SharedString::from(format!("talk-quoted-{id}")))
                        .test_support()
                        .cursor_pointer()
                        .set(Type::Subheadline)
                        .text_color(p.secondary)
                        .hover(move |d| d.text_color(p.label))
                        .child(if open { "Show less" } else { "Show all" })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if !this.talk.open.remove(&id) {
                                this.talk.open.insert(id.clone());
                            }
                            cx.notify();
                        })),
                )
            })
            .into_any_element()
    }

    fn you_said(&self, said: &Said, about: Option<String>, files: &[String]) -> Div {
        let p = self.palette.get();
        let tag = |icon: &str, name: &str| {
            h_flex()
                .gap(theme::z(5.))
                .items_center()
                .max_w(theme::z(260.))
                .child(Icon::empty().path(format!("icons/{icon}.svg")).size(theme::z(12.)).flex_shrink_0().text_color(p.secondary))
                .child(div().min_w_0().truncate().set(Type::Subheadline).text_color(p.secondary).child(name.to_owned()))
        };
        let tags: Vec<Div> = about.iter().map(|n| tag("folder", n)).chain(files.iter().map(|f| tag(if f.to_lowercase().ends_with(".pdf") { "file-text" } else { "image" }, f))).chain(said.files.iter().map(|f| tag("file-text", f))).collect();
        v_flex()
            .w_full()
            .items_end()
            .gap(theme::z(5.))
            .children(said.who.clone().map(|who| h_flex().pr(theme::z(6.)).gap(theme::z(5.)).items_center().set(Type::Subheadline).text_color(p.secondary).child(Icon::empty().path("icons/slack.svg").size(theme::z(11.))).child(who)))
            .when(!said.text.is_empty(), |d| d.child(div().max_w(relative(0.8)).px(px(16.)).py(px(10.)).rounded(px(18.)).bg(p.fill).set(Type::Prose).text_color(p.label).child(said.text.clone())))
            .when(!tags.is_empty(), |d| d.child(h_flex().max_w(relative(0.8)).pr(theme::z(6.)).flex_wrap().justify_end().gap(theme::z(12.)).children(tags)))
    }

    fn did_el(&self, id: String, steps: Vec<(String, String)>, live: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let line = |(verb, what): &(String, String)| {
            h_flex()
                .w_full()
                .gap(theme::z(8.))
                .items_center()
                .child(div().flex_shrink_0().set(Type::Subheadline).font_weight(FontWeight::MEDIUM).text_color(p.secondary).child(verb.clone()))
                .when(!what.is_empty(), |d| d.child(div().flex_1().min_w_0().truncate().set(Type::Subheadline).text_color(p.tertiary).child(what.clone())))
        };
        if steps.len() <= STEPS_SAID {
            return v_flex().w_full().gap(theme::z(6.)).children(steps.iter().map(line)).into_any_element();
        }
        let open = self.talk.open.contains(&id);
        let head = h_flex()
            .id(SharedString::from(format!("talk-steps-{id}")))
            .test_support()
            .w_full()
            .gap(theme::z(6.))
            .items_center()
            .cursor_pointer()
            .text_color(p.secondary)
            .hover(|d| d.text_color(p.label))
            .child(Icon::empty().path(if open { "icons/chevron-down.svg" } else { "icons/chevron-right.svg" }).size(theme::z(12.)).flex_shrink_0())
            .child(div().flex_shrink_0().set(Type::Subheadline).font_weight(FontWeight::MEDIUM).font_features(theme::tabular()).child(format!("{} steps", steps.len())))
            .when(live && !open, |d| d.children(steps.last().map(|s| div().flex_1().min_w_0().child(line(s)))))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                if !this.talk.open.remove(&id) {
                    this.talk.open.insert(id.clone());
                }
                cx.notify();
            }));
        v_flex().w_full().gap(theme::z(6.)).child(head).when(open, |d| d.child(v_flex().w_full().pl(theme::z(18.)).gap(theme::z(6.)).children(steps.iter().map(line)))).into_any_element()
    }

    fn work_card(&self, tasks: &[&Task], cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let several = tasks.iter().any(|t| t.repo != tasks[0].repo);
        let rows = tasks.iter().enumerate().map(|(i, t)| {
            let agent = self.agent_of(t);
            let (word, ink) = super::stage::task_state(t, &p);
            let doing = self.run_line(t);
            let who = (super::live::busy(t.state) && !self.is_goal(t) && t.only_open().is_none()).then(|| agent.role.clone());
            let line: Vec<String> = [several.then(|| super::projects::folder_name(&t.repo)), who, Some(doing).filter(|d| !d.is_empty() && d != word && *d != t.title)].into_iter().flatten().collect();
            let id = t.id.clone();
            h_flex()
                .id(SharedString::from(format!("talk-task-{}", t.id)))
                .test_support()
                .aria_label(SharedString::from(t.title.clone()))
                .w_full()
                .min_h(theme::z(52.))
                .px(theme::z(14.))
                .py(theme::z(8.))
                .gap(theme::z(12.))
                .items_center()
                .cursor_pointer()
                .when(i > 0, |d| d.border_t_1().border_color(p.separator))
                .hover(move |d| d.bg(p.hover))
                .child(face(&agent.key, theme::z(26.), agent.mood, &p))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(theme::z(1.))
                        .child(div().truncate().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child(t.title.clone()))
                        .when(!line.is_empty(), |d| d.child(div().truncate().set(Type::Subheadline).text_color(p.secondary).child(line.join(" · ")))),
                )
                .child(h_flex().flex_shrink_0().gap(theme::z(7.)).items_center().child(self.mark_for(t)).child(div().set(Type::Subheadline).text_color(if matches!(t.state, TaskState::Ready | TaskState::Draft) { p.secondary } else { ink }).child(word)))
                .child(Icon::empty().path("icons/chevron-right.svg").size(theme::z(13.)).flex_shrink_0().text_color(p.tertiary))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.open_task(id.clone(), cx);
                }))
        });
        v_flex().w_full().rounded(theme::z(theme::R_CARD)).border_1().border_color(p.separator).bg(p.raised).overflow_hidden().children(rows).into_any_element()
    }

    pub(crate) fn talk_el(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let known = self.foreman.and_then(|s| self.items_of(s));
        let items = known.map(|i| i.to_vec()).unwrap_or_default();
        let t = self.transcript_opts;
        let drafts = self.draft_cards(cx);
        let busy = self.escher_busy();
        let asked = items.iter().any(|it| matches!(&it.body, ItemBody::Surface { node, .. } if super::surface::unanswered(node)));
        let quiet = self.escher().filter(|s| s.run_state == RunState::Stalled);
        let doing = ((busy || quiet.is_some()) && !asked).then(|| {
            let said = match quiet {
                Some(s) => format!("Nothing new for {}", ago(s.activity_since_ms.unwrap_or(s.updated_ms), now_ms())),
                None => self.escher().and_then(|s| s.activity.as_deref()).map_or_else(|| "Thinking".to_owned(), sentence),
            };
            h_flex().id("talk-doing").test_support().w_full().gap(theme::z(8.)).items_center().child(mark(Mark::Working, true, &p)).child(div().flex_1().min_w_0().truncate().set(Type::Subheadline).text_color(p.secondary).child(said))
        });
        let sent = self.talk.sent.clone().map(|text| self.you_said(&Said { text, ..Said::default() }, None, &[]));
        let blank = self.foreman.is_none() && sent.is_none();
        let log = if blank && drafts.is_none() { self.escher_hello(cx) } else { self.talk_log(&items, cx).children(sent).children(drafts).children(doing).into_any_element() };
        let field = self.talk_field(cx);
        let waiting = self.foreman.and_then(|s| self.model.open_of(s)).map(|o| o.pending.clone()).filter(|w| !w.is_empty());
        let cards = waiting.map(|w| self.prompt_cards(&w, cx));
        let at = self.tail(&format!("talk-{}", self.foreman.map(|s| s.to_string()).unwrap_or_default()), items.len() + self.tasks.iter().filter(|t| self.foreman.is_some() && t.filed_by == self.foreman).count() + usize::from(busy));
        v_flex()
            .id("talk")
            .test_support()
            .size_full()
            .min_w_0()
            .child(div().id("talk-log").flex_1().min_h_0().w_full().overflow_x_hidden().overflow_y_scroll().track_scroll(&at).child(v_flex().w_full().min_h(relative(1.)).when(blank, |d| d.justify_center()).child(log)))
            .child(div().flex_shrink_0().w_full().max_w(px(t.width)).mx_auto().px(px(t.gutter)).pt(theme::z(12.)).pb(theme::z(24.)).children(cards).child(field))
            .on_click(cx.listener(|this, _, _, cx| {
                this.talk_focus = true;
                cx.notify();
            }))
            .into_any_element()
    }

    pub(crate) fn talk_said(&self) -> Option<AnyElement> {
        let p = self.palette.get();
        let (ok, said) = self.factory_said.clone().filter(|(_, s)| !s.is_empty())?;
        Some(div().max_w(theme::z(420.)).truncate().set(Type::Subheadline).text_color(if ok { p.secondary } else { p.failed }).child(said).into_any_element())
    }

    fn about_el(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette.get();
        if !matches!(self.stage_focus(), Focus::Talk | Focus::Now) {
            return None;
        }
        if let Some(pick) = self.talk.about.as_deref() {
            let (icon, name) = match self.focus_of(Some(pick)) {
                Focus::Team(repo) => ("folder", super::projects::folder_name(repo)),
                Focus::Room(t) => ("users", t.name.clone()),
                Focus::Task(t) => ("list-checks", t.title.clone()),
                _ => return None,
            };
            return Some(self.board_chip(&p, "talk-about-clear".into(), icon, name, cx.listener(|this, _, _, cx| {
                this.talk.about = None;
                cx.notify();
            })));
        }
        let projects: Vec<(String, String)> = self.board_projects().into_iter().map(|f| (format!("{}{f}", super::agents::TEAM), super::projects::folder_name(&f))).collect();
        if projects.is_empty() || self.escher().is_some() && matches!(self.stage_focus(), Focus::Talk) {
            return None;
        }
        Some(self.select(
            super::select::Select { id: "talk-project".into(), label: "Any project".into(), options: projects, current: String::new(), width: Some(124.), height: theme::CONTROL_H, up: matches!(self.stage_focus(), Focus::Talk) },
            std::rc::Rc::new(|this: &mut Shell, value: &str, _: &mut Window, _: &mut Context<Shell>| {
                this.talk.about = Some(value.to_owned());
                this.talk_focus = true;
            }),
            cx,
        ))
    }

    pub(crate) fn talk_box(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let mut chips: Vec<AnyElement> = Vec::new();
        for (i, a) in self.board_attachments.iter().enumerate() {
            chips.push(self.board_chip(&p, format!("board-att-{i}"), if a.media_type.starts_with("image/") { "image" } else { "file-text" }, a.name.clone(), cx.listener(move |this, _, _, cx| {
                if i < this.board_attachments.len() {
                    this.board_attachments.remove(i);
                }
                cx.notify();
            })));
        }
        for (i, f) in self.board_files.iter().enumerate() {
            let name = std::path::Path::new(f).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| f.clone());
            chips.push(self.board_chip(&p, format!("board-file-{i}"), "file-text", name, cx.listener(move |this, _, _, cx| {
                if i < this.board_files.len() {
                    this.board_files.remove(i);
                }
                cx.notify();
            })));
        }
        let attach = h_flex()
            .id("talk-attach")
            .test_support()
            .aria_label("Attach")
            .size(theme::z(theme::CONTROL_H))
            .flex_shrink_0()
            .justify_center()
            .rounded(theme::z(theme::by_height(theme::CONTROL_H)))
            .cursor_pointer()
            .text_color(p.secondary)
            .hover(move |d| d.bg(p.hover).text_color(p.label))
            .tooltip(|w, cx| Tooltip::new("Attach pictures or files").build(w, cx))
            .on_click(cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.pick_files(window, cx);
            }))
            .child(Icon::empty().path("icons/paperclip.svg").size(theme::z(15.)));
        let ready = !self.talk_input.read(cx).value().trim().is_empty() || !chips.is_empty();
        let send = super::composer::submit(&p, "talk-send", "Send", ready).on_click(cx.listener(|this, _, window, cx| this.talk_send(window, cx))).test_support();
        let me = cx.entity().downgrade();
        v_flex()
            .w_full()
            .px(theme::z(8.))
            .pt(theme::z(12.))
            .pb(theme::z(8.))
            .gap(theme::z(8.))
            .rounded(theme::z(theme::R_PANEL))
            .border_1()
            .border_color(p.separator)
            .bg(p.raised)
            .shadow_sm()
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.board_attach_paths(paths.paths().to_vec(), cx)))
            .child(
                div().id("talk-input").test_support().w_full().min_h(theme::z(24.)).text_size(theme::z(15.)).line_height(theme::z(22.)).child(
                    gpui_kit::component::input::Textarea::new(&self.talk_input)
                        .appearance(false)
                        .text_size(theme::z(15.))
                        .line_height(theme::z(22.))
                        .on_paste(move |item, window, cx| me.update(cx, |this, cx| this.board_paste(item, window, cx)).unwrap_or(false)),
                ),
            )
            .when(!chips.is_empty(), |d| d.child(h_flex().w_full().flex_wrap().gap(theme::z(6.)).children(chips)))
            .child(h_flex().w_full().gap(theme::z(6.)).items_center().child(attach).children(self.about_el(cx)).child(div().flex_1()).child(send))
            .into_any_element()
    }

    fn on_screen(&self) -> String {
        let at = match self.stage_focus() {
            Focus::Talk => self.talk.about.as_deref().map(|a| self.focus_of(Some(a))),
            Focus::Now if self.talk.about.is_some() => self.talk.about.as_deref().map(|a| self.focus_of(Some(a))),
            Focus::Now => None,
            at => Some(at),
        };
        let (repo, task) = match at {
            Some(Focus::Room(t)) => return format!("\n\nThe team selected on screen: {} ({})", t.name, t.id),
            Some(Focus::Team(repo)) => (Some(repo.to_owned()), None),
            Some(Focus::Task(t)) => (Some(t.repo.clone()), Some(t)),
            _ => (None, None),
        };
        let mut out = String::new();
        if let Some(r) = repo {
            out.push_str(&format!("\n\nThe project selected on screen: {} ({r})", super::projects::folder_name(&r)));
        }
        if let Some(t) = task {
            out.push_str(&format!("\n\nThe task selected on screen: {} ({}, {:?})", t.id, t.title, t.state));
        }
        out
    }

    pub(crate) fn chat_behind(&self, t: &Task) -> Option<SessionId> {
        let goal = t.parent.as_ref().and_then(|g| self.tasks.iter().find(|x| &x.id == g));
        t.filed_by.or_else(|| goal.and_then(|g| g.filed_by)).filter(|s| self.is_escher(*s) && self.model.summary(*s).is_some_and(|s| s.archived_ms.is_none()))
    }

    pub(crate) fn ask_chats(&self) {
        self.cmd(Cmd::Ask { tag: "foreman.chats", req: Request::Foreman { repo: String::new(), text: String::new(), session: None, fresh: false, attachments: Vec::new() } });
    }

    pub(crate) fn ask_foreman(&mut self, text: String) {
        self.tell_escher(text, Vec::new());
    }

    fn tell_escher(&mut self, text: String, attachments: Vec<tessel_proto::Attachment>) {
        let (session, fresh) = match self.stage_focus() {
            Focus::Now => (None, true),
            Focus::Talk => (self.foreman, self.talk.fresh || self.foreman.is_none()),
            Focus::Task(t) => (self.chat_behind(t).or(self.own_chat()), false),
            _ => (self.own_chat(), false),
        };
        let shown = plain(&text);
        let text = format!("{text}{}", self.on_screen());
        if fresh {
            self.foreman = None;
            self.talk.fresh = true;
            self.talk.sent = Some(shown);
        } else if session.is_some() {
            self.foreman = session;
            self.talk.fresh = false;
        }
        self.cmd(Cmd::Ask { tag: "foreman", req: Request::Foreman { repo: String::new(), text, session, fresh, attachments } });
    }

    pub(crate) fn talk_send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.talk_input.read(cx).value().trim().to_owned();
        if (typed.is_empty() && self.board_attachments.is_empty() && self.board_files.is_empty()) || self.talk.sent.is_some() {
            return;
        }
        let attachments = std::mem::take(&mut self.board_attachments);
        let files = std::mem::take(&mut self.board_files);
        let mut text = typed.clone();
        if !files.is_empty() {
            let named = files.iter().map(|f| format!("`{f}`")).collect::<Vec<_>>().join(", ");
            text = format!("{text}\n\nLook at: {named}").trim().to_owned();
        }
        let refs: Vec<String> = typed.split_whitespace().filter(|w| w.starts_with('@')).filter_map(|w| self.find_task(w.trim_end_matches([',', '.', ':', ';', '?', '!']))).collect();
        if !refs.is_empty() {
            let named: Vec<String> = refs.iter().filter_map(|id| self.tasks.iter().find(|t| &t.id == id)).map(|t| format!("{} ({}, {:?})", t.id, t.title, t.state)).collect();
            text.push_str(&format!("\n\nTasks mentioned: {}", named.join("; ")));
        }
        self.tell_escher(text, attachments);
        if matches!(self.stage_focus(), Focus::Now) {
            self.stage_pick_now(Some("talk".into()));
            self.talk_focus = true;
        }
        self.talk.about = None;
        self.talk_input.update(cx, |s, cx| s.set_value("", window, cx));
        self.factory_said = None;
        cx.notify();
    }

    pub(crate) fn foreman_answer(&mut self, told: bool, result: Result<Response, String>) {
        match result {
            Ok(Response::Foreman { session, chats }) => {
                self.talk.chats = chats;
                let waiting = told && self.talk.fresh;
                if waiting {
                    self.talk.fresh = false;
                    self.talk.sent = None;
                }
                if waiting || (self.foreman.is_none() && !self.talk.fresh) {
                    self.foreman = session;
                }
                if self.factory_said.as_ref().is_some_and(|(ok, _)| !ok) {
                    self.factory_said = None;
                }
            }
            Ok(_) => {}
            Err(e) => {
                if told {
                    self.talk.back = self.talk.sent.take();
                }
                self.factory_said = Some((false, e));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{about_of, own_command, plain, starts_work};
    use serde_json::json;
    use std::prelude::v1::test;

    #[test]
    fn what_goes_along_is_a_name_not_a_path() {
        let sent = "why is this slow?\n\nThe project selected on screen: lantern (/code/lantern)";
        assert_eq!((plain(sent).as_str(), about_of(sent).as_deref()), ("why is this slow?", Some("lantern")));
        assert_eq!(about_of("fix it\n\nThe team selected on screen: On call (oncall)").as_deref(), Some("On call"));
        assert_eq!(about_of("no project"), None);
    }

    #[test]
    fn filing_work_is_told_from_reading_it() {
        assert!(starts_work("mcp__tessel__tessel_task", &json!({"op": "add", "title": "x"})));
        assert!(!starts_work("mcp__tessel__tessel_task", &json!({"op": "list"})));
        assert!(starts_work("Bash", &json!({"command": "tesselctl task add 'x'"})));
        assert_eq!(own_command("tesselctl --json task ls"), Some("Looked at the tasks"));
        assert_eq!(own_command("cargo test"), None);
    }
}
