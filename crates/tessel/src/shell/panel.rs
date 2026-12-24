//! the workspace panel: what the open session has done to its folder.
//!
//! five tabs beside the transcript. changes (what differs from the base
//! branch, with the diff), files (the folder, with an editor), checks (the
//! branch, its pull request and ci), artifacts (plans and files the agent
//! produced) and info (the session itself). everything here is asked of the
//! daemon, so it works the same when the daemon is on another machine.

use super::*;
use gpui_kit::component::diff::{Diff, DiffFile, DiffMode, DiffState};
use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::component::menu::ContextMenuExt as _;
use tessel_proto::{ChangeStatus, CheckState, DirEntry, FileContent, FileDiff, GitSummary, PrStatus};
use std::collections::HashSet;
use crate::ui::Module;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Tab {
    #[default]
    Changes,
    Files,
    Checks,
    Artifacts,
    Info,
}

impl Tab {
    pub(crate) const ALL: [Tab; 5] = [Tab::Changes, Tab::Files, Tab::Checks, Tab::Artifacts, Tab::Info];

    pub(crate) fn title(self) -> &'static str {
        match self {
            Tab::Changes => "Changes",
            Tab::Files => "Files",
            Tab::Checks => "Checks",
            Tab::Artifacts => "Artifacts",
            Tab::Info => "Info",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Tab::Changes => "tab-changes",
            Tab::Files => "tab-files",
            Tab::Checks => "tab-checks",
            Tab::Artifacts => "tab-artifacts",
            Tab::Info => "tab-info",
        }
    }
}

/// a file open in the editor.
pub(crate) struct OpenFile {
    pub(crate) path: String,
    /// none when there is nothing to edit (a binary file).
    pub(crate) editor: Option<Entity<EditorState>>,
    /// the text as it is on disk, as far as we know.
    pub(crate) saved: String,
    pub(crate) dirty: bool,
    /// why it can't be edited, if it can't.
    pub(crate) note: Option<String>,
    /// what was sent to be saved and has not been confirmed yet.
    saving: Option<String>,
    _watch: Option<Subscription>,
    /// for a file that is looked at, not edited: the image, and what it is.
    pub(crate) preview: Option<(std::sync::Arc<gpui_kit::Image>, Option<String>)>,
    /// a pdf's pages, drawn here.
    pub(crate) pages: Option<Vec<std::sync::Arc<gpui_kit::RenderImage>>>,
    /// what changed, marked in the gutter.
    pub(crate) marks: Option<gpui_kit::component::input::GutterDecorationCollection>,
    /// markdown read as a document rather than edited as source.
    pub(crate) rendered: bool,
    /// saved while open, and edits thrown away: what closing it says to
    /// whoever waits on it (`tesselctl open --wait`).
    pub(crate) saved_once: bool,
    pub(crate) reverted: bool,
}

/// everything the panel shows for one session. kept per session, so going
/// away and coming back finds the same tab, the same file, and any edits.
#[derive(Default)]
pub(crate) struct Workspace {
    pub(crate) tab: Tab,
    pub(crate) git: Option<GitSummary>,
    /// the changed file whose diff is showing.
    pub(crate) selected: Option<String>,
    pub(crate) diff: Option<Entity<DiffState>>,
    /// shown in place of a diff: binary, too large, or nothing changed.
    pub(crate) diff_note: Option<String>,
    /// what a download from the tree did, said over it.
    pub(crate) files_note: Option<String>,
    pub(crate) split: bool,
    /// folders we have listed, by path from the session's folder ("" is the top).
    pub(crate) dirs: HashMap<String, Vec<DirEntry>>,
    pub(crate) expanded: HashSet<String>,
    pub(crate) file: Option<OpenFile>,
    /// a file that has arrived but has no editor yet (making one needs the window).
    incoming: Option<FileContent>,
    pub(crate) pr: Option<PrStatus>,
    pub(crate) pr_loading: bool,
    /// the agent touched the folder since we last looked.
    pub(crate) stale: bool,
}

/// one line of the file tree.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TreeRow {
    pub(crate) path: String,
    pub(crate) name: String,
    pub(crate) depth: usize,
    pub(crate) is_dir: bool,
    pub(crate) open: bool,
}

/// more rows than this and the tree stops: nobody scrolls that far, and a
/// `node_modules` opened by accident must not stall the window.
const TREE_MAX: usize = 3000;

/// a lucide icon for a file, by its name: what kind of thing it is at a glance.
pub(crate) fn file_icon(name: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    let ext = lower.rsplit_once('.').map_or("", |(_, e)| e);
    match lower.as_str() {
        "package.json" | "cargo.toml" | "go.mod" | "pyproject.toml" | "gemfile" => return "package",
        "dockerfile" | "containerfile" => return "container",
        _ => {}
    }
    if lower.starts_with("license") || lower.starts_with("licence") || lower.starts_with("copying") {
        return "scale";
    }
    if lower.starts_with("readme") {
        return "book-open";
    }
    if lower.starts_with("docker-compose") || lower.starts_with("compose.") {
        return "container";
    }
    if lower.starts_with(".env") {
        return "file-key";
    }
    if lower.ends_with(".lock") || lower.contains("-lock.") || lower.contains(".lock.") {
        return "file-lock";
    }
    match ext {
        "json" | "jsonc" | "json5" => "braces",
        "yaml" | "yml" | "toml" | "ini" | "conf" | "cfg" | "properties" | "editorconfig" => "file-cog",
        "md" | "mdx" | "txt" | "rst" | "adoc" | "pdf" => "file-text",
        "sh" | "bash" | "zsh" | "fish" | "ps1" => "file-terminal",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "ico" | "bmp" | "avif" | "heic" => "file-image",
        "csv" | "tsv" | "xlsx" | "xls" | "numbers" => "file-spreadsheet",
        "sql" | "db" | "sqlite" | "sqlite3" => "database",
        "zip" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "7z" | "rar" => "file-archive",
        "ttf" | "otf" | "woff" | "woff2" => "file-type",
        "pem" | "key" | "crt" | "p12" => "file-key",
        "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "go" | "rb" | "java" | "kt" | "swift" | "c" | "h" | "cc" | "cpp" | "hpp" | "cs" | "php" | "lua" | "zig" | "ex" | "exs" | "erl" | "hs" | "ml" | "scala" | "dart" | "vue" | "svelte" | "astro" | "html" | "css" | "scss" | "sass" | "less" | "graphql" | "proto" | "nix" | "tf" => "file-code",
        // the rest of the dotfiles: settings for some tool.
        _ if lower.starts_with('.') => "file-cog",
        _ => "file",
    }
}

impl Workspace {
    /// the tree as shown: each open folder's contents under it.
    pub(crate) fn tree(&self) -> Vec<TreeRow> {
        let mut out = Vec::new();
        self.walk("", 0, &mut out);
        out
    }

    fn walk(&self, dir: &str, depth: usize, out: &mut Vec<TreeRow>) {
        let Some(entries) = self.dirs.get(dir) else { return };
        for e in entries {
            if out.len() >= TREE_MAX {
                return;
            }
            let path = if dir.is_empty() { e.name.clone() } else { format!("{dir}/{}", e.name) };
            let open = e.is_dir && self.expanded.contains(&path);
            out.push(TreeRow { path: path.clone(), name: e.name.clone(), depth, is_dir: e.is_dir, open });
            if open {
                self.walk(&path, depth + 1, out);
            }
        }
    }
}

