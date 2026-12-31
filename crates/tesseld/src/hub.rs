//! the one task that owns every session.
//!
//! everything that can change a session arrives here as a message: client
//! requests, agent output, timer ticks. one task, one queue, no locks, so
//! there is exactly one order in which things happened.

use crate::paths::Paths;
use crate::server::Out;
use tessel_proto::term::TermId;
use crate::reducer::{Effects, Input, Meta, SessionState};
use crate::store::Store;
use crate::workspace;
use crate::worktree;
use tessel_agent::{Agent, AgentOutput, Backend, SpawnOpts};
use tessel_proto::{Attachment, 
    AgentEvent, Envelope, ErrorCode, Event, ItemId, Millis, PROTO_MAJOR, PROTO_MINOR, Request, Response, RpcError,
    SessionId, SessionSummary, WorktreeInfo, WorktreeSpec, compatible,
};
use base64::Engine as _;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use uuid::Uuid;

pub type ClientId = u64;

/// how many envelopes may queue for one client before we give up on it.
pub const CLIENT_QUEUE: usize = 8192;

/// remembered command ids, so a resend after a dropped link is a no-op.
const REMEMBERED_COMMANDS: usize = 4096;

#[derive(Clone)]
pub struct Config {
    pub paths: Paths,
    pub build: String,
    /// stop an agent process that has had nothing to do for this long. the
    /// session stays; its next message starts a new process that resumes it.
    pub idle_reap: Duration,
    pub page_linger: Duration,
    pub page_away: Duration,
    pub ports_from: u16,
    pub room: fn(usize) -> bool,
    pub disk: fn(&Path) -> (u64, u64),
    /// how long an interrupt gets before we stop the process outright.
    pub interrupt_grace: Duration,
    pub place_retry: Duration,
    pub limit_margin: Duration,
    pub tick: Duration,
    pub apps: std::path::PathBuf,
    pub projects: std::path::PathBuf,
    pub github: String,
    pub watch_every: Duration,
    pub events_every: Option<Duration>,
    /// `tesselctl`, to give every agent tessel's tools. none: agents get none.
    pub tools_bin: Option<std::path::PathBuf>,
    pub slow_ms: u64,
    pub helped: bool,
    pub early_ms: u64,
    pub settles_ms: u64,
    pub titles: bool,
    /// sessions whose agents the previous daemon handed over: theirs aren't leftovers to stop.
    pub adopted: HashSet<SessionId>,
    pub carried: HashSet<SessionId>,
    /// the descriptor the instance lock is held by, to hand over with everything else.
    pub lock_fd: Option<i32>,
    /// set once everything has been handed over: the socket path is the new daemon's now.
    pub handed_over: Arc<std::sync::atomic::AtomicBool>,
    pub slack: Option<Arc<dyn crate::slack::Api>>,
    pub calendar: Option<String>,
    pub calendar_every: Duration,
    pub stall: Duration,
    pub pr_every: Duration,
    pub secrets: Arc<dyn crate::keys::Secrets>,
}

impl Config {
    pub fn new(paths: Paths) -> Self {
        Self {
            secrets: Arc::new(crate::keys::Kept(paths.home.clone())),
            paths,
            build: env!("CARGO_PKG_VERSION").to_owned(),
            idle_reap: Duration::from_secs(15 * 60),
            page_linger: Duration::from_secs(2 * 60),
            page_away: Duration::from_secs(10 * 60),
            ports_from: crate::setup::FIRST,
            room: crate::guard::room,
            disk: crate::views::disk,
            interrupt_grace: Duration::from_secs(8),
            place_retry: Duration::from_secs(20),
            limit_margin: Duration::from_secs(60),
            tick: Duration::from_millis(500),
            apps: crate::projects::expand("~/apps"),
            projects: crate::projects::expand("~/tessel/projects"),
            github: "https://github.com".into(),
            watch_every: Duration::from_secs(5),
            events_every: None,
            tools_bin: None,
            slow_ms: crate::proof::SLOW_MS,
            helped: false,
            early_ms: 45 * 60 * 1000,
            settles_ms: 10 * 60 * 1000,
            titles: false,
            adopted: HashSet::new(),
            carried: HashSet::new(),
            lock_fd: None,
            handed_over: Default::default(),
            slack: None,
            calendar: None,
            calendar_every: crate::calendar::EVERY,
            stall: Duration::from_secs(20 * 60),
            pr_every: Duration::from_secs(60),
        }
    }
}

pub enum HubMsg {
    Connected { client: ClientId, tx: mpsc::Sender<Out>, peer: Option<i32> },
    Account(Option<tessel_proto::Account>),
    Request { client: ClientId, id: u64, req: Request },
    Disconnected { client: ClientId },
    Agent { session: SessionId, generation: u64, output: AgentOutput },
    AgentDrained { session: SessionId, generation: u64 },
    SealLost(String),
    /// the answer to a request that needed work off the main loop (git, files, the network).
    Reply { client: ClientId, id: u64, result: Result<Response, RpcError> },
    /// a worktree finished being made (or failed) for a pending create.
    WorktreeReady { client: ClientId, id: u64, create: Box<Create>, result: Result<worktree::Created, RpcError>, setup: Option<String> },
    WorkKept { session: SessionId, kept: Option<String>, removed: bool },
    RunAdvance { run: SessionId },
    Proof { session: SessionId, proof: Box<tessel_proto::proof::Proof> },
    ProofIdle { session: SessionId },
    Walked { task: String, walked: Box<walk::Walked> },
    Seen { key: String, workflow: String, cwd: Option<String>, files: std::collections::BTreeMap<String, u128> },
    Labeled { workflow: String, cwd: Option<String>, trigger: String, issues: Vec<serde_json::Value> },
    LandStep { task: String, step: crate::land::Step },
    ChecksAsk { ask: tessel_proto::checks::ChecksAsk, answers: mpsc::UnboundedSender<crate::split::Answer> },
    ChecksOver { id: String },
    Trying { session: SessionId, trying: std::sync::Arc<crate::split::Trying> },
    Tried { session: SessionId, tree: String, text: String, over: bool, good: Option<String> },
    Footprint { task: String, changes: Vec<tessel_proto::task::FileStat> },
    Freshened { task: String, session: SessionId, fresh: crate::land::Fresh },
    Shared { task: String, at: String },
    Landed { task: String, result: Result<crate::land::Landed, crate::land::Stuck> },
    AlsoLanded { task: String, repo: String, pr: String },
    Followed { session: SessionId, url: String, result: Result<crate::ci::Ci, String> },
    PrFound { session: SessionId, url: String },
    Ci { task: String, result: Result<crate::ci::Ci, String>, why: String },
    Fleet(crate::workers::Heard),
    Guarded { text: String },
    TaskNamed { id: String, was: String, title: String },
    TaskNote { task: String, text: String },
    GoalOpened { goal: String, said: String, result: lands_state::Opened },
    Learned { goal: String, result: Result<(Vec<tessel_proto::task::Learned>, Vec<String>), String> },
    PrPicked { client: ClientId, id: u64, cmd_id: Uuid, session: SessionId, queue: bool, result: Result<(Vec<String>, String), RpcError> },
    PrFeedback { task: String, result: Result<Option<crate::prwatch::Feedback>, String> },
    DesignAdded { client: ClientId, id: u64, result: Result<String, String> },
    DesignPut { client: ClientId, id: u64, result: Result<(), String> },
    RepoMade { client: ClientId, id: u64, name: String, result: Result<(String, String), RpcError> },
    Page { session: SessionId, said: serde_json::Value, answer: tokio::sync::oneshot::Sender<serde_json::Value> },
    Linked { wants: files_state::Wants, routes: Result<std::collections::BTreeMap<u16, String>, String> },
    TweakUp { task: String, result: Result<(String, Vec<String>), String> },
    PageUp { session: SessionId },
    Brought { name: String, result: Result<String, String> },
    AppFound { asked: door_state::Asked, found: Result<door_state::Found, String> },
    Early { task: String, result: early_state::Early },
    Reviewed { task: String, round: Uuid, result: Result<(crate::board::Decision, f64, tessel_proto::TurnUsage), String> },
    OutcomeChecked { task: String, result: Result<crate::board::Checked, String> },
    Swatch { task: String, index: usize, result: Result<Vec<String>, String> },
    Issue { repo: String, result: Result<crate::issues::Issue, String>, ready: bool, reply: Option<(ClientId, u64)> },
    Issues { repo: String, issues: Vec<crate::issues::Issue> },
    Mention { repo: String, mention: Box<crate::mentions::Mention>, thread: Box<crate::mentions::Thread> },
    SlackHeard(Box<crate::support::Heard>),
    Calendar(Box<crate::calendar::Heard>),
    Connection(Box<connections::Heard>),
    ConnectionUsed(Box<connected::Used>),
    Happened(Box<events::Happened>),
    ConnectionSigned { client: ClientId, req: u64, id: String, link: Arc<crate::link::Link>, result: Result<(), String> },
    Overheard { key: String, heard: Box<crate::support::Overheard> },
    Glanced { session: SessionId, generation: u64, request: tessel_proto::RequestId, kind: crate::glance::Kind },
    ApprovalPut { session: SessionId, request: String, channel: String, ts: String },
    SupportRead { ask: Box<crate::support::Ask>, asker: String, thread: String, brought: Box<crate::slack_files::Brought>, api: Arc<dyn crate::slack::Api> },
    SlackSent { client: ClientId, id: u64, session: SessionId, ask: Option<Box<crate::support::Ask>>, api: Option<Arc<dyn crate::slack::Api>>, result: Result<String, String> },
    CheckedUp { repo: String, proof: Box<tessel_proto::proof::Proof>, failures: Vec<crate::checkup::Failure>, reply: Option<(ClientId, u64)> },
    SlackRead { repo: String, result: Result<Box<crate::slack::Outcome>, String>, ready: bool, reply: Option<(ClientId, u64)> },
    Named { session: SessionId, was: String, goal: String },
    RunResume { run: SessionId },
    Choices { client: ClientId, id: u64, keep: Option<String>, result: Result<Vec<tessel_proto::Choice>, String> },
    Restored { client: ClientId, id: u64, session: SessionId, result: Result<(crate::reducer::Persisted, Vec<tessel_proto::Item>, Option<String>), String> },
    /// keys for a terminal: a binary frame from a client.
    TermInput { client: ClientId, payload: Vec<u8> },
    /// from a terminal's thread.
    TermOutput { term: TermId, bytes: Vec<u8> },
    TermChanged { term: TermId, title: String, cwd: Option<String> },
    TermExited { term: TermId, code: i32 },
    /// everything on a terminal, for a client that asked to attach.
    TermDump { term: TermId, client: ClientId, id: u64, bytes: Vec<u8> },
    /// what the browser has to say: a frame, a page moving on, a pick.
    Browser(Event),
    /// ask an agent again how its tool servers are: they report "pending" as it starts.
    RecheckMcp { session: SessionId, generation: u64 },
    Recover,
    Stop,
}

pub struct Create {
    cmd_id: Uuid,
    cwd: String,
    goal: Option<String>,
    prompt: Option<String>,
    attachments: Vec<tessel_proto::Attachment>,
    model: Option<String>,
    parent: Option<SessionId>,
    fork: Option<Fork>,
    task: Option<String>,
    linked: Vec<String>,
    team: Option<String>,
}

/// what a forked session carries on from.
pub struct Fork {
    /// the parent's conversation, as the agent knows it.
    agent_id: String,
    from_cwd: String,
    items: Vec<tessel_proto::Item>,
    effort: Option<String>,
    fast: bool,
    permission_mode: Option<String>,
    /// the parent's repository, so a new worktree's project is the same one.
    repo: Option<String>,
    /// only the conversation up to this message of the agent's (its id).
    at: Option<String>,
}

struct Client {
    tx: mpsc::Sender<Out>,
    ready: bool,
    summary: bool,
    /// the sessions it follows in detail.
    detail: Vec<SessionId>,
    /// we dropped events for this client and still owe it a `Lagged`.
    lagged: bool,
    stale: bool,
    dead: bool,
    /// set when this connection is a window: its name, and when it registered.
    window: Option<(String, u64)>,
    agent: bool,
    who: crate::peer::Who,
    chat: Option<crate::peer::Chat>,
    person: bool,
    drafts_seen: HashMap<String, Millis>,
    /// set when it listens to what windows publish: the kinds it wants (empty: all).
    ui_kinds: Option<Vec<String>>,
    /// a window that shows pages itself: agents' browser acts go to it.
    hosts_pages: bool,
}

/// a restart that was asked for: who to answer, until when to wait for
/// turns to end, and the daemon to hand over to.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct RunLive {
    run: tessel_proto::Run,
    workflow: tessel_proto::Workflow,
    picked: std::collections::BTreeMap<String, tessel_proto::Pick>,
    texts: HashMap<String, String>,
    folder: String,
    from: usize,
    cost_from: f64,
    busy_seen: bool,
    term: Option<TermId>,
    #[serde(default)]
    waits: Option<SessionId>,
    #[serde(default)]
    outside: Option<String>,
    #[serde(default)]
    by_files: bool,
    #[serde(default)]
    theirs: std::collections::BTreeSet<String>,
}

fn headline(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    if line.chars().count() <= 100 { line.to_owned() } else { format!("{}…", line.chars().take(99).collect::<String>().trim_end()) }
}

const DOC_NOTE: &str = "\n\nWhen you're done, reply with the whole document in Markdown as your final message and nothing else: no preamble, no sign-off. It's kept exactly as you write it.";
const ASK_NOTE: &str = "\n\nAsk me in one go, with the tessel_ask tool if you have it, and wait for my answers before going on.";

#[derive(Clone)]
struct Deleted {
    meta: Meta,
    row: crate::store::DeletedRow,
}

struct Restart {
    client: ClientId,
    id: u64,
    also: Vec<(ClientId, u64)>,
    deadline: Millis,
    bin: std::path::PathBuf,
}

/// a window command on its way to a window and back.
struct UiCall {
    client: ClientId,
    id: u64,
    window: ClientId,
    deadline: Millis,
    /// a browser act: answered as `Response::Browser`.
    browser: bool,
}

/// how long a window has to answer a command before the caller is told it didn't.
const UI_CALL_TIMEOUT_MS: Millis = 10_000;
/// a page may take its time loading before it answers.
const BROWSER_CALL_TIMEOUT_MS: Millis = 45_000;

struct Live {
    state: SessionState,
    agent: Option<Box<dyn Agent>>,
    /// bumps on every spawn, so output from an old process is ignored.
    generation: u64,
    last_summary: Option<SessionSummary>,
    interrupt_deadline: Option<Millis>,
    /// something only a fresh start picks up has changed (a linked folder).
    /// the agent is stopped as soon as it is idle and comes back on demand.
    restart_when_idle: bool,
    /// a fork's parent conversation (and where in it to stop), until the agent
    /// has started one of its own.
    fork_from: Option<(String, Option<String>)>,
}

type OwnCache = Arc<std::sync::Mutex<Option<(std::time::Instant, Vec<tessel_agent::backend::OwnServer>)>>>;

const OWN_FRESH: std::time::Duration = std::time::Duration::from_secs(600);

pub struct Hub {
    cfg: Config,
    store: Store,
    backend: Arc<dyn Backend>,
    own: OwnCache,
    own_asking: Arc<std::sync::atomic::AtomicBool>,
    tx: mpsc::UnboundedSender<HubMsg>,
    sessions: HashMap<SessionId, Live>,
    clients: HashMap<ClientId, Client>,
    done: HashMap<Uuid, Response>,
    done_order: VecDeque<Uuid>,
    ui_calls: HashMap<u64, UiCall>,
    next_ui: u64,
    settings: tessel_proto::DaemonSettings,
    terms: std::collections::BTreeMap<TermId, crate::term::Handle>,
    after_setup: HashMap<TermId, (String, SessionId, Uuid, String, Vec<tessel_proto::Attachment>)>,
    setups: HashMap<TermId, SessionId>,
    next_term: TermId,
    /// each visual session's terminal, where its agent's Bash commands show.
    mirrors: HashMap<SessionId, TermId>,
    prefixed: HashSet<SessionId>,
    mirrored: HashMap<SessionId, HashMap<tessel_proto::ItemId, bool>>,
    /// every process seen under an agent, so it's still known once the agent has gone.
    procs_seen: Arc<std::sync::Mutex<HashMap<i32, (SessionId, u64)>>>,
    /// when what's under the agents was last looked at.
    procs_looked: std::time::Instant,
    /// when the sign-in files last changed, as last seen.
    sign_ins_at: Option<std::time::SystemTime>,
    foreman_new: bool,
    foreman_from_slack: bool,
    foremen_told: HashMap<SessionId, u64>,
    team_asks: HashMap<SessionId, SessionId>,
    deleted: HashMap<SessionId, Deleted>,
    deleted_swept: Option<std::time::Instant>,
    runs: HashMap<SessionId, RunLive>,
    steps_held: HashSet<SessionId>,
    steps_started: Vec<Millis>,
    proving: HashSet<SessionId>,
    proof_jobs: HashMap<SessionId, Vec<tokio::task::AbortHandle>>,
    reads: early_state::Reads,
    tasks: std::collections::BTreeMap<String, tessel_proto::task::Task>,
    land_queue: std::collections::VecDeque<String>,
    landing: Option<String>,
    land_job: Option<tokio::task::AbortHandle>,
    approved_now: HashSet<String>,
    check_all: HashSet<String>,
    landing_at: Millis,
    landing_checks: bool,
    checks: HashMap<String, checks_state::Asked>,
    tries: HashMap<SessionId, std::sync::Arc<crate::split::Trying>>,
    told_late: HashMap<String, Vec<String>>,
    let_off: HashMap<String, std::time::Instant>,
    seen_heads: HashMap<String, String>,
    ci_polled: HashMap<String, std::time::Instant>,
    placed: HashMap<String, crate::workers::Placement>,
    acted_ms: u64,
    pr_followed: HashMap<String, crate::prwatch::Followed>,
    warming: HashSet<String>,
    kept_current: Option<std::time::Instant>,
    kicked: HashMap<String, std::time::Instant>,
    resting: bool,
    disk_tight: bool,
    disk_told: Millis,
    warmed_at: HashMap<String, std::time::Instant>,
    queued: HashMap<SessionId, VecDeque<queue_state::Queued>>,
    limits: HashMap<SessionId, limit_state::Limit>,
    allowed: Vec<tessel_proto::Allowed>,
    snoozed: HashMap<SessionId, tessel_proto::task::Snoozed>,
    follows: HashMap<SessionId, follow::Follow>,
    follow_polled: HashMap<SessionId, std::time::Instant>,
    follow_looked: HashMap<SessionId, Millis>,
    follow_busy: HashSet<SessionId>,
    follow_from: Millis,
    archived: HashMap<SessionId, Millis>,
    looked: look_state::Looked,
    pr_polled: HashMap<String, std::time::Instant>,
    auto_decided: HashSet<String>,
    fleet: Option<mpsc::UnboundedSender<crate::workers::Cmd>>,
    ci_busy: HashSet<String>,
    merge_asked: HashSet<String>,
    next_event: i64,
    event_seqs: HashMap<String, i64>,
    unsaved_events: HashMap<String, Vec<crate::store::EventRow>>,
    state_since: HashMap<String, Millis>,
    watch: HashMap<String, crate::machine::Watch>,
    retries: HashMap<String, flow::Retrying>,
    redo: HashSet<String>,
    relanding: HashSet<String>,
    proof_floor: HashMap<SessionId, Millis>,
    reviewing: HashMap<String, Uuid>,
    fixing: HashMap<Uuid, tasks::Fix>,
    shooting: HashSet<String>,
    checkups: HashSet<String>,
    slack_reads: HashSet<String>,
    calendar: calendar_state::State,
    connections: connections::State,
    issues_polled: Option<std::time::Instant>,
    mentions_polled: Option<std::time::Instant>,
    asked: HashMap<String, support_state::Asked>,
    asked_by: HashMap<SessionId, String>,
    landings: support_state::Landings,
    refused: HashMap<SessionId, (u32, Millis)>,
    heard_ts: VecDeque<String>,
    glancing: HashMap<(SessionId, tessel_proto::RequestId), (u64, tessel_proto::PermissionRequest)>,
    egress: Option<crate::egress::Egress>,
    seal_down: Option<String>,
    seal_unread: Option<String>,
    seal_shown: HashMap<std::path::PathBuf, (String, crate::held::Files)>,
    triggers: triggers_state::State,
    asks: HashMap<(SessionId, String), (ClientId, u64)>,
    people_asks: HashMap<(SessionId, String), tessel_proto::profile::Profile>,
    goals_opening: HashSet<String>,
    choices_kept: HashMap<String, (Millis, Vec<tessel_proto::Choice>)>,
    /// asked to restart: handed over once no agent is mid-turn, or the wait runs out.
    restart: Option<Restart>,
    /// what tessel did to each session's repository, newest last: what undo takes back.
    git_undo: GitUndoStacks,
    pr_read: Arc<std::sync::Mutex<HashMap<SessionId, tessel_proto::PrFeedback>>>,
    /// each workspace's ten ports.
    ports: crate::setup::Ports,
    doors: crate::door::Doors,
    pages: HashMap<SessionId, page_state::Page>,
    places: HashMap<SessionId, place_state::Place>,
    tweaks_up: HashMap<String, page_state::Up>,
    openings: HashMap<SessionId, open_state::Opening>,
    bringing: bring_state::Waiting,
    slack_bot: Option<String>,
    pages_shut: HashSet<String>,
    /// the account's usage limits, as an agent last said them.
    usage: Vec<tessel_proto::UsageWindow>,
    meter: crate::meter::Meter,
    account: Option<tessel_proto::Account>,
    /// the browser, and who's watching each session's page.
    browser: Arc<crate::browser::Browser>,
    browser_watch: HashMap<SessionId, std::collections::HashSet<ClientId>>,
}

type GitUndoStacks = Arc<std::sync::Mutex<HashMap<SessionId, Vec<GitUndo>>>>;

/// something tessel did to a repository, and how to take it back.
enum GitUndo {
    /// index entries as they were before, and as the change left them.
    Index { what: String, before: Vec<(String, Option<(String, String)>)>, after: Vec<(String, Option<(String, String)>)> },
    Commit { what: String, sha: String },
}

impl GitUndo {
    fn what(&self) -> &str {
        match self {
            GitUndo::Index { what, .. } | GitUndo::Commit { what, .. } => what,
        }
    }
}

/// the work tree, with what undo would take back.
async fn tree_with_undo(dir: &Path, undo: &GitUndoStacks, session: SessionId) -> tessel_proto::WorkTree {
    let mut tree = workspace::work_tree(dir).await;
    tree.undo = undo.lock().unwrap().get(&session).and_then(|s| s.last()).map(|u| u.what().to_owned());
    tree
}

fn short_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn names(paths: &[String]) -> String {
    match paths {
        [one] => short_name(one).to_owned(),
        many => format!("{} files", many.len()),
    }
}

pub fn now_ms() -> Millis {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as Millis).unwrap_or(0)
}

