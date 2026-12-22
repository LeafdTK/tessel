//! the window.
//!
//! a mac three-pane window: a sidebar of sessions with the ones that need you
//! on top, the open session's transcript, and an inspector that stays out of
//! the way until asked for. this file draws `Model` and turns what the user
//! does into `Cmd`s. it decides nothing about sessions.
//!
//! motion follows two rules. only changes move, and they move from where the
//! thing was. and nothing in a list moves while the pointer rests on it.

pub(crate) mod compose;
pub(crate) mod composer;
mod exec;
mod mentions;
mod backdrop;
mod browser;
mod calendar;
pub(crate) use browser::{floating_at, view_of};
mod chats;
mod models;
mod looks;
mod files;
mod git;
mod procs;
pub(crate) mod hosts;
mod avatar;
pub(crate) mod setup_flow;
mod palette;
mod panel;
mod proof;
pub(crate) mod remarks;
mod unsent;
mod standing;
pub(crate) mod starts;
pub(crate) mod to_fix;
mod board;
pub(crate) mod face;
pub(crate) mod frame;
mod goal;
pub(crate) mod stage;
pub(crate) mod part;
mod select;
mod slack;
mod live;
#[cfg(test)]
pub(crate) use board::{Split, split_for_test as board_split_for_test};
mod keys;
mod profile;
mod cards;
mod now;
mod notice;
mod notify;
mod archive;
pub(crate) mod later;
mod map;
mod workflows;
mod panes;
pub(crate) mod projects;
mod settings;
mod shortcuts;
mod scripts;
mod ship;
mod visual;
mod sidebar;
mod surface;
pub(crate) mod team;
mod terminal;

pub(crate) use compose::{Drawer, TranscriptOpts};
pub(crate) use panel::{Tab, Workspace};

use crate::bridge::{Bridge, Cmd, UiEvent};
use crate::model::{Change, Connection, Entry, Model, Open, Rect, SidebarLayout, Want, ago, grid, grid_cols, grid_step, project_name, wants, wants_since};
use crate::ui::Show;
use crate::motion::{PANEL, SMOOTH, Spring, Springs, Ticker, fly};
use crate::theme::{self, Palette, Type, Typeset as _};
use gpui_kit::base::{InteractiveElementExt as _, MotionReveal};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::message_scroller::{MessageScroller, MessageScrollerState};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tessel_proto::activity::summarize_tool;
use tessel_proto::{
    Attachment, AttentionReason, ItemBody, ItemId, Millis, ModelInfo, NoticeLevel, PermissionDecision, PermissionRequest, RequestId,
    RunState, SessionId, SessionSummary, ToolStatus,
};
#[cfg(feature = "rich")]
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
#[cfg(feature = "rich")]
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// how the app was asked to start.
#[derive(Default)]
pub struct Launch {
    /// open the session whose id starts with this.
    pub open: Option<String>,
    /// start with the sidebar and inspector hidden.
    pub focus: bool,
    /// force light (`Some(false)`) or dark (`Some(true)`) instead of following the system.
    pub dark: Option<bool>,
    /// start on the overview of all sessions.
    pub overview: bool,
    /// start with the workspace panel open on this tab.
    pub panel: Option<String>,
    /// open this file in the panel's editor once a session is showing.
    pub file: Option<String>,
    /// run every transition once, print how the frames went, and quit.
    pub bench_motion: bool,
    /// pour output through a terminal pane, print how the frames went, and quit.
    pub bench_term: bool,
    /// measure startup: print how long until the first frame that shows
    /// sessions from the daemon, then quit. counted from this instant.
    pub bench_from: Option<Instant>,
    /// the layout file to draw from and watch. without one the window uses
    /// the default layout and never looks at the disk (tests rely on that).
    pub ui: Option<PathBuf>,
}

/// a divider being dragged.
pub(crate) struct Drag {
    /// the drawer whose edge it is.
    drawer: String,
    start_x: f32,
    start_w: f32,
    /// the last two pointer samples, for the speed at release.
    last: (f32, Instant),
    velocity: f32,
}

pub struct Shell {
    pub(crate) renders: u64,
    pub(crate) render_us: u64,
    pub(crate) transcripts: std::cell::RefCell<HashMap<(SessionId, EntityId), Entity<compose::TranscriptView>>>,
    pub(crate) tick: Entity<compose::Tick>,
    pub(crate) parts: std::cell::RefCell<HashMap<&'static str, Entity<part::Part>>>,
    pub(crate) runs_w: Rc<std::cell::Cell<f32>>,
    pub(crate) stage_w: Rc<std::cell::Cell<f32>>,
    pub(crate) map_w: Rc<std::cell::Cell<f32>>,
    pub(crate) decisions_kept: HashSet<String>,
    pub(crate) snoozing: Option<later::Later>,
    pub(crate) show_snoozed: bool,
    pub(crate) model: Model,
    bridge: Bridge,
    /// the colours in use. a cell because drawing swaps it for a while: a
    /// part of the layout on a background the theme didn't plan for is drawn
    /// with inks made for that background.
    pub(crate) palette: std::cell::Cell<Palette>,
    /// the fill of the node being drawn, resolved before its inks were swapped.
    bg_now: std::cell::Cell<Option<Hsla>>,
    pub(crate) scroller: Entity<MessageScrollerState>,
    pub(crate) composer: Entity<gpui_kit::component::input::TextareaState>,
    /// the project a new session starts in, when one was picked; otherwise
    /// the latest (see `new_folder`).
    pub(crate) new_project: Option<String>,
    pub(crate) new_prompt: Entity<InputState>,
    pub(crate) new_worktree: bool,
    pub(crate) starts: starts::Picking,
    pub(crate) to_fix: to_fix::ToFix,
    /// Start was pressed: the session is being made (a worktree can take a while).
    pub(crate) creating: Option<Instant>,
    /// whether a folder is in a git repository, as the daemon said; `None`
    /// while it's being asked. a folder that isn't one can't have a worktree.
    pub(crate) folder_git: std::cell::RefCell<HashMap<String, Option<bool>>>,
    /// the folder last asked about: the answer doesn't name it.
    folder_asked: std::cell::RefCell<Option<String>>,
    show_new: bool,
    pub(crate) new_model: Option<String>,

    // the layout, from ui.json, and the state it implies.
    pub(crate) ui: Rc<crate::ui::Ui>,
    ui_path: Option<PathBuf>,
    ui_stamp: Option<std::time::SystemTime>,
    /// what is wrong with the layout file, while something is.
    pub(crate) ui_error: Option<String>,
    forced_dark: Option<bool>,
    /// the side panels, each with a width it wants when open and a spring for the width it has now.
    pub(crate) drawers: Vec<Drawer>,
    /// the drawer the workspace panel is in, if it is in one.
    panel_drawer: Option<String>,
    has_panel: bool,
    pub(crate) panel_tabs: Vec<Tab>,
    transcript_opts: TranscriptOpts,
    sessions_trace: bool,
    // the settings page.
    settings_open: bool,
    /// which page of settings is showing.
    pub(crate) settings_section: &'static str,
    focus_settings: bool,
    settings_focus: FocusHandle,
    confirm_reset: bool,
    /// what is typed in the model picker's search.
    pub(crate) model_search: Entity<InputState>,
    drag: Option<Drag>,
    // panes: which are folded away, where each is drawn, the room they have,
    // the gaps between them and the one being dragged.
    pub(crate) pane_folded: HashMap<String, bool>,
    pane_fx: HashMap<String, panes::PaneFx>,
    pub(crate) pane_area: Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    pane_gaps: Vec<(Vec<usize>, usize, crate::ui::Axis, Rect, (f32, f32), f32)>,
    pane_drag: Option<panes::PaneDrag>,
    /// how tall the file tree is above an open file, and the drag changing it (pointer y, height then).
    pub(crate) tree_h: f32,
    pub(crate) tree_drag: Option<(f32, f32)>,
    /// redrawing on the display's frames for the working rings, and when it last did.
    spinning: bool,
    spun_at: Option<Instant>,
    /// the pane last clicked in: the one keys act on.
    pub(crate) pane_focus: Option<String>,
    /// the conversation pane typing goes to. its chat is `model.open`.
    pub(crate) chat_pane: Option<String>,
    /// every other conversation pane: the chat it holds, and its own scroll.
    pub(crate) views: HashMap<String, chats::ChatView>,
    /// half-written messages, one per chat, so every pane showing a chat
    /// shares its draft and moving between chats keeps each one.
    pub(crate) drafts: HashMap<SessionId, String>,
    pub(crate) unsent: unsent::Unsent,
    pub(crate) unsent_waits: Option<gpui_kit::Task<()>>,
    /// pictures and promised files dropped on the window, handed over as paths
    /// (see `drops`); installed once the window has its view.
    drops: Option<tokio::sync::mpsc::UnboundedSender<Vec<PathBuf>>>,
    /// when each session's last turn ended, for the green that fades under glass.
    pub(crate) done_at: HashMap<SessionId, Millis>,
    /// a draft to put in the message box at the next frame (it needs the window).
    pub(crate) draft_to_set: Option<String>,
    /// put the cursor in the message box at the next frame.
    pub(crate) focus_composer_next: bool,
    /// the chats other panes show, as last told to the daemon.
    pub(crate) followed: Vec<SessionId>,
    /// chats you were in lately, or are pointing at: kept followed, so going to one is instant.
    pub(crate) warm: Vec<SessionId>,
    /// the chat under the pointer, about to be warmed if it stays there.
    pub(crate) warming: Option<SessionId>,
    /// the chat the focused pane is waiting on a snapshot of.
    pub(crate) awaiting: Option<SessionId>,
    /// each workspace's scripts and first port, by folder, as the daemon said.
    pub(crate) scripts: HashMap<String, (tessel_proto::WorkspaceScripts, u16)>,
    /// workspaces asked about already, and the one being asked about now.
    pub(crate) scripts_tried: HashSet<String>,
    pub(crate) scripts_asked: Option<String>,
    /// each chat's page in the browser, as the pane shows it.
    pub(crate) pages: browser::Pages,
    pub(crate) browser_engine: Option<tessel_proto::BrowserEngine>,
    pub(crate) browser_asked: bool,
    /// the chat whose page is being sent, while a browser pane shows it.
    pub(crate) browser_watching: Option<SessionId>,
    pub(crate) browser_url: Entity<InputState>,
    /// the address last shown, and one to show at the next frame.
    pub(crate) browser_url_from: String,
    pub(crate) browser_url_next: Option<String>,
    pub(crate) browser_focus: FocusHandle,
    pub(crate) browser_show_next: bool,
    /// lay out the panes visual mode is watched in, at the next frame.
    pub(crate) visual_panes_next: bool,
    /// a file to put the caret in when it opens: the session, its path, line and column (from 1).
    pub(crate) file_caret: Option<(SessionId, String, u32, u32)>,
    /// the window's own view, when pages are shown natively in it (see `webview`).
    pub(crate) native_view: Option<usize>,
    /// this window's own view, whichever window a command arrives with.
    pub(crate) main_view: Option<usize>,
    /// what's to be done to pages at the next frame, and pages being made.
    pub(crate) page_calls: Vec<browser::PageCall>,
    pub(crate) page_opening: HashSet<SessionId>,
    pub(crate) browser_moved: Option<Instant>,
    /// the account's usage limits, as the daemon last said.
    pub(crate) usage: Vec<tessel_proto::UsageWindow>,
    /// a ship step under way, and what the last one did.
    pub(crate) shipping: bool,
    pub(crate) shipped: Option<Result<(String, Option<String>), String>>,
    pub(crate) last_ship: Option<tessel_proto::ShipStep>,
    pub(crate) teaching: bool,
    pub(crate) rulebook: Option<(SessionId, tessel_proto::proof::Rulebook)>,
    /// the files were just put back to before a turn: the result line offers to undo it.
    pub(crate) rewound: bool,
    /// words to add to the message box at the next frame (a pick from the page).
    pub(crate) draft_append: Option<String>,
    /// a file pressed in the tree, and where: moved far enough, it's dragged out.
    pub(crate) file_drag_from: Option<(String, Point<Pixels>)>,
    /// bring the browser pane up at the next frame (the agent opened a page).
    reveal_browser: bool,
    /// the same, for the new-session box.
    pub(crate) new_append: Option<String>,
    /// Settings → Scripts, while it's showing.
    pub(crate) scripts_form: Option<scripts::ScriptsForm>,
    /// the pane maximized over the others, if one is.
    pub(crate) pane_zoom: Option<String>,
    /// a pane being carried by its grip.
    pane_move: Option<panes::PaneMove>,
    /// the window's own focus, held when nothing inside has it, so keys always arrive.
    root_focus: FocusHandle,
    /// window commands scripts sent, run on the next frame (they need the window).
    ui_calls: Vec<(u64, String, serde_json::Value)>,
    /// someone listens to what this window publishes.
    ui_watched: bool,
    /// a Surfaces pane is on screen, so pane surfaces live there, not in the chat.
    surfaces_docked: bool,
    /// the daemon's own settings; none until it says (or if it's too old to).
    pub(crate) daemon_settings: Option<tessel_proto::DaemonSettings>,
    pub(crate) notify: Option<tessel_proto::Notify>,
    time_scroll: ScrollHandle,
    recording: Option<shortcuts::Recording>,
    pub(crate) shortcut_search: Entity<InputState>,
    #[cfg(test)]
    pub(crate) told: Vec<(String, String, bool)>,
    /// terminals the daemon runs, as this window draws them.
    terms: HashMap<tessel_proto::term::TermId, terminal::TermCell>,
    /// which terminal a pane shows, per open session.
    pane_terms: HashMap<(String, Option<SessionId>), tessel_proto::term::TermId>,
    /// panes waiting on a terminal the daemon is starting for them.
    term_opening: std::collections::HashSet<(String, Option<SessionId>)>,
    /// a terminal pane that takes the keys as soon as its shell is up.
    term_focus: Option<String>,
    git: git::GitView,
    procs: procs::ProcsView,
    pub(crate) hosts: hosts::HostsView,
    bench_term: Option<terminal::BenchTerm>,
    /// a theme being tried on: drawn, not written.
    theme_preview: Option<String>,
    /// the preview is the palette's: closing it takes it off.
    theme_preview_by_palette: bool,
    /// the commit went in: the message box empties (it needs a window to).
    git_clear_message: bool,
    /// the new-session box empties once its session exists (that needs a window).
    clear_new_prompt: bool,
    /// a message written for what's staged, for the message box.
    git_suggestion: Option<String>,
    pub(crate) palette_ui: palette::PaletteState,
    pub(crate) remarks: remarks::Remarks,
    pub(crate) allowed: Vec<tessel_proto::Allowed>,
    /// the pointer is over the transcript's message rail.
    rail_open: bool,
    // making or cloning a project.
    sheet: Option<projects::Sheet>,
    focus_sheet: bool,
    sheet_focus: FocusHandle,
    pub(crate) sheet_error: Option<String>,
    /// bringing this mac's GitHub sign-in to the box, for a clone that wanted one.
    pub(crate) bringing_github: bool,
    making: bool,
    project_name: Entity<InputState>,
    project_parent: Entity<InputState>,
    pub(crate) task_title: Entity<gpui_kit::component::input::TextareaState>,
    pub(crate) board_attachments: Vec<Attachment>,
    pub(crate) board_files: Vec<String>,
    pub(crate) board_project: Option<String>,
    pub(crate) stage_pick: Option<String>,
    pub(crate) factory_view: bool,
    pub(crate) stage_diff_for: Option<String>,
    pub(crate) stage_diff_parts: Vec<tessel_proto::FileDiff>,
    pub(crate) stage_diff: Option<Entity<gpui_kit::component::diff::DiffState>>,
    pub(crate) stage_shot: usize,
    pub(crate) stage_open: HashSet<String>,
    pub(crate) goal: goal::GoalView,
    pub(crate) stage_swatch: Option<usize>,
    pub(crate) board_land: Option<String>,
    pub(crate) board_branch: Entity<InputState>,
    pub(crate) board_issues: Option<(String, Result<Vec<tessel_proto::task::IssueInfo>, String>)>,
    pub(crate) issues_loading: bool,
    pub(crate) board_rules: Option<(String, Option<Result<tessel_proto::proof::Rulebook, String>>)>,
    pub(crate) board_teach: Entity<InputState>,
    pub(crate) key_inputs: keys::KeyForm,
    pub(crate) calendar_inputs: calendar::CalendarForm,
    pub(crate) calendar: tessel_proto::calendar::Calendar,
    pub(crate) profile_inputs: profile::ProfileForm,
    pub(crate) profile: Option<tessel_proto::profile::Profile>,
    pub(crate) profile_fill: Option<String>,
    pub(crate) profile_found: Option<Vec<tessel_proto::profile::FoundServer>>,
    pub(crate) settings_adding: Option<&'static str>,
    pub(crate) map_places: map::Places,
    pub(crate) zoom: Option<map::Zoom>,
    pub(crate) keys: Option<(Vec<tessel_proto::keys::KeyInfo>, Vec<tessel_proto::keys::KeyUse>)>,
    pub(crate) task_change: Entity<InputState>,
    pub(crate) checkup: Option<(String, Option<Result<usize, String>>)>,
    pub(crate) account: Option<tessel_proto::Account>,
    pub(crate) talk_input: Entity<InputState>,
    pub(crate) runs_query: Entity<InputState>,
    pub(crate) runs_filter: stage::RunsFilter,
    pub(crate) talk_focus: bool,
    pub(crate) factory_said: Option<(bool, String)>,
    pub(crate) foreman: Option<SessionId>,
    pub(crate) task_events: std::collections::VecDeque<tessel_proto::task::TaskEvent>,
    pub(crate) slack_channels: Option<Result<Vec<tessel_proto::SlackChannel>, String>>,
    pub(crate) slack_channel: Option<String>,
    pub(crate) slack_asked_ms: u64,
    pub(crate) slack_since: &'static str,
    pub(crate) slack_note: Entity<InputState>,
    pub(crate) slack_run: Option<Option<Result<slack::SlackRun, String>>>,
    pub(crate) select_w: std::cell::RefCell<std::collections::HashMap<&'static str, std::rc::Rc<std::cell::Cell<f32>>>>,
    pub(crate) tasks: Vec<tessel_proto::task::Task>,
    pub(crate) changing_task: Option<String>,
    pub(crate) dropping_task: bool,
    pub(crate) metrics: Option<tessel_proto::views::Metrics>,
    pub(crate) shots: std::collections::HashMap<String, Option<std::sync::Arc<gpui_kit::Image>>>,
    /// a folder on a dev box, being browsed: where, its folders, whether it's a repository.
    pub(crate) host_folders: Option<Result<(String, Vec<String>, bool), String>>,
    github_repo: Entity<InputState>,
    template: projects::Template,
    github_private: bool,
    /// what a session is being renamed to, and which one.
    rename_input: Entity<InputState>,
    pub(crate) renaming: Option<SessionId>,
    pub(crate) menu_on: Option<SessionId>,
    pub(crate) pane_page: &'static str,

    // the workspace panel, for the open session. what it showed for other
    // sessions is parked, so coming back finds the same file and any edits.
    pub(crate) ws: Workspace,
    pub(crate) ws_session: Option<SessionId>,
    ws_parked: HashMap<SessionId, Workspace>,

    /// files that will go with the next message.
    pub(crate) attachments: Vec<Attachment>,
    pub(crate) queued_files: Vec<(SessionId, String, Vec<Attachment>)>,
    /// which changes the changes list shows: "all" uncommitted, this "session"'s, or the last "turn"'s.
    pub(crate) changes_scope: &'static str,
    /// narrows the changes list by path.
    pub(crate) changes_search: Entity<InputState>,
    /// the felt under the window, once drawn.
    pub(crate) felt: backdrop::Shared,
    pub(crate) field_img: backdrop::Shared,
    /// pasted and attached pictures, decoded once: by where their bytes live.
    pub(crate) thumbs: std::cell::RefCell<HashMap<(usize, usize), Arc<Image>>>,
    /// how many images have been pasted, to name the next one.
    pasted: u32,
    /// the models the agent offers. asked for once connected.
    pub(crate) models: Vec<ModelInfo>,
    /// the agent's slash commands, for the composer's `/` menu.
    pub(crate) slash_commands: Vec<tessel_proto::SlashCommand>,
    /// the row chosen in the composer's `/` or `@` menu.
    pub(crate) mention_sel: usize,
    /// escape closed the menu for exactly this text; typing opens it again.
    pub(crate) mention_dismissed: Option<String>,
    /// finished thoughts the user has opened to read in full.
    thoughts_open: HashSet<ItemId>,
    /// tool calls whose output has been opened: folded, like thoughts, until clicked.
    tools_open: HashSet<ItemId>,
    /// diagrams and formulas already drawn, by appearance and source. drawing
    /// happens while a row is being laid out, hence the cell.
    #[cfg(feature = "rich")]
    drawn: RefCell<HashMap<(bool, bool, String), Drawn>>,

    // the sidebar as currently drawn, and rows still travelling to their places.
    shown: SidebarLayout,
    row_fx: Springs<SessionId>,
    /// the pointer is resting on the list, so rows hold their places.
    sidebar_hovered: bool,

    // the overview: every session as a card. each card is a frame that flies
    // between its sidebar row and its place in the grid.
    overview: bool,
    /// how present the overview is, 0 to 1.
    overview_fade: Spring,
    /// each card's frame: x, y, width, height.
    cards: HashMap<SessionId, [Spring; 4]>,
    card_order: Vec<SessionId>,
    /// the card the arrow keys are on.
    overview_cursor: usize,
    overview_focus: FocusHandle,
    /// the overview just opened and should take the keyboard.
    focus_overview: bool,
    /// the window's size as of the last frame, in points.
    viewport: (f32, f32),
    /// how long the display gives each frame, in milliseconds.
    refresh_ms: f32,

    /// how far open the prompt bar is, 0 to 1.
    prompt_open: Spring,
    /// what the prompt bar showed last, so it can close gracefully after the
    /// request it was showing has gone.
    prompt_ghost: Vec<PermissionRequest>,

    ticker: Ticker,
    window_active: bool,
    pub(crate) error: Option<String>,
    notice: notice::Notice,
    notice_hovered: bool,
    /// the session whose delete button has been pressed once. deleting takes two presses.
    pub(crate) confirm_delete: Option<SessionId>,
    pub(crate) deleted: Vec<tessel_proto::DeletedSession>,
    pub(crate) workflows: Vec<tessel_proto::Workflow>,
    pub(crate) wf_form: Option<workflows::WfForm>,
    pub(crate) wf_last: HashMap<String, std::collections::BTreeMap<String, tessel_proto::Pick>>,
    pub(crate) doc_view: Option<(String, Option<String>)>,
    pub(crate) authoring: bool,
    pub(crate) down_since: Option<Instant>,
    pub(crate) earlier_for: Option<SessionId>,
    pub(crate) fullscreen: bool,
    pub(crate) work_open: std::collections::HashSet<ItemId>,
    pub(crate) chat_pictures: std::cell::RefCell<HashMap<(SessionId, String), Picture>>,
    pub(crate) doc_reveal: bool,
    pub(crate) ask_drafts: std::rc::Rc<std::cell::RefCell<HashMap<(String, String), serde_json::Value>>>,
    pub(crate) ask_inputs: std::rc::Rc<std::cell::RefCell<HashMap<(String, String), Entity<InputState>>>>,
    pub(crate) confirm_purge: Option<SessionId>,
    /// answers picked so far for a question that has several parts.
    answers: HashMap<RequestId, serde_json::Map<String, serde_json::Value>>,
    open_on_launch: Option<String>,
    panel_on_launch: Option<String>,
    file_on_launch: Option<String>,
    overview_on_launch: bool,
    /// set while the motion benchmark runs: which transition is being
    /// measured, and when each frame started and whether it was mid-animation.
    bench: Option<(&'static str, Vec<(&'static str, Instant, bool)>)>,
    /// frames drawn during the benchmark while the window was not in front.
    /// the system slows a background window to 30 frames a second, so any of
    /// these make the measurement meaningless.
    bench_inactive_frames: usize,
    bench_on_launch: bool,
    bench_from: Option<Instant>,
    have_sessions: bool,
    _subscriptions: Vec<Subscription>,
    _tasks: Vec<Task<()>>,
}

/// a drawn picture and its natural size, or why it could not be drawn.
#[cfg(feature = "rich")]
type Drawn = Result<(Arc<Image>, f32, f32), String>;

pub(crate) fn now_ms() -> Millis {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as Millis).unwrap_or(0)
}