impl Shell {
    /// what a right click on a file or folder in the tree offers: on a dev box,
    /// to download it here; on this mac, to show it in the Finder. and its path.
    fn file_menu(&self, rel: String, is_dir: bool, cx: &mut Context<Self>) -> impl Fn(gpui_kit::component::menu::PopupMenu, &mut Window, &mut Context<gpui_kit::component::menu::PopupMenu>) -> gpui_kit::component::menu::PopupMenu + 'static {
        use gpui_kit::component::menu::PopupMenuItem;
        let me = cx.entity().downgrade();
        let remote = self.on_host();
        let cwd = self.ws_session.and_then(|s| self.model.summary(s)).map(|s| s.cwd.clone()).unwrap_or_default();
        move |menu, _, _| {
            let full = if rel.is_empty() { cwd.clone() } else { format!("{}/{}", cwd.trim_end_matches('/'), rel) };
            let menu = if remote && !is_dir {
                let (me, rel) = (me.clone(), rel.clone());
                menu.item(PopupMenuItem::new("Download").on_click(move |_, _, cx| {
                    let _ = me.update(cx, |this, cx| this.download_file(rel.clone(), cx));
                }))
            } else if !remote {
                let full = full.clone();
                menu.item(PopupMenuItem::new("Show in Finder").on_click(move |_, _, _| {
                    super::detached(std::process::Command::new("open").arg("-R").arg(&full));
                }))
            } else {
                menu
            };
            let full = full.clone();
            menu.item(PopupMenuItem::new("Copy path").on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(full.clone()))))
        }
    }

    /// a file pressed in the tree and moved far enough: a drag out of the window.
    fn file_drag_move(&mut self, rel: &str, ev: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some((from, at)) = self.file_drag_from.clone() else { return };
        if from != rel || ev.pressed_button != Some(MouseButton::Left) {
            if ev.pressed_button.is_none() {
                self.file_drag_from = None;
            }
            return;
        }
        let (dx, dy) = (f32::from(ev.position.x - at.x), f32::from(ev.position.y - at.y));
        if dx * dx + dy * dy < 36.0 {
            return;
        }
        self.file_drag_from = None;
        let Some(view) = super::view_of(window) else { return };
        let Some(session) = self.ws_session else { return };
        let cwd = self.model.summary(session).map(|s| s.cwd.clone()).unwrap_or_default();
        let name = rel.rsplit('/').next().unwrap_or(rel).to_owned();
        let what = if self.on_host() {
            // fetched from the box when it's dropped, off the main thread.
            let (cmds, rel) = (self.bridge.cmds.clone(), rel.to_owned());
            crate::drops::Outgoing::There {
                name,
                fetch: Box::new(move || {
                    let (tx, rx) = std::sync::mpsc::channel();
                    PROMISED.lock().unwrap_or_else(|e| e.into_inner()).push_back(tx);
                    cmds.send(Cmd::Ask { tag: "file.promise", req: tessel_proto::Request::FsBytes { session, path: rel.clone() } }).map_err(|_| "tessel went".to_owned())?;
                    rx.recv_timeout(std::time::Duration::from_secs(180)).map_err(|_| "it took too long".to_owned())?
                }),
            }
        } else {
            crate::drops::Outgoing::Here(std::path::PathBuf::from(format!("{}/{}", cwd.trim_end_matches('/'), rel)))
        };
        crate::drops::drag_out(view, what);
        cx.notify();
    }

    /// the box sent a file being dragged out: to whoever's waiting on it, first come first served.
    pub(crate) fn promise_answer(&mut self, result: Result<tessel_proto::Response, String>) {
        use base64::Engine as _;
        let Some(tx) = PROMISED.lock().unwrap_or_else(|e| e.into_inner()).pop_front() else { return };
        let _ = tx.send(match result {
            Ok(tessel_proto::Response::Bytes { data, .. }) => base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| e.to_string()),
            Ok(_) => Err("the host's tessel is too old to send files".into()),
            Err(e) => Err(e),
        });
    }

    /// a file on the dev box, brought here: into Downloads, then shown.
    pub(crate) fn download_file(&mut self, rel: String, cx: &mut Context<Self>) {
        let Some(session) = self.ws_session else { return };
        self.ws.files_note = Some(format!("Downloading {}…", rel.rsplit('/').next().unwrap_or(&rel)));
        self.cmd(Cmd::Ask { tag: "file.download", req: tessel_proto::Request::FsBytes { session, path: rel } });
        cx.notify();
    }

    pub(crate) fn download_answer(&mut self, result: Result<tessel_proto::Response, String>, cx: &mut Context<Self>) {
        use base64::Engine as _;
        self.ws.files_note = Some(match result {
            Ok(tessel_proto::Response::Bytes { name, data }) => match base64::engine::general_purpose::STANDARD.decode(data) {
                Ok(bytes) => {
                    let dir = std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join("Downloads")).unwrap_or_else(std::env::temp_dir);
                    let path = free_name(&dir, &name);
                    match std::fs::write(&path, bytes) {
                        Ok(()) => {
                            super::detached(std::process::Command::new("open").arg("-R").arg(&path));
                            format!("Downloaded {} to Downloads.", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(name))
                        }
                        Err(e) => format!("Couldn't save {name}: {e}."),
                    }
                }
                Err(e) => format!("It came garbled: {e}."),
            },
            Ok(_) => "The host's tessel is too old to send files. Update tessel there.".into(),
            Err(e) => format!("Couldn't download it: {e}."),
        });
        cx.notify();
    }
}

/// files being dragged out of a dev box, waiting on its bytes, in the order asked.
static PROMISED: std::sync::Mutex<std::collections::VecDeque<std::sync::mpsc::Sender<Result<Vec<u8>, String>>>> = std::sync::Mutex::new(std::collections::VecDeque::new());

/// `name` in `dir`, or "name 2", "name 3"… if it's taken.
fn free_name(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_owned(), format!(".{e}")),
        _ => (name.to_owned(), String::new()),
    };
    (2..1000).map(|n| dir.join(format!("{stem} {n}{ext}"))).find(|p| !p.exists()).unwrap_or(first)
}

/// a plan the agent wrote, or a file it created.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Artifact {
    Plan { id: String, text: String },
    File { path: String },
}

/// what the agent has produced in this session, newest first: its plans, and
/// the files it created (as opposed to edited).
pub(crate) fn artifacts(open: &Open, cwd: &str) -> Vec<Artifact> {
    let mut out: Vec<Artifact> = Vec::new();
    for row in 0..open.len() {
        let Some((item, _)) = open.row(row) else { continue };
        let ItemBody::Tool { tool, input, status, .. } = &item.body else { continue };
        match tool.as_str() {
            "ExitPlanMode" => {
                if let Some(text) = input.get("plan").and_then(|v| v.as_str()).filter(|t| !t.trim().is_empty()) {
                    out.push(Artifact::Plan { id: item.id.to_string(), text: text.to_owned() });
                }
            }
            "Write" if *status == ToolStatus::Ok => {
                let Some(path) = input.get("file_path").and_then(|v| v.as_str()) else { continue };
                // the agent keeps its own copy of each plan in its settings folder: that is the plan above, not a deliverable.
                if path.contains("/.claude/plans/") {
                    continue;
                }
                let path = relative_to(path, cwd);
                out.retain(|a| !matches!(a, Artifact::File { path: p } if *p == path));
                out.push(Artifact::File { path });
            }
            _ => {}
        }
    }
    out.reverse();
    out
}

/// a path as the session's folder sees it, when it is inside that folder.
pub(crate) fn relative_to(path: &str, cwd: &str) -> String {
    let cwd = cwd.trim_end_matches('/');
    match path.strip_prefix(cwd).and_then(|rest| rest.strip_prefix('/')) {
        Some(rest) if !rest.is_empty() => rest.to_owned(),
        _ => path.to_owned(),
    }
}

/// the editor's name for a file's language, from its extension.
fn language_of(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or_default().to_ascii_lowercase().as_str() {
        "rs" => "rust",
        "ts" | "tsx" => "typescript",
        "js" | "jsx" | "mjs" | "cjs" => "javascript",
        "py" => "python",
        "go" => "go",
        "rb" => "ruby",
        "json" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "md" | "markdown" => "markdown",
        "html" | "htm" => "html",
        "css" => "css",
        "sh" | "bash" | "zsh" => "bash",
        "sql" => "sql",
        "c" | "h" => "c",
        "cpp" | "cc" | "hpp" => "cpp",
        "swift" => "swift",
        "java" => "java",
        _ => "text",
    }
}

const TREE_ROW: f32 = 26.;

pub(crate) fn status_word(status: ChangeStatus, p: &Palette) -> (&'static str, Hsla) {
    match status {
        ChangeStatus::Added | ChangeStatus::Untracked => ("A", p.finished),
        ChangeStatus::Modified => ("M", p.secondary),
        ChangeStatus::Deleted => ("D", p.failed),
        ChangeStatus::Unknown => ("?", p.tertiary),
    }
}

pub(crate) fn status_el(status: ChangeStatus, p: &Palette) -> Div {
    let (letter, ink) = status_word(status, p);
    div().w(theme::z(12.)).flex_shrink_0().set(Type::Subheadline).font_weight(FontWeight::SEMIBOLD).text_color(ink).child(letter)
}

pub(crate) fn file_name(name: &str) -> Div {
    div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis_middle().child(name.to_owned())
}

pub(crate) fn split_path(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some((dir, name)) => (name, dir),
        None => (path, ""),
    }
}

impl Shell {
    fn open_id(&self) -> Option<SessionId> {
        self.model.open.as_ref().map(|o| o.id).filter(|_| !self.show_new)
    }