impl Hub {
    fn own_fresh(&self) -> Option<Vec<tessel_agent::backend::OwnServer>> {
        self.own.lock().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|(at, _)| at.elapsed() < OWN_FRESH).map(|(_, o)| o.clone())
    }

    fn own_stale(&self) -> Option<Vec<tessel_agent::backend::OwnServer>> {
        self.own.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|(_, o)| o.clone())
    }

    fn want_own(&self) {
        use std::sync::atomic::Ordering;
        if self.own_fresh().is_some() || self.own_asking.swap(true, Ordering::AcqRel) {
            return;
        }
        let (ask, cache, asking) = (self.backend.own_servers(), self.own.clone(), self.own_asking.clone());
        tokio::spawn(async move {
            match ask.await {
                Ok(own) => *cache.lock().unwrap_or_else(|e| e.into_inner()) = Some((std::time::Instant::now(), own)),
                Err(e) => eprintln!("tesseld: claude's own MCP servers won't reach factory agents: {e:#}"),
            }
            asking.store(false, Ordering::Release);
        });
    }

    /// load everything from the store. sessions that were mid-turn when the
    /// daemon last stopped come back closed and flagged.
    pub async fn load(
        cfg: Config,
        store: Store,
        backend: Arc<dyn Backend>,
        tx: mpsc::UnboundedSender<HubMsg>,
    ) -> anyhow::Result<Self> {
        let ports_path = cfg.paths.home.join("ports.json");
        let ports_from = cfg.ports_from;
        let places = place_state::load(&cfg.paths.home);
        let doors = {
            let tx = tx.clone();
            crate::door::Doors::resume(
                &cfg.paths.home,
                Arc::new(move |session, said| {
                    let (answer, heard) = tokio::sync::oneshot::channel();
                    let _ = tx.send(HubMsg::Page { session, said, answer });
                    heard
                }),
            )
        };
        let browser = {
            let tx = tx.clone();
            Arc::new(crate::browser::Browser::new(cfg.paths.home.clone(), Arc::new(move |ev| {
                let _ = tx.send(HubMsg::Browser(ev));
            })))
        };
        let mut hub = Self {
            cfg,
            store,
            backend,
            own: Arc::default(),
            own_asking: Arc::default(),
            tx,
            sessions: HashMap::new(),
            clients: HashMap::new(),
            done: HashMap::new(),
            done_order: VecDeque::new(),
            ui_calls: HashMap::new(),
            next_ui: 1,
            settings: tessel_proto::DaemonSettings::default(),
            terms: Default::default(),
            after_setup: HashMap::new(),
            setups: HashMap::new(),
            mirrors: HashMap::new(),
            prefixed: HashSet::new(),
            mirrored: HashMap::new(),
            procs_seen: Default::default(),
            procs_looked: std::time::Instant::now(),
            sign_ins_at: None,
            foreman_new: false,
            foreman_from_slack: false,
            foremen_told: HashMap::new(),
            team_asks: HashMap::new(),
            connections: Default::default(),
            deleted: HashMap::new(),
            deleted_swept: None,
            runs: HashMap::new(),
            steps_held: HashSet::new(),
            steps_started: Vec::new(),
            proving: HashSet::new(),
            proof_jobs: HashMap::new(),
            reads: Default::default(),
            tasks: Default::default(),
            land_queue: Default::default(),
            landing: None,
            land_job: None,
            approved_now: HashSet::new(),
            check_all: HashSet::new(),
            landing_at: 0,
            landing_checks: false,
            checks: HashMap::new(),
            tries: HashMap::new(),
            told_late: HashMap::new(),
            let_off: HashMap::new(),
            seen_heads: HashMap::new(),
            ci_polled: Default::default(),
            placed: Default::default(),
            acted_ms: 0,
            pr_followed: Default::default(),
            warming: Default::default(),
            kept_current: None,
            kicked: Default::default(),
            resting: false,
            disk_tight: false,
            disk_told: 0,
            warmed_at: Default::default(),
            queued: Default::default(),
            limits: Default::default(),
            allowed: Default::default(),
            snoozed: Default::default(),
            follows: Default::default(),
            follow_polled: Default::default(),
            follow_looked: Default::default(),
            follow_busy: Default::default(),
            follow_from: now_ms(),
            archived: Default::default(),
            looked: Default::default(),
            pr_polled: Default::default(),
            auto_decided: Default::default(),
            fleet: None,
            ci_busy: Default::default(),
            merge_asked: Default::default(),
            next_event: 0,
            event_seqs: HashMap::new(),
            unsaved_events: HashMap::new(),
            state_since: HashMap::new(),
            watch: HashMap::new(),
            retries: HashMap::new(),
            redo: HashSet::new(),
            relanding: HashSet::new(),
            proof_floor: HashMap::new(),
            reviewing: HashMap::new(),
            fixing: HashMap::new(),
            shooting: Default::default(),
            checkups: Default::default(),
            slack_reads: Default::default(),
            calendar: Default::default(),
            issues_polled: None,
            mentions_polled: None,
            asked: HashMap::new(),
            asked_by: HashMap::new(),
            landings: HashMap::new(),
            refused: HashMap::new(),
            heard_ts: VecDeque::new(),
            glancing: HashMap::new(),
            egress: None,
            seal_down: None,
            seal_unread: None,
            seal_shown: HashMap::new(),
            triggers: Default::default(),
            asks: HashMap::new(),
            people_asks: HashMap::new(),
            goals_opening: HashSet::new(),
            choices_kept: HashMap::new(),
            next_term: 1,
            restart: None,
            git_undo: Default::default(),
            pr_read: Default::default(),
            ports: crate::setup::Ports::load(ports_path, ports_from),
            doors,
            pages: HashMap::new(),
            places,
            tweaks_up: HashMap::new(),
            openings: HashMap::new(),
            bringing: HashMap::new(),
            slack_bot: None,
            pages_shut: HashSet::new(),
            browser,
            browser_watch: HashMap::new(),
            usage: Vec::new(),
            meter: Default::default(),
            account: None,
        };
        hub.usage = std::fs::read_to_string(hub.cfg.paths.home.join("usage.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        hub.settings = load_settings(&hub.cfg.paths.settings());
        hub.meter = crate::meter::load(&hub.cfg.paths.home);
        if let Err(e) = crate::held::load(&hub.cfg.paths.home) {
            eprintln!("tesseld: no agent starts: {e}");
            hub.seal_unread = Some(e);
        }
        let tx = hub.tx.clone();
        let lost = move |why| {
            let _ = tx.send(HubMsg::SealLost(why));
        };
        hub.egress = match crate::egress::Egress::start(hub.cfg.paths.home.join("egress"), hub.agent_keys(), lost).await {
            Ok(e) => Some(e),
            Err(e) => {
                eprintln!("tesseld: keys won't reach agents: {e}");
                hub.seal_down = Some(e.to_string());
                None
            }
        };
        // what's there now isn't a change: only signing in again later restarts the agents.
        hub.sign_ins_at = hub.sign_ins_changed_at();
        for (p, row) in hub.store.load_deleted().await? {
            hub.deleted.insert(p.meta.id, Deleted { meta: p.meta, row });
        }
        let now = now_ms();
        for p in hub.store.load_sessions().await? {
            let id = p.meta.id;
            let items = hub.store.load_items(id).await?;
            // an agent left running by a daemon that was killed is stopped
            // before anything else can talk to its session.
            let dir = hub.cfg.paths.session_dir(&id);
            let sid = id.to_string();
            let markers = [sid.as_str(), p.agent_session_id.as_deref().unwrap_or("")];
            if hub.cfg.adopted.contains(&id) {
                // its agent is still running, handed over: ours now.
            } else if let Some(pid) = crate::orphans::reap(&dir, &markers) {
                eprintln!("tesseld: stopped agent {pid} left over from a previous daemon (session {id})");
            }
            let mut state = SessionState::restore(p, items);
            if !hub.cfg.carried.contains(&id) {
                let fx = state.apply(Input::Recovered, now);
                if !fx.upserts.is_empty() || fx.pending_changed || fx.summary_changed {
                    hub.store.save(state.persisted(), fx.upserts);
                }
            }
            hub.sessions.insert(id, Live { state, agent: None, generation: 0, last_summary: None, interrupt_deadline: None, restart_when_idle: false, fork_from: None });
        }
        if hub.cfg.titles {
            let unnamed: Vec<(SessionId, String, String)> = hub
                .sessions
                .iter()
                .filter_map(|(id, l)| {
                    let first = l.state.items().iter().find_map(|i| match &i.body {
                        tessel_proto::ItemBody::User { text, .. } => Some(text.clone()),
                        _ => None,
                    })?;
                    (crate::activity::truncate(first.trim()) == l.state.meta.goal).then(|| (*id, l.state.meta.goal.clone(), first))
                })
                .collect();
            for (id, was, said) in unnamed {
                hub.name_session(id, was, said);
            }
        }
        for body in hub.store.load_tasks().await? {
            if let Ok(t) = serde_json::from_str::<tessel_proto::task::Task>(&body) {
                hub.tasks.insert(t.id.clone(), t);
            }
        }
        let marks = hub.store.event_marks().await?;
        hub.next_event = marks.last_id;
        hub.event_seqs = marks.seqs;
        hub.state_since = marks.moved;
        for (id, body) in hub.store.load_proofs().await? {
            let Ok(mut proof) = serde_json::from_str::<tessel_proto::proof::Proof>(&body) else { continue };
            if !proof.verdict.done() {
                proof.verdict = tessel_proto::proof::Verdict::Broken;
                proof.problem = Some("tessel restarted while proving it".into());
                proof.stage.clear();
            }
            if let Some(live) = hub.sessions.get_mut(&id) {
                live.state.proof = Some(proof);
            }
        }
        let _ = hub.tx.send(HubMsg::Recover);
        for (id, body) in hub.store.load_runs().await? {
            let Ok(mut rl) = serde_json::from_str::<RunLive>(&body) else { continue };
            if let Some(live) = hub.sessions.get_mut(&id) {
                live.state.run = Some(rl.run.clone());
            }
            let carried = rl.run.steps.get(rl.run.at).and_then(|s| s.session).is_some_and(|s| hub.cfg.carried.contains(&s));
            if carried {
                rl.busy_seen = true;
            }
            let resume = !carried && !rl.run.done() && rl.term.is_none() && rl.waits.is_none() && rl.run.steps.get(rl.run.at).is_some_and(|s| matches!(s.state, tessel_proto::StepState::Working | tessel_proto::StepState::Waiting));
            hub.runs.insert(id, rl);
            if resume {
                let _ = hub.tx.send(HubMsg::RunResume { run: id });
            }
        }
        hub.waits_answered();
        hub.sweep_tmp();
        let untitled: Vec<String> = hub.tasks.values().filter(|t| !t.cleared && crate::titles::wants_title(&t.title)).map(|t| t.id.clone()).collect();
        for id in untitled {
            if let Some(t) = hub.tasks.get_mut(&id)
                && t.spec.trim().is_empty()
            {
                t.spec = t.title.clone();
            }
            hub.name_task(&id);
        }
        hub.pr_followed = crate::prwatch::load(&hub.cfg.paths.home);
        hub.queued = queue_state::load(&hub.cfg.paths.home);
        hub.limits = limit_state::load(&hub.cfg.paths.home);
        hub.allowed = allowed_state::load(&hub.cfg.paths.home);
        hub.snoozed = snooze::load(&hub.cfg.paths.home);
        hub.follows = follow::load(&hub.cfg.paths.home);
        hub.archived = archive_state::load(&hub.cfg.paths.home);
        hub.foremen_named();
        hub.calendar = calendar_state::load(&hub.cfg.paths.home);
        hub.connections = connections::load(&hub.cfg.paths.home);
        hub.placed = crate::workers::load_placed(&hub.cfg.paths.home);
        for t in hub.tasks.values_mut() {
            t.worker = hub.placed.get(&t.id).map(|at| at.worker.clone());
        }
        let keep: HashMap<String, (bool, Millis)> = hub.tasks.values().map(|t| (t.id.clone(), (t.state.finished(), t.updated_ms))).collect();
        crate::workers::sweep_kept(&hub.cfg.paths.home, now_ms(), |id| keep.get(id).copied());
        if crate::workers::is_worker(&hub.cfg.paths.home) {
            crate::guard::watch(hub.tx.clone());
        }
        let fleet = crate::workers::start(hub.cfg.paths.home.clone(), hub.tx.clone());
        for (task, at) in hub.placed.clone() {
            let _ = fleet.send(crate::workers::Cmd::Watch { task, at });
        }
        hub.fleet = Some(fleet);
        Ok(hub)
    }

    pub async fn run(mut self, mut rx: mpsc::UnboundedReceiver<HubMsg>) {
        self.want_own();
        self.support_load();
        self.support_listen();
        self.calendar_follow();
        crate::support::tailnet(&self.cfg.paths.home);
        let (tx, home) = (self.tx.clone(), self.cfg.paths.home.clone());
        tokio::spawn(async move {
            loop {
                if tx.send(HubMsg::Account(read_account(&home).await)).is_err() {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_secs(1800)).await;
            }
        });
        let mut tick = tokio::time::interval(self.cfg.tick);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                msg = rx.recv() => match msg {
                    None | Some(HubMsg::Stop) => break,
                    Some(msg) => {
                        if self.handle(msg) {
                            break;
                        }
                    }
                },
                _ = tick.tick() => self.tick(),
            }
            if self.restart_due() {
                break;
            }
        }
        let due = self.restart_due();
        match self.restart.take().filter(|_| due) {
            Some(r) => {
                if let Err((r, e)) = self.hand_off(r, &mut rx).await {
                    // the new daemon never started: nothing was let go of, so carry on as we were.
                    for (client, id) in std::iter::once((r.client, r.id)).chain(r.also.iter().copied()) {
                        self.respond(client, id, Err(RpcError::new(ErrorCode::Internal, format!("couldn't restart: {e}"))));
                    }
                    Box::pin(self.run(rx)).await;
                    return;
                }
                self.stop_jobs();
            }
            None => {
                self.stop_jobs();
                self.shutdown().await;
            }
        }
    }

    fn stop_jobs(&mut self) {
        self.tries.clear();
        if let Some(job) = self.land_job.take() {
            job.abort();
        }
        for job in self.proof_jobs.drain().flat_map(|(_, jobs)| jobs) {
            job.abort();
        }
    }

    fn restart_due(&self) -> bool {
        let Some(r) = &self.restart else { return false };
        now_ms() >= r.deadline || !self.sessions.values().any(|l| l.agent.as_ref().is_some_and(|a| !a.can_hand_over()) && l.state.mid_turn())
    }

    /// start the new daemon, then give it every terminal and every idle agent,
    /// still running. agents mid-turn (only when the wait ran out) are cut
    /// short, as a crash would; their conversations pick up again.
    async fn hand_off(&mut self, r: Restart, rx: &mut mpsc::UnboundedReceiver<HubMsg>) -> Result<(), (Restart, String)> {
        use std::os::fd::{AsRawFd, OwnedFd};
        use std::os::unix::process::CommandExt;
        let (ours, theirs) = match std::os::unix::net::UnixStream::pair() {
            Ok(p) => p,
            Err(e) => return Err((r, e.to_string())),
        };
        // the new daemon gets its end; nothing else does.
        unsafe { libc::fcntl(theirs.as_raw_fd(), libc::F_SETFD, 0) };
        let mut cmd = std::process::Command::new(&r.bin);
        cmd.env(crate::handoff::ENV, theirs.as_raw_fd().to_string()).env("TESSEL_HOME", &self.cfg.paths.home).stdin(std::process::Stdio::null());
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let why = format!("running {}: {e}", r.bin.display());
                return Err((r, why));
            }
        };
        drop(theirs);
        let pid = child.id();

        let mut manifest = crate::handoff::Manifest { next_term: self.next_term, ..Default::default() };
        let mut fds: Vec<OwnedFd> = Vec::new();
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        for (id, handle) in std::mem::take(&mut self.terms) {
            let by_person = handle.by_person;
            let (tx, rx) = std::sync::mpsc::channel();
            handle.send(crate::term::Cmd::Handoff(tx));
            match tokio::task::spawn_blocking(move || rx.recv_timeout(Duration::from_secs(5))).await {
                Ok(Ok(t)) => {
                    manifest.terms.push(crate::handoff::Term { info: t.info, pid: t.pid, screen: b64(&t.screen), by_person });
                    fds.push(t.master);
                }
                _ => eprintln!("tesseld: terminal {id} didn't let go; it stops with this daemon"),
            }
            drop(handle);
        }
        let mut cut_short = 0;
        let mut released = Vec::new();
        let ids: Vec<SessionId> = self.sessions.keys().copied().collect();
        for s in ids {
            let sealed = self.is_sealed(s);
            let Some(live) = self.sessions.get_mut(&s) else { continue };
            let Some(agent) = live.agent.take() else { continue };
            if sealed || (live.state.mid_turn() && !agent.can_hand_over()) {
                agent.kill();
                cut_short += u32::from(live.state.mid_turn());
                continue;
            }
            let generation = live.generation;
            match agent.release().await {
                Some(a) => released.push((s, generation, a)),
                None => agent.kill(),
            }
        }
        let mut waiting: HashSet<(SessionId, u64)> = released.iter().map(|(s, g, _)| (*s, *g)).collect();
        let until = tokio::time::Instant::now() + Duration::from_secs(5);
        while !waiting.is_empty() {
            match tokio::time::timeout_at(until, rx.recv()).await {
                Ok(Some(HubMsg::Agent { session, generation, output })) => self.agent_output(session, generation, output),
                Ok(Some(HubMsg::AgentDrained { session, generation })) => {
                    waiting.remove(&(session, generation));
                }
                Ok(Some(_)) => {}
                _ => break,
            }
        }
        for (s, _, a) in released {
            let Some(live) = self.sessions.get(&s) else { continue };
            let state = serde_json::to_value(live.state.carry()).ok();
            manifest.agents.push(crate::handoff::Agent { session: s, pid: a.pid, unread: b64(&a.unread), cost_process: live.state.cost_process(), normalizer: a.carried, state, connections: self.connections_carry(s) });
            fds.extend([a.stdin, a.stdout, a.stderr]);
        }
        for live in self.sessions.values() {
            self.store.save(live.state.persisted(), live.state.open_items());
        }
        self.store.flush().await;
        // the lock, last: the new daemon holds it before this one lets go.
        if let Some(fd) = self.cfg.lock_fd {
            let dup = unsafe { libc::dup(fd) };
            if dup >= 0 {
                fds.push(unsafe { <OwnedFd as std::os::fd::FromRawFd>::from_raw_fd(dup) });
                manifest.lock = true;
            }
        }
        let (terminals, agents) = (manifest.terms.len() as u32, manifest.agents.len() as u32);
        let sent = tokio::task::spawn_blocking(move || crate::handoff::send(&ours, &manifest, &fds).map(|()| ours)).await;
        match sent {
            Ok(Ok(_sock)) => {
                self.cfg.handed_over.store(true, std::sync::atomic::Ordering::SeqCst);
                eprintln!("tesseld: handed {terminals} terminal(s) and {agents} agent(s) to pid {pid}")
            }
            Ok(Err(e)) => eprintln!("tesseld: handing over to pid {pid}: {e}"),
            Err(e) => eprintln!("tesseld: handing over to pid {pid}: {e}"),
        }
        for (client, id) in std::iter::once((r.client, r.id)).chain(r.also.iter().copied()) {
            self.respond(client, id, Ok(Response::Restarted { pid, terminals, agents, cut_short }));
        }
        // let the answer reach whoever asked before the socket goes.
        tokio::time::sleep(Duration::from_millis(150)).await;
        Ok(())
    }

    /// carry on with what the previous daemon handed over.
    pub fn adopt(&mut self, m: crate::handoff::Manifest, fds: Vec<std::os::fd::OwnedFd>) {
        let mut fds = fds.into_iter();
        let unb64 = |s: &str| base64::engine::general_purpose::STANDARD.decode(s).unwrap_or_default();
        self.next_term = self.next_term.max(m.next_term);
        for t in m.terms {
            let Some(master) = fds.next() else { break };
            let id = t.info.id;
            match crate::term::adopt(crate::term::Released { info: t.info, pid: t.pid, master, screen: unb64(&t.screen) }, self.tx.clone()) {
                Ok(mut handle) => {
                    handle.by_person = t.by_person;
                    if handle.mirror
                        && let Some(s) = handle.info.session
                    {
                        self.mirrors.insert(s, id);
                    }
                    self.terms.insert(id, handle);
                }
                Err(e) => eprintln!("tesseld: taking over terminal {id}: {e}"),
            }
        }
        for a in m.agents {
            let (Some(stdin), Some(stdout), Some(stderr)) = (fds.next(), fds.next(), fds.next()) else { break };
            let released = tessel_agent::backend::Released { pid: a.pid, stdin, stdout, stderr, unread: unb64(&a.unread), carried: a.normalizer };
            let carried = a.state.and_then(|v| serde_json::from_value::<crate::reducer::Carried>(v).ok());
            match self.backend.adopt(released, Some(self.cfg.paths.raw_log(&a.session))) {
                Ok(spawned) if self.sessions.contains_key(&a.session) => {
                    self.wire_agent(a.session, spawned);
                    if self.sessions.get(&a.session).is_some_and(|l| l.state.visual) {
                        self.prefixed.insert(a.session);
                    }
                    self.connections_carried(a.session, a.connections);
                    let _ = self.apply(a.session, Input::Adopted { cost_process: a.cost_process, carried });
                    self.watch_runs(a.session);
                }
                Ok(spawned) => spawned.agent.kill(),
                Err(e) => {
                    eprintln!("tesseld: taking over the agent of {}: {e}", a.session);
                    unsafe { libc::kill(-(a.pid as i32), libc::SIGTERM) };
                }
            }
        }
        if !self.terms.is_empty() || !self.cfg.adopted.is_empty() {
            eprintln!("tesseld: carried on with {} terminal(s) and {} agent(s)", self.terms.len(), self.cfg.adopted.len());
        }
    }

    async fn shutdown(&mut self) {
        for live in self.sessions.values_mut() {
            if let Some(agent) = live.agent.take() {
                agent.kill();
            }
        }
        self.store.flush().await;
    }

    /// returns true when the daemon should stop.
    fn handle(&mut self, msg: HubMsg) -> bool {
        match msg {
            HubMsg::Connected { client, tx, peer } => {
                let (who, chat) = (self.who_is(peer), self.chat_of(peer));
                if who == crate::peer::Who::Unknown {
                    eprintln!("tesseld: can't tell who process {} is, so it can't change what only a person can", peer.unwrap_or(0));
                }
                self.clients.insert(client, Client { tx, ready: false, summary: false, detail: Vec::new(), lagged: false, stale: false, dead: false, window: None, agent: false, who, chat, person: false, drafts_seen: HashMap::new(), ui_kinds: None, hosts_pages: false });
            }
            HubMsg::Disconnected { client } => {
                let mine: Vec<SessionId> = self.asks.iter().filter(|(_, (c, _))| *c == client).map(|((s, _), _)| *s).collect();
                for s in mine {
                    self.let_go_of_asks(s, Some(client), "the agent went away before it was answered");
                }
                let gone = self.clients.remove(&client);
                // pages nobody watches any more stop sending frames.
                let unwatched: Vec<SessionId> = self
                    .browser_watch
                    .iter_mut()
                    .filter_map(|(s, w)| (w.remove(&client) && w.is_empty()).then_some(*s))
                    .collect();
                for s in unwatched {
                    let b = self.browser.clone();
                    tokio::spawn(async move {
                        let _ = b.act(s, tessel_proto::BrowserAct::Watch { on: false }, false, "about:blank").await;
                    });
                }
                for t in self.terms.values_mut() {
                    t.attached.remove(&client);
                }
                // a window that goes away answers nothing more: its callers hear so now.
                if gone.as_ref().is_some_and(|c| c.window.is_some()) {
                    let stranded: Vec<u64> = self.ui_calls.iter().filter(|(_, c)| c.window == client).map(|(k, _)| *k).collect();
                    for call in stranded {
                        if let Some(c) = self.ui_calls.remove(&call) {
                            self.respond(c.client, c.id, Err(RpcError::new(ErrorCode::NotFound, "the window closed before it answered")));
                        }
                    }
                }
                if gone.is_some_and(|c| c.ui_kinds.is_some()) {
                    self.tell_windows_if_watched();
                }
            }
            HubMsg::Request { client, id, req } => {
                let stop = matches!(req, Request::Shutdown) && self.may(client, &req).is_ok();
                if let Some(result) = self.request(client, id, req) {
                    self.respond(client, id, result);
                }
                return stop && self.clients.get(&client).is_some_and(|c| c.ready);
            }
            HubMsg::Agent { session, generation, output } => self.agent_output(session, generation, output),
            HubMsg::AgentDrained { .. } => {}
            HubMsg::SealLost(why) => self.seal_lost(why),
            HubMsg::RecheckMcp { session, generation } => {
                if let Some(live) = self.sessions.get(&session).filter(|l| l.generation == generation)
                    && let Some(agent) = &live.agent
                    && live.state.summary(now_ms()).mcp.iter().any(|m| m.status == "pending")
                {
                    agent.mcp_status();
                }
            }
            HubMsg::Reply { client, id, result } => self.respond(client, id, result),
            HubMsg::Recover => self.recover_tasks(),
            HubMsg::RunAdvance { run } => self.advance_run(run),
            HubMsg::Freshened { task, session, fresh } => self.freshened(task, session, fresh),
            HubMsg::Shared { task, at } => self.shared(&task, at),
            HubMsg::ChecksAsk { ask, answers } => self.checks_ask(ask, answers),
            HubMsg::Trying { session, trying } => {
                self.tries.insert(session, trying);
            }
            HubMsg::Tried { session, tree, text, over, good } => self.tried(session, &tree, text, over, good),
            HubMsg::Footprint { task, changes } => self.footprint(&task, changes),
            HubMsg::ChecksOver { id } => self.checks_over(&id),
            HubMsg::LandStep { task, step } => self.land_step(task, step),
            HubMsg::Landed { task, result } => self.task_landed(task, result),
            HubMsg::AlsoLanded { task, repo, pr } => {
                if let Some(a) = self.tasks.get_mut(&task).and_then(|t| t.also.iter_mut().find(|a| a.repo == repo)) {
                    a.pr = Some(pr);
                }
                self.task_saved(&task);
            }
            HubMsg::Ci { task, result, why } => self.task_ci(task, result, why),
            HubMsg::GoalOpened { goal, said, result } => self.goal_opened(&goal, said, result),
            HubMsg::Followed { session, url, result } => self.followed(session, url, result),
            HubMsg::PrFound { session, url } => self.follow_pr(session, url),
            HubMsg::Fleet(heard) => self.fleet_heard(heard),
            HubMsg::Guarded { text } => self.guarded(&text),
            HubMsg::PrPicked { client, id, cmd_id, session, queue, result } => {
                let result = result.and_then(|(ids, text)| self.pr_feedback_picked(cmd_id, session, ids, text, queue));
                self.respond(client, id, result);
            }
            HubMsg::PrFeedback { task, result } => self.pr_feedback(task, result),
            HubMsg::TaskNamed { id, was, title } => {
                if self.tasks.get(&id).is_some_and(|t| t.title == was) {
                    self.tasks.get_mut(&id).unwrap().title = title;
                    self.task_saved(&id);
                }
            }
            HubMsg::Learned { goal, result } => self.learned(&goal, result),
            HubMsg::TaskNote { task, text } => {
                self.note(&task, "tessel", text);
                self.task_saved(&task);
            }
            HubMsg::DesignAdded { client, id, result } => {
                let result = result.map(|slug| self.designs(Some(slug))).map_err(|e| RpcError::new(ErrorCode::Invalid, e));
                self.respond(client, id, result);
            }
            HubMsg::DesignPut { client, id, result } => {
                let result = result.map(|()| self.designs(None)).map_err(|e| RpcError::new(ErrorCode::Invalid, e));
                self.respond(client, id, result);
            }
            HubMsg::Brought { name, result } => self.brought(name, result),
            HubMsg::RepoMade { client, id, name, result } => self.repo_made(client, id, name, result),
            HubMsg::Early { task, result } => self.early_read(task, result),
            HubMsg::Reviewed { task, round, result } => self.task_reviewed(task, round, result),
            HubMsg::OutcomeChecked { task, result } => self.outcome_checked(task, result),
            HubMsg::Swatch { task, index, result } => self.swatch_shot(task, index, result),
            HubMsg::Issue { repo, result, ready, reply } => self.issue_fetched(repo, result, ready, reply),
            HubMsg::Account(account) => {
                if account != self.account {
                    self.account = account;
                    self.tell_everyone(Event::Usage { windows: self.usage.clone(), account: self.account.clone() });
                }
            }
            HubMsg::Mention { repo, mention, thread } => self.mentioned(repo, *mention, *thread),
            HubMsg::SlackHeard(heard) => self.slack_heard(*heard),
            HubMsg::Calendar(heard) => self.calendar_heard(*heard),
            HubMsg::Connection(heard) => self.connection_heard(*heard),
            HubMsg::ConnectionSigned { client, req, id, link, result } => self.connection_signed(client, req, &id, link, result),
            HubMsg::ConnectionUsed(used) => self.connection_used(*used),
            HubMsg::Happened(happened) => self.event_happened(*happened),
            HubMsg::Overheard { key, heard } => self.overheard(key, *heard),
            HubMsg::Glanced { session, generation, request, kind } => self.glanced(session, generation, request, kind),
            HubMsg::ApprovalPut { session, request, channel, ts } => self.approval_put(session, request, channel, ts),
            HubMsg::SupportRead { ask, asker, thread, brought, api } => self.support_read(*ask, asker, thread, *brought, api),
            HubMsg::SlackSent { client, id, session, ask, api, result } => self.slack_sent(client, id, session, ask.map(|a| *a), api, result),
            HubMsg::Issues { repo, issues } => {
                for i in issues {
                    let _ = self.task_from(repo.clone(), i, true);
                }
            }
            HubMsg::CheckedUp { repo, proof, failures, reply } => {
                self.meter_job(&repo, &proof.tokens);
                self.checked_up(repo, *proof, failures, reply)
            }
            HubMsg::SlackRead { repo, result, ready, reply } => self.slack_read_done(repo, result, ready, reply),
            HubMsg::Seen { key, workflow, cwd, files } => self.files_seen(key, workflow, cwd, files),
            HubMsg::Labeled { workflow, cwd, trigger, issues } => self.labeled(workflow, cwd, trigger, issues),
            HubMsg::Walked { task, walked } => self.walked(task, *walked),
            HubMsg::Page { session, said, answer } => {
                let _ = answer.send(self.page_asked(session, said));
            }
            HubMsg::Linked { wants, routes } => self.linked(wants, routes),
            HubMsg::TweakUp { task, result } => self.tweak_up(&task, result),
            HubMsg::PageUp { session } => self.page_up(session),
            HubMsg::AppFound { asked, found } => self.app_found(asked, found),
            HubMsg::ProofIdle { session } => {
                self.proving.remove(&session);
            }
            HubMsg::Proof { session, proof } if self.proof_floor.get(&session).is_some_and(|floor| proof.started_ms < *floor) => {}
            HubMsg::Proof { session, proof } => {
                if proof.verdict.done() {
                    self.proving.remove(&session);
                    self.meter_session(session, &proof.tokens, true);
                    if let Some(live) = self.sessions.get(&session) {
                        let repo = live.state.meta.worktree.as_ref().map_or_else(|| live.state.meta.cwd.clone(), |w| w.repo.clone());
                        let before = live.state.proof.as_ref().filter(|p| p.verdict.done());
                        let mut book = crate::grades::load(&self.cfg.paths.home);
                        crate::grades::proved(&mut book, &repo, before, &proof);
                        crate::grades::save(&self.cfg.paths.home, &book);
                    }
                    self.task_proved(session, &proof);
                }
                if let Ok(body) = serde_json::to_string(&proof) {
                    self.store.save_proof(session, body);
                }
                if let Some(live) = self.sessions.get_mut(&session) {
                    live.state.proof = Some(*proof);
                    self.publish_summary(session, now_ms());
                }
            }
            HubMsg::Named { session, was, goal } => {
                if self.sessions.get(&session).is_some_and(|l| l.state.meta.goal == was) {
                    let _ = self.apply(session, Input::SetGoal { goal });
                }
            }
            HubMsg::RunResume { run } => self.start_step(run),
            HubMsg::Choices { client, id, keep, result } => {
                if let (Some(key), Ok(c)) = (keep, &result) {
                    self.choices_kept.insert(key, (now_ms(), c.clone()));
                }
                self.respond(client, id, result.map(|choices| Response::Choices { choices }).map_err(|e| RpcError::new(ErrorCode::Conflict, e)));
            }
            HubMsg::WorkKept { session, kept, removed } => {
                if let Some(d) = self.deleted.get_mut(&session) {
                    d.row.kept = kept;
                    d.row.workspace_removed = removed;
                    self.store.mark_deleted(session, d.row.clone());
                }
            }
            HubMsg::Restored { client, id, session, result } => {
                let result = result.map_err(|e| RpcError::new(ErrorCode::Conflict, format!("couldn't bring it back: {e}"))).map(|(p, items, setup)| {
                    let now = now_ms();
                    if let Some(d) = self.deleted.remove(&session)
                        && let (Some(wt), Some(_)) = (d.meta.worktree, d.row.kept)
                    {
                        let sid = session.to_string();
                        tokio::spawn(async move { worktree::forget_work(&wt.repo, &sid).await });
                    }
                    self.store.undelete(session);
                    let mut state = SessionState::restore(p, items);
                    let fx = state.apply(Input::Recovered, now);
                    if !fx.upserts.is_empty() || fx.summary_changed {
                        self.store.save(state.persisted(), fx.upserts);
                    }
                    let cwd = state.meta.cwd.clone();
                    self.sessions.insert(session, Live { state, agent: None, generation: 0, last_summary: None, interrupt_deadline: None, restart_when_idle: false, fork_from: None });
                    self.publish_summary(session, now);
                    if let Some(cmd) = setup {
                        match self.open_term(Some(session), cwd, vec![cmd], 120, 32, false) {
                            Ok(info) => drop(self.setups.insert(info.id, session)),
                            Err(e) => self.say_in(session, &format!("The setup script couldn't start: {}", e.message)),
                        }
                    }
                    Response::Session { summary: self.stamp(self.sessions[&session].state.summary(now)) }
                });
                self.respond(client, id, result);
            }
            HubMsg::WorktreeReady { client, id, mut create, result, setup } => {
                let task = create.task.clone();
                if task.as_ref().and_then(|t| self.tasks.get(t)).is_some_and(|t| tessel_proto::task::hands_on(&t.spec)) {
                    create.prompt = None;
                }
                let held = (task.is_some() && setup.is_some()).then(|| (create.cmd_id, create.prompt.take().unwrap_or_default(), std::mem::take(&mut create.attachments)));
                let result = result.and_then(|made| {
                    // a fork's worktree is of the parent's repository, whichever folder it was made from.
                    let repo = create.fork.as_ref().and_then(|f| f.repo.clone()).unwrap_or(made.repo);
                    let wt = WorktreeInfo { repo, branch: made.branch };
                    self.create_session(*create, made.path, Some(wt))
                });
                if let Some(task) = &task {
                    self.task_started(task, &result);
                }
                let shut = match &result {
                    Ok(Response::Session { summary }) => self.chat_shut(summary.id).map(|why| (summary.id, why)),
                    _ => None,
                };
                if let Some((session, why)) = &shut {
                    self.hold_shut(*session, why);
                }
                // the new workspace's setup runs where you can watch it: a terminal of its own.
                if let (Ok(Response::Session { summary }), Some(cmd)) = (&result, setup.filter(|_| shut.is_none())) {
                    let (session, cwd) = (summary.id, summary.cwd.clone());
                    match self.open_term(Some(session), cwd, vec![cmd], 120, 32, false) {
                        Ok(info) => {
                            if let (Some(task), Some((cmd_id, prompt, attachments))) = (task.clone(), held) {
                                self.after_setup.insert(info.id, (task, session, cmd_id, prompt, attachments));
                            } else {
                                self.setups.insert(info.id, session);
                            }
                        }
                        Err(e) => {
                            eprintln!("tesseld: couldn't start the setup script: {}", e.message);
                            if let (Some(task), Some(_)) = (task.as_deref(), held) {
                                self.hold(task, tessel_proto::task::FailureClass::EnvBlocked, format!("its setup script couldn't start: {}", e.message));
                            } else {
                                self.say_in(session, &format!("The setup script couldn't start: {}", e.message));
                            }
                        }
                    }
                }
                self.respond(client, id, result);
            }
            HubMsg::Browser(ev) => match &ev {
                // frames only to those watching that page.
                Event::BrowserFrame { session, .. } => {
                    let to: Vec<ClientId> = self.browser_watch.get(session).map(|w| w.iter().copied().collect()).unwrap_or_default();
                    for c in to {
                        self.send(c, Envelope::Ev { ev: ev.clone() });
                    }
                }
                _ => self.tell_everyone(ev),
            },
            HubMsg::TermInput { client, payload } => {
                // a mirror shows only what its commands print: keys typed at it go nowhere.
                if self.support_asks(client).is_none()
                    && let Some((term, bytes)) = tessel_proto::term::decode(&payload)
                    && self.chats_may(client, &Request::TermInput { term, text: String::new() }).is_ok()
                    && self.hands_may(client, &Request::TermInput { term, text: String::new() }).is_ok()
                {
                    self.typed_in(client, term);
                    if let Some(t) = self.terms.get(&term)
                        && (!t.mirror || t.feeders.contains(&client))
                    {
                        t.send(crate::term::Cmd::Input(bytes.to_vec()));
                    }
                }
            }
            HubMsg::TermOutput { term, bytes } => {
                let to: Vec<ClientId> = self.terms.get(&term).map(|t| t.attached.iter().copied().collect()).unwrap_or_default();
                for c in to {
                    self.send(c, Out::Term(term, bytes.clone()));
                }
            }
            HubMsg::TermChanged { term, title, cwd } => {
                if let Some(t) = self.terms.get_mut(&term) {
                    t.info.title = title;
                    if let Some(cwd) = cwd {
                        t.info.cwd = cwd;
                    }
                    let info = t.info.clone();
                    self.tell_everyone(Event::TermUpdated { info });
                }
            }
            HubMsg::TermExited { term, code } => {
                self.run_term_exited(term, code);
                if let Some((task, session, cmd_id, prompt, attachments)) = self.after_setup.remove(&term) {
                    self.setup_finished(&task, session, code, cmd_id, prompt, attachments);
                }
                if let Some(session) = self.setups.remove(&term)
                    && code != 0
                    && self.terms.get(&term).is_some_and(|t| !t.closing)
                {
                    self.say_in(session, &format!("The setup script failed (exit {code}). Its terminal has what it said."));
                }
                if let Some(t) = self.terms.get_mut(&term) {
                    t.info.exited = Some(code);
                    if t.closing || !t.info.keep_open {
                        self.forget_term(term);
                    } else {
                        let info = t.info.clone();
                        self.tell_everyone(Event::TermUpdated { info });
                    }
                }
            }
            HubMsg::TermDump { term, client, id, bytes } => match self.terms.get_mut(&term) {
                Some(t) if self.clients.contains_key(&client) => {
                    t.attached.insert(client);
                    let info = t.info.clone();
                    self.respond(client, id, Ok(Response::Term { info }));
                    self.send(client, Out::Term(term, bytes));
                }
                Some(_) => {}
                None => self.respond(client, id, Err(no_term(term))),
            },
            HubMsg::Stop => {
                for t in self.terms.values() {
                    t.send(crate::term::Cmd::Quit);
                }
                return true;
            }
        }
        self.clients.retain(|_, c| !c.dead);
        false
    }

    // ---- requests ------------------------------------------------------

    /// `None` means the answer will come later (a worktree is being made).
    fn request(&mut self, client: ClientId, id: u64, req: Request) -> Option<Result<Response, RpcError>> {
        let ready = self.clients.get(&client).is_some_and(|c| c.ready);
        if !ready && !matches!(req, Request::Hello { .. }) {
            return Some(Err(RpcError::new(ErrorCode::NotReady, "say hello first")));
        }
        if let Err(e) = self.may(client, &req) {
            return Some(Err(e));
        }
        if self.clients.get(&client).is_some_and(|c| c.window.is_some()) && acted(&req) {
            self.acted_ms = now_ms();
        }
        Some(match req {
            Request::Hello { proto_major, proto_minor, client: name, .. } => {
                if !compatible(proto_major) {
                    Err(RpcError::new(
                        ErrorCode::VersionMismatch,
                        format!(
                            "this daemon speaks protocol {PROTO_MAJOR}.{PROTO_MINOR}; the client speaks {proto_major}.{proto_minor}. \
                             restart the daemon (or update the client) so they match."
                        ),
                    ))
                } else {
                    if let Some(c) = self.clients.get_mut(&client) {
                        c.ready = true;
                        c.agent = name.ends_with("-mcp") || name.ends_with("-agent");
                        c.person = c.who.is_person(&name);
                    }
                    Ok(Response::Welcome {
                        proto_major: PROTO_MAJOR,
                        proto_minor: PROTO_MINOR,
                        build: self.cfg.build.clone(),
                        daemon_pid: std::process::id(),
                        capabilities: ["worktrees", "replay-user", "handoff", "carry-turns", "task-events", "task-machine", "task-recovery", "watchdog", "failure-classes", "start-from"].map(String::from).to_vec(),
                        min_client_minor: tessel_proto::MIN_CLIENT_MINOR,
                    })
                }
            }
            Request::SessionList => Ok(Response::Sessions { sessions: self.summaries_for(client) }),
            Request::SessionCreate { cmd_id, cwd, worktree, goal, prompt, model, parent, attachments } => {
                if let Some(prev) = self.done.get(&cmd_id) {
                    return Some(Ok(prev.clone()));
                }
                // `~` is this machine's home: the window may be on another.
                let cwd = if cwd.starts_with('~') { crate::projects::expand(&cwd).to_string_lossy().into_owned() } else { cwd };
                if !Path::new(&cwd).is_dir() {
                    return Some(Err(RpcError::new(ErrorCode::Invalid, format!("{cwd} is not a directory"))));
                }
                if let Some(p) = parent
                    && !self.sessions.contains_key(&p)
                {
                    return Some(Err(RpcError::new(ErrorCode::NotFound, format!("parent session {p} does not exist"))));
                }
                // refused before anything is made, as a message would be.
                if let Some(bad) = attachments.iter().find(|a| !a.is_supported()) {
                    return Some(Err(RpcError::new(ErrorCode::Invalid, format!("{} can't be attached. pictures and PDFs can; for anything else, mention its path", bad.name))));
                }
                let team = match self.child_team(parent, &cwd) {
                    Ok(t) => t,
                    Err(e) => return Some(Err(e)),
                };
                if (prompt.is_some() || !attachments.is_empty() || worktree.is_some())
                    && let Some(why) = self.shut_at(&cwd)
                {
                    return Some(Err(RpcError::new(ErrorCode::Conflict, why)));
                }
                let create = Create { cmd_id, cwd: cwd.clone(), goal, prompt, attachments, model, parent, fork: None, task: None, linked: Vec::new(), team };
                match worktree {
                    None => self.create_session(create, cwd, None),
                    Some(spec) => {
                        self.make_worktree(client, id, create, spec);
                        return None;
                    }
                }
            }
            Request::SessionSend { cmd_id, session, text, attachments, queue } => {
                if self.done.contains_key(&cmd_id) {
                    return Some(Ok(Response::Ack));
                }
                let before = self.last_item(session);
                if queue && !self.answers_as_support(session) && (self.held_at_limit(session) || self.sessions.get(&session).is_some_and(|l| l.state.turn_open())) {
                    self.enqueue(session, text, attachments);
                    self.remember(cmd_id, Response::Ack);
                    return Some(Ok(Response::Ack));
                }
                let (typed, files) = (text.clone(), attachments.len());
                let r = self.send_user(session, cmd_id, text, attachments);
                if r.is_ok() {
                    self.remember(cmd_id, Response::Ack);
                    self.said_from_tessel(client, session, before, &typed, files);
                }
                r.map(|_| Response::Ack)
            }
            // with an agent running, ask it and let its answer change what we
            // show: it knows the model's real name and may refuse. without
            // one, remember the choice for when the next one starts.
            Request::SessionSetModel { session, model, .. } => match self.sessions.get(&session) {
                None => Err(not_found(session)),
                Some(_) if model.trim().is_empty() => Err(RpcError::new(ErrorCode::Invalid, "no model given")),
                Some(live) => match &live.agent {
                    Some(agent) => {
                        agent.set_model(&model);
                        Ok(Response::Ack)
                    }
                    None => self.apply(session, Input::SetModel { model }).map(|_| Response::Ack),
                },
            },
            Request::SessionSetEffort { session, effort, .. } => match self.sessions.get(&session) {
                None => Err(not_found(session)),
                Some(_) if effort.as_deref().is_some_and(|e| !tessel_proto::EFFORTS.contains(&e)) => {
                    Err(RpcError::new(ErrorCode::Invalid, format!("effort is one of {}", tessel_proto::EFFORTS.join(", "))))
                }
                Some(live) => {
                    // a running agent changes now; either way it's kept for the next start.
                    if let Some(agent) = &live.agent {
                        agent.apply_settings(&serde_json::json!({"effortLevel": effort}));
                    }
                    self.apply(session, Input::SetEffort { effort }).map(|_| Response::Ack)
                }
            },
            Request::SessionSetFast { session, fast, .. } => match self.sessions.get(&session) {
                None => Err(not_found(session)),
                Some(live) => {
                    if let Some(agent) = &live.agent {
                        agent.apply_settings(&serde_json::json!({"fastMode": fast}));
                    }
                    self.apply(session, Input::SetFast { fast }).map(|_| Response::Ack)
                }
            },
            Request::SessionSetMode { session, mode, .. } => match self.sessions.get(&session) {
                None => Err(not_found(session)),
                Some(_) if mode.trim().is_empty() => Err(RpcError::new(ErrorCode::Invalid, "no mode given")),
                Some(live) => match &live.agent {
                    Some(agent) => {
                        agent.set_mode(&mode);
                        Ok(Response::Ack)
                    }
                    None => self.apply(session, Input::SetMode { mode }).map(|_| Response::Ack),
                },
            },
            Request::SessionInterrupt { session, .. } => match self.sessions.get_mut(&session) {
                None => Err(not_found(session)),
                Some(live) => {
                    if let Some(agent) = &live.agent
                        && live.state.turn_open()
                    {
                        agent.interrupt();
                        live.interrupt_deadline = Some(now_ms() + self.cfg.interrupt_grace.as_millis() as Millis);
                    }
                    self.dont_carry_on(session);
                    Ok(Response::Ack)
                }
            },
            Request::SessionRefreshMcp { session } => match self.sessions.get(&session) {
                None => Err(not_found(session)),
                Some(live) => {
                    // with nothing running there is nobody to ask; what we last heard stands.
                    if let Some(agent) = &live.agent {
                        agent.mcp_status();
                    }
                    Ok(Response::Ack)
                }
            },
            // the agent learns its tools when it starts: a running one restarts once idle.
            Request::SessionSetVisual { session, visual } => self.relink(session, Input::SetVisual { visual }),
            Request::SessionLinkDir { session, path, .. } => {
                let path = path.trim().to_owned();
                if !self.sessions.contains_key(&session) {
                    Err(not_found(session))
                } else if !Path::new(&path).is_absolute() || !Path::new(&path).is_dir() {
                    Err(RpcError::new(ErrorCode::Invalid, format!("{path} is not a folder that exists (give its full path)")))
                } else {
                    self.relink(session, Input::LinkDir { path })
                }
            }
            Request::SessionUnlinkDir { session, path, .. } => self.relink(session, Input::UnlinkDir { path }),
            Request::ModelList => {
                let (models, tx) = (self.backend.models(), self.tx.clone());
                tokio::spawn(async move {
                    let result = models.await.map(|c| Response::Models { models: c.models, commands: c.commands }).map_err(|e| RpcError::new(ErrorCode::Internal, format!("{e:#}")));
                    let _ = tx.send(HubMsg::Reply { client, id, result });
                });
                return None;
            }
            Request::SessionSetGoal { session, goal, .. } => {
                self.apply(session, Input::SetGoal { goal }).map(|_| Response::Ack)
            }
            Request::SessionDelete { session, remove_worktree, .. } => match self.sessions.remove(&session) {
                None => Ok(Response::Ack),
                Some(live) => {
                    if let Some(agent) = &live.agent {
                        agent.kill();
                    }
                    self.unarchive(session);
                    self.run_chat_gone(session);
                    self.browser_watch.remove(&session);
                    self.pr_read.lock().unwrap().remove(&session);
                    self.unfollow(session);
                    let b = self.browser.clone();
                    tokio::spawn(async move { b.close(session).await });
                    let path = live.state.meta.cwd.clone();
                    let shared = self.sessions.values().any(|s| s.state.meta.cwd == path);
                    let ours = Path::new(&path).starts_with(&self.cfg.paths.workspaces);
                    let wt = live.state.meta.worktree.clone().filter(|_| remove_worktree && !shared && ours);
                    let archive_env = wt.as_ref().map(|w| crate::setup::env(&path, &w.repo, self.ports.of(&path)));
                    if wt.is_some() {
                        self.ports.release(&path);
                    }
                    let row = crate::store::DeletedRow { deleted_ms: now_ms(), workspace_removed: wt.is_some(), kept: None };
                    self.store.save(live.state.persisted(), Vec::new());
                    self.store.mark_deleted(session, row.clone());
                    self.deleted.insert(session, Deleted { meta: live.state.meta.clone(), row });
                    let tx = self.tx.clone();
                    tokio::spawn(async move {
                        if let (Some(wt), Some(env)) = (&wt, &archive_env) {
                            let kept = match worktree::keep_work(&path, &session.to_string()).await {
                                Ok(kept) => kept,
                                Err(e) => {
                                    eprintln!("tesseld: {path} stays, because its work couldn't be kept: {e}");
                                    let _ = tx.send(HubMsg::WorkKept { session, kept: None, removed: false });
                                    return;
                                }
                            };
                            let _ = tx.send(HubMsg::WorkKept { session, kept, removed: true });
                            let (ws, repo) = (std::path::PathBuf::from(&path), std::path::PathBuf::from(&wt.repo));
                            let scripts = {
                                let (ws, repo) = (ws.clone(), repo.clone());
                                tokio::task::spawn_blocking(move || crate::setup::load(&ws, &repo)).await.unwrap_or_default()
                            };
                            if let Some(cmd) = scripts.archive {
                                crate::setup::archive(&cmd, &ws, env).await;
                            }
                            if let Err(e) = worktree::remove(&wt.repo, &path).await {
                                eprintln!("tesseld: removing worktree {path}: {e}");
                            }
                        }
                    });
                    self.broadcast_summary_event(Event::SessionRemoved { session }, Some(session));
                    for c in self.clients.values_mut() {
                        c.detail.retain(|s| *s != session);
                    }
                    Ok(Response::Ack)
                }
            },
            Request::DeletedSessions => {
                let mut sessions: Vec<tessel_proto::DeletedSession> = self
                    .deleted
                    .values()
                    .filter(|d| self.hears(client, d.meta.id))
                    .map(|d| tessel_proto::DeletedSession {
                        id: d.meta.id,
                        goal: d.meta.goal.clone(),
                        cwd: d.meta.cwd.clone(),
                        worktree: d.meta.worktree.clone(),
                        created_ms: d.meta.created_ms,
                        deleted_ms: d.row.deleted_ms,
                        workspace_removed: d.row.workspace_removed,
                        kept_work: d.row.kept.is_some(),
                    })
                    .collect();
                sessions.sort_by_key(|s| std::cmp::Reverse(s.deleted_ms));
                Ok(Response::Deleted { sessions })
            }
            Request::SessionRestore { session } => {
                let Some(mut d) = self.deleted.get(&session).cloned() else { return Some(Err(not_found(session))) };
                if d.meta.worktree.is_some() && !Path::new(&d.meta.cwd).exists() {
                    let kept = self.deleted.values().filter(|o| o.meta.cwd == d.meta.cwd && o.row.workspace_removed).find_map(|o| o.row.kept.clone());
                    d.row.workspace_removed = true;
                    d.row.kept = d.row.kept.or(kept);
                }
                let store = self.store.clone();
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let result = async {
                        let mut setup = None;
                        if let (true, Some(wt)) = (d.row.workspace_removed, &d.meta.worktree) {
                            worktree::bring_back(&wt.repo, &d.meta.cwd, &wt.branch, d.row.kept.as_deref()).await?;
                            let (ws, repo) = (std::path::PathBuf::from(&d.meta.cwd), std::path::PathBuf::from(&wt.repo));
                            let scripts = {
                                let (ws, repo) = (ws.clone(), repo.clone());
                                tokio::task::spawn_blocking(move || crate::setup::load(&ws, &repo)).await.unwrap_or_default()
                            };
                            crate::setup::copy_files(&repo, &ws, &scripts.copy).await;
                            setup = scripts.setup;
                        }
                        let p = store.load_session(session).await.map_err(|e| e.to_string())?.ok_or("its record is gone")?;
                        let items = store.load_items(session).await.map_err(|e| e.to_string())?;
                        Ok::<_, String>((p, items, setup))
                    }
                    .await;
                    let _ = tx.send(HubMsg::Restored { client, id, session, result });
                });
                return None;
            }
            Request::Ask { session, form } => return self.ask_person(client, id, session, form),
            Request::ChatImage { session, path } => {
                let Some(live) = self.sessions.get(&session) else { return Some(Err(not_found(session))) };
                let picture = matches!(path.rsplit('.').next().map(str::to_ascii_lowercase).as_deref(), Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "tiff"));
                let mentioned = live.state.items().iter().any(|i| matches!(&i.body, tessel_proto::ItemBody::Text { text, .. } if text.contains(path.as_str())));
                if !picture || !mentioned {
                    return Some(Err(RpcError::new(ErrorCode::Invalid, "only a picture the agent showed in this chat")));
                }
                let full = if Path::new(&path).is_absolute() { std::path::PathBuf::from(&path) } else { Path::new(&live.state.meta.cwd).join(&path) };
                return self.later(client, id, async move {
                    use base64::Engine as _;
                    let meta = tokio::fs::metadata(&full).await.map_err(|e| format!("can't open {path}: {e}"))?;
                    if meta.len() > tessel_proto::MAX_BYTES {
                        return Err(format!("{path} is too big to show"));
                    }
                    let bytes = tokio::fs::read(&full).await.map_err(|e| format!("can't read {path}: {e}"))?;
                    let name = full.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    Ok(Response::Bytes { name, data: base64::engine::general_purpose::STANDARD.encode(bytes) })
                });
            }
            Request::AskAnswer { session, surface, answers } => self.ask_answered(client, session, surface, answers),
            Request::Workflows { cwd } => Ok(Response::Workflows { workflows: crate::workflow::load_all(&self.cfg.paths.home, cwd.as_deref().map(Path::new)) }),
            Request::WorkflowSave { name, yaml, .. } => crate::workflow::save(&self.cfg.paths.home, &name, &yaml)
                .map(|workflow| Response::WorkflowSaved { workflow })
                .map_err(|e| RpcError::new(ErrorCode::Invalid, format!("that isn't a workflow yet: {e}"))),
            Request::WorkflowOptions { workflow, input, picked, cwd, fresh } => return self.workflow_options(client, id, workflow, input, picked, cwd, fresh),
            Request::WorkflowRun { workflow, picked, cwd } => self.run_asked(client, workflow, picked, cwd),
            Request::SessionPurge { session } => {
                self.purge(session);
                Ok(Response::Ack)
            }
            Request::PermissionRespond { session, request_id, decision, .. } => match self.sessions.get(&session) {
                None => Err(not_found(session)),
                Some(live) => match (live.state.pending_request(&request_id).cloned(), live.agent.is_some()) {
                    // already answered (by another client, or by a resend).
                    (None, _) => Ok(Response::Ack),
                    (Some(_), false) => Err(RpcError::new(ErrorCode::Conflict, "the agent is no longer running")),
                    (Some(req), true) => {
                        self.connection_yes(session, &req, &decision);
                        self.landing_yes(session, &req, &decision);
                        if let Some(agent) = self.sessions.get(&session).and_then(|l| l.agent.as_ref()) {
                            agent.answer(&req, &decision);
                        }
                        self.answered_in_tessel(session, &request_id.0, matches!(decision, tessel_proto::PermissionDecision::Allow { .. }));
                        self.apply(session, Input::Answered { request_id, decision }).map(|_| Response::Ack)
                    }
                },
            },
            Request::PermissionAlways { session, request_id, rules, .. } => self.always_allow(client, session, request_id, rules),
            Request::AllowedList { repo } => Ok(self.list_allowed(repo.as_deref())),
            Request::AllowedRemove { id, .. } => self.remove_allowed(client, &id),
            Request::MarkSeen { session, seq } => self.apply(session, Input::MarkSeen { seq }).map(|_| Response::Ack),
            Request::Subscribe { summary, detail, tail } => {
                let now = now_ms();
                let snapshot = match detail {
                    None => None,
                    Some(s) => match self.sessions.get(&s) {
                        None => return Some(Err(not_found(s))),
                        Some(live) => Some({
                            let mut snap = live.state.snapshot(tail as usize, now);
                            snap.summary = self.stamp(snap.summary);
                            snap
                        }),
                    },
                };
                if let Some(c) = self.clients.get_mut(&client) {
                    c.summary = summary;
                    c.detail = detail.into_iter().collect();
                    c.lagged = false;
                    c.stale = false;
                }
                Ok(Response::Subscribed { sessions: summary.then(|| self.summaries_for(client)), detail: snapshot })
            }
            Request::Follow { sessions, tail } => {
                let now = now_ms();
                let before = self.clients.get(&client).map(|c| c.detail.clone()).unwrap_or_default();
                let (mut follow, mut snapshots, mut missing) = (Vec::new(), Vec::new(), Vec::new());
                for s in sessions {
                    if follow.contains(&s) {
                        continue;
                    }
                    match self.sessions.get(&s) {
                        None => missing.push(s),
                        Some(live) => {
                            if !before.contains(&s) {
                                let mut snap = live.state.snapshot(tail as usize, now);
                                snap.summary = self.stamp(snap.summary);
                                snapshots.push(snap);
                            }
                            follow.push(s);
                        }
                    }
                }
                if let Some(c) = self.clients.get_mut(&client) {
                    c.detail = follow;
                }
                Ok(Response::Followed { snapshots, missing })
            }
            Request::ItemsBefore { session, before, limit } => match self.sessions.get(&session) {
                None => Err(not_found(session)),
                Some(live) => {
                    let (items, has_more) = live.state.items_before(before, limit.min(2000) as usize);
                    Ok(Response::Items { items, has_more })
                }
            },
            // everything about the working directory runs off the main loop:
            // git and the disk can be slow, and one slow repository must not
            // stall every other session.
            Request::GitStatus { session } => {
                return self.in_workdir(client, id, session, |dir| async move { Ok(Response::Git { summary: workspace::git_status(&dir).await }) });
            }
            Request::GitDiff { session, path, at, index } => {
                return self.in_workdir(client, id, session, move |dir| async move {
                    let diff = match index {
                        Some(staged) => workspace::git_diff_index(&dir, &path, staged).await,
                        None => workspace::git_diff(&dir, &path, at.as_deref()).await,
                    };
                    diff.map(|diff| Response::Diff { diff })
                });
            }
            Request::SessionFork { cmd_id, session, workspace, before } => {
                if let Some(prev) = self.done.get(&cmd_id) {
                    return Some(Ok(prev.clone()));
                }
                let Some(parent) = self.sessions.get(&session) else { return Some(Err(not_found(session))) };
                let st = &parent.state;
                let Some(agent_id) = st.agent_session_id.clone() else {
                    return Some(Err(RpcError::new(ErrorCode::Conflict, "there's no conversation to fork yet: send it a message first")));
                };
                // from before one of your messages: the items before it, and the
                // agent's conversation cut where that message was added to it.
                let (items, at) = match &before {
                    None => (st.items().to_vec(), None),
                    Some(item) => {
                        let Some(ix) = st.items().iter().position(|i| &i.id == item) else { return Some(Err(not_found_item(item))) };
                        let tessel_proto::ItemBody::User { text, .. } = &st.items()[ix].body else {
                            return Some(Err(RpcError::new(ErrorCode::Invalid, format!("{item} isn't a message of yours"))));
                        };
                        let nth = st.items()[..ix].iter().filter(|i| matches!(&i.body, tessel_proto::ItemBody::User { text: t, .. } if t == text)).count();
                        match cut_before(&agent_id, &st.meta.cwd, item.as_str(), text, nth) {
                            Ok(at) => (st.items()[..ix].to_vec(), at),
                            Err(e) => return Some(Err(RpcError::new(ErrorCode::Conflict, e))),
                        }
                    }
                };
                let fork = Fork {
                    agent_id,
                    from_cwd: st.meta.cwd.clone(),
                    at,
                    items,
                    effort: st.effort.clone(),
                    fast: st.fast,
                    permission_mode: st.permission_mode.clone(),
                    repo: st.meta.worktree.as_ref().map(|w| w.repo.clone()),
                };
                let create = Create { cmd_id, cwd: st.meta.cwd.clone(), goal: Some(format!("{} (fork)", st.meta.goal)), prompt: None, attachments: Vec::new(), model: st.model.clone(), parent: None, fork: Some(fork), task: None, linked: st.meta.linked_dirs.clone(), team: st.meta.team.clone() };
                if workspace {
                    if let Some(why) = self.chat_shut(session) {
                        return Some(Err(RpcError::new(ErrorCode::Conflict, why)));
                    }
                    // a worktree branched from where this one is now: its commit, not the repo's default.
                    let spec = WorktreeSpec { base: Some("HEAD".into()), name: None, ..Default::default() };
                    self.make_worktree(client, id, create, spec);
                    return None;
                }
                let cwd = create.cwd.clone();
                let wt = self.sessions[&session].state.meta.worktree.clone();
                self.create_session(create, cwd, wt)
            }
            Request::FolderInfo { path } => {
                let path = if path.starts_with('~') { crate::projects::expand(&path).to_string_lossy().into_owned() } else { path };
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let git_root = worktree::repo_root(&path).await;
                    let _ = tx.send(HubMsg::Reply { client, id, result: Ok(Response::FolderInfo { git_root }) });
                });
                return None;
            }
            Request::FsIndex { session } => {
                return self.in_workdir(client, id, session, |dir| async move { workspace::index(&dir).await.map(|(paths, more)| Response::Paths { paths, more }) });
            }
            Request::FsSearch { session, text } => {
                return self.in_workdir(client, id, session, |dir| async move { workspace::search(&dir, &text).await.map(|(files, more)| Response::InFiles { text, files, more }) });
            }
            Request::FsBytes { session, path } => {
                return self.in_workdir(client, id, session, |dir| async move { workspace::bytes(&dir, &path).await.map(|(name, data)| Response::Bytes { name, data }) });
            }
            Request::FsPreview { session, path } => {
                return self.in_workdir(client, id, session, |dir| async move {
                    use base64::Engine as _;
                    let (mime, bytes, note) = workspace::preview(&dir, &path).await?;
                    Ok(Response::Preview { mime, data: base64::engine::general_purpose::STANDARD.encode(bytes), note })
                });
            }
            Request::DropFile { name, data } => {
                let home = self.cfg.paths.home.clone();
                return self.later(client, id, async move {
                    use base64::Engine as _;
                    let bytes = base64::engine::general_purpose::STANDARD.decode(data.as_bytes()).map_err(|e| format!("the file came garbled: {e}"))?;
                    // only its name, never a path that climbs out.
                    let name = std::path::Path::new(&name).file_name().map(|n| n.to_string_lossy().into_owned()).filter(|n| !n.is_empty() && n != "..").unwrap_or_else(|| "file".into());
                    let dir = home.join("drops").join(&uuid::Uuid::new_v4().simple().to_string()[..8]);
                    tokio::fs::create_dir_all(&dir).await.map_err(|e| format!("couldn't make a place for it: {e}"))?;
                    let path = dir.join(&name);
                    tokio::fs::write(&path, bytes).await.map_err(|e| format!("couldn't keep {name}: {e}"))?;
                    Ok(Response::Dropped { path: path.to_string_lossy().into_owned() })
                });
            }
            Request::ProjectMake { parent, how } => {
                let home = self.cfg.paths.home.clone();
                return self.later(client, id, async move {
                    tokio::task::spawn_blocking(move || crate::projects::make(&home, &parent, &how))
                        .await
                        .map_err(|e| e.to_string())?
                        .map(|(dir, prompt)| Response::ProjectMade { dir: dir.to_string_lossy().into_owned(), prompt })
                });
            }
            Request::Folders { path } => {
                return self.later(client, id, async move {
                    tokio::task::spawn_blocking(move || crate::projects::folders(&path)).await.map_err(|e| e.to_string())?.map(|(path, folders, repo)| Response::Folders { path, folders, repo })
                });
            }
            Request::Processes | Request::ProcessStop { .. } => {
                let known = self.known_procs();
                let memory = self.procs_seen.clone();
                return self.later(client, id, async move {
                    tokio::task::spawn_blocking(move || match req {
                        Request::ProcessStop { pid, force } => crate::procs::stop(&known, pid, force).map(|said| Response::Shipped { said, url: None }),
                        _ => {
                            let (procs, seen) = crate::procs::list(&known);
                            *memory.lock().unwrap() = seen;
                            Ok(Response::Processes { procs })
                        }
                    })
                    .await
                    .map_err(|e| e.to_string())?
                });
            }
            Request::GitLog { session, skip, limit } => {
                return self.in_workdir(client, id, session, move |dir| async move { workspace::git_log(&dir, skip, limit).await.map(|log| Response::GitLog { log }) });
            }
            Request::GitShow { session, sha } => {
                return self.in_workdir(client, id, session, |dir| async move { workspace::git_show(&dir, &sha).await.map(|files| Response::Changed { files }) });
            }
            Request::GitWorkTree { session } => {
                let undo = self.git_undo.clone();
                return self.in_workdir(client, id, session, move |dir| async move { Ok(Response::WorkTree { tree: tree_with_undo(&dir, &undo, session).await }) });
            }
            req @ (Request::GitStage { .. } | Request::GitUnstage { .. } | Request::GitStageLines { .. }) => {
                let undo = self.git_undo.clone();
                let (session, paths, what) = match &req {
                    Request::GitStage { session, paths } => (*session, paths.clone(), format!("Stage {}", names(paths))),
                    Request::GitUnstage { session, paths } => (*session, paths.clone(), format!("Unstage {}", names(paths))),
                    Request::GitStageLines { session, path, start, end, unstage, .. } => {
                        (*session, vec![path.clone()], format!("{} lines {start}–{end} of {}", if *unstage { "Unstage" } else { "Stage" }, short_name(path)))
                    }
                    _ => unreachable!(),
                };
                return self.in_workdir(client, id, session, move |dir| async move {
                    let before = workspace::index_entries(&dir, &paths).await;
                    match req {
                        Request::GitStage { paths, .. } => workspace::stage(&dir, &paths).await?,
                        Request::GitUnstage { paths, .. } => workspace::unstage(&dir, &paths).await?,
                        Request::GitStageLines { path, start, end, unstage, old, .. } => workspace::stage_lines(&dir, &path, start, end, unstage, old).await?,
                        _ => unreachable!(),
                    }
                    let after = workspace::index_entries(&dir, &paths).await;
                    if before != after {
                        undo.lock().unwrap().entry(session).or_default().push(GitUndo::Index { what, before, after });
                    }
                    Ok(Response::WorkTree { tree: tree_with_undo(&dir, &undo, session).await })
                });
            }
            Request::GitCommit { session, message } => {
                let undo = self.git_undo.clone();
                return self.in_workdir(client, id, session, move |dir| async move {
                    let sha = workspace::commit(&dir, &message).await?;
                    let subject = message.lines().next().unwrap_or("").chars().take(40).collect::<String>();
                    undo.lock().unwrap().entry(session).or_default().push(GitUndo::Commit { sha: sha.clone(), what: format!("Commit “{subject}”") });
                    Ok(Response::Committed { sha })
                });
            }
            Request::GitUndo { session } => {
                let undo = self.git_undo.clone();
                return self.in_workdir(client, id, session, move |dir| async move {
                    let Some(last) = undo.lock().unwrap().get_mut(&session).and_then(Vec::pop) else {
                        return Err(RpcError::new(ErrorCode::Conflict, "there's nothing tessel did here to take back"));
                    };
                    let result = match &last {
                        GitUndo::Index { before, after, .. } => {
                            let paths: Vec<String> = after.iter().map(|(p, _)| p.clone()).collect();
                            if workspace::index_entries(&dir, &paths).await != *after {
                                Err(RpcError::new(ErrorCode::Conflict, "those files were staged differently since; nothing was undone"))
                            } else {
                                workspace::restore_entries(&dir, before).await
                            }
                        }
                        GitUndo::Commit { sha, .. } => workspace::uncommit(&dir, sha).await,
                    };
                    result?;
                    Ok(Response::WorkTree { tree: tree_with_undo(&dir, &undo, session).await })
                });
            }
            Request::GitSuggestMessage { session } => {
                let backend = self.backend.clone();
                return self.in_workdir(client, id, session, move |dir| async move {
                    let diff = workspace::staged_diff(&dir).await?;
                    let prompt = format!(
                        "Write the commit message for this staged change. Reply with the message only: one line, imperative, \
lowercase after a conventional prefix (feat:, fix: or chore:), under 60 characters, no quotes, no trailing period.\n\n{diff}"
                    );
                    let message = backend.one_shot(prompt, "haiku").await.map_err(|e| RpcError::new(ErrorCode::Internal, format!("couldn't write a message: {e:#}")))?;
                    let message = message.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim().trim_matches(['"', '`', '\'']).to_owned();
                    Ok(Response::Suggested { message })
                });
            }
            Request::FsList { session, path } => {
                return self.in_workdir(client, id, session, |dir| async move { workspace::list(&dir, &path).await.map(|entries| Response::Dir { entries }) });
            }
            Request::FsRead { session, path } => {
                return self.in_workdir(client, id, session, |dir| async move { workspace::read(&dir, &path).await.map(|file| Response::File { file }) });
            }
            Request::FsWrite { session, path, content, .. } => {
                return self.in_workdir(client, id, session, |dir| async move { workspace::write(&dir, &path, &content).await.map(|()| Response::Ack) });
            }
            Request::PrFeedback { session } => return self.read_pr_feedback(client, id, session),
            Request::PrFeedbackSend { cmd_id, session, ids, text, queue } => return self.send_pr_feedback(client, id, cmd_id, session, ids, text, queue),
            Request::PrMergeWhenReady { session, on } => self.merge_when_ready(session, on),
            Request::PrStatus { session } => {
                let tx = self.tx.clone();
                return self.in_workdir(client, id, session, move |dir| async move {
                    let status = workspace::pr_status(&dir).await;
                    if let Some(pr) = status.pr.as_ref().filter(|p| p.state == "open") {
                        let _ = tx.send(HubMsg::PrFound { session, url: pr.url.clone() });
                    }
                    Ok(Response::Pr { status })
                });
            }
            Request::UiRegister { name } => {
                let seq = self.next_ui;
                self.next_ui += 1;
                if let Some(c) = self.clients.get_mut(&client) {
                    c.window = Some((name, seq));
                }
                let watched = self.clients.values().any(|c| c.ui_kinds.is_some());
                self.send(client, Envelope::Ev { ev: Event::UiWatched { watched } });
                Ok(Response::Ack)
            }
            Request::TermOpen { session, cwd, command, cols, rows, agent } => {
                // `~` is this machine's home: the one asking may be on another.
                let cwd = cwd.map(|c| if c.starts_with('~') { crate::projects::expand(&c).to_string_lossy().into_owned() } else { c });
                let session_cwd = session.and_then(|s| self.sessions.get(&s)).map(|l| l.state.meta.cwd.clone());
                if let Some(s) = session
                    && session_cwd.is_none()
                {
                    return Some(Err(not_found(s)));
                }
                let cwd = cwd.or(session_cwd).unwrap_or_else(|| std::env::var("HOME").unwrap_or_else(|_| "/".into()));
                let by_person = !agent && command.is_empty() && self.is_person(client);
                self.open_term(session, cwd, command, cols, rows, agent).map(|info| {
                    if let Some(t) = self.terms.get_mut(&info.id) {
                        t.by_person = by_person;
                    }
                    Response::Term { info }
                })
            }
            Request::Scripts { session } => {
                let Some(live) = self.sessions.get(&session) else { return Some(Err(not_found(session))) };
                let (cwd, root) = (live.state.meta.cwd.clone(), live.state.meta.worktree.as_ref().map(|w| w.repo.clone()));
                let port = self.ports.of(&cwd);
                let root = root.unwrap_or_else(|| cwd.clone());
                return self.in_workdir(client, id, session, move |dir| async move {
                    let scripts = tokio::task::spawn_blocking(move || crate::setup::load(&dir, std::path::Path::new(&root))).await.unwrap_or_default();
                    Ok(Response::Scripts { scripts, port })
                });
            }
            Request::Rewind { session, turn } => {
                let Some(live) = self.sessions.get(&session) else { return Some(Err(not_found(session))) };
                let started = match &turn {
                    None => None,
                    Some(id) => match live.state.item(id).map(|i| &i.body) {
                        Some(tessel_proto::ItemBody::Turn { started_ms, .. }) => Some(*started_ms),
                        _ => return Some(Err(RpcError::new(ErrorCode::NotFound, format!("{id} isn't a turn of this session")))),
                    },
                };
                return self.in_workdir(client, id, session, move |dir| async move {
                    let r = match started {
                        Some(ms) => crate::checkpoint::before(&dir, session, ms).await,
                        None => crate::checkpoint::undo(&dir, session).await,
                    };
                    r.map(|said| Response::Shipped { said, url: None }).map_err(|e| RpcError::new(ErrorCode::Invalid, e))
                });
            }
            Request::ChecksTaken { id, yes } => self.checks_taken(client, &id, yes),
            Request::ChecksDone { id, ran } => self.checks_done(client, &id, ran),
            Request::TryOut { session } => return self.try_out(client, id, session),
            Request::ProofRun { session, anyway } => {
                if !self.sessions.contains_key(&session) {
                    return Some(Err(not_found(session)));
                }
                if self.proving.contains(&session) {
                    return Some(Err(RpcError::new(ErrorCode::Conflict, "it's being proved already")));
                }
                if let Some(why) = self.chat_shut(session) {
                    return Some(Err(RpcError::new(ErrorCode::Conflict, why)));
                }
                self.start_proof(session, anyway, false);
                Ok(Response::Ack)
            }
            Request::TaskCreate { ref repo, .. } if self.to_bring(repo).is_some() => {
                let name = self.to_bring(repo).unwrap_or_default();
                return self.bring_repo(client, id, name, req);
            }
            Request::TaskCreate { repo, title, spec, deps, parent, ready, budget_usd, plan, from, attachments, land, accept, walk, about } => {
                let land = match tessel_proto::task::land_asked(land.as_deref().unwrap_or_default()) {
                    Ok(land) => land,
                    Err(e) => return Some(Err(RpcError::new(ErrorCode::Invalid, e))),
                };
                let attachments = if attachments.is_empty() { self.files_for_task(from) } else { attachments };
                let made = if attachments.is_empty() && land.is_none() && !walk {
                    self.task_create_from(repo, title, spec, deps, parent, ready, budget_usd, plan, from, accept)
                } else {
                    match self.task_create_from(repo, title, spec, deps, parent, false, budget_usd, plan, from.filter(|_| !walk), accept) {
                        Ok(Response::Task { task }) => {
                            if let Some(t) = self.tasks.get_mut(&task.id) {
                                t.land = land;
                                t.walk = walk;
                            }
                            self.task_attach(&task.id, attachments, ready)
                        }
                        other => other,
                    }
                };
                made.map(|r| self.task_about(r, &about))
            }
            Request::TaskAccept { id, accept } => self.task_accept(&id, accept),
            Request::TaskEdit { id, title, spec, deps, note, resume } => {
                if let (Some(b), Some(t)) = (resume.filter(|b| !b.trim().is_empty()), self.tasks.get_mut(&id)) {
                    t.resume = Some(b);
                }
                self.task_edit(&id, title, spec, deps, note)
            }
            Request::TaskAct { id, act } => self.asked_act(client, &id, act),
            Request::Remember { text } => crate::board::remember(&self.cfg.paths.home, &text).map(|_| Response::Ack).map_err(|e| RpcError::new(ErrorCode::Invalid, e)),
            Request::TaskActOnce { cmd_id, id, act } => match self.done.get(&cmd_id) {
                Some(prev) => Ok(prev.clone()),
                None => self.asked_act(client, &id, act).inspect(|r| self.remember(cmd_id, r.clone())),
            },
            Request::TaskList => Ok(Response::Tasks { tasks: self.tasks.values().map(|t| self.listed(t)).collect() }),
            Request::Foreman { repo, text, session, fresh, attachments } => {
                let there = session.filter(|_| !text.trim().is_empty() || !attachments.is_empty()).map(|s| (s, self.last_item(s), text.clone(), attachments.len()));
                let r = self.foreman_asked(repo, text, session, fresh, attachments);
                if let Some((s, before, typed, files)) = there.filter(|_| r.is_ok()) {
                    self.said_from_tessel(client, s, before, &typed, files);
                }
                r
            }
            Request::SessionUnqueue { session, index, text } => {
                self.unqueue(session, index, &text);
                Ok(Response::Ack)
            }
            Request::SessionQueueMove { session, index, text, to } => self.move_queued(session, index, &text, to),
            Request::SessionSendNow { cmd_id, session, index, text } => {
                if self.done.contains_key(&cmd_id) {
                    return Some(Ok(Response::Ack));
                }
                let r = self.send_now(cmd_id, session, index, &text);
                if r.is_ok() {
                    self.remember(cmd_id, Response::Ack);
                }
                r.map(|_| Response::Ack)
            }
            Request::SessionSnooze { session, until_ms } => self.snooze_session(session, until_ms),
            Request::SessionCarryOn { session, on, .. } => self.set_carry_on(session, on),
            Request::SessionArchive { session, on, .. } => self.archive_session(session, on),
            Request::SessionNotify { session, kind, text } => self.apply(session, Input::Notify { blocked: kind.trim() == "blocked", text }).map(|_| Response::Ack),
            Request::Presence => Ok(Response::Presence { here: self.here(), idle_ms: now_ms().saturating_sub(self.acted_ms) }),
            Request::Decided { id, text } => self.decided(&id, text),
            Request::RepoCreate { name, owner, design } => {
                self.repo_create(client, id, name, owner, design);
                return None;
            }
            Request::Designs => Ok(self.designs(None)),
            Request::DesignAdd { from } => {
                let (home, env, tx) = (self.cfg.paths.home.clone(), self.sign_in_env(), self.tx.clone());
                tokio::spawn(async move {
                    let result = crate::design::add(&home, &from, &env).await;
                    let _ = tx.send(HubMsg::DesignAdded { client, id, result });
                });
                return None;
            }
            Request::Teams => Ok(self.teams(client, None)),
            Request::TeamAdd { id } => self.team_change(client, |home| crate::team::add(home, &id).map(Some)),
            Request::TeamSave { id, yaml } => self.team_change(client, |home| crate::team::save(home, &id, &yaml).map(|_| None)),
            Request::TeamRemove { id } => self.team_change(client, |home| crate::team::remove(home, &id).map(|()| None)),
            Request::TeamRemember { id, text, forget } => self.team_remember(client, &id, &text, forget),
            Request::TeamDraft { id, yaml, workflows, why } => self.team_draft(client, &id, yaml, workflows, why),
            Request::TeamDecide { id, yes } => self.team_decide(client, &id, yes),
            Request::TeamSay { id, text } => self.team_say(client, &id, text),
            Request::TeamCall { workflow, with } => self.team_call(client, &workflow, with),
            Request::Connections => Ok(self.connections(client, None)),
            Request::ConnectionAdd { id } => self.connection_change(client, |home| crate::connection::add(home, &id)),
            Request::ConnectionNew { name, server } => self.connection_change(client, |home| crate::connection::new(home, &name, &server)),
            Request::ConnectionRemove { id: which } => return self.connection_remove(client, id, &which),
            Request::ConnectionKey { id, key } => self.connection_key(client, &id, &key),
            Request::ConnectionMode { id, mode } => self.connection_mode(client, &id, mode),
            Request::ConnectionSignIn { id: which, back } => return self.connection_sign_in(client, id, &which, back),
            Request::ConnectionSignedIn { id: which, code, state } => return self.connection_signed_in(client, id, which, code, state),
            Request::ConnectionTools { id: which } => return self.connection_tools(client, id, &which),
            Request::ConnectionCall { id: which, tool, args } => return self.connection_call(client, id, which, tool, args),
            Request::DesignRemove { slug } => crate::design::remove(&self.cfg.paths.home, &slug).map(|()| self.designs(None)).map_err(|e| RpcError::new(ErrorCode::Invalid, e)),
            Request::DesignDefault { slug } => crate::design::set_default(&self.cfg.paths.home, slug.as_deref()).map(|()| self.designs(None)).map_err(|e| RpcError::new(ErrorCode::Invalid, e)),
            Request::DesignUse { repo, slug } => {
                self.design_use(client, id, repo, slug);
                return None;
            }
            Request::ClaudeToken { token, name } => self.set_claude_token(token, name),
            Request::Find { text, limit } => {
                self.find_said(client, id, text, limit);
                return None;
            }
            Request::TaskEvents { since, task, limit } => {
                self.task_events(client, id, since, task, limit);
                return None;
            }
            Request::TaskLook { id: task, frame } => return self.task_look(client, id, task, frame),
            Request::SlackSend { text, files, task } => return self.slack_send(client, id, text, files, task),
            Request::AppLink { task, session, port, close, edits, routes, see, place } => return self.app_link(client, id, task, session, port, close, edits, routes, &see, place),
            Request::Learned { repo } => Ok(Response::Learned {
                learned: match repo {
                    Some(repo) => crate::learned::told(&self.cfg.paths.home, &repo),
                    None => crate::learned::load(&self.cfg.paths.home),
                },
            }),
            Request::LearnedRemove { id } => crate::learned::forget(&self.cfg.paths.home, &id).map(|()| Response::Learned { learned: crate::learned::load(&self.cfg.paths.home) }).map_err(|e| RpcError::new(ErrorCode::Invalid, e)),
            Request::Lessons { task } => Ok(Response::Lessons { lessons: self.lessons_of(&task) }),
            Request::RulesFor { repo } => {
                let root = crate::board::repo_root(Path::new(&repo));
                Ok(Response::Rules { rulebook: crate::rules::load_with(&root, &root, Some(&crate::rules::holdouts(&self.cfg.paths.home, &root))) })
            }
            Request::IssueList { repo } => {
                let root = crate::board::repo_root(Path::new(&repo));
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let result = crate::issues::open(&root).await.map(|issues| Response::IssueList { issues }).map_err(|e| RpcError::new(ErrorCode::Invalid, e));
                    let _ = tx.send(HubMsg::Reply { client, id, result });
                });
                return None;
            }
            Request::StartList { repo } => {
                let repo = if repo.starts_with('~') { crate::projects::expand(&repo) } else { std::path::PathBuf::from(&repo) };
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let result = crate::start::list(&repo).await.map(|starts| Response::StartList { starts }).map_err(|e| RpcError::new(ErrorCode::Invalid, e));
                    let _ = tx.send(HubMsg::Reply { client, id, result });
                });
                return None;
            }
            Request::TaskFromIssue { repo, issue, ready } => {
                let root = crate::board::repo_root(Path::new(&repo));
                let tx = self.tx.clone();
                let key = root.to_string_lossy().into_owned();
                tokio::spawn(async move {
                    let result = crate::issues::fetch(&root, &issue).await;
                    let _ = tx.send(HubMsg::Issue { repo: key, result, ready, reply: Some((client, id)) });
                });
                return None;
            }
            Request::Triggers => Ok(self.triggers_response()),
            Request::Metrics => {
                let tasks: Vec<tessel_proto::task::Task> = self.tasks.values().cloned().collect();
                let costs: HashMap<String, f64> = tasks.iter().map(|t| (t.id.clone(), t.proof_cost_usd + t.session.and_then(|s| self.sessions.get(&s)).map_or(0.0, |l| l.state.cost_usd()))).collect();
                let (tx, home, store) = (self.tx.clone(), self.cfg.paths.home.clone(), self.store.clone());
                let (tokens_today, week_today) = self.meter_today();
                let agents = self.sessions.values().filter(|l| l.state.turn_open()).count() as u32;
                let workspaces = self.cfg.paths.workspaces.clone();
                tokio::spawn(async move {
                    let mut repos: Vec<String> = tasks.iter().filter(|t| t.landed.is_some()).map(|t| t.repo.clone()).collect();
                    repos.sort();
                    repos.dedup();
                    let mut reverted = Vec::new();
                    for r in repos {
                        reverted.extend(crate::views::reverted(Path::new(&r)).await);
                    }
                    let mut metrics = crate::views::metrics(&tasks, |t| costs.get(&t.id).copied().unwrap_or(0.0), &reverted);
                    metrics.lenses = crate::grades::all(&crate::grades::load(&home));
                    metrics.spend = store.spend_by_hour(now_ms().saturating_sub(8 * 86_400_000)).await.unwrap_or_default();
                    metrics.tokens_today = tokens_today;
                    metrics.week_today = week_today;
                    let at = if workspaces.exists() { workspaces } else { home.clone() };
                    metrics.machine = Some(crate::views::machine(&at, agents));
                    let _ = tx.send(HubMsg::Reply { client, id, result: Ok(Response::Metrics { metrics }) });
                });
                return None;
            }
            Request::TriggerFire { workflow, event, cwd } => self.fire_by_hand(&workflow, event, cwd),
            Request::Checkup { repo } => match self.checkup(&repo, Some((client, id))) {
                Ok(()) => return None,
                Err(e) => Err(e),
            },
            Request::SlackChannels => {
                self.slack_channels(client, id);
                return None;
            }
            Request::SlackPeople { ids } => {
                self.slack_people(client, id, ids);
                return None;
            }
            Request::SlackRead { repo, channel, since, note, ready } => match self.slack_read(&repo, channel, since, note, ready, Some((client, id))) {
                Ok(()) => return None,
                Err(e) => Err(e),
            },
            Request::Download { task, fresh, note } => return self.download(client, id, &task, fresh, &note),
            Request::TaskFile { id, name, from } => self.file_part(client, &id, &name, from),
            Request::Shot { path } => {
                let own = self.cfg.paths.home.join("shots");
                let shots = std::fs::canonicalize(&own).unwrap_or_else(|_| own.clone());
                let asked = std::path::Path::new(&path);
                let ours = (asked.starts_with(&own) || asked.starts_with(&shots)) && asked.extension().is_some_and(|e| e == "png") && !asked.components().any(|c| c == std::path::Component::ParentDir);
                match std::fs::canonicalize(&path) {
                    Ok(p) if p.starts_with(&shots) && p.extension().is_some_and(|e| e == "png") => match std::fs::read(&p) {
                        Ok(bytes) => {
                            use base64::Engine as _;
                            Ok(Response::Shot { path: path.clone(), png: base64::engine::general_purpose::STANDARD.encode(bytes) })
                        }
                        Err(e) => Err(RpcError::new(ErrorCode::NotFound, e.to_string())),
                    },
                    Err(e) if ours && e.kind() == std::io::ErrorKind::NotFound => Ok(Response::Shot { path, png: String::new() }),
                    _ => Err(RpcError::new(ErrorCode::NotFound, "there's no such screenshot")),
                }
            }
            Request::Keys => Ok(self.keys_response()),
            Request::KeySet { key, value } => self.key_set(key, value),
            Request::KeyRemove { name } => self.key_remove(&name),
            Request::Calendar => Ok(self.calendar_now()),
            Request::Profile => {
                let profile = crate::profile::load(&self.cfg.paths.home);
                if let Some(own) = self.own_fresh() {
                    Ok(Response::Profile { profile, found: own.into_iter().map(|o| o.found).collect() })
                } else {
                    let (ask, cache, tx) = (self.backend.own_servers(), self.own.clone(), self.tx.clone());
                    tokio::spawn(async move {
                        let own = ask.await.unwrap_or_default();
                        *cache.lock().unwrap_or_else(|e| e.into_inner()) = Some((std::time::Instant::now(), own.clone()));
                        let result = Ok(Response::Profile { profile, found: own.into_iter().map(|o| o.found).collect() });
                        let _ = tx.send(HubMsg::Reply { client, id, result });
                    });
                    return None;
                }
            }
            Request::ProfileSet { profile } => return self.profile_set(client, id, profile),
            Request::Rules { session } => {
                let Some(live) = self.sessions.get(&session) else { return Some(Err(not_found(session))) };
                let ws = std::path::PathBuf::from(&live.state.meta.cwd);
                let root = live.state.meta.worktree.as_ref().map_or_else(|| ws.clone(), |w| std::path::PathBuf::from(&w.repo));
                Ok(Response::Rules { rulebook: crate::rules::load_with(&ws, &root, Some(&crate::rules::holdouts(&self.cfg.paths.home, &root))) })
            }
            Request::Ship { session, step, force } => {
                let Some(live) = self.sessions.get(&session) else { return Some(Err(not_found(session))) };
                let root = live.state.meta.worktree.as_ref().map_or_else(|| live.state.meta.cwd.clone(), |w| w.repo.clone());
                let goal = live.state.meta.goal.clone();
                let failed = live.state.proof.as_ref().filter(|p| !force && p.verdict == tessel_proto::proof::Verdict::Failed).map(|p| (p.fingerprint.clone(), p.blocking()));
                let gate = crate::rules::config(std::path::Path::new(&root)).gate;
                let backend = self.backend.clone();
                let tx = self.tx.clone();
                if force
                    && let Some(live) = self.sessions.get_mut(&session)
                    && let Some(p) = live.state.proof.as_mut().filter(|p| p.verdict == tessel_proto::proof::Verdict::Failed && !p.overridden)
                {
                    p.overridden = true;
                    if let Ok(body) = serde_json::to_string(&p) {
                        self.store.save_proof(session, body);
                    }
                    self.publish_summary(session, now_ms());
                }
                return self.in_workdir(client, id, session, move |dir| async move {
                    if let Some((fingerprint, blocking)) = failed.filter(|_| gate)
                        && crate::proof::change(&dir).await.is_ok_and(|c| c.fingerprint() == fingerprint)
                    {
                        return Err(RpcError::new(ErrorCode::Conflict, format!("proof failed: {blocking} blocking. fix them, prove it again, or ship anyway")));
                    }
                    let step = crate::ship::titled(&backend, &dir, std::path::Path::new(&root), &goal, step).await;
                    let opens = matches!(step, tessel_proto::ShipStep::PullRequest { .. });
                    crate::ship::ship(&dir, std::path::Path::new(&root), &goal, step)
                        .await
                        .map(|(said, url)| {
                            if let Some(url) = url.clone().filter(|_| opens) {
                                let _ = tx.send(HubMsg::PrFound { session, url });
                            }
                            Response::Shipped { said, url }
                        })
                        .map_err(|e| RpcError::new(ErrorCode::Invalid, e))
                });
            }
            Request::Browser { session, act, agent } => {
                let Some(live) = self.sessions.get(&session) else { return Some(Err(not_found(session))) };
                let cwd = live.state.meta.cwd.clone();
                // a new page starts at what the workspace serves.
                let first = format!("http://localhost:{}", self.ports.of(&cwd));
                // with a window open that shows pages itself, the page is the window's:
                // what's done to it is done there, where the person sees it.
                let page_act = !matches!(
                    act,
                    tessel_proto::BrowserAct::Watch { .. } | tessel_proto::BrowserAct::Resize { .. } | tessel_proto::BrowserAct::Pick { .. } | tessel_proto::BrowserAct::Mouse { .. } | tessel_proto::BrowserAct::Wheel { .. }
                );
                let host = self
                    .clients
                    .iter()
                    .filter(|(_, c)| c.hosts_pages)
                    .filter_map(|(id, c)| c.window.as_ref().map(|(_, s)| (*id, *s)))
                    .max_by_key(|(_, s)| *s)
                    .map(|(id, _)| id);
                if let Some(target) = host.filter(|_| page_act) {
                    let call = self.next_ui;
                    self.next_ui += 1;
                    self.ui_calls.insert(call, UiCall { client, id, window: target, deadline: now_ms() + BROWSER_CALL_TIMEOUT_MS, browser: true });
                    self.respond_event(target, Event::BrowserCall { call, session, act, agent, first });
                    return None;
                }
                // watching is per window; the page sends frames while anyone watches.
                let act = match act {
                    tessel_proto::BrowserAct::Watch { on } => {
                        let w = self.browser_watch.entry(session).or_default();
                        if on {
                            w.insert(client);
                        } else {
                            w.remove(&client);
                        }
                        tessel_proto::BrowserAct::Watch { on: !w.is_empty() }
                    }
                    other => other,
                };
                let (b, tx) = (self.browser.clone(), self.tx.clone());
                tokio::spawn(async move {
                    let result = b
                        .act(session, act, agent, &first)
                        .await
                        .map(|(state, text, image)| Response::Browser { state, text, image })
                        .map_err(|e| RpcError::new(ErrorCode::Invalid, e));
                    let _ = tx.send(HubMsg::Reply { client, id, result });
                });
                return None;
            }
            Request::DaemonRestart { now, wait_secs, bin } => {
                if let Some(r) = self.restart.as_mut() {
                    if !now {
                        return Some(Err(RpcError::new(ErrorCode::Conflict, "already restarting")));
                    }
                    r.deadline = now_ms();
                    r.also.push((client, id));
                    return None;
                }
                let bin = match bin {
                    // only a daemon: this isn't a way to run anything else.
                    Some(b) => {
                        let p = std::path::PathBuf::from(b);
                        if p.file_name().and_then(|n| n.to_str()) != Some("tesseld") || !p.is_file() {
                            return Some(Err(RpcError::new(ErrorCode::Invalid, format!("{} isn't a tesseld", p.display()))));
                        }
                        p
                    }
                    None => match std::env::current_exe() {
                        Ok(p) => on_disk(p),
                        Err(e) => return Some(Err(RpcError::new(ErrorCode::Internal, e.to_string()))),
                    },
                };
                let wait = if now { 0 } else { wait_secs.unwrap_or(600) * 1000 };
                self.restart = Some(Restart { client, id, also: Vec::new(), deadline: now_ms() + wait, bin });
                return None;
            }
            Request::BrowserHost { on } => {
                if let Some(c) = self.clients.get_mut(&client) {
                    c.hosts_pages = on;
                }
                Ok(Response::Ack)
            }
            Request::BrowserEngine => Ok(Response::BrowserEngine { engine: self.browser.engine() }),
            Request::Usage => Ok(Response::Usage { windows: self.usage.clone(), account: self.account.clone() }),
            Request::UsageSpent => Ok(Response::UsageSpent { spent: self.meter.spent_by.clone(), today: self.meter_day() }),
            Request::BrowserInstall => {
                let (b, tx) = (self.browser.clone(), self.tx.clone());
                tokio::spawn(async move {
                    let result = b.install().await.map(|engine| Response::BrowserEngine { engine }).map_err(|e| RpcError::new(ErrorCode::Internal, e));
                    let _ = tx.send(HubMsg::Reply { client, id, result });
                });
                return None;
            }
            Request::Seal { folder, accept } => self.seal(client, &folder, accept),
            Request::ScriptsSave { session, scripts, local } => {
                let Some(live) = self.sessions.get(&session) else { return Some(Err(not_found(session))) };
                let (cwd, root) = (live.state.meta.cwd.clone(), live.state.meta.worktree.as_ref().map(|w| w.repo.clone()));
                let port = self.ports.of(&cwd);
                let root = root.unwrap_or_else(|| cwd.clone());
                let (person, home) = (self.is_person(client), self.cfg.paths.home.clone());
                // answered with what the workspace has now, so the window shows it at once.
                return self.in_workdir(client, id, session, move |dir| async move {
                    tokio::task::spawn_blocking(move || {
                        let root = std::path::Path::new(&root);
                        crate::setup::save(&scripts, &dir, root, local).map_err(|e| RpcError::new(ErrorCode::Internal, format!("couldn't write the settings: {e}")))?;
                        if person && (local || dir == root) {
                            let name = if local { crate::setup::LOCAL } else { crate::setup::SHARED };
                            crate::held::saved(&home, root, name, |before| crate::setup::with_scripts(before, &scripts)).map_err(|e| RpcError::new(ErrorCode::Internal, e))?;
                        }
                        Ok(Response::Scripts { scripts: crate::setup::load(&dir, root), port })
                    })
                    .await
                    .unwrap_or_else(|e| Err(RpcError::new(ErrorCode::Internal, e.to_string())))
                });
            }
            Request::TermList => Ok(Response::Terms { terms: self.terms.values().filter(|t| t.info.session.is_none_or(|s| self.hears(client, s))).map(|t| t.info.clone()).collect() }),
            Request::TermAttach { term } => match self.terms.get(&term) {
                // answered with its dump, from its thread.
                Some(t) => {
                    t.send(crate::term::Cmd::Dump { client, id });
                    return None;
                }
                None => Err(no_term(term)),
            },
            Request::TermDetach { term } => {
                if let Some(t) = self.terms.get_mut(&term) {
                    t.attached.remove(&client);
                }
                Ok(Response::Ack)
            }
            Request::TermMirror { session, command } => self.mirror_command(client, session, &command).map(|info| Response::Term { info }),
            Request::TermInput { term, text } => {
                self.typed_in(client, term);
                match self.terms.get(&term) {
                    Some(t) if t.mirror => Err(RpcError::new(ErrorCode::Conflict, format!("terminal {term} shows the agent's own commands; nothing can be typed there"))),
                    Some(t) if t.info.exited.is_some() => Err(RpcError::new(ErrorCode::Conflict, format!("terminal {term} has exited"))),
                    Some(t) => {
                        t.send(crate::term::Cmd::Input(text.into_bytes()));
                        Ok(Response::Ack)
                    }
                    None => Err(no_term(term)),
                }
            }
            Request::TermResize { term, cols, rows } => match self.terms.get_mut(&term) {
                Some(t) => {
                    let (cols, rows) = (cols.max(2), rows.max(1));
                    if (t.info.cols, t.info.rows) != (cols, rows) {
                        t.send(crate::term::Cmd::Resize(cols, rows));
                        (t.info.cols, t.info.rows) = (cols, rows);
                        let info = t.info.clone();
                        self.tell_everyone(Event::TermUpdated { info });
                    }
                    Ok(Response::Ack)
                }
                None => Err(no_term(term)),
            },
            Request::TermClose { term } => match self.terms.get_mut(&term) {
                Some(t) if t.info.exited.is_some() || t.mirror => {
                    self.forget_term(term);
                    Ok(Response::Ack)
                }
                Some(t) => {
                    t.closing = true;
                    t.send(crate::term::Cmd::Hangup);
                    Ok(Response::Ack)
                }
                None => Err(no_term(term)),
            },
            Request::TermCapture { term, history, format } => match self.terms.get(&term) {
                Some(t) => {
                    let look = match format.as_deref() {
                        None | Some("text") | Some("plain") => tessel_term::Look::Plain,
                        Some("ansi") => tessel_term::Look::Ansi,
                        Some("html") => tessel_term::Look::Html,
                        Some(other) => return Some(Err(RpcError::new(ErrorCode::Invalid, format!("\"{other}\" isn't a format: text, ansi or html")))),
                    };
                    t.send(crate::term::Cmd::Capture { client, id, history, look });
                    return None;
                }
                None => Err(no_term(term)),
            },
            Request::TermProcess { term } => match self.terms.get(&term) {
                Some(t) => {
                    t.send(crate::term::Cmd::Process { client, id });
                    return None;
                }
                None => Err(no_term(term)),
            },
            Request::TermKeepOpen { term, on } => match self.terms.get_mut(&term) {
                Some(t) => {
                    t.info.keep_open = on;
                    let info = t.info.clone();
                    // already ended, and not to be kept: it goes now.
                    if !on && info.exited.is_some() {
                        self.forget_term(term);
                    } else {
                        self.tell_everyone(Event::TermUpdated { info: info.clone() });
                    }
                    Ok(Response::Term { info })
                }
                None => Err(no_term(term)),
            },
            Request::TermWait { term, text, timeout_ms } => match self.terms.get(&term) {
                Some(t) if text.is_none() && t.info.exited.is_some() => Ok(Response::Term { info: t.info.clone() }),
                Some(t) => {
                    let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms.min(3_600_000));
                    t.send(crate::term::Cmd::Wait { client, id, text, deadline });
                    return None;
                }
                None => Err(no_term(term)),
            },
            Request::Settings => Ok(Response::Settings { settings: self.settings.clone() }),
            Request::SetSettings { patch } => {
                let Some(patch) = patch.as_object() else {
                    return Some(Err(RpcError::new(ErrorCode::Invalid, "settings change with an object, like {\"agent_tools\": false}")));
                };
                let mut all = serde_json::to_value(&self.settings).unwrap_or_default();
                let every = serde_json::to_value(tessel_proto::DaemonSettings { bother: " ".into(), parallel: Some(1), week_cap: Some(1), projects: Some(Vec::new()), groups: vec![tessel_proto::Group::default()], ..Default::default() }).unwrap_or_default();
                for (k, v) in patch {
                    if every.get(k).is_none() {
                        let known: Vec<String> = every.as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default();
                        return Some(Err(RpcError::new(ErrorCode::Invalid, format!("there's no setting \"{k}\". settings: {}", known.join(", ")))));
                    }
                    if k == "land" {
                        match tessel_proto::task::land_asked(v.as_str().unwrap_or("?")) {
                            Ok(land) => all[k] = land.unwrap_or_else(|| "pr".into()).into(),
                            Err(e) => return Some(Err(RpcError::new(ErrorCode::Invalid, e))),
                        }
                        continue;
                    }
                    if k == "notify" {
                        if let Err(e) = notify_state::merge(&mut all[k], v, k) {
                            return Some(Err(RpcError::new(ErrorCode::Invalid, e)));
                        }
                        continue;
                    }
                    all[k] = v.clone();
                }
                let mut next: tessel_proto::DaemonSettings = match serde_json::from_value(all) {
                    Ok(n) => n,
                    Err(e) => return Some(Err(RpcError::new(ErrorCode::Invalid, format!("that isn't a setting's value: {e}")))),
                };
                if let Err(e) = notify_state::check(&self.settings, &mut next, patch.get("notify"), now_ms()) {
                    return Some(Err(RpcError::new(ErrorCode::Invalid, e)));
                }
                next.pr_format = crate::evidence::tidy_format(&next.pr_format);
                if let Err(e) = tidy_groups(&mut next.groups) {
                    return Some(Err(RpcError::new(ErrorCode::Invalid, e)));
                }
                if next.models.len() > tessel_proto::MAX_FAVORITES {
                    return Some(Err(RpcError::new(ErrorCode::Invalid, format!("at most {} models are favourites", tessel_proto::MAX_FAVORITES))));
                }
                if let Some(bad) = next.models.iter().filter_map(|m| m.effort.as_deref()).find(|e| !tessel_proto::EFFORTS.contains(e)) {
                    return Some(Err(RpcError::new(ErrorCode::Invalid, format!("\"{bad}\" isn't an effort: {}", tessel_proto::EFFORTS.join(", ")))));
                }
                if let Some(bad) = next.lean_roles.keys().find(|r| !tessel_proto::ROLES.iter().any(|(k, _, _)| k == r)) {
                    let known: Vec<&str> = tessel_proto::ROLES.iter().map(|r| r.0).collect();
                    return Some(Err(RpcError::new(ErrorCode::Invalid, format!("\"{bad}\" isn't a role: {}", known.join(", ")))));
                }
                if let Some(bad) = next.lean_roles.values().filter_map(|r| r.effort.as_deref()).find(|e| *e != "default" && !tessel_proto::EFFORTS.contains(e)) {
                    return Some(Err(RpcError::new(ErrorCode::Invalid, format!("\"{bad}\" isn't an effort: default, {}", tessel_proto::EFFORTS.join(", ")))));
                }
                if next.week_cap.is_some_and(|c| !(1..=100).contains(&c)) {
                    return Some(Err(RpcError::new(ErrorCode::Invalid, "week_cap is a percent of the weekly limit, 1 to 100")));
                }
                if next != self.settings {
                    if let Err(e) = save_settings(&self.cfg.paths.settings(), &next) {
                        return Some(Err(RpcError::new(ErrorCode::Internal, format!("couldn't save the settings: {e}"))));
                    }
                    let pausing = (self.settings.paused != next.paused).then_some(next.paused);
                    self.settings = next;
                    self.tell_everyone(Event::Settings { settings: self.settings.clone() });
                    if let Some(paused) = pausing {
                        self.factory_paused(paused);
                    }
                    self.rest_tick();
                }
                Ok(Response::Settings { settings: self.settings.clone() })
            }
            Request::UiWindows => {
                let mut windows: Vec<(u64, String)> = self.clients.values().filter_map(|c| c.window.as_ref().map(|(n, s)| (*s, n.clone()))).collect();
                windows.sort();
                Ok(Response::UiWindows { windows: windows.into_iter().map(|(_, n)| n).collect() })
            }
            Request::UiExec { window, cmd, args } => {
                let target = self.window_for(window.as_deref());
                let Some(target) = target else {
                    return Some(Err(RpcError::new(
                        ErrorCode::NotFound,
                        match window {
                            Some(w) => format!("no tessel window called {w} is open"),
                            None => "no tessel window is open. start tessel, then try again".into(),
                        },
                    )));
                };
                let call = self.next_ui;
                self.next_ui += 1;
                self.ui_calls.insert(call, UiCall { client, id, window: target, deadline: now_ms() + UI_CALL_TIMEOUT_MS, browser: false });
                self.respond_event(target, Event::UiCall { call, cmd, args });
                return None;
            }
            Request::UiAnswer { call, ok, err } => {
                if let Some(c) = self.ui_calls.remove(&call).filter(|c| c.window == client) {
                    let result = match err {
                        Some(e) => Err(RpcError::new(ErrorCode::Invalid, e)),
                        None if c.browser => {
                            let mut v = ok.unwrap_or(serde_json::Value::Null);
                            if let Some(o) = v.as_object_mut() {
                                o.insert("kind".into(), "browser".into());
                            }
                            serde_json::from_value::<Response>(v).map_err(|e| RpcError::new(ErrorCode::Invalid, format!("the window's answer: {e}")))
                        }
                        None => Ok(Response::UiResult { value: ok.unwrap_or(serde_json::Value::Null) }),
                    };
                    self.respond(c.client, c.id, result);
                }
                Ok(Response::Ack)
            }
            Request::UiPublish { kind, data } => {
                let Some(name) = self.clients.get(&client).and_then(|c| c.window.as_ref()).map(|(n, _)| n.clone()) else {
                    return Some(Err(RpcError::new(ErrorCode::Invalid, "only a window can publish; register first")));
                };
                let targets: Vec<ClientId> = self
                    .clients
                    .iter()
                    .filter(|(_, c)| c.ready && c.ui_kinds.as_ref().is_some_and(|k| k.is_empty() || k.contains(&kind)))
                    .map(|(id, _)| *id)
                    .collect();
                for t in targets {
                    self.send(t, Envelope::Ev { ev: Event::Ui { window: name.clone(), kind: kind.clone(), data: data.clone() } });
                }
                Ok(Response::Ack)
            }
            Request::UiSubscribe { kinds } => {
                if let Some(c) = self.clients.get_mut(&client) {
                    c.ui_kinds = Some(kinds);
                }
                self.tell_windows_if_watched();
                Ok(Response::Ack)
            }
            Request::SurfaceOp { session, op } => {
                use tessel_proto::ItemBody;
                use tessel_proto::surface::{MAX_SURFACE_BYTES, SurfaceOp};
                let Some(live) = self.sessions.get(&session) else { return Some(Err(not_found(session))) };
                let item = ItemId::from(format!("surface/{}", op.surface()).as_str());
                let existing = live.state.item(&item).map(|i| &i.body);
                let problem = match &op {
                    SurfaceOp::Put { node, region, .. } => {
                        if serde_json::to_vec(node).map_or(true, |b| b.len() > MAX_SURFACE_BYTES) {
                            Some(format!("a surface can be at most {} KB", MAX_SURFACE_BYTES / 1024))
                        } else if !node.is_object() {
                            Some("a surface's node is an object like {\"k\": \"text\", \"p\": {\"text\": \"hi\"}}".into())
                        } else if let Some(first) = tessel_proto::surface::validate(node).into_iter().next() {
                            Some(first)
                        } else if region != "inline" && region != "pane" {
                            Some(format!("\"{region}\" isn't a region: use inline or pane"))
                        } else {
                            None
                        }
                    }
                    SurfaceOp::Set { surface, element, .. } => match existing {
                        Some(ItemBody::Surface { node, .. }) => {
                            let mut probe = node.clone();
                            (!tessel_proto::surface::set_props(&mut probe, element, &serde_json::json!({}))).then(|| {
                                let known = tessel_proto::surface::ids(node);
                                let known = if known.is_empty() { "it has no ids".to_owned() } else { format!("its ids: {}", known.join(", ")) };
                                format!("surface {surface} has no element \"{element}\" ({known}; leave element out to change the top one)")
                            })
                        }
                        _ => Some(format!("there's no surface \"{surface}\"; put it first")),
                    },
                    SurfaceOp::Remove { surface } => (!matches!(existing, Some(ItemBody::Surface { .. }))).then(|| format!("there's no surface \"{surface}\"")),
                };
                match problem {
                    Some(p) => Err(RpcError::new(ErrorCode::Invalid, p)),
                    None => self.apply(session, Input::Surface(op)).map(|_| Response::Ack),
                }
            }
            Request::SurfaceEvent { session, surface, element, act, value } => {
                // the agent that drew it hears about it, as a message in its own session.
                let text = tessel_proto::surface::event_message(&surface, &element, &act, &value);
                return self.request(client, id, Request::SessionSend { cmd_id: Uuid::new_v4(), session, text, attachments: Vec::new(), queue: false });
            }
            Request::Shutdown => Ok(Response::Ack),
            Request::Unknown => Err(RpcError::new(ErrorCode::Invalid, "this daemon does not know that request")),
        })
    }

    /// run `work` in the session's working directory, off the main loop, and
    /// send its answer when it is done. `None` is "the answer comes later".
    /// what every process in a session's workspace is told about it: its
    /// ports, its name and folder, and the repository it's of.
    fn workspace_env(&mut self, session: SessionId) -> Vec<(String, String)> {
        let Some(live) = self.sessions.get(&session) else { return Vec::new() };
        let cwd = live.state.meta.cwd.clone();
        let root = live.state.meta.worktree.as_ref().map_or_else(|| cwd.clone(), |w| w.repo.clone());
        self.env_in(session, &cwd, &root)
    }

    fn env_in(&mut self, session: SessionId, cwd: &str, root: &str) -> Vec<(String, String)> {
        let port = self.ports.of(cwd);
        let mut env = crate::setup::env(cwd, root, port);
        env.push(("TESSEL_SHOTS".into(), self.agent_shots(session).to_string_lossy().into_owned()));
        env.push(("TESSEL_FILES".into(), self.agent_files(session).to_string_lossy().into_owned()));
        env.extend(self.sign_in_env());
        env
    }

    pub(super) fn agent_shots(&self, session: SessionId) -> std::path::PathBuf {
        self.cfg.paths.home.join("shots").join(format!("{session}-agent"))
    }

    /// the sign-ins a mac brought here, as they are now (not as they were when the
    /// daemon started): for every agent and terminal it starts.
    fn sign_in_env(&self) -> Vec<(String, String)> {
        let mut env = Vec::new();
        let signed_in = full_claude_sign_in();
        for (name, file) in SIGN_INS {
            if signed_in && name == "CLAUDE_CODE_OAUTH_TOKEN" {
                continue;
            }
            if let Ok(t) = std::fs::read_to_string(self.cfg.paths.home.join("remote").join(file))
                && !t.trim().is_empty()
            {
                env.push((name.to_owned(), t.trim().to_owned()));
            }
        }
        env
    }

    /// when the sign-in files last changed.
    fn sign_ins_changed_at(&self) -> Option<std::time::SystemTime> {
        SIGN_INS.iter().filter_map(|(_, f)| std::fs::metadata(self.cfg.paths.home.join("remote").join(f)).and_then(|m| m.modified()).ok()).max()
    }

    /// the session's mirror terminal, headed for one more of its agent's Bash
    /// commands: what it's for (the call's description, when the agent gave
    /// one) and the command, cut to a line. `client` then sends its output.
    fn mirror_command(&mut self, client: ClientId, session: SessionId, command: &str) -> Result<tessel_proto::term::TermInfo, RpcError> {
        let live = self.sessions.get(&session).ok_or_else(|| not_found(session))?;
        let cwd = live.state.meta.cwd.clone();
        // the call this is: the newest Bash still running with this command.
        let description = live.state.items().iter().rev().find_map(|i| match &i.body {
            tessel_proto::ItemBody::Tool { tool, input, status: tessel_proto::ToolStatus::Running, .. } if tool == "Bash" && input["command"].as_str() == Some(command) => {
                input["description"].as_str().map(str::to_owned)
            }
            _ => None,
        });
        let existing = self.mirrors.get(&session).copied().filter(|t| self.terms.contains_key(t));
        let (id, first) = match existing {
            Some(id) => (id, false),
            None => {
                let id = self.next_term;
                self.next_term += 1;
                let info = tessel_proto::term::TermInfo { id, title: String::new(), cwd, cols: 120, rows: 32, session: Some(session), command: vec![], exited: None, keep_open: true, agent: true };
                let handle = crate::term::mirror(info.clone(), self.tx.clone()).map_err(|e| RpcError::new(ErrorCode::Internal, format!("couldn't start a terminal: {e}")))?;
                self.terms.insert(id, handle);
                self.mirrors.insert(session, id);
                self.tell_everyone(Event::TermUpdated { info });
                (id, true)
            }
        };
        let clients = &self.clients;
        let t = self.terms.get_mut(&id).expect("just found or made");
        t.feeders.retain(|c| clients.contains_key(c));
        t.feeders.insert(client);
        t.send(crate::term::Cmd::Input(mirror_header(description.as_deref(), command, t.info.cols, first).into_bytes()));
        Ok(t.info.clone())
    }

    fn mirror_from_events(&mut self, session: SessionId, upserts: &[tessel_proto::Item]) {
        let visual = self.sessions.get(&session).is_some_and(|l| l.state.visual && l.agent.is_some());
        if !visual || self.prefixed.contains(&session) {
            return;
        }
        for item in upserts {
            let tessel_proto::ItemBody::Tool { tool, input, status, output, .. } = &item.body else { continue };
            if tool != "Bash" {
                continue;
            }
            let command = input["command"].as_str().unwrap_or_default().to_owned();
            let description = input["description"].as_str().map(str::to_owned);
            let seen = self.mirrored.entry(session).or_default().get(&item.id).copied();
            if seen.is_none() {
                self.mirrored.entry(session).or_default().insert(item.id.clone(), false);
                self.mirror_write(session, |cols, first| mirror_header(description.as_deref(), &command, cols, first));
            }
            if !status.is_open() && seen != Some(true) {
                self.mirrored.entry(session).or_default().insert(item.id.clone(), true);
                let text = output.clone().unwrap_or_default();
                let mut body = text.trim_end().replace('\n', "\r\n");
                if !body.is_empty() {
                    body.push_str("\r\n");
                }
                self.mirror_write(session, move |_, _| body);
            }
        }
    }

    fn mirror_write(&mut self, session: SessionId, text: impl FnOnce(u16, bool) -> String) {
        let Some(cwd) = self.sessions.get(&session).map(|l| l.state.meta.cwd.clone()) else { return };
        let existing = self.mirrors.get(&session).copied().filter(|t| self.terms.contains_key(t));
        let (id, first) = match existing {
            Some(id) => (id, false),
            None => {
                let id = self.next_term;
                self.next_term += 1;
                let info = tessel_proto::term::TermInfo { id, title: String::new(), cwd, cols: 120, rows: 32, session: Some(session), command: vec![], exited: None, keep_open: true, agent: true };
                let Ok(handle) = crate::term::mirror(info.clone(), self.tx.clone()) else { return };
                self.terms.insert(id, handle);
                self.mirrors.insert(session, id);
                self.tell_everyone(Event::TermUpdated { info });
                (id, true)
            }
        };
        if let Some(t) = self.terms.get_mut(&id) {
            let bytes = text(t.info.cols, first).into_bytes();
            t.send(crate::term::Cmd::Input(bytes));
        }
    }

    /// what finding agents' processes needs: each chat's folder, and the pids of the agents running now.
    fn known_procs(&self) -> crate::procs::Known {
        crate::procs::Known {
            folders: self.sessions.iter().map(|(id, l)| (l.state.meta.cwd.clone(), *id)).chain(self.places_known()).collect(),
            live: self.sessions.iter().filter_map(|(id, l)| l.agent.as_ref().and_then(|a| a.pid()).map(|p| (*id, p as i32))).collect(),
            seen: self.procs_seen.lock().unwrap().clone(),
            terms: self.terms.values().filter(|t| t.info.exited.is_none()).map(|t| t.info.id).collect(),
        }
    }

    /// a terminal: a shell, or `command` in one. a session's terminal knows its workspace.
    fn open_term(&mut self, session: Option<SessionId>, cwd: String, command: Vec<String>, cols: u16, rows: u16, agent: bool) -> Result<tessel_proto::term::TermInfo, RpcError> {
        if !std::path::Path::new(&cwd).is_dir() {
            return Err(RpcError::new(ErrorCode::Invalid, format!("{cwd} is not a directory")));
        }
        let id = self.next_term;
        self.next_term += 1;
        let place = session.and_then(|s| self.app_folder(s)).filter(|(dir, _)| *dir == cwd && session.is_some_and(|s| self.has_place(s)));
        let info = tessel_proto::term::TermInfo { id, title: String::new(), cwd, cols: cols.max(2), rows: rows.max(1), session, command, exited: None, keep_open: true, agent };
        let mut env = vec![("TESSEL_HOME".to_owned(), self.cfg.paths.home.to_string_lossy().into_owned())];
        match session {
            Some(s) => {
                env.push(("TESSEL_SESSION".into(), s.to_string()));
                env.extend(match place {
                    Some((dir, root)) => self.env_in(s, &dir, &root),
                    None => self.workspace_env(s),
                });
            }
            None => env.extend(self.sign_in_env()),
        }
        match crate::term::spawn(info.clone(), env, self.tx.clone()) {
            Ok(handle) => {
                self.terms.insert(id, handle);
                self.tell_everyone(Event::TermUpdated { info: info.clone() });
                Ok(info)
            }
            Err(e) => Err(RpcError::new(ErrorCode::Internal, format!("couldn't start a terminal: {e}"))),
        }
    }

    /// answer with `work`'s result once it's done, off the main loop. its
    /// error is said as it is (it's for the person).
    fn later<Fut>(&self, client: ClientId, id: u64, work: Fut) -> Option<Result<Response, RpcError>>
    where
        Fut: std::future::Future<Output = Result<Response, String>> + Send + 'static,
    {
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let result = work.await.map_err(|e| RpcError::new(ErrorCode::Conflict, e));
            let _ = tx.send(HubMsg::Reply { client, id, result });
        });
        None
    }

    fn in_workdir<F, Fut>(&self, client: ClientId, id: u64, session: SessionId, work: F) -> Option<Result<Response, RpcError>>
    where
        F: FnOnce(std::path::PathBuf) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<Response, RpcError>> + Send + 'static,
    {
        let Some(live) = self.sessions.get(&session) else { return Some(Err(not_found(session))) };
        let dir = std::path::PathBuf::from(&live.state.meta.cwd);
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let result = work(dir).await;
            let _ = tx.send(HubMsg::Reply { client, id, result });
        });
        None
    }

    fn make_worktree(&self, client: ClientId, id: u64, create: Create, spec: WorktreeSpec) {
        self.make_worktrees(client, id, create, spec, Vec::new());
    }

    fn make_worktrees(&self, client: ClientId, id: u64, mut create: Create, mut spec: WorktreeSpec, also: Vec<String>) {
        let tx = self.tx.clone();
        let root = self.cfg.paths.workspaces.clone();
        let mut hint = create.goal.clone().or_else(|| create.prompt.clone()).unwrap_or_default();
        tokio::spawn(async move {
            let unnamed = create.goal.as_deref().is_none_or(|g| g.trim().is_empty());
            if let Some(which) = &spec.issue {
                match crate::issues::to_start(Path::new(&create.cwd), which).await {
                    Ok(issue) => {
                        create.prompt = Some(crate::issues::first_message(&issue, create.prompt.as_deref()));
                        hint = format!("{} {}", issue.number, issue.title);
                        if unnamed {
                            create.goal = Some(issue.title);
                        }
                        spec.issue = Some(issue.url);
                    }
                    Err(e) => {
                        let result = Err(RpcError::new(ErrorCode::Invalid, e));
                        let _ = tx.send(HubMsg::WorktreeReady { client, id, create: Box::new(create), result, setup: None });
                        return;
                    }
                }
            }
            let mut result = worktree::create(&create.cwd, &spec, &root, &hint).await;
            if result.is_ok() {
                for repo in &also {
                    match worktree::create(repo, &spec, &root, &hint).await {
                        Ok(made) => create.linked.push(made.path),
                        Err(e) => {
                            result = Err(RpcError::new(e.code, format!("{}: {}", std::path::Path::new(repo).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default(), e.message)));
                            break;
                        }
                    }
                }
            }
            // what it needs before anyone works in it: the checkout's ignored files, then its setup.
            let mut setup = None;
            if let Ok(made) = &result {
                if create.goal.as_deref().is_none_or(|g| g.trim().is_empty()) && create.prompt.as_deref().is_none_or(|p| p.trim().is_empty()) {
                    create.goal = made.title.clone();
                }
                let (ws, repo) = (std::path::PathBuf::from(&made.path), std::path::PathBuf::from(&made.repo));
                let scripts = {
                    let (ws, repo) = (ws.clone(), repo.clone());
                    tokio::task::spawn_blocking(move || crate::setup::load(&ws, &repo)).await.unwrap_or_default()
                };
                crate::setup::copy_files(&repo, &ws, &scripts.copy).await;
                setup = scripts.setup;
            }
            let _ = tx.send(HubMsg::WorktreeReady { client, id, create: Box::new(create), result, setup });
        });
    }

    fn create_session(&mut self, c: Create, cwd: String, wt: Option<WorktreeInfo>) -> Result<Response, RpcError> {
        let now = now_ms();
        let id = SessionId::new();
        let given = c.goal.as_deref().is_some_and(|g| !g.trim().is_empty());
        let goal = c
            .goal
            .filter(|g| !g.trim().is_empty())
            .or_else(|| c.prompt.as_deref().map(crate::activity::truncate).filter(|g| !g.is_empty()))
            .unwrap_or_else(|| "untitled".to_owned());
        // a new tab in a worktree another chat made is in that worktree too: same branch, same repository.
        let wt = wt.or_else(|| self.sessions.values().find(|l| l.state.meta.cwd == cwd).and_then(|l| l.state.meta.worktree.clone()));
        let team = c.team.or_else(|| c.parent.and_then(|p| self.sessions.get(&p)).and_then(|l| l.state.meta.team.clone()));
        let meta = Meta { id, goal, cwd, worktree: wt, parent: c.parent, created_ms: now, linked_dirs: c.linked.clone(), team };
        let mut state = SessionState::new(meta);
        state.model = c.model;
        // no model asked for: tessel's own default, the first in the loadout,
        // as it runs there. never the agent's, which it would pick otherwise.
        self.default_model(&mut state);
        let mut fork_from = None;
        if let Some(f) = c.fork {
            state.effort = f.effort;
            state.fast = f.fast;
            state.permission_mode = f.permission_mode;
            state.seed_items(f.items);
            // in another folder the agent looks for its conversations somewhere else: put a copy there.
            if f.from_cwd != state.meta.cwd
                && let Err(e) = copy_conversation(&f.agent_id, &state.meta.cwd)
            {
                eprintln!("tesseld: forking {}: {e}", f.agent_id);
            }
            fork_from = Some((f.agent_id, f.at));
        }
        let named_from = (!given && fork_from.is_none()).then(|| state.meta.goal.clone()).filter(|g| g != "untitled");
        self.store.save(state.persisted(), state.items().to_vec());
        self.sessions.insert(
            id,
            Live { state, agent: None, generation: 0, last_summary: None, interrupt_deadline: None, restart_when_idle: false, fork_from },
        );
        if let (Some(was), Some(prompt)) = (named_from, c.prompt.as_deref().filter(|p| !p.trim().is_empty())) {
            self.name_session(id, was, prompt.to_owned());
        }
        self.publish_summary(id, now);
        if let Some(t) = c.task.as_ref().and_then(|t| self.tasks.get_mut(t)) {
            t.session = Some(id);
        }
        let prompt = c.prompt.unwrap_or_default();
        if !prompt.trim().is_empty() || !c.attachments.is_empty() {
            // the session exists either way; a failed first send is reported in it.
            if let Err(e) = self.send_user(id, c.cmd_id, prompt, c.attachments) {
                eprintln!("tesseld: first message for {id}: {e}");
            }
        }
        let summary = self.stamp(self.sessions[&id].state.summary(now_ms()));
        let response = Response::Session { summary };
        self.remember(c.cmd_id, response.clone());
        Ok(response)
    }

    /// a session with no model gets tessel's default: the loadout's first, with
    /// its effort and speed.
    fn default_model(&self, state: &mut SessionState) {
        if state.model.is_some() {
            return;
        }
        if let Some(f) = self.settings.models.first() {
            state.model = Some(f.model.clone());
            state.effort = f.effort.clone();
            state.fast = f.fast;
        }
    }

    /// change which folders a session may work in. a running agent only
    /// learns its folders when it starts, so it is restarted once idle.
    fn relink(&mut self, session: SessionId, input: Input) -> Result<Response, RpcError> {
        self.apply(session, input)?;
        if let Some(live) = self.sessions.get_mut(&session)
            && live.agent.is_some()
        {
            live.restart_when_idle = true;
        }
        Ok(Response::Ack)
    }

    pub(super) fn send_user(&mut self, session: SessionId, cmd_id: Uuid, text: String, attachments: Vec<Attachment>) -> Result<(), RpcError> {
        if text.trim() == tessel_proto::SUM_UP {
            return self.send_as_is(session, cmd_id, text, attachments);
        }
        let said = !text.trim().is_empty() || !attachments.is_empty();
        let text = if said { self.with_its_brief(session, text) } else { text };
        let text = self.with_the_thread(session, text);
        self.send_as_is(session, cmd_id, text, attachments)
    }

    pub(super) fn send_as_is(&mut self, session: SessionId, cmd_id: Uuid, text: String, attachments: Vec<Attachment>) -> Result<(), RpcError> {
        if text.trim().is_empty() && attachments.is_empty() {
            return Err(RpcError::new(ErrorCode::Invalid, "empty message"));
        }
        // refuse what the agent can't read before anything is sent, so a
        // message never arrives missing the file it talks about.
        if let Some(bad) = attachments.iter().find(|a| !a.is_supported()) {
            let why = format!("{} can't be attached. pictures and PDFs can; for anything else, mention its path", bad.name);
            return Err(RpcError::new(ErrorCode::Invalid, why));
        }
        // the files as they are before this message, so its turn can be taken back.
        if let Some(cwd) = self.sessions.get(&session).map(|l| l.state.meta.cwd.clone()) {
            let at = now_ms();
            tokio::spawn(async move {
                let _ = crate::checkpoint::take(Path::new(&cwd), session, at).await;
            });
        }
        // a chat started empty (a new tab) is called what you first say to it.
        if self.sessions.get(&session).is_some_and(|l| l.state.meta.goal == "untitled") {
            let goal = crate::activity::truncate(text.trim());
            if !goal.is_empty() {
                self.apply(session, Input::SetGoal { goal: goal.clone() })?;
                self.name_session(session, goal, text.clone());
            }
        }
        self.ensure_process(session)?;
        let live = self.sessions.get(&session).ok_or_else(|| not_found(session))?;
        if let Some(agent) = &live.agent {
            agent.send_user(&text, &attachments);
        }
        let names = attachments.into_iter().map(|a| a.name).collect();
        self.apply(session, Input::UserSent { item_id: ItemId(format!("user/{cmd_id}")), text, attachments: names })?;
        self.dont_carry_on(session);
        self.unarchive(session);
        Ok(())
    }

    /// make sure an agent process exists for this session, starting (or
    /// resuming) one if not. reaping and crash recovery both lead here.
    fn ensure_process(&mut self, session: SessionId) -> Result<(), RpcError> {
        if self.sessions.get(&session).is_some_and(|l| l.agent.is_some()) {
            return Ok(());
        }
        // the agent knows its workspace's ports and names, as its terminals do,
        // and which chat it is: everything it starts carries that, so what it
        // leaves running can be found and stopped (see `procs`).
        let mut workspace_env = self.workspace_env(session);
        if self.is_foreman(session) {
            workspace_env.retain(|(k, _)| k != "TESSEL_PORT");
        }
        if let Some(t) = self.tasks.values().find(|t| t.session == Some(session) && !t.plan) {
            workspace_env.push(("TESSEL_TASK".into(), t.id.clone()));
            let look = self.sessions.get(&session).map(|l| crate::rules::config(Path::new(&l.state.meta.cwd)).look).unwrap_or_default();
            workspace_env.push(("TESSEL_PICTURES".into(), look.join("\n")));
            if tessel_proto::shell::suite_is_its_job(&t.spec) {
                workspace_env.push(("TESSEL_SUITE_MINE".into(), "1".into()));
            }
        }
        let team = self.team_of(session)?;
        let limits = team.as_ref().and_then(|(t, _)| t.access.clone());
        let guard = self.support_guard(session).or_else(|| team.as_ref().and_then(|(t, by)| crate::team::guard(t, by.as_deref())));
        let light = guard.is_none() && team.as_ref().is_some_and(|(t, _)| t.light);
        let lean = match &guard {
            Some(_) => Some(tessel_proto::LeanSetup { effort: None, web: limits.as_ref().is_none_or(|l| l.web), subagents: false, talks: false }),
            None if light => Some(tessel_proto::LeanSetup { effort: None, web: true, subagents: true, talks: true }),
            None => self.tasks.values().find(|t| t.session == Some(session)).and_then(|t| self.settings.lean_for(if t.plan { "plan" } else if tessel_proto::task::hands_on(&t.spec) { "page" } else { "build" })),
        };
        if self.support_guard(session).is_some() && let Some(k) = self.support_kubeconfig() {
            workspace_env.push(("KUBECONFIG".into(), k));
        }
        let looks = self.cluster_login(session);
        if let Some(k) = &looks {
            workspace_env.push(("KUBECONFIG".into(), k.clone()));
        }
        if guard.is_some() && (self.cfg.tools_bin.is_none() || !self.settings.agent_tools) {
            return Err(RpcError::new(ErrorCode::Conflict, "this agent has limits, and tessel keeps them with its agent tools: turn those on in settings"));
        }
        workspace_env.push(("TESSEL_SESSION".into(), session.to_string()));
        self.prefixed.remove(&session);
        // visual mode: every shell the agent starts goes through `tessel-shell`,
        // which shows its own Bash commands in a terminal as they run.
        if self.sessions.get(&session).is_some_and(|l| l.state.visual)
            && let Some(prefix) = self.cfg.tools_bin.as_deref().and_then(|bin| shell_prefix(&self.cfg.paths.home, bin))
        {
            if let Some(theirs) = std::env::var_os("CLAUDE_CODE_SHELL_PREFIX").filter(|p| !p.is_empty()) {
                workspace_env.push(("TESSEL_SHELL_PREFIX_NEXT".into(), theirs.to_string_lossy().into_owned()));
            }
            workspace_env.push(("CLAUDE_CODE_SHELL_PREFIX".into(), prefix.to_string_lossy().into_owned()));
            self.prefixed.insert(session);
            workspace_env.push(("TESSEL_HOME".into(), self.cfg.paths.home.to_string_lossy().into_owned()));
        }
        let (cwd0, repo0) = self.sessions.get(&session).map(|l| (l.state.meta.cwd.clone(), l.state.meta.worktree.as_ref().map_or_else(|| l.state.meta.cwd.clone(), |w| w.repo.clone()))).ok_or_else(|| not_found(session))?;
        let (egress_env, sandbox) = match self.egress_for(session, &cwd0, &repo0) {
            Ok(way) => way,
            Err(why) => {
                self.say_in(session, &why);
                return Err(RpcError::new(ErrorCode::Conflict, why));
            }
        };
        self.say_what_waits(session);
        if self.tasks.values().any(|t| t.walk && t.session == Some(session)) {
            crate::worktree::own_target(Path::new(&cwd0), Path::new(&repo0));
        } else {
            workspace_env.extend(crate::worktree::shared_build(Path::new(&cwd0), Path::new(&repo0)));
        }
        let tmp = if sandbox.is_none() { self.run_tmp(session) } else { None };
        if let Some(tmp) = &tmp {
            workspace_env.push(("TMPDIR".into(), tmp.to_string_lossy().into_owned()));
        }
        workspace_env.extend(egress_env);
        let tasked = self.tasks.values().any(|t| t.session == Some(session));
        let brief = self.foreman_note(session) + &self.team_note(session, team.as_ref()) + tmp.map_or("", |_| rest::TMP_NOTE) + if tasked || guard.is_some() { "" } else { crate::design::line(Path::new(&cwd0)) };
        let joined = self.connections_give(session);
        let ask: Vec<String> = joined.iter().map(|id| connected::all_of(id)).chain(self.dm_asks(session)).chain(looks.iter().flat_map(|_| foreman::support_asks(&self.cfg.paths.home))).collect();
        let foreman = self.is_foreman(session).then(|| if self.is_everywhere(session) { "everywhere" } else { "here" });
        let live = self.sessions.get_mut(&session).ok_or_else(|| not_found(session))?;
        let cwd = live.state.meta.cwd.clone();
        if !Path::new(&cwd).is_dir() {
            return Err(RpcError::new(ErrorCode::Conflict, format!("{cwd} no longer exists")));
        }
        // a session from before there was a default, or made without one: it gets it now.
        if live.state.model.is_none()
            && let Some(f) = self.settings.models.first()
        {
            live.state.model = Some(f.model.clone());
            live.state.effort = live.state.effort.clone().or_else(|| f.effort.clone());
            live.state.fast = live.state.fast || f.fast;
        }
        let known = live.state.agent_session_id.clone();
        // a fork's first start carries on from its parent's conversation under a new id.
        let fork = known.is_none().then(|| live.fork_from.clone()).flatten();
        let resume_at = fork.as_ref().and_then(|(_, at)| at.clone());
        // a fork from before the very first message has nothing to carry on from.
        let fork = fork.filter(|(_, at)| at.as_deref() != Some(FROM_THE_START)).map(|(id, _)| id);
        let opts = SpawnOpts {
            cwd: cwd.into(),
            resume: known.is_some() || fork.is_some(),
            fork: fork.is_some(),
            resume_at: resume_at.filter(|at| at != FROM_THE_START && fork.is_some()),
            agent_session_id: known.or(fork).unwrap_or_else(|| session.to_string()),
            model: live.state.model.clone(),
            permission_mode: live.state.permission_mode.clone(),
            effort: live.state.effort.clone(),
            fast: live.state.fast, no_comments: self.settings.no_comments,
            visual: live.state.visual,
            add_dirs: live.state.meta.linked_dirs.iter().map(Into::into).collect(),
            env: workspace_env,
            sandbox,
            lean,
            raw_log: Some(self.cfg.paths.raw_log(&session)),
            tools: self.cfg.tools_bin.as_ref().filter(|_| self.settings.agent_tools).map(|bin| {
                let profile = crate::profile::load(&self.cfg.paths.home);
                let profile = if light { tessel_proto::profile::Profile { mcp: Vec::new(), claude_servers: false, ..profile } } else { profile };
                let own = if profile.claude_servers { self.own_fresh().or_else(|| self.own_stale()).unwrap_or_default() } else { Vec::new() };
                self.want_own();
                tessel_agent::backend::AgentTools {
                    command: bin.clone(),
                    env: [
                        ("TESSEL_SESSION".to_owned(), session.to_string()),
                        ("TESSEL_HOME".to_owned(), self.cfg.paths.home.to_string_lossy().into_owned()),
                    ]
                    .into_iter()
                    .chain(team.as_ref().map(|(t, _)| ("TESSEL_TEAM".to_owned(), t.id.clone())))
                    .chain(foreman.map(|f| ("TESSEL_FOREMAN".to_owned(), f.to_owned())))
                    .collect(),
                    note: format!("{}{brief}", profile.note()),
                    servers: profile.mcp.iter().filter(|m| !m.slug().is_empty() && !joined.contains(&m.slug()) && limits.as_ref().is_none_or(|l| l.servers.contains_key(&m.slug()))).map(|m| (m.slug(), m.config())).chain(joined.iter().map(|id| (connected::server(id), serde_json::json!({"type": "stdio", "command": bin, "args": ["mcp", id], "env": {"TESSEL_SESSION": session.to_string(), "TESSEL_HOME": self.cfg.paths.home}})))).collect(),
                    found: own.into_iter().filter(|o| o.found.usable() && !joined.contains(&o.found.name) && limits.as_ref().is_none_or(|l| l.servers.contains_key(&o.found.name))).map(|o| (o.found.name, o.config)).collect(),
                    guard: guard.clone(),
                    ask,
                }
            }),
        };
        let spawned = self
            .backend
            .spawn(opts)
            .map_err(|e| RpcError::new(ErrorCode::Internal, format!("could not start the agent: {e:#}")))?;
        self.wire_agent(session, spawned);
        self.tell_allowed(session);
        self.apply(session, Input::Spawning)?;
        Ok(())
    }

    /// a running agent, now this session's: its output comes to the hub.
    fn wire_agent(&mut self, session: SessionId, spawned: tessel_agent::Spawned) {
        let Some(live) = self.sessions.get_mut(&session) else { return };
        live.generation += 1;
        live.restart_when_idle = false;
        let generation = live.generation;
        if let Some(pid) = spawned.agent.pid() {
            crate::orphans::record(&self.cfg.paths.session_dir(&session), pid);
        }
        live.agent = Some(spawned.agent);
        let tx = self.tx.clone();
        let mut output = spawned.output;
        tokio::spawn(async move {
            while let Some(out) = output.recv().await {
                if tx.send(HubMsg::Agent { session, generation, output: out }).is_err() {
                    return;
                }
            }
            let _ = tx.send(HubMsg::AgentDrained { session, generation });
        });
    }

    fn agent_output(&mut self, session: SessionId, generation: u64, output: AgentOutput) {
        let Some(live) = self.sessions.get_mut(&session) else { return };
        if live.generation != generation {
            return;
        }
        match output {
            AgentOutput::Alive => {
                let _ = self.apply(session, Input::Alive);
            }
            AgentOutput::Events(events) => {
                let turns: Vec<tessel_proto::TurnUsage> = events.iter().filter_map(|e| match e {
                    AgentEvent::TurnFinished { usage: Some(u), .. } => Some(*u),
                    _ => None,
                }).collect();
                for ev in events {
                    // the account's limits, as any of its agents last heard them: everyone's.
                    if let AgentEvent::RateLimit { windows, .. } = &ev {
                        self.usage_heard(windows);
                    }
                    // its tool servers are still connecting as it starts: ask again in a bit.
                    if let AgentEvent::Init { mcp_servers, .. } = &ev
                        && mcp_servers.iter().any(|m| m.status == "pending")
                    {
                        let tx = self.tx.clone();
                        tokio::spawn(async move {
                            for wait in [3, 9] {
                                tokio::time::sleep(Duration::from_secs(wait)).await;
                                if tx.send(HubMsg::RecheckMcp { session, generation }).is_err() {
                                    return;
                                }
                            }
                        });
                    }
                    let mut ev = ev;
                    if let AgentEvent::PermissionRequested { request } = &mut ev
                        && let Some(decision) = self.connection_asked(session, request).or_else(|| self.dm_answers(session, request))
                    {
                        if let Some(agent) = self.sessions.get(&session).and_then(|l| l.agent.as_ref()) {
                            agent.answer(request, &decision);
                        }
                        continue;
                    }
                    match &ev {
                        AgentEvent::PermissionRequested { request } if self.glances(session, generation, request) => continue,
                        AgentEvent::PermissionCancelled { request_id } if self.glancing.remove(&(session, request_id.clone())).is_some() => continue,
                        AgentEvent::TurnFinished { .. } => self.glancing.retain(|(s, _), _| *s != session),
                        _ => {}
                    }
                    let _ = self.apply(session, Input::Agent(ev));
                }
                for u in turns {
                    self.meter_session(session, &u, false);
                }
            }
            AgentOutput::Exited { code } => {
                live.agent = None;
                live.interrupt_deadline = None;
                self.glancing.retain(|(s, _), _| *s != session);
                crate::orphans::clear(&self.cfg.paths.session_dir(&session));
                let _ = self.apply(session, Input::Agent(AgentEvent::Exited { code }));
                self.drop_tmp(session);
                self.connection_yes_over(session);
            }
        }
    }

    // ---- state changes -----------------------------------------------------

    pub(super) fn start_proof(&mut self, session: SessionId, anyway: bool, only_if_changed: bool) {
        if let Some(why) = self.chat_shut(session) {
            self.hold_shut(session, &why);
            return;
        }
        let Some(live) = self.sessions.get(&session) else { return };
        let ws = std::path::PathBuf::from(&live.state.meta.cwd);
        let root = live.state.meta.worktree.as_ref().map_or_else(|| ws.clone(), |w| std::path::PathBuf::from(&w.repo));
        let said: Vec<String> = live
            .state
            .items()
            .iter()
            .filter_map(|i| match &i.body {
                tessel_proto::ItemBody::User { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        let said = said.into_iter().rev().take(4).rev().collect();
        let task = self.tasks.values().find(|t| t.session == Some(session)).map(crate::board::own_part);
        let ask = crate::proof::Ask { goal: live.state.meta.goal.clone(), task, said };
        let last = live.state.proof.as_ref().map(|p| p.fingerprint.clone());
        let focus = live.state.proof.as_ref().filter(|_| self.tasks.values().any(|t| t.session == Some(session) && t.attempts > 0)).and_then(crate::proof::focus_after);
        let task_id = self.tasks.values().find(|t| t.session == Some(session)).map(|t| t.id.clone());
        let lands = task_id.as_deref().and_then(|id| self.lands_of(id)).is_some_and(|l| crate::board::parse_land(&l) != crate::board::Land::Keep);
        let all = task_id.as_ref().is_some_and(|id| self.check_all.remove(id));
        let live = &self.sessions[&session];
        let later = live.state.proof.as_ref().filter(|_| lands && !all && !anyway).map(|p| crate::proof::slow_ones(p, self.cfg.slow_ms)).unwrap_or_default();
        self.proving.insert(session);
        let trying = self.tries.remove(&session);
        let room = crate::proof::room(&self.usage, (now_ms() / 1000) as i64, anyway);
        let places = crate::proof::Places {
            holdouts: Some(crate::rules::holdouts(&self.cfg.paths.home, &root)),
            shots: Some(self.cfg.paths.home.join("shots").join(session.to_string())),
            check_model: self.settings.role("check"),
            look_model: self.settings.role("look"),
            test_model: self.settings.role("test"),
            home: std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()),
            tessel_home: self.cfg.paths.home.clone(),
            no_comments: self.settings.no_comments,
            check_lean: self.settings.lean_for("check"),
            look_lean: self.settings.lean_for("look"),
            test_lean: self.settings.lean_for("test"),
            focus,
            also: self
                .tasks
                .values()
                .find(|t| t.session == Some(session))
                .map(|t| t.also.iter().filter_map(|a| Some((std::path::Path::new(&a.repo).file_name()?.to_string_lossy().into_owned(), std::path::PathBuf::from(a.ws.as_ref()?), std::path::PathBuf::from(&a.repo)))).collect())
                .unwrap_or_default(),
            port: self.ports.of(&live.state.meta.cwd),
            pages: live.state.items().iter().rev().find_map(|i| match &i.body {
                tessel_proto::ItemBody::Text { text, .. } if !text.trim().is_empty() => Some(crate::proof::pages_said(text)),
                _ => None,
            }).unwrap_or_default(),
            accept: self.tasks.values().find(|t| t.session == Some(session)).map(|t| t.accept.clone()).unwrap_or_default(),
            strict: crate::board::factory(&root).decides_itself,
            screen: cfg!(target_os = "linux"),
            taste: crate::board::taste(&self.cfg.paths.home),
            later,
            suites_last: lands && !all && !anyway,
            settled: task_id.as_deref().map(|id| crate::proof::settled_at(&self.cfg.paths.home, id)),
            patience_ms: self.cfg.slow_ms.min(crate::proof::PATIENCE_MS),
            helpers: self.helpers(),
            trying,
        };
        let (tx, backend) = (self.tx.clone(), self.backend.clone());
        let job = tokio::spawn(async move {
            if only_if_changed {
                let same = match crate::proof::change(&ws).await {
                    Ok(c) => c.diff.trim().is_empty() || last.as_deref() == Some(c.fingerprint().as_str()),
                    Err(_) => true,
                };
                if same {
                    let _ = tx.send(HubMsg::ProofIdle { session });
                    return;
                }
            }
            let tell = move |p: &tessel_proto::proof::Proof| {
                let _ = tx.send(HubMsg::Proof { session, proof: Box::new(p.clone()) });
            };
            crate::proof::prove(backend, ws, root, places, ask, room, now_ms, tell).await;
        });
        let jobs = self.proof_jobs.entry(session).or_default();
        jobs.retain(|j| !j.is_finished());
        jobs.push(job.abort_handle());
    }

    pub(super) fn cancel_proof(&mut self, session: SessionId) {
        for job in self.proof_jobs.remove(&session).unwrap_or_default() {
            job.abort();
        }
        self.proving.remove(&session);
    }

    fn maybe_auto_prove(&mut self, session: SessionId) {
        let Some(live) = self.sessions.get(&session) else { return };
        if self.proving.contains(&session) || !live.state.pending().is_empty() {
            return;
        }
        let ws = std::path::Path::new(&live.state.meta.cwd);
        let root = live.state.meta.worktree.as_ref().map_or_else(|| ws.to_path_buf(), |w| std::path::PathBuf::from(&w.repo));
        if crate::rules::config(&root).auto {
            self.start_proof(session, false, true);
        }
    }

    fn apply(&mut self, session: SessionId, input: Input) -> Result<(), RpcError> {
        let now = now_ms();
        let live = self.sessions.get_mut(&session).ok_or_else(|| not_found(session))?;
        let (was_open, was_settled) = (live.state.turn_open(), live.state.settled());
        if matches!(input, Input::Agent(AgentEvent::TurnFinished { .. })) {
            live.interrupt_deadline = None;
        }
        let fx = live.state.apply(input, now);
        let ended = !live.state.turn_open();
        let done = !was_settled && live.state.settled();
        if ended {
            live.interrupt_deadline = None;
        }
        self.after(session, fx, now);
        if ended && self.asks.keys().any(|(s, _)| *s == session) {
            self.let_go_of_asks(session, None, "the turn ended before it was answered");
        }
        let in_slack = self.asked_by.contains_key(&session);
        if in_slack {
            self.support_progress(session, done);
            self.support_permits(session);
        }
        if (!in_slack || self.in_a_dm(session)) && ((was_open && ended) || done) {
            let held = self.turn_met_limit(session);
            if !held && self.deliver_queued(session) {
                return Ok(());
            }
            if done && !held {
                self.lead_answered(session);
            }
            if done {
                self.page_turned(session);
            }
            if done && !self.task_turn_ended(session) && !held {
                self.maybe_auto_prove(session);
            }
        }
        Ok(())
    }

    fn after(&mut self, session: SessionId, fx: Effects, now: Millis) {
        let Some(live) = self.sessions.get(&session) else { return };
        let persist = !fx.upserts.is_empty() || fx.pending_changed || fx.summary_changed;
        if persist {
            self.store.save(live.state.persisted(), fx.upserts.clone());
        }
        let pending = fx.pending_changed.then(|| live.state.pending().to_vec());
        let watching: Vec<ClientId> =
            self.clients.iter().filter(|(id, c)| c.detail.contains(&session) && self.hears(**id, session)).map(|(id, _)| *id).collect();
        for client in watching {
            for item in &fx.upserts {
                self.send(client, Envelope::Ev { ev: Event::ItemUpserted { session, item: item.clone() } });
            }
            for d in &fx.deltas {
                let ev = Event::ItemDelta { session, item_id: d.item_id.clone(), offset: d.offset, text: d.text.clone() };
                self.send(client, Envelope::Ev { ev });
            }
            if let Some(pending) = &pending {
                self.send(client, Envelope::Ev { ev: Event::PendingChanged { session, pending: pending.clone() } });
            }
        }
        if persist {
            self.publish_summary(session, now);
        }
        self.mirror_from_events(session, &fx.upserts);
        self.watch_runs(session);
    }

    /// tell subscribers about a session's summary, but only if it changed.
    fn publish_summary(&mut self, session: SessionId, now: Millis) {
        let Some(summary) = self.sessions.get(&session).map(|l| l.state.summary(now)) else { return };
        let summary = self.stamp(summary);
        let Some(live) = self.sessions.get_mut(&session) else { return };
        if live.last_summary.as_ref() == Some(&summary) {
            return;
        }
        live.last_summary = Some(summary.clone());
        self.broadcast_summary_event(Event::SessionUpdated { summary }, Some(session));
    }

    fn broadcast_summary_event(&mut self, ev: Event, session: Option<SessionId>) {
        let targets: Vec<ClientId> = self
            .clients
            .iter()
            .filter(|(_, c)| c.ready && (c.summary || session.is_some_and(|s| c.detail.contains(&s))))
            .filter(|(id, _)| self.hears_event(**id, &ev))
            .map(|(id, _)| *id)
            .collect();
        for client in targets {
            self.send(client, Envelope::Ev { ev: ev.clone() });
        }
    }

    fn ask_person(&mut self, client: ClientId, id: u64, session: SessionId, form: serde_json::Value) -> Option<Result<Response, RpcError>> {
        const TYPES: [&str; 5] = ["text", "long", "select", "multiselect", "toggle"];
        if !self.sessions.contains_key(&session) {
            return Some(Err(not_found(session)));
        }
        let Some(fields) = form.get("fields").and_then(serde_json::Value::as_array).filter(|f| !f.is_empty()) else {
            return Some(Err(RpcError::new(ErrorCode::Invalid, "an ask needs fields: [{id, label, type?, options?}]")));
        };
        let mut seen = HashSet::new();
        for f in fields {
            let fid = f.get("id").and_then(serde_json::Value::as_str).unwrap_or("");
            let kind = f.get("type").and_then(serde_json::Value::as_str).unwrap_or("text");
            if fid.is_empty() || f.get("label").and_then(serde_json::Value::as_str).is_none_or(str::is_empty) {
                return Some(Err(RpcError::new(ErrorCode::Invalid, "every field needs an id and a label")));
            }
            if !seen.insert(fid.to_owned()) {
                return Some(Err(RpcError::new(ErrorCode::Invalid, format!("two fields are called {fid}"))));
            }
            if !TYPES.contains(&kind) {
                return Some(Err(RpcError::new(ErrorCode::Invalid, format!("{fid}: \"{kind}\" isn't a field type. types: {}", TYPES.join(", ")))));
            }
            if matches!(kind, "select" | "multiselect") && f.get("options").and_then(serde_json::Value::as_array).is_none_or(Vec::is_empty) {
                return Some(Err(RpcError::new(ErrorCode::Invalid, format!("{fid} is a {kind}, so it needs options"))));
            }
        }
        let surface = format!("{}{}", crate::reducer::ASKED, now_ms());
        let node = serde_json::json!({"k": "form", "id": "form", "p": {
            "title": form.get("title").cloned().unwrap_or(serde_json::Value::Null),
            "note": form.get("note").cloned().unwrap_or(serde_json::Value::Null),
            "submit": form.get("submit").and_then(serde_json::Value::as_str).unwrap_or("Continue"),
            "fields": fields,
        }});
        if let Err(e) = self.apply(session, Input::Surface(tessel_proto::surface::SurfaceOp::Put { surface: surface.clone(), node, region: "inline".into() })) {
            return Some(Err(e));
        }
        self.asks.insert((session, surface), (client, id));
        self.mark_asking(session, true);
        None
    }

    fn ask_answered(&mut self, by: ClientId, session: SessionId, surface: String, answers: serde_json::Value) -> Result<Response, RpcError> {
        let key = (session, surface.clone());
        if self.people_asks.contains_key(&key) {
            self.only_a_person(by)?;
        }
        let Some((client, id)) = self.asks.remove(&(session, surface.clone())) else {
            return Err(RpcError::new(ErrorCode::Conflict, "that question isn't waiting any more"));
        };
        let props = serde_json::json!({"answered": true, "answers": answers});
        let _ = self.apply(session, Input::Surface(tessel_proto::surface::SurfaceOp::Set { surface, element: String::new(), props }));
        let answer = match self.people_asks.remove(&key) {
            Some(profile) if answers["ok"] == allowed_state::CHANGE_IT => self.set_profile(profile),
            Some(_) => Err(RpcError::new(ErrorCode::Conflict, "they'd rather leave it as it is")),
            None => Ok(Response::Answered { answers }),
        };
        self.respond(client, id, answer);
        self.mark_asking(session, false);
        Ok(Response::Ack)
    }

    fn let_go_of_asks(&mut self, session: SessionId, client: Option<ClientId>, why: &str) {
        let gone: Vec<(SessionId, String)> = self.asks.iter().filter(|((s, _), (c, _))| *s == session || client == Some(*c)).map(|(k, _)| k.clone()).collect();
        for key in gone {
            self.people_asks.remove(&key);
            if let Some((c, i)) = self.asks.remove(&key) {
                self.respond(c, i, Err(RpcError::new(ErrorCode::Conflict, why)));
            }
            let _ = self.apply(key.0, Input::Surface(tessel_proto::surface::SurfaceOp::Set { surface: key.1, element: String::new(), props: serde_json::json!({"closed": true}) }));
        }
    }

    fn mark_asking(&mut self, session: SessionId, asking: bool) {
        use tessel_proto::StepState;
        let ids: Vec<SessionId> = self
            .runs
            .iter()
            .filter(|(_, r)| !r.run.done() && r.run.steps.get(r.run.at).is_some_and(|s| s.session == Some(session) && matches!(s.state, StepState::Working | StepState::Asking)))
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            if let Some(rl) = self.runs.get_mut(&id) {
                rl.run.steps[rl.run.at].state = if asking { StepState::Asking } else { StepState::Working };
            }
            self.sync_run(id);
        }
    }

    fn workflow_options(
        &mut self,
        client: ClientId,
        id: u64,
        workflow: String,
        input: String,
        picked: std::collections::BTreeMap<String, tessel_proto::Pick>,
        cwd: Option<String>,
        fresh: bool,
    ) -> Option<Result<Response, RpcError>> {
        use tessel_proto::Options;
        let Some(w) = crate::workflow::find(&self.cfg.paths.home, cwd.as_deref().map(Path::new), &workflow) else {
            return Some(Err(RpcError::new(ErrorCode::NotFound, format!("there's no workflow {workflow}"))));
        };
        let Some(field) = w.inputs.iter().find(|i| i.id == input) else {
            return Some(Err(RpcError::new(ErrorCode::NotFound, format!("{} has no input {input}", w.name))));
        };
        let (key, keep) = match &field.options {
            Some(Options::Tool { server, tool, args, keep_secs, .. }) => (format!("{server}.{tool} {}", crate::workflow::render_json(args, &picked)), *keep_secs),
            Some(Options::Ask { ask, keep_secs }) => (format!("ask {}", crate::workflow::render(ask, &picked, &HashMap::new())), *keep_secs),
            Some(Options::List { choices }) => return Some(Ok(Response::Choices { choices: choices.clone() })),
            _ => return Some(Ok(Response::Choices { choices: Vec::new() })),
        };
        if !fresh
            && let (Some(k), Some((at, c))) = (keep, self.choices_kept.get(&key))
            && now_ms().saturating_sub(*at) < k * 1000
        {
            return Some(Ok(Response::Choices { choices: c.clone() }));
        }
        let tx = self.tx.clone();
        let keep = keep.map(|_| key);
        match field.options.clone() {
            Some(Options::Tool { server, tool, args, label, value, .. }) => {
                let args = crate::workflow::render_json(&args, &picked);
                let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_default();
                let cwd = cwd.map(std::path::PathBuf::from);
                tokio::spawn(async move {
                    let result = async {
                        let s = crate::mcp::server_config(&server, &home, cwd.as_deref())?;
                        let v = crate::mcp::call(&s, &tool, args, Duration::from_secs(60)).await.map_err(|e| format!("{server}: {e}"))?;
                        Ok(crate::mcp::choices(&v, label.as_deref(), value.as_deref()))
                    }
                    .await;
                    let _ = tx.send(HubMsg::Choices { client, id, keep, result });
                });
            }
            Some(Options::Ask { ask, .. }) => {
                let prompt = format!(
                    "{}\n\nAnswer with only a JSON array of objects, each with \"value\" and \"label\" strings. No other words.",
                    crate::workflow::render(&ask, &picked, &HashMap::new())
                );
                let backend = self.backend.clone();
                tokio::spawn(async move {
                    let result = async {
                        let text = backend.one_shot(prompt, "haiku").await.map_err(|e| e.to_string())?;
                        let json = text.find('[').zip(text.rfind(']')).map(|(a, b)| &text[a..=b]).ok_or("the answer wasn't a list")?;
                        let v: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
                        Ok(crate::mcp::choices(&v, Some("{{label}}"), Some("{{value}}")))
                    }
                    .await;
                    let _ = tx.send(HubMsg::Choices { client, id, keep, result });
                });
            }
            _ => return Some(Ok(Response::Choices { choices: Vec::new() })),
        }
        None
    }

    fn run_workflow(&mut self, workflow: String, picked: std::collections::BTreeMap<String, tessel_proto::Pick>, cwd: Option<String>) -> Result<Response, RpcError> {
        self.run_called(workflow, picked, cwd, None, Vec::new(), crate::workflow::only_the_event())
    }

    fn run_called(&mut self, workflow: String, mut picked: std::collections::BTreeMap<String, tessel_proto::Pick>, cwd: Option<String>, caller: Option<SessionId>, chain: Vec<String>, theirs: std::collections::BTreeSet<String>) -> Result<Response, RpcError> {
        use tessel_proto::{Run, RunStep, StepState};
        let w = crate::workflow::find(&self.cfg.paths.home, cwd.as_deref().map(Path::new), &workflow).ok_or_else(|| RpcError::new(ErrorCode::NotFound, format!("there's no workflow {workflow}")))?;
        if !w.problems.is_empty() {
            return Err(RpcError::new(ErrorCode::Invalid, format!("{} needs fixing first: {}", w.name, w.problems.join("; "))));
        }
        if let Some(missing) = w.inputs.iter().find(|i| !i.optional && picked.get(&i.id).is_none_or(|p| crate::workflow::plain(&p.value).trim().is_empty())) {
            return Err(RpcError::new(ErrorCode::Invalid, format!("{} needs {}", w.name, missing.label)));
        }
        let outside = match caller {
            Some(c) => self.outside_of(c),
            None => picked.get("event").and_then(|p| p.value.get("from")).and_then(serde_json::Value::as_str).map(str::to_owned),
        };
        let by_files = match caller {
            Some(c) => self.by_files(c),
            None => picked.get("event").is_some_and(|p| p.value.get("files").is_some()),
        };
        if outside.is_some() && w.folder.as_deref().is_some_and(|f| crate::workflow::from_outside(f, &theirs)) {
            return Err(RpcError::new(ErrorCode::Invalid, format!("{}'s folder comes from what other people wrote, so it doesn't run: give it a fixed one", w.name)));
        }
        let team = self.team_for(&w)?;
        if !w.on.is_empty() && !picked.contains_key("event") {
            let time = crate::triggers::Local::at((now_ms() / 1000) as i64).stamp();
            picked.insert("event".into(), tessel_proto::Pick { value: serde_json::json!({"title": "by hand", "time": time}), label: "by hand".into() });
        }
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_default();
        let none = HashMap::new();
        let title = w.title.as_deref().map(|t| crate::workflow::render(t, &picked, &none)).map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()).unwrap_or_else(|| w.name.clone());
        let folder = match w.folder.as_deref().map(|f| crate::workflow::render(f, &picked, &none)) {
            Some(f) if f.starts_with("~/") => home.join(&f[2..]),
            Some(f) if !f.trim().is_empty() => std::path::PathBuf::from(f),
            _ if team.is_some() => std::path::PathBuf::from(&team.as_ref().expect("just checked").folder).join("runs").join(format!("{}-{}", crate::workflow::slug(&title).chars().take(48).collect::<String>().trim_end_matches('-'), &Uuid::new_v4().simple().to_string()[..4])),
            _ => home.join("tessel").join("runs").join(crate::workflow::slug(&w.name)).join(format!("{}-{}", crate::workflow::slug(&title), &Uuid::new_v4().simple().to_string()[..4])),
        };
        std::fs::create_dir_all(&folder).map_err(|e| RpcError::new(ErrorCode::Internal, format!("making {}: {e}", folder.display())))?;
        let folder = folder.to_string_lossy().into_owned();
        let create = Create { cmd_id: Uuid::new_v4(), cwd: folder.clone(), goal: Some(title), prompt: None, attachments: Vec::new(), model: w.model.clone(), parent: None, fork: None, task: None, linked: team.as_ref().map(crate::team::folders).unwrap_or_default(), team: team.as_ref().map(|t| t.id.clone()) };
        let Response::Session { summary } = self.create_session(create, folder.clone(), None)? else {
            return Err(RpcError::new(ErrorCode::Internal, "the run's chat wasn't made"));
        };
        let head = summary.id;
        if let (Some(e), Some(live)) = (&w.effort, self.sessions.get_mut(&head)) {
            live.state.effort = Some(e.clone());
        }
        let run = Run {
            workflow: w.id.clone(),
            name: w.name.clone(),
            icon: w.icon.clone(),
            steps: w.steps.iter().map(|s| RunStep { name: s.name.clone(), state: StepState::Waiting, started_ms: None, finished_ms: None, session: None, cost_usd: 0.0 }).collect(),
            at: 0,
            doc: None,
            started_ms: now_ms(),
            finished_ms: None,
            failed: None,
            head: Some(head),
            caller,
            chain,
        };
        self.runs.insert(head, RunLive { run, workflow: w, picked, texts: HashMap::new(), folder, from: 0, cost_from: 0.0, busy_seen: false, term: None, waits: None, outside, by_files, theirs });
        self.start_step(head);
        Ok(Response::Session { summary: self.stamp(self.sessions[&head].state.summary(now_ms())) })
    }

    fn start_step(&mut self, run_id: SessionId) {
        use tessel_proto::{StepDoes, StepState};
        let Some(rl) = self.runs.get(&run_id).cloned() else { return };
        if rl.run.done() {
            return;
        }
        let at = rl.run.at;
        let talks = rl.workflow.steps.get(rl.run.at).is_some_and(|s| matches!(s.does, StepDoes::Prompt(_) | StepDoes::Ask(_)));
        if talks && self.hold_step(run_id) {
            return;
        }
        let Some(step) = rl.workflow.steps.get(at).cloned() else {
            self.finish_run(run_id);
            return;
        };
        let mut session = (0..at).rev().find_map(|i| rl.run.steps[i].session).unwrap_or(run_id);
        let render = |t: &str| crate::workflow::render(t, &rl.picked, &rl.texts);
        let marked = |t: &str| match &rl.outside {
            Some(from) => crate::workflow::marked(t, &rl.picked, &rl.texts, from),
            None => render(t),
        };
        let theirs = |t: &str| rl.outside.is_some() && crate::workflow::from_outside(t, &rl.theirs);
        let file_names = |t: &str| rl.by_files && crate::workflow::mentions(t, &rl.theirs);
        const THEIRS: &str = "this step would run or open something named by what other people wrote, so it didn't: let an agent's step (prompt:) read it and do the work instead";
        let mut term = None;
        let mut message = None;
        let mut problem = None;
        let mut filed = None;
        let mut waits = None;
        match &step.does {
            StepDoes::Call(to) => match self.step_calls(run_id, to, step.with.iter().map(|(k, v)| (k.clone(), render(v))).collect(), step.with.iter().filter(|(_, v)| crate::workflow::from_outside(v, &rl.theirs)).map(|(k, _)| k.clone()).collect()) {
                Ok(run) => waits = Some(run),
                Err(e) => problem = Some(e.message),
            },
            StepDoes::Shell(t) | StepDoes::Checkup(t) if theirs(t) => problem = Some(THEIRS.into()),
            StepDoes::Shell(t) | StepDoes::Checkup(t) if file_names(t) => problem = Some("this step would put the changed files' names in a command, so it didn't run: let an agent's step (prompt:) work on them instead".into()),
            StepDoes::Task(_) if step.repo.as_deref().is_some_and(theirs) => problem = Some(THEIRS.into()),
            StepDoes::Task(title) => {
                let repo = step.repo.as_deref().map(render).unwrap_or_default();
                let spec = step.spec.as_deref().map(marked).unwrap_or_default();
                match self.task_create(repo, headline(&render(title)), spec, Vec::new(), None, true, None, false, Vec::new()) {
                    Ok(Response::Task { task }) => filed = Some(format!("Filed {}: {}", task.id, task.title)),
                    Ok(_) => {}
                    Err(e) => problem = Some(e.message),
                }
            }
            StepDoes::Checkup(repo) => match self.checkup(&render(repo), None) {
                Ok(()) => filed = Some("Started a checkup: anything broken becomes a task.".to_owned()),
                Err(e) => problem = Some(e.message),
            },
            StepDoes::Shell(cmd) => match self.open_term(Some(session), rl.folder.clone(), vec![render(cmd)], 120, 32, false) {
                Ok(info) => term = Some(info.id),
                Err(e) => problem = Some(e.message),
            },
            StepDoes::Prompt(t) | StepDoes::Ask(t) => {
                let mut text = marked(t);
                if matches!(step.does, StepDoes::Ask(_)) {
                    text.push_str(ASK_NOTE);
                }
                if step.doc {
                    text.push_str(DOC_NOTE);
                }
                if let Some(by) = &step.by {
                    match self.member_chat(run_id, at, by, step.model.clone().or_else(|| rl.workflow.model.clone())) {
                        Ok(s) => session = s,
                        Err(e) => problem = Some(e.message),
                    }
                } else if step.fresh {
                    let before: Vec<String> = rl.workflow.steps[..at].iter().filter_map(|s| rl.texts.get(&s.id).filter(|t| !t.trim().is_empty()).map(|t| format!("## {}\n\n{t}", s.name))).collect();
                    if !before.is_empty() {
                        text = format!("What was done so far:\n\n{}\n\n---\n\n{text}", before.join("\n\n"));
                    }
                    let model = step.model.clone().or_else(|| rl.workflow.model.clone());
                    let create = Create { cmd_id: Uuid::new_v4(), cwd: rl.folder.clone(), goal: Some(step.name.clone()), prompt: None, attachments: Vec::new(), model, parent: Some(run_id), fork: None, task: None, linked: self.sessions.get(&run_id).map(|l| l.state.meta.linked_dirs.clone()).unwrap_or_default(), team: None };
                    match self.create_session(create, rl.folder.clone(), None) {
                        Ok(Response::Session { summary }) => session = summary.id,
                        Ok(_) => {}
                        Err(e) => problem = Some(e.message),
                    }
                }
                if let Some(m) = step.model.as_deref().filter(|_| !step.fresh && step.by.is_none()) {
                    self.set_session_model(session, m);
                }
                if let Some(e) = step.effort.clone().or_else(|| rl.workflow.effort.clone())
                    && let Some(live) = self.sessions.get_mut(&session)
                {
                    if let Some(agent) = &live.agent {
                        agent.apply_settings(&serde_json::json!({"effortLevel": e}));
                    }
                    live.state.effort = Some(e);
                }
                message = Some(text);
            }
            StepDoes::Unknown => problem = Some("this step doesn't say what to do".into()),
        }
        let (from, cost_from) = self.sessions.get(&session).map_or((0, 0.0), |l| (l.state.items().len(), l.state.cost_usd()));
        if let Some(rl) = self.runs.get_mut(&run_id) {
            let s = &mut rl.run.steps[at];
            s.state = StepState::Working;
            s.started_ms = Some(now_ms());
            s.session = Some(waits.unwrap_or(session));
            rl.waits = waits;
            rl.from = from;
            rl.cost_from = cost_from;
            rl.busy_seen = false;
            rl.term = term;
        }
        self.sync_run(run_id);
        if let Some(text) = message.filter(|_| problem.is_none())
            && let Err(e) = self.send_user(session, Uuid::new_v4(), text, Vec::new())
        {
            problem = Some(e.message);
        }
        if let Some(p) = problem {
            self.fail_run(run_id, p);
            return;
        }
        if let Some(called) = waits.filter(|w| self.runs.get(w).is_none_or(|r| r.run.done())) {
            self.run_over(called);
        }
        if let Some(text) = filed
            && let Some(rl) = self.runs.get_mut(&run_id)
        {
            let s = &mut rl.run.steps[at];
            s.state = StepState::Done;
            s.finished_ms = Some(now_ms());
            rl.texts.insert(step.id.clone(), text);
            rl.run.at += 1;
            if rl.run.at >= rl.run.steps.len() {
                self.finish_run(run_id);
            } else {
                self.sync_run(run_id);
                self.start_step(run_id);
            }
        }
    }

    pub(super) fn name_task(&self, id: &str) {
        let Some(t) = self.tasks.get(id) else { return };
        if !self.cfg.titles {
            return;
        }
        let (backend, tx, id, was) = (self.backend.clone(), self.tx.clone(), id.to_owned(), t.title.clone());
        let said: String = t.spec.chars().take(3000).collect();
        tokio::spawn(async move {
            let ask = format!(
                "Title this task for a list of work, in 3 to 8 words: what it does, starting with a verb (Fix, Add, Find, Build…), sentence case, no quotes, no punctuation at the end. Reply with the title only.\n\nThe task:\n{said}"
            );
            let Ok(answer) = backend.one_shot(ask, "haiku").await else { return };
            if let Some(title) = crate::titles::clean(&answer) {
                let _ = tx.send(HubMsg::TaskNamed { id, was, title });
            }
        });
    }

    pub(super) fn name_session(&self, session: SessionId, was: String, said: String) {
        if !self.cfg.titles {
            return;
        }
        let backend = self.backend.clone();
        let tx = self.tx.clone();
        let said: String = said.chars().take(2000).collect();
        tokio::spawn(async move {
            let ask = format!(
                "Name this coding task in 2 to 5 words, the way someone would label it in a list: what it's about, sentence case, no quotes, no punctuation at the end, no \"Help with\". Reply with the name only.\n\nThe task:\n{said}"
            );
            let Ok(answer) = backend.one_shot(ask, "haiku").await else { return };
            let Some(goal) = crate::titles::clean(&answer).filter(|g| g.chars().count() <= 60) else { return };
            let _ = tx.send(HubMsg::Named { session, was, goal });
        });
    }

    fn set_session_model(&mut self, session: SessionId, model: &str) {
        let Some(live) = self.sessions.get(&session) else { return };
        match &live.agent {
            Some(agent) => agent.set_model(model),
            None => {
                let _ = self.apply(session, Input::SetModel { model: model.to_owned() });
            }
        }
    }

    fn watch_runs(&mut self, session: SessionId) {
        use tessel_proto::StepState;
        if self.runs.is_empty() {
            return;
        }
        let Some(live) = self.sessions.get(&session) else { return };
        let busy = !live.state.settled() || !live.state.pending().is_empty() || live.state.tasks_running() > 0;
        let mut due = Vec::new();
        for (id, rl) in self.runs.iter_mut() {
            let Some(step) = rl.run.steps.get(rl.run.at) else { continue };
            if rl.run.done() || rl.term.is_some() || rl.waits.is_some() || step.session != Some(session) || !matches!(step.state, StepState::Working | StepState::Asking) {
                continue;
            }
            if busy {
                rl.busy_seen = true;
            } else if rl.busy_seen {
                due.push(*id);
            }
        }
        for run in due {
            let _ = self.tx.send(HubMsg::RunAdvance { run });
        }
    }

    fn advance_run(&mut self, run_id: SessionId) {
        use tessel_proto::{AttentionReason, ItemBody, RunState, StepDoes, StepState};
        let Some(rl) = self.runs.get(&run_id) else { return };
        let at = rl.run.at;
        let Some(session) = rl.run.steps.get(at).and_then(|s| s.session) else { return };
        if rl.run.done() || rl.term.is_some() || rl.waits.is_some() || !rl.busy_seen {
            return;
        }
        let Some(live) = self.sessions.get(&session) else {
            self.fail_run(run_id, "its chat was deleted".into());
            return;
        };
        let state = &live.state;
        if !state.settled() || !state.pending().is_empty() || state.tasks_running() > 0 || self.carries_on(session) {
            return;
        }
        let since = state.items().get(rl.from..).unwrap_or_default();
        let text = since.iter().rev().find_map(|i| match &i.body {
            ItemBody::Text { text, .. } if i.parent.is_none() && !text.trim().is_empty() => Some(text.clone()),
            _ => None,
        });
        let asked_in_place = since.iter().any(|i| matches!(&i.body, ItemBody::Tool { tool, .. } if tool.ends_with("tessel_ask")));
        let summary = state.summary(now_ms());
        let failed = summary.run_state == RunState::Errored || summary.attention.as_ref().is_some_and(|a| a.reason == AttentionReason::Errored);
        let cost = (state.cost_usd() - rl.cost_from).max(0.0);
        let step = rl.workflow.steps[at].clone();
        let waiting_on_you = matches!(step.does, StepDoes::Ask(_)) && rl.run.steps[at].state == StepState::Working && !asked_in_place && !failed;
        let rl = self.runs.get_mut(&run_id).expect("checked above");
        let s = &mut rl.run.steps[at];
        s.cost_usd += cost;
        if waiting_on_you {
            s.state = StepState::Asking;
            rl.busy_seen = false;
            rl.cost_from += cost;
            self.sync_run(run_id);
            return;
        }
        s.finished_ms = Some(now_ms());
        if failed {
            self.fail_run(run_id, "the agent stopped with an error".into());
            return;
        }
        s.state = StepState::Done;
        let text = text.unwrap_or_default();
        if step.doc && !text.trim().is_empty() {
            let path = std::path::Path::new(&rl.folder).join(format!("{}.md", crate::workflow::slug(&rl.workflow.name)));
            match std::fs::write(&path, &text) {
                Ok(()) => rl.run.doc = Some(path.to_string_lossy().into_owned()),
                Err(e) => eprintln!("tesseld: writing {}: {e}", path.display()),
            }
        }
        let enough = crate::workflow::is_enough(&step, &text);
        rl.texts.insert(step.id.clone(), text);
        rl.run.at += 1;
        if enough {
            rl.run.steps.iter_mut().skip(rl.run.at).for_each(|s| s.state = StepState::Skipped);
            rl.run.at = rl.run.steps.len();
        }
        if session != run_id
            && let Some(seq) = self.sessions.get(&session).map(|l| l.state.seq)
        {
            let _ = self.apply(session, Input::MarkSeen { seq });
        }
        let Some(rl) = self.runs.get(&run_id) else { return };
        if rl.run.at >= rl.run.steps.len() {
            self.finish_run(run_id);
        } else {
            self.sync_run(run_id);
            self.start_step(run_id);
        }
    }

    fn run_term_exited(&mut self, term: TermId, code: i32) {
        use tessel_proto::StepState;
        let Some(run_id) = self.runs.iter().find(|(_, r)| r.term == Some(term)).map(|(id, _)| *id) else { return };
        let rl = self.runs.get_mut(&run_id).expect("just found");
        rl.term = None;
        let at = rl.run.at;
        rl.run.steps[at].finished_ms = Some(now_ms());
        if code != 0 {
            self.fail_run(run_id, format!("the command stopped with exit code {code}"));
            return;
        }
        rl.run.steps[at].state = StepState::Done;
        rl.run.at += 1;
        if rl.run.at >= rl.run.steps.len() {
            self.finish_run(run_id);
        } else {
            self.sync_run(run_id);
            self.start_step(run_id);
        }
    }

    fn finish_run(&mut self, run_id: SessionId) {
        if let Some(rl) = self.runs.get_mut(&run_id) {
            rl.run.finished_ms = Some(now_ms());
        }
        self.sync_run(run_id);
        self.run_over(run_id);
    }

    fn fail_run(&mut self, run_id: SessionId, why: String) {
        use tessel_proto::StepState;
        if let Some(rl) = self.runs.get_mut(&run_id) {
            let at = rl.run.at;
            if let Some(s) = rl.run.steps.get_mut(at) {
                s.state = StepState::Failed;
                s.finished_ms.get_or_insert(now_ms());
            }
            rl.run.failed = Some(why);
            rl.run.finished_ms = Some(now_ms());
        }
        self.sync_run(run_id);
        self.run_over(run_id);
    }

    fn sync_run(&mut self, run_id: SessionId) {
        let Some(rl) = self.runs.get(&run_id) else { return };
        if let Ok(body) = serde_json::to_string(rl) {
            self.store.save_run(run_id, body);
        }
        let run = rl.run.clone();
        if let Some(live) = self.sessions.get_mut(&run_id) {
            live.state.run = Some(run);
        }
        self.publish_summary(run_id, now_ms());
    }

    fn purge(&mut self, session: SessionId) {
        let Some(d) = self.deleted.remove(&session) else { return };
        self.store.delete(session);
        let dir = self.cfg.paths.session_dir(&session);
        tokio::spawn(async move {
            let _ = tokio::fs::remove_dir_all(dir).await;
            let at = d.meta.worktree.as_ref().map_or(d.meta.cwd.clone(), |w| w.repo.clone());
            crate::checkpoint::forget(Path::new(&at), session).await;
            if let (Some(wt), Some(_)) = (&d.meta.worktree, &d.row.kept) {
                worktree::forget_work(&wt.repo, &session.to_string()).await;
            }
        });
    }

    fn sweep_deleted(&mut self, now: Millis) {
        if self.deleted_swept.is_some_and(|t| t.elapsed() < Duration::from_secs(3600)) {
            return;
        }
        self.deleted_swept = Some(std::time::Instant::now());
        let old: Vec<SessionId> = self.deleted.values().filter(|d| now.saturating_sub(d.row.deleted_ms) > tessel_proto::KEEP_DELETED_MS).map(|d| d.meta.id).collect();
        for s in old {
            self.purge(s);
        }
    }

    fn summaries_for(&self, client: ClientId) -> Vec<SessionSummary> {
        let now = now_ms();
        let mut all: Vec<_> = self.sessions.iter().filter(|(s, _)| self.hears(client, **s)).map(|(_, l)| l).map(|l| self.stamp(l.state.summary(now))).collect();
        all.sort_by_key(|s| (s.created_ms, s.id));
        all
    }

    fn tick(&mut self) {
        self.tasks_tick();
        self.live_tick();
        self.pages_tick();
        self.threads_look();
        self.decide_for_away();
        self.decide_owned();
        self.keep_current();
        self.watch_goals();
        self.calendar_tick();
        self.triggers_tick();
        self.connections_tick();
        self.limits_tick();
        self.follows_tick();
        let now = now_ms();
        // every half a minute, while agents run, a look at what's under them:
        // so what they start is known even if it outlives them between looks.
        if self.procs_looked.elapsed() >= Duration::from_secs(30) && self.sessions.values().any(|l| l.agent.is_some()) {
            self.procs_looked = std::time::Instant::now();
            let known = self.known_procs();
            let memory = self.procs_seen.clone();
            tokio::task::spawn_blocking(move || {
                let (_, mut seen) = crate::procs::list(&known);
                // what was remembered and is still running stays remembered.
                for (pid, was) in known.seen {
                    seen.entry(pid).or_insert(was);
                }
                *memory.lock().unwrap() = seen;
            });
        }
        // signed in again (another account, a new token): every agent running starts
        // again on it once it's between turns, carrying its conversation on.
        let signed = self.sign_ins_changed_at();
        if signed != self.sign_ins_at {
            self.sign_ins_at = signed;
            for live in self.sessions.values_mut().filter(|l| l.agent.is_some()) {
                live.restart_when_idle = true;
            }
        }
        self.foremen_current();
        self.sweep_deleted(now);
        self.disk_tick();
        self.start_held();
        let reap_after = self.reap_after();
        let done = self.done_for_now();
        let ids: Vec<SessionId> = self.sessions.keys().copied().collect();
        for id in ids {
            if self.sessions.get(&id).is_some_and(|l| l.state.overslept(now)) {
                let _ = self.apply(id, Input::Overslept);
            }
            // time alone changes a summary: silence becomes "stalled".
            self.publish_summary(id, now);
            let Some(live) = self.sessions.get_mut(&id) else { continue };
            let Some(agent) = &live.agent else { continue };
            if live.interrupt_deadline.is_some_and(|d| now >= d) && live.state.turn_open() {
                // it was asked nicely and did not stop.
                live.interrupt_deadline = None;
                agent.kill();
                continue;
            }
            let s = &live.state;
            let idle = s.settled() && s.pending().is_empty() && s.summary(now).background_tasks == 0;
            if idle && (live.restart_when_idle || done.contains(&id) || now.saturating_sub(s.updated_ms) >= reap_after) {
                agent.kill();
            }
        }
        // a window that never answered: its caller is not left waiting forever.
        let late: Vec<u64> = self.ui_calls.iter().filter(|(_, c)| now >= c.deadline).map(|(k, _)| *k).collect();
        for call in late {
            if let Some(c) = self.ui_calls.remove(&call) {
                self.respond(c.client, c.id, Err(RpcError::new(ErrorCode::Internal, "the window didn't answer in time")));
            }
        }
        // a client we dropped events for is told so as soon as it has room.
        for c in self.clients.values_mut() {
            if c.lagged && c.tx.try_send(Envelope::Ev { ev: Event::Lagged }.into()).is_ok() {
                c.lagged = false;
            }
        }
    }

    // ---- talking to clients --------------------------------------------------

    fn respond(&mut self, client: ClientId, id: u64, result: Result<Response, RpcError>) {
        let env = match result {
            Ok(ok) => Envelope::Res { id, ok: Some(ok), err: None },
            Err(err) => Envelope::Res { id, ok: None, err: Some(err) },
        };
        let Some(c) = self.clients.get_mut(&client) else { return };
        // a response can't be dropped: the client is waiting on it. if there
        // is no room, the client is beyond saving; cut it loose to reconnect.
        if c.tx.try_send(env.into()).is_err() {
            c.dead = true;
        }
    }

    /// an event a client must not miss (a command for a window): sent like a response.
    fn respond_event(&mut self, client: ClientId, ev: Event) {
        let Some(c) = self.clients.get_mut(&client) else { return };
        if c.tx.try_send(Envelope::Ev { ev }.into()).is_err() {
            c.dead = true;
        }
    }

    /// windows build no events while nobody listens; tell them when that changes.
    fn tell_windows_if_watched(&mut self) {
        let watched = self.clients.values().any(|c| c.ui_kinds.is_some());
        let windows: Vec<ClientId> = self.clients.iter().filter(|(_, c)| c.window.is_some()).map(|(id, _)| *id).collect();
        for w in windows {
            self.send(w, Envelope::Ev { ev: Event::UiWatched { watched } });
        }
    }

    fn send(&mut self, client: ClientId, out: impl Into<Out>) {
        let Some(c) = self.clients.get_mut(&client) else { return };
        if c.lagged || c.stale || c.dead {
            return;
        }
        match c.tx.try_send(out.into()) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => {
                // events are droppable, but never silently: the client must
                // know its picture is stale. it resubscribes for a fresh one,
                // and attaches to its terminals again (each starts from a dump).
                c.lagged = true;
                c.stale = true;
                c.summary = false;
                c.detail.clear();
                for t in self.terms.values_mut() {
                    t.attached.remove(&client);
                }
            }
            Err(mpsc::error::TrySendError::Closed(_)) => c.dead = true,
        }
    }

    /// something every connected client hears.
    fn tell_everyone(&mut self, ev: Event) {
        let everyone: Vec<ClientId> = self.clients.iter().filter(|(id, c)| c.ready && self.hears_event(**id, &ev)).map(|(id, _)| *id).collect();
        for c in everyone {
            self.send(c, Envelope::Ev { ev: ev.clone() });
        }
    }

    fn forget_term(&mut self, term: TermId) {
        self.mirrors.retain(|_, t| *t != term);
        if let Some(t) = self.terms.remove(&term) {
            t.send(crate::term::Cmd::Quit);
            self.tell_everyone(Event::TermRemoved { term });
        }
    }

    fn remember(&mut self, cmd_id: Uuid, response: Response) {
        if self.done.insert(cmd_id, response).is_none() {
            self.done_order.push_back(cmd_id);
            if self.done_order.len() > REMEMBERED_COMMANDS
                && let Some(old) = self.done_order.pop_front()
            {
                self.done.remove(&old);
            }
        }
    }
}

