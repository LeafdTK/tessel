//! the command palette (⌘K): every command, session and theme, by name.
//!
//! it lists exactly what `crate::commands` lists, plus a row per session, so
//! anything reachable by clicking is reachable from here (and from scripts,
//! which run the same entries). items are built only while it is open.

use super::*;
use gpui_kit::component::Icon;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Scope {
    #[default]
    All,
    Commands,
    Sessions,
    Files,
    Look,
}

const SCOPES: [(Scope, &str); 5] = [(Scope::All, "All"), (Scope::Commands, "Commands"), (Scope::Sessions, "Chats"), (Scope::Files, "Files"), (Scope::Look, "Themes")];

pub(crate) struct PaletteState {
    pub(crate) open: bool,
    pub(crate) input: Entity<InputState>,
    scope: Scope,
    selected: usize,
    focus_pending: bool,
    focus: FocusHandle,
    /// the open session's files, for finding by name; asked for when the palette opens.
    pub(crate) files: std::rc::Rc<Vec<String>>,
    pub(crate) files_for: Option<SessionId>,
    pub(crate) said: Vec<tessel_proto::Said>,
    pub(crate) said_for: String,
    said_soon: Option<Task<()>>,
    pub(crate) go_to: Option<(SessionId, ItemId)>,
}

const SAID_AFTER: std::time::Duration = std::time::Duration::from_millis(160);
const SAID_IN_ALL: usize = 5;
const SURE: i32 = 60;

impl PaletteState {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Shell>) -> Self {
        Self {
            open: false,
            input: cx.new(|cx| InputState::new(window, cx).placeholder("Search commands, chats, files and themes")),
            scope: Scope::All,
            selected: 0,
            focus_pending: false,
            focus: cx.focus_handle(),
            files: Default::default(),
            files_for: None,
            said: Vec::new(),
            said_for: String::new(),
            said_soon: None,
            go_to: None,
        }
    }
}

/// one row: what it says, and the command it runs.
pub(crate) struct Item {
    pub(crate) title: SharedString,
    note: Option<String>,
    icon: &'static str,
    keys: Option<SharedString>,
    cmd: &'static str,
    args: Value,
    scope: Scope,
}

const LAST: i32 = 1_000;

fn starts_like(query: &str, title: &str) -> bool {
    let first = |s: &str| s.split_whitespace().next().unwrap_or_default().to_lowercase();
    first(title).starts_with(&first(query))
}

impl Item {
    fn kind(&self) -> Option<&'static str> {
        match self.cmd {
            "theme.use" | "factory.show" => None,
            "workflow.run" => Some("Workflow"),
            "session.open" if self.args.get("message").is_some() => Some("Message"),
            "session.open" => Some("Chat"),
            "files.open" => Some("File"),
            _ => Some("Command"),
        }
    }
}

impl Shell {
    pub fn open_palette(&mut self, cx: &mut Context<Self>) {
        // the open session's files: asked for each time, they change.
        if let Some(session) = self.ws_session {
            self.palette_ui.files_for = Some(session);
            self.cmd(Cmd::Ask { tag: "palette.files", req: tessel_proto::Request::FsIndex { session } });
        }
        self.palette_ui.open = true;
        self.palette_ui.focus_pending = true;
        self.palette_ui.selected = 0;
        cx.notify();
    }

    /// the query changed: the best match is selected again.
    pub(crate) fn palette_ui_reset(&mut self) {
        self.palette_ui.selected = 0;
    }

    pub fn close_palette(&mut self, cx: &mut Context<Self>) {
        self.palette_ui.open = false;
        cx.notify();
    }