    /// make the panel describe the open session, keeping what it showed for
    /// the previous one for when you come back.
    pub(crate) fn switch_workspace(&mut self) {
        let next = self.open_id();
        if next == self.ws_session {
            return;
        }
        let current = std::mem::take(&mut self.ws);
        let tab = current.tab;
        if let Some(prev) = self.ws_session {
            self.ws_parked.insert(prev, current);
        }
        self.ws = next.and_then(|id| self.ws_parked.remove(&id)).unwrap_or_else(|| Workspace { tab, ..Workspace::default() });
        self.ws_session = next;
        self.found = None;
        if let (Some(session), Some(text)) = (next, self.find_for.clone()) {
            self.cmd(Cmd::Ask { tag: "files.find", req: tessel_proto::Request::FsSearch { session, text } });
        }
        self.refresh_workspace();
    }

    pub(crate) fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.ws.tab = tab;
        self.refresh_workspace();
        cx.notify();
    }

    /// ask the daemon for what the visible tabs show. nothing visible asks for nothing.
    pub(crate) fn refresh_workspace(&mut self) {
        self.refresh_git();
        let Some(session) = self.ws_session else { return };
        let tabs = self.visible_tabs();
        if tabs.is_empty() {
            return;
        }
        self.ws.stale = false;
        let mut asked_git = false;
        for tab in tabs {
            self.refresh_tab(session, tab, &mut asked_git);
        }
    }

    fn refresh_tab(&mut self, session: SessionId, tab: Tab, asked_git: &mut bool) {
        match tab {
            Tab::Changes => {
                // the diff follows the status (see `apply_git`): asked for now,
                // the file it's for may have gone, and the answer would be an error.
                if !std::mem::replace(asked_git, true) {
                    self.cmd(Cmd::Git(session));
                } else if let Some(path) = self.ws.selected.clone() {
                    self.cmd(Cmd::Diff { session, path });
                }
            }
            Tab::Files => {
                self.cmd(Cmd::List { session, path: String::new() });
                for path in self.ws.expanded.clone() {
                    self.cmd(Cmd::List { session, path });
                }
            }
            Tab::Checks => {
                if !std::mem::replace(asked_git, true) {
                    self.cmd(Cmd::Git(session));
                }
                if self.factory_on() {
                    self.cmd(Cmd::Ask { tag: "rules", req: tessel_proto::Request::Rules { session } });
                }
                self.ws.pr_loading = true;
                self.cmd(Cmd::Pr(session));
            }
            Tab::Artifacts => {}
            Tab::Info => self.cmd(Cmd::RefreshMcp(session)),
        }
    }

    /// the agent did something that may have changed its folder.
    pub(crate) fn workspace_touched(&mut self) {
        self.ws.stale = true;
    }

    /// once a second: catch up with the folder if the agent has been at it.
    pub(crate) fn workspace_tick(&mut self) {
        if self.ws.stale && self.panel_visible() {
            self.refresh_workspace();
        }
    }

    pub(crate) fn apply_git(&mut self, session: SessionId, summary: GitSummary) {
        if self.ws_session != Some(session) {
            return;
        }
        let still_there = self.ws.selected.as_ref().is_some_and(|sel| summary.files.iter().any(|f| &f.path == sel));
        if still_there {
            // the file may have changed since its diff was drawn.
            if let Some(path) = self.ws.selected.clone().filter(|_| self.ws.tab == Tab::Changes) {
                self.cmd(Cmd::Diff { session, path });
            }
        } else {
            // show something straight away: the first change is as good a start as any.
            self.ws.selected = summary.files.first().map(|f| f.path.clone());
            self.ws.diff = None;
            self.ws.diff_note = None;
            if let Some(path) = self.ws.selected.clone().filter(|_| self.ws.tab == Tab::Changes) {
                self.cmd(Cmd::Diff { session, path });
            }
        }
        self.ws.git = Some(summary);
    }

    pub(crate) fn apply_diff(&mut self, session: SessionId, diff: FileDiff, cx: &mut Context<Self>) {
        if self.ws_session != Some(session) || self.ws.selected.as_deref() != Some(diff.path.as_str()) {
            return;
        }
        let files = if diff.binary { Vec::new() } else { DiffFile::parse(&diff.unified).unwrap_or_default() };
        self.ws.diff_note = if diff.binary {
            Some("This is a binary file.".into())
        } else if files.is_empty() {
            Some("Nothing differs from the base branch.".into())
        } else if diff.truncated {
            Some("This file is too large to show in full.".into())
        } else {
            None
        };
        if files.is_empty() {
            self.ws.diff = None;
            return;
        }
        match &self.ws.diff {
            Some(state) => state.update(cx, |s, cx| s.set_files(files, cx)),
            None => {
                let mode = if self.ws.split { DiffMode::Split } else { DiffMode::Unified };
                self.ws.diff = Some(cx.new(|cx| DiffState::new(files, cx).with_mode(mode)));
            }
        }
    }

    pub(crate) fn apply_dir(&mut self, session: SessionId, path: String, entries: Vec<DirEntry>) {
        if self.ws_session == Some(session) {
            self.ws.dirs.insert(path, entries);
        }
    }

    pub(crate) fn apply_file(&mut self, session: SessionId, file: FileContent) {
        if self.ws_session == Some(session) {
            self.ws.incoming = Some(file);
        }
    }

    pub(crate) fn apply_saved(&mut self, session: SessionId, path: String) {
        if self.ws_session != Some(session) {
            return;
        }
        if let Some(file) = self.ws.file.as_mut().filter(|f| f.path == path)
            && let Some(sent) = file.saving.take()
        {
            file.saved = sent;
        }
        // whatever was typed while the save was on its way still counts as unsaved.
        self.ws.stale = true;
        // what changed is different now.
        self.file_opened(false);
    }

    pub(crate) fn apply_pr(&mut self, session: SessionId, status: PrStatus) {
        if self.ws_session == Some(session) {
            let open = status.pr.as_ref().is_some_and(|p| p.state.eq_ignore_ascii_case("open"));
            self.ws.pr = Some(status);
            self.ws.pr_loading = false;
            if open {
                self.ask_to_fix(session);
            }
        }
    }

    /// give a file that has arrived its editor.
    pub(crate) fn materialize_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.ws.incoming.take() else { return };
        let text = f.text.clone().unwrap_or_default();
        let note = if f.binary {
            Some("This is a binary file, so there is nothing to edit.".to_owned())
        } else if f.truncated {
            Some("Too large to edit here. Showing the beginning, read-only.".to_owned())
        } else {
            None
        };
        let (editor, watch) = if f.binary {
            (None, None)
        } else {
            let language = language_of(&f.path);
            let value = text.clone();
            let editor = cx.new(|cx| EditorState::new(window, cx).language(language).line_number(true).default_value(value));
            let watch = cx.subscribe(&editor, |this, editor, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change)
                    && let Some(file) = this.ws.file.as_mut()
                {
                    let dirty = editor.read(cx).value().as_ref() != file.saved.as_str();
                    if dirty != file.dirty {
                        file.dirty = dirty;
                        cx.notify();
                    }
                }
            });
            (Some(editor), Some(watch))
        };
        let rendered = super::files::is_markdown(&f.path) && editor.is_some() && self.file_caret.is_none();
        let note = if f.binary { Some("Looking at it…".to_owned()) } else { note };
        let next = OpenFile { path: f.path, editor, saved: text, dirty: false, note, saving: None, _watch: watch, preview: None, pages: None, marks: None, rendered, saved_once: false, reverted: false };
        if let Some(old) = self.ws.file.replace(next).filter(|o| self.ws.file.as_ref().is_some_and(|n| n.path != o.path)) {
            self.file_closed(&old);
        }
        self.file_opened(f.binary);
        self.place_caret(window, cx);
    }

    /// whoever waits on a file hears it was closed, and how.
    fn file_closed(&self, f: &OpenFile) {
        let Some(session) = self.ws_session else { return };
        self.publish("file_closed", serde_json::json!({"session": session, "path": f.path, "saved": f.saved_once, "discarded": f.reverted && !f.saved_once}));
    }

    /// a file asked for at a line (`files.open`, `tesselctl open`): the caret goes there, once it's open.
    pub(crate) fn place_caret(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((session, path, line, col)) = self.file_caret.clone() else { return };
        if self.ws_session != Some(session) {
            return;
        }
        let Some(editor) = self.ws.file.as_ref().filter(|f| f.path == path).and_then(|f| f.editor.clone()) else { return };
        self.file_caret = None;
        editor.update(cx, |e, cx| {
            e.set_cursor_position(gpui_kit::component::input::Position { line: line.saturating_sub(1), character: col.saturating_sub(1) }, window, cx);
            e.focus(window, cx);
        });
    }

    pub(crate) fn select_change(&mut self, path: String, cx: &mut Context<Self>) {
        if let Some(session) = self.ws_session {
            self.ws.selected = Some(path.clone());
            self.ws.diff = None;
            self.ws.diff_note = None;
            self.cmd(Cmd::Diff { session, path });
        }
        cx.notify();
    }

    pub(crate) fn toggle_split(&mut self, cx: &mut Context<Self>) {
        self.ws.split = !self.ws.split;
        let mode = if self.ws.split { DiffMode::Split } else { DiffMode::Unified };
        if let Some(state) = &self.ws.diff {
            state.update(cx, |s, cx| s.set_mode(mode, cx));
        }
        cx.notify();
    }

    pub(crate) fn toggle_dir(&mut self, path: String, cx: &mut Context<Self>) {
        if !self.ws.expanded.remove(&path) {
            if !self.ws.dirs.contains_key(&path)
                && let Some(session) = self.ws_session
            {
                self.cmd(Cmd::List { session, path: path.clone() });
            }
            self.ws.expanded.insert(path);
        }
        cx.notify();
    }

    /// open a file in the editor. unsaved edits to another file are never dropped quietly.
    pub(crate) fn open_file(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(session) = self.ws_session else { return };
        match &self.ws.file {
            Some(f) if f.path == path => {}
            Some(f) if f.dirty => self.say(format!("Save or revert your changes to {} first.", split_path(&f.path).0)),
            _ => {
                self.error = None;
                self.ws.tab = Tab::Files;
                // open the folders above it, so the tree shows where it is.
                let mut dir = String::new();
                for part in path.split('/').collect::<Vec<_>>().split_last().map_or(&[][..], |(_, dirs)| dirs) {
                    dir = if dir.is_empty() { (*part).to_owned() } else { format!("{dir}/{part}") };
                    if self.ws.expanded.insert(dir.clone()) && !self.ws.dirs.contains_key(&dir) {
                        self.cmd(Cmd::List { session, path: dir.clone() });
                    }
                }
                self.cmd(Cmd::Read { session, path });
            }
        }
        cx.notify();
    }

    pub(crate) fn save_file(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.ws_session else { return };
        let Some(file) = self.ws.file.as_mut().filter(|f| f.dirty && f.note.is_none()) else { return };
        let Some(editor) = &file.editor else { return };
        let content = editor.read(cx).value().to_string();
        file.saving = Some(content.clone());
        file.dirty = false;
        file.saved_once = true;
        let path = file.path.clone();
        self.cmd(Cmd::Write { session, path, content });
        cx.notify();
    }

    pub(crate) fn revert_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(file) = self.ws.file.as_mut()
            && let Some(editor) = &file.editor
        {
            let saved = file.saved.clone();
            editor.update(cx, |e, cx| e.set_value(saved, window, cx));
            file.reverted |= file.dirty;
            file.dirty = false;
        }
        cx.notify();
    }

    pub(crate) fn close_file(&mut self, cx: &mut Context<Self>) {
        match &self.ws.file {
            Some(f) if f.dirty => self.say(format!("Save or revert your changes to {} first.", split_path(&f.path).0)),
            _ => {
                if let Some(old) = self.ws.file.take() {
                    self.file_closed(&old);
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn link_folder(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.ws_session else { return };
        super::outside();
        let pick = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: true, prompt: Some("Link".into()) });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = pick.await else { return };
            let _ = this.update(cx, |this, _| {
                for path in paths {
                    this.cmd(Cmd::LinkDir { session, path: path.to_string_lossy().into_owned() });
                }
            });
        })
        .detach();
    }

    // ---- drawing ---------------------------------------------------------------

    pub(crate) fn panel(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette.get();
        let tabs = self.panel_tabs_el(cx).h(px(44.)).flex_shrink_0().px_2().border_b_1().border_color(p.separator);
        v_flex().size_full().overflow_hidden().child(tabs).child(self.panel_body(cx))
    }

    /// the workspace's tabs, as a row of pills.
    pub(crate) fn panel_tabs_el(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette.get();
        let mut tabs = h_flex().gap_0p5();
        for tab in self.panel_tabs.clone() {
            let selected = self.ws.tab == tab;
            let count = match tab {
                Tab::Changes => self.ws.git.as_ref().filter(|g| g.is_repo && !g.files.is_empty()).map(|g| g.files.len()),
                _ => None,
            };
            let icon = match tab {
                Tab::Changes => "git-compare",
                Tab::Files => "folder",
                Tab::Checks => "circle-check",
                Tab::Artifacts => "sparkles",
                Tab::Info => "info",
            };
            // the chosen tab says what it is; the rest are icons, so the row fits any pane.
            tabs = tabs.child(
                h_flex()
                    .id(tab.id())
                    .test_support()
                    .aria_label(tab.title())
                    .h(px(28.))
                    .px(px(if selected { 10. } else { 6. }))
                    .gap_1p5()
                    .flex_shrink_0()
                    .rounded(px(theme::R_TILE))
                    .set(Type::Callout)
                    .when(selected, |d| d.bg(p.selection).text_color(p.label))
                    .when(!selected, |d| d.text_color(p.secondary).hover(|d| d.bg(p.hover).text_color(p.label)))
                    .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tab.title()).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_tab(tab, cx)))
                    .child(gpui_kit::component::Icon::empty().path(format!("icons/{icon}.svg")).small())
                    .when(selected, |d| d.child(tab.title()).children(count.map(|n| div().text_color(p.tertiary).child(n.to_string())))),
            );
        }
        tabs
    }

    /// what the chosen tab shows.
    pub(crate) fn panel_body(&self, cx: &mut Context<Self>) -> Div {
        let col = div().flex_1().min_h_0().overflow_hidden();
        let Some(s) = self.model.open_summary() else { return col };
        let body = match self.ws.tab {
            Tab::Changes => self.changes_tab(cx).into_any_element(),
            Tab::Files => self.files_tab(cx).into_any_element(),
            Tab::Checks => self.checks_tab(cx).into_any_element(),
            Tab::Artifacts => self.artifacts_tab(s, cx).into_any_element(),
            Tab::Info => self.info_tab(s, cx).into_any_element(),
        };
        col.child(body)
    }

    pub(crate) fn quiet(&self, text: impl Into<SharedString>) -> Div {
        div().px_3().py_3().set(Type::Subheadline).text_color(self.palette.get().secondary).child(text.into())
    }

    pub(crate) fn nothing_here(&self, icon: &'static str, text: &'static str, actions: Vec<AnyElement>) -> Div {
        let p = self.palette.get();
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap(theme::z(10.))
            .p_4()
            .child(gpui_kit::component::Icon::empty().path(format!("icons/{icon}.svg")).size(theme::z(20.)).text_color(p.tertiary))
            .child(div().set(Type::Callout).text_color(p.secondary).text_center().child(text))
            .when(!actions.is_empty(), |d| d.child(h_flex().flex_wrap().justify_center().gap(theme::z(8.)).children(actions)))
    }

    pub(crate) fn section(&self, title: &'static str) -> Div {
        div().px_3().pt_4().pb_1().set(Type::Subheadline).font_weight(FontWeight::SEMIBOLD).text_color(self.palette.get().secondary).child(title)
    }

    pub(crate) fn changes_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette.get();
        let col = v_flex().size_full();
        let Some(git) = &self.ws.git else { return col.child(self.quiet("Looking at the folder…")) };
        if !git.is_repo {
            return col.child(self.quiet("Not a git repository."));
        }
        let mono = theme::mono();
        // what was added and taken away, in the colours diffs use. nothing is said about a zero.
        let counts = move |added: u32, removed: u32| {
            h_flex()
                .flex_shrink_0()
                .gap_1()
                .font_family(mono.clone())
                .text_size(px(11.))
                .when(added > 0, |d| d.child(div().text_color(p.finished).child(format!("+{}", thousands(u64::from(added))))))
                .when(removed > 0, |d| d.child(div().text_color(p.failed).child(format!("−{}", thousands(u64::from(removed))))))
        };
        let touched = self.turn_paths(self.changes_scope == "turn");
        let query = self.changes_search.read(cx).value().trim().to_lowercase();
        let shown: Vec<&tessel_proto::FileChange> = git
            .files
            .iter()
            .filter(|f| self.changes_scope == "all" || touched.contains(&f.path))
            .filter(|f| query.is_empty() || f.path.to_lowercase().contains(&query))
            .collect();
        let since = git.base.as_deref().filter(|_| self.changes_scope == "all").map(|b| format!(" since {}", short_ref(b))).unwrap_or_default();
        let header = h_flex()
            .h(px(32.))
            .px_3()
            .gap_2()
            .flex_shrink_0()
            .border_b_1()
            .border_color(p.separator)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .set(Type::Subheadline)
                    .text_color(p.secondary)
                    .child(format!("{} {} changed", shown.len(), if shown.len() == 1 { "file" } else { "files" }))
                    .child(div().text_color(p.tertiary).child(since)),
            )
            .child(counts(shown.iter().map(|f| f.added).sum(), shown.iter().map(|f| f.removed).sum()))
            .child(
                Button::new("diff-mode")
                    .small()
                    .ghost()
                    .icon(gpui_kit::component::Icon::empty().path(if self.ws.split { "icons/columns-2.svg" } else { "icons/rows-2.svg" }))
                    .tooltip(if self.ws.split { "Show as one column" } else { "Show side by side" })
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_split(cx))),
            );
        if git.files.is_empty() {
            return col.child(header).child(self.quiet("Nothing has changed yet."));
        }
        let scope = |id: &'static str, label: &'static str| {
            theme::segment(&p, SharedString::from(format!("changes-scope-{id}")), label, self.changes_scope == id).test_support().on_click(cx.listener(move |this, _, _, cx| {
                this.changes_scope = id;
                cx.notify();
            }))
        };
        let filters = h_flex()
            .px_3()
            .py(px(6.))
            .gap_2()
            .flex_wrap()
            .flex_shrink_0()
            .border_b_1()
            .border_color(p.separator)
            .child(theme::tray(&p).child(scope("all", if git.base.is_some() { "This branch" } else { "Uncommitted" })).child(scope("session", "This chat")).child(scope("turn", "Last turn")))
            .child(
                h_flex()
                    .flex_1()
                    .min_w(px(140.))
                    .h(theme::z(theme::CONTROL_H))
                    .px_2()
                    .gap_1()
                    .rounded(theme::z(theme::R_CONTROL))
                    .bg(p.fill)
                    .child(gpui_kit::component::Icon::empty().path("icons/search.svg").size(px(13.)).text_color(p.tertiary))
                    .child(div().flex_1().child(Input::new(&self.changes_search).id("changes-search").appearance(false).small())),
            );
        let col = col.child(filters);
        if shown.is_empty() {
            return col.child(header).child(self.quiet(match self.changes_scope {
                "turn" => "The last turn didn't change any of these files.",
                "session" => "This chat hasn't changed any of these files.",
                _ => "Nothing matches.",
            }));
        }
        let mut list = v_flex().id("changes-list").flex_shrink_0().py_1().max_h(relative(0.45)).overflow_y_scroll();
        for f in shown {
            let selected = self.ws.selected.as_deref() == Some(f.path.as_str());
            let (name, dir) = split_path(&f.path);
            let remarked = self.ws_session.map(|s| self.remarks.on_file(&super::remarks::About::Chat(s), &f.path));
            let path = f.path.clone();
            list = list.child(
                h_flex()
                    .id(ElementId::from(SharedString::from(format!("change-{}", f.path))))
                    .test_support()
                    .aria_label(SharedString::from(format!("{}, {} added, {} removed", f.path, f.added, f.removed)))
                    .h(px(26.))
                    .mx_1()
                    .px_2()
                    .gap_2()
                    .rounded(px(theme::R_TILE))
                    .when(selected, |d| d.bg(p.selection))
                    .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| this.select_change(path.clone(), cx)))
                    .child(status_el(f.status, &p))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .set(Type::Code)
                            .child(div().min_w(px(7.3 * if dir.is_empty() { 0. } else { (dir.chars().count() + 1).min(6) as f32 })).flex_shrink(20.0).truncate().text_color(p.tertiary).child(if dir.is_empty() { String::new() } else { format!("{dir}/") }))
                            .child(file_name(name).flex_shrink(1.0).text_color(p.label)),
                    )
                    .children(remarked.filter(|n| *n > 0).map(|n| {
                        h_flex().flex_shrink_0().gap(px(3.)).set(Type::Subheadline).text_color(p.secondary).child(gpui_kit::component::Icon::empty().path("icons/message-square.svg").size(px(12.))).child(n.to_string())
                    }))
                    .child(if f.binary { div().flex_shrink_0().set(Type::Subheadline).text_color(p.tertiary).child("binary").into_any_element() } else { counts(f.added, f.removed).into_any_element() }),
            );
        }
        let about = self.ws_session.map(super::remarks::About::Chat);
        let diff: AnyElement = match (&self.ws.diff, &self.ws.diff_note) {
            (Some(state), _) => match about.clone() {
                Some(about) => super::remarks::fitted(self.remarked_diff(state, about, cx).header_visible(false).bg(gpui_kit::transparent_black()), &self.remarks.width),
                None => super::remarks::fitted(Diff::new(state).size_full().border_0().header_visible(false).bg(gpui_kit::transparent_black()), &self.remarks.width),
            },
            (None, Some(note)) => self.quiet(note.clone()).into_any_element(),
            (None, None) => self.quiet("Loading the diff…").into_any_element(),
        };
        col.child(header).child(list).child(div().h(px(1.)).flex_shrink_0().bg(p.separator)).child(div().id("diff-view").test_support().aria_label("Diff").flex_1().min_h_0().overflow_hidden().child(diff)).children(about.and_then(|a| self.remarks_bar(a, cx)))
    }

    /// is the open file shown in a pane of its own (the editor module).
    pub(crate) fn editor_pane_shown(&self) -> bool {
        self.ui.panes().into_iter().any(|p| p.module == Some(Module::Editor) && self.pane_open(p))
    }

    /// the open file, moved out of the files pane into one of its own, beside it.
    pub(crate) fn pop_out_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let trail = {
            let panes = self.ui.panes();
            panes
                .iter()
                .find(|p| p.module == Some(Module::Files))
                .or_else(|| panes.iter().find(|p| p.module == Some(Module::Workspace)))
                .map(|p| p.trail.clone())
        };
        let Some(trail) = trail.or_else(|| self.focused_pane().map(|p| p.trail)) else {
            self.error = Some("This layout has no panes to open it in.".into());
            cx.notify();
            return;
        };
        let Some(id) = self.split_pane(trail, crate::ui::Axis::Row, window, cx) else { return };
        if let Some(t) = self.ui.panes().into_iter().find(|p| p.id == id).map(|p| p.trail.clone()) {
            self.set_pane_module(t, Module::Editor, window, cx);
        }
        cx.notify();
    }

    /// the editor module: the file picked in the tree, all the pane's height.
    pub(crate) fn editor_pane(&self, cx: &mut Context<Self>) -> AnyElement {
        match &self.ws.file {
            Some(file) => v_flex().size_full().child(self.file_el(file, true, cx)).into_any_element(),
            None => v_flex().size_full().child(self.quiet("Pick a file in Files to open it here.")).into_any_element(),
        }
    }

    pub(crate) fn files_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette.get();
        let col = v_flex().size_full();
        if !self.ws.dirs.contains_key("") {
            return col.child(self.quiet("Reading the folder…"));
        }
        let col = col.child(self.files_search_el(cx));
        if let Some(found) = self.found_el(cx) {
            let shown = self.ws.file.as_ref().filter(|_| !self.editor_pane_shown());
            return match shown {
                Some(file) => col.child(found.flex_shrink_0().h(px(self.tree_h)).max_h(relative(0.6))).child(div().h(px(1.)).flex_shrink_0().bg(p.separator)).child(self.file_el(file, false, cx)),
                None => col.child(found.flex_1().min_h_0()),
            };
        }
        let rows = self.ws.tree();
        let popped = self.editor_pane_shown();
        let file = self.ws.file.as_ref().filter(|_| !popped);
        let mut tree = v_flex().id("files-tree").overflow_y_scroll().py_1();
        tree = if file.is_some() { tree.flex_shrink_0().h(px(((self.tree_h - 4.) / TREE_ROW).floor().max(2.) * TREE_ROW + 4.)).max_h(relative(0.85)) } else { tree.flex_1().min_h_0() };
        if let Some(n) = self.ws.files_note.clone() {
            tree = tree.child(self.quiet(n));
        }
        if rows.is_empty() {
            tree = tree.child(self.quiet("This folder is empty."));
        }
        // what git says changed: a file's letter and tint, and a dot on each folder holding one.
        let mut changed: std::collections::HashMap<&str, ChangeStatus> = std::collections::HashMap::new();
        let mut changed_dirs: HashSet<&str> = HashSet::new();
        for f in self.ws.git.iter().flat_map(|g| g.files.iter()) {
            changed.insert(f.path.as_str(), f.status);
            let mut at = f.path.as_str();
            while let Some((dir, _)) = at.rsplit_once('/') {
                changed_dirs.insert(dir);
                at = dir;
            }
        }
        let full = rows.len() >= TREE_MAX;
        for row in rows {
            let selected = self.ws.file.as_ref().is_some_and(|f| f.path == row.path);
            let path = row.path.clone();
            let is_dir = row.is_dir;
            let menu = self.file_menu(row.path.clone(), row.is_dir, cx);
            let (drag_path, drag_move) = (row.path.clone(), row.path.clone());
            let menu_id = ElementId::from(SharedString::from(format!("file-menu-{}", row.path)));
            let status = changed.get(row.path.as_str()).map(|s| status_word(*s, &p));
            let holds_changes = is_dir && changed_dirs.contains(row.path.as_str());
            let icon = if is_dir { if row.open { "folder-open" } else { "folder" } } else { file_icon(&row.name) };
            // a hairline down from each folder its row sits in.
            let guides = (0..row.depth).map(|_| div().w(px(14.)).h_full().flex_shrink_0().flex().justify_center().child(div().w(px(1.)).h_full().bg(p.separator.opacity(0.8))));
            let row_el = h_flex()
                    .id(ElementId::from(SharedString::from(format!("file-{}", row.path))))
                    .test_support()
                    .aria_label(SharedString::from(row.path.clone()))
                    .h(px(TREE_ROW))
                    .mx_1()
                    .pl(px(6.))
                    .pr_2()
                    .rounded(px(theme::R_TILE))
                    .when(selected, |d| d.bg(p.selection))
                    .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| if is_dir { this.toggle_dir(path.clone(), cx) } else { this.open_file(path.clone(), cx) }))
                    // pressed and moved a little: dragged out of the window, to the Finder or anywhere.
                    .when(!is_dir, |d| {
                        d.on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, _| this.file_drag_from = Some((drag_path.clone(), ev.position))))
                            .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, window, cx| this.file_drag_move(&drag_move, ev, window, cx)))
                    })
                    .children(guides)
                    .child(div().w(px(16.)).flex_shrink_0().flex().items_center().justify_center().when(is_dir, |d| {
                        d.child(gpui_kit::component::Icon::empty().path(if row.open { "icons/chevron-down.svg" } else { "icons/chevron-right.svg" }).size(theme::z(12.)).text_color(p.tertiary))
                    }))
                    .child(
                        div()
                            .w(px(16.))
                            .mr(px(6.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(gpui_kit::component::Icon::empty().path(format!("icons/{icon}.svg")).size(theme::z(14.)).text_color(if is_dir { p.secondary } else { p.tertiary })),
                    )
                    .child(file_name(&row.name).flex_1().set(Type::Callout).text_color(status.filter(|(l, _)| *l != "M").map_or(p.label, |(_, ink)| ink)))
                    .children(status.map(|(letter, ink)| div().flex_shrink_0().ml_2().set(Type::Subheadline).font_weight(FontWeight::SEMIBOLD).text_color(ink).child(letter)))
                    .when(holds_changes, |d| d.child(div().flex_shrink_0().ml_2().size(px(5.)).rounded_full().bg(p.tertiary)));
            // a right click: download it, show it, copy its path.
            tree = tree.child(div().id(menu_id).child(row_el).context_menu(menu));
        }
        if full {
            tree = tree.child(self.quiet("There is more here than fits. Close a folder to see the rest."));
        }
        let Some(file) = file else { return col.child(tree) };
        // the line between the tree and the file: drag it to give either more room.
        let handle = div()
            .relative()
            .h(px(1.))
            .flex_shrink_0()
            .bg(if self.tree_drag.is_some() { p.accent.opacity(0.6) } else { p.separator })
            .child(
                div()
                    .id("files-split")
                    .test_support()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(-4.))
                    .h(px(9.))
                    .cursor_row_resize()
                    .hover(|d| d.bg(p.accent.opacity(0.25)))
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                        this.tree_drag = Some((f32::from(ev.position.y), this.tree_h));
                        cx.stop_propagation();
                        cx.notify();
                    })),
            );
        col.child(tree).child(handle).child(self.file_el(file, false, cx))
    }

    /// the file open from the tree: its name, what can be done to it, and it.
    /// `popped`: drawn in a pane of its own.
    fn file_el(&self, file: &OpenFile, popped: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let (name, dir) = split_path(&file.path);
        let editable = file.editor.is_some() && file.note.is_none();
        let header = h_flex()
            .h(px(34.))
            .flex_shrink_0()
            .px_3()
            .gap_2()
            .border_b_1()
            .border_color(p.separator)
            .child(div().flex_shrink_0().set(Type::Callout).text_color(p.label).child(name.to_owned()))
            .child(div().flex_1().overflow_hidden().set(Type::Subheadline).text_color(p.tertiary).truncate().child(dir.to_owned()))
            .when(file.dirty, |d| {
                d.child(div().flex_shrink_0().set(Type::Subheadline).text_color(p.secondary).child("Edited"))
                    .child(theme::button(&p, "file-revert", "Revert", None, theme::ButtonKind::Ghost).test_support().on_click(cx.listener(|this, _, window, cx| this.revert_file(window, cx))))
            })
            .when(super::files::is_markdown(&file.path) && file.editor.is_some(), |d| {
                let rendered = file.rendered;
                d.child(
                    theme::button(&p, "file-render", if rendered { "Edit" } else { "Read" }, Some(if rendered { "pencil" } else { "book-open" }), theme::ButtonKind::Ghost)
                        .test_support()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(f) = this.ws.file.as_mut() {
                                f.rendered = !f.rendered;
                            }
                            cx.notify();
                        })),
                )
            })
            .when(editable && !file.rendered, |d| {
                d.child(theme::button(&p, "file-save", "Save", None, theme::when(file.dirty, theme::ButtonKind::Primary)).test_support().on_click(cx.listener(|this, _, _, cx| {
                    if this.ws.file.as_ref().is_some_and(|f| f.dirty) {
                        this.save_file(cx)
                    }
                })))
            })
            .when(!popped, |d| {
                d.child(
                    Button::new("file-pop-out")
                        .small()
                        .ghost()
                        .icon(gpui_kit::component::Icon::empty().path("icons/panel-right-open.svg"))
                        .tooltip("Open in a pane of its own")
                        .on_click(cx.listener(|this, _, window, cx| this.pop_out_file(window, cx))),
                )
            })
            .child(theme::button(&p, "file-close", "Close", None, theme::ButtonKind::Ghost).test_support().on_click(cx.listener(|this, _, _, cx| this.close_file(cx))));
        let body: AnyElement = match (&file.preview, &file.editor) {
            _ if file.pages.is_some() => self.pages_el(file.pages.as_deref().unwrap_or_default()),
            (Some((image, note)), _) => self.preview_el(image, note.as_deref()),
            (None, Some(editor)) if file.rendered => self.document_el(editor.read(cx).value().to_string(), cx),
            (None, Some(editor)) => div().size_full().child(Editor::new(editor).h(relative(1.)).bg(gpui_kit::transparent_black()).bordered(false).readonly(!editable)).into_any_element(),
            (None, None) => div().into_any_element(),
        };
        v_flex()
            .flex_1()
            .min_h_0()
            .child(header)
            .children(file.note.clone().map(|n| self.quiet(n)))
            .child(div().id("file-editor").test_support().aria_label("File contents").flex_1().min_h_0().pb(px(theme::R_PANEL)).overflow_hidden().child(body))
            .into_any_element()
    }

    pub(crate) fn checks_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let col = v_flex().id("checks").test_support().size_full().overflow_y_scroll().pb_4();
        let Some(s) = self.model.open_summary().map(|s| s.id) else { return col };
        col.children(self.to_fix_section(s, cx)).children(self.proof_section(cx)).children(self.github_section(s, cx)).child(self.branch_section(s, cx)).children(self.house_rules_section(cx))
    }

    fn checks_refresh(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let busy = self.ws.pr_loading;
        theme::button(&p, "checks-refresh", if busy { "Checking…" } else { "Refresh" }, None, theme::ButtonKind::Ghost)
            .text_color(if busy { p.tertiary } else { p.secondary })
            .test_support()
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                if !this.ws.pr_loading {
                    this.refresh_workspace();
                    cx.notify();
                }
            }))
            .into_any_element()
    }

    fn github_section(&self, session: SessionId, cx: &mut Context<Self>) -> Option<Div> {
        use super::frame::{Mark, mark};
        use super::proof::{Section, check_row, section_body};
        let p = self.palette.get();
        let pr = self.ws.pr.as_ref()?.pr.as_ref()?;
        let count = |state: CheckState| pr.checks.iter().filter(|c| c.state == state).count();
        let (failing, pending) = (count(CheckState::Failing), count(CheckState::Pending));
        let (lead, said) = match (pr.checks.len(), failing, pending) {
            (0, ..) => (mark(Mark::Queued, false, &p), "None yet".to_owned()),
            (_, 0, 0) => (mark(Mark::Done, false, &p), "All passing".to_owned()),
            (_, 0, n) => (mark(Mark::Checking, false, &p), format!("{n} running")),
            (_, f, _) => (super::frame::glyph(&p, "github"), format!("{f} failing")),
        };
        let mut all: Vec<_> = pr.checks.iter().enumerate().collect();
        all.sort_by_key(|(_, c)| c.state != CheckState::Failing);
        let open = self.section_open(session, "checks-github", all.iter().any(|(_, c)| c.state != CheckState::Passing));
        let head = Section { id: "checks-github", lead, title: "GitHub checks", n: None, said, act: Some(self.checks_refresh(cx)), open: (!all.is_empty()).then_some(open) };
        let whole = v_flex().flex_shrink_0().child(self.section_band(session, head, cx));
        if !open || all.is_empty() {
            return Some(whole);
        }
        let mut col = section_body(&p);
        for (ix, c) in all {
            let (kind, word) = match c.state {
                CheckState::Passing => (Mark::Done, "Passing"),
                CheckState::Failing => (Mark::Failed, "Failing"),
                CheckState::Pending => (Mark::Checking, "Running"),
                CheckState::Skipped => (Mark::Queued, "Skipped"),
                CheckState::Unknown => (Mark::Queued, "Unknown"),
            };
            let url = c.url.clone();
            col = col.child(
                check_row(("check", ix), mark(kind, false, &p))
                    .test_support()
                    .aria_label(SharedString::from(format!("{}, {word}", c.name)))
                    .when_some(url, |d, url| d.cursor_pointer().hover(|d| d.bg(p.hover)).on_click(move |_, _, cx| super::open_url(cx, &url)))
                    .child(div().flex_1().min_w_0().set(Type::Callout).text_color(p.label).truncate().child(c.name.clone()))
                    .when(matches!(c.state, CheckState::Skipped | CheckState::Unknown), |d| d.child(div().flex_shrink_0().set(Type::Subheadline).text_color(p.secondary).child(word))),
            );
        }
        Some(whole.child(col))
    }

    fn branch_section(&self, session: SessionId, cx: &mut Context<Self>) -> Div {
        use super::proof::{EDGE, INDENT, Section, section_body};
        let p = self.palette.get();
        let line = |text: String| div().pl(px(INDENT)).pr(px(EDGE)).set(Type::Callout).text_color(p.label).truncate().child(text);
        let dim = |text: String| div().pl(px(INDENT)).pr(px(EDGE)).set(Type::Subheadline).text_color(p.secondary).child(text);
        let pr = self.ws.pr.as_ref().and_then(|s| s.pr.as_ref());
        let (icon, title) = if pr.is_some() { ("git-pull-request", "Pull request") } else { ("git-branch", "Branch") };
        let act = pr.is_none().then(|| self.checks_refresh(cx));
        let head = Section { id: "checks-branch", lead: super::frame::glyph(&p, icon), title, n: None, said: String::new(), act, open: None };
        let mut col = section_body(&p).py(px(10.)).gap(px(3.));
        if let Some(pr) = pr {
            let url = pr.url.clone();
            col = col
                .child(
                    h_flex()
                        .id("pr-link")
                        .test_support()
                        .aria_label(SharedString::from(format!("Open pull request {}", pr.number)))
                        .pl(px(INDENT))
                        .pr(px(EDGE))
                        .gap_2()
                        .set(Type::Callout)
                        .text_color(p.label)
                        .cursor_pointer()
                        .hover(|d| d.text_color(p.accent))
                        .on_click(move |_, _, cx| super::open_url(cx, &url))
                        .child(div().flex_1().min_w_0().truncate().child(format!("#{} {}", pr.number, pr.title)))
                        .child(gpui_kit::component::Icon::empty().path("icons/arrow-up-right.svg").size(px(12.)).flex_shrink_0().text_color(p.tertiary)),
                )
                .child(dim(format!("{}{} · {} → {}", if pr.draft { "Draft · " } else { "" }, sentence(&pr.state.to_lowercase()), pr.head, pr.base)));
        }
        match &self.ws.git {
            None => col = col.child(dim("Looking…".into())),
            Some(g) if !g.is_repo => col = col.child(dim("Not a git repository.".into())),
            Some(g) => {
                if pr.is_none() {
                    col = col.child(line(g.branch.clone().unwrap_or_else(|| "Detached".into())));
                }
                let mut said = Vec::new();
                if let Some(base) = &g.base {
                    let ahead = match g.ahead {
                        0 => "no commits".to_owned(),
                        1 => "1 commit".to_owned(),
                        n => format!("{n} commits"),
                    };
                    said.push(format!("{ahead} ahead of {}", short_ref(base)));
                }
                said.push(format!("{} files, +{} −{}", g.files.len(), g.added, g.removed));
                col = col.child(dim(sentence(&said.join(" · "))));
            }
        }
        match &self.ws.pr {
            None => col = col.child(dim("Asking GitHub…".into())),
            Some(status) if status.pr.is_none() => col = col.child(dim(status.note.clone().unwrap_or_else(|| "No pull request for this branch yet.".into()))),
            _ => {}
        }
        v_flex().flex_shrink_0().child(self.section_band(session, head, cx)).child(col)
    }

    pub(crate) fn artifacts_tab(&self, s: &SessionSummary, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette.get();
        let found = self.model.open.as_ref().map(|o| artifacts(o, &s.cwd)).unwrap_or_default();
        let doc = self.open_run().and_then(|(_, r)| r.doc.as_deref()).map(|d| relative_to(d, &s.cwd));
        let mut col = v_flex().id("artifacts").size_full().overflow_y_scroll().pb_4();
        if found.is_empty() && doc.is_none() {
            let plan = theme::button(&p, "artifacts-plan", "Ask for a plan", None, theme::ButtonKind::Secondary).test_support().on_click(cx.listener(|this, _, _, cx| {
                this.draft_append = Some("Write a plan for ".into());
                this.focus_composer_next = true;
                cx.notify();
            }));
            return col.child(self.nothing_here("sparkles", "No plans or new files yet", vec![plan.into_any_element()]));
        }
        let plans: Vec<_> = found.iter().filter_map(|a| if let Artifact::Plan { id, text } = a { Some((id, text)) } else { None }).collect();
        let made = found.iter().filter_map(|a| if let Artifact::File { path } = a { Some(path) } else { None });
        let files: Vec<_> = doc.iter().chain(made.filter(|f| Some(*f) != doc.as_ref())).collect();
        if !plans.is_empty() {
            col = col.child(self.section("Plans"));
        }
        for (id, text) in plans {
            col = col.child(
                super::cards::frame(&p).mx_3().mb_2().p_3().set(Type::Callout).text_color(p.label).child(
                    TextView::markdown(ElementId::from(SharedString::from(format!("artifact-plan-{id}"))), text.clone()).selectable(true).style(theme::prose(&p)),
                ),
            );
        }
        if !files.is_empty() {
            col = col.child(self.section("Created files"));
        }
        for path in files {
            let (name, dir) = split_path(path);
            let open = path.clone();
            let is_doc = doc.as_ref() == Some(path);
            col = col.child(
                h_flex()
                    .id(ElementId::from(SharedString::from(format!("artifact-{path}"))))
                    .test_support()
                    .aria_label(SharedString::from(format!("Open {path}")))
                    .h(px(26.))
                    .mx_1()
                    .px_2()
                    .gap_2()
                    .rounded(px(theme::R_TILE))
                    .hover(|d| d.bg(p.hover))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if is_doc {
                            return this.show_doc(window, cx);
                        }
                        this.open_file(open.clone(), cx);
                        this.refresh_workspace();
                    }))
                    .child(div().flex_shrink_0().set(Type::Callout).text_color(p.label).child(name.to_owned()))
                    .child(div().flex_1().overflow_hidden().set(Type::Subheadline).text_color(p.tertiary).truncate().child(dir.to_owned())),
            );
        }
        col
    }

    pub(crate) fn head_row(&self, title: &'static str, action: Option<AnyElement>) -> Div {
        self.count_row(title, None, action)
    }

    pub(crate) fn count_row(&self, title: &'static str, n: Option<usize>, action: Option<AnyElement>) -> Div {
        let p = self.palette.get();
        h_flex()
            .flex_shrink_0()
            .h(px(28.))
            .mt(px(14.))
            .mb(px(2.))
            .px_3()
            .items_center()
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(6.))
                    .set(Type::Subheadline)
                    .text_color(p.secondary)
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .children(n.map(|n| div().font_features(theme::tabular()).child(n.to_string()))),
            )
            .children(action)
    }

    pub(crate) fn fact_row(&self, label: impl Into<SharedString>, value: impl Into<SharedString>) -> Div {
        let p = self.palette.get();
        h_flex()
            .flex_shrink_0()
            .min_h(px(26.))
            .px_3()
            .gap_3()
            .items_center()
            .child(div().w(px(76.)).flex_shrink_0().set(Type::Callout).text_color(p.secondary).child(label.into()))
            .child(div().flex_1().min_w_0().set(Type::Callout).text_color(p.label).truncate().child(value.into()))
    }

    pub(crate) fn info_tab(&self, s: &SessionSummary, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette.get();
        let mut col = v_flex().id("info").size_full().overflow_y_scroll().pb_4();
        col = col.child(self.head_row("Chat", None)).child(self.fact_row("Project", project_name(s))).child(self.fact_row("Folder", s.cwd.clone()));
        if let Some(w) = &s.worktree {
            col = col.child(self.fact_row("Branch", w.branch.clone()));
        }
        if let Some(model) = &s.model {
            col = col.child(self.fact_row("Model", self.model_name(model)));
        }
        col = col.child(self.fact_row("Cost", format!("${:.2}", s.cost_usd)));
        if let (Some(used), Some(window)) = (s.context_used, s.context_window) {
            col = col.child(self.fact_row("Context", format!("{} of {} tokens", thousands(used), thousands(window))));
        }
        for t in &s.tasks {
            col = col.child(self.fact_row(if t.background { "Command" } else { "Subagent" }, t.description.clone()));
        }

        let link = theme::button(&p, "link-folder", "Add folder", Some("plus"), theme::ButtonKind::Ghost).mr(px(-super::proof::EDGE)).text_color(p.secondary).test_support().aria_label("Link a folder").on_click(cx.listener(|this, _, _, cx| this.link_folder(cx)));
        col = col.child(self.head_row("Other folders", Some(link.into_any_element())));
        for (ix, dir) in s.linked_dirs.iter().enumerate() {
            let (sid, path) = (s.id, dir.clone());
            col = col.child(
                h_flex().h(px(28.)).pl_3().pr_2().gap_2().child(div().flex_1().min_w_0().set(Type::Callout).text_color(p.label).truncate().child(dir.clone())).child(
                    theme::button(&p, format!("unlink-{ix}"), "Remove", None, theme::ButtonKind::Ghost).test_support().on_click(cx.listener(move |this, _, _, _| this.cmd(Cmd::UnlinkDir { session: sid, path: path.clone() }))),
                ),
            );
        }

        if !s.mcp.is_empty() {
            col = col.child(self.head_row("Tool servers", None));
        }
        for m in &s.mcp {
            let (word, color) = match m.status.as_str() {
                "connected" => ("Connected", p.secondary),
                "needs-auth" => ("Needs sign-in", theme::needs(&p)),
                "failed" => ("Failed", p.failed),
                "pending" => ("Connecting", p.secondary),
                "disabled" => ("Off", p.tertiary),
                _ => ("Unknown", p.tertiary),
            };
            col = col.child(
                h_flex()
                    .h(px(26.))
                    .px_3()
                    .gap_2()
                    .child(div().flex_1().overflow_hidden().set(Type::Callout).text_color(p.label).truncate().child(m.name.clone()))
                    .child(div().flex_shrink_0().set(Type::Subheadline).text_color(color).child(word)),
            );
        }

        let sid = s.id;
        let armed = self.confirm_delete == Some(sid);
        col.child(
            h_flex().pt(px(20.)).child(
                theme::delete_button(&p, "delete-session", "Delete chat", armed)
                    .test_support()
                    .on_click(cx.listener(move |this, _, _, cx| this.delete(sid, cx))),
            ),
        )
    }
}