/// `tessel-shell`: tesselctl by another name (a shell prefix must be one
/// bare program, and tesselctl knows by its name what it's run as). made or
/// mended under tessel's home, pointing at the tesselctl beside this daemon.
fn shell_prefix(home: &Path, tesselctl: &Path) -> Option<std::path::PathBuf> {
    let link = home.join("bin").join("tessel-shell");
    if std::fs::read_link(&link).ok().as_deref() != Some(tesselctl) {
        std::fs::create_dir_all(link.parent()?).ok()?;
        let _ = std::fs::remove_file(&link);
        if let Err(e) = std::os::unix::fs::symlink(tesselctl, &link) {
            eprintln!("tesseld: making {}: {e}", link.display());
            return None;
        }
    }
    Some(link)
}

/// what heads a mirrored command: its description in bold, then the command
/// dimmed, on one line however long it is (the full command is in the chat).
fn mirror_header(description: Option<&str>, command: &str, cols: u16, first: bool) -> String {
    let plain = |s: &str| s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>();
    let fit = |s: String, room: usize| {
        if s.chars().count() <= room {
            s
        } else {
            format!("{}…", s.chars().take(room.saturating_sub(1)).collect::<String>().trim_end())
        }
    };
    let room = (cols as usize).saturating_sub(2).max(10);
    let line = fit(format!("$ {}", plain(command.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim())), room);
    let line = if command.trim().lines().count() > 1 && !line.ends_with('…') { format!("{line} …") } else { line };
    let mut out = String::new();
    if !first {
        out.push('\n');
    }
    if let Some(d) = description.map(str::trim).filter(|d| !d.is_empty()) {
        out.push_str(&format!("\x1b[1m{}\x1b[0m\n", fit(plain(d), room)));
    }
    out.push_str(&format!("\x1b[2m{line}\x1b[0m\n"));
    out
}