    /// everything the palette can offer, before searching.
    pub(crate) fn palette_items(&self) -> Vec<Item> {
        let favorites = self.favorites();
        let starred = |s: &crate::commands::Spec| {
            let n = (s.id == "model.favorite").then(|| serde_json::from_str::<serde_json::Value>(s.preset).ok()?.get("n")?.as_u64()).flatten()?;
            favorites.get((n as usize).checked_sub(1)?).map(|f| self.model_name(&f.model))
        };
        let mut items: Vec<Item> = crate::commands::COMMANDS
            .iter()
            .enumerate()
            // themes come from their files (below), not the three bases.
            .filter(|(_, s)| s.palette && s.id != "app.palette" && s.id != "theme.set")
            .filter(|(_, s)| match s.id {
                "session.stop" => self.model.open_summary().is_some_and(|s| s.run_state.is_busy()),
                "session.archive" => !self.show_new && self.model.open_summary().is_some_and(|o| if s.preset == "{}" { o.archived_ms.is_none() && self.why_not_archive(o).is_none() } else { o.archived_ms.is_some() }),
                "session.allow" => self.model.open.as_ref().is_some_and(|o| o.pending.iter().any(|p| !p.is_question)),
                "session.fork" | "session.retry" | "session.tab" | "app.focus" | "workflow.from_chat" => !self.show_new && self.model.open_summary().is_some(),
                "model.favorite" => starred(s).is_some(),
                _ => true,
            })
            .map(|(at, s)| Item {
                title: starred(s).map_or_else(|| s.title.into(), |m| format!("Use {m}").into()),
                note: None,
                icon: s.icon,
                keys: self.ui.shortcuts.caps(at).map(Into::into),
                cmd: s.id,
                args: serde_json::from_str(s.preset).unwrap_or_else(|_| json!({})),
                scope: if s.id.starts_with("theme.") { Scope::Look } else { Scope::Commands },
            })
            .collect();
        for t in self.theme_list() {
            items.push(Item {
                title: format!("Theme: {}", t.name).into(),
                note: (!t.about.is_empty()).then(|| t.about.clone()),
                icon: "palette",
                keys: None,
                cmd: "theme.use",
                args: json!({"name": t.key}),
                scope: Scope::Look,
            });
        }
        for w in self.workflows.iter().filter(|w| w.problems.is_empty()) {
            items.push(Item {
                title: format!("Run {}", w.name).into(),
                note: w.description.clone(),
                icon: "workflow",
                keys: None,
                cmd: "workflow.run",
                args: json!({"workflow": w.id}),
                scope: Scope::Commands,
            });
        }
        if self.factory_on() {
            items.extend(self.factory_items());
        }
        // the open session first, then the ones that need you, then the rest.
        let open = self.model.open_summary().map(|s| s.id);
        let mut sessions: Vec<&SessionSummary> = self.model.sessions.iter().collect();
        sessions.sort_by_key(|s| (Some(s.id) != open, s.attention.is_none(), std::cmp::Reverse(s.updated_ms.max(s.created_ms))));
        for s in sessions.into_iter().chain(&self.model.archived) {
            let project = crate::model::project_name(s);
            items.push(Item {
                title: s.goal.clone().into(),
                note: Some(if s.archived_ms.is_some() { format!("{project} · Archived") } else { project }),
                icon: if s.archived_ms.is_some() { "archive" } else if s.worktree.is_some() { "git-branch" } else { "folder" },
                keys: None,
                cmd: "session.open",
                args: json!({"session": s.id.to_string()}),
                scope: Scope::Sessions,
            });
        }
        items
    }

    fn factory_items(&self) -> Vec<Item> {
        let item = |title: String, note: Option<String>, icon: &'static str, cmd: &'static str, args: Value| Item { title: title.into(), note, icon, keys: None, cmd, args, scope: Scope::Commands };
        let mut items = vec![
            item("Factory: Home".into(), None, "house", "factory.show", json!({"view": "now"})),
            item("Factory: All tasks".into(), None, "layout-grid", "factory.show", json!({"view": "all"})),
            item("Factory: New task".into(), None, "square-pen", "factory.show", json!({"view": "new"})),
            item(format!("Factory: Talk to {}", tessel_proto::MAIN_AGENT), None, "message-square", "factory.show", json!({"view": "talk"})),
            item("Factory: Add a team".into(), None, "users", "factory.show", json!({"view": "teams"})),
            item("Factory: Issues".into(), None, "circle-dot", "factory.show", json!({"view": "issues"})),
            item("Factory: Rules".into(), None, "book-open", "factory.show", json!({"view": "rules"})),
        ];
        items.extend(self.crews().iter().map(|t| item(format!("Team: {}", t.name), None, "users", "factory.show", json!({"view": t.id}))));
        let tasks = self.board_tasks();
        if tasks.iter().any(|t| t.state == tessel_proto::task::TaskState::Review) {
            items.push(item("Let it decide everything that waits on you".into(), None, "sparkles", "task.act", json!({"task": "all", "act": "decide"})));
        }
        if self.factory_view
            && let Some(t) = self.picked_task()
        {
            use tessel_proto::task::TaskState;
            let on = |act: &str| json!({"task": t.id, "act": act});
            if t.state == TaskState::Review {
                items.push(item("Let it decide".into(), None, "sparkles", "task.act", on("decide")));
            }
            if t.state == TaskState::Draft {
                items.push(item("Start this task".into(), None, "play", "task.act", on("start")));
            }
            if !t.state.finished() {
                items.push(item(if t.state == TaskState::Review { "Answer this task" } else { "Ask this task for changes" }.into(), None, "pencil", "task.change", json!({"task": t.id})));
                if let Some(word) = self.land_word(t) {
                    let label = match word {
                        "Merge" => "Merge this task",
                        "Merge anyway" => "Merge this task anyway",
                        _ => "Mark this task done",
                    };
                    items.push(item(label.into(), None, "check", "task.act", on("land")));
                }
            }
            if t.state == TaskState::Landed {
                items.push(item("Remove this task from the list".into(), None, "x", "task.act", on("clear")));
            }
            if !t.state.finished() {
                items.push(item("Drop this task".into(), None, "trash", "task.act", on("drop")));
            }
        }
        let p = self.palette.get();
        for t in tasks.into_iter().take(40) {
            let (word, _) = super::stage::task_state(t, &p);
            items.push(item(format!("Task: {}", t.title), Some(format!("{} · {word}", super::stage::short_id(&t.id))), "square-kanban", "factory.show", json!({"view": t.id})));
        }
        items
    }