impl Shell {
    pub fn new(
        bridge: Bridge,
        mut events: mpsc::UnboundedReceiver<UiEvent>,
        launch: Launch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let forced = launch.dark;
        let (ui, ui_stamp, ui_error) = match &launch.ui {
            Some(path) => {
                let (loaded, stamp) = compose::load_ui(path);
                match loaded {
                    Ok(ui) => (ui, stamp, None),
                    Err(e) => (crate::ui::Ui::default_layout(), stamp, Some(e)),
                }
            }
            None => (crate::ui::Ui::default_layout(), None, None),
        };
        let palette = theme::apply(forced, &ui.theme, window, cx);
        let scroller = cx.new(|cx| MessageScrollerState::new(0, cx));
        // three lines to start, growing with what's written; return sends, shift-return is a new line.
        let composer = cx.new(|cx| gpui_kit::component::input::TextareaState::new(window, cx).auto_grow(3, 12).submit_on_enter(true).placeholder("Ask, or tell the agent what to do…"));
        let new_prompt = cx.new(|cx| InputState::new(window, cx).placeholder("Describe a task"));
        let starts = starts::Picking::new(window, cx);
        let model_search = cx.new(|cx| InputState::new(window, cx).placeholder("Search models"));
        let project_name = cx.new(|cx| InputState::new(window, cx).placeholder("my-project"));
        let rename_input = cx.new(|cx| InputState::new(window, cx));
        let browser_url = cx.new(|cx| InputState::new(window, cx).placeholder("Search or type an address"));
        let palette_ui = palette::PaletteState::new(window, cx);
        let remarks = remarks::Remarks::new(window, cx);
        let palette_input = palette_ui.input.clone();
        let shortcut_search = cx.new(|cx| InputState::new(window, cx).placeholder("Search shortcuts"));
        let changes_search = cx.new(|cx| InputState::new(window, cx).placeholder("Filter files"));
        let projects_home = std::env::var("TESSEL_PROJECTS").unwrap_or_else(|_| "~/tessel/projects".into());
        let project_parent = cx.new(|cx| InputState::new(window, cx).default_value(projects_home));
        let github_repo = cx.new(|cx| InputState::new(window, cx).placeholder("owner/repo"));
        let board_teach = cx.new(|cx| InputState::new(window, cx).placeholder("Something every change should follow, like \"use the design system in docs/design.md\"…"));
        let task_title = cx.new(|cx| gpui_kit::component::input::TextareaState::new(window, cx).auto_grow(1, 10).submit_on_enter(true).placeholder("Describe a change, paste a list or a spec, or an issue like #42…"));
        let key_inputs = keys::KeyForm::new(window, cx);
        let calendar_inputs = calendar::CalendarForm::new(window, cx);
        let profile_inputs = profile::ProfileForm::new(window, cx);
        let task_change = cx.new(|cx| InputState::new(window, cx).placeholder("What to change"));
        let slack_note = cx.new(|cx| InputState::new(window, cx).placeholder("Anything to focus on, like only checkout bugs since Monday"));
        let talk_input = cx.new(|cx| InputState::new(window, cx).placeholder("Ask tessel to build, fix or find something"));
        let runs_query = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));

        // the `/` and `@` menus get their keys before the message box does:
        // here bindings (return sends, arrows move) run ahead of key listeners.
        let menu_keys = {
            let (me, composer) = (cx.entity().downgrade(), composer.clone());
            cx.intercept_keystrokes(move |ev, window, cx| {
                if ev.keystroke.modifiers.modified() || !composer.focus_handle(cx).is_focused(window) {
                    return;
                }
                let key = ev.keystroke.key.clone();
                if me.update(cx, |this, cx| this.mention_key(&key, window, cx)).unwrap_or(false) {
                    cx.stop_propagation();
                }
            })
        };
        let git = git::GitView::new(window, cx);
        let subscriptions = vec![
            cx.subscribe_in(&git.message, window, |_, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            }),
            menu_keys,
            // the changes list narrows as you type.
            cx.subscribe_in(&shortcut_search, window, |_, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.subscribe_in(&changes_search, window, |_, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.subscribe_in(&task_title, window, |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, secondary } = ev {
                    this.add_task(*secondary, window, cx);
                }
                if let InputEvent::Change = ev {
                    cx.notify();
                }
            }),
            cx.subscribe_in(&runs_query, window, |_, _, ev: &InputEvent, _, cx| {
                if let InputEvent::Change = ev {
                    cx.notify();
                }
            }),
            cx.subscribe_in(&talk_input, window, |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.talk_send(window, cx);
                }
                if let InputEvent::Change = ev {
                    cx.notify();
                }
            }),
            cx.subscribe_in(&task_change, window, |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.change_task(window, cx);
                }
            }),
            cx.subscribe_in(&remarks.input, window, |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = ev {
                    this.keep_remark(window, cx);
                }
                if let InputEvent::Change = ev {
                    cx.notify();
                }
            }),
            cx.subscribe_in(&composer, window, |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = ev {
                    this.send(window, cx);
                }
                if let InputEvent::Change = ev {
                    this.save_unsent_soon(cx);
                    cx.notify();
                }
            }),
            cx.subscribe_in(&new_prompt, window, |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, secondary } = ev {
                    let text = this.new_prompt.read(cx).value().to_string();
                    match this.workflow_for(&text).map(|w| w.id.clone()).filter(|_| !*secondary) {
                        Some(id) => {
                            if let Err(e) = this.open_workflow(&id, window, cx) {
                                this.error = Some(e);
                            }
                        }
                        None => this.create(window, cx),
                    }
                }
            }),
            // the palette: typing searches, return runs.
            cx.subscribe_in(&palette_input, window, |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    this.palette_ui_reset();
                    this.palette_ask_said(cx);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.palette_confirm(window, cx),
                _ => {}
            }),
            // an address goes in with return.
            cx.subscribe_in(&browser_url, window, |this, input, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    let url = input.read(cx).value().trim().to_owned();
                    if !url.is_empty()
                        && let Some(session) = this.model.open.as_ref().map(|o| o.id)
                    {
                        this.browser_act(session, tessel_proto::BrowserAct::Navigate { url }, cx);
                        window.focus(&this.browser_focus, cx);
                    }
                }
            }),
            cx.subscribe_in(&rename_input, window, |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev
                    && let Some(id) = this.renaming.take()
                {
                    this.rename_session(id, cx);
                    // the menu closes once the name is in.
                    window.focus(&this.root_focus, cx);
                }
            }),
            // what a project will be called shows as it is typed.
            cx.subscribe_in(&project_name, window, |_, _, ev: &InputEvent, _, cx| {
                if let InputEvent::Change = ev {
                    cx.notify();
                }
            }),
            cx.subscribe_in(&github_repo, window, |_, _, ev: &InputEvent, _, cx| {
                if let InputEvent::Change = ev {
                    cx.notify();
                }
            }),
            // the model list filters as you type.
            cx.subscribe_in(&starts.search, window, |_, _, ev: &InputEvent, _, cx| {
                if let InputEvent::Change = ev {
                    cx.notify();
                }
            }),
            cx.subscribe_in(&model_search, window, |_, _, ev: &InputEvent, _, cx| {
                if let InputEvent::Change = ev {
                    cx.notify();
                }
            }),
            // light and dark follow the system, live.
            cx.observe_window_appearance(window, move |this, window, cx| {
                this.palette.set(theme::apply(forced, &this.ui.theme, window, cx));
                cx.notify();
            }),
        ];

        Self::hear_notifications(window, cx);

        // the bridge thread hands us events; apply everything that has
        // arrived, then repaint once. a burst of tokens is one frame, not hundreds.
        let pump = cx.spawn_in(window, async move |this, cx| {
            while let Some(first) = events.recv().await {
                let mut batch = vec![first];
                while batch.len() < 4096
                    && let Ok(more) = events.try_recv()
                {
                    batch.push(more);
                }
                let alive = in_window(&this, cx, |this, window, cx| {
                    for ev in batch {
                        this.apply(ev, cx);
                    }
                    this.want_shots();
                    // commands from scripts run as soon as they arrive, with the window to hand.
                    if !this.ui_calls.is_empty() {
                        this.run_ui_calls(window, cx);
                    }
                    // and an agent's browser steps: not at the next frame, which a
                    // window behind others (or on another space) may never draw.
                    if !this.page_calls.is_empty() && this.native_view.is_some() {
                        this.sync_native(cx);
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        // the working glyph steps while anything works, and the window is left
        // alone when nothing does.
        // the working rings turn on the display's own frames, so they move evenly; this
        // only starts them (and restarts them should they stop) when something works.
        let beat = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(BEAT_MS)).await;
                let alive = in_window(&this, cx, |this, window, cx| {
                    if this.wants_spin() {
                        this.spin(window, cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        // "waiting 4m" has to keep counting with nothing else happening, and
        // a saved layout file should show up without anything else happening.
        let clock = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let alive = in_window(&this, cx, |this, window, cx| {
                    this.workspace_tick();
                    this.procs_tick();
                    this.notice_tick();
                    this.goal_tick(window);
                    if now_ms() / 1000 % 60 == 0 {
                        this.metrics_tick();
                    }
                    this.poll_ui(window, cx);
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        });

        let mut this = Self {
            model: Model::default(),
            bridge,
            palette: std::cell::Cell::new(palette),
            bg_now: std::cell::Cell::new(None),
            scroller,
            composer,
            new_project: std::env::var("TESSEL_DEFAULT_CWD").ok().filter(|d| !d.is_empty()),
            new_prompt,
            // each session in a workspace of its own, where the folder allows.
            new_worktree: true,
            starts,
            to_fix: Default::default(),
            creating: None,
            folder_git: Default::default(),
            folder_asked: Default::default(),
            show_new: true,
            new_model: None,
            ui: Rc::new(crate::ui::Ui::default_layout()),
            ui_path: launch.ui.clone(),
            ui_stamp,
            ui_error,
            forced_dark: forced,
            drawers: Vec::new(),
            panel_drawer: None,
            has_panel: false,
            panel_tabs: Tab::ALL.to_vec(),
            transcript_opts: TranscriptOpts::default(),
            sessions_trace: true,
            settings_open: false,
            settings_section: "appearance",
            focus_settings: false,
            settings_focus: cx.focus_handle(),
            confirm_reset: false,
            model_search,
            drag: None,
            pane_folded: HashMap::new(),
            pane_fx: HashMap::new(),
            pane_area: Rc::new(std::cell::Cell::new(None)),
            pane_gaps: Vec::new(),
            pane_drag: None,
            tree_h: 220.,
            spinning: false,
            spun_at: None,
            tree_drag: None,
            pane_focus: None,
            chat_pane: None,
            views: HashMap::new(),
            drafts: HashMap::new(),
            unsent: Default::default(),
            unsent_waits: None,
            done_at: HashMap::new(),
            drops: None,
            draft_to_set: None,
            focus_composer_next: false,
            followed: Vec::new(),
            warm: Vec::new(),
            warming: None,
            awaiting: None,
            scripts: HashMap::new(),
            scripts_tried: HashSet::new(),
            scripts_asked: None,
            scripts_form: None,
            pages: HashMap::new(),
            browser_engine: None,
            browser_asked: false,
            browser_watching: None,
            browser_url: browser_url.clone(),
            browser_url_from: String::new(),
            browser_url_next: None,
            browser_focus: cx.focus_handle(),
            browser_show_next: false,
            visual_panes_next: false,
            file_caret: None,
            native_view: browser::native_host(window),
            main_view: browser::view_of(window),
            page_calls: Vec::new(),
            page_opening: HashSet::new(),
            browser_moved: None,
            draft_append: None,
            reveal_browser: false,
            file_drag_from: None,
            new_append: None,
            shipping: false,
            usage: Vec::new(),
            shipped: None,
            last_ship: None,
            teaching: false,
            rulebook: None,
            rewound: false,
            pane_zoom: None,
            pane_move: None,
            root_focus: cx.focus_handle(),
            ui_calls: Vec::new(),
            ui_watched: false,
            surfaces_docked: false,
            daemon_settings: None,
            notify: None,
            time_scroll: ScrollHandle::new(),
            recording: None,
            shortcut_search,
            #[cfg(test)]
            told: Vec::new(),
            terms: HashMap::new(),
            pane_terms: HashMap::new(),
            term_opening: Default::default(),
            term_focus: None,
            git,
            procs: procs::ProcsView::default(),
            hosts: hosts::HostsView::new(tessel_proto::local::home()),
            bench_term: launch.bench_term.then(terminal::BenchTerm::default),
            theme_preview: None,
            theme_preview_by_palette: false,
            git_clear_message: false,
            clear_new_prompt: false,
            git_suggestion: None,
            palette_ui,
            remarks,
            allowed: Vec::new(),
            rail_open: false,
            sheet: None,
            focus_sheet: false,
            sheet_focus: cx.focus_handle(),
            sheet_error: None,
            bringing_github: false,
            making: false,
            project_name,
            project_parent,
            task_title,
            board_attachments: Vec::new(),
            board_files: Vec::new(),
            key_inputs,
            calendar_inputs,
            calendar: Default::default(),
            profile_inputs,
            profile: None,
            profile_fill: None,
            profile_found: None,
            settings_adding: None,
            map_places: Default::default(),
            zoom: None,
            keys: None,
            task_change,
            checkup: None,
            account: None,
            talk_input,
            runs_query,
            runs_filter: stage::RunsFilter::Active,
            talk_focus: false,
            factory_said: None,
            foreman: None,
            task_events: Default::default(),
            slack_channels: None,
            slack_channel: None,
            slack_asked_ms: 0,
            slack_since: "last",
            slack_note,
            slack_run: None,
            select_w: Default::default(),
            tasks: Vec::new(),
            changing_task: None,
            dropping_task: false,
            metrics: None,
            board_project: None,
            stage_pick: None,
            factory_view: false,
            stage_diff_for: None,
            stage_diff_parts: Vec::new(),
            stage_diff: None,
            stage_open: HashSet::new(),
            goal: Default::default(),
            stage_shot: 0,
            stage_swatch: None,
            board_land: None,
            board_branch: cx.new(|cx| InputState::new(window, cx).placeholder("Branch name")),
            board_issues: None,
            issues_loading: false,
            board_rules: None,
            board_teach,
            shots: Default::default(),
            host_folders: None,
            github_repo,
            template: projects::Template::default(),
            github_private: false,
            rename_input: rename_input.clone(),
            renaming: None,
            menu_on: None,
            pane_page: "",
            ws: Workspace::default(),
            ws_session: None,
            ws_parked: HashMap::new(),
            attachments: Vec::new(),
            queued_files: Vec::new(),
            changes_scope: "all",
            changes_search,
            felt: Default::default(),
            field_img: Default::default(),
            thumbs: Default::default(),
            pasted: 0,
            models: Vec::new(),
            slash_commands: Vec::new(),
            mention_sel: 0,
            mention_dismissed: None,
            thoughts_open: HashSet::new(),
            tools_open: HashSet::new(),
            #[cfg(feature = "rich")]
            drawn: RefCell::new(HashMap::new()),
            shown: SidebarLayout::default(),
            row_fx: Springs::points(),
            sidebar_hovered: false,
            overview: false,
            overview_fade: Spring::unit(0.0),
            cards: HashMap::new(),
            card_order: Vec::new(),
            overview_cursor: 0,
            overview_focus: cx.focus_handle(),
            focus_overview: false,
            viewport: (1180.0, 780.0),
            refresh_ms: 1000.0 / 60.0,
            prompt_open: Spring::unit(0.0),
            prompt_ghost: Vec::new(),
            ticker: Ticker::default(),
            window_active: true,
            error: None,
            notice: notice::Notice::default(),
            notice_hovered: false,
            confirm_delete: None,
            deleted: Vec::new(),
            workflows: Vec::new(),
            wf_form: None,
            wf_last: HashMap::new(),
            doc_view: None,
            authoring: false,
            down_since: None,
            earlier_for: None,
            fullscreen: false,
            work_open: Default::default(),
            chat_pictures: Default::default(),
            doc_reveal: false,
            ask_drafts: Default::default(),
            ask_inputs: Default::default(),
            confirm_purge: None,
            answers: HashMap::new(),
            open_on_launch: launch.open,
            panel_on_launch: launch.panel,
            file_on_launch: launch.file,
            overview_on_launch: launch.overview,
            bench: None,
            bench_inactive_frames: 0,
            renders: 0,
            render_us: 0,
            transcripts: Default::default(),
            tick: cx.new(|_| compose::Tick),
            parts: Default::default(),
            runs_w: Rc::new(std::cell::Cell::new(f32::MAX)),
            stage_w: Rc::new(std::cell::Cell::new(f32::MAX)),
            map_w: Rc::new(std::cell::Cell::new(1000.)),
            decisions_kept: now::load_kept(),
            snoozing: None,
            show_snoozed: false,
            bench_on_launch: launch.bench_motion,
            bench_from: launch.bench_from,
            have_sessions: false,
            _subscriptions: subscriptions,
            _tasks: vec![pump, clock, beat],
        };
        this.adopt_ui(ui);
        this.load_unsent();
        let quitting = cx.on_app_quit(|this, cx| {
            this.save_unsent(cx);
            async {}
        });
        this._subscriptions.push(quitting);
        crate::bind_shortcuts(&this.ui.shortcuts, cx);
        // pages in the window itself: the daemon is told, and their state is
        // looked at a few times a second.
        if this.native_view.is_some() {
            this.cmd(Cmd::BrowserHost);
            let poll = cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_millis(120)).await;
                    let alive = in_window(&this, cx, |this, window, cx| {
                        this.poll_page(cx);
                        this.follow_page_focus(window, cx);
                    });
                    if alive.is_err() {
                        break;
                    }
                }
            });
            this._tasks.push(poll);
        }
        {
            // what's dropped that gpui doesn't take (pictures, promised files) comes here.
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<PathBuf>>();
            this.drops = Some(tx);
            let task = cx.spawn_in(window, async move |this, cx| {
                while let Some(paths) = rx.recv().await {
                    if in_window(&this, cx, |this, window, cx| this.attach_paths(paths, window, cx)).is_err() {
                        break;
                    }
                }
            });
            this._tasks.push(task);
        }
        if launch.focus {
            // only the open session: every drawer starts shut.
            for d in &mut this.drawers {
                d.open = false;
                d.w.snap(0.0);
            }
        }
        this
    }

    /// the sidebar as it is currently drawn. for tests.
    #[cfg(test)]
    pub(crate) fn shown_for_test(&self) -> &SidebarLayout {
        &self.shown
    }

    /// what is typed in the message box. for tests.
    #[cfg(test)]
    pub(crate) fn composer_text(&self, cx: &App) -> String {
        self.composer.read(cx).value().to_string()
    }

    #[cfg(test)]
    pub(crate) fn overview_for_test(&self) -> bool {
        self.overview
    }

    #[cfg(test)]
    pub(crate) fn thought_is_open(&self, id: &ItemId) -> bool {
        self.thoughts_open.contains(id)
    }

    #[cfg(test)]
    pub(crate) fn tool_is_open(&self, id: &ItemId) -> bool {
        self.tools_open.contains(id)
    }

    fn toggle_tool(&mut self, id: ItemId, row: usize, cx: &mut Context<Self>) {
        if !self.tools_open.remove(&id) {
            self.tools_open.insert(id);
        }
        self.scroller.update(cx, |s, cx| s.remeasure_items(row..row + 1, cx));
        cx.notify();
    }

    /// how wide the sidebar is right now. for tests.
    #[cfg(test)]
    pub(crate) fn sidebar_width_for_test(&self) -> f32 {
        self.drawer("sidebar").map_or(0.0, |d| d.w.value())
    }

    fn cmd(&self, cmd: Cmd) {
        let _ = self.bridge.cmds.send(cmd);
    }

    // ---- events from the daemon ------------------------------------------------

    fn apply(&mut self, ev: UiEvent, cx: &mut Context<Self>) {
        // TESSEL_EVENT_LOG: what the daemon's connection brings, as it comes.
        if std::env::var_os("TESSEL_EVENT_LOG").is_some() {
            let what = match &ev {
                UiEvent::Snapshot(s) => format!("snapshot {} ({} items)", s.summary.id, s.items.len()),
                UiEvent::Down(e) => format!("down: {e}"),
                UiEvent::On { host, via } => format!("on {host:?} via {via}"),
                UiEvent::Connected => "connected".into(),
                _ => String::new(),
            };
            if !what.is_empty() {
                eprintln!("tessel event: {what}");
            }
        }
        match ev {
            UiEvent::On { host, via } => self.host_connected(host, via),
            UiEvent::Connected => {
                self.model.connection = Connection::Connected;
                self.down_since = None;
                self.cmd(Cmd::Ask { tag: "usage", req: tessel_proto::Request::Usage });
                self.factory_said = None;
                self.goal_reset();
                if self.factory_on() {
                    self.cmd(Cmd::Ask { tag: "task.events", req: tessel_proto::Request::TaskEvents { since: None, task: None, limit: 300 } });
                    self.ask_foreman(String::new());
                }
                self.ask_deleted();
                self.ask_workflows();
                self.cmd(Cmd::Ask { tag: "tasks", req: tessel_proto::Request::TaskList });
                self.cmd(Cmd::Ask { tag: "metrics", req: tessel_proto::Request::Metrics });
                self.cmd(Cmd::Ask { tag: "calendar", req: tessel_proto::Request::Calendar });
                if self.models.is_empty() {
                    self.cmd(Cmd::Models);
                }
            }
            UiEvent::Models(models, commands) => {
                self.models = models::with_catalogue(models);
                self.slash_commands = commands;
            }
            UiEvent::Git { session, summary } => self.apply_git(session, summary),
            UiEvent::Diff { session, diff } => self.apply_diff(session, diff, cx),
            UiEvent::Dir { session, path, entries } => self.apply_dir(session, path, entries),
            UiEvent::File { session, file } => self.apply_file(session, file),
            UiEvent::Saved { session, path } => self.apply_saved(session, path),
            UiEvent::Pr { session, status } => self.apply_pr(session, status),
            UiEvent::Down(why) => {
                self.down_since.get_or_insert_with(Instant::now);
                self.model.connection = Connection::Down(why);
            }
            UiEvent::Sessions(sessions) => {
                self.have_sessions = true;
                self.model.set_sessions(sessions);
                self.remember_projects();
                self.reflow_sidebar();
                self.mark_open_seen();
                if let Some(prefix) = self.open_on_launch.take() {
                    let hit = self.model.sessions.iter().find(|s| s.id.to_string().starts_with(&prefix)).map(|s| s.id);
                    match hit {
                        Some(id) => self.open(id, cx),
                        None => self.error = Some(format!("No chat starts with {prefix}.")),
                    }
                }
                if std::mem::take(&mut self.overview_on_launch) {
                    self.open_overview(cx);
                }
                if std::mem::take(&mut self.bench_on_launch) {
                    self.start_bench(cx);
                }
            }
            UiEvent::Session(summary) => {
                self.run_updated(&summary);
                let (id, goal, reason, note) = (summary.id, summary.goal.clone(), summary.attention.as_ref().map(|a| a.reason), summary.attention.as_ref().and_then(|a| a.note.clone()));
                let is_open = self.model.open.as_ref().is_some_and(|o| o.id == summary.id);
                // a turn ending is when its changes are worth another look.
                let was_busy = self.model.summary(summary.id).is_some_and(|s| s.run_state.is_busy());
                // visual mode just came on, however it was asked for: its panes too.
                if is_open && summary.visual && !self.model.summary(summary.id).is_some_and(|s| s.visual) {
                    self.visual_panes_next = true;
                }
                if is_open && was_busy && !summary.run_state.is_busy() {
                    self.workspace_touched();
                }
                // a turn ending may have changed its workspace's scripts (an agent asked to write them).
                if was_busy && !summary.run_state.is_busy() {
                    // the glow under its glass goes green and fades.
                    self.done_at.insert(summary.id, now_ms());
                    self.scripts.remove(&summary.cwd);
                    self.scripts_tried.remove(&summary.cwd);
                }
                let newly = self.session_came(summary, cx);
                self.remember_projects();
                if is_open && self.window_active {
                    self.mark_open_seen();
                } else if newly && let Some(reason) = reason {
                    self.tell_person(id, &goal, reason, note.as_deref(), notify::minute_now(), cx);
                }
            }
            UiEvent::Removed(id) => {
                self.ask_deleted();
                let was_open = self.model.open.as_ref().is_some_and(|o| o.id == id);
                // closing the open tab moves to the one beside it, as a browser does:
                // the next to its right, else its left.
                let beside = was_open.then(|| self.tab_beside(id)).flatten();
                self.model.remove_session(id);
                self.forget_page(id);
                // panes that showed it go back to showing the focused chat.
                self.views.retain(|_, v| v.session != id);
                self.drafts.remove(&id);
                self.remarks.forget(&remarks::About::Chat(id));
                self.save_unsent_soon(cx);
                self.reflow_sidebar();
                if self.confirm_delete == Some(id) {
                    self.confirm_delete = None;
                }
                if was_open {
                    self.scroller.update(cx, |s, cx| s.reset(0, cx));
                    match beside {
                        Some(next) => self.open(next, cx),
                        None => self.show_new = true,
                    }
                }
            }
            UiEvent::Snapshot(snap) => {
                let open = Open::from_snapshot(*snap);
                let (id, n) = (open.id, open.len());
                // a chat another pane is waiting for, not the one you're typing into.
                let focused = self.awaiting == Some(id) || self.model.open.as_ref().is_some_and(|o| o.id == id);
                if !focused && (self.in_a_view(id) || self.warm.contains(&id) || self.factory_follows().contains(&id)) {
                    self.model.others.insert(id, open);
                    self.reset_views_of(id, n, cx);
                    return;
                }
                // a chat made or forked here opens in the focused pane; what it
                // replaces stays loaded if another pane shows it.
                if let Some(old) = self.model.open.take().filter(|o| o.id != id)
                    && self.in_a_view(old.id)
                {
                    self.model.others.insert(old.id, old);
                }
                self.awaiting = None;
                self.reset_views_of(id, n, cx);
                self.model.open = Some(open);
                self.answers.clear();
                self.scroller.update(cx, |s, cx| {
                    s.reset(n, cx);
                    s.scroll_to_end(cx);
                });
                self.sync_prompt(false);
                self.mark_open_seen();
                self.go_to_said(cx);
                // what the command line asked to see, now that there is a session to show it for.
                let (panel, file) = (self.panel_on_launch.take(), self.file_on_launch.take());
                if panel.is_some() || file.is_some() {
                    self.switch_workspace();
                    if let Some(tab) = panel.as_deref().and_then(|name| Tab::ALL.into_iter().find(|t| t.title().eq_ignore_ascii_case(name))) {
                        self.ws.tab = tab;
                    }
                    if !self.panel_visible() {
                        self.toggle_inspector(cx);
                    }
                    if let Some(path) = file {
                        self.open_file(path, cx);
                        self.refresh_workspace();
                    }
                }
            }
            UiEvent::Item { session, item } => {
                let Some(open) = self.model.open_of_mut(session) else { return };
                // a tool that has just finished may have changed the folder.
                let touched = matches!(&item.body, ItemBody::Tool { status, .. } if !status.is_open());
                let todo = is_todo(&item).then(|| item.id.clone());
                let change = open.upsert(item);
                let n = open.len();
                self.relayout_in(session, change, n, cx);
                if let Some(newest) = todo {
                    let older: Vec<usize> = self.model.open_of(session).map(|o| (0..o.len()).filter(|&r| o.row(r).is_some_and(|(i, _)| is_todo(i) && i.id != newest)).collect()).unwrap_or_default();
                    for r in older {
                        self.relayout_in(session, crate::model::Change::Row(r), n, cx);
                    }
                }
                if touched {
                    self.workspace_touched();
                }
            }
            UiEvent::Delta { session, item_id, offset, text } => {
                let Some(open) = self.model.open_of_mut(session) else { return };
                let change = open.delta(&item_id, offset, &text);
                let n = open.len();
                self.relayout_in(session, change, n, cx);
            }
            UiEvent::Pending { session, pending } => {
                if let Some(open) = self.model.open.as_mut().filter(|o| o.id == session) {
                    self.answers.retain(|id, _| pending.iter().any(|p| &p.request_id == id));
                    open.pending = pending;
                    self.sync_prompt(true);
                } else if let Some(open) = self.model.others.get_mut(&session) {
                    open.pending = pending;
                }
            }
            UiEvent::Call { call, cmd, args } => self.ui_calls.push((call, cmd, args)),
            UiEvent::Watched(w) => self.ui_watched = w,
            UiEvent::DaemonSettings(d) => {
                self.model.projects = d.projects.clone().unwrap_or_default();
                self.notify_settings_came(d.notify.as_ref());
                self.daemon_settings = Some(d);
                self.remember_projects();
                self.reflow_sidebar();
            }
            UiEvent::Answer { tag, result } if tag.starts_with("git.") => self.git_answer(tag, result, cx),
            UiEvent::Answer { tag, result } if tag.starts_with("procs.") => self.procs_answer(tag, result, cx),
            UiEvent::Answer { tag: "host.restart", result } => self.host_restart_answer(result, cx),
            UiEvent::Answer { tag: tag @ ("archive.on" | "archive.off"), result } => self.archive_answer(tag, result, cx),
            UiEvent::Answer { tag, result } if tag.starts_with("deleted.") => self.deleted_answer(tag, result, cx),
            UiEvent::Answer { tag: tag @ ("workflows" | "workflow.run"), result } => self.workflows_answer(tag, result, cx),
            UiEvent::Answer { tag: "earlier", result } => self.earlier_answer(result, cx),
            UiEvent::ChatImage { session, path, result } => {
                let picture = match result {
                    Ok(bytes) => match picture_format(&path) {
                        Some(format) => Picture::Ready(std::sync::Arc::new(gpui_kit::Image::from_bytes(format, bytes))),
                        None => Picture::Failed("not a picture".into()),
                    },
                    Err(e) => Picture::Failed(e),
                };
                self.chat_pictures.borrow_mut().insert((session, path), picture);
            }
            UiEvent::Answer { tag: "doc.read", result } => {
                if let (Ok(tessel_proto::Response::File { file }), Some(view)) = (result, self.doc_view.as_mut()) {
                    view.1 = Some(file.text.unwrap_or_default());
                }
            }
            UiEvent::Choices { workflow, input, result } => self.choices_answer(workflow, input, result, cx),
            UiEvent::Answer { tag: "file.download", result } => self.download_answer(result, cx),
            UiEvent::Answer { tag: "file.promise", result } => self.promise_answer(result),
            UiEvent::Answer { tag, result } if tag.starts_with("file.") => self.file_answer(tag, result, cx),
            UiEvent::Answer { tag: "palette.files", result } => self.palette_answer(result, cx),
            UiEvent::Answer { tag: "standing", result } => self.standing_answer(result),
            UiEvent::Answer { tag: "starts", result } => self.starts_answer(result),
            UiEvent::Answer { tag: "pr.feedback", result } => self.fixes_found(result),
            UiEvent::Answer { tag: "pr.send", result } => self.fixes_sent(result),
            UiEvent::Answer { tag: "palette.said", result } => self.palette_said(result, cx),
            UiEvent::Answer { tag: tag @ ("drop.new" | "drop.open"), result } => match result {
                // a file sent to the box: named by where it's kept there.
                Ok(tessel_proto::Response::Dropped { path }) => {
                    let mention = format!(" `{path}` ");
                    if tag == "drop.new" {
                        self.new_append = Some(mention);
                    } else {
                        self.draft_append = Some(mention);
                    }
                }
                Ok(_) => self.error = Some("The host's tessel is too old to take files. Update tessel there.".into()),
                Err(e) => self.error = Some(format!("Couldn't send it to the host: {e}")),
            },
            UiEvent::Answer { tag: "folder.info", result } => {
                if let Some(path) = self.folder_asked.borrow_mut().take() {
                    let git = match result {
                        Ok(tessel_proto::Response::FolderInfo { git_root }) => Some(git_root.is_some()),
                        // an older daemon, or it couldn't look: in place, which always works.
                        _ => Some(false),
                    };
                    self.folder_git.borrow_mut().insert(path, git);
                }
            }
            UiEvent::Answer { tag, result } if tag.starts_with("project.") => self.project_answer(tag, result),
            UiEvent::Answer { tag: "scripts", result } => self.scripts_answer(result),
            UiEvent::Answer { tag: "ship", result } => self.ship_answer(result),
            UiEvent::Answer { tag: "proof.run", result } => self.proof_answer(result),
            UiEvent::Answer { tag: "rules", result } => self.rules_answer(result),
            UiEvent::Answer { tag: "usage", result } => {
                if let Ok(tessel_proto::Response::Usage { windows, account }) = result {
                    self.usage = windows;
                    self.account = account;
                }
            }
            UiEvent::Usage(windows, account) => {
                self.usage = windows;
                self.account = account;
            }
            UiEvent::Task(task) => {
                let settled = matches!(task.state, tessel_proto::task::TaskState::Landed | tessel_proto::task::TaskState::Dropped | tessel_proto::task::TaskState::Review);
                self.task_updated(task);
                if settled {
                    self.cmd(Cmd::Ask { tag: "metrics", req: tessel_proto::Request::Metrics });
                }
            }
            UiEvent::Answer { tag: "tasks", result } => self.tasks_answer(result),
            UiEvent::Answer { tag: "keys", result } => self.keys_answer(result),
            UiEvent::Answer { tag: "calendar", result } => self.calendar_answer(result),
            UiEvent::Calendar(calendar) => self.calendar = calendar,
            UiEvent::Answer { tag: "profile", result } => self.profile_answer(result, cx),
            UiEvent::Answer { tag: "metrics", result } => self.metrics_answer(result),
            UiEvent::Answer { tag: "shot", result } => self.shot_answer(result),
            UiEvent::Answer { tag: "stage.diff", result } => self.stage_diff_answer(result, cx),
            UiEvent::Answer { tag: "checkup", result } => self.checkup_answer(result),
            UiEvent::Answer { tag: "foreman", result } => self.foreman_answer(result),
            UiEvent::Answer { tag: "task.events", result } => {
                if let Ok(tessel_proto::Response::TaskEvents { events }) = result {
                    self.task_events = events.into_iter().collect();
                    while self.task_events.len() > 600 {
                        self.task_events.pop_front();
                    }
                }
            }
            UiEvent::Answer { tag: "goal.log", result } => self.goal_log_answer(result),
            UiEvent::Answer { tag: "goal.look", result } => self.goal_look_answer(result, cx),
            UiEvent::Answer { tag: "goal.lessons", result } => self.goal_lessons_answer(result),
            UiEvent::TaskEvent(entry) => {
                self.goal_event(&entry);
                self.task_events.push_back(entry);
                while self.task_events.len() > 600 {
                    self.task_events.pop_front();
                }
            }
            UiEvent::Answer { tag: "slack.channels", result } => self.slack_channels_answer(result),
            UiEvent::Answer { tag: "slack.read", result } => self.slack_read_answer(result),
            UiEvent::Answer { tag: "issues", result } => self.issues_answer(result),
            UiEvent::Answer { tag: "board.rules", result } => self.board_rules_answer(result),
            UiEvent::Answer { tag: "task", result } => self.task_answer(result),
            UiEvent::Answer { tag: "rewind", result } => self.rewind_answer(result),
            UiEvent::Answer { tag: "browser.engine" | "browser.install", result } => self.browser_answer(result),
            UiEvent::BrowserCall { call, session, act, agent, first } => {
                // the agent went somewhere in the chat you're in: the page comes up
                // where you can see it, not into a browser pane that isn't shown.
                if agent && matches!(act, tessel_proto::BrowserAct::Open { url: Some(_) } | tessel_proto::BrowserAct::Navigate { .. }) && self.model.open.as_ref().is_some_and(|o| o.id == session) {
                    self.reveal_browser = true;
                }
                if self.native_view.is_some() {
                    self.page_calls.push(browser::PageCall { session, act, agent, call: Some(call), first: Some(first) });
                } else {
                    self.cmd(Cmd::UiAnswer { call, result: Err("this window doesn't show pages itself".into()) });
                }
            }
            ev @ (UiEvent::BrowserFrame { .. } | UiEvent::BrowserState { .. } | UiEvent::BrowserPicked { .. } | UiEvent::BrowserActivity { .. } | UiEvent::BrowserEngine(_)) => self.browser_event(ev, cx),
            UiEvent::Answer { .. } => {}
            ev @ (UiEvent::Terms(_) | UiEvent::TermOpened { .. } | UiEvent::TermOutput(..) | UiEvent::TermUpdated(_) | UiEvent::TermRemoved(_)) => self.term_event(ev, cx),
            UiEvent::Draft { session, text } => {
                self.drafts.insert(session, text);
                self.focus_composer_next = true;
            }
            UiEvent::Created => {
                self.show_new = false;
                self.error = None;
                if self.creating.take().is_some() {
                    self.starts.forget();
                    self.attachments.clear();
                    self.clear_new_prompt = true;
                }
            }
            UiEvent::Error { said, about } => {
                self.creating = None;
                self.failed_in(about, said);
            }
        }
    }

    /// tell the list exactly what changed so it only re-measures that.
    fn relayout(&mut self, change: Change, len: usize, cx: &mut Context<Self>) {
        self.scroller.update(cx, |s, cx| match change {
            Change::None => {}
            Change::Appended(n) => {
                s.append(n, cx);
                let before = len.saturating_sub(n);
                if before > 0 {
                    s.remeasure_items(before - 1..before, cx);
                }
            }
            Change::Row(i) => {
                s.remeasure_items(i..i + 1, cx);
            }
            Change::Spliced { at, removed, added } => {
                // in the middle: the list keeps where you'd scrolled to.
                if !s.splice(at..at + removed, added, cx) {
                    s.reset(len, cx);
                }
            }
            Change::Reset => s.reset(len, cx),
        });
    }

    /// bring the drawn sidebar in line with the model. rows that change
    /// places are made to start from where they were. while the pointer rests
    /// on the list, nothing changes places at all.
    fn reflow_sidebar(&mut self) {
        self.reflow_sidebar_as(self.sidebar_hovered, true);
    }

    /// `hold` keeps rows where they are under the pointer: for what the
    /// daemon changes, never for what you just did yourself.
    pub(crate) fn reflow_sidebar_as(&mut self, hold: bool, glide: bool) {
        let real = SidebarLayout::build(&self.model);
        let next = if hold { self.shown.held(&real) } else { real };
        if next == self.shown {
            return;
        }
        // the first fill, and anything that happens while the window is in
        // the background, just appears: there is nobody to show the change to.
        if glide && !self.shown.entries.is_empty() && self.window_active {
            for (id, dy) in self.shown.moves_to(&next) {
                self.row_fx.shift(id, dy, PANEL);
            }
        }
        self.shown = next;
    }

    /// open or close the prompt bar to match what is pending.
    fn sync_prompt(&mut self, animate: bool) {
        let pending = self.model.open.as_ref().map(|o| o.pending.iter().filter(|r| o.plan_of(r).is_none()).cloned().collect::<Vec<_>>()).unwrap_or_default();
        let target = if pending.is_empty() { 0.0 } else { 1.0 };
        if !pending.is_empty() {
            self.prompt_ghost = pending;
        }
        if animate && self.window_active {
            self.prompt_open.to(target, PANEL);
        } else {
            self.prompt_open.snap(target);
        }
    }

    /// looking at a finished session is what clears its flag. only while the
    /// window is actually in front: a session finishing behind another app
    /// has not been seen.
    fn mark_open_seen(&mut self) {
        if !self.window_active {
            return;
        }
        let Some(s) = self.model.open_summary() else { return };
        if matches!(s.attention.as_ref().map(|a| a.reason), Some(AttentionReason::Finished | AttentionReason::Errored | AttentionReason::Blocked)) {
            self.cmd(Cmd::MarkSeen { session: s.id, seq: s.last_seq });
        }
    }

    // ---- things the user does --------------------------------------------------

    /// show a chat in the focused pane. other panes keep theirs.
    pub fn open(&mut self, id: SessionId, cx: &mut Context<Self>) {
        self.show_new = false;
        self.error = None;
        self.confirm_delete = None;
        self.switch_open(id, false, cx);
        cx.notify();
    }

    /// the drawer called "sidebar", whatever the layout put in it.
    pub fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.toggle_drawer("sidebar", cx);
    }

    /// the drawer holding the workspace panel, or else the one called "inspector".
    pub fn toggle_inspector(&mut self, cx: &mut Context<Self>) {
        let id = self.panel_drawer.clone().unwrap_or_else(|| "inspector".to_owned());
        self.toggle_drawer(&id, cx);
    }

    /// open or close a finished thought. `row` is where it sits in the transcript.
    fn toggle_thought(&mut self, id: ItemId, row: usize, cx: &mut Context<Self>) {
        if !self.thoughts_open.remove(&id) {
            self.thoughts_open.insert(id);
        }
        self.scroller.update(cx, |s, cx| s.remeasure_items(row..row + 1, cx));
        cx.notify();
    }

    /// send a plan back. whatever is typed in the message box says what to change.
    fn keep_planning(&mut self, request_id: RequestId, window: &mut Window, cx: &mut Context<Self>) {
        let said = self.composer.read(cx).value().trim().to_string();
        let message = if said.is_empty() { "The user wants this plan changed before any work starts. Ask what they would like to be different.".to_owned() } else { said };
        self.answer(request_id, PermissionDecision::Deny { message });
        self.composer.update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    /// hide everything but the open session, or bring it all back.
    pub fn toggle_focus_mode(&mut self, cx: &mut Context<Self>) {
        let mut open: Vec<String> = self.drawers.iter().filter(|d| d.open).map(|d| d.id.clone()).collect();
        open.extend(self.ui.panes().iter().filter(|p| p.module != Some(crate::ui::Module::Conversation) && self.pane_open(p)).map(|p| p.id.clone()));
        if open.is_empty() {
            self.toggle_sidebar(cx);
        }
        for id in open {
            self.toggle_drawer(&id, cx);
        }
    }

    // ---- the overview --------------------------------------------------------------

    /// where a session's sidebar row is, in window coordinates. this is where
    /// its card flies from and back to.
    fn row_rect(&self, id: SessionId) -> Rect {
        let top = self.shown.row_tops().get(&id).copied().unwrap_or(0.0);
        // a row scrolled out of view, or a closed sidebar, still gets a
        // sensible place to fly to: clamped to the window's edge.
        let y = (theme::TOOLBAR_H + NAV_H + top).min(self.viewport.1 - crate::model::ROW_H);
        let (size, w) = self.drawer("sidebar").map_or((theme::SIDEBAR_W, 0.0), |d| (d.size, d.w.value()));
        Rect { x: 8.0 - size + w, y, w: size - 16.0, h: crate::model::ROW_H }
    }

    /// the transcript pane, where a chosen card grows to.
    fn content_rect(&self) -> Rect {
        let side = |side: crate::ui::Side| -> f32 { self.drawers.iter().filter(|d| d.side == side).map(|d| d.w.target()).sum() };
        let (x, right) = (side(crate::ui::Side::Left), side(crate::ui::Side::Right));
        Rect { x, y: theme::TOOLBAR_H, w: (self.viewport.0 - x - right).max(200.0), h: (self.viewport.1 - theme::TOOLBAR_H).max(200.0) }
    }

    pub fn toggle_overview(&mut self, cx: &mut Context<Self>) {
        if self.overview {
            self.close_overview(None, cx);
        } else {
            self.open_overview(cx);
        }
    }

    pub fn open_overview(&mut self, cx: &mut Context<Self>) {
        self.overview = true;
        self.focus_overview = true;
        self.card_order = self.model.cards(self.shown.rows());
        let open = self.model.open.as_ref().map(|o| o.id);
        self.overview_cursor = open.and_then(|id| self.card_order.iter().position(|c| *c == id)).unwrap_or(0);
        let cells = grid(self.card_order.len(), self.viewport.0, theme::TOOLBAR_H + 16.0);
        for (id, cell) in self.card_order.clone().into_iter().zip(cells) {
            let from = self.row_rect(id);
            // a card already in flight (the overview was reopened mid-close)
            // carries on from where it is.
            let card = self.cards.entry(id).or_insert_with(|| [Spring::points(from.x), Spring::points(from.y), Spring::points(from.w), Spring::points(from.h)]);
            for (spring, to) in card.iter_mut().zip([cell.x, cell.y, cell.w, cell.h]) {
                spring.to(to, SMOOTH);
            }
        }
        self.cards.retain(|id, _| self.card_order.contains(id));
        self.overview_fade.to(1.0, SMOOTH);
        cx.notify();
    }

    /// leave the overview. with a session chosen, its card grows into the
    /// transcript; every other card flies home to its row.
    pub fn close_overview(&mut self, chosen: Option<SessionId>, cx: &mut Context<Self>) {
        if !self.overview {
            return;
        }
        self.overview = false;
        if let Some(id) = chosen {
            self.open(id, cx);
        }
        let content = self.content_rect();
        for id in self.card_order.clone() {
            let to = if chosen == Some(id) { content } else { self.row_rect(id) };
            if let Some(card) = self.cards.get_mut(&id) {
                for (spring, to) in card.iter_mut().zip([to.x, to.y, to.w, to.h]) {
                    spring.to(to, SMOOTH);
                }
            }
        }
        self.overview_fade.to(0.0, SMOOTH);
        cx.notify();
    }

    pub fn overview_move(&mut self, dx: i32, dy: i32, cx: &mut Context<Self>) {
        if self.overview {
            self.overview_cursor = grid_step(self.overview_cursor, self.card_order.len(), grid_cols(self.viewport.0), dx, dy);
            cx.notify();
        }
    }

    pub fn overview_open_cursor(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.card_order.get(self.overview_cursor).copied().filter(|_| self.overview) {
            self.close_overview(Some(id), cx);
        }
    }

    /// jump to the session that has been waiting on you longest.
    pub fn next_attention(&mut self, cx: &mut Context<Self>) {
        let current = self.model.open.as_ref().map(|o| o.id);
        let Some(next) = self.model.next_attention(current) else {
            self.say("Nothing else needs you.");
            cx.notify();
            return;
        };
        match self.views.iter().find(|(_, v)| v.session == next).map(|(pane, _)| pane.clone()) {
            Some(pane) => self.focus_chat_pane(&pane, cx),
            None => self.open(next, cx),
        }
        cx.notify();
    }

    pub fn show_new_session(&mut self, cx: &mut Context<Self>) {
        self.ask_workflows();
        self.show_new = true;
        cx.notify();
    }

    /// stop the open session's agent. the mac "cancel" key, ⌘-period.
    pub fn stop_agent(&mut self, cx: &mut Context<Self>) {
        if let Some(s) = self.model.open_summary().filter(|s| s.run_state.is_busy()) {
            self.cmd(Cmd::Interrupt(s.id));
        } else {
            self.say("Nothing is running in this chat.");
        }
        cx.notify();
    }

    fn nudge(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.model.open.as_ref().map(|o| o.id) else { return };
        self.cmd(Cmd::Send { session, text: "You've been on this step for a while. If it's hanging, stop it and carry on another way.".into(), attachments: Vec::new(), queue: false });
        cx.notify();
    }

    fn restart_turn(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_agent(cx);
        self.run_key("session.retry", serde_json::json!({}), window, cx);
    }

    /// allow the oldest pending permission request. questions are skipped:
    /// they need an actual answer.
    pub fn allow_pending(&mut self, cx: &mut Context<Self>) {
        let first = self.model.open.as_ref().and_then(|o| o.pending.iter().find(|p| !p.is_question)).map(|p| p.request_id.clone());
        if let Some(id) = first {
            self.answer(id, PermissionDecision::Allow { updated_input: None });
        } else if !self.send_draft_now(cx) {
            self.say("Nothing to allow in this chat.");
        }
        cx.notify();
    }

    pub(crate) fn delete(&mut self, id: SessionId, cx: &mut Context<Self>) {
        if self.confirm_delete == Some(id) {
            self.confirm_delete = None;
            self.cmd(Cmd::Delete { session: id, remove_worktree: true });
        } else {
            self.confirm_delete = Some(id);
        }
        cx.notify();
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.model.open.as_ref().map(|o| o.id) else { return };
        let text = self.composer.read(cx).value().to_string();
        // a screenshot on its own is a message too.
        if text.trim().is_empty() && self.attachments.is_empty() {
            return;
        }
        let attachments = std::mem::take(&mut self.attachments);
        let queue = self.model.open_summary().is_some_and(|s| s.run_state.is_busy());
        if queue && !attachments.is_empty() {
            self.queued_files.retain(|(of, _, _)| self.model.summary(*of).is_some_and(|s| !s.queued.is_empty()));
            self.queued_files.push((session, text.clone(), attachments.clone()));
        }
        self.cmd(Cmd::Send { session, text, attachments, queue });
        self.save_unsent_soon(cx);
        self.composer.update(cx, |s, cx| s.set_value("", window, cx));
        self.scroller.update(cx, |s, cx| s.scroll_to_end(cx));
    }

    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = self.new_prompt.read(cx).value().to_string();
        let authoring = self.authoring;
        if (authoring || self.teaching) && prompt.trim().is_empty() {
            return;
        }
        let home = std::env::var("HOME").ok().filter(|_| authoring && !self.on_host());
        let Some(cwd) = self.new_folder().or(home) else {
            self.say("Choose a project for the chat to work in.");
            cx.notify();
            return;
        };
        if self.creating.is_some() {
            return;
        }
        let teaching = self.teaching;
        let worktree = !authoring && !teaching && self.new_worktree && self.folder_is_git(&cwd) != Some(false);
        let prompt = self.authoring_prompt(prompt);
        let model = if teaching { Some("sonnet".to_owned()) } else { self.new_model.clone() };
        // what was written and attached stays until the session exists, so a
        // failure to make it loses nothing.
        let from = if worktree { self.starting_from().map(|f| Box::new(f.spec())) } else { None };
        self.cmd(Cmd::Create { cwd, worktree, from, prompt, attachments: self.attachments.clone(), model });
        self.creating = Some(Instant::now());
        self.error = None;
        let _ = window;
        cx.notify();
    }

    fn answer_card(&mut self, session: SessionId, allow: bool, cx: &mut Context<Self>) {
        let Some(request_id) = self.model.summary(session).and_then(|s| s.asking.clone()) else { return };
        let decision = if allow { PermissionDecision::Allow { updated_input: None } } else { PermissionDecision::Deny { message: String::new() } };
        self.answers.remove(&request_id);
        self.cmd(Cmd::Answer { session, request_id, decision });
        cx.notify();
    }

    fn card_actions(&self, s: &SessionSummary, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette.get();
        let want = wants(s)?;
        let sid = s.id;
        let small = |what: &str, label: &'static str, kind: theme::ButtonKind| theme::button(&p, SharedString::from(format!("card-{what}-{sid}")), label, None, kind).test_support();
        let row = h_flex().flex_shrink_0().gap(px(6.));
        if want == Want::Permission && s.asking.is_some() {
            let on = |allow: bool| {
                cx.listener(move |this: &mut Self, _: &gpui_kit::ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.answer_card(sid, allow, cx);
                })
            };
            let (deny, allow) = (on(false), on(true));
            return Some(row.child(small("deny", "Deny", theme::ButtonKind::Secondary).on_click(deny)).child(small("allow", "Allow", theme::ButtonKind::Primary).on_click(allow)).into_any_element());
        }
        let (label, kind) = match want {
            Want::Permission => ("Review", theme::ButtonKind::Primary),
            Want::Plan => ("Review plan", theme::ButtonKind::Primary),
            Want::Question | Want::Blocked => ("Answer", theme::ButtonKind::Primary),
            Want::Stuck => ("Open", theme::ButtonKind::Secondary),
        };
        Some(
            row.child(small("answer", label, kind).on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.close_overview(Some(sid), cx);
            })))
            .into_any_element(),
        )
    }

    fn answer(&mut self, request_id: RequestId, decision: PermissionDecision) {
        if let Some(session) = self.model.open.as_ref().map(|o| o.id) {
            self.answers.remove(&request_id);
            self.cmd(Cmd::Answer { session, request_id, decision });
        }
    }

    fn pick(&mut self, request: &PermissionRequest, question: String, label: String, many: bool, cx: &mut Context<Self>) {
        use serde_json::Value;
        let picked = self.answers.entry(request.request_id.clone()).or_default();
        if many {
            let mut all = picked.get(&question).and_then(Value::as_array).cloned().unwrap_or_default();
            match all.iter().position(|v| v.as_str() == Some(&label)) {
                Some(i) => drop(all.remove(i)),
                None => all.push(Value::String(label)),
            }
            if all.is_empty() {
                picked.remove(&question);
            } else {
                picked.insert(question, Value::Array(all));
            }
        } else {
            picked.insert(question, Value::String(label));
        }
        cx.notify();
    }

    fn send_answers(&mut self, request: &PermissionRequest, cx: &mut Context<Self>) {
        use serde_json::Value;
        let picked = self.answers.get(&request.request_id).cloned().unwrap_or_default();
        if picked.len() < questions_of(request).len() {
            return;
        }
        let said = picked.into_iter().map(|(q, a)| {
            let a = a.as_array().map(|all| Value::String(all.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))).unwrap_or(a);
            (q, a)
        });
        let mut input = request.input.clone();
        if let Some(obj) = input.as_object_mut() {
            obj.insert("answers".into(), Value::Object(said.collect()));
        }
        self.answer(request.request_id.clone(), PermissionDecision::Allow { updated_input: Some(input) });
        cx.notify();
    }

    // ---- measuring motion --------------------------------------------------------

    /// make one session start or stop needing you, so the queue has to rearrange.
    fn bench_shuffle(&mut self, cx: &mut Context<Self>) {
        let n = self.model.sessions.len();
        if n == 0 {
            return;
        }
        let turn = self.bench.as_ref().map_or(0, |b| b.1.len());
        let s = &mut self.model.sessions[turn % n];
        s.attention = match s.attention.take() {
            Some(_) => None,
            None => Some(tessel_proto::Attention { reason: AttentionReason::Finished, since_ms: now_ms(), seq: s.last_seq, note: None }),
        };
        self.reflow_sidebar();
        cx.notify();
    }

    /// run each transition, some interrupted mid-flight, then report and quit.
    fn start_bench(&mut self, cx: &mut Context<Self>) {
        type Step = (&'static str, fn(&mut Shell, &mut Context<Shell>), u64);
        const SCRIPT: &[Step] = &[
            ("overview", Shell::toggle_overview, 900),
            ("overview", Shell::toggle_overview, 250),
            ("overview", Shell::toggle_overview, 900),
            ("overview", Shell::toggle_overview, 900),
            ("sidebar", Shell::toggle_sidebar, 700),
            ("sidebar", Shell::toggle_sidebar, 180),
            ("sidebar", Shell::toggle_sidebar, 700),
            ("sidebar", Shell::toggle_sidebar, 700),
            ("inspector", Shell::toggle_inspector, 600),
            ("inspector", Shell::toggle_inspector, 600),
            ("queue", Shell::bench_shuffle, 500),
            ("queue", Shell::bench_shuffle, 120),
            ("queue", Shell::bench_shuffle, 500),
            ("queue", Shell::bench_shuffle, 500),
        ];
        self.bench = Some(("warmup", Vec::new()));
        // rows only travel when nothing is resting on them and the window is in front.
        self.sidebar_hovered = false;
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(900)).await;
            for (phase, action, ms) in SCRIPT {
                let ok = this.update(cx, |shell, cx| {
                    if let Some(b) = shell.bench.as_mut() {
                        b.0 = phase;
                    }
                    action(shell, cx);
                });
                if ok.is_err() {
                    return;
                }
                cx.background_executor().timer(Duration::from_millis(*ms)).await;
            }
            let _ = this.update(cx, |shell, cx| {
                shell.report_bench();
                cx.quit();
            });
        });
        self._tasks.push(task);
    }

    fn report_bench(&self) {
        let Some((_, frames)) = &self.bench else { return };
        let budget = self.refresh_ms;
        println!("display: {budget:.2} ms per frame ({:.0} Hz)", 1000.0 / budget);
        println!("{:<10} {:>7} {:>8} {:>8} {:>8} {:>8} {:>14}", "transition", "frames", "p50 ms", "p95 ms", "p99 ms", "max ms", "late ms per s");
        let mut slow = 0;
        let mut total = 0;
        for phase in ["overview", "sidebar", "inspector", "queue"] {
            // an interval counts only when both of its frames were mid-animation:
            // the pause between two transitions is not a slow frame.
            let mut gaps: Vec<f32> = frames
                .windows(2)
                .filter(|w| w[0].0 == phase && w[1].0 == phase && w[0].2 && w[1].2)
                .map(|w| (w[1].1 - w[0].1).as_secs_f32() * 1000.0)
                .collect();
            if gaps.is_empty() {
                println!("{phase:<10} no frames recorded");
                continue;
            }
            gaps.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let pct = |p: f32| gaps[((gaps.len() - 1) as f32 * p) as usize];
            let seconds: f32 = gaps.iter().sum::<f32>() / 1000.0;
            // apple's measure: how late frames were, per second of animation.
            let late: f32 = gaps.iter().map(|g| g - budget).filter(|l| *l > budget * 0.5).sum();
            slow += gaps.iter().filter(|g| **g > budget * 1.5).count();
            total += gaps.len();
            println!("{phase:<10} {:>7} {:>8.2} {:>8.2} {:>8.2} {:>8.2} {:>14.1}", gaps.len(), pct(0.5), pct(0.95), pct(0.99), gaps[gaps.len() - 1], (late / seconds.max(0.001)).max(0.0));
        }
        println!("frames more than half a frame late: {slow} of {total}. apple's bar for good is under 10 ms late per second.");
        if self.bench_inactive_frames > 0 {
            println!(
                "NOT A VALID RUN: the window was in the background for {} of {} frames. a background window is held to 30 frames a second, so these numbers measure that limit and not the app. bring the window to the front and run again.",
                self.bench_inactive_frames,
                frames.len()
            );
        }
    }

    // ---- drawing -----------------------------------------------------------------

    /// every session, the ones that need you first. fills the height it is given and scrolls.
    pub(crate) fn sessions_list(&self, now: Millis, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = self.palette.get();
        let open = self.model.open.as_ref().map(|o| o.id).filter(|_| !self.show_new);

        let mut list = v_flex().id("sidebar-list").flex_1().overflow_y_scroll().pb_2().on_hover(cx.listener(|this, hovered: &bool, _, cx| {
            this.sidebar_hovered = *hovered;
            if !*hovered {
                // the pointer has left: now things may take their real places.
                this.reflow_sidebar();
            }
            cx.notify();
        }));
        if self.shown.entries.is_empty() && self.have_sessions {
            list = list.child(div().px_4().pt_3().set(Type::Subheadline).text_color(p.secondary).child("No chats yet."));
        }
        for entry in &self.shown.entries {
            match entry {
                Entry::Header(title) => {
                    list = list.child(self.project_header(title, cx));
                }
                Entry::Row(id) => {
                    let Some(s) = self.model.summary(*id) else { continue };
                    let in_queue = s.attention.is_some();
                    let dy = self.row_fx.value(id);
                    list = list.child(fly(point(px(0.), px(dy)), self.session_row(s, open == Some(s.id), in_queue, now, cx)));
                }
                Entry::Sub(id, task) => {
                    let Some(s) = self.model.summary(*id) else { continue };
                    // a line held in place under the pointer may outlive what it described.
                    let running = s.tasks.iter().find(|t| &t.id == task);
                    // one line, however much it was asked: a command's whole script stays in the chat.
                    let text = running.map_or_else(|| "Finished".to_owned(), |t| sentence(&one_line(&t.description)));
                    let kind = if running.is_some_and(|t| t.background) { "In the background" } else { "Subagent" };
                    let sid = *id;
                    let dy = self.row_fx.value(id);
                    list = list.child(fly(
                        point(px(0.), px(dy)),
                        // a subagent hangs off its session: a guide line down from the
                        // session's icon, a bot, and what it was asked to do.
                        h_flex()
                            .id(ElementId::from(SharedString::from(format!("sub-{sid}-{task}"))))
                            .h(px(crate::model::SUB_H))
                            .ml(px(SESSION_INDENT + 2.))
                            .mr_2()
                            .pr_2()
                            .gap_2()
                            .rounded(px(theme::R_TILE))
                            .hover(|d| d.bg(p.hover))
                            .on_click(cx.listener(move |this, _, _, cx| this.open(sid, cx)))
                            .child(div().w(px(1.)).h_full().flex_shrink_0().bg(p.separator.opacity(0.7)))
                            .child(gpui_kit::component::Icon::empty().path(if kind == "Subagent" { "icons/bot.svg" } else { "icons/hourglass.svg" }).size(theme::z(12.)).text_color(p.tertiary))
                            .child(div().flex_1().overflow_hidden().set(Type::Subheadline).text_color(if running.is_some() { p.secondary } else { p.tertiary }).truncate().child(text.clone()))
                            .test_support()
                            .aria_label(SharedString::from(format!("{kind}: {text}"))),
                    ));
                }
            }
        }

        // the list scrolls; above it, the two places you always go.
        let needing = self.model.waiting_on_you();
        let nav_row = |id: &'static str, icon: &'static str, label: &'static str, on: bool, trailing: AnyElement| {
            theme::side_row(&p, id, on, NAV_ROW_H)
                .items_center()
                .child(gpui_kit::component::Icon::empty().path(format!("icons/{icon}.svg")).size(theme::z(15.)).text_color(p.secondary))
                .child(div().flex_1().set(Type::Body).text_color(p.label).child(label))
                .child(trailing)
        };
        let nav = v_flex()
            .flex_shrink_0()
            .pb(px(NAV_PAD))
            .child(div().mx_2().mb(px(PICKER_GAP)).child(self.host_picker(cx)))
            .child(nav_row("nav-new", "square-pen", "New chat", self.show_new, self.keycaps_for("session.new").into_any_element()).on_click(cx.listener(|this, _, _, cx| this.show_new_session(cx))))
            .child(
                nav_row(
                    "nav-all",
                    "layout-grid",
                    "All chats",
                    false,
                    theme::count_pill(&p, if needing > 0 { needing } else { self.model.sessions.len() }.to_string(), needing > 0).into_any_element(),
                )
                .on_click(cx.listener(|this, _, _, cx| this.toggle_overview(cx)))
                .test_support(),
            );
        let shelves: Vec<AnyElement> = [self.archived_row(cx), self.deleted_row(cx)].into_iter().flatten().collect();
        let list = list.when(!shelves.is_empty(), |d| d.child(v_flex().pt(px(8.)).px(theme::z(theme::SIDE_INSET)).children(shelves)));
        v_flex().id("sidebar-sessions").flex_1().min_h_0().child(nav).child(list)
    }

    /// a chat in the sidebar: what it is, and under it one quiet line with
    /// its state (the dot says it in colour), how long, and anything else
    /// worth knowing (its tabs, what it runs in the background).
    fn session_row(&self, s: &SessionSummary, selected: bool, in_queue: bool, now: Millis, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette.get();
        let state = state_mark(s, &p);
        let sid = s.id;
        let group = SharedString::from(format!("session-row-{sid}"));
        let menu = self.session_menu(s, group.clone(), cx);
        let in_workspace: Vec<&SessionSummary> = self.model.sessions.iter().filter(|o| o.cwd == s.cwd).collect();
        let tabs = in_workspace.len();
        let workspace_title = in_workspace.iter().min_by_key(|o| (o.created_ms, o.id)).map_or_else(|| s.goal.clone(), |o| o.goal.clone());
        let (what, when) = row_lines(s, in_queue, now);
        let mut meta = vec![what];
        meta.extend(when);
        if tabs > 1 {
            meta.push(format!("{tabs} tabs"));
        }
        if s.background_tasks > 0 && !in_queue {
            meta.push(format!("{} in the background", s.background_tasks));
        }
        let meta = meta.into_iter().filter(|m| !m.is_empty()).collect::<Vec<_>>().join(" · ");
        let label: SharedString = format!("{workspace_title}, {meta}").into();
        // a chat at rest that nobody has touched for a day steps back.
        let stale = matches!(state, Mark::Ring(_)) && !selected && now.saturating_sub(s.updated_ms.max(s.created_ms)) > 86_400_000;
        h_flex()
            .group(group.clone())
            .id(ElementId::from(sid.0))
            .test_support()
            .aria_label(label)
            .relative()
            .h(px(crate::model::ROW_H - 3.))
            .my(px(1.5))
            .mx_2()
            .pl(px(SESSION_INDENT - MARK_COL))
            .pr_2()
            .rounded(theme::z(theme::by_height(crate::model::ROW_H - 3.)))
            // liquid: the chat you're in is a bead of glass tinted with the accent;
            // one that's working (or wants you) glows under its glass.
            .map(|d| match (crate::glass::liquid(), if self.glow_on() { glow_of(s, &p, now, self.done_at.get(&s.id).copied()) } else { None }) {
                (true, Some((c, k, breathe))) => d.child(glow_el(c, k * 0.8, breathe, 14.)).child(glass_tinted(theme::R_TILE, if selected { p.accent.opacity(0.22) } else { p.label.opacity(0.0) })),
                (true, None) if selected => d.child(glass_spot_tinted(theme::R_TILE, p.accent.opacity(0.28))),
                _ => d,
            })
            .when(selected && !crate::glass::liquid(), |d| d.bg(p.selection))
            .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
            .on_hover(cx.listener(move |this, on: &bool, _, cx| this.hover_warm(sid, *on, cx)))
            .on_click(cx.listener(move |this, _, _, cx| this.open(sid, cx)))
            .child(div().w(px(MARK_COL)).flex_shrink_0().self_start().pt(px(5.)).child(mark(state)))
            .child(
                v_flex()
                    .flex_1()
                    .overflow_hidden()
                    .gap(px(2.))
                    .when(self.menu_on == Some(sid), |d| d.pr(px(30.)))
                    .group_hover(group.clone(), |d| d.pr(px(30.)))
                    .child(div().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(if stale { p.secondary } else { p.label }).truncate().child(workspace_title))
                    .child(
                        h_flex()
                            .gap(px(6.))
                            .child(div().flex_1().overflow_hidden().set(Type::Subheadline).text_color(if stale { p.tertiary } else { p.secondary }).truncate().child(meta))
                            .when(self.sessions_trace && !s.trace.is_empty(), |d| d.child(trace(&s.trace, p.tertiary, 48., 10.))),
                    ),
            )
            // the menu: centred on the row, inside its corner, never past it.
            .child(h_flex().absolute().right(px(6.)).top_0().bottom_0().items_center().child(menu))
    }

    fn overview_layer(&self, now: Millis, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette.get();
        let fade = self.overview_fade.value().clamp(0.0, 1.0);
        let needing = self.model.waiting_on_you();
        let mut layer = div()
            .id("overview-layer")
            .absolute()
            .inset_0()
            // while it is up, nothing underneath can be clicked by accident.
            .occlude()
            .track_focus(&self.overview_focus)
            .key_context("Overview")
            .on_action(cx.listener(|this, _: &crate::CloseOverview, _, cx| this.close_overview(None, cx)))
            .on_action(cx.listener(|this, _: &crate::OverviewOpen, _, cx| this.overview_open_cursor(cx)))
            .on_action(cx.listener(|this, _: &crate::OverviewLeft, _, cx| this.overview_move(-1, 0, cx)))
            .on_action(cx.listener(|this, _: &crate::OverviewRight, _, cx| this.overview_move(1, 0, cx)))
            .on_action(cx.listener(|this, _: &crate::OverviewUp, _, cx| this.overview_move(0, -1, cx)))
            .on_action(cx.listener(|this, _: &crate::OverviewDown, _, cx| this.overview_move(0, 1, cx)))
            .bg(p.window.opacity(fade))
            .child(
                self.drag_region("overview-titlebar", cx)
                    .h(px(theme::TOOLBAR_H))
                    .pl(px(theme::WINDOW_BUTTONS_W + 12.))
                    .flex()
                    .items_center()
                    .gap(theme::z(12.))
                    .opacity(fade)
                    .pr(px(12.))
                    .border_b_1()
                    .border_color(p.separator)
                    .child(div().flex_shrink_0().set(Type::Body).font_weight(FontWeight::SEMIBOLD).text_color(p.label).child("All chats"))
                    .when(needing > 0, |d| d.child(h_flex().gap(theme::z(6.)).items_center().child(mark(Mark::Diamond(p.failed))).child(div().set(Type::Subheadline).text_color(p.label).child(format!("{needing} {}", if needing == 1 { "needs you" } else { "need you" })))))
                    .child(div().flex_1())
                    // always a way back, not only escape.
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap(px(6.))
                            .child(theme::keycaps(&p, "esc"))
                            .child(
                                theme::button(&p, "overview-close", "Back", Some("arrow-left"), theme::ButtonKind::Secondary)
                                    .test_support()
                                    .aria_label("Back")
                                    .on_click(cx.listener(|this, _, _, cx| this.close_overview(None, cx))),
                            ),
                    ),
            );
        // nothing to show: say so, and offer the way to make one.
        if self.card_order.is_empty() {
            layer = layer.child(
                v_flex()
                    .id("overview-empty")
                    .test_support()
                    .absolute()
                    .top(px(theme::TOOLBAR_H))
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .items_center()
                    .justify_center()
                    .gap(theme::z(10.))
                    .opacity(fade)
                    .child(gpui_kit::component::Icon::empty().path("icons/layout-grid.svg").size(theme::z(24.)).text_color(p.tertiary))
                    .child(div().set(Type::Headline).text_color(p.label).child("No chats yet"))
                    .child(div().set(Type::Callout).text_color(p.secondary).child("The ones that need you come first."))
                    .child(
                        theme::button(&p, "overview-new", "New chat", Some("square-pen"), theme::ButtonKind::Primary).on_click(cx.listener(|this, _, window, cx| {
                            this.close_overview(None, cx);
                            if let Err(e) = this.exec("session.new", &serde_json::json!({}), window, cx) {
                                this.error = Some(e);
                            }
                        })),
                    ),
            );
        }
        for (ix, id) in self.card_order.iter().enumerate() {
            let (Some(card), Some(s)) = (self.cards.get(id), self.model.summary(*id)) else { continue };
            let [x, y, w, h] = [card[0].value(), card[1].value(), card[2].value(), card[3].value()];
            // the card's contents are laid out once, at the size the card is
            // heading for, and only ever clipped by the moving frame. nothing
            // re-wraps mid-flight.
            let inner_w = if self.overview { card[2].target() } else { grid(1, self.viewport.0, 0.0)[0].w.max(card[2].value()) };
            let in_queue = s.attention.is_some();
            let (second, time) = row_lines(s, in_queue, now);
            let why = card_reason(s);
            let second = if wants(s) == Some(Want::Blocked) && why.is_some() { None } else { Some(second) };
            let said = second.clone().or_else(|| why.clone()).unwrap_or_default();
            let actions = self.card_actions(s, cx);
            let focused = self.overview && ix == self.overview_cursor;
            let sid = *id;
            layer = layer.child(
                div()
                    .id(ElementId::from(SharedString::from(format!("card-{sid}"))))
                    .test_support()
                    .aria_label(SharedString::from(format!("{}, {said}", s.goal)))
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(w.max(1.0)))
                    .h(px(h.max(1.0)))
                    .overflow_hidden()
                    .rounded(px(theme::R_CARD))
                    .border_1()
                    .border_color(if focused { p.accent } else { p.separator })
                    .bg(p.raised)
                    .opacity(fade)
                    .on_click(cx.listener(move |this, _, _, cx| this.close_overview(Some(sid), cx)))
                    .child(
                        v_flex()
                            .w(px(inner_w))
                            .h(px(crate::model::CARD_H))
                            .p_3()
                            .gap_1()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(mark(state_mark(s, &p)))
                                    .child(div().flex_1().overflow_hidden().set(Type::Headline).text_color(p.label).truncate().child(s.goal.clone()))
                                    .children(time.map(|t| div().flex_shrink_0().set(Type::Subheadline).text_color(p.secondary).child(t))),
                            )
                            .children(second.map(|t| div().pl(px(22.)).set(Type::Callout).text_color(if actions.is_some() { p.label } else { p.secondary }).truncate().child(t)))
                            .children(why.map(|w| div().pl(px(22.)).set(Type::Subheadline).text_color(p.secondary).map(|d| if wants(s) == Some(Want::Blocked) { d.line_clamp(2).text_ellipsis() } else { d.truncate() }).child(now::inline(&w, &p))))
                            .child(div().flex_1())
                            .child(
                                h_flex()
                                    .pl(px(22.))
                                    .gap_2()
                                    .items_center()
                                    .child(div().flex_1().overflow_hidden().set(Type::Subheadline).text_color(p.tertiary).truncate().child(project_name(s)))
                                    .when(actions.is_none() && !s.trace.is_empty(), |d| d.child(trace(&s.trace, p.secondary, 96., 16.)))
                                    .children(actions),
                            ),
                    ),
            );
        }
        layer
    }

    /// a stretch of title bar: dragging it moves the window, double-clicking zooms.
    fn drag_region(&self, id: &'static str, cx: &mut Context<Self>) -> Stateful<Div> {
        div().id(id).on_double_click(|_, window, _| window.titlebar_double_click()).on_mouse_move(self.moves_window(cx))
    }

    /// what a stretch of title bar does with a held mouse: moves the window,
    /// unless the press was for something in the window (a pane by its grip,
    /// a divider, a row) and it's that being carried.
    pub(crate) fn moves_window(&self, cx: &mut Context<Self>) -> impl Fn(&MouseMoveEvent, &mut Window, &mut App) + 'static {
        cx.listener(|this, ev: &MouseMoveEvent, window, _| {
            if ev.pressed_button == Some(MouseButton::Left) && !this.carrying() {
                window.start_window_move();
            }
        })
    }

    /// something in the window is being dragged.
    pub(crate) fn carrying(&self) -> bool {
        self.pane_move.is_some() || self.pane_drag.is_some() || self.drag.is_some() || self.tree_drag.is_some()
    }

    /// whether a folder is in a git repository: asked of the daemon the first
    /// time, `None` until it has answered.
    pub(crate) fn folder_is_git(&self, folder: &str) -> Option<bool> {
        if let Some(known) = self.folder_git.borrow().get(folder) {
            return *known;
        }
        if self.folder_asked.borrow().is_none() {
            *self.folder_asked.borrow_mut() = Some(folder.to_owned());
            self.folder_git.borrow_mut().insert(folder.to_owned(), None);
            self.cmd(Cmd::Ask { tag: "folder.info", req: tessel_proto::Request::FolderInfo { path: folder.to_owned() } });
        }
        None
    }

    pub(crate) fn new_session_form(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette.get();
        let folder = self.new_folder();
        let plain = folder.as_deref().and_then(|f| self.folder_is_git(f)) == Some(false);
        let worktree = self.new_worktree && !plain;
        let offers_starts = worktree && folder.is_some() && !self.authoring && !self.teaching && crate::bridge::STARTS_FROM.load(std::sync::atomic::Ordering::Relaxed);
        let from = self.starting_from().filter(|_| offers_starts).map(starts::Origin::says);
        let picker = self.project_picker(cx);
        let chips = self.attachment_chips(cx);
        let workflow_chip = self.workflow_chip(cx);
        let authoring_chip = self.authoring_chip(cx).or_else(|| self.teaching_chip(cx));
        let workflow_cards = self.workflow_cards(cx);
        let paste = cx.entity().downgrade();
        let segment = |id: &'static str, label: &'static str, on: bool, set: bool| {
            let disabled = set && plain;
            theme::segment(&p, id, label, on)
                .test_support()
                .aria_label(SharedString::from(format!("{label}{}", if on { ", selected" } else if disabled { ", not available here" } else { "" })))
                .when(disabled, |d| d.opacity(0.4))
                .when(!disabled, |d| {
                    d.on_click(cx.listener(move |this, _, _, cx| {
                        this.new_worktree = set;
                        cx.notify();
                    }))
                })
        };
        let card = v_flex()
            .relative()
            .w_full()
            .p_3()
            .gap_3()
            .rounded(px(theme::R_CARD))
            .border_1()
            .border_color(p.separator)
            .when(!crate::glass::liquid(), |d| d.bg(p.raised).shadow_md())
            .when(crate::glass::liquid(), |d| d.child(glass_spot(theme::R_CARD)))
            .children(chips)
            .child(Input::new(&self.new_prompt).id("new-prompt").appearance(false).on_paste(move |item, window, cx| paste.update(cx, |this, cx| this.paste(item, window, cx)).unwrap_or(false)))
            .children(authoring_chip)
            .children(workflow_chip.filter(|_| !self.authoring))
            .child(
                h_flex()
                    .items_end()
                    .gap_2()
                    .child(
                    h_flex()
                    .flex_1()
                    .min_w_0()
                    .flex_wrap()
                    .gap_2()
                    .child(picker)
                    .child(theme::tray(&p).child(segment("in-place", "In place", !worktree, false)).child(segment("worktree-toggle", "New workspace", worktree, true)))
                    .when(offers_starts, |d| d.child(self.start_chip(cx)))
                    .when(!self.teaching, |d| d.child(self.new_model_chip(cx))))
                    .child(
                        Button::new("new-attach")
                            .ghost()
                            .small()
                            .icon(gpui_kit::component::Icon::empty().path("icons/paperclip.svg"))
                            .tooltip("Attach pictures or PDFs (or paste, or drop them here)")
                            .on_click(cx.listener(|this, _, window, cx| this.choose_attachments(window, cx))),
                    )
                    .child({
                        // pressed: it says what's happening, and how long it's been.
                        let label = match self.creating {
                            None => "Start".to_owned(),
                            Some(t) => {
                                let secs = t.elapsed().as_secs();
                                let what = if worktree { "Making a workspace" } else { "Starting" };
                                if secs >= 2 { format!("{what}… {secs}s") } else { format!("{what}…") }
                            }
                        };
                        let busy = self.creating.is_some();
                        let needs_words = (self.teaching || self.authoring) && self.new_prompt.read(cx).value().trim().is_empty();
                        let ready = (folder.is_some() || self.authoring) && !needs_words;
                        theme::button(&p, "create", label, busy.then_some("loader-circle"), theme::when(ready, theme::ButtonKind::Primary))
                            .test_support()
                            .aria_label(if busy { "Starting" } else { "Start" })
                            .when(busy, |b| b.opacity(0.8).cursor_default())
                            .on_click(cx.listener(|this, _, window, cx| this.create(window, cx)))
                    }),
            );
        v_flex().size_full().items_center().justify_center().px_4().pb(px(48.)).child(
            v_flex()
                .w_full()
                .max_w(px(680.))
                // what the choice means, inside the card: it stays readable over the backdrop.
                .gap_5()
                .child(card.child(div().px_1().set(Type::Subheadline).text_color(p.secondary).child(match (&folder, worktree) {
                    (None, _) => "Pick a project, or open a new one, for it to work in.".to_owned(),
                    (Some(f), false) if plain => format!("Works directly in {}. It isn't a git repository, so it can't have a workspace of its own.", projects::tilde(f)),
                    (Some(_), true) => from.unwrap_or_else(|| "A new branch and folder. Your checkout is untouched.".to_owned()),
                    (Some(f), false) => format!("Works directly in {}.", projects::tilde(f)),
                })))
                .children(workflow_cards),
        )
    }

    /// row `ix` of a chat on screen, focused or not.
    fn row_in(&self, session: SessionId, ix: usize, me: &Entity<Self>, cx: &App) -> AnyElement {
        let _ = cx;
        let Some((item, depth)) = self.model.open_of(session).and_then(|o| o.row(ix)) else {
            return div().into_any_element();
        };
        let p = self.palette.get();
        let mut lead: Option<AnyElement> = None;
        if let Some(run) = self.model.open_of(session).and_then(|o| work_run(o, ix)) {
            let open = self.work_open.contains(&run.key);
            if ix != run.start && !open {
                return div().into_any_element();
            }
            if ix == run.start {
                let header = self.work_header(session, &run, open, me);
                if !open {
                    let t = self.transcript_opts;
                    return h_flex().w_full().justify_center().child(div().w_full().max_w(px(t.width)).px(px(t.gutter)).pt(px(4.)).pb(px(4.)).child(header)).into_any_element();
                }
                lead = Some(header);
            }
        }
        // `None` is an item with nothing to show (a thinking block with no
        // text, say). it gets no row padding either, so it leaves no gap.
        let body: Option<AnyElement> = match &item.body {
            // a subagent's report comes back wrapped as a message "from the
            // user". it isn't one: show the report, quietly, as what it is.
            // what you did to a surface goes to the agent as a message; here it's a quiet line.
            ItemBody::User { text, .. } if text.starts_with("<surface-event") => Some(
                h_flex()
                    .gap_2()
                    .set(Type::Callout)
                    .text_color(p.tertiary)
                    .child(gpui_kit::component::Icon::empty().path("icons/mouse-pointer-click.svg").size(px(13.)))
                    .child(surface_event_line(text))
                    .into_any_element(),
            ),
            // a pane surface is drawn in the Surfaces pane when one is open, here when not: never dropped.
            ItemBody::Surface { region, .. } if region == "pane" && self.surfaces_docked => None,
            ItemBody::Surface { surface, node, .. } => self.surface_el(surface, node, cx),
            // tessel's own tools: what they did (a surface, the window changing) is the record.
            // ("mcp__photon__" is how they were called before the rename.)
            ItemBody::Tool { tool, status, .. } if (tool.starts_with("mcp__tessel__") || tool.starts_with("mcp__photon__")) && *status != ToolStatus::Failed => None,
            ItemBody::User { text, .. } if let Some((summary, ok)) = task_note(text) => Some(
                h_flex()
                    .gap(px(8.))
                    .set(Type::Callout)
                    .text_color(p.tertiary)
                    .child(mark(if ok { Mark::Check(p.finished) } else { Mark::Cross(p.failed) }))
                    .child(div().text_color(p.secondary).child("Background task"))
                    .child(div().min_w_0().truncate().child(summary))
                    .into_any_element(),
            ),
            ItemBody::User { text, .. } if let Some(report) = handback(text) => Some(
                v_flex()
                    .gap(px(6.))
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .set(Type::Callout)
                            .child(mark(Mark::Check(p.finished)))
                            .child(div().font_weight(FontWeight::SEMIBOLD).text_color(p.label).child(if text.contains("[Subagent hand-back]") || !text.trim_start().starts_with("Another") { "Subagent" } else { "Another chat" }))
                            .child(div().text_color(p.secondary).child("reported back")),
                    )
                    .child(div().ml(px(6.)).pl(px(14.)).border_l_1().border_color(p.separator).set(Type::Callout).text_color(p.secondary).line_clamp(6).child(report))
                    .into_any_element(),
            ),
            ItemBody::User { text, attachments } => {
                // it hugs what you wrote; a full-width bar would read as a heading.
                let bubble = div().max_w(relative(0.8)).px(px(16.)).py(px(10.)).rounded(px(18.)).bg(p.fill).set(Type::Prose).text_color(p.label).child(text.clone());
                let sent = (!attachments.is_empty()).then(|| div().px_1().set(Type::Subheadline).text_color(p.secondary).child(format!("With {}", attachments.join(", "))));
                let col = if self.transcript_opts.user_left { v_flex().items_start() } else { v_flex().items_end() };
                Some(col.gap_1().when(!text.trim().is_empty(), |d| d.child(bubble)).children(sent).into_any_element())
            }
            ItemBody::Text { text, .. } if text.is_empty() => None,
            ItemBody::Text { text, .. } if self.model.open_of(session).is_some_and(|o| said_again(o, ix, text)) => None,
            // a reply with a diagram or display maths in it is drawn piece by piece.
            #[cfg(feature = "rich")]
            ItemBody::Text { text, .. } if crate::rich::has_rich(text) => {
                let mut col = v_flex().gap_2().set(Type::Prose).text_color(p.label);
                for (n, seg) in crate::rich::split(text).into_iter().enumerate() {
                    col = match seg {
                        crate::rich::Seg::Prose(md) => col.child(TextView::markdown(ElementId::from(SharedString::from(format!("md-{}-{n}", item.id))), md).selectable(true).style(theme::prose(&p))),
                        crate::rich::Seg::Mermaid(src) => col.child(self.picture(true, src)),
                        crate::rich::Seg::Math(tex) => col.child(self.picture(false, tex)),
                    };
                }
                Some(col.into_any_element())
            }
            ItemBody::Text { text, .. } => {
                let pictured = text.contains("![").then(|| pictures_in(text)).filter(|(_, pictures)| !pictures.is_empty());
                match pictured {
                    Some((clean, pictures)) => {
                        let mut col = v_flex().gap_3().child(div().set(Type::Prose).text_color(p.label).child(TextView::markdown(ElementId::from(SharedString::from(format!("md-{}", item.id))), clean).selectable(true).style(theme::prose(&p))));
                        for (alt, src) in pictures {
                            col = col.child(self.picture_el(session, &alt, &src));
                        }
                        Some(col.into_any_element())
                    }
                    None => Some(div().set(Type::Prose).text_color(p.label).child(TextView::markdown(ElementId::from(SharedString::from(format!("md-{}", item.id))), text.clone()).selectable(true).style(theme::prose(&p))).into_any_element()),
                }
            }
            ItemBody::Thinking { text, streaming: true } if text.is_empty() => Some(div().set(Type::Callout).text_color(p.secondary).child("Thinking…").into_any_element()),
            ItemBody::Thinking { text, .. } if text.is_empty() => None,
            ItemBody::Thinking { streaming: true, .. } if self.transcript_opts.thoughts == Show::Hidden => {
                Some(div().set(Type::Callout).text_color(p.secondary).child("Thinking…").into_any_element())
            }
            ItemBody::Thinking { .. } if self.transcript_opts.thoughts == Show::Hidden => None,
            // the agent's reasoning: folded, while it's written and after, and
            // opened with a click. while it's being written, folded shows the
            // line it's on, so it can be seen moving.
            ItemBody::Thinking { text, streaming } => {
                let open = self.thoughts_open.contains(&item.id);
                let latest = (*streaming && !open).then(|| text.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default().to_owned());
                let (me, id) = (me.clone(), item.id.clone());
                Some(
                    v_flex()
                        .id(ElementId::from(SharedString::from(format!("thought-{}", item.id))))
                        .test_support()
                        .aria_label(if open { "Thought, showing all of it" } else { "Thought, folded" })
                        .gap(px(6.))
                        .cursor_pointer()
                        .on_click(move |_, _, cx| me.update(cx, |this, cx| this.toggle_thought(id.clone(), ix, cx)))
                        .child(
                            h_flex()
                                .gap(px(4.))
                                .set(Type::Callout)
                                .italic()
                                .text_color(p.tertiary)
                                .child(if *streaming { "Thinking…" } else { "Thought" })
                                .child(gpui_kit::component::Icon::empty().path(if open { "icons/chevron-down.svg" } else { "icons/chevron-right.svg" }).size(px(12.)).text_color(p.tertiary)),
                        )
                        .when_some(latest.filter(|l| !l.is_empty()), |d, line| {
                            d.child(div().pl(px(14.)).min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().set(Type::Callout).italic().text_color(p.tertiary).child(line))
                        })
                        // folded, a thought is its one line; open, all of it.
                        .when(open, |d| d.child(div().pl(px(14.)).set(Type::Callout).italic().text_color(p.secondary).child(text.trim_end().to_owned())))
                        .into_any_element(),
                )
            }
            ItemBody::Tool { tool, input, .. } if tool == "TodoWrite" && item.parent.is_none() => {
                if self.latest_todo(session).as_ref() == Some(&item.id) { Some(self.todo_el(input)) } else { None }
            }
            // a plan stays in the transcript as a document, not a one-line tool call:
            // it is what the rest of the session is measured against.
            ItemBody::Tool { tool, input, status, .. } if tool == "ExitPlanMode" && input.get("plan").and_then(|v| v.as_str()).is_some_and(|t| !t.trim().is_empty()) => {
                let plan = input.get("plan").and_then(|v| v.as_str()).unwrap_or_default().to_owned();
                let asked = self.model.open.as_ref().filter(|o| o.id == session).and_then(|o| o.pending.iter().enumerate().find(|(_, r)| o.plan_of(r) == Some(&item.id))).map(|(at, r)| (at, r.request_id.clone()));
                let title = match status {
                    _ if asked.is_some() => "Plan ready",
                    ToolStatus::Ok => "Plan · Approved",
                    ToolStatus::Denied | ToolStatus::Failed => "Plan · Sent back",
                    _ => "Plan",
                };
                Some(
                    v_flex()
                        .p_3()
                        .gap_2()
                        .rounded(px(theme::R_CARD))
                        .border_1()
                        .border_color(p.separator)
                        .when(asked.is_some(), |d| d.bg(p.raised))
                        .child(
                            h_flex()
                                .gap(px(8.))
                                .when(asked.is_some(), |d| d.child(frame::mark(frame::Mark::Needs, false, &p)))
                                .child(div().set(Type::Subheadline).font_weight(FontWeight::SEMIBOLD).text_color(if asked.is_some() { p.label } else { p.secondary }).child(title)),
                        )
                        .child(div().set(Type::Prose).text_color(p.label).child(TextView::markdown(ElementId::from(SharedString::from(format!("plan-{}", item.id))), plan).selectable(true).style(theme::prose(&p))))
                        .children(asked.map(|(at, request)| {
                            let (back, approve) = (me.downgrade(), me.downgrade());
                            let (to_back, to_approve) = (request.clone(), request);
                            h_flex()
                                .justify_end()
                                .gap(px(8.))
                                .pt_1()
                                .child(plan_button(&p, at, false).on_click(move |_, window, cx| {
                                    let _ = back.update(cx, |this, cx| this.keep_planning(to_back.clone(), window, cx));
                                }))
                                .child(plan_button(&p, at, true).on_click(move |_, _, cx| {
                                    let _ = approve.update(cx, |this, _| this.answer(to_approve.clone(), PermissionDecision::Allow { updated_input: None }));
                                }))
                        }))
                        .into_any_element(),
                )
            }
            ItemBody::Tool { status, .. }
                if match self.transcript_opts.tools {
                    Show::Shown => false,
                    Show::Failed => !matches!(status, ToolStatus::Failed | ToolStatus::AwaitingPermission),
                    Show::Hidden => *status != ToolStatus::AwaitingPermission,
                } =>
            {
                None
            }
            ItemBody::Tool { tool, input, status, output, started_ms, finished_ms } => {
                // how long it ran, not how long ago it was asked for.
                let ran = started_ms.zip(*finished_ms).map(|(s, f)| f.saturating_sub(s));
                // what it printed is folded, like a thought, and opens on a click.
                let out = output.as_deref().filter(|o| !o.trim().is_empty());
                let open = out.is_some() && self.tools_open.contains(&item.id);
                let repaired = input.as_str().map(|partial| tessel_proto::activity::close_partial_json(partial).unwrap_or_default());
                let input = repaired.as_ref().unwrap_or(input);
                let row = tool_row(tool, input, *status, out, open, ran, &p);
                let file = matches!(tool.as_str(), "Read" | "Edit" | "MultiEdit" | "Write" | "NotebookEdit")
                    .then(|| input.get("file_path").or_else(|| input.get("notebook_path")).and_then(|v| v.as_str()).map(str::to_owned))
                    .flatten();
                let row = match file {
                    None => row.into_any_element(),
                    Some(path) => {
                        let me = me.downgrade();
                        let group = SharedString::from(format!("file-row-{}", item.id));
                        h_flex()
                            .group(group.clone())
                            .gap(px(6.))
                            .child(div().flex_1().min_w_0().child(row))
                            .child(
                                div().flex_shrink_0().invisible().group_hover(group, |s| s.visible()).child(
                                    Button::new(SharedString::from(format!("open-file-{}", item.id)))
                                        .small()
                                        .ghost()
                                        .icon(gpui_kit::component::Icon::empty().path("icons/eye.svg"))
                                        .tooltip("Open")
                                        .on_click(move |_, window, cx| {
                                            cx.stop_propagation();
                                            let _ = me.update(cx, |this, cx| this.open_from_chat(session, &path, window, cx));
                                        }),
                                ),
                            )
                            .into_any_element()
                    }
                };
                Some(match out {
                    None => row.into_any_element(),
                    Some(_) => {
                        let (me, id) = (me.clone(), item.id.clone());
                        div()
                            .id(ElementId::from(SharedString::from(format!("tool-{}", item.id))))
                            .test_support()
                            .aria_label(if open { "Tool output, showing" } else { "Tool output, folded" })
                            .cursor_pointer()
                            .on_click(move |_, _, cx| me.update(cx, |this, cx| this.toggle_tool(id.clone(), ix, cx)))
                            .child(row)
                            .into_any_element()
                    }
                })
            }
            ItemBody::Turn { started_ms, finished_ms, duration_ms, cost_usd, model, fast, usage, files } => {
                Some(self.turn_footer(session, ix, &item.id, *started_ms, *finished_ms, *duration_ms, *cost_usd, model.as_deref(), *fast, *usage, files, me))
            }
            ItemBody::Notice { level, text } => {
                let failed = *level == NoticeLevel::Error;
                let color = if failed { p.failed } else { p.secondary };
                // long errors wrap, centred, instead of running off the window.
                let plain = if failed { plain_error(text) } else { None };
                let raw = plain.as_ref().map(|_| SharedString::from(text.clone()));
                let line = div()
                    .id(("notice", ix))
                    .w_full()
                    .min_w_0()
                    .px(px(12.))
                    .text_center()
                    .whitespace_normal()
                    .set(Type::Subheadline)
                    .text_color(color)
                    .child(plain.map_or_else(|| sentence(text), str::to_owned))
                    .when_some(raw, |d, raw| d.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(raw.clone()).build(w, cx)));
                // the turn that failed is the last thing here: ways out of it.
                let last = failed && self.model.open_of(session).is_some_and(|o| ((ix + 1)..o.len()).all(|j| !o.row(j).is_some_and(|(i, d)| d == 0 && matches!(&i.body, ItemBody::User { text, .. } if from_person(text)))));
                let said = self.model.open_of(session).and_then(last_said);
                Some(match (last, said) {
                    (true, Some((said_id, _))) => v_flex().w_full().items_center().gap(px(8.)).child(line).child(self.failed_actions(said_id, me)).into_any_element(),
                    _ => line.into_any_element(),
                })
            }
            ItemBody::Unknown => None,
        };
        let Some(body) = body else { return div().into_any_element() };
        // what was said can be copied: a button that appears over it on hover.
        let copy_text = match &item.body {
            ItemBody::Text { text, .. } if !text.trim().is_empty() => Some(text.clone()),
            ItemBody::User { text, .. } if from_person(text) && !text.trim().is_empty() => Some(text.clone()),
            _ => None,
        };
        let body = match copy_text {
            None => body,
            Some(text) => {
                let group = SharedString::from(format!("row-{}", item.id));
                // yours can be said again differently: a new tab from just before it.
                let edit = matches!(&item.body, ItemBody::User { .. }).then(|| {
                    let (me, said) = (me.downgrade(), item.id.clone());
                    Button::new(("edit", ix))
                        .ghost()
                        .small()
                        .icon(gpui_kit::component::Icon::empty().path("icons/pencil.svg"))
                        .tooltip("Edit from here, in a new tab")
                        .on_click(move |_, window, cx| {
                            let _ = me.update(cx, |this, cx| this.run_key("session.fork", serde_json::json!({ "before": said.as_str() }), window, cx));
                        })
                });
                div()
                    .relative()
                    .group(group.clone())
                    .child(body)
                    .child(
                        h_flex().absolute().top(px(-6.)).right(px(-6.)).invisible().group_hover(group, |s| s.visible()).children(edit).child(
                            Button::new(("copy", ix))
                                .ghost()
                                .small()
                                .icon(gpui_kit::component::Icon::empty().path("icons/copy.svg"))
                                .tooltip("Copy")
                                .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))),
                        ),
                    )
                    .into_any_element()
            }
        };
        let body = match lead {
            Some(header) => v_flex().gap(px(4.)).child(header).child(body).into_any_element(),
            None => body,
        };
        // work done inside a subagent hangs off its call, one step in per level.
        let row = if depth > 0 {
            let indent = px(18. * f32::from(depth.min(6)));
            div().pl(indent).py_1().child(div().pl_3().border_l_2().border_color(p.separator).child(body))
        } else {
            // a turn starts with what you said: room above it. the agent's
            // words breathe; its tool calls sit close, as one run of work.
            let (top, bottom) = match &item.body {
                ItemBody::User { text, .. } if from_person(text) => (if ix == 0 { 8. } else { 28. }, 10.),
                ItemBody::Text { .. } => (8., 8.),
                ItemBody::Thinking { .. } => (6., 6.),
                ItemBody::Tool { .. } => (3., 3.),
                ItemBody::Turn { .. } => (2., 6.),
                _ => (8., 8.),
            };
            div().pt(px(top)).pb(px(bottom)).child(body)
        };
        // the list spans the pane, so its scrollbar is at the pane's edge;
        // each row keeps to the reading column in the middle of it.
        let t = self.transcript_opts;
        h_flex().w_full().justify_center().child(row.w_full().max_w(px(t.width)).px(px(t.gutter))).into_any_element()
    }

    /// the end of a turn: how long it ran and when, the reply to copy, and the
    /// files it changed. its time opens a card of what it cost and took.
    #[allow(clippy::too_many_arguments)]
    fn turn_footer(
        &self,
        session: SessionId,
        ix: usize,
        id: &ItemId,
        started_ms: Millis,
        finished_ms: Millis,
        duration_ms: Option<u64>,
        cost_usd: Option<f64>,
        model: Option<&str>,
        fast: bool,
        usage: Option<tessel_proto::TurnUsage>,
        files: &[tessel_proto::TurnFile],
        me: &Entity<Self>,
    ) -> AnyElement {
        let p = self.palette.get();
        let took = ago(0, duration_ms.unwrap_or(finished_ms.saturating_sub(started_ms)));
        let clock = |ms: Millis, date: bool| {
            use chrono::TimeZone as _;
            chrono::Local.timestamp_millis_opt(ms as i64).single().map_or(String::new(), |t| t.format(if date { "%b %-d, %Y, %-I:%M %p" } else { "%-I:%M %p" }).to_string())
        };
        // the card: what answered, from when to when, and what it took.
        let mut rows: Vec<(String, String)> = vec![("Fast mode".into(), if fast { "On".into() } else { "Off".into() })];
        if let Some(u) = usage {
            for (k, v) in [("Input", u.input), ("Output", u.output), ("Cache read", u.cache_read), ("Cache write", u.cache_write)] {
                rows.push((k.into(), panel::thousands(v)));
            }
        }
        if let Some(c) = cost_usd {
            rows.push(("Cost".into(), format!("${c:.2}")));
        }
        let tip = TurnTip {
            p,
            title: model.map_or_else(|| "The agent".to_owned(), |m| self.model_name(m)),
            when: format!("{} → {}", clock(started_ms, true), clock(finished_ms, true)),
            rows,
        };
        // the reply, all of it: every piece of text since the message that began the turn.
        let reply = self.turn_text(session, ix);
        let mut row = h_flex()
            .gap(px(10.))
            .set(Type::Subheadline)
            .text_color(p.tertiary)
            .child(
                div()
                    .id(SharedString::from(format!("turn-{id}-usage")))
                    .test_support()
                    .cursor_default()
                    .tooltip(move |_, cx| cx.new(|_| tip.clone()).into())
                    .child(format!("{took} · {}", clock(finished_ms, false))),
            )
            .child(
                Button::new(SharedString::from(format!("turn-{id}-copy")))
                    .ghost()
                    .small()
                    .icon(gpui_kit::component::Icon::empty().path("icons/copy.svg"))
                    .tooltip("Copy the reply")
                    .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(reply.clone()))),
            )
            .child(self.turn_menu(id, me));
        // the files it changed: two by name, then the rest as one.
        let chip = |id: SharedString, name: String, added: u32, removed: u32| {
            h_flex()
                .id(id)
                .h(px(22.))
                .px(px(7.))
                .gap(px(6.))
                .rounded(px(theme::R_TILE - 2.))
                .border_1()
                .border_color(p.separator)
                .cursor_pointer()
                .hover(move |d| d.bg(p.hover))
                .child(gpui_kit::component::Icon::empty().path("icons/file.svg").size(px(12.)).text_color(p.secondary))
                .child(div().max_w(px(180.)).truncate().text_color(p.label).child(name))
                .child(div().set(Type::Code).text_color(p.finished).child(format!("+{added}")))
                .child(div().set(Type::Code).text_color(p.failed).child(format!("-{removed}")))
        };
        for (i, f) in files.iter().take(2).enumerate() {
            let name = f.path.rsplit('/').next().unwrap_or(&f.path).to_owned();
            let (me, path) = (me.clone(), f.path.clone());
            row = row.child(chip(SharedString::from(format!("turn-{id}-file-{i}")), name, f.added, f.removed).tooltip({
                let path = f.path.clone();
                move |w, cx| gpui_kit::component::tooltip::Tooltip::new(path.clone()).build(w, cx)
            }).on_click(move |_, window, cx| {
                me.update(cx, |this, cx| {
                    this.run_key("files.open", serde_json::json!({"path": path}), window, cx);
                });
            }).test_support());
        }
        if files.len() > 2 {
            let rest = &files[2..];
            let (a, r) = rest.iter().fold((0, 0), |(a, r), f| (a + f.added, r + f.removed));
            let me = me.clone();
            row = row.child(chip(SharedString::from(format!("turn-{id}-file-more")), format!("+{} more", rest.len()), a, r).on_click(move |_, window, cx| {
                me.update(cx, |this, cx| {
                    this.run_key("workspace.tab", serde_json::json!({"tab": "changes"}), window, cx);
                });
            }).test_support());
        }
        row.into_any_element()
    }

    #[cfg(test)]
    pub(crate) fn turn_text_for_test(&self, ix: usize) -> String {
        self.model.open.as_ref().map_or_else(String::new, |o| self.turn_text(o.id, ix))
    }

    /// what can be done from the end of a turn: carry the conversation on elsewhere.
    fn turn_menu(&self, id: &ItemId, me: &Entity<Self>) -> AnyElement {
        let me = me.downgrade();
        let turn = id.clone();
        gpui_kit::component::popover::Popover::new(SharedString::from(format!("turn-{id}-menu"))).rounded(crate::theme::z(crate::theme::R_FLOAT))
            .p_0()
            .anchor(Anchor::TopLeft)
            .trigger(Button::new(SharedString::from(format!("turn-{id}-more"))).ghost().small().icon(gpui_kit::component::Icon::empty().path("icons/ellipsis.svg")).tooltip("More"))
            .content(move |_, _, cx| {
                let popover = cx.entity();
                let Some(shell) = me.upgrade() else { return div().into_any_element() };
                let p = shell.read(cx).palette.get();
                let fork = |workspace: bool| {
                    let (me, popover) = (me.clone(), popover.clone());
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        popover.update(cx, |st, cx| st.dismiss(window, cx));
                        let _ = me.update(cx, |this, cx| this.run_key("session.fork", serde_json::json!({"workspace": workspace}), window, cx));
                    }
                };
                theme::float_list(&p)
                    .w(px(240.))
                    .child(theme::float_item(&p, "turn-fork-tab", Some("message-square-plus"), "Fork to new tab", None, false).test_support().on_click(fork(false)))
                    .child(theme::float_item(&p, "turn-fork-workspace", Some("git-fork"), "Fork to new workspace", None, false).test_support().on_click(fork(true)))
                    .child(theme::float_sep(&p))
                    .child(theme::float_item(&p, "turn-rewind", Some("undo-2"), "Go back to before this turn", None, false).test_support().on_click({
                        let (me, popover, turn) = (me.clone(), popover.clone(), turn.clone());
                        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                            popover.update(cx, |st, cx| st.dismiss(window, cx));
                            let _ = me.update(cx, |this, cx| this.rewind(Some(turn.clone()), cx));
                        }
                    }))
                    .into_any_element()
            })
            .into_any_element()
    }

    /// the text of the turn ending at row `ix`: everything the agent said since
    /// the message that started it.
    fn turn_text(&self, session: SessionId, ix: usize) -> String {
        let Some(open) = self.model.open_of(session) else { return String::new() };
        let mut parts = Vec::new();
        for j in (0..ix).rev() {
            let Some((item, depth)) = open.row(j) else { break };
            match &item.body {
                ItemBody::User { text, .. } if depth == 0 && !text.starts_with('<') => break,
                ItemBody::Text { text, .. } if depth == 0 && !text.trim().is_empty() => parts.push(text.trim().to_owned()),
                _ => {}
            }
        }
        parts.reverse();
        parts.join("\n\n")
    }

    /// a mermaid diagram (`diagram`) or a formula, drawn once and kept. one
    /// that can't be drawn is shown as its source with the reason, so nothing
    /// the agent wrote is ever hidden.
    #[cfg(feature = "rich")]
    fn picture(&self, diagram: bool, source: String) -> AnyElement {
        let p = self.palette.get();
        let key = (p.dark, diagram, source);
        let mut drawn = self.drawn.borrow_mut();
        if drawn.len() > 300 && !drawn.contains_key(&key) {
            drawn.clear();
        }
        let source = key.2.clone();
        let result = drawn.entry(key).or_insert_with(|| {
            let rgb = |c: Hsla| {
                let c = c.to_rgb();
                [(c.r * 255.0) as u8, (c.g * 255.0) as u8, (c.b * 255.0) as u8]
            };
            let style = tessel_rich::Style { dark: p.dark, text: rgb(p.label), muted: rgb(p.secondary), background: rgb(p.window), accent: rgb(p.accent), font_px: 13.0 };
            let svg = if diagram { tessel_rich::mermaid(&source, &style) } else { tessel_rich::math(&source, true, &style) };
            svg.map(|svg| (Arc::new(Image::from_bytes(ImageFormat::Svg, svg.data.into_bytes())), svg.width, svg.height))
        });
        match result {
            Ok((image, w, h)) => {
                // never wider than the column it sits in; never scaled up.
                let scale = ((theme::READING_W - 48.0) / *w).min(1.0);
                h_flex().when(!diagram, |d| d.justify_center()).py_1().child(img(image.clone()).w(px(*w * scale)).h(px(*h * scale))).into_any_element()
            }
            Err(why) => v_flex()
                .gap_1()
                .child(div().p_2().rounded(px(theme::R_TILE)).bg(p.fill).set(Type::Code).text_color(p.label).child(source))
                .child(div().set(Type::Subheadline).text_color(p.secondary).child(format!("Couldn't draw this {}: {why}", if diagram { "diagram" } else { "formula" })))
                .into_any_element(),
        }
    }

    /// the permission requests and questions for the open session. attached to
    /// the composer so it is always in the same place.
    fn prompt_cards(&self, pending: &[PermissionRequest], cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let mut col = v_flex().w_full().pb_2().gap_2();
        for (ix, req) in pending.iter().enumerate() {
            // orchard's card: raised on a hairline, a soft shadow; what it needs from
            // you is said by the blue dot and the words, not by a coloured frame.
            let mut card = v_flex().relative().p(px(14.)).gap(px(10.)).rounded(px(theme::R_CARD)).border_1().border_color(p.separator);
            // liquid: glass with the colour of waiting on you in it, over the chat it floats on.
            card = if crate::glass::liquid() { card.child(glass_tinted(theme::R_CARD, p.blocked.opacity(0.22))) } else { card.bg(p.raised).shadow_sm() };
            if req.plan.is_some() {
                let (approve, back) = (req.request_id.clone(), req.request_id.clone());
                card = card
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .child(h_flex().w(px(14.)).flex_shrink_0().justify_center().child(frame::mark(frame::Mark::Needs, false, &p)))
                            .child(div().flex_1().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child("Plan ready"))
                            .child(plan_button(&p, ix, false).on_click(cx.listener(move |this, _, window, cx| this.keep_planning(back.clone(), window, cx))))
                            .child(plan_button(&p, ix, true).on_click(cx.listener(move |this, _, _, _| {
                                this.answer(approve.clone(), PermissionDecision::Allow { updated_input: None })
                            }))),
                    );
            } else if req.is_question {
                let questions = questions_of(req);
                let picked = self.answers.get(&req.request_id);
                for (qi, q) in questions.iter().enumerate() {
                    let question = q.get("question").and_then(|v| v.as_str()).unwrap_or("The agent has a question.").to_owned();
                    let many = q.get("multiSelect").and_then(|v| v.as_bool()).unwrap_or(false);
                    let chosen = picked.and_then(|m| m.get(&question));
                    let options = q.get("options").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                    let about = |o: &serde_json::Value| o.get("description").and_then(|v| v.as_str()).map(str::trim).filter(|d| !d.is_empty()).map(str::to_owned);
                    let explained = options.iter().any(|o| about(o).is_some());
                    let mut opts = if explained { v_flex().w_full().gap(px(6.)) } else { h_flex().gap(px(6.)).flex_wrap() };
                    for (oi, o) in options.iter().enumerate() {
                        let label = o.get("label").and_then(|v| v.as_str()).unwrap_or("?").to_owned();
                        let on = chosen.is_some_and(|c| c.as_str() == Some(&label) || c.as_array().is_some_and(|all| all.iter().any(|v| v.as_str() == Some(&label))));
                        let (r, qu, la) = (req.clone(), question.clone(), label.clone());
                        opts = opts.child(
                            h_flex()
                                .id(SharedString::from(format!("option-{}", ix * 10_000 + qi * 100 + oi)))
                                .test_support()
                                .aria_label(SharedString::from(label.clone()))
                                .when(explained, |d| d.w_full())
                                .items_start()
                                .px(px(10.))
                                .py(px(7.))
                                .gap(px(9.))
                                .rounded(px(theme::R_TILE))
                                .border_1()
                                .border_color(if on { p.label } else { p.separator })
                                .cursor_pointer()
                                .when(!on, |d| d.hover(|d| d.bg(p.hover)))
                                .child(h_flex().h(px(18.)).flex_shrink_0().items_center().child(choice_mark(on, many, &p)))
                                .child(
                                    v_flex()
                                        .min_w_0()
                                        .gap(px(2.))
                                        .child(div().set(Type::Callout).font_weight(FontWeight::MEDIUM).text_color(p.label).child(label))
                                        .children(about(o).map(|a| div().set(Type::Subheadline).text_color(p.secondary).child(a))),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| this.pick(&r, qu.clone(), la.clone(), many, cx))),
                        );
                    }
                    card = card.child(
                        h_flex()
                            .gap(px(8.))
                            .items_baseline()
                            .child(div().min_w_0().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child(question))
                            .when(many, |d| d.child(div().flex_shrink_0().set(Type::Subheadline).text_color(p.secondary).child("Pick any"))),
                    );
                    card = card.child(opts);
                }
                let (rid, whole) = (req.request_id.clone(), req.clone());
                let ready = picked.map_or(0, serde_json::Map::len) >= questions.len();
                card = card.child(
                    h_flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(theme::button(&p, format!("skip-{ix}"), "Don't answer", None, theme::ButtonKind::Secondary).test_support().on_click(cx.listener(
                            move |this, _, _, _| this.answer(rid.clone(), PermissionDecision::Deny { message: "the user chose not to answer".into() }),
                        )))
                        .child(
                            theme::button(&p, format!("send-answers-{ix}"), if questions.len() == 1 { "Send answer" } else { "Send answers" }, None, theme::when(ready, theme::ButtonKind::Primary))
                                .test_support()
                                .on_click(cx.listener(move |this, _, _, cx| this.send_answers(&whole, cx))),
                        ),
                );
            } else {
                let detail = req
                    .input
                    .get("command")
                    .or_else(|| req.input.get("file_path"))
                    .and_then(|v| v.as_str())
                    .map(str::to_owned)
                    .unwrap_or_else(|| req.input.to_string());
                let (allow, deny) = (req.request_id.clone(), req.request_id.clone());
                let (_, kind, what, _) = tool_parts(&req.tool, &req.input);
                card = card
                    // what it wants, the way a tool row says it.
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .set(Type::Body)
                            .child(h_flex().w(px(14.)).flex_shrink_0().justify_center().child(frame::mark(frame::Mark::Needs, false, &p)))
                            .child(div().flex_shrink_0().font_weight(FontWeight::MEDIUM).text_color(p.label).child(kind))
                            .child(div().min_w_0().truncate().text_color(p.secondary).child(what)),
                    )
                    // the whole of it, as it'll run.
                    .child(div().ml(px(22.)).px(px(10.)).py(px(8.)).rounded(px(theme::R_TILE)).bg(p.label.opacity(0.05)).set(Type::Code).text_color(p.secondary).line_clamp(6).child(detail))
                    .children(self.always_el(ix, req, cx))
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .pl(px(22.))
                            .child(h_flex().gap(px(6.)).set(Type::Subheadline).text_color(p.tertiary).when_some(self.keys_for("session.allow"), |d, k| d.child(theme::keycaps(&p, &k)).child("allow")))
                            .child(div().flex_1())
                            .child(theme::button(&p, format!("deny-{ix}"), "Deny", None, theme::ButtonKind::Secondary).test_support().on_click(cx.listener(move |this, _, _, _| {
                                this.answer(deny.clone(), PermissionDecision::Deny { message: String::new() })
                            })))
                            .child(theme::button(&p, format!("allow-{ix}"), "Allow", None, theme::ButtonKind::Primary).test_support().on_click(cx.listener(move |this, _, _, _| {
                                this.answer(allow.clone(), PermissionDecision::Allow { updated_input: None })
                            }))),
                    );
            }
            col = col.child(card);
        }
        col.into_any_element()
    }

    /// advance everything that is moving. returns true while anything still is.
    fn animate(&mut self, cx: &App) -> bool {
        let cards_moving = self.overview_fade.is_moving() || self.cards.values().any(|c| c.iter().any(Spring::is_moving));
        let drawers_moving = self.drawers.iter().any(|d| d.w.is_moving()) || self.panes_moving();
        let moving = drawers_moving || self.zoom.as_ref().is_some_and(|z| z.way.is_moving()) || self.row_fx.is_moving() || self.prompt_open.is_moving() || cards_moving;
        if !moving {
            self.ticker.rest();
            return false;
        }
        // the app's clock, not the wall clock, so a test can step time.
        let dt = self.ticker.dt(cx.background_executor().now());
        let reduced = cx.reduce_motion();
        let mut still = self.step_panes(dt, reduced);
        for d in &mut self.drawers {
            still |= d.w.step(dt, reduced);
        }
        still |= self.row_fx.step(dt, reduced);
        still |= self.prompt_open.step(dt, reduced);
        still |= self.overview_fade.step(dt, reduced);
        if let Some(z) = self.zoom.as_mut() {
            still |= z.way.step(dt, reduced);
        }
        for card in self.cards.values_mut() {
            for spring in card.iter_mut() {
                still |= spring.step(dt, reduced);
            }
        }
        if !self.overview && !self.overview_fade.is_moving() && self.overview_fade.value() == 0.0 {
            // fully closed: the cards are sidebar rows again.
            self.cards.clear();
        }
        if !self.prompt_open.is_moving() && self.prompt_open.value() == 0.0 {
            self.prompt_ghost.clear();
        }
        still
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let start = Instant::now();
        #[cfg(feature = "hot")]
        let el = subsecond::call(|| self.render_shell(window, cx).into_any_element());
        #[cfg(not(feature = "hot"))]
        let el = self.render_shell(window, cx).into_any_element();
        self.render_us += start.elapsed().as_micros() as u64;
        el
    }
}

