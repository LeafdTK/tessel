//! the connection to the daemon, on its own thread.
//!
//! the ui thread never waits on the socket. it drops commands into a channel
//! and receives `UiEvent`s from another. if the daemon goes away this keeps
//! reconnecting (starting one if needed) and re-subscribes to whatever was open.

use tessel_client::{Client, ClientError, Events};
use tessel_proto::term::{TermId, TermInfo};
use tessel_proto::{
    Attachment, DirEntry, Event, FileContent, FileDiff, GitSummary, Item, ItemId, ModelInfo, PermissionDecision, PermissionRequest,
    PrStatus, Request, RequestId, Response, Seq, SessionId, SessionSnapshot, SessionSummary, WorktreeSpec,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use uuid::Uuid;

#[derive(Debug)]
pub enum Cmd {
    /// the chat in the focused pane (or none).
    Open(Option<SessionId>),
    /// the chats the other panes show, which the window follows as well.
    Follow(Vec<SessionId>),
    /// do something to a session's page, from the pane.
    Browser { session: SessionId, act: tessel_proto::BrowserAct },
    /// this window shows pages itself (see `hosts_pages`).
    BrowserHost,
    Create { cwd: String, worktree: bool, from: Option<Box<WorktreeSpec>>, prompt: String, attachments: Vec<tessel_proto::Attachment>, model: Option<String> },
    /// carry a session's conversation on in a new tab, or a new workspace, and open it.
    /// a new session carrying on this one's conversation; `before` a message of
    /// yours: only what came before it, with `draft` in its message box.
    Fork { session: SessionId, workspace: bool, before: Option<tessel_proto::ItemId>, draft: Option<String>, send: Option<String> },
    Send { session: SessionId, text: String, attachments: Vec<Attachment>, queue: bool },
    Unqueue { session: SessionId, index: usize, text: String },
    MoveQueued { session: SessionId, index: usize, text: String, to: usize },
    Snooze { session: SessionId, until_ms: Option<u64> },
    SetModel { session: SessionId, model: String },
    SetEffort { session: SessionId, effort: Option<String> },
    SetFast { session: SessionId, fast: bool },
    /// visual mode, and whether its agent keeps Bash: what isn't given stays.
    SetVisual { session: SessionId, visual: bool },
    SetMode { session: SessionId, mode: String },
    Models,
    RefreshMcp(SessionId),
    LinkDir { session: SessionId, path: String },
    UnlinkDir { session: SessionId, path: String },
    // the session's working directory. each is answered with the matching `UiEvent`.
    Git(SessionId),
    Diff { session: SessionId, path: String },
    List { session: SessionId, path: String },
    Read { session: SessionId, path: String },
    Write { session: SessionId, path: String, content: String },
    Pr(SessionId),
    Answer { session: SessionId, request_id: RequestId, decision: PermissionDecision },
    Interrupt(SessionId),
    MarkSeen { session: SessionId, seq: Seq },
    Delete { session: SessionId, remove_worktree: bool },
    /// rename: the one-line "what is this".
    SetGoal { session: SessionId, goal: String },
    /// the answer to a window command a script sent.
    UiAnswer { call: u64, result: Result<serde_json::Value, String> },
    /// something happened in the window, for whoever listens.
    UiPublish { kind: String, data: serde_json::Value },
    /// someone acted on a surface an agent drew.
    SurfaceEvent { session: SessionId, surface: String, element: String, act: String, value: serde_json::Value },
    /// change some of the daemon's settings (a partial object).
    SetSettings(serde_json::Value),
    /// start a terminal for a pane.
    TermOpen { pane: String, session: Option<SessionId>, cwd: Option<String>, command: Vec<String>, cols: u16, rows: u16 },
    TermAttach(TermId),
    /// keys, as the terminal encoded them: sent as a binary frame.
    TermInput(TermId, Vec<u8>),
    TermResize(TermId, u16, u16),
    TermClose(TermId),
    /// any request, answered as `UiEvent::Answer` with the same tag: for
    /// modules that just ask and show (the git graph).
    Ask { tag: &'static str, req: Request },
    /// show another machine's daemon (a host's id), or this mac's (none).
    Host(Option<String>),
    AskAnswer { session: SessionId, surface: String, answers: serde_json::Value },
    ChatImage { session: SessionId, path: String },
    KeepAwake(String),
    WorkflowOptions { workflow: String, input: String, picked: std::collections::BTreeMap<String, tessel_proto::Pick>, cwd: Option<String>, fresh: bool },
    /// drop the connection and dial the same machine again, at once: the window keeps what it shows.
    Redial,
}

impl Cmd {
    fn session(&self) -> Option<SessionId> {
        match self {
            Cmd::Browser { session, .. }
            | Cmd::Fork { session, .. }
            | Cmd::Send { session, .. }
            | Cmd::Unqueue { session, .. }
            | Cmd::MoveQueued { session, .. }
            | Cmd::Snooze { session, .. }
            | Cmd::SetModel { session, .. }
            | Cmd::SetEffort { session, .. }
            | Cmd::SetFast { session, .. }
            | Cmd::SetVisual { session, .. }
            | Cmd::SetMode { session, .. }
            | Cmd::LinkDir { session, .. }
            | Cmd::UnlinkDir { session, .. }
            | Cmd::Diff { session, .. }
            | Cmd::List { session, .. }
            | Cmd::Read { session, .. }
            | Cmd::Write { session, .. }
            | Cmd::Answer { session, .. }
            | Cmd::MarkSeen { session, .. }
            | Cmd::Delete { session, .. }
            | Cmd::SetGoal { session, .. }
            | Cmd::RefreshMcp(session)
            | Cmd::Git(session)
            | Cmd::Pr(session)
            | Cmd::Interrupt(session) => Some(*session),
            Cmd::TermOpen { session, .. } => *session,
            _ => None,
        }
    }
}

#[derive(Debug)]
pub enum UiEvent {
    Connected,
    Teams,
    Connections,
    /// connected to this machine: a host's id (none: this mac), and how it's reached.
    On { host: Option<String>, via: String },
    Down(String),
    Sessions(Vec<SessionSummary>),
    Session(SessionSummary),
    Removed(SessionId),
    Snapshot(Box<SessionSnapshot>),
    Item { session: SessionId, item: Item },
    Delta { session: SessionId, item_id: ItemId, offset: u64, text: String },
    Pending { session: SessionId, pending: Vec<PermissionRequest> },
    /// the models the agent offers, and its slash commands.
    Models(Vec<ModelInfo>, Vec<tessel_proto::SlashCommand>),
    Git { session: SessionId, summary: GitSummary },
    Diff { session: SessionId, diff: FileDiff },
    Dir { session: SessionId, path: String, entries: Vec<DirEntry> },
    File { session: SessionId, file: FileContent },
    Saved { session: SessionId, path: String },
    Pr { session: SessionId, status: PrStatus },
    /// a session we asked for was created and is now the open one.
    Created,
    /// what a session's message box starts with (a fork from before a message).
    Draft { session: SessionId, text: String },
    /// a script wants a window command run.
    Call { call: u64, cmd: String, args: serde_json::Value },
    /// whether anyone listens to what the window publishes.
    Watched(bool),
    /// what the daemon is set to (on connecting, and whenever it changes).
    DaemonSettings(tessel_proto::DaemonSettings),
    /// every terminal (on connecting, and after falling behind): anything
    /// attached starts over from a fresh dump.
    Terms(Vec<TermInfo>),
    TermOpened { pane: String, session: Option<SessionId>, info: TermInfo },
    TermOutput(TermId, Vec<u8>),
    TermUpdated(TermInfo),
    TermRemoved(TermId),
    /// a frame of a session's page, decoded: bgra pixels.
    BrowserFrame { session: SessionId, bgra: Vec<u8>, width: u32, height: u32 },
    BrowserState { session: SessionId, state: tessel_proto::BrowserState },
    BrowserPicked { session: SessionId, picked: tessel_proto::Picked },
    BrowserActivity { session: SessionId, what: String, at: Option<(f64, f64)> },
    BrowserEngine(tessel_proto::BrowserEngine),
    /// do this to a session's page and answer `call` (the window shows pages itself).
    BrowserCall { call: u64, session: SessionId, act: tessel_proto::BrowserAct, agent: bool, first: String },
    /// the account's usage limits.
    Usage(Vec<tessel_proto::UsageWindow>, Option<tessel_proto::Account>),
    Calendar(tessel_proto::calendar::Calendar),
    TaskEvent(tessel_proto::task::TaskEvent),
    Task(tessel_proto::task::Task),
    Answer { tag: &'static str, result: Result<Response, String> },
    Choices { workflow: String, input: String, result: Result<Vec<tessel_proto::Choice>, String> },
    ChatImage { session: SessionId, path: String, result: Result<Vec<u8>, String> },
    /// something the user did failed. shown, not fatal.
    Error { said: String, about: Option<SessionId> },
}

/// a dev box's ports, reached from this mac: what the window's browser loads
/// goes through here (see `tessel_remote::forward`).
pub static FORWARDS: std::sync::LazyLock<tessel_remote::forward::Forwards> = std::sync::LazyLock::new(Default::default);

/// window calls from this mac's daemon while the window shows a host: their
/// numbers carry this bit, so each answer goes back where it came from.
const FROM_MAC: u64 = 1 << 62;
/// this mac's daemon, while the window shows a host (see `mac_window`).
static MAC_UI: std::sync::Mutex<Option<Arc<Client>>> = std::sync::Mutex::new(None);

/// while the window shows a host, it's still this mac's window: scripts here
/// (`tesselctl ui …`) and agents here reach it through this mac's daemon.
async fn mac_window(home: PathBuf, ui: mpsc::UnboundedSender<UiEvent>) {
    loop {
        if let Ok((client, mut events, _)) = tessel_client::connect_or_start(&home, "tessel").await {
            let client = Arc::new(client);
            if client.request(Request::UiRegister { name: "main".into() }).await.is_ok() {
                *MAC_UI.lock().unwrap() = Some(client.clone());
                while let Some(ev) = events.recv().await {
                    if let Event::UiCall { call, cmd, args } = ev
                        && ui.send(UiEvent::Call { call: call | FROM_MAC, cmd, args }).is_err()
                    {
                        return;
                    }
                }
                *MAC_UI.lock().unwrap() = None;
            }
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

pub struct Bridge {
    pub cmds: mpsc::UnboundedSender<Cmd>,
}

pub fn start(home: PathBuf) -> (Bridge, mpsc::UnboundedReceiver<UiEvent>) {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (ui_tx, ui_rx) = mpsc::unbounded_channel();
    std::thread::Builder::new()
        .name("tessel-bridge".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
            rt.block_on(run(home, cmd_rx, ui_tx));
        })
        .expect("bridge thread");
    (Bridge { cmds: cmd_tx }, ui_rx)
}

/// the chats the window follows in detail: the focused one, and the rest on screen.
#[derive(Default)]
struct Following {
    open: Option<SessionId>,
    extra: Vec<SessionId>,
    /// the daemon can follow several (protocol 0.13). an older one follows
    /// only the open chat; the others then wait for a newer daemon.
    many: bool,
}

impl Following {
    fn all(&self) -> Vec<SessionId> {
        let mut all: Vec<SessionId> = self.open.into_iter().collect();
        all.extend(self.extra.iter().copied().filter(|s| Some(*s) != self.open));
        all
    }
}

/// what the window asks for, with what came while it wasn't connected first.
pub(crate) struct Cmds {
    rx: mpsc::UnboundedReceiver<Cmd>,
    held: std::collections::VecDeque<Cmd>,
}

impl Cmds {
    async fn recv(&mut self) -> Option<Cmd> {
        match self.held.pop_front() {
            Some(c) => Some(c),
            None => self.rx.recv().await,
        }
    }
}

/// connect to the daemon the window shows: this mac's (started if need be),
/// or a host's. with how it was reached.
async fn reach(home: &std::path::Path, host: Option<&str>) -> Result<(Client, Events, tessel_client::Welcome, Option<tessel_remote::Link>, String), (String, bool)> {
    let Some(id) = host else {
        return tessel_client::connect_or_start(home, "tessel").await.map(|(c, e, w)| (c, e, w, None, "this Mac".to_owned())).map_err(|e| (e.to_string(), e.is_version_mismatch()));
    };
    let hosts = tessel_remote::hosts::Hosts::load(home);
    let Some(h) = hosts.get(id) else { return Err((format!("there's no host {id} any more"), true)) };
    match tessel_remote::connect(home, h, "tessel").await {
        Ok(c) => {
            let via = match &c.link {
                Some(l) => format!("{}, {} ms", l.kind(), l.rtt().as_millis()),
                None => "ssh".to_owned(),
            };
            Ok((c.client, c.events, c.welcome, c.link, via))
        }
        Err(e) => Err((format!("{}: {e:#}", h.name), false)),
    }
}

async fn run(home: PathBuf, cmds: mpsc::UnboundedReceiver<Cmd>, ui: mpsc::UnboundedSender<UiEvent>) {
    let mut cmds = Cmds { rx: cmds, held: Default::default() };
    let mut open = Following::default();
    let mut backoff = Duration::from_millis(100);
    let hosts = tessel_remote::hosts::Hosts::load(&home);
    // a host dialed by key is quickest from an endpoint that's already up (its relay, its addresses).
    if hosts.hosts.iter().any(|h| h.iroh.is_some()) {
        tessel_remote::p2p::warm(&home);
    }
    let mut host = hosts.current;
    loop {
        match reach(&home, host.as_deref()).await {
            Err((e, slow)) => {
                if ui.send(UiEvent::Down(e)).is_err() {
                    return;
                }
                // a wrong-version daemon won't fix itself quickly; don't spin on it.
                let wait = if slow { Duration::from_secs(5) } else { backoff };
                backoff = (backoff * 2).min(Duration::from_secs(3));
                // waiting, but another host asked for is gone to at once.
                let until = tokio::time::Instant::now() + wait;
                loop {
                    tokio::select! {
                        _ = tokio::time::sleep_until(until) => break,
                        cmd = cmds.rx.recv() => match cmd {
                            None => return,
                            Some(Cmd::Host(h)) => {
                                FORWARDS.clear();
                                cmds.held.clear();
                                host = h;
                                open = Following::default();
                                backoff = Duration::from_millis(100);
                                break;
                            }
                            Some(Cmd::Redial) => {
                                backoff = Duration::from_millis(100);
                                break;
                            }
                            Some(other) => cmds.held.push_back(other),
                        },
                    }
                }
            }
            Ok((client, events, welcome, link, via)) => {
                let client = Arc::new(client);
                // the box's ports, for the browser: kept across a reconnect to it.
                FORWARDS.set(link.clone(), tokio::runtime::Handle::current());
                let mac = host.is_some().then(|| tokio::spawn(mac_window(home.clone(), ui.clone())));
                // dialed by key, it starts on the relay and moves to a direct path within a
                // second or two: say so once it has.
                if let Some(l) = link.clone() {
                    let (ui, h) = (ui.clone(), host.clone());
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        let _ = ui.send(UiEvent::On { host: h, via: format!("{}, {} ms", l.kind(), l.rtt().as_millis()) });
                    });
                }
                // the daemon on disk is newer than the one running: it takes over,
                // with every terminal and agent carrying on.
                // (a host's daemon is brought up to date by setting it up again.)
                let bin = tessel_client::daemon_binary();
                let newer = host.is_none()
                    && bin.is_absolute()
                    && welcome.capabilities.iter().any(|c| c == "handoff")
                    && tessel_proto::local::binary_stamp(&bin).is_some_and(|s| tessel_proto::local::build_stamp(&welcome.build) != Some(s.as_str()));
                if newer && !ASKED_RESTART.swap(true, std::sync::atomic::Ordering::AcqRel) {
                    let c = client.clone();
                    tokio::spawn(async move {
                        match c.request(Request::DaemonRestart { now: false, wait_secs: None, bin: Some(bin.to_string_lossy().into_owned()) }).await {
                            Ok(r) => eprintln!("tessel: the daemon was updated: {r:?}"),
                            Err(e) => eprintln!("tessel: couldn't update the daemon: {e}"),
                        }
                    });
                }
                CARRIES_TURNS.store(welcome.capabilities.iter().any(|c| c == "carry-turns"), std::sync::atomic::Ordering::Relaxed);
                STARTS_FROM.store(welcome.capabilities.iter().any(|c| c == "start-from"), std::sync::atomic::Ordering::Relaxed);
                MOVES_QUEUED.store(welcome.proto_minor >= 64, std::sync::atomic::Ordering::Relaxed);
                open.many = welcome.proto_minor >= 13;
                backoff = Duration::from_millis(100);
                if ui.send(UiEvent::On { host: host.clone(), via }).is_err() || ui.send(UiEvent::Connected).is_err() {
                    return;
                }
                let ended = session(&client, events, &mut cmds, &ui, &mut open).await;
                if let Some(mac) = mac {
                    mac.abort();
                    *MAC_UI.lock().unwrap() = None;
                }
                match ended {
                    Ended::UiGone => return,
                    Ended::Switch(to) => {
                        FORWARDS.clear();
                        cmds.held.clear();
                        host = to;
                        open = Following::default();
                    }
                    Ended::Lost => {
                        if ui.send(UiEvent::Down("lost the connection to the daemon".into())).is_err() {
                            return;
                        }
                    }
                    Ended::Redial => {}
                }
            }
        }
    }
}

enum Ended {
    UiGone,
    Lost,
    /// the window shows another machine now.
    Switch(Option<String>),
    /// the same machine, dialed again.
    Redial,
}

/// the whole picture: every session, then each followed chat.
async fn subscribe(client: &Arc<Client>, ui: &mpsc::UnboundedSender<UiEvent>, f: &mut Following) -> Result<(), ClientError> {
    if !f.many {
        return subscribe_one(client, ui, &mut f.open).await;
    }
    if let Response::Subscribed { sessions: Some(sessions), .. } = client.request(Request::Subscribe { summary: true, detail: None, tail: 0 }).await? {
        let _ = ui.send(UiEvent::Sessions(sessions));
    }
    follow(client, ui, f).await
}

/// follow exactly what the window shows. snapshots come back only for chats
/// not followed already, so adding a pane doesn't resend the others.
async fn follow(client: &Arc<Client>, ui: &mpsc::UnboundedSender<UiEvent>, f: &mut Following) -> Result<(), ClientError> {
    if !f.many {
        return subscribe_one(client, ui, &mut f.open).await;
    }
    if let Response::Followed { snapshots, missing } = client.request(Request::Follow { sessions: f.all(), tail: TAIL }).await? {
        // the session we had open was deleted while we were away.
        if f.open.is_some_and(|o| missing.contains(&o)) {
            f.open = None;
        }
        f.extra.retain(|s| !missing.contains(s));
        for snap in snapshots {
            let _ = ui.send(UiEvent::Snapshot(Box::new(snap)));
        }
    }
    Ok(())
}

/// an older daemon: one chat in detail, with the session list.
async fn subscribe_one(client: &Arc<Client>, ui: &mpsc::UnboundedSender<UiEvent>, open: &mut Option<SessionId>) -> Result<(), ClientError> {
    let reply = client.request(Request::Subscribe { summary: true, detail: *open, tail: TAIL }).await;
    let reply = match reply {
        // the session we had open was deleted while we were away.
        Err(ClientError::Rpc(_)) if open.is_some() => {
            *open = None;
            client.request(Request::Subscribe { summary: true, detail: None, tail: 0 }).await?
        }
        other => other?,
    };
    if let Response::Subscribed { sessions, detail } = reply {
        if let Some(sessions) = sessions {
            let _ = ui.send(UiEvent::Sessions(sessions));
        }
        if let Some(snap) = detail {
            let _ = ui.send(UiEvent::Snapshot(Box::new(snap)));
        }
    }
    Ok(())
}

/// every terminal, so the window can (re)attach what it shows. an older
/// daemon has none; that's no error.
fn list_terms(client: &Arc<Client>, ui: &mpsc::UnboundedSender<UiEvent>) {
    let (client, ui) = (client.clone(), ui.clone());
    tokio::spawn(async move {
        if let Ok(Response::Terms { terms }) = client.request(Request::TermList).await {
            let _ = ui.send(UiEvent::Terms(terms));
        }
    });
}

/// ask about a session's folder without holding up everything else: git and
/// the disk can take a while, and tokens must keep streaming meanwhile.
const TAIL: u32 = 120;

static AWAKE: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn keep_awake(id: String) {
    {
        let mut awake = AWAKE.lock().unwrap();
        if awake.contains(&id) {
            return;
        }
        awake.push(id.clone());
    }
    tokio::spawn(async move {
        let done = id.clone();
        held_awake(id).await;
        AWAKE.lock().unwrap().retain(|h| *h != done);
    });
}

async fn held_awake(id: String) {
    {
        let home = tessel_proto::local::home();
        let hosts = tessel_remote::hosts::Hosts::load(&home);
        let Some(host) = hosts.get(&id).cloned() else { return };
        let Ok(held) = tessel_remote::connect(&home, &host, "tessel-keep-awake").await else { return };
        let started = std::time::Instant::now();
        let mut quiet = 0;
        while started.elapsed() < Duration::from_secs(8 * 3600) {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let busy = match held.client.request(Request::SessionList).await {
                Ok(Response::Sessions { sessions }) => sessions.iter().any(|s| s.run_state.is_busy() || !s.tasks.is_empty() || s.run.as_ref().is_some_and(|r| !r.done())),
                _ => break,
            };
            quiet = if busy { 0 } else { quiet + 1 };
            if quiet >= 2 {
                break;
            }
        }
        drop(held);
    }
}

fn stale(e: &tessel_proto::RpcError) -> bool {
    e.code == tessel_proto::ErrorCode::NotFound && e.message.starts_with("no session ")
}

fn ask(client: &Arc<Client>, ui: &mpsc::UnboundedSender<UiEvent>, about: Option<SessionId>, req: Request, answer: impl FnOnce(Response) -> Option<UiEvent> + Send + 'static) {
    let (client, ui) = (client.clone(), ui.clone());
    tokio::spawn(async move {
        let ev = match client.request(req).await {
            Ok(r) => answer(r),
            Err(ClientError::Rpc(e)) if stale(&e) => None,
            Err(ClientError::Rpc(e)) => Some(UiEvent::Error { said: e.message, about }),
            // the connection went; the main loop notices and reconnects.
            Err(_) => None,
        };
        if let Some(ev) = ev {
            let _ = ui.send(ev);
        }
    });
}

async fn session(
    client: &Arc<Client>,
    mut events: Events,
    cmds: &mut Cmds,
    ui: &mpsc::UnboundedSender<UiEvent>,
    open: &mut Following,
) -> Ended {
    if subscribe(client, ui, open).await.is_err() {
        return Ended::Lost;
    }
    // this connection is the window: scripts and agents reach it through the daemon.
    // an older daemon doesn't know how; the window works anyway, unscripted.
    match client.request(Request::UiRegister { name: "main".into() }).await {
        Ok(_) | Err(ClientError::Rpc(_)) => {}
        Err(_) => return Ended::Lost,
    }
    // a window that shows pages itself says so again on every connection.
    if HOSTS_PAGES.load(std::sync::atomic::Ordering::Acquire) {
        match client.request(Request::BrowserHost { on: true }).await {
            Ok(_) | Err(ClientError::Rpc(_)) => {}
            Err(_) => return Ended::Lost,
        }
    }
    // the daemon's settings, for the settings page. an older daemon has none.
    ask(client, ui, None, Request::Settings, |r| match r {
        Response::Settings { settings } => Some(UiEvent::DaemonSettings(settings)),
        _ => None,
    });
    // one frame of a page decoding at a time.
    let decoding = Arc::new(std::sync::atomic::AtomicBool::new(false));
    list_terms(client, ui);
    loop {
        tokio::select! {
            ev = events.recv() => {
                let Some(ev) = ev else { return Ended::Lost };
                let out = match ev {
                    Event::SessionUpdated { summary } => UiEvent::Session(summary),
                    Event::Teams => UiEvent::Teams,
                    Event::Connections => UiEvent::Connections,
                    Event::SessionRemoved { session } => UiEvent::Removed(session),
                    Event::ItemUpserted { session, item } => UiEvent::Item { session, item },
                    Event::ItemDelta { session, item_id, offset, text } => UiEvent::Delta { session, item_id, offset, text },
                    Event::PendingChanged { session, pending } => UiEvent::Pending { session, pending },
                    Event::Lagged => {
                        // we fell behind and the daemon dropped events: ask for a fresh picture.
                        if subscribe(client, ui, open).await.is_err() {
                            return Ended::Lost;
                        }
                        // terminals too: the daemon stopped sending their bytes.
                        list_terms(client, ui);
                        continue;
                    }
                    Event::TermOutput { term, bytes } => UiEvent::TermOutput(term, bytes),
                    Event::TermUpdated { info } => UiEvent::TermUpdated(info),
                    Event::TermRemoved { term } => UiEvent::TermRemoved(term),
                    Event::BrowserFrame { session, jpeg, .. } => {
                        // decoded off this loop, and only one at a time: a frame that
                        // arrives mid-decode is dropped, so the pane never falls behind.
                        if !decoding.swap(true, std::sync::atomic::Ordering::AcqRel) {
                            let (ui, busy) = (ui.clone(), decoding.clone());
                            tokio::task::spawn_blocking(move || {
                                if let Some((bgra, width, height)) = decode_frame(&jpeg) {
                                    let _ = ui.send(UiEvent::BrowserFrame { session, bgra, width, height });
                                }
                                busy.store(false, std::sync::atomic::Ordering::Release);
                            });
                        }
                        continue;
                    }
                    Event::BrowserState { session, state } => UiEvent::BrowserState { session, state },
                    Event::BrowserPicked { session, picked } => UiEvent::BrowserPicked { session, picked },
                    Event::BrowserActivity { session, what, x, y } => UiEvent::BrowserActivity { session, what, at: x.zip(y) },
                    Event::BrowserEngine { engine } => UiEvent::BrowserEngine(engine),
                    Event::BrowserCall { call, session, act, agent, first } => UiEvent::BrowserCall { call, session, act, agent, first },
                    Event::Usage { windows, account } => UiEvent::Usage(windows, account),
                    Event::TaskEvent { entry } => UiEvent::TaskEvent(entry),
                    Event::TaskUpdated { task } => UiEvent::Task(task),
                    Event::UiCall { call, cmd, args } => UiEvent::Call { call, cmd, args },
                    Event::UiWatched { watched } => UiEvent::Watched(watched),
                    Event::Settings { settings } => UiEvent::DaemonSettings(settings),
                    Event::Calendar { calendar } => UiEvent::Calendar(calendar),
                    Event::Ui { .. } | Event::ChecksWanted { .. } | Event::ChecksOver { .. } | Event::Unknown => continue,
                };
                if ui.send(out).is_err() {
                    return Ended::UiGone;
                }
            }
            cmd = cmds.recv() => {
                let Some(cmd) = cmd else { return Ended::UiGone };
                let about = cmd.session();
                let result = match cmd {
                    Cmd::Host(h) => return Ended::Switch(h),
                    Cmd::KeepAwake(host) => {
                        keep_awake(host);
                        Ok(())
                    }
                    Cmd::Redial => return Ended::Redial,
                    Cmd::Open(id) => {
                        // the chat it leaves stays followed until the window says what else it
                        // wants (it usually keeps it): let go of it now and it'd be sent again.
                        if let Some(prev) = open.open.filter(|p| Some(*p) != id && !open.extra.contains(p)) {
                            open.extra.push(prev);
                        }
                        open.open = id;
                        follow(client, ui, open).await
                    }
                    Cmd::Browser { session, act } => {
                        ask(client, ui, about, Request::Browser { session, act, agent: false }, move |r| match r {
                            Response::Browser { state, .. } => Some(UiEvent::BrowserState { session, state }),
                            _ => None,
                        });
                        Ok(())
                    }
                    Cmd::BrowserHost => {
                        HOSTS_PAGES.store(true, std::sync::atomic::Ordering::Release);
                        let client = client.clone();
                        tokio::spawn(async move {
                            let _ = client.request(Request::BrowserHost { on: true }).await;
                        });
                        Ok(())
                    }
                    Cmd::Follow(extra) => {
                        open.extra = extra;
                        follow(client, ui, open).await
                    }
                    Cmd::Create { cwd, worktree, from, prompt, attachments, model } => {
                        let req = Request::SessionCreate {
                            cmd_id: Uuid::new_v4(),
                            cwd,
                            worktree: worktree.then(|| from.map(|f| *f).unwrap_or_default()),
                            goal: None,
                            prompt: (!prompt.trim().is_empty()).then_some(prompt),
                            model,
                            parent: None,
                            attachments,
                        };
                        match client.request(req).await {
                            Ok(Response::Session { summary }) => {
                                let id = summary.id;
                                let _ = ui.send(UiEvent::Session(summary));
                                let _ = ui.send(UiEvent::Created);
                                open.open = Some(id);
                                follow(client, ui, open).await
                            }
                            Ok(_) => Ok(()),
                            Err(e) => Err(e),
                        }
                    }
                    Cmd::Fork { session, workspace, before, draft, send } => match client.request(Request::SessionFork { cmd_id: Uuid::new_v4(), session, workspace, before }).await {
                        Ok(Response::Session { summary }) => {
                            let id = summary.id;
                            if let Some(text) = draft {
                                let _ = ui.send(UiEvent::Draft { session: id, text });
                            }
                            if let Some(text) = send {
                                let _ = client.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: id, text, attachments: Vec::new(), queue: false }).await;
                            }
                            let _ = ui.send(UiEvent::Session(summary));
                            let _ = ui.send(UiEvent::Created);
                            open.open = Some(id);
                            follow(client, ui, open).await
                        }
                        Ok(_) => Ok(()),
                        Err(e) => Err(e),
                    },
                    Cmd::Send { session, text, attachments, queue } => client.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session, text, attachments, queue }).await.map(drop),
                    Cmd::Unqueue { session, index, text } => client.request(Request::SessionUnqueue { session, index, text }).await.map(drop),
                    Cmd::MoveQueued { session, index, text, to } => client.request(Request::SessionQueueMove { session, index, text, to }).await.map(drop),
                    Cmd::Snooze { session, until_ms } => client.request(Request::SessionSnooze { session, until_ms }).await.map(drop),
                    Cmd::SetModel { session, model } => client.request(Request::SessionSetModel { cmd_id: Uuid::new_v4(), session, model }).await.map(drop),
                    Cmd::SetEffort { session, effort } => client.request(Request::SessionSetEffort { cmd_id: Uuid::new_v4(), session, effort }).await.map(drop),
                    Cmd::SetFast { session, fast } => client.request(Request::SessionSetFast { cmd_id: Uuid::new_v4(), session, fast }).await.map(drop),
                    Cmd::SetVisual { session, visual } => client.request(Request::SessionSetVisual { session, visual }).await.map(drop),
                    Cmd::UiAnswer { call, result } => {
                        let (ok, err) = match result {
                            Ok(v) => (Some(v), None),
                            Err(e) => (None, Some(e)),
                        };
                        // asked by this mac's daemon while a host is shown: answered there.
                        // (shown again, this mac's daemon is the client already.)
                        let client = if call & FROM_MAC != 0 { MAC_UI.lock().unwrap().clone().unwrap_or_else(|| client.clone()) } else { client.clone() };
                        let call = call & !FROM_MAC;
                        tokio::spawn(async move {
                            let _ = client.request(Request::UiAnswer { call, ok, err }).await;
                        });
                        Ok(())
                    }
                    Cmd::UiPublish { kind, data } => {
                        let client = client.clone();
                        tokio::spawn(async move {
                            let _ = client.request(Request::UiPublish { kind, data }).await;
                        });
                        Ok(())
                    }
                    Cmd::TermOpen { pane, session, cwd, command, cols, rows } => {
                        ask(client, ui, about, Request::TermOpen { session, cwd, command, cols, rows, agent: false }, move |r| match r {
                            Response::Term { info } => Some(UiEvent::TermOpened { pane, session, info }),
                            _ => None,
                        });
                        Ok(())
                    }
                    Cmd::WorkflowOptions { workflow, input, picked, cwd, fresh } => {
                        let (client, ui) = (client.clone(), ui.clone());
                        tokio::spawn(async move {
                            let req = Request::WorkflowOptions { workflow: workflow.clone(), input: input.clone(), picked, cwd, fresh };
                            let result = match client.request(req).await {
                                Ok(Response::Choices { choices }) => Ok(choices),
                                Ok(_) => Err("this machine's tessel is too old for workflows: update it".to_owned()),
                                Err(ClientError::Rpc(e)) => Err(older(e.message)),
                                Err(e) => Err(e.to_string()),
                            };
                            let _ = ui.send(UiEvent::Choices { workflow, input, result });
                        });
                        Ok(())
                    }
                    Cmd::Ask { tag, req } => {
                        let (client, ui) = (client.clone(), ui.clone());
                        tokio::spawn(async move {
                            let result = match client.request(req).await {
                                Ok(r) => Ok(r),
                                Err(ClientError::Rpc(e)) => Err(older(e.message)),
                                Err(e) => Err(e.to_string()),
                            };
                            let _ = ui.send(UiEvent::Answer { tag, result });
                        });
                        Ok(())
                    }
                    Cmd::TermAttach(term) => {
                        ask(client, ui, about, Request::TermAttach { term }, |_| None);
                        Ok(())
                    }
                    Cmd::TermInput(term, bytes) => client.send_term_input(term, &bytes),
                    Cmd::TermResize(term, cols, rows) => {
                        ask(client, ui, about, Request::TermResize { term, cols, rows }, |_| None);
                        Ok(())
                    }
                    Cmd::TermClose(term) => {
                        ask(client, ui, about, Request::TermClose { term }, |_| None);
                        Ok(())
                    }
                    Cmd::SetSettings(patch) => {
                        ask(client, ui, about, Request::SetSettings { patch }, |r| match r {
                            Response::Settings { settings } => Some(UiEvent::DaemonSettings(settings)),
                            _ => None,
                        });
                        Ok(())
                    }
                    Cmd::ChatImage { session, path } => {
                        let (client, ui) = (client.clone(), ui.clone());
                        tokio::spawn(async move {
                            use base64::Engine as _;
                            let result = match client.request(Request::ChatImage { session, path: path.clone() }).await {
                                Ok(Response::Bytes { data, .. }) => base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| e.to_string()),
                                Ok(_) => Err("this machine's tessel is too old to show it".into()),
                                Err(ClientError::Rpc(e)) => Err(older(e.message)),
                                Err(e) => Err(e.to_string()),
                            };
                            let _ = ui.send(UiEvent::ChatImage { session, path, result });
                        });
                        Ok(())
                    }
                    Cmd::AskAnswer { session, surface, answers } => client.request(Request::AskAnswer { session, surface, answers }).await.map(drop),
                    Cmd::SurfaceEvent { session, surface, element, act, value } => {
                        client.request(Request::SurfaceEvent { session, surface, element, act, value }).await.map(drop)
                    }
                    Cmd::SetGoal { session, goal } => client.request(Request::SessionSetGoal { cmd_id: Uuid::new_v4(), session, goal }).await.map(drop),
                    Cmd::SetMode { session, mode } => client.request(Request::SessionSetMode { cmd_id: Uuid::new_v4(), session, mode }).await.map(drop),
                    Cmd::RefreshMcp(session) => client.request(Request::SessionRefreshMcp { session }).await.map(drop),
                    Cmd::LinkDir { session, path } => client.request(Request::SessionLinkDir { cmd_id: Uuid::new_v4(), session, path }).await.map(drop),
                    Cmd::UnlinkDir { session, path } => client.request(Request::SessionUnlinkDir { cmd_id: Uuid::new_v4(), session, path }).await.map(drop),
                    Cmd::Models => {
                        ask(client, ui, about, Request::ModelList, |r| match r {
                            Response::Models { models, commands } => Some(UiEvent::Models(models, commands)),
                            _ => None,
                        });
                        Ok(())
                    }
                    Cmd::Git(session) => {
                        ask(client, ui, about, Request::GitStatus { session }, move |r| match r {
                            Response::Git { summary } => Some(UiEvent::Git { session, summary }),
                            _ => None,
                        });
                        Ok(())
                    }
                    Cmd::Diff { session, path } => {
                        ask(client, ui, about, Request::GitDiff { session, path, at: None, index: None }, move |r| match r {
                            Response::Diff { diff } => Some(UiEvent::Diff { session, diff }),
                            _ => None,
                        });
                        Ok(())
                    }
                    Cmd::List { session, path } => {
                        let at = path.clone();
                        ask(client, ui, about, Request::FsList { session, path }, move |r| match r {
                            Response::Dir { entries } => Some(UiEvent::Dir { session, path: at, entries }),
                            _ => None,
                        });
                        Ok(())
                    }
                    Cmd::Read { session, path } => {
                        ask(client, ui, about, Request::FsRead { session, path }, move |r| match r {
                            Response::File { file } => Some(UiEvent::File { session, file }),
                            _ => None,
                        });
                        Ok(())
                    }
                    Cmd::Write { session, path, content } => {
                        let at = path.clone();
                        ask(client, ui, about, Request::FsWrite { cmd_id: Uuid::new_v4(), session, path, content }, move |r| match r {
                            Response::Ack => Some(UiEvent::Saved { session, path: at }),
                            _ => None,
                        });
                        Ok(())
                    }
                    Cmd::Pr(session) => {
                        ask(client, ui, about, Request::PrStatus { session }, move |r| match r {
                            Response::Pr { status } => Some(UiEvent::Pr { session, status }),
                            _ => None,
                        });
                        Ok(())
                    }
                    Cmd::Answer { session, request_id, decision } => client
                        .request(Request::PermissionRespond { cmd_id: Uuid::new_v4(), session, request_id, decision })
                        .await
                        .map(drop),
                    Cmd::Interrupt(session) => client.request(Request::SessionInterrupt { cmd_id: Uuid::new_v4(), session }).await.map(drop),
                    Cmd::MarkSeen { session, seq } => client.request(Request::MarkSeen { session, seq }).await.map(drop),
                    Cmd::Delete { session, remove_worktree } => {
                        if open.open == Some(session) {
                            open.open = None;
                        }
                        open.extra.retain(|s| *s != session);
                        client.request(Request::SessionDelete { cmd_id: Uuid::new_v4(), session, remove_worktree }).await.map(drop)
                    }
                };
                match result {
                    Ok(()) => {}
                    Err(ClientError::Rpc(e)) if stale(&e) => eprintln!("tessel: {}", e.message),
                    Err(ClientError::Rpc(e)) => {
                        if ui.send(UiEvent::Error { said: e.message, about }).is_err() {
                            return Ended::UiGone;
                        }
                    }
                    Err(_) => return Ended::Lost,
                }
            }
        }
    }
}

/// asked the daemon to hand over to the one on disk, once per run.
pub(crate) static CARRIES_TURNS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub(crate) static STARTS_FROM: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub(crate) static MOVES_QUEUED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

static ASKED_RESTART: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// set once the window shows pages natively: the daemon hears it on each connection.
static HOSTS_PAGES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// a page's frame as pixels for the window: base64 JPEG to bgra.
fn decode_frame(jpeg: &str) -> Option<(Vec<u8>, u32, u32)> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD.decode(jpeg).ok()?;
    let img = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg).ok()?;
    let mut rgba = img.to_rgba8();
    for px in rgba.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    let (w, h) = rgba.dimensions();
    Some((rgba.into_raw(), w, h))
}

fn older(message: String) -> String {
    if message == "this daemon does not know that request" {
        "The tessel on this machine is older than the app. Update it: Settings › Hosts, or `tesselctl host update`.".to_owned()
    } else {
        message
    }
}