fn no_term(term: TermId) -> RpcError {
    RpcError::new(ErrorCode::NotFound, format!("no terminal {term}"))
}

fn on_disk(exe: std::path::PathBuf) -> std::path::PathBuf {
    match exe.to_str().and_then(|p| p.strip_suffix(" (deleted)")) {
        Some(p) => std::path::PathBuf::from(p),
        None => exe,
    }
}

fn not_found(session: SessionId) -> RpcError {
    RpcError::new(ErrorCode::NotFound, format!("no session {session}"))
}

fn not_found_item(item: &tessel_proto::ItemId) -> RpcError {
    RpcError::new(ErrorCode::NotFound, format!("no item {item}"))
}

/// the settings file, or the defaults when there is none or it can't be read.
/// the sign-ins a mac can bring: the variable each sets, and the file under `remote/` it's kept in.
pub fn full_claude_sign_in() -> bool {
    let dir = std::env::var_os("CLAUDE_CONFIG_DIR").map(std::path::PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".claude")));
    let Some(file) = dir.map(|d| d.join(".credentials.json")) else { return false };
    std::fs::read(file)
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v["claudeAiOauth"]["scopes"].as_array().map(|s| s.iter().any(|x| x.as_str() == Some("user:mcp_servers"))))
        .unwrap_or(false)
}