impl Shell {
    fn render_shell(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.talk_focus) && self.stage_pick.as_deref() == Some("talk") {
            self.talk_input.update(cx, |s, cx| s.focus(window, cx));
        }
        // once the window has its view: drops of pictures and promised files.
        if let Some(tx) = self.drops.take() {
            match view_of(window) {
                Some(v) => crate::drops::install(v, tx),
                None => self.drops = Some(tx),
            }
        }
        MARK_PALETTE.with(|c| c.set(self.palette.get()));
        browser::floats_reset();
        // which pane shows which chat, now that the layout may have changed.
        self.sync_views(cx);
        self.ensure_scripts_form(window, cx);
        self.ensure_host_form(window, cx);
        self.fill_profile(window, cx);
        if std::mem::take(&mut self.visual_panes_next) {
            self.show_visual_panes(window, cx);
        }
        self.sync_browser(window, cx);
        if let Some(more) = self.draft_append.take() {
            let next = format!("{}{more}", self.composer.read(cx).value().trim_end());
            let last = next.split('\n').count().saturating_sub(1) as u32;
            self.composer.update(cx, |s, cx| {
                s.set_value(next, window, cx);
                s.set_cursor_position(gpui_kit::component::input::Position { line: last, character: u32::MAX }, window, cx);
            });
        }
        if std::mem::take(&mut self.reveal_browser) && !self.browser_visible() {
            self.show_browser(window, cx);
        }
        if std::mem::take(&mut self.doc_reveal) {
            self.show_doc(window, cx);
        }
        self.sync_doc();
        if let Some(more) = self.new_append.take() {
            let next = format!("{}{more}", self.new_prompt.read(cx).value().trim_end());
            let last = next.split('\n').count().saturating_sub(1) as u32;
            self.new_prompt.update(cx, |s, cx| {
                s.set_value(next, window, cx);
                s.set_cursor_position(gpui_kit::component::input::Position { line: last, character: u32::MAX }, window, cx);
            });
        }
        if let Some(draft) = self.draft_to_set.take() {
            self.composer.update(cx, |c, cx| c.set_value(draft, window, cx));
        }
        if std::mem::take(&mut self.focus_composer_next) {
            self.composer.update(cx, |c, cx| c.focus(window, cx));
        }
        // TESSEL_FRAME_LOG=1: when each frame is built, and how long since the last.
        if std::env::var_os("TESSEL_FRAME_LOG").is_some() {
            thread_local!(static LAST: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) });
            let now = Instant::now();
            let gap = LAST.with(|l| l.replace(Some(now))).map(|t| now.duration_since(t).as_millis());
            FRAME_START.with(|f| f.set(Some(now)));
            eprintln!("frame: {gap:?} ms since the last");
        }
        if !self.spinning && self.wants_spin() {
            self.spin(window, cx);
        }
        let active = window.is_window_active();
        if active && !self.window_active {
            // coming back to the window counts as looking at what's open.
            self.window_active = true;
            self.mark_open_seen();
            self.reflow_sidebar();
        }
        self.window_active = active;

        // panes head for wherever the layout and the room now put them.
        self.fullscreen = window.is_fullscreen();
        self.load_earlier_near_top(cx);
        self.sync_panes();
        self.prepare_asks(window, cx);
        self.sync_surfaces_dock(cx);
        self.sync_terminals(window, cx);
        self.step_bench_term(window, cx);
        self.sync_git_message(window, cx);
        if std::mem::take(&mut self.clear_new_prompt) {
            self.new_prompt.update(cx, |s, cx| s.set_value("", window, cx));
        }
        // an `@` wants the session's files.
        if mentions::mention_at_end(&self.composer.read(cx).value()).is_some_and(|(k, ..)| k == mentions::Mention::File) {
            self.want_files();
        }
        if !self.palette_ui.open && std::mem::take(&mut self.theme_preview_by_palette) {
            self.preview_theme(None, window, cx);
        }
        // the panel follows the open session, and a file that has arrived gets its editor.
        self.switch_workspace();
        self.materialize_file(window, cx);
        self.place_caret(window, cx);

        let animating = self.animate(cx);
        if animating {
            window.request_animation_frame();
        }
        if let Some(interval) = window.refresh_interval(cx) {
            self.refresh_ms = interval.as_secs_f32() * 1000.0;
        }
        if let Some((phase, frames)) = self.bench.as_mut() {
            frames.push((*phase, Instant::now(), animating));
            if !active {
                self.bench_inactive_frames += 1;
            }
        }

        if self.have_sessions
            && let Some(from) = self.bench_from.take()
        {
            // this is when the frame is built, a few ms before it is on glass.
            println!("first frame with sessions: {} ms after main()", from.elapsed().as_millis());
            cx.defer(|cx| cx.quit());
        }

        let viewport = window.viewport_size();
        self.viewport = (f32::from(viewport.width), f32::from(viewport.height));
        if std::mem::take(&mut self.focus_overview) {
            window.focus(&self.overview_focus, cx);
        }
        if window.focused(cx).is_none() {
            window.focus(&self.root_focus, cx);
        }
        if std::mem::take(&mut self.focus_sheet) {
            match self.sheet {
                Some(projects::Sheet::Clone) => self.github_repo.update(cx, |s, cx| s.focus(window, cx)),
                Some(projects::Sheet::Folder) => {}
                _ => self.project_name.update(cx, |s, cx| s.focus(window, cx)),
            }
        }
        if std::mem::take(&mut self.focus_settings) {
            window.focus(&self.settings_focus, cx);
        }

        let now = now_ms();
        let p = self.palette.get();
        let show_overview = self.overview || self.overview_fade.value() > 0.001;
        let ui = self.ui.clone();
        let root = self.node(&ui.root, false, now, cx);
        let font = crate::theme::ui_font(ui.theme.font.as_deref()).map(str::to_owned);

        // glass: nothing opaque under the frame, so the blurred desktop shows through it.
        // felt: the cloth is drawn under everything, and the frame is clear over it.
        let glass = self.ui.theme.glass.unwrap_or(false);
        let felt = self.felt_on();
        div()
            .id("shell")
            .relative()
            .size_full()
            .when(!glass, |d| d.bg(p.window))
            .when(felt, |d| d.child(self.felt_el(cx)))
            .text_color(p.label)
            .set(Type::Body)
            .when_some(font, |d, f| d.font_family(f))
            .when(!ui.theme.features.is_empty(), |d| d.font_features(crate::theme::features(&ui.theme.features)))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if this.drag.is_some() {
                    this.drag_to(f32::from(ev.position.x), cx);
                }
                if this.pane_drag.is_some() {
                    this.pane_drag_to(f32::from(ev.position.x), f32::from(ev.position.y), cx);
                }
                if this.pane_move.is_some() {
                    this.pane_move_to(f32::from(ev.position.x), f32::from(ev.position.y), cx);
                }
                if let Some((y0, h0)) = this.tree_drag {
                    this.tree_h = (h0 + f32::from(ev.position.y) - y0).clamp(60., 4000.);
                    cx.notify();
                }
            }))
            .track_focus(&self.root_focus)
            .on_action(cx.listener(|this, run: &crate::RunCommand, window, cx| this.run_command(run.0, window, cx)))
            .on_action(cx.listener(|this, _: &crate::SplitRight, window, cx| this.split_focused_right(window, cx)))
            .on_action(cx.listener(|this, _: &crate::SplitDown, window, cx| this.split_focused_down(window, cx)))
            .on_action(cx.listener(|this, _: &crate::NewTerminal, window, cx| {
                if let Err(e) = this.exec("terminal.new", &serde_json::json!({}), window, cx) {
                    this.error = Some(e);
                }
            }))
            .on_action(cx.listener(|this, _: &crate::ClosePane, window, cx| this.close_focused(window, cx)))
            .on_action(cx.listener(|this, _: &crate::Favorite1, window, cx| this.run_key("model.favorite", serde_json::json!({"n": 1}), window, cx)))
            .on_action(cx.listener(|this, _: &crate::Favorite2, window, cx| this.run_key("model.favorite", serde_json::json!({"n": 2}), window, cx)))
            .on_action(cx.listener(|this, _: &crate::Favorite3, window, cx| this.run_key("model.favorite", serde_json::json!({"n": 3}), window, cx)))
            .on_action(cx.listener(|this, _: &crate::Favorite4, window, cx| this.run_key("model.favorite", serde_json::json!({"n": 4}), window, cx)))
            .on_action(cx.listener(|this, _: &crate::Favorite5, window, cx| this.run_key("model.favorite", serde_json::json!({"n": 5}), window, cx)))
            .on_action(cx.listener(|this, _: &crate::NextEffort, window, cx| this.run_key("model.effort", serde_json::json!({}), window, cx)))
            .on_action(cx.listener(|this, _: &crate::ToggleFast, window, cx| this.run_key("model.fast", serde_json::json!({}), window, cx)))
            .on_action(cx.listener(|this, _: &crate::AttachFiles, window, cx| this.run_key("composer.attach", serde_json::json!({}), window, cx)))
            .on_action(cx.listener(|this, _: &crate::NextAttention, _, cx| this.next_attention(cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, window, cx| {
                this.drag_end(cx);
                this.tree_drag = None;
                this.pane_drag_end(window, cx);
                this.pane_move_end(window, cx);
            }))
            // drop a file anywhere on the window to send it with the next message.
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| this.attach_paths(paths.paths().to_vec(), window, cx)))
            // a click outside a page takes the keyboard back from it.
            .capture_any_mouse_down(cx.listener(|this, ev: &MouseDownEvent, window, cx| this.page_focus(ev.position, window, cx)))
            .children(root)
            .when(show_overview, |d| d.child(self.overview_layer(now, cx)))
            .when(self.palette_ui.open, |d| d.child(self.palette_layer(window, cx)))
            .when_some(self.sheet, |d, sheet| d.child(self.sheet_layer(sheet, cx)))
            .when(self.settings_open, |d| d.child(self.settings_layer(cx)))
            .when(self.flow_open(), |d| d.child(self.setup_flow_layer(cx)))
            .when(self.wf_form.is_some(), |d| d.child(self.workflow_layer(cx)))
            .children(self.notice_floats().then(|| self.notices(cx)).flatten().map(|n| div().absolute().top(px(10.)).left_0().right_0().flex().justify_center().child(n)))
            .child(div().absolute().size_0().child(AnyView::from(self.tick.clone())))
            // painted last: the liquid glass under the surfaces painted this frame.
            .child(canvas(|_, _, _| {}, |_, _, window, _| crate::glass::sync(view_of(window).unwrap_or(0))).absolute().size_0())
            // TESSEL_FRAME_LOG: painted last, so it sees the whole frame's cost.
            .when(std::env::var_os("TESSEL_FRAME_LOG").is_some(), |d| {
                d.child(
                    canvas(|_, _, _| {}, |_, _, _, _| {
                        if let Some(t) = FRAME_START.with(|f| f.take()) {
                            eprintln!("built, laid out and painted in {} ms", t.elapsed().as_millis());
                        }
                    })
                    .absolute()
                    .size_0(),
                )
            })
    }
}

