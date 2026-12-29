//! requests, responses and events between a client and the daemon.
//!
//! things that must stay true so a remote daemon is not a rewrite:
//! - the client never reads the daemon's filesystem or runs git. paths are
//!   opaque strings that only mean something on the daemon's machine.
//! - every command that changes something carries a client-made `cmd_id`, so
//!   resending after a dropped link is safe.
//! - there are two subscription tiers: a cheap summary of every session, and
//!   the detail of one.

use crate::{
    Item, ItemId, Millis, PermissionDecision, PermissionRequest, RequestId, Seq, SessionId, SessionSnapshot,
    SessionSummary,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Envelope {
    Req {
        id: u64,
        req: Request,
    },
    Res {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ok: Option<Response>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        err: Option<RpcError>,
    },
    Ev {
        ev: Event,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum Request {
    /// must be the first request on a connection.
    Hello {
        proto_major: u16,
        proto_minor: u16,
        build: String,
        client: String,
        /// unused on a local socket. the slot exists so remote doesn't change the handshake.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auth: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        packs: bool,
    },
    SessionList,
    SessionCreate {
        cmd_id: Uuid,
        /// a directory on the daemon's machine.
        cwd: String,
        /// when set, the daemon makes a fresh worktree of the repo at `cwd`
        /// and runs the session there instead.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree: Option<WorktreeSpec>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        goal: Option<String>,
        /// first message. without it the session is created idle.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<SessionId>,
        /// files that go with the first message (pictures, pdfs).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<crate::Attachment>,
    },
    SessionSend {
        cmd_id: Uuid,
        session: SessionId,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<crate::Attachment>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        queue: bool,
    },
    SessionUnqueue {
        session: SessionId,
        index: usize,
        text: String,
    },
    SessionQueueMove {
        session: SessionId,
        index: usize,
        text: String,
        to: usize,
    },
    SessionSendNow {
        cmd_id: Uuid,
        session: SessionId,
        index: usize,
        text: String,
    },
    SessionSnooze {
        session: SessionId,
        until_ms: Option<Millis>,
    },
    SessionCarryOn {
        cmd_id: Uuid,
        session: SessionId,
        on: bool,
    },
    SessionArchive {
        cmd_id: Uuid,
        session: SessionId,
        on: bool,
    },
    PermissionAlways {
        cmd_id: Uuid,
        session: SessionId,
        request_id: RequestId,
        rules: Vec<crate::AllowRule>,
    },
    AllowedList {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<String>,
    },
    AllowedRemove {
        cmd_id: Uuid,
        id: String,
    },
    Seal {
        folder: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        accept: Option<String>,
    },
    /// switch the model for the rest of the session (an alias like `sonnet`, or a full id).
    SessionSetModel {
        cmd_id: Uuid,
        session: SessionId,
        model: String,
    },
    /// how hard the agent thinks: one of `EFFORTS`, or none for the model's own default.
    SessionSetEffort {
        cmd_id: Uuid,
        session: SessionId,
        #[serde(default)]
        effort: Option<String>,
    },
    /// fast mode on or off (for models that have it).
    SessionSetFast {
        cmd_id: Uuid,
        session: SessionId,
        fast: bool,
    },
    /// switch the permission mode: `default`, `plan`, `acceptEdits`, `auto`.
    SessionSetMode {
        cmd_id: Uuid,
        session: SessionId,
        mode: String,
    },
    SessionInterrupt {
        cmd_id: Uuid,
        session: SessionId,
    },
    /// ask the agent for the current state of its tool servers. the answer
    /// arrives as a summary update.
    SessionRefreshMcp {
        session: SessionId,
    },
    /// let the agent work in another folder as well as its own.
    SessionLinkDir {
        cmd_id: Uuid,
        session: SessionId,
        path: String,
    },
    /// visual mode on or off. a running agent takes it up once it's idle.
    SessionSetVisual {
        session: SessionId,
        visual: bool,
    },
    SessionUnlinkDir {
        cmd_id: Uuid,
        session: SessionId,
        path: String,
    },
    /// the models an agent can run as.
    ModelList,
    SessionSetGoal {
        cmd_id: Uuid,
        session: SessionId,
        goal: String,
    },
    SessionDelete {
        cmd_id: Uuid,
        session: SessionId,
        /// also remove the worktree the daemon made, if there is one.
        #[serde(default)]
        remove_worktree: bool,
    },
    DeletedSessions,
    SessionRestore {
        session: SessionId,
    },
    SessionPurge {
        session: SessionId,
    },
    Workflows {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
    Ask {
        session: SessionId,
        form: serde_json::Value,
    },
    ChatImage {
        session: SessionId,
        path: String,
    },
    AskAnswer {
        session: SessionId,
        surface: String,
        answers: serde_json::Value,
    },
    WorkflowOptions {
        workflow: String,
        input: String,
        #[serde(default)]
        picked: std::collections::BTreeMap<String, crate::Pick>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        #[serde(default)]
        fresh: bool,
    },
    WorkflowRun {
        workflow: String,
        #[serde(default)]
        picked: std::collections::BTreeMap<String, crate::Pick>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
    WorkflowSave {
        name: String,
        yaml: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
    PermissionRespond {
        cmd_id: Uuid,
        session: SessionId,
        request_id: RequestId,
        decision: PermissionDecision,
    },
    /// "i have looked at this session up to `seq`". clears attention raised at or before it.
    MarkSeen {
        session: SessionId,
        seq: Seq,
    },
    /// replaces this connection's subscription.
    Subscribe {
        /// receive `SessionUpdated`/`SessionRemoved` for every session.
        #[serde(default)]
        summary: bool,
        /// receive items and deltas for this one session.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<SessionId>,
        /// how many of the newest items to include in the snapshot.
        #[serde(default = "default_tail")]
        tail: u32,
    },
    /// follow these sessions in detail (items, deltas, pending prompts), and
    /// no others: replaces what this connection follows. answers with a
    /// snapshot of each one it wasn't following already. a window showing
    /// several chats at once follows them all.
    Follow {
        sessions: Vec<SessionId>,
        /// how many of the newest items each new snapshot carries.
        #[serde(default = "default_tail")]
        tail: u32,
    },
    /// what a session's repository says its workspaces need: setup, run
    /// buttons, files to copy. read from `.tessel/settings.toml` (shared,
    /// committed) and `.tessel/settings.local.toml` (this machine's).
    Scripts {
        session: SessionId,
    },
    /// a step towards the main branch for a session's work: push, pull
    /// request, merge, update, or straight into main.
    Ship {
        session: SessionId,
        step: crate::workspace::ShipStep,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        force: bool,
    },
    ProofRun {
        session: SessionId,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        anyway: bool,
    },
    ChecksTaken {
        id: String,
        yes: bool,
    },
    ChecksDone {
        id: String,
        ran: crate::checks::CheckRan,
    },
    TryOut {
        session: SessionId,
    },
    Rules {
        session: SessionId,
    },
    TaskCreate {
        repo: String,
        title: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        spec: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        deps: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        ready: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        budget_usd: Option<f64>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        plan: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<SessionId>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<crate::Attachment>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        land: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        accept: Vec<crate::task::Accept>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        walk: bool,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        about: String,
    },
    TaskAccept {
        id: String,
        accept: Vec<crate::task::Accept>,
    },
    TaskEdit {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spec: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        deps: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume: Option<String>,
    },
    TaskAct {
        id: String,
        act: crate::task::TaskAct,
    },
    Remember {
        text: String,
    },
    TaskActOnce {
        cmd_id: Uuid,
        id: String,
        act: crate::task::TaskAct,
    },
    TaskList,
    ClaudeToken {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        token: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        name: String,
    },
    Foreman {
        repo: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<SessionId>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        fresh: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<crate::Attachment>,
    },
    Presence,
    SessionNotify {
        session: SessionId,
        kind: String,
        text: String,
    },
    Decided {
        id: String,
        text: String,
    },
    RepoCreate {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owner: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        design: Option<String>,
    },
    Designs,
    DesignAdd {
        from: String,
    },
    DesignRemove {
        slug: String,
    },
    DesignDefault {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        slug: Option<String>,
    },
    DesignUse {
        repo: String,
        slug: String,
    },
    Teams,
    TeamAdd {
        id: String,
    },
    TeamSave {
        id: String,
        yaml: String,
    },
    TeamRemove {
        id: String,
    },
    TeamSay {
        id: String,
        text: String,
    },
    TeamCall {
        workflow: String,
        #[serde(default)]
        with: std::collections::BTreeMap<String, String>,
    },
    TeamRemember {
        id: String,
        text: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        forget: bool,
    },
    TeamDraft {
        id: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        yaml: String,
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        workflows: std::collections::BTreeMap<String, String>,
        #[serde(default)]
        why: String,
    },
    TeamDecide {
        id: String,
        yes: bool,
    },
    Connections,
    ConnectionAdd {
        id: String,
    },
    ConnectionNew {
        name: String,
        server: String,
    },
    ConnectionRemove {
        id: String,
    },
    ConnectionKey {
        id: String,
        key: String,
    },
    ConnectionSignIn {
        id: String,
        back: String,
    },
    ConnectionSignedIn {
        id: String,
        code: String,
        state: String,
    },
    ConnectionMode {
        id: String,
        mode: crate::connection::Mode,
    },
    ConnectionTools {
        id: String,
    },
    ConnectionCall {
        id: String,
        tool: String,
        #[serde(default)]
        args: serde_json::Value,
    },
    TaskEvents {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<String>,
        #[serde(default = "default_event_page")]
        limit: u32,
    },
    TaskLook {
        id: String,
        #[serde(default)]
        frame: bool,
    },
    AppLink {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<SessionId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        port: Option<u16>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        close: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        edits: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        routes: Vec<(u16, String)>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        see: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        place: Option<AppPlace>,
    },
    Lessons {
        task: String,
    },
    Learned {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<String>,
    },
    LearnedRemove {
        id: String,
    },
    IssueList {
        repo: String,
    },
    StartList {
        repo: String,
    },
    RulesFor {
        repo: String,
    },
    TaskFromIssue {
        repo: String,
        issue: String,
        #[serde(default)]
        ready: bool,
    },
    Metrics,
    Checkup {
        repo: String,
    },
    SlackSend {
        #[serde(default)]
        text: String,
        #[serde(default)]
        files: Vec<String>,
        #[serde(default)]
        task: Option<String>,
    },
    SlackChannels,
    SlackPeople {
        ids: Vec<String>,
    },
    SlackRead {
        repo: String,
        channel: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since: Option<i64>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        note: String,
        #[serde(default)]
        ready: bool,
    },
    Shot {
        path: String,
    },
    Download {
        task: String,
        #[serde(default)]
        fresh: bool,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        note: String,
    },
    TaskFile {
        id: String,
        name: String,
        from: u64,
    },
    Triggers,
    TriggerFire {
        workflow: String,
        #[serde(default)]
        event: serde_json::Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
    Keys,
    KeySet {
        key: crate::keys::KeyInfo,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<String>,
    },
    KeyRemove {
        name: String,
    },
    Calendar,
    Find {
        text: String,
        #[serde(default)]
        limit: u32,
    },
    Profile,
    ProfileSet {
        profile: crate::profile::Profile,
    },
    /// put a session's files back as they were before one of its turns (a
    /// `Turn` item); or, with no turn, take back the last time that was done.
    Rewind {
        session: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<crate::ItemId>,
    },
    /// do something to a session's page (see `BrowserAct`). `agent`: the
    /// agent did it, so watchers are shown.
    Browser {
        session: SessionId,
        act: crate::BrowserAct,
        #[serde(default)]
        agent: bool,
    },
    /// restart the daemon without stopping what it runs: terminals and idle
    /// agents carry on under a new daemon (`bin`, else the same binary, as it
    /// is on disk now). agents mid-turn are waited for, up to `wait_secs`
    /// (ten minutes when not given); `now` cuts them short instead, as a
    /// crash would. answered once the new daemon has everything.
    DaemonRestart {
        #[serde(default)]
        now: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        wait_secs: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bin: Option<String>,
    },
    /// this window shows pages itself, natively: what agents do in a
    /// session's browser is relayed to it (`Event::BrowserCall`) while it's
    /// open, and the daemon's own engine is only for when no window is.
    BrowserHost {
        on: bool,
    },
    /// which browser engine the daemon would drive, if any.
    BrowserEngine,
    /// the account's usage limits, as the agent last said.
    Usage,
    UsageSpent,
    /// download one (Chrome for Testing) into tessel's own folder.
    BrowserInstall,
    /// write a repository's scripts. `local`: in the main checkout's
    /// `.tessel/settings.local.toml`, for this machine only; otherwise in the
    /// workspace's `.tessel/settings.toml`, to be committed and shared.
    ScriptsSave {
        session: SessionId,
        scripts: WorkspaceScripts,
        local: bool,
    },
    /// page older items in.
    ItemsBefore {
        session: SessionId,
        before: Seq,
        limit: u32,
    },
    // ---- the session's working directory. paths are relative to it. ----
    /// what has changed since this work started.
    GitStatus {
        session: SessionId,
    },
    /// one changed file, before and after.
    GitDiff {
        session: SessionId,
        path: String,
        /// the file as one commit changed it, instead of the work so far.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<String>,
        /// against the index instead: `false` what isn't staged (index to
        /// folder), `true` what is (last commit to index).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<bool>,
    },
    /// a new session that carries on from another's conversation: in the same
    /// workspace (a new tab), or in a new worktree branched from where it is.
    SessionFork {
        cmd_id: Uuid,
        session: SessionId,
        /// a new workspace (worktree) rather than a tab in the same one.
        #[serde(default)]
        workspace: bool,
        /// the conversation as it was before this message of yours (a `User`
        /// item), to say it again differently. none: all of it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<crate::ItemId>,
    },
    /// what a folder is, before there's a session in it: whether it's in a git
    /// repository (so a session there can have a worktree of its own).
    FolderInfo {
        path: String,
    },
    /// every file in the session's folder that isn't ignored, for finding by name.
    FsIndex {
        session: SessionId,
    },
    FsSearch {
        session: SessionId,
        text: String,
    },
    /// something to look at for a file that isn't text: an image as it is,
    /// anything else (pdf, video, audio, documents) as a thumbnail the daemon makes.
    FsPreview {
        session: SessionId,
        path: String,
    },
    /// a file in the session's folder, as it is: for taking it to another
    /// machine (a download from a dev box). up to `MAX_BYTES`.
    FsBytes {
        session: SessionId,
        path: String,
    },
    // ---- projects ---------------------------------------------------------------
    /// a file dropped on a window showing this machine from another: kept
    /// here (under tessel's home, not in anyone's project) so what's said
    /// about it can name a path that's real on this machine.
    DropFile {
        name: String,
        /// the file's bytes, base64 encoded.
        data: String,
    },
    /// a project made on the daemon's machine, ready for a session: a
    /// repository cloned, or a new one from a template. `parent` may start
    /// with `~`, the daemon's own home.
    ProjectMake {
        parent: String,
        how: ProjectHow,
    },
    /// the folders in a folder on the daemon's machine (`~` is its home): for
    /// choosing where to work on a machine whose disk the window can't see.
    Folders {
        path: String,
    },
    // ---- what agents left running ----------------------------------------------
    /// every process started for a chat that's still running, one row per
    /// tree (a browser's helpers fold into it).
    Processes,
    /// stop one, and everything under it. `force`: at once (SIGKILL), not asked (SIGTERM).
    /// only a process tessel started can be stopped this way.
    ProcessStop {
        pid: i32,
        #[serde(default)]
        force: bool,
    },
    /// a page of history, newest first.
    GitLog {
        session: SessionId,
        #[serde(default)]
        skip: u32,
        #[serde(default = "default_log_page")]
        limit: u32,
    },
    /// the files one commit changed.
    GitShow {
        session: SessionId,
        sha: String,
    },
    /// what is staged, and what isn't.
    GitWorkTree {
        session: SessionId,
    },
    GitStage {
        session: SessionId,
        paths: Vec<String>,
    },
    GitUnstage {
        session: SessionId,
        paths: Vec<String>,
    },
    /// stage (or unstage) only some lines of a file: lines `start..=end`
    /// of the file as it is now (as staged, for unstaging), 1-based.
    GitStageLines {
        session: SessionId,
        path: String,
        start: u32,
        end: u32,
        #[serde(default)]
        unstage: bool,
        /// the lines are of the old side (removed lines), not the new.
        #[serde(default)]
        old: bool,
    },
    GitCommit {
        session: SessionId,
        message: String,
    },
    /// take back the last thing tessel did to the repository (a stage, an
    /// unstage, a commit), if nothing has moved since.
    GitUndo {
        session: SessionId,
    },
    /// a commit message for what is staged, written by a small fast model.
    GitSuggestMessage {
        session: SessionId,
    },
    /// the entries of a directory (`""` for the top).
    FsList {
        session: SessionId,
        path: String,
    },
    FsRead {
        session: SessionId,
        path: String,
    },
    FsWrite {
        cmd_id: Uuid,
        session: SessionId,
        path: String,
        content: String,
    },
    /// the pull request for this session's branch, and its checks.
    PrStatus {
        session: SessionId,
    },
    PrFeedback {
        session: SessionId,
    },
    PrMergeWhenReady {
        session: SessionId,
        on: bool,
    },
    PrFeedbackSend {
        cmd_id: Uuid,
        session: SessionId,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ids: Vec<String>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        text: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        queue: bool,
    },
    // ---- windows -----------------------------------------------------------
    //
    // "if you can click it, you can script it": every window registers here and
    // takes commands relayed through the daemon, so a cli, an agent's tools, or
    // a client on another machine drive it through the one door they already use.
    /// this connection is a window, known by `name`.
    UiRegister {
        name: String,
    },
    /// run a window command (`pane.split`, `theme.set`, ...). `window` picks
    /// one by name; none is the most recently registered.
    UiExec {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window: Option<String>,
        cmd: String,
        #[serde(default)]
        args: serde_json::Value,
    },
    /// a window's answer to a `UiCall`.
    UiAnswer {
        call: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ok: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        err: Option<String>,
    },
    /// a window says something happened (`layout_changed`, `pane_focused`, ...).
    UiPublish {
        kind: String,
        #[serde(default)]
        data: serde_json::Value,
    },
    /// hear what windows publish. an empty `kinds` is everything.
    UiSubscribe {
        #[serde(default)]
        kinds: Vec<String>,
    },
    UiWindows,
    // ---- surfaces: ui an agent draws ----------------------------------------
    SurfaceOp {
        session: SessionId,
        op: crate::surface::SurfaceOp,
    },
    /// someone acted on a surface: the agent that drew it hears about it.
    SurfaceEvent {
        session: SessionId,
        surface: String,
        element: String,
        act: String,
        #[serde(default)]
        value: serde_json::Value,
    },
    // ---- terminals -----------------------------------------------------------
    /// start a terminal: a login shell, or `command` run by one.
    TermOpen {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<SessionId>,
        /// where it starts. none: the session's folder, else home.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        command: Vec<String>,
        cols: u16,
        rows: u16,
        /// run by the agent for the person to watch (visual mode).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        agent: bool,
    },
    TermList,
    /// send me this terminal's bytes: first everything on it (as a binary
    /// frame of the bytes that would draw it), then whatever comes.
    TermAttach {
        term: crate::term::TermId,
    },
    TermDetach {
        term: crate::term::TermId,
    },
    /// type into it. (a window sends keys as binary frames instead.)
    TermInput {
        term: crate::term::TermId,
        text: String,
    },
    TermResize {
        term: crate::term::TermId,
        cols: u16,
        rows: u16,
    },
    /// hang it up. one already exited is forgotten.
    TermClose {
        term: crate::term::TermId,
    },
    /// its text: the screen, or everything history still holds.
    TermCapture {
        term: crate::term::TermId,
        #[serde(default)]
        history: bool,
        /// `ansi` (colours as escape sequences) or `html`; plain text when not given.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        format: Option<String>,
    },
    /// what's running in a terminal now: the program in front, its pid and folder.
    TermProcess {
        term: crate::term::TermId,
    },
    /// whether a terminal stays (showing how its program ended) once its program exits.
    TermKeepOpen {
        term: crate::term::TermId,
        on: bool,
    },
    /// a command the session's agent is running with its own Bash (visual
    /// mode): its terminal, where what it prints is shown as it comes. the
    /// one asking then sends the output as binary frames for that terminal,
    /// which only it may; nothing typed there reaches anything.
    TermMirror {
        session: SessionId,
        command: String,
    },
    /// answer once the screen shows `text`, or (with no text) once it exits.
    TermWait {
        term: crate::term::TermId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default = "default_wait_ms")]
        timeout_ms: u64,
    },
    // ---- the daemon's own settings ------------------------------------------
    Settings,
    /// change some settings: a partial object, merged. answers with all of them.
    SetSettings {
        patch: serde_json::Value,
    },
    Shutdown,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeletedSession {
    pub id: SessionId,
    pub goal: String,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<crate::WorktreeInfo>,
    pub created_ms: crate::Millis,
    pub deleted_ms: crate::Millis,
    #[serde(default)]
    pub workspace_removed: bool,
    #[serde(default)]
    pub kept_work: bool,
}

pub const KEEP_DELETED_MS: crate::Millis = 30 * 24 * 60 * 60 * 1000;

/// what the daemon is set to. kept with the daemon (not the window) so a
/// remote daemon is set the same way as a local one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub name: String,
    #[serde(default)]
    pub repos: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DaemonSettings {
    /// agents tessel starts get tessel's tools: arranging the window and
    /// drawing surfaces. takes effect as each agent next starts.
    pub agent_tools: bool,
    /// the models offered first, in order (at most five), each with how it
    /// runs when picked. the rest are a search away.
    pub models: Vec<FavoriteModel>,
    /// the projects the sidebar lists (their folders), kept when their last
    /// session goes. none: a daemon from before it kept them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projects: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<Group>,
    #[serde(default)]
    pub auto_merge: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel: Option<u32>,
    #[serde(default)]
    pub no_comments: bool,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub roles: std::collections::BTreeMap<String, String>,
    #[serde(default = "agent")]
    pub autonomy: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub bother: String,
    #[serde(default = "pull_request")]
    pub land: String,
    #[serde(default)]
    pub pr_format: String,
    #[serde(default)]
    pub watchdog: Watchdog,
    #[serde(default = "yes")]
    pub lean: bool,
    #[serde(default)]
    pub lean_roles: std::collections::BTreeMap<String, LeanRole>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub week_cap: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<crate::Notify>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LeanRole {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subagents: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LeanSetup {
    pub effort: Option<String>,
    pub web: bool,
    pub subagents: bool,
    pub talks: bool,
}

pub fn lean_default(role: &str) -> LeanSetup {
    let effort = |e: &str| Some(e.to_owned());
    match role {
        "build" | "tough" | "plan" => LeanSetup { effort: None, web: true, subagents: true, talks: false },
        "page" => LeanSetup { effort: effort("low"), web: true, subagents: false, talks: false },
        "test" => LeanSetup { effort: effort("medium"), web: true, subagents: false, talks: false },
        "look" => LeanSetup { effort: effort("medium"), web: false, subagents: false, talks: false },
        "triage" => LeanSetup { effort: effort("low"), web: false, subagents: false, talks: false },
        _ => LeanSetup::default(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Watchdog {
    pub quiet_secs: u64,
    pub nudge_secs: u64,
    pub proving_secs: u64,
    pub landing_secs: u64,
    pub checking_secs: u64,
}

impl Default for Watchdog {
    fn default() -> Self {
        Self { quiet_secs: 20 * 60, nudge_secs: 10 * 60, proving_secs: 75 * 60, landing_secs: 10 * 60, checking_secs: 90 * 60 }
    }
}

fn agent() -> String {
    "agent".into()
}

fn pull_request() -> String {
    "pr".into()
}

pub const PR_FORMAT: &str = "{summary}

**Root cause:** {root_cause}

### Screenshots
{screenshots}

### Checks
{checks}

### Still open from review
{open}

### Review
{review}

<sub>{cost}</sub>";

pub const MEDIUM: &str = "claude-sonnet-5-6";
pub const CODING: &str = "claude-opus-5-6";
pub const TOUGH: &str = "claude-fable-5-2";

pub const ROLES: [(&str, &str, &str); 10] = [
    ("build", "Building", CODING),
    ("tough", "Tough work", TOUGH),
    ("page", "Changes from a page", CODING),
    ("plan", "Escher and research", CODING),
    ("check", "Checking changes", "auto"),
    ("look", "Judging screenshots", CODING),
    ("test", "Trying scenarios", MEDIUM),
    ("review", "Final review", CODING),
    ("triage", "Reading Slack", MEDIUM),
    ("support", "Answering in Slack", CODING),
];

impl DaemonSettings {
    pub fn lean_for(&self, role: &str) -> Option<LeanSetup> {
        if !self.lean {
            return None;
        }
        let mut setup = lean_default(role);
        if let Some(r) = self.lean_roles.get(role) {
            if let Some(e) = &r.effort {
                setup.effort = Some(e.trim().to_owned()).filter(|e| !e.is_empty() && e != "default");
            }
            if let Some(w) = r.web {
                setup.web = w;
            }
            if let Some(a) = r.subagents {
                setup.subagents = a;
            }
        }
        Some(setup)
    }

    pub fn role(&self, job: &str) -> String {
        let default = ROLES.iter().find(|r| r.0 == job).map_or(MEDIUM, |r| r.2);
        match self.roles.get(job).map(|m| m.trim()).filter(|m| !m.is_empty()).unwrap_or(default) {
            "opus" => CODING,
            "sonnet" => MEDIUM,
            "fable" => TOUGH,
            m => m,
        }
        .to_owned()
    }
}

/// a model in the loadout, and how it runs when picked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FavoriteModel {
    /// what to ask for: an alias like `opus`, or a full id.
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fast: bool,
}

/// the most models in the loadout.
pub const MAX_FAVORITES: usize = 5;

impl Default for DaemonSettings {
    fn default() -> Self {
        let fav = |m: &str, effort: &str| FavoriteModel { model: m.into(), effort: Some(effort.into()), fast: false };
        Self { agent_tools: true, models: vec![fav(CODING, "high"), fav(TOUGH, "high"), fav(MEDIUM, "high"), fav("haiku", "medium")], projects: Some(Vec::new()), groups: Vec::new(), auto_merge: false, parallel: None, no_comments: false, paused: false, roles: Default::default(), autonomy: agent(), bother: String::new(), land: pull_request(), pr_format: String::new(), watchdog: Watchdog::default(), lean: true, lean_roles: Default::default(), week_cap: None, notify: Some(crate::Notify::default()) }
    }
}

fn default_log_page() -> u32 {
    200
}

fn default_event_page() -> u32 {
    500
}

fn default_wait_ms() -> u64 {
    30_000
}

fn default_tail() -> u32 {
    200
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AppPlace {
    pub dir: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub run: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub page: String,
}

/// a button that runs something in a workspace: a dev server, the tests.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptAction {
    /// its name in the file (`dev`), which is also what the button says.
    pub id: String,
    pub command: String,
    /// a lucide icon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// the one the run button starts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub default: bool,
}

/// what a repository says each of its workspaces needs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceScripts {
    /// run once, when a workspace is made (installing dependencies, say).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup: Option<String>,
    /// run before a workspace is removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<ScriptAction>,
    /// gitignored files a new workspace gets a copy of (`.env*`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copy: Vec<String>,
    /// several workspaces may run the same script at once (each on its own
    /// ports). false: starting one stops it in the repository's other
    /// workspaces, for a script that needs a fixed port or a shared database.
    #[serde(default = "yes")]
    pub concurrent: bool,
    /// the files this was read from, most important last. empty: nothing set up yet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub from: Vec<String>,
}

fn yes() -> bool {
    true
}

impl Default for WorkspaceScripts {
    fn default() -> Self {
        Self { setup: None, archive: None, actions: Vec::new(), copy: Vec::new(), concurrent: true, from: Vec::new() }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeSpec {
    /// branch or ref to start from. default: the repo's default remote branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// name for the worktree directory and branch. default: generated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lands: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Download {
    pub name: String,
    pub url: String,
    pub size: u64,
    #[serde(default)]
    pub at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Response {
    Welcome {
        proto_major: u16,
        proto_minor: u16,
        build: String,
        daemon_pid: u32,
        #[serde(default)]
        capabilities: Vec<String>,
        #[serde(default)]
        min_client_minor: u16,
    },
    Sessions {
        sessions: Vec<SessionSummary>,
    },
    Session {
        summary: SessionSummary,
    },
    Subscribed {
        /// present when `summary` was requested.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sessions: Option<Vec<SessionSummary>>,
        /// present when `detail` was requested.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<SessionSnapshot>,
    },
    Scripts {
        scripts: WorkspaceScripts,
        /// the first of the ten ports the workspace has (`$TESSEL_PORT`).
        port: u16,
    },
    /// what a ship step did, in words, and a link if it made one (a pull request).
    Shipped {
        said: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
    },
    Browser {
        state: crate::BrowserState,
        /// what reading the page found.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        /// a screenshot, PNG, base64.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        image: Option<String>,
    },
    BrowserEngine {
        engine: crate::BrowserEngine,
    },
    /// what a terminal is running now. none when nothing is (it exited).
    TermProcess {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pid: Option<i32>,
        #[serde(default)]
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
    Deleted {
        sessions: Vec<DeletedSession>,
    },
    Workflows {
        workflows: Vec<crate::Workflow>,
    },
    Choices {
        choices: Vec<crate::Choice>,
    },
    Answered {
        answers: serde_json::Value,
    },
    WorkflowSaved {
        workflow: crate::Workflow,
    },
    Rules {
        rulebook: crate::proof::Rulebook,
    },
    Task {
        task: crate::task::Task,
    },
    Tasks {
        tasks: Vec<crate::task::Task>,
    },
    TaskEvents {
        events: Vec<crate::task::TaskEvent>,
    },
    TaskLook {
        look: crate::task::TaskLook,
    },
    AppLink {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<String>,
        #[serde(default)]
        port: u16,
        #[serde(default)]
        running: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        apps: Vec<String>,
    },
    Lessons {
        lessons: Vec<crate::task::Lesson>,
    },
    Learned {
        learned: Vec<crate::task::Learned>,
    },
    Foreman {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<SessionId>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        chats: Vec<SessionId>,
    },
    Presence {
        here: bool,
        idle_ms: u64,
    },
    Repo {
        path: String,
        url: String,
    },
    Triggers {
        triggers: Vec<crate::workflow::TriggerInfo>,
    },
    Metrics {
        metrics: crate::views::Metrics,
    },
    Shot {
        path: String,
        png: String,
    },
    Downloads {
        files: Vec<Download>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<String>,
    },
    FilePart {
        data: String,
        size: u64,
    },
    IssueList {
        issues: Vec<crate::task::IssueInfo>,
    },
    StartList {
        starts: crate::Starts,
    },
    Checkup {
        proof: crate::proof::Proof,
        #[serde(default)]
        filed: Vec<String>,
    },
    SlackChannels {
        channels: Vec<crate::task::SlackChannel>,
    },
    SlackPeople {
        names: std::collections::HashMap<String, String>,
    },
    SlackRead {
        read: u32,
        filed: Vec<String>,
        skipped: u32,
        channel: String,
    },
    Profile {
        profile: crate::profile::Profile,
        #[serde(default)]
        found: Vec<crate::profile::FoundServer>,
    },
    Designs {
        designs: Vec<crate::design::Design>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        used: Vec<crate::design::DesignUse>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        added: Option<String>,
    },
    Said {
        text: String,
    },
    Teams {
        teams: Vec<crate::team::Team>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        shelf: Vec<crate::team::Team>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        added: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        drafts: Vec<crate::team::TeamDraft>,
    },
    Connections {
        connections: Vec<crate::connection::Connection>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        shelf: Vec<crate::connection::Connection>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        uses: Vec<crate::connection::Use>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        added: Option<String>,
    },
    ConnectionUrl {
        url: String,
    },
    ConnectionTools {
        tools: serde_json::Value,
    },
    ConnectionAnswer {
        result: serde_json::Value,
    },
    Keys {
        keys: Vec<crate::keys::KeyInfo>,
        uses: Vec<crate::keys::KeyUse>,
        #[serde(default)]
        certificate: String,
    },
    Calendar {
        calendar: crate::calendar::Calendar,
    },
    Found {
        messages: Vec<crate::item::Said>,
    },
    Allowed {
        allowed: Vec<crate::Allowed>,
    },
    Seal {
        root: String,
        sealed: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        changes: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mark: Option<String>,
    },
    /// the daemon handed over to a new one: its pid, and what carried on.
    Restarted {
        pid: u32,
        terminals: u32,
        agents: u32,
        /// agents that were mid-turn and were cut short.
        cut_short: u32,
    },
    Usage {
        windows: Vec<crate::UsageWindow>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account: Option<crate::Account>,
    },
    UsageSpent {
        spent: Vec<crate::Spent>,
        today: String,
    },
    Followed {
        /// the sessions newly followed, as they are now.
        snapshots: Vec<SessionSnapshot>,
        /// asked for, but there's no such session (deleted, say).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        missing: Vec<SessionId>,
    },
    Items {
        items: Vec<Item>,
        has_more: bool,
    },
    Git {
        summary: crate::GitSummary,
    },
    Diff {
        diff: crate::FileDiff,
    },
    GitLog {
        log: crate::GitLog,
    },
    Processes {
        procs: Vec<crate::procs::AgentProcess>,
    },
    /// a project's folder, and what its first session is asked (if anything).
    /// a file's bytes (`FsBytes`), base64 encoded, and its name.
    Bytes {
        name: String,
        data: String,
    },
    /// where a dropped file was kept.
    Dropped {
        path: String,
    },
    ProjectMade {
        dir: String,
        #[serde(default)]
        prompt: String,
    },
    Folders {
        /// the folder, written out whole.
        path: String,
        /// its folders' names, hidden ones left out.
        folders: Vec<String>,
        /// it's a git repository.
        repo: bool,
    },
    FolderInfo {
        /// the repository's top folder, when the folder is inside one.
        git_root: Option<String>,
    },
    Paths {
        paths: Vec<String>,
        /// there were more than were sent.
        #[serde(default)]
        more: bool,
    },
    InFiles {
        text: String,
        files: Vec<crate::FoundFile>,
        #[serde(default)]
        more: bool,
    },
    /// an image to show for a file. `data` is base64.
    Preview {
        mime: String,
        data: String,
        /// what it is when the image isn't the file itself ("first page", "a frame").
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// the files a commit changed.
    Changed {
        files: Vec<crate::FileChange>,
    },
    WorkTree {
        tree: crate::WorkTree,
    },
    Committed {
        sha: String,
    },
    Suggested {
        message: String,
    },
    Dir {
        entries: Vec<crate::DirEntry>,
    },
    File {
        file: crate::FileContent,
    },
    Pr {
        status: crate::PrStatus,
    },
    PrFeedback {
        feedback: crate::PrFeedback,
    },
    Models {
        models: Vec<crate::ModelInfo>,
        /// slash commands the agent knows, for a `/` menu.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        commands: Vec<crate::SlashCommand>,
    },
    /// what a window command answered.
    UiResult {
        value: serde_json::Value,
    },
    UiWindows {
        windows: Vec<String>,
    },
    Settings {
        settings: DaemonSettings,
    },
    Term {
        info: crate::term::TermInfo,
    },
    Terms {
        terms: Vec<crate::term::TermInfo>,
    },
    TermText {
        text: String,
    },
    Ack,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: ErrorCode,
    pub message: String,
}

impl RpcError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}

impl std::error::Error for RpcError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// client and daemon speak different protocol majors.
    VersionMismatch,
    /// a request arrived before `Hello`.
    NotReady,
    NotFound,
    Invalid,
    Conflict,
    Internal,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    // summary tier
    SessionUpdated {
        summary: SessionSummary,
    },
    SessionRemoved {
        session: SessionId,
    },
    // detail tier
    ItemUpserted {
        session: SessionId,
        item: Item,
    },
    /// ephemeral streaming text. `offset` is where `text` starts within the
    /// item, in bytes, so a client can tell if it missed some.
    ItemDelta {
        session: SessionId,
        item_id: ItemId,
        offset: u64,
        text: String,
    },
    PendingChanged {
        session: SessionId,
        pending: Vec<PermissionRequest>,
    },
    /// this client fell too far behind and events were dropped. resubscribe.
    Lagged,
    // ---- windows ------------------------------------------------------------
    /// to a window that hosts pages: do this to a session's page and
    /// `UiAnswer` with `call`, the answer being a `Response::Browser`'s fields.
    /// `first`: where a new page starts.
    BrowserCall {
        call: u64,
        session: SessionId,
        act: crate::BrowserAct,
        #[serde(default)]
        agent: bool,
        #[serde(default)]
        first: String,
    },
    /// to a window: run this command and `UiAnswer` with `call`.
    UiCall {
        call: u64,
        cmd: String,
        #[serde(default)]
        args: serde_json::Value,
    },
    /// to subscribers: something happened in a window.
    Ui {
        window: String,
        kind: String,
        #[serde(default)]
        data: serde_json::Value,
    },
    /// to a window: whether anyone is listening to what it publishes. it
    /// builds no events while nobody is.
    UiWatched {
        watched: bool,
    },
    /// the daemon's settings changed (to everyone connected).
    Settings {
        settings: DaemonSettings,
    },
    /// a frame of a session's page, to those watching it. JPEG, base64.
    BrowserFrame {
        session: SessionId,
        jpeg: String,
        width: u32,
        height: u32,
    },
    /// where a session's page is now (to everyone).
    BrowserState {
        session: SessionId,
        state: crate::BrowserState,
    },
    /// the person pointed at an element (to everyone).
    BrowserPicked {
        session: SessionId,
        picked: crate::Picked,
    },
    /// the agent did something to the page: what, and where (to everyone).
    BrowserActivity {
        session: SessionId,
        what: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        x: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        y: Option<f64>,
    },
    /// the account's usage changed (to everyone).
    Usage {
        windows: Vec<crate::UsageWindow>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account: Option<crate::Account>,
    },
    Calendar {
        calendar: crate::calendar::Calendar,
    },
    TaskUpdated {
        task: crate::task::Task,
    },
    ChecksWanted {
        ask: crate::checks::ChecksAsk,
    },
    ChecksOver {
        id: String,
    },
    TaskEvent {
        entry: crate::task::TaskEvent,
    },
    Teams,
    Connections,
    /// the engine changed: found, installing, installed (to everyone).
    BrowserEngine {
        engine: crate::BrowserEngine,
    },
    /// a terminal opened or changed: title, folder, size, exit (to everyone).
    TermUpdated {
        info: crate::term::TermInfo,
    },
    TermRemoved {
        term: crate::term::TermId,
    },
    /// bytes from a terminal this client is attached to. arrives as a binary
    /// frame, never as json; the client library hands it over in order with
    /// everything else.
    #[serde(skip)]
    TermOutput {
        term: crate::term::TermId,
        bytes: Vec<u8>,
    },
    #[serde(other)]
    Unknown,
}

/// can a client built for `client_major` talk to this daemon?
pub fn compatible(client_major: u16) -> bool {
    client_major == crate::PROTO_MAJOR
}

pub fn daemon_behind(daemon_major: u16, daemon_minor: u16) -> bool {
    daemon_major == crate::PROTO_MAJOR && daemon_minor < crate::PROTO_MINOR
}

pub fn client_too_old(min_client_minor: u16) -> bool {
    crate::PROTO_MINOR < min_client_minor
}

/// how a project is made (see `Request::ProjectMake`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProjectHow {
    /// `git clone URL`, into a folder called `name`.
    Clone { url: String, name: String },
    /// a new repository: `template` is `empty`, `rust` or `next`. `github`:
    /// also a private GitHub repository, with `gh`.
    New {
        name: String,
        template: String,
        #[serde(default)]
        github: bool,
    },
}

/// the most a file sent whole (`FsBytes`) can be: base64 of it fits in a frame.
pub const MAX_BYTES: u64 = 22 * 1024 * 1024;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_builder_is_a_whole_engineer_and_only_short_jobs_think_less() {
        let of = |role: &str| {
            let l = lean_default(role);
            (l.effort, l.web, l.subagents, l.talks)
        };
        let some = |e: &str| Some(e.to_owned());
        assert_eq!(of("build"), (None, true, true, false));
        assert_eq!(of("plan"), of("build"));
        assert_eq!(of("test"), (some("medium"), true, false, false));
        assert_eq!(of("look"), (some("medium"), false, false, false));
        assert_eq!(of("triage"), (some("low"), false, false, false));
        assert_eq!(of("review"), (None, false, false, false));
        let less = DaemonSettings { lean_roles: [("build".to_owned(), LeanRole { effort: some("low"), web: Some(false), subagents: None })].into(), ..Default::default() };
        assert_eq!(less.lean_for("build"), Some(LeanSetup { effort: some("low"), web: false, subagents: true, talks: false }), "the person can still set it");
    }
}