fn acted(req: &Request) -> bool {
    matches!(
        req,
        Request::SessionSend { .. } | Request::PrMergeWhenReady { .. } | Request::PrFeedbackSend { .. } | Request::SessionCreate { .. } | Request::TaskCreate { .. } | Request::TaskAct { .. } | Request::TaskActOnce { .. } | Request::SessionSnooze { .. } | Request::SessionCarryOn { .. } | Request::SessionArchive { .. } | Request::SessionUnqueue { .. } | Request::SessionSendNow { .. } | Request::TaskEdit { .. } | Request::TaskAccept { .. } | Request::Foreman { .. } | Request::AskAnswer { .. } | Request::PermissionRespond { .. } | Request::PermissionAlways { .. } | Request::MarkSeen { .. } | Request::SetSettings { .. }
    )
}

const SIGN_INS: [(&str, &str); 2] = [("CLAUDE_CODE_OAUTH_TOKEN", "claude-token"), ("GH_TOKEN", "gh-token")];

#[path = "hub_tasks.rs"]
mod tasks;

#[path = "hub_live.rs"]
mod live_state;
#[path = "hub_early.rs"]
mod early_state;
#[path = "hub_stand.rs"]
mod stand_state;
#[path = "hub_checks.rs"]
mod checks_state;
#[path = "hub_flow.rs"]
mod flow;