/// the sidebar's fixed rows above the list.
const NAV_ROW_H: f32 = theme::SIDE_ROW_H;
const NAV_PAD: f32 = 8.0;
/// how far the list starts below the top of the sidebar's content.
const PICKER_GAP: f32 = 6.0;
/// the machine card, then new session and all sessions.
pub(crate) const NAV_H: f32 = hosts::PICKER_H + PICKER_GAP + NAV_ROW_H * 2.0 + NAV_PAD;

/// how far in a session's row starts: under its project's name, past the
/// disclosure and tile.
/// where a chat's title starts in the sidebar: under its project's name.
const SESSION_INDENT: f32 = 30.0;
const MARK_COL: f32 = 22.0;

/// a session's second line, and the time to show beside its name: why it
/// wants you and for how long, or what it is doing and for how long.
fn row_lines(s: &SessionSummary, in_queue: bool, now: Millis) -> (String, Option<String>) {
    if let Some(wait) = &s.waiting {
        (format!("Usage limit until {}", standing::when(wait.until_ms, now)), None)
    } else if let Some(want) = wants(s).filter(|w| *w != Want::Stuck) {
        let what = match want {
            Want::Plan => "Plan ready",
            Want::Question => "Asked you a question",
            Want::Blocked => "Needs you",
            _ => "Needs permission",
        };
        (what.to_owned(), wants_since(s).map(|since| ago(since, now)))
    } else if in_queue {
        let a = s.attention.as_ref();
        let why = match a.map(|a| a.reason) {
            Some(AttentionReason::Finished) => "Finished".into(),
            Some(AttentionReason::Errored) => "Stopped with an error".into(),
            _ => "Needs you".into(),
        };
        (why, Some(ago(a.map_or(now, |a| a.since_ms), now)))
    } else if !s.tasks.is_empty() && s.run_state != RunState::Stalled {
        let agents = s.tasks.iter().filter(|t| !t.background).count();
        let background = s.tasks.len() - agents;
        let what = match (agents, background) {
            (1, 0) => "1 subagent working".to_owned(),
            (n, 0) => format!("{n} subagents working"),
            (0, 1) => "1 command in the background".to_owned(),
            (0, n) => format!("{n} commands in the background"),
            (a, b) => format!("{a} subagent{} · {b} in the background", if a == 1 { "" } else { "s" }),
        };
        (what, s.activity_since_ms.map(|since| ago(since, now)))
    } else {
        match (&s.run_state, &s.activity, s.activity_since_ms) {
            (RunState::Working | RunState::Starting | RunState::Stalled, Some(a), Some(since)) => {
                (if s.run_state == RunState::Stalled { format!("Stuck: {a}") } else { sentence(a) }, Some(ago(since, now)))
            }
            (RunState::Idle, None, _) => ("Idle".to_owned(), (s.updated_ms.max(s.created_ms) > 0).then(|| ago(s.updated_ms.max(s.created_ms), now))),
            (state, activity, _) => (activity.as_deref().map(sentence).unwrap_or_else(|| state_word(state).to_owned()), None),
        }
    }
}