/// a commit id is shortened; a branch name is left alone.
fn short_ref(r: &str) -> String {
    if r.len() == 40 && r.bytes().all(|b| b.is_ascii_hexdigit()) { r[..7].to_owned() } else { r.to_owned() }
}

/// `1234567` as `1,234,567`.
pub(crate) fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    // named imports: a wildcard would also bring in the ui library's own `test` attribute.
    use super::{Workspace, relative_to, short_ref, split_path, thousands};
    use tessel_proto::DirEntry;

    fn entry(name: &str, is_dir: bool) -> DirEntry {
        DirEntry { name: name.into(), is_dir, size: 0 }
    }

    #[test]
    fn the_tree_shows_open_folders_contents_under_them_and_closed_ones_shut() {
        let mut ws = Workspace::default();
        ws.dirs.insert(String::new(), vec![entry("src", true), entry("docs", true), entry("Cargo.toml", false)]);
        ws.dirs.insert("src".into(), vec![entry("auth", true), entry("main.rs", false)]);
        ws.dirs.insert("src/auth".into(), vec![entry("login.rs", false)]);
        ws.dirs.insert("docs".into(), vec![entry("guide.md", false)]);
        let shape = |ws: &Workspace| ws.tree().iter().map(|r| format!("{}{}", "  ".repeat(r.depth), r.path)).collect::<Vec<_>>();
        assert_eq!(shape(&ws), ["src", "docs", "Cargo.toml"], "nothing is open to begin with");
        ws.expanded.insert("src".into());
        assert_eq!(shape(&ws), ["src", "  src/auth", "  src/main.rs", "docs", "Cargo.toml"]);
        ws.expanded.insert("src/auth".into());
        assert_eq!(shape(&ws)[2], "    src/auth/login.rs");
        // a folder opened before its listing has arrived just shows nothing yet.
        ws.expanded.insert("vendor".into());
        ws.dirs.get_mut("").unwrap().push(entry("vendor", true));
        assert!(ws.tree().iter().any(|r| r.path == "vendor" && r.open));
    }

    #[test]
    fn paths_are_shown_from_the_sessions_folder_when_they_are_inside_it() {
        assert_eq!(relative_to("/work/api/src/main.rs", "/work/api"), "src/main.rs");
        assert_eq!(relative_to("/work/api/src/main.rs", "/work/api/"), "src/main.rs");
        assert_eq!(relative_to("/work/apiary/x.rs", "/work/api"), "/work/apiary/x.rs", "a folder that merely starts the same is not inside");
        assert_eq!(relative_to("/etc/hosts", "/work/api"), "/etc/hosts");
    }

    #[test]
    fn numbers_and_refs_read_cleanly() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1_000), "1,000");
        assert_eq!(thousands(1_234_567), "1,234,567");
        assert_eq!(short_ref("0123456789abcdef0123456789abcdef01234567"), "0123456");
        assert_eq!(short_ref("origin/main"), "origin/main");
        assert_eq!(split_path("src/auth/login.rs"), ("login.rs", "src/auth"));
        assert_eq!(split_path("README.md"), ("README.md", ""));
    }
}