#[path = "hub_accept.rs"]
mod accept;

#[path = "hub_walk.rs"]
mod walk;

#[path = "hub_workers.rs"]
mod workers_state;

#[path = "hub_look.rs"]
mod look_state;

#[path = "hub_door.rs"]
mod door_state;
#[path = "hub_files.rs"]
pub mod files_state;
#[path = "hub_page.rs"]
mod page_state;
#[path = "hub_place.rs"]
mod place_state;
#[path = "hub_bring.rs"]
mod bring_state;
#[path = "hub_open.rs"]
mod open_state;

#[path = "hub_goals.rs"]
mod goals_state;
pub(crate) use goals_state::bring_up_to_date;

#[path = "hub_queue.rs"]
mod queue_state;
#[path = "hub_limit.rs"]
mod limit_state;
#[path = "hub_archive.rs"]
mod archive_state;
#[path = "hub_allowed.rs"]
mod allowed_state;
#[path = "hub_pr.rs"]
mod pr_state;
#[path = "hub_notify.rs"]
mod notify_state;
#[path = "hub_follow.rs"]
mod follow;

#[path = "hub_snooze.rs"]
mod snooze;
#[path = "hub_watch.rs"]
mod watch;

#[path = "hub_triggers.rs"]
mod triggers_state;