fn plan_button(p: &Palette, ix: usize, approve: bool) -> gpui_kit::base::test_support::Observed<Stateful<Div>> {
    if approve {
        theme::button(p, format!("plan-approve-{ix}"), "Approve plan", None, theme::ButtonKind::Primary).test_support()
    } else {
        theme::button(p, format!("plan-back-{ix}"), "Keep planning", None, theme::ButtonKind::Secondary).tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new("Type what should change first").build(w, cx)).test_support()
    }
}

pub(crate) fn plain_error(text: &str) -> Option<&'static str> {
    let low = text.to_lowercase();
    let after = low.split("api error").nth(1)?;
    let code: String = after.trim_start_matches([':', ' ']).chars().take_while(char::is_ascii_digit).collect();
    match code.as_str() {
        "529" => Some("Claude is overloaded"),
        _ if after.contains("overloaded") => Some("Claude is overloaded"),
        "500" | "502" | "503" | "504" => Some("Claude isn't answering right now"),
        "429" => Some("Too many requests at once"),
        _ => None,
    }
}

fn said_again(open: &Open, ix: usize, text: &str) -> bool {
    let said = text.trim();
    said.to_lowercase().contains("api error") && ((ix + 1)..open.len().min(ix + 4)).any(|j| open.row(j).is_some_and(|(i, _)| matches!(&i.body, ItemBody::Notice { level: NoticeLevel::Error, text } if text.trim() == said)))
}