    pub(crate) fn palette_answer(&mut self, result: Result<tessel_proto::Response, String>, cx: &mut Context<Self>) {
        if let Ok(tessel_proto::Response::Paths { paths, .. }) = result {
            self.palette_ui.files = std::rc::Rc::new(paths);
            cx.notify();
        }
    }

    pub(crate) fn palette_ask_said(&mut self, cx: &mut Context<Self>) {
        let text = self.palette_ui.input.read(cx).value().trim().to_string();
        if text.chars().count() < 3 {
            self.palette_ui.said_soon = None;
            self.palette_ui.said.clear();
            self.palette_ui.said_for.clear();
            return;
        }
        self.palette_ui.said_soon = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAID_AFTER).await;
            let _ = this.update(cx, |this, _| {
                this.palette_ui.said_for = text.clone();
                this.cmd(Cmd::Ask { tag: "palette.said", req: tessel_proto::Request::Find { text, limit: 60 } });
            });
        }));
    }

    pub(crate) fn palette_said(&mut self, result: Result<tessel_proto::Response, String>, cx: &mut Context<Self>) {
        self.palette_ui.said = match result {
            Ok(tessel_proto::Response::Found { messages }) => messages,
            _ => Vec::new(),
        };
        cx.notify();
    }

    fn said_results(&self, query: &str, all: bool) -> Vec<Item> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        if self.palette_ui.said_for.is_empty() || query.chars().count() < 3 {
            return Vec::new();
        }
        let mut chats: Vec<SessionId> = Vec::new();
        self.palette_ui
            .said
            .iter()
            .filter(|m| {
                let part = m.part.to_lowercase();
                self.palette_ui.said_for == query || words.iter().all(|w| part.contains(w.as_str()))
            })
            .filter(|m| !all || !chats.contains(&m.session) && { chats.push(m.session); true })
            .filter_map(|m| {
                let chat = self.model.summary(m.session)?;
                Some(Item {
                    title: chat.goal.clone().into(),
                    note: Some(if m.by_you { format!("You: {}", m.part) } else { m.part.clone() }),
                    icon: if chat.archived_ms.is_some() { "archive" } else { "message-square" },
                    keys: None,
                    cmd: "session.open",
                    args: json!({"session": m.session.to_string(), "message": m.item.as_str()}),
                    scope: Scope::Sessions,
                })
            })
            .take(if all { SAID_IN_ALL } else { usize::MAX })
            .collect()
    }

    pub(crate) fn go_to_said(&mut self, cx: &mut Context<Self>) {
        let Some((session, item)) = self.palette_ui.go_to.clone() else { return };
        let Some(open) = self.model.open.as_ref() else { return };
        if open.id != session {
            return;
        }
        let row = (0..open.len()).find(|r| open.row(*r).is_some_and(|(i, _)| i.id == item));
        match row {
            Some(row) => {
                self.palette_ui.go_to = None;
                self.scroller.update(cx, |s, cx| {
                    s.scroll_to_item(row, cx);
                });
                cx.notify();
            }
            None if open.has_more => self.load_earlier(session, cx),
            None => self.palette_ui.go_to = None,
        }
    }

    /// files that match, best first: by name above by path. only the winners
    /// become rows; a big repository costs a scan, not thousands of rows.
    fn file_results(&self, query: &str, limit: usize) -> Vec<(i32, Item)> {
        let mut best: Vec<(i32, &str)> = Vec::new();
        for path in self.palette_ui.files.iter() {
            let name = path.rsplit('/').next().unwrap_or(path);
            let score = if query.is_empty() {
                Some(0)
            } else {
                crate::commands::score(query, name).map(|s| s + 30).or_else(|| crate::commands::score(query, path))
            };
            if let Some(sc) = score {
                best.push((sc - path.len() as i32 / 8, path.as_str()));
            }
        }
        best.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
        best.truncate(limit);
        best.into_iter()
            .map(|(sc, path)| {
                let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
                (sc, Item {
                    title: name.to_owned().into(),
                    note: (!dir.is_empty()).then(|| dir.to_owned()),
                    icon: "file",
                    keys: None,
                    cmd: "files.open",
                    args: json!({"path": path}),
                    scope: Scope::Files,
                })
            })
            .collect()
    }

    /// what the search finds, best first.
    fn palette_results(&self, cx: &App) -> Vec<Item> {
        let query = self.palette_ui.input.read(cx).value().trim().to_string();
        let scope = self.palette_ui.scope;
        let mut found: Vec<(i32, usize, Item)> = self
            .palette_items()
            .into_iter()
            .enumerate()
            .filter(|(_, it)| scope == Scope::All || it.scope == scope)
            .filter_map(|(i, it)| {
                let s = crate::commands::score(&query, &it.title).or_else(|| it.note.as_deref().and_then(|n| crate::commands::score(&query, n)).map(|s| s - 20))?;
                let s = if it.icon == "trash" && !starts_like(&query, &it.title) { s - LAST } else if it.cmd == "task.act" { s - 10 } else { s };
                Some((s, i, it))
            })
            .collect();
        // files: in their own scope, and in All once something is typed.
        if scope == Scope::Files || (scope == Scope::All && !query.is_empty()) {
            let base = found.len() + 1_000_000;
            // a file ranks a little under a command that matches as well.
            found.extend(self.file_results(&query, 60).into_iter().enumerate().map(|(i, (sc, it))| (sc - 15, base + i, it)));
        }
        // with nothing typed the order is the natural one; otherwise by score.
        if !query.is_empty() {
            found.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        }
        if scope == Scope::Sessions || scope == Scope::All {
            let said = self.said_results(&query, scope == Scope::All);
            let near = found.iter().filter(|(s, ..)| *s >= SURE).count().min(60 - said.len().min(60));
            found.splice(near..near, said.into_iter().map(|it| (0, 0, it)));
        }
        found.into_iter().take(60).map(|(_, _, it)| it).collect()
    }

    pub(crate) fn palette_move(&mut self, by: i32, cx: &mut Context<Self>) {
        let n = self.palette_results(cx).len();
        if n > 0 {
            self.palette_ui.selected = (self.palette_ui.selected as i32 + by).rem_euclid(n as i32) as usize;
        }
        cx.notify();
    }

    pub(crate) fn palette_scope(&mut self, cx: &mut Context<Self>) {
        let i = SCOPES.iter().position(|(s, _)| *s == self.palette_ui.scope).unwrap_or(0);
        self.palette_ui.scope = SCOPES[(i + 1) % SCOPES.len()].0;
        self.palette_ui.selected = 0;
        cx.notify();
    }

    pub(crate) fn palette_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut results = self.palette_results(cx);
        let i = self.palette_ui.selected.min(results.len().saturating_sub(1));
        if results.is_empty() {
            return;
        }
        let item = results.swap_remove(i);
        self.palette_ui.open = false;
        self.palette_ui.input.update(cx, |s, cx| s.set_value("", window, cx));
        if let Err(e) = self.exec(item.cmd, &item.args, window, cx) {
            self.error = Some(e);
        }
        cx.notify();
    }

    pub(crate) fn palette_layer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette.get();
        if std::mem::take(&mut self.palette_ui.focus_pending) {
            self.palette_ui.input.update(cx, |s, cx| s.focus(window, cx));
        }
        let results = self.palette_results(cx);
        let selected = self.palette_ui.selected.min(results.len().saturating_sub(1));
        // a theme under the selection is tried on; moving off it takes it off.
        let trying = results.get(selected).filter(|it| it.cmd == "theme.use").and_then(|it| it.args.get("name")).and_then(Value::as_str).map(str::to_owned);
        if trying != self.theme_preview && (trying.is_some() || self.theme_preview_by_palette) {
            self.theme_preview_by_palette = trying.is_some();
            self.preview_theme(trying.as_deref(), window, cx);
        }
        let mut list = theme::float_list(&p).id("palette-list").test_support().max_h(px(380.)).overflow_y_scroll();
        if results.is_empty() {
            list = list.child(div().px(theme::z(10.)).py_3().set(Type::Callout).text_color(p.secondary).child("Nothing matches."));
        }
        let kinds = self.palette_ui.scope == Scope::All && !self.palette_ui.input.read(cx).value().trim().is_empty();
        for (i, it) in results.into_iter().enumerate() {
            let kind = it.kind().filter(|_| kinds);
            let (cmd, args) = (it.cmd, it.args.clone());
            let chat = (cmd == "session.open").then(|| it.args.get("session").and_then(Value::as_str)).flatten().and_then(|id| id.parse().ok()).and_then(|id| self.model.summary(SessionId(id))).filter(|s| s.archived_ms.is_none());
            let lead = chat.map_or_else(|| theme::float_icon(it.icon, p.secondary), |s| super::mark(self.chat_state(s, &p)).into_any_element());
            list = list.child(
                theme::float_item_led(&p, SharedString::from(format!("palette-{i}")), lead, it.title.clone(), it.note.as_deref(), it.keys.as_deref())
                    .when(i == selected, |d| d.bg(p.hover))
                    .children(kind.map(|k| div().flex_shrink_0().pl(theme::z(6.)).set(Type::Subheadline).text_color(p.tertiary).child(k)))
                    .test_support()
                    .aria_label(it.title)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.palette_ui.open = false;
                        if let Err(e) = this.exec(cmd, &args, window, cx) {
                            this.error = Some(e);
                        }
                    })),
            );
        }
        let mut scopes = h_flex().gap_1();
        for (s, name) in SCOPES {
            let on = s == self.palette_ui.scope;
            scopes = scopes.child(
                div()
                    .id(SharedString::from(format!("palette-scope-{name}")))
                    .px(theme::z(8.))
                    .h(theme::z(22.))
                    .flex()
                    .items_center()
                    .rounded(theme::z(6.))
                    .text_size(theme::z(12.))
                    .when(on, |d| d.bg(p.selection).text_color(p.label))
                    .when(!on, |d| d.text_color(p.tertiary).hover(|d| d.text_color(p.label)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.palette_ui.scope = s;
                        this.palette_ui.selected = 0;
                        cx.notify();
                    }))
                    .child(name),
            );
        }
        div()
            .id("palette-layer")
            .absolute()
            .inset_0()
            .occlude()
            .track_focus(&self.palette_ui.focus)
            .key_context("Palette")
            .on_action(cx.listener(|this, _: &crate::PaletteClose, _, cx| this.close_palette(cx)))
            .on_action(cx.listener(|this, _: &crate::PaletteUp, _, cx| this.palette_move(-1, cx)))
            .on_action(cx.listener(|this, _: &crate::PaletteDown, _, cx| this.palette_move(1, cx)))
            .on_action(cx.listener(|this, _: &crate::PaletteScope, _, cx| this.palette_scope(cx)))
            .on_click(cx.listener(|this, _, _, cx| this.close_palette(cx)))
            .flex()
            .items_start()
            .justify_center()
            .pt(px(72.))
            .child(
                v_flex()
                    .id("palette")
                    .test_support()
                    .aria_label("Command palette")
                    .w(px(560.))
                    .max_w(relative(0.92))
                    .h_auto()
                    .max_h(px(480.))
                    .rounded(theme::z(theme::R_FLOAT))
                    .border_1()
                    .border_color(p.separator)
                    .bg(theme::floating(&p))
                    .shadow_lg()
                    .overflow_hidden()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        h_flex()
                            .h(theme::z(44.))
                            .px(theme::z(14.))
                            .gap(theme::z(10.))
                            .child(Icon::empty().path("icons/search.svg").size(theme::z(15.)).text_color(p.tertiary))
                            .child(div().flex_1().ml(theme::z(-14.)).text_size(theme::z(14.)).child(Input::new(&self.palette_ui.input).id("palette-input").appearance(false))),
                    )
                    .child(h_flex().px(theme::z(10.)).pb(theme::z(6.)).border_b_1().border_color(p.separator).child(scopes).child(div().flex_1()).child(theme::keycaps(&p, "⇥")))
                    .child(list),
            )
    }
}