#[path = "hub_slack.rs"]
mod slack_reads;

#[path = "hub_calendar.rs"]
mod calendar_state;

#[path = "hub_rest.rs"]
mod rest;
#[path = "hub_reach.rs"]
mod reach;
#[path = "hub_hands.rs"]
mod hands;
#[path = "hub_seal.rs"]
mod seal_state;

#[path = "hub_teams.rs"]
mod teams;

#[path = "hub_connections.rs"]
mod connections;
#[path = "hub_connected.rs"]
mod connected;
#[path = "hub_events.rs"]
mod events;
#[path = "hub_support.rs"]
mod support_state;
#[path = "hub_threads.rs"]
mod threads_state;

#[path = "hub_meter.rs"]
mod meter_state;

#[path = "hub_foreman.rs"]
mod foreman;

#[path = "hub_lands.rs"]
mod lands_state;

fn load_settings(path: &std::path::Path) -> tessel_proto::DaemonSettings {
    let mut s = load_settings_as_saved(path);
    // settings saved before projects were kept: there are none yet, which isn't "can't".
    s.projects.get_or_insert_with(Vec::new);
    s.notify.get_or_insert_with(Default::default);
    s
}

fn load_settings_as_saved(path: &std::path::Path) -> tessel_proto::DaemonSettings {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            eprintln!("tesseld: {} isn't readable ({e}); using the defaults", path.display());
            tessel_proto::DaemonSettings::default()
        }),
        Err(_) => tessel_proto::DaemonSettings::default(),
    }
}