fn card_reason(s: &SessionSummary) -> Option<String> {
    match wants(s)? {
        Want::Permission => s.activity.as_deref().map(|a| a.trim_start_matches("wants to: ").to_owned()),
        Want::Blocked => s.attention.as_ref().and_then(|a| a.note.as_deref()).map(|n| sentence(n.trim_start_matches("Blocked:").trim())),
        _ => None,
    }
    .filter(|t| !t.trim().is_empty())
}

/// the trace: how much the agent produced in each of the last sixty seconds'
/// two-second slices, oldest on the left. drawn as one element that paints
/// its bars, so thirty of them cost nothing to lay out.
pub(crate) fn trace(values: &[u16], color: Hsla, width: f32, height: f32) -> impl IntoElement {
    let values = values.to_vec();
    // a quiet agent's few bytes must not be scaled up to look busy.
    let scale = f32::from(values.iter().copied().max().unwrap_or(0)).max(240.0);
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let n = values.len().max(1) as f32;
            let slot = bounds.size.width / n;
            for (i, v) in values.iter().enumerate() {
                let frac = (f32::from(*v) / scale).sqrt().clamp(0.0, 1.0);
                // silence is a hairline, so a flat stretch is visibly flat and not just absent.
                let h = (bounds.size.height * frac).max(px(1.));
                let origin = point(bounds.origin.x + slot * i as f32, bounds.origin.y + bounds.size.height - h);
                window.paint_quad(fill(Bounds::new(origin, size((slot - px(1.)).max(px(1.)), h)), color));
            }
        },
    )
    .w(px(width))
    .h(px(height))
    .flex_shrink_0()
}