impl Shell {
    /// the files the open session's turns changed, as the changes list names
    /// them: every turn's, or only the last one's.
    pub(crate) fn turn_paths(&self, last_only: bool) -> std::collections::HashSet<String> {
        let mut out = std::collections::HashSet::new();
        let Some(open) = self.model.open.as_ref() else { return out };
        let turns = open.items().iter().rev().filter_map(|i| match &i.body {
            ItemBody::Turn { files, .. } => Some(files),
            _ => None,
        });
        for files in turns {
            out.extend(files.iter().map(|f| f.path.clone()));
            if last_only {
                break;
            }
        }
        out
    }
}

#[cfg(test)]
mod icon_tests {
#[test]
fn files_get_an_icon_for_what_they_are() {
    use super::file_icon;
    for (name, icon) in [("main.rs", "file-code"), ("package.json", "package"), ("pnpm-lock.yaml", "file-lock"), ("Cargo.lock", "file-lock"), ("LICENSE", "scale"), ("README.md", "book-open"), ("notes.md", "file-text"), (".env.example", "file-key"), (".gitignore", "file-cog"), ("docker-compose.dev.yml", "container"), ("data.json", "braces"), ("DCO", "file")] {
        assert_eq!(file_icon(name), icon, "{name}");
    }
}
}