/// written whole, then moved into place: a crash never leaves half a file.
fn save_settings(path: &std::path::Path, s: &tessel_proto::DaemonSettings) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(s).unwrap_or_default())?;
    std::fs::rename(tmp, path)
}

/// the folder claude keeps a directory's conversations in: its path, resolved,
/// with everything but letters and digits made a dash.
fn conversations_dir(cwd: &str) -> std::path::PathBuf {
    let base = std::env::var_os("CLAUDE_CONFIG_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".claude"));
    let real = std::fs::canonicalize(cwd).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| cwd.to_owned());
    let name: String = real.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    base.join("projects").join(name)
}

/// put a copy of a conversation where an agent started in `to_cwd` will look for it.
/// a fork's cut that leaves nothing of the conversation: the message was its first.
const FROM_THE_START: &str = "-";

/// where to cut the agent's conversation `agent_id` so it stops just before a
/// message of yours (the `nth` + 1st with this `text`, or the one with the id
/// `item`): the id of the entry it follows. `FROM_THE_START` if none does.
fn cut_before(agent_id: &str, cwd: &str, item: &str, text: &str, nth: usize) -> Result<Option<String>, String> {
    let projects = conversations_dir(cwd).parent().map(std::path::Path::to_path_buf).unwrap_or_default();
    let file = format!("{agent_id}.jsonl");
    let at = conversations_dir(cwd).join(&file);
    let path = if at.is_file() {
        at
    } else {
        std::fs::read_dir(&projects).ok().and_then(|d| d.flatten().map(|d| d.path().join(&file)).find(|p| p.is_file())).ok_or("the conversation isn't on this machine any more")?
    };
    let raw = std::fs::read_to_string(&path).map_err(|e| format!("reading the conversation: {e}"))?;
    cut_in(&raw, item, text, nth).map(Some).ok_or_else(|| "that message isn't in the agent's conversation".to_owned())
}

/// `cut_before` over the conversation's lines.
fn cut_in(raw: &str, item: &str, text: &str, nth: usize) -> Option<String> {
    let said = |v: &serde_json::Value| -> Option<String> {
        let content = v.get("message")?.get("content")?;
        if let Some(s) = content.as_str() {
            return Some(s.to_owned());
        }
        let parts: Vec<&str> = content.as_array()?.iter().filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("text")).filter_map(|b| b.get("text")?.as_str()).collect();
        (!parts.is_empty()).then(|| parts.join("\n"))
    };
    let want = text.trim();
    let mut seen = 0;
    for line in raw.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        if v.get("type").and_then(|t| t.as_str()) != Some("user") || v.get("isMeta").and_then(|m| m.as_bool()) == Some(true) {
            continue;
        }
        let by_id = v.get("uuid").and_then(|u| u.as_str()) == Some(item);
        let by_text = said(&v).is_some_and(|s| s.trim() == want);
        if !by_id && !by_text {
            continue;
        }
        if !by_id && seen < nth {
            seen += 1;
            continue;
        }
        return Some(v.get("parentUuid").and_then(|p| p.as_str()).map_or_else(|| FROM_THE_START.to_owned(), str::to_owned));
    }
    None
}

fn copy_conversation(agent_id: &str, to_cwd: &str) -> std::io::Result<()> {
    let projects = conversations_dir(to_cwd).parent().map(std::path::Path::to_path_buf).unwrap_or_default();
    let file = format!("{agent_id}.jsonl");
    let from = std::fs::read_dir(&projects)?.flatten().map(|d| d.path().join(&file)).find(|p| p.is_file()).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, format!("no conversation {agent_id}")))?;
    let dir = conversations_dir(to_cwd);
    std::fs::create_dir_all(&dir)?;
    std::fs::copy(from, dir.join(file)).map(drop)
}

#[cfg(test)]
mod fork_tests {
    #[test]
    fn a_fork_from_before_a_message_stops_at_what_it_followed() {
        let raw = [
            r#"{"type":"user","uuid":"u1","parentUuid":null,"message":{"role":"user","content":"hello"}}"#,
            r#"{"type":"assistant","uuid":"a1","parentUuid":"u1","message":{"content":[{"type":"text","text":"hi"}]}}"#,
            r#"{"type":"user","uuid":"m1","parentUuid":"a1","isMeta":true,"message":{"content":"<meta>"}}"#,
            r#"{"type":"user","uuid":"u2","parentUuid":"a1","message":{"role":"user","content":[{"type":"text","text":"do the thing"}]}}"#,
            r#"{"type":"assistant","uuid":"a2","parentUuid":"u2","message":{"content":[]}}"#,
            r#"{"type":"user","uuid":"u3","parentUuid":"a2","message":{"role":"user","content":"do the thing"}}"#,
        ]
        .join("\n");
        assert_eq!(super::cut_in(&raw, "x", "do the thing", 0).as_deref(), Some("a1"));
        assert_eq!(super::cut_in(&raw, "x", "do the thing", 1).as_deref(), Some("a2"), "the second time it was said");
        assert_eq!(super::cut_in(&raw, "x", "hello", 0).as_deref(), Some(super::FROM_THE_START), "the first message follows nothing");
        assert_eq!(super::cut_in(&raw, "u3", "edited since", 0).as_deref(), Some("a2"), "the agent's own id finds it too");
        assert_eq!(super::cut_in(&raw, "x", "never said", 0), None);
    }

    #[test]
    fn a_folder_s_conversations_are_kept_under_its_resolved_path_with_dashes() {
        let d = super::conversations_dir("/no/such/place.v2");
        assert!(d.ends_with("projects/-no-such-place-v2"), "{d:?}");
    }
}

#[cfg(test)]
mod on_disk_tests {
    #[test]
    fn a_daemon_replaced_while_running_restarts_from_the_file_now_there() {
        assert_eq!(super::on_disk("/home/u/.tessel/bin/tesseld (deleted)".into()), std::path::PathBuf::from("/home/u/.tessel/bin/tesseld"));
        assert_eq!(super::on_disk("/usr/bin/tesseld".into()), std::path::PathBuf::from("/usr/bin/tesseld"));
    }
}

pub(crate) async fn read_account(home: &Path) -> Option<tessel_proto::Account> {
    let token = std::fs::read_to_string(tessel_remote::carry::claude_token_file(home)).ok().map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
    if let Some(token) = token {
        let tail: String = token.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
        let name = std::fs::read_to_string(tessel_remote::carry::claude_token_file(home).with_file_name("claude-token-name")).map(|n| n.trim().to_owned()).unwrap_or_default();
        return Some(token_account(&token).await.unwrap_or_else(|| tessel_proto::Account { email: name, plan: format!("setup token …{tail}"), org: String::new() }));
    }
    let out = tokio::process::Command::new("claude").args(["auth", "status"]).stdin(std::process::Stdio::null()).output().await.ok()?;
    account_from(&String::from_utf8_lossy(&out.stdout))
}

async fn token_account(token: &str) -> Option<tessel_proto::Account> {
    use tokio::io::AsyncWriteExt as _;
    let mut child = tokio::process::Command::new("curl")
        .args(["-s", "--max-time", "15", "-H", "@-", "-H", "anthropic-beta: oauth-2025-04-20", "https://api.anthropic.com/api/oauth/profile"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    stdin.write_all(format!("Authorization: Bearer {token}\n").as_bytes()).await.ok()?;
    drop(stdin);
    let out = child.wait_with_output().await.ok()?;
    profile_account(&String::from_utf8_lossy(&out.stdout))
}

pub(crate) fn profile_account(json: &str) -> Option<tessel_proto::Account> {
    let v: serde_json::Value = serde_json::from_str(json.trim()).ok()?;
    let email = v["account"]["email"].as_str().or(v["account"]["email_address"].as_str())?.to_owned();
    let org = v["organization"]["name"].as_str().unwrap_or("").to_owned();
    let tier = v["organization"]["rate_limit_tier"].as_str().unwrap_or("");
    let kind = v["organization"]["organization_type"].as_str().unwrap_or("");
    let plan = if let Some(x) = tier.rsplit("max_").next().filter(|_| tier.contains("max_")) {
        format!("Max {x}")
    } else if kind.contains("max") || v["account"]["has_claude_max"].as_bool() == Some(true) {
        "Max".into()
    } else if kind.contains("pro") || v["account"]["has_claude_pro"].as_bool() == Some(true) {
        "Pro".into()
    } else {
        String::new()
    };
    Some(tessel_proto::Account { email, plan: format!("{plan} · setup token").trim_start_matches(" · ").to_owned(), org })
}

fn tidy_groups(groups: &mut [tessel_proto::Group]) -> Result<(), String> {
    let mut names = std::collections::HashSet::new();
    for g in groups.iter_mut() {
        g.name = g.name.trim().to_owned();
        if g.name.is_empty() {
            return Err("a project needs a name".into());
        }
        if !names.insert(g.name.to_lowercase()) {
            return Err(format!("there are two projects called {}", g.name));
        }
        for r in g.repos.iter_mut() {
            let path = crate::projects::expand(r);
            if !path.join(".git").exists() {
                return Err(format!("{r} isn't a git repository on this machine"));
            }
            *r = path.to_string_lossy().trim_end_matches('/').to_owned();
        }
        g.repos.dedup();
    }
    let known: Vec<String> = groups.iter().map(|g| g.name.to_lowercase()).collect();
    for g in groups.iter_mut() {
        g.links.retain(|l| known.contains(&l.to_lowercase()) && !l.eq_ignore_ascii_case(&g.name));
        g.links.dedup();
    }
    Ok(())
}

pub(crate) fn account_from(json: &str) -> Option<tessel_proto::Account> {
    let v: serde_json::Value = serde_json::from_str(json.trim()).ok()?;
    if !v.get("loggedIn").and_then(serde_json::Value::as_bool).unwrap_or(false) {
        return None;
    }
    let s = |k: &str| v.get(k).and_then(serde_json::Value::as_str).unwrap_or("").to_owned();
    let plan = match (s("subscriptionType").as_str(), s("planTier").as_str()) {
        (_, t) if t.starts_with("max_") => format!("Max {}", t.trim_start_matches("max_")),
        ("", _) if s("authMethod") == "oauth_token" => "setup token".to_owned(),
        ("", _) if s("authMethod") != "claude.ai" => "API key".to_owned(),
        (sub, _) if !sub.is_empty() => {
            let mut c = sub.chars();
            c.next().map_or_else(String::new, |f| f.to_uppercase().collect::<String>() + c.as_str())
        }
        _ => String::new(),
    };
    Some(tessel_proto::Account { email: s("email"), plan, org: s("orgName") })
}

pub(crate) fn newer_usage(known: &[tessel_proto::UsageWindow], heard: &[tessel_proto::UsageWindow]) -> Vec<tessel_proto::UsageWindow> {
    heard
        .iter()
        .filter(|w| match known.iter().find(|k| k.name == w.name) {
            Some(k) => w.resets_at > k.resets_at || (w.resets_at == k.resets_at && w.used > k.used),
            None => true,
        })
        .cloned()
        .collect()
}

pub(crate) fn merge_usage(known: &[tessel_proto::UsageWindow], heard: &[tessel_proto::UsageWindow]) -> Vec<tessel_proto::UsageWindow> {
    let mut out = known.to_vec();
    for w in heard {
        match out.iter_mut().find(|o| o.name == w.name) {
            Some(o) => *o = w.clone(),
            None => out.push(w.clone()),
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

#[cfg(test)]
mod usage_tests {
    #[test]
    fn a_report_of_one_limit_keeps_the_others() {
        let w = |name: &str, used: f64| tessel_proto::UsageWindow { name: name.into(), used, resets_at: None, status: String::new() };
        let merged = super::merge_usage(&[w("five_hour", 0.4), w("seven_day", 0.1)], &[w("seven_day", 0.2)]);
        assert_eq!(merged, vec![w("five_hour", 0.4), w("seven_day", 0.2)]);
        assert_eq!(super::merge_usage(&[], &[w("five_hour", 0.3)]), vec![w("five_hour", 0.3)]);
    }

    #[test]
    fn the_account_comes_from_auth_status() {
        let a = super::account_from(r#"{"loggedIn": true, "authMethod": "claude.ai", "email": "a@b.co", "orgName": "Org", "subscriptionType": "max", "planTier": "max_20x"}"#).unwrap();
        assert_eq!((a.email.as_str(), a.plan.as_str(), a.org.as_str()), ("a@b.co", "Max 20x", "Org"));
        assert_eq!(super::account_from(r#"{"loggedIn": true, "authMethod": "claude.ai", "email": "a@b.co", "subscriptionType": "pro"}"#).unwrap().plan, "Pro");
        assert!(super::account_from(r#"{"loggedIn": false}"#).is_none());
        assert!(super::account_from("not json").is_none());
    }
}