pub(crate) fn state_word(s: &RunState) -> &'static str {
    match s {
        RunState::Starting => "Starting",
        RunState::Working => "Working",
        RunState::NeedsPermission => "Needs permission",
        RunState::NeedsInput => "Asked a question",
        RunState::Idle => "Idle",
        RunState::Stalled => "Stuck",
        RunState::Limited { .. } => "Usage limit reached",
        RunState::Errored => "Stopped with an error",
        RunState::Unknown => "",
    }
}

/// what a session's state looks like at a glance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Mark {
    /// blocked on you.
    Diamond(Hsla),
    Check(Hsla),
    Cross(Hsla),
    /// paused for a reason that isn't you (stalled, rate limited): a solid dot.
    Dot(Hsla),
    /// working right now: the tiles chasing round.
    Working(Hsla),
    /// at rest: an empty ring.
    Ring(Hsla),
}

/// each state has its own shape, so colour is never the only thing telling
/// them apart. colour appears only on the three that want you.
pub(crate) fn state_mark(s: &SessionSummary, p: &Palette) -> Mark {
    match (&s.run_state, s.attention.as_ref().map(|a| a.reason)) {
        (RunState::NeedsPermission | RunState::NeedsInput, _) => Mark::Diamond(theme::needs(p)),
        (RunState::Errored, _) | (_, Some(AttentionReason::Errored)) => Mark::Cross(p.failed),
        _ if s.waiting.is_some() => Mark::Dot(p.tertiary),
        _ if s.asking.is_some() => Mark::Diamond(theme::needs(p)),
        (_, Some(AttentionReason::Blocked)) => Mark::Diamond(theme::needs(p)),
        _ if working_below(s) => Mark::Working(theme::working(p)),
        (_, Some(AttentionReason::Finished)) => Mark::Check(p.finished),
        (RunState::Working | RunState::Starting, _) => Mark::Working(theme::working(p)),
        (RunState::Stalled, _) => Mark::Diamond(theme::needs(p)),
        (RunState::Limited { .. }, _) => Mark::Dot(p.tertiary),
        _ => Mark::Ring(p.tertiary.opacity(0.7)),
    }
}

pub(crate) fn working_below(s: &SessionSummary) -> bool {
    s.background_tasks > 0 || !s.tasks.is_empty()
}

/// how often the beat in `Shell::new` looks for something to set turning.
pub(crate) const BEAT_MS: u64 = 250;

/// the least time between two frames of the working rings: 60 a second, on the
/// display's beat, however fast it refreshes.
const SPIN_FRAME: Duration = Duration::from_millis(15);

/// one orbit of the working ring, as orchard's StatusDot turns it.
const ORBIT_MS: u64 = 950;

/// tessel's status, in orchard's one dot language: an 8pt core that never
/// changes size, its colour the state, and, while work is going on, a ring
/// outside it (so starting or finishing never moves the layout): a faint
/// track and one arc orbiting the core.
/// a moving dot in a slot its ring fits in, for anywhere an edge could clip it.
fn questions_of(request: &PermissionRequest) -> Vec<serde_json::Value> {
    request.input.get("questions").and_then(|q| q.as_array()).cloned().unwrap_or_default()
}

pub(crate) fn choice_mark(on: bool, many: bool, p: &Palette) -> Div {
    let ink = theme::best_ink(p.label);
    h_flex()
        .size(px(16.))
        .flex_shrink_0()
        .justify_center()
        .map(|d| if many { d.rounded(px(5.)) } else { d.rounded_full() })
        .border_1()
        .border_color(if on { p.label } else { p.tertiary })
        .when(on, |d| d.bg(p.label))
        .when(on && many, |d| d.child(gpui_kit::component::Icon::empty().path("icons/check.svg").size(px(11.)).text_color(ink)))
        .when(on && !many, |d| d.child(div().size(px(6.)).rounded_full().bg(ink)))
}

pub(crate) fn live_dot(core: Hsla, p: &Palette) -> Div {
    h_flex().size(px(18.)).flex_shrink_0().justify_center().child(status_dot(core, true, p))
}

pub(crate) fn status_dot(core: Hsla, live: bool, p: &Palette) -> Div {
    let track = p.label.opacity(0.14);
    let mut dot = div().relative().size(px(8.)).flex_shrink_0().child(div().size_full().rounded_full().bg(core));
    if live {
        let ring = held_canvas(Held::Ring { core, track })
        .absolute()
        .left(px(-5.))
        .top(px(-5.))
        .size(px(18.));
        dot = dot.child(ring);
    }
    dot
}

fn paint_ring(bounds: Bounds<Pixels>, core: Hsla, track: Hsla, window: &mut Window) {
    let c = bounds.center();
    let r = f32::from(bounds.size.width) / 2.0 - 1.2;
    let arc = |from: f32, len: f32| {
        let mut b = PathBuilder::stroke(px(2.1));
        let n = 14;
        for i in 0..=n {
            let t = from + len * i as f32 / n as f32;
            let at = point(c.x + px(r * t.cos()), c.y + px(r * t.sin()));
            if i == 0 { b.move_to(at) } else { b.line_to(at) }
        }
        b.build().ok()
    };
    if let Some(path) = arc(0.0, std::f32::consts::TAU) {
        window.paint_path(path, track);
    }
    let turn = (now_ms() % ORBIT_MS) as f32 / ORBIT_MS as f32;
    if let Some(path) = arc(turn * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2, std::f32::consts::TAU * 0.22) {
        window.paint_path(path, core);
    }
}

#[derive(Clone, Copy)]
enum Held {
    Ring { core: Hsla, track: Hsla },
}

fn paint_held(h: Held, bounds: Bounds<Pixels>, window: &mut Window) {
    match h {
        Held::Ring { core, track } => paint_ring(bounds, core, track, window),
    }
}

fn held_canvas(h: Held) -> Canvas<()> {
    let part = HOLDING.with(|k| k.get());
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| match part {
            Some(key) => {
                let mask = window.content_mask();
                HELD.with(|r| r.borrow_mut().entry(key).or_default().push((h, bounds, mask)));
            }
            None => paint_held(h, bounds, window),
        },
    )
}

#[cfg(test)]
pub(crate) fn rings_held(key: &'static str) -> usize {
    HELD.with(|r| r.borrow().get(key).map_or(0, |v| v.iter().filter(|(h, ..)| matches!(h, Held::Ring { .. })).count()))
}

pub(crate) static OUTSIDE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
pub(crate) static INDOORS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn outside() -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    OUTSIDE.fetch_add(1, Relaxed);
    !INDOORS.load(Relaxed)
}

pub(crate) fn open_url(cx: &App, url: &str) {
    if outside() {
        cx.open_url(url);
    }
}

pub(crate) fn detached(cmd: &mut std::process::Command) {
    if !outside() {
        return;
    }
    if let Ok(mut child) = cmd.spawn() {
        std::thread::spawn(move || child.wait());
    }
}

pub(crate) fn holding() -> Option<&'static str> {
    HOLDING.with(|h| h.get())
}

pub(crate) fn held_by<R>(key: Option<&'static str>, f: impl FnOnce() -> R) -> R {
    let was = HOLDING.with(|h| h.replace(key));
    let out = f();
    HOLDING.with(|h| h.set(was));
    out
}

pub(crate) fn hold(key: Option<&'static str>) {
    if let Some(k) = key {
        HELD.with(|r| r.borrow_mut().entry(k).or_default().clear());
    }
    HOLDING.with(|h| h.set(key));
}

pub(crate) fn held(key: &'static str) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            let marks = HELD.with(|r| r.borrow().get(key).cloned().unwrap_or_default());
            for (h, bounds, mask) in marks {
                window.with_content_mask(Some(mask), |window| paint_held(h, bounds, window));
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

thread_local! {
    static HOLDING: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
    static HELD: std::cell::RefCell<HashMap<&'static str, Vec<(Held, Bounds<Pixels>, ContentMask<Pixels>)>>> = std::cell::RefCell::new(HashMap::default());
    /// when the frame being drawn started building, for TESSEL_FRAME_LOG.
    static FRAME_START: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    /// the palette marks are drawn in, set as each frame starts.
    static MARK_PALETTE: std::cell::Cell<Palette> = std::cell::Cell::new(Palette::dark());
}

fn mark(m: Mark) -> impl IntoElement {
    let p = MARK_PALETTE.with(|c| c.get());
    let kind = match m {
        Mark::Working(_) => frame::Mark::Working,
        Mark::Diamond(_) => frame::Mark::Needs,
        Mark::Check(_) => frame::Mark::Done,
        Mark::Cross(_) => frame::Mark::Failed,
        Mark::Dot(_) => frame::Mark::Queued,
        Mark::Ring(_) => frame::Mark::Rest,
    };
    frame::mark(kind, true, &p)
}

/// the report inside a subagent's hand-back, which arrives as a user message
/// wrapped in `<agent-message>` with a preamble for the model. `None` for
/// anything a person actually wrote.
/// run `f` on the shell, in the window the task was started for.
pub(crate) fn in_window<R>(this: &WeakEntity<Shell>, cx: &mut AsyncWindowContext, f: impl FnOnce(&mut Shell, &mut Window, &mut Context<Shell>) -> R) -> gpui_kit::Result<R> {
    cx.update(|window, app| this.update(app, |s, cx| f(s, window, cx)))?
}

/// claude code tells the agent a background task ended as a message "from
/// the user": `<task-notification>` with the task's summary and status. it
/// isn't from the person, so it's shown as what it is. (summary, whether it went well.)
fn task_note(text: &str) -> Option<(String, bool)> {
    let body = text.trim_start().strip_prefix("<task-notification>")?;
    let tag = |name: &str| {
        let open = format!("<{name}>");
        let close = format!("</{name}>");
        let from = body.find(&open)? + open.len();
        let to = body[from..].find(&close)? + from;
        Some(body[from..to].trim().to_owned())
    };
    let summary = tag("summary").unwrap_or_else(|| "A background task ended".to_owned());
    let ok = tag("status").is_none_or(|s| s == "completed");
    Some((summary, ok))
}

/// written by the person, not something the harness put in their place.
fn from_person(text: &str) -> bool {
    handback(text).is_none() && task_note(text).is_none() && !text.starts_with("<surface-event")
}

fn handback(text: &str) -> Option<String> {
    // claude code may put a line before it ("Another Claude session sent a message:").
    // only that: a person who writes about one is still a person.
    let text = text.trim_start();
    let at = text.find("<agent-message")?;
    let before = text[..at].trim();
    if !before.is_empty() && (before.contains('\n') || !before.ends_with(':') || before.len() > 120) {
        return None;
    }
    let body = text[at..].strip_prefix("<agent-message")?;
    let body = body.split_once('>')?.1;
    let body = body.rsplit_once("</agent-message>").map_or(body, |(b, _)| b);
    let report = body.split_once("The report follows:").map_or(body, |(_, r)| r);
    // the harness indents every line of the report by two spaces.
    let lines: Vec<&str> = report.lines().map(|l| l.strip_prefix("  ").unwrap_or(l)).collect();
    Some(lines.join("\n").trim().to_owned())
}

impl Shell {
    /// what you said, as marks down the transcript's edge: hover for the list,
    /// click to go there.
    pub(crate) fn message_rail(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let Some(open) = self.model.open.as_ref() else { return div().into_any_element() };
        let mut said: Vec<(usize, String)> = Vec::new();
        for ix in 0..open.len() {
            if let Some((item, 0)) = open.row(ix)
                && let ItemBody::User { text, .. } = &item.body
                && from_person(text)
                && !text.trim().is_empty()
            {
                said.push((ix, text.lines().next().unwrap_or_default().chars().take(90).collect()));
            }
        }
        if said.len() < 2 {
            return div().into_any_element();
        }
        // at most two dozen marks; a long session shows every few.
        let step = said.len().div_ceil(24);
        let marks: Vec<&(usize, String)> = said.iter().step_by(step).collect();
        let mut ticks = v_flex().w(px(20.)).h_full().justify_center().items_center().gap(px(6.));
        for (i, _) in marks.iter().enumerate() {
            let last = i + 1 == marks.len();
            ticks = ticks.child(div().w(px(10.)).h(px(2.)).rounded_full().bg(if last { p.tertiary } else { p.quaternary }));
        }
        let mut rail = h_flex()
            .id("message-rail")
            .test_support()
            .aria_label("Your messages")
            .absolute()
            .top_0()
            .bottom_0()
            .right(px(4.))
            .items_center()
            .justify_end()
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                this.rail_open = *over;
                cx.notify();
            }));
        if self.rail_open {
            let mut list = theme::float_list(&p).id("message-rail-list").max_h(px(420.)).overflow_y_scroll();
            for (ix, text) in &said {
                let ix = *ix;
                list = list.child(theme::float_item(&p, SharedString::from(format!("rail-{ix}")), None, text.clone(), None, false).on_click(cx.listener(move |this, _, _, cx| {
                    this.rail_open = false;
                    this.scroller.update(cx, |s, cx| {
                        s.scroll_to_item(ix, cx);
                    });
                    cx.notify();
                })));
            }
            rail = rail.child(div().w(px(300.)).mr_1().rounded(px(theme::R_PANEL)).border_1().border_color(p.separator).bg(p.raised).shadow_lg().child(list));
        }
        rail.child(ticks).into_any_element()
    }
}

/// "you clicked Stop", from `<surface-event ... element="stop" act="click"/>`.
fn surface_event_line(text: &str) -> String {
    let attr = |name: &str| text.split(&format!("{name}=\"")).nth(1).and_then(|r| r.split('"').next()).unwrap_or("").to_owned();
    let (element, act, value) = (attr("element"), attr("act"), attr("value"));
    match act.as_str() {
        "click" => format!("You clicked {element}"),
        _ if !value.is_empty() => format!("You set {element} to {value}"),
        _ => format!("You changed {element}"),
    }
}

#[cfg(test)]
pub(crate) fn handback_for_test(text: &str) -> Option<String> {
    handback(text)
}

#[cfg(test)]
pub(crate) fn task_note_for_test(text: &str) -> Option<(String, bool)> {
    task_note(text)
}

/// the first line with something on it, its spaces collapsed: for a row with room for one.
pub(crate) fn one_line(s: &str) -> String {
    let first = s.lines().find(|l| !l.trim().is_empty()).unwrap_or_default();
    let line = first.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.trim().lines().count() > 1 { format!("{line} …") } else { line }
}

/// first letter capitalised. activity lines from the daemon are lowercase fragments.
pub(crate) fn sentence(s: &str) -> String {
    let s = without_cd(s);
    if is_command(&s) {
        return s;
    }
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn is_command(s: &str) -> bool {
    const TOOLS: [&str; 34] = [
        "bun", "bunx", "cargo", "cat", "cd", "chmod", "cp", "curl", "deno", "docker", "gh", "git", "go", "grep", "helm", "kubectl", "ls", "mkdir", "mv", "node", "npm", "npx", "pip", "pnpm", "psql", "python", "python3", "rg", "rm", "sed", "ssh", "sudo", "tesselctl", "yarn",
    ];
    let mut words = s.split_whitespace();
    let first = words.next().unwrap_or_default();
    let flag = |w: &str| w.strip_prefix('-').is_some_and(|rest| rest.starts_with(|c: char| c == '-' || c.is_ascii_alphabetic()));
    TOOLS.contains(&first) || first.contains('/') || (!first.ends_with("ing") && !first.ends_with(':') && (s.contains(" && ") || s.contains(" | ") || words.any(flag)))
}

/// files the open session wrote or edited, most recently touched first, with how many times.
fn tool_row(tool: &str, input: &serde_json::Value, status: ToolStatus, output: Option<&str>, open: bool, ran_ms: Option<Millis>, p: &Palette) -> impl IntoElement {
    let (icon, kind, detail, mono) = tool_parts(tool, input);
    // the tool's own icon, tinted while it runs: the one moving dot is the
    // working line's, by the message box, so a running tool doesn't add another.
    let own = |ink: Hsla| {
        div()
            .size(px(15.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(gpui_kit::component::Icon::empty().path(format!("icons/{icon}.svg")).size(px(15.)).text_color(ink))
            .into_any_element()
    };
    let lead = match status {
        ToolStatus::Ok => own(p.secondary),
        ToolStatus::Pending | ToolStatus::Running => own(theme::working(p)),
        ToolStatus::AwaitingPermission => mark(Mark::Diamond(theme::needs(p))).into_any_element(),
        ToolStatus::Failed => mark(Mark::Cross(p.failed)).into_any_element(),
        ToolStatus::Denied | ToolStatus::Aborted | ToolStatus::Unknown => mark(Mark::Ring(p.tertiary)).into_any_element(),
    };
    let note = match status {
        ToolStatus::AwaitingPermission => Some("waiting for you"),
        ToolStatus::Denied => Some("denied"),
        ToolStatus::Aborted => Some("cut off"),
        ToolStatus::Failed => Some("failed"),
        _ => None,
    };
    let took = ran_ms.filter(|ms| *ms >= 1000).map(|ms| ago(0, ms));
    let mut col = v_flex().gap(px(6.)).child(
        h_flex()
            .gap(px(8.))
            .min_h(px(24.))
            .set(Type::Callout)
            .child(lead)
            .child(div().flex_shrink_0().font_weight(FontWeight::SEMIBOLD).text_color(p.label).child(kind))
            .child(div().flex_1().min_w_0().truncate().text_color(p.secondary).when(mono, |d| d.set(Type::Code)).child(detail))
            .children(note.map(|n| div().flex_shrink_0().text_color(match status {
                ToolStatus::Failed => p.failed,
                ToolStatus::AwaitingPermission => theme::needs(p),
                _ => p.tertiary,
            }).child(n)))
            .children(took.map(|t| div().flex_shrink_0().set(Type::Code).text_color(p.tertiary).child(t)))
            // there's output to open: a chevron says so, and which way it is.
            .when(output.is_some(), |d| {
                d.child(gpui_kit::component::Icon::empty().path(if open { "icons/chevron-down.svg" } else { "icons/chevron-right.svg" }).size(px(12.)).text_color(p.tertiary))
            }),
    );
    if open && let Some(out) = output {
        col = col.child(div().ml(px(7.)).pl(px(16.)).border_l_1().border_color(p.separator).set(Type::Code).text_color(if status == ToolStatus::Failed { p.secondary } else { p.tertiary }).line_clamp(16).child(out.to_owned()));
    }
    col
}

/// a tool call as an icon, a word for what kind of thing it did, and what it
/// did it to; and whether that last part is code (a command, a pattern).
pub(crate) fn tool_parts(tool: &str, input: &serde_json::Value) -> (&'static str, String, String, bool) {
    let s = |k: &str| input.get(k).and_then(|v| v.as_str()).map(str::trim).filter(|v| !v.is_empty());
    let base = |p: &str| p.rsplit('/').find(|x| !x.is_empty()).unwrap_or(p).to_owned();
    let line = |t: &str| t.lines().next().unwrap_or("").trim().to_owned();
    match tool {
        "Read" => ("file-text", "Read".into(), s("file_path").map(base).unwrap_or_default(), false),
        "Write" => ("file-plus", "Write".into(), s("file_path").map(base).unwrap_or_default(), false),
        "Edit" | "MultiEdit" => ("pencil", "Edit".into(), s("file_path").map(base).unwrap_or_default(), false),
        "NotebookEdit" => ("pencil", "Edit".into(), s("notebook_path").map(base).unwrap_or_default(), false),
        "Bash" | "BashOutput" => match (s("description"), s("command")) {
            (Some(d), _) => ("square-terminal", "Run".into(), line(d), false),
            (None, Some(c)) => ("square-terminal", "Run".into(), line(&without_cd(c)), true),
            _ => ("square-terminal", "Run".into(), String::new(), false),
        },
        "Grep" | "Glob" => ("search", "Search".into(), s("pattern").map(line).unwrap_or_default(), true),
        "WebFetch" => ("globe", "Fetch".into(), s("url").map(line).unwrap_or_default(), false),
        "WebSearch" => ("globe", "Search the web".into(), s("query").map(line).unwrap_or_default(), false),
        "Task" | "Agent" => ("users", "Task".into(), s("description").map(line).unwrap_or_default(), false),
        "TodoWrite" => ("list-checks", "To-dos".into(), String::new(), false),
        "ToolSearch" => ("wrench", "Tool".into(), "loading one".into(), false),
        t if t.starts_with("mcp__") => {
            let mut parts = t.trim_start_matches("mcp__").splitn(2, "__");
            let server = parts.next().unwrap_or_default().to_owned();
            let name = parts.next().unwrap_or_default().replace('_', " ");
            ("plug", server, name, false)
        }
        t => ("wrench", t.to_owned(), summarize_tool(t, input), false),
    }
}

/// the card a turn's time opens: what answered, from when to when, and what it took.
#[derive(Clone)]
struct TurnTip {
    p: Palette,
    title: String,
    when: String,
    rows: Vec<(String, String)>,
}

impl Render for TurnTip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let p = self.p;
        let mut card = v_flex()
            .w(px(300.))
            .p(px(12.))
            .gap(px(4.))
            .rounded(px(theme::R_FLOAT))
            .border_1()
            .border_color(p.separator)
            .bg(p.raised)
            .shadow_lg()
            .set(Type::Callout)
            .child(div().font_weight(FontWeight::MEDIUM).text_color(p.label).child(self.title.clone()))
            .child(div().pb(px(6.)).text_color(p.secondary).child(self.when.clone()))
            .child(div().h(px(1.)).bg(p.separator).mb(px(4.)));
        for (k, v) in &self.rows {
            card = card.child(h_flex().child(div().flex_1().text_color(p.secondary).child(k.clone())).child(div().set(Type::Code).text_color(p.label).child(v.clone())));
        }
        card
    }
}

impl Shell {
    /// the glow is on: glass, and asked for (it's off unless it is).
    /// is anything on screen turning or fading: a working ring, a glow dying away.
    pub(crate) fn wants_spin(&self) -> bool {
        let fading = |s: &SessionSummary| {
            self.glow_on()
                && (s.attention.as_ref().is_some_and(|a| a.reason == AttentionReason::Finished && now_ms().saturating_sub(a.since_ms) < GLOW_FADE_MS)
                    || self.done_at.get(&s.id).is_some_and(|t| now_ms().saturating_sub(*t) < GLOW_FADE_MS))
        };
        self.model.sessions.iter().any(|s| matches!(s.run_state, RunState::Working | RunState::Starting) || working_below(s) || fading(s))
            || self.tasks.iter().any(|t| matches!(t.state, tessel_proto::task::TaskState::Running | tessel_proto::task::TaskState::Proving | tessel_proto::task::TaskState::Landing | tessel_proto::task::TaskState::Checking))
    }

    /// keep redrawing on the display's frames while something turns, at most
    /// every `SPIN_FRAME`; stops by itself once nothing does.
    pub(crate) fn spin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // tests step time themselves: a loop asking for every frame would never let them rest.
        if self.spinning || cfg!(test) {
            return;
        }
        self.spinning = true;
        Self::spin_next(cx.entity().downgrade(), window);
    }

    fn spin_next(this: WeakEntity<Self>, window: &mut Window) {
        window.on_next_frame(move |window, cx| {
            let _ = this.clone().update(cx, |s, cx| {
                if !s.wants_spin() {
                    s.spinning = false;
                    return;
                }
                let now = Instant::now();
                if s.spun_at.is_none_or(|t| now.duration_since(t) >= SPIN_FRAME) {
                    s.spun_at = Some(now);
                    s.tick.update(cx, |_, cx| cx.notify());
                }
                Self::spin_next(this, window);
            });
        });
    }

    pub(crate) fn glow_on(&self) -> bool {
        crate::glass::liquid() && self.ui.theme.glow.unwrap_or(false)
    }
}

/// the light a session gives off under liquid glass: its colour, how
/// strong, and whether it breathes. working breathes in the working colour;
/// waiting on you is a steady blue; an error a steady red; a turn just done
/// a green that fades in a few seconds. none at rest.
pub(crate) fn glow_of(s: &SessionSummary, p: &Palette, now: Millis, done_at: Option<Millis>) -> Option<(Hsla, f32, bool)> {
    if matches!(s.run_state, RunState::Working | RunState::Starting) {
        return Some((theme::working(p), 1.0, true));
    }
    // a turn that just ended, seen or not: green, fading.
    if let Some(at) = done_at {
        let age = now.saturating_sub(at) as f32 / GLOW_FADE_MS as f32;
        if age < 1.0 && s.attention.as_ref().is_none_or(|a| a.reason == AttentionReason::Finished) {
            return Some((p.finished, 0.9 * (1.0 - age), false));
        }
    }
    let a = s.attention.as_ref()?;
    match a.reason {
        AttentionReason::NeedsPermission | AttentionReason::NeedsInput => Some((theme::needs(p), 0.8, false)),
        AttentionReason::Errored => Some((p.failed, 0.7, false)),
        AttentionReason::Finished => {
            let age = now.saturating_sub(a.since_ms) as f32 / GLOW_FADE_MS as f32;
            (age < 1.0).then(|| (p.finished, 0.9 * (1.0 - age), false))
        }
        _ => None,
    }
}

/// how long a finished turn's green takes to fade.
pub(crate) const GLOW_FADE_MS: Millis = 4_000;

/// soft light under a pane of glass, spilling a little past its edges: two
/// pools that drift slowly side to side (when `breathe`), so the glass over
/// them has something living to bend. `spread` is how far past the edges.
pub(crate) fn glow_el(color: Hsla, strength: f32, breathe: bool, spread: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |b, _, window, _| {
            let t = (now_ms() % 600_000) as f32 / 1000.0;
            let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
            // breathing: up and down a little, slowly; at rest, still.
            let pulse = if breathe { 0.72 + 0.28 * (t * 1.6).sin() } else { 1.0 };
            let pools = [(0.3, 0.9, 0.0f32), (0.7, 0.7, 2.1f32)];
            for (i, (at, size, phase)) in pools.iter().enumerate() {
                let drift = if breathe { (t * 0.45 + phase).sin() * 0.18 } else { 0.0 };
                let cx = w * (at + drift);
                let pw = (w * 0.42 * size).max(24.);
                let ph = (h * 0.55).max(12.);
                let alpha = 0.55 * strength * pulse * if i == 0 { 1.0 } else { 0.8 };
                let blob = Bounds::new(point(b.origin.x + px(cx - pw / 2.), b.origin.y + px(h * 0.5 - ph / 2.)), size_of(pw, ph));
                window.paint_drop_shadows(blob, Corners::all(px(ph / 2.)), &[gpui_kit::BoxShadow { color: color.opacity(alpha), offset: point(px(0.), px(0.)), blur_radius: px(spread), spread_radius: px(0.), inset: false }]);
            }
        },
    )
    .absolute()
    .inset_0()
}

fn size_of(w: f32, h: f32) -> Size<Pixels> {
    size(px(w), px(h))
}

/// your last message in a session: its item and what it said.
pub(crate) fn last_said(open: &crate::model::Open) -> Option<(ItemId, String)> {
    open.items().iter().rev().find_map(|i| match &i.body {
        ItemBody::User { text, .. } if from_person(text) && !text.trim().is_empty() => Some((i.id.clone(), text.clone())),
        _ => None,
    })
}

impl Shell {
    /// under a turn that failed (a refusal, an error): send it again, send it
    /// to another model, or say it differently from just before it.
    fn failed_actions(&self, said: ItemId, me: &Entity<Self>) -> AnyElement {
        let p = self.palette.get();
        let weak = me.downgrade();
        let current = self.model.open_summary().and_then(|s| s.model.clone());
        let others: Vec<(String, String)> = self.favorites().into_iter().filter(|f| current.as_deref() != Some(f.model.as_str())).map(|f| (f.model.clone(), self.model_name(&f.model))).collect();
        let retry = {
            let weak = weak.clone();
            theme::button(&p, "failed-retry", "Try again", Some("rotate-ccw"), theme::ButtonKind::Secondary).test_support().on_click(move |_, window, cx| {
                let _ = weak.update(cx, |this, cx| this.run_key("session.retry", serde_json::json!({}), window, cx));
            })
        };
        let edit = {
            let (weak, said) = (weak.clone(), said.clone());
            theme::button(&p, "failed-edit", "Edit and send again", Some("pencil"), theme::ButtonKind::Secondary)
                .test_support()
                .tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new("A new tab from just before your message, with it in the box to change").build(w, cx))
                .on_click(move |_, window, cx| {
                    let _ = weak.update(cx, |this, cx| this.run_key("session.fork", serde_json::json!({ "before": said.as_str() }), window, cx));
                })
        };
        let models = gpui_kit::component::popover::Popover::new("failed-models").rounded(crate::theme::z(crate::theme::R_FLOAT))
            .p_0()
            .anchor(Anchor::TopLeft)
            .trigger(Button::new("failed-model").ghost().h_auto().p_0().child(theme::button(&p, "failed-model-face", "Try another model", Some("chevron-down"), theme::ButtonKind::Secondary)))
            .content(move |_, _, cx| {
                let popover = cx.entity();
                let Some(shell) = weak.upgrade() else { return div().into_any_element() };
                let p = shell.read(cx).palette.get();
                let mut list = theme::float_list(&p).w(px(220.));
                for (i, (model, name)) in others.iter().enumerate() {
                    let (weak, popover, model) = (weak.clone(), popover.clone(), model.clone());
                    list = list.child(theme::float_item(&p, SharedString::from(format!("failed-model-{i}")), Some("box"), name.clone(), None, false).test_support().on_click(move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        popover.update(cx, |st, cx| st.dismiss(window, cx));
                        let _ = weak.update(cx, |this, cx| this.run_key("session.retry", serde_json::json!({ "model": model }), window, cx));
                    }));
                }
                if others.is_empty() {
                    list = list.child(div().px_2().py_2().set(Type::Callout).text_color(p.secondary).child("Add models in Settings, Models."));
                }
                list.into_any_element()
            });
        h_flex().flex_wrap().justify_center().gap(px(6.)).child(retry).child(models).child(edit).into_any_element()
    }
}

/// where a surface of liquid glass is: put inside it (filling it), it notes
/// its place each frame, and a native pane of glass is laid under it (see
/// `glass`). where the system has no liquid glass, nothing.
pub(crate) fn glass_spot(radius: f32) -> impl IntoElement {
    glass_el(radius, false, None)
}

/// liquid glass floating over the window's own drawing (a sheet, the message
/// box): what's drawn before it and under it shows through it, bent and lit,
/// live. put it first in the surface, before what's on it: the renderer draws
/// what's painted after it, over it, above the glass.
pub(crate) fn glass_float(radius: f32) -> impl IntoElement {
    glass_el(radius, true, None)
}

/// floating glass with a colour in it.
pub(crate) fn glass_tinted(radius: f32, tint: Hsla) -> impl IntoElement {
    glass_el(radius, true, Some(tint))
}

/// glass under the window's drawing (it bends the desktop) with a colour in it.
pub(crate) fn glass_spot_tinted(radius: f32, tint: Hsla) -> impl IntoElement {
    glass_el(radius, false, Some(tint))
}

pub(crate) fn glass_veil(radius: f32, p: &Palette) -> impl IntoElement {
    div().absolute().inset_0().rounded(px(radius)).bg(p.raised.opacity(if p.dark { 0.55 } else { 0.86 }))
}

fn glass_el(radius: f32, float: bool, tint: Option<Hsla>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |b, _, window, _| {
            // only as much of it as shows: a bubble scrolled half out of its
            // pane has glass only where it's still in it.
            let b = if float { b.intersect(&window.content_mask().bounds) } else { b };
            if b.size.width <= px(0.) || b.size.height <= px(0.) {
                return;
            }
            crate::glass::set_scale(window.scale_factor());
            let spot = crate::glass::Spot { x: f32::from(b.origin.x), y: f32::from(b.origin.y), w: f32::from(b.size.width), h: f32::from(b.size.height), radius, tint };
            if !float {
                return crate::glass::spot(spot);
            }
            // the mark: over the glass, so all painted after it there is drawn
            // over the glass. clear, so never seen.
            if let Some(i) = crate::glass::float(spot) {
                window.paint_quad(gpui_kit::fill(b, gpui_kit::hsla(0., 0., 0., 0.0005)).border_color(crate::glass::mark(i)));
            }
        },
    )
    .absolute()
    .inset_0()
}

fn is_todo(item: &tessel_proto::Item) -> bool {
    matches!(&item.body, ItemBody::Tool { tool, .. } if tool == "TodoWrite") && item.parent.is_none()
}

impl Shell {
    fn latest_todo(&self, session: SessionId) -> Option<ItemId> {
        let open = self.model.open_of(session)?;
        (0..open.len()).rev().filter_map(|r| open.row(r)).find(|(i, _)| is_todo(i)).map(|(i, _)| i.id.clone())
    }

    fn todo_el(&self, input: &serde_json::Value) -> AnyElement {
        let p = self.palette.get();
        let todos: Vec<&serde_json::Value> = input.get("todos").and_then(|t| t.as_array()).map(|a| a.iter().collect()).unwrap_or_default();
        let done = todos.iter().filter(|t| t.get("status").and_then(|s| s.as_str()) == Some("completed")).count();
        let mut list = v_flex().gap(px(6.));
        for t in &todos {
            let text = |k: &str| t.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_owned();
            let status = t.get("status").and_then(|s| s.as_str()).unwrap_or("pending");
            let (mark, words, ink): (AnyElement, String, Hsla) = match status {
                "completed" => (gpui_kit::component::Icon::empty().path("icons/circle-check.svg").size(px(14.)).text_color(p.finished).into_any_element(), text("content"), p.tertiary),
                "in_progress" => (frame::mark(frame::Mark::Working, true, &p).into_any_element(), Some(text("activeForm")).filter(|a| !a.is_empty()).unwrap_or_else(|| text("content")), p.label),
                _ => (div().size(px(10.)).rounded_full().border_1().border_color(p.tertiary).into_any_element(), text("content"), p.secondary),
            };
            list = list.child(
                h_flex()
                    .gap(px(10.))
                    .items_start()
                    .child(div().size(px(16.)).mt(px(1.)).flex_shrink_0().flex().items_center().justify_center().child(mark))
                    .child(div().flex_1().min_w_0().set(Type::Callout).text_color(ink).when(status == "completed", |d| d.line_through()).child(words)),
            );
        }
        cards::frame(&p)
            .p_3()
            .gap(px(10.))
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().set(Type::Subheadline).font_weight(FontWeight::SEMIBOLD).text_color(p.secondary).child("To-dos"))
                    .child(div().set(Type::Subheadline).text_color(p.tertiary).child(format!("{done} of {}", todos.len()))),
            )
            .child(list)
            .into_any_element()
    }
}

impl Shell {
    pub(crate) fn load_earlier(&mut self, session: SessionId, cx: &mut Context<Self>) {
        if self.earlier_for.is_some() {
            return;
        }
        let Some(before) = self.model.open_of(session).and_then(|o| o.first_seq()) else { return };
        self.earlier_for = Some(session);
        self.cmd(Cmd::Ask { tag: "earlier", req: tessel_proto::Request::ItemsBefore { session, before, limit: 300 } });
        cx.notify();
    }

    fn earlier_answer(&mut self, result: Result<tessel_proto::Response, String>, cx: &mut Context<Self>) {
        let Some(session) = self.earlier_for.take() else { return };
        match result {
            Ok(tessel_proto::Response::Items { items, has_more }) => {
                let Some(open) = self.model.open_of_mut(session) else { return };
                let added = open.prepend(items, has_more);
                let focused = self.model.open.as_ref().is_some_and(|o| o.id == session);
                let scrollers: Vec<_> = self.views.values().filter(|v| v.session == session).map(|v| v.scroller.clone()).chain(focused.then(|| self.scroller.clone())).collect();
                for s in scrollers {
                    s.update(cx, |s, cx| {
                        s.prepend(added, cx);
                    });
                }
            }
            Ok(_) => {}
            Err(e) => {
                self.palette_ui.go_to = None;
                self.error = Some(e);
            }
        }
        self.go_to_said(cx);
        cx.notify();
    }
}

pub(crate) fn without_cd(s: &str) -> String {
    let mut out = s.to_owned();
    while let Some(at) = out.find("cd ") {
        let rest = &out[at + 3..];
        let Some(and) = rest.find("&&") else { break };
        if rest[..and].trim().contains(char::is_whitespace) || (at > 0 && !out[..at].ends_with(char::is_whitespace)) {
            break;
        }
        let tail = rest[and + 2..].trim_start().to_owned();
        out = format!("{}{tail}", &out[..at]);
    }
    out
}

pub(crate) struct WorkRun {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) key: ItemId,
}

fn is_work(item: &tessel_proto::Item, depth: u8) -> bool {
    if depth > 0 {
        return true;
    }
    match &item.body {
        ItemBody::Thinking { .. } => true,
        ItemBody::Tool { tool, input, .. } => !(tool == "TodoWrite" || (tool == "ExitPlanMode" && input.get("plan").is_some())),
        _ => false,
    }
}

pub(crate) fn work_run(open: &crate::model::Open, ix: usize) -> Option<WorkRun> {
    let (item, depth) = open.row(ix)?;
    if !is_work(item, depth) {
        return None;
    }
    let mut start = ix;
    while start > 0 && open.row(start - 1).is_some_and(|(i, d)| is_work(i, d)) {
        start -= 1;
    }
    let mut end = ix + 1;
    while open.row(end).is_some_and(|(i, d)| is_work(i, d)) {
        end += 1;
    }
    let top_level = (start..end).filter(|&r| open.row(r).is_some_and(|(_, d)| d == 0)).count();
    if top_level < 2 {
        return None;
    }
    let key = open.row(start)?.0.id.clone();
    Some(WorkRun { start, end, key })
}

impl Shell {
    fn work_header(&self, session: SessionId, run: &WorkRun, open: bool, me: &Entity<Self>) -> AnyElement {
        let p = self.palette.get();
        let Some(chat) = self.model.open_of(session) else { return div().into_any_element() };
        let (mut commands, mut edits, mut reads, mut agents, mut thoughts, mut other, mut failed, mut waiting) = (0, 0, 0, 0, 0, 0, 0, 0);
        let mut last: Option<String> = None;
        for r in run.start..run.end {
            let Some((item, depth)) = chat.row(r) else { continue };
            if depth > 0 {
                continue;
            }
            match &item.body {
                ItemBody::Thinking { .. } => {
                    thoughts += 1;
                    last = Some("Thinking".into());
                }
                ItemBody::Tool { tool, input, status, .. } => {
                    match tool.as_str() {
                        "Bash" | "BashOutput" => commands += 1,
                        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => edits += 1,
                        "Read" | "Grep" | "Glob" => reads += 1,
                        "Task" | "Agent" => agents += 1,
                        _ => other += 1,
                    }
                    match status {
                        ToolStatus::Failed => failed += 1,
                        ToolStatus::AwaitingPermission => waiting += 1,
                        _ => {}
                    }
                    let (_, kind, detail, _) = tool_parts(tool, input);
                    last = Some(if detail.is_empty() { kind } else { format!("{kind} {detail}") });
                }
                _ => {}
            }
        }
        let n = |k: usize, one: &str, many: &str| (k > 0).then(|| format!("{k} {}", if k == 1 { one } else { many }));
        let parts: Vec<String> = [n(commands, "command", "commands"), n(edits, "edit", "edits"), n(reads, "read", "reads"), n(agents, "subagent", "subagents"), n(other, "other step", "other steps"), n(thoughts, "thought", "thoughts")].into_iter().flatten().collect();
        let busy = self.model.summary(session).is_some_and(|s| s.run_state.is_busy());
        let live = busy && run.end >= chat.len();
        let (me, key, range) = (me.downgrade(), run.key.clone(), run.start..run.end);
        h_flex()
            .id(SharedString::from(format!("work-{}", run.key)))
            .test_support()
            .gap(px(8.))
            .min_h(px(24.))
            .set(Type::Callout)
            .cursor_pointer()
            .child(div().size(px(15.)).flex_shrink_0().flex().items_center().justify_center().child(if live {
                frame::mark(frame::Mark::Working, true, &p).into_any_element()
            } else {
                gpui_kit::component::Icon::empty().path("icons/list-checks.svg").size(px(14.)).text_color(p.tertiary).into_any_element()
            }))
            .child(if live {
                div().flex_1().min_w_0().truncate().text_color(p.secondary).child(sentence(last.as_deref().unwrap_or("Working"))).into_any_element()
            } else {
                div().flex_1().min_w_0().truncate().text_color(p.secondary).child(parts.join(" · ")).into_any_element()
            })
            .when(failed > 0, |d| d.child(div().flex_shrink_0().text_color(p.failed).child(format!("{failed} failed"))))
            .when(waiting > 0, |d| d.child(div().flex_shrink_0().text_color(theme::needs(&p)).child("waiting for you")))
            .when(live, |d| d.child(div().flex_shrink_0().text_color(p.tertiary).font_features(theme::tabular()).child(format!("{} steps", run.end - run.start))))
            .child(gpui_kit::component::Icon::empty().path(if open { "icons/chevron-down.svg" } else { "icons/chevron-right.svg" }).size(px(12.)).text_color(p.tertiary))
            .on_click(move |_, _, cx| {
                let _ = me.update(cx, |this, cx| {
                    if !this.work_open.remove(&key) {
                        this.work_open.insert(key.clone());
                    }
                    this.remeasure_rows(session, range.clone(), cx);
                    cx.notify();
                });
            })
            .into_any_element()
    }

    pub(crate) fn remeasure_rows(&mut self, session: SessionId, range: std::ops::Range<usize>, cx: &mut Context<Self>) {
        let focused = self.model.open.as_ref().is_some_and(|o| o.id == session);
        let scrollers: Vec<_> = self.views.values().filter(|v| v.session == session).map(|v| v.scroller.clone()).chain(focused.then(|| self.scroller.clone())).collect();
        for s in scrollers {
            s.update(cx, |s, cx| s.remeasure_items(range.clone(), cx));
        }
    }

    pub(crate) fn load_earlier_near_top(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.model.open.as_ref().filter(|o| o.has_more) else { return };
        let session = open.id;
        if self.earlier_for.is_some() || self.scroller.read(cx).logical_scroll_top().item_ix > 3 {
            return;
        }
        self.load_earlier(session, cx);
    }
}

impl Shell {
    pub(crate) fn open_from_chat(&mut self, session: SessionId, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let cwd = self.model.summary(session).map(|s| s.cwd.clone()).unwrap_or_default();
        let rel = std::path::Path::new(path).strip_prefix(&cwd).map(|r| r.to_string_lossy().into_owned()).unwrap_or_else(|_| path.to_owned());
        let shown = |this: &Shell, m: crate::ui::Module| this.ui.panes().iter().any(|p| p.module == Some(m) && this.pane_open(p));
        if !shown(self, crate::ui::Module::Files) && !shown(self, crate::ui::Module::Editor) && !shown(self, crate::ui::Module::Workspace) {
            let chat = self.chat_pane.clone();
            let at = self.ui.panes().into_iter().find(|p| Some(&p.id) == chat.as_ref()).map(|p| p.trail.clone());
            if let Some(trail) = at
                && let Some(id) = self.split_pane(trail, crate::ui::Axis::Row, window, cx)
                && let Some(t) = self.ui.panes().into_iter().find(|p| p.id == id).map(|p| p.trail.clone())
            {
                self.set_pane_module(t, crate::ui::Module::Files, window, cx);
            }
        }
        self.ws_session = Some(session);
        if let Err(e) = self.exec("files.open", &serde_json::json!({"path": rel}), window, cx) {
            self.error = Some(e);
        }
        cx.notify();
    }
}

pub(crate) enum Picture {
    Loading,
    Ready(std::sync::Arc<gpui_kit::Image>),
    Failed(String),
}

fn picture_format(path: &str) -> Option<gpui_kit::ImageFormat> {
    use gpui_kit::ImageFormat as F;
    Some(match path.rsplit('.').next()?.to_ascii_lowercase().as_str() {
        "png" => F::Png,
        "jpg" | "jpeg" => F::Jpeg,
        "gif" => F::Gif,
        "webp" => F::Webp,
        "svg" => F::Svg,
        "bmp" => F::Bmp,
        "tiff" => F::Tiff,
        _ => return None,
    })
}

pub(crate) fn pictures_in(text: &str) -> (String, Vec<(String, String)>) {
    let mut clean = String::with_capacity(text.len());
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("![") {
        let after = &rest[at + 2..];
        let parsed = after.find("](").and_then(|close| {
            let alt = &after[..close];
            let tail = &after[close + 2..];
            let end = tail.find(')')?;
            let src = tail[..end].trim().trim_matches('<').trim_matches('>').split_whitespace().next().unwrap_or("").to_owned();
            (!alt.contains('\n')).then_some((alt.to_owned(), src, at + 2 + close + 2 + end + 1))
        });
        match parsed {
            Some((alt, src, len)) if !src.is_empty() && !src.starts_with("http://") && !src.starts_with("https://") && !src.starts_with("data:") && picture_format(&src).is_some() => {
                clean.push_str(&rest[..at]);
                found.push((alt, src));
                rest = &rest[len..];
            }
            _ => {
                clean.push_str(&rest[..at + 2]);
                rest = &rest[at + 2..];
            }
        }
    }
    clean.push_str(rest);
    (clean.trim_end().to_owned(), found)
}

impl Shell {
    fn picture_el(&self, session: SessionId, alt: &str, src: &str) -> AnyElement {
        let p = self.palette.get();
        let key = (session, src.to_owned());
        if !self.chat_pictures.borrow().contains_key(&key) {
            self.chat_pictures.borrow_mut().insert(key.clone(), Picture::Loading);
            self.cmd(Cmd::ChatImage { session, path: src.to_owned() });
        }
        let frame = div().w_full().h(px(280.)).rounded(px(theme::R_CARD)).border_1().border_color(p.separator).bg(p.fill.opacity(0.4)).overflow_hidden().flex().items_center().justify_center();
        let pictures = self.chat_pictures.borrow();
        let inner: AnyElement = match pictures.get(&key) {
            Some(Picture::Ready(image)) => img(image.clone()).size_full().object_fit(ObjectFit::Contain).into_any_element(),
            Some(Picture::Failed(why)) => div().px_4().set(Type::Callout).text_color(p.tertiary).child(format!("{} couldn't be shown: {why}", if alt.is_empty() { src } else { alt })).into_any_element(),
            _ => gpui_kit::component::spinner::Spinner::new().xsmall().color(p.tertiary).into_any_element(),
        };
        frame.child(inner).into_any_element()
    }
}
