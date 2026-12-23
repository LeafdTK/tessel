//! other machines. the window shows one at a time: this mac, or a dev box
//! (a linux machine with its own daemon, reached over quic). picked at the
//! top of the sidebar; added, set up and kept up to date in Settings › Hosts.
//!
//! switching is a new connection, and everything the window knew about the
//! last machine (its chats, terminals, pages) is let go: none of it is the
//! new one's. the work itself carries on there, as it does when the window
//! closes.

use super::*;
use crate::theme::{ButtonKind, z};
use gpui_kit::component::Icon;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::switch::Switch;
use tessel_remote::hosts::{Host, Hosts, Transport};
use tessel_remote::setup::{Options, Said};

/// the machine card's height, at the top of the sidebar.
pub(crate) const PICKER_H: f32 = 50.0;

#[derive(Default)]
pub(crate) struct HostsView {
    /// tessel's home on this mac, where `hosts.json` and this mac's key are.
    pub(crate) home: PathBuf,
    /// `hosts.json`, as last read.
    pub(crate) list: Hosts,
    /// the machine the window is connected to now: a host's id, or none for this mac.
    pub(crate) on: Option<String>,
    /// how: "this Mac", "quic, 23 ms", "ssh".
    pub(crate) via: String,
    pub(crate) run: Option<SetupRun>,
    pub(crate) form: Option<HostForm>,
    /// the add form is open (its fields are made once the window can).
    pub(crate) adding: bool,
    pub(crate) confirm_remove: Option<String>,
    /// what the last thing done to a host said.
    pub(crate) said: Option<String>,
    /// what's being done to the machine shown, or how it went, said under its name in the picker.
    pub(crate) doing: Option<String>,
    pub(crate) restarting: bool,
    /// how sandboxes are reached (`remote.json`).
    pub(crate) net: tessel_remote::net::Net,
    /// your own relay's address, as typed (made when the page shows, inputs need the window).
    pub(crate) relay_input: Option<Entity<InputState>>,
    /// "your own" was picked with no address yet: the field shows, waiting for one.
    pub(crate) relay_own_next: bool,
    pub(crate) net_open: bool,
    /// the setup flow, when it's open.
    pub(crate) flow: Option<super::setup_flow::Flow>,
    /// open the flow at the next frame (asked for where there was no window): for a new box, or this one.
    pub(crate) flow_next: Option<Option<String>>,
}

/// setting a host up, as it goes.
pub(crate) struct SetupRun {
    pub(crate) host: String,
    /// each step, and what was said about it.
    pub(crate) steps: Vec<(String, Vec<String>)>,
    /// how far the step under way has got (bytes done, of how many), when it says.
    pub(crate) progress: Option<(u64, u64)>,
    pub(crate) done: Option<Result<(), String>>,
    /// show it once it's ready (it was just added).
    pub(crate) switch_after: bool,
    pub(crate) started: Instant,
    pub(crate) took: Option<std::time::Duration>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StepState {
    Going,
    Failed,
    Skipped,
    Done,
}

impl SetupRun {
    pub(crate) fn finish(&mut self, result: Result<(), String>) {
        self.took = Some(self.started.elapsed());
        self.done = Some(result);
    }

    fn state(&self, i: usize) -> StepState {
        let (step, notes) = &self.steps[i];
        match (&self.done, i + 1 == self.steps.len()) {
            (None, true) => StepState::Going,
            (Some(Err(_)), true) => StepState::Failed,
            _ if step == "Connecting over QUIC" && self.steps.get(i + 1).is_some_and(|(next, _)| next == "Connecting over ssh") => StepState::Skipped,
            _ if notes.iter().any(|n| n.starts_with("couldn't")) => StepState::Skipped,
            _ => StepState::Done,
        }
    }
}

fn part_of(step: &str) -> &str {
    match step {
        s if s.starts_with("Copying tessel") || s == "Letting this Mac in" || s == "Starting tessel's service" => "Installing tessel",
        "Installing Claude Code" | "Bringing your Claude" => "Setting up Claude",
        s if s.starts_with("Connecting") => "Connecting",
        s => s,
    }
}

fn worth_saying(note: &str) -> bool {
    !note.ends_with(" MB") && note != "already up to date"
}

struct Part {
    words: String,
    state: StepState,
    notes: Vec<String>,
}

fn parts(run: &SetupRun) -> Vec<Part> {
    let mut parts: Vec<(&str, Part)> = Vec::new();
    for (i, (step, notes)) in run.steps.iter().enumerate() {
        let (name, state) = (part_of(step), run.state(i));
        let notes = notes.iter().filter(|n| worth_saying(n)).map(|n| note_words(n));
        match parts.last_mut().filter(|(last, _)| *last == name) {
            Some((_, part)) => {
                part.notes.extend(notes);
                part.state = if state == StepState::Done && part.state == StepState::Skipped && name != "Connecting" { StepState::Skipped } else { state };
            }
            None => parts.push((name, Part { words: String::new(), state, notes: notes.collect() })),
        }
        if let Some((_, part)) = parts.last_mut() {
            part.words = step_words(if name == "Connecting" { step } else { name }, part.state);
        }
    }
    parts.into_iter().map(|(_, part)| part).collect()
}

fn step_words(step: &str, state: StepState) -> String {
    const PAST: [(&str, &str); 8] = [
        ("Reaching", "Reached"),
        ("Starting", "Started"),
        ("Installing", "Installed"),
        ("Setting up", "Set up"),
        ("Connecting", "Connected"),
        ("Keeping", "Kept"),
        ("Restarting", "Restarted"),
        ("Joining", "Joined"),
    ];
    let step = step.split(" (").next().unwrap_or(step).replace("over QUIC", "directly").replace("over ssh", "over SSH");
    let step = step.strip_suffix(" over SSH").filter(|s| s.starts_with("Reaching")).unwrap_or(&step).to_owned();
    if state != StepState::Done {
        return step;
    }
    PAST.iter().find_map(|(now, then)| step.strip_prefix(now).map(|rest| format!("{then}{rest}"))).unwrap_or(step)
}

fn note_words(note: &str) -> String {
    let mut chars = note.chars();
    match chars.next() {
        Some(c) if !note.starts_with("tessel") => c.to_uppercase().chain(chars).collect(),
        _ => note.to_owned(),
    }
}

pub(crate) struct HostForm {
    /// a vercel sandbox, not a machine reached over ssh.
    vercel: bool,
    pub(crate) name: Entity<InputState>,
    pub(crate) ssh: Entity<InputState>,
    pub(crate) key: Entity<InputState>,
    port: Entity<InputState>,
    vcpus: u32,
    /// the sandbox keeps its disk between sessions.
    keep_disk: bool,
    /// a vercel token, when the keychain has none yet.
    token: Entity<InputState>,
    team: Entity<InputState>,
    project: Entity<InputState>,
    /// the keychain has a vercel token already (asked once, when the form opens).
    has_token: bool,
    changing_token: bool,
}

impl HostForm {
    pub(crate) fn filled(&self, cx: &App) -> bool {
        use super::profile::filled;
        if self.vercel {
            filled(&self.name, cx) && (self.has_token || filled(&self.token, cx)) && filled(&self.team, cx) && filled(&self.project, cx)
        } else {
            filled(&self.ssh, cx)
        }
    }

    pub(crate) fn changing_token(&self) -> bool {
        self.changing_token
    }

    pub(crate) fn set_changing_token(&mut self, on: bool) {
        self.changing_token = on;
    }

    pub(crate) fn set_vercel(&mut self, on: bool) {
        self.vercel = on;
    }

    pub(crate) fn is_vercel(&self) -> bool {
        self.vercel
    }

    pub(crate) fn vcpus(&self) -> u32 {
        self.vcpus
    }

    pub(crate) fn set_vcpus(&mut self, n: u32) {
        self.vcpus = n;
    }

    pub(crate) fn keep_disk(&self) -> bool {
        self.keep_disk
    }

    pub(crate) fn set_keep_disk(&mut self, on: bool) {
        self.keep_disk = on;
    }

    pub(crate) fn has_token(&self) -> bool {
        self.has_token
    }

    pub(crate) fn token_input(&self) -> &Entity<InputState> {
        &self.token
    }

    pub(crate) fn team_input(&self) -> &Entity<InputState> {
        &self.team
    }

    pub(crate) fn project_input(&self) -> &Entity<InputState> {
        &self.project
    }
}

enum Progress {
    Said(Said),
    Done(Box<Host>, Result<(), String>),
}

fn via_words(via: &str) -> &str {
    match via.split_once(", ") {
        Some((_, delay)) => delay,
        None if via == "ssh" => "over SSH",
        None => via,
    }
}

/// what a machine's tile shows: this mac, a server, or a sandbox in the cloud.
fn machine_icon(host: Option<&Host>) -> &'static str {
    match host {
        None => "laptop",
        Some(h) if h.vercel.is_some() => "cloud",
        Some(_) => "server",
    }
}

impl HostsView {
    pub(crate) fn new(home: PathBuf) -> Self {
        Self { list: Hosts::load(&home), net: tessel_remote::net::Net::load(&home), home, ..Default::default() }
    }
}

pub(crate) fn this_machine() -> &'static str {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| Some(tessel_remote::setup::machine_name()).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| "This Mac".into()))
}

impl Shell {
    pub(crate) fn hosts_reload(&mut self) {
        self.hosts.list = Hosts::load(&self.hosts.home);
        self.hosts.net = tessel_remote::net::Net::load(&self.hosts.home);
    }

    /// change how sandboxes are reached: saved, told to the sandboxes that
    /// are running (both ends have to agree), and the one shown connected again.
    fn set_net(&mut self, change: impl FnOnce(&mut tessel_remote::net::Net), window: &mut Window, cx: &mut Context<Self>) {
        let mut net = self.hosts.net.clone();
        change(&mut net);
        if let Err(e) = net.save(&self.hosts.home) {
            self.hosts.said = Some(format!("{e:#}"));
            cx.notify();
            return;
        }
        self.hosts.net = net;
        let sandboxes: Vec<Host> = self.hosts.list.hosts.iter().filter(|h| h.vercel.is_some()).cloned().collect();
        let shown = self.hosts.list.current.clone().filter(|id| sandboxes.iter().any(|h| &h.id == id));
        if sandboxes.is_empty() {
            self.hosts.said = Some("Saved. Sandboxes added from now on are reached this way.".into());
            cx.notify();
            return;
        }
        self.hosts.said = Some("Telling the sandboxes that are running…".into());
        let home = self.hosts.home.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let told = tokio::runtime::Builder::new_current_thread().enable_all().build().map(|rt| {
                rt.block_on(async {
                    let mut n = 0;
                    for h in &sandboxes {
                        if matches!(tessel_remote::vercel::reconfigure(&home, h).await, Ok(true)) {
                            n += 1;
                        }
                    }
                    n
                })
            });
            let _ = tx.send(told.unwrap_or(0));
        });
        cx.spawn_in(window, async move |this, cx| {
            let n = rx.await.unwrap_or(0);
            let _ = in_window(&this, cx, |this, _, cx| {
                this.hosts.said = Some(match n {
                    0 => "Saved. Sandboxes get it when they next start.".into(),
                    1 => "Saved, and the running sandbox started its service again with it.".into(),
                    n => format!("Saved, and {n} running sandboxes started their service again with it."),
                });
                // the one shown, connected again the new way.
                if let Some(id) = shown {
                    this.cmd(Cmd::Host(Some(id)));
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// what the window shows, by name.
    pub(crate) fn host_label(&self) -> String {
        match self.hosts.list.current.as_deref() {
            None => this_machine().to_owned(),
            Some(id) => self.hosts.list.get(id).map_or_else(|| id.to_owned(), |h| h.name.clone()),
        }
    }

    pub(crate) fn on_host(&self) -> bool {
        self.hosts.list.current.is_some()
    }

    /// show another machine: `None` is this mac.
    pub(crate) fn switch_host(&mut self, to: Option<String>, cx: &mut Context<Self>) {
        self.hosts_reload();
        if self.hosts.list.current == to {
            return;
        }
        if let Some(leaving) = self.hosts.list.current().filter(|h| h.vercel.is_some()).map(|h| h.id.clone())
            && self.model.sessions.iter().any(|s| s.run_state.is_busy() || !s.tasks.is_empty() || s.run.as_ref().is_some_and(|r| !r.done()))
        {
            self.cmd(Cmd::KeepAwake(leaving));
        }
        self.hosts.list.current = to.clone();
        if let Err(e) = self.hosts.list.save(&self.hosts.home) {
            self.error = Some(format!("Couldn't save which machine to show: {e}"));
        }
        self.let_go_of_host();
        self.cmd(Cmd::Host(to));
        cx.notify();
    }

    /// forget what the last machine had: its chats, terminals and pages aren't this one's.
    fn let_go_of_host(&mut self) {
        self.model.open = None;
        self.model.others.clear();
        self.model.set_sessions(Vec::new());
        self.model.connection = crate::model::Connection::Connecting;
        self.awaiting = None;
        self.views.clear();
        self.followed.clear();
        self.warm.clear();
        self.warming = None;
        self.scripts.clear();
        self.scripts_tried.clear();
        self.terms.clear();
        self.pane_terms.clear();
        self.ws_session = None;
        self.have_sessions = false;
        self.new_project = None;
        self.starts.forget();
        self.to_fix = Default::default();
        self.reflow_sidebar();
    }

    pub(crate) fn host_connected(&mut self, host: Option<String>, via: String) {
        self.hosts_reload();
        self.hosts.on = host;
        self.hosts.via = via;
    }

    /// set a host up (or bring it up to date), off the ui thread, showing each step.
    pub(crate) fn host_setup(&mut self, id: String, opts: Options, switch_after: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.hosts.run.as_ref().is_some_and(|r| r.done.is_none()) {
            return;
        }
        let Some(mut host) = Hosts::load(&self.hosts.home).get(&id).cloned() else { return };
        let home = self.hosts.home.clone();
        self.hosts.run = Some(SetupRun { host: id, steps: Vec::new(), progress: None, done: None, switch_after, started: Instant::now(), took: None });
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Progress>();
        let spawned = std::thread::Builder::new().name("tessel-host-setup".into()).spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = tx.send(Progress::Done(Box::new(host), Err(e.to_string())));
                    return;
                }
            };
            let said = tx.clone();
            let mut say = move |s: Said| {
                let _ = said.send(Progress::Said(s));
            };
            let result = rt.block_on(tessel_remote::setup::setup(&home, &mut host, &opts, &mut say));
            let _ = tx.send(Progress::Done(Box::new(host), result.map_err(|e| format!("{e:#}"))));
        });
        if let Err(e) = spawned {
            self.hosts.run = None;
            self.error = Some(e.to_string());
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            while let Some(p) = rx.recv().await {
                let mut batch = vec![p];
                while let Ok(more) = rx.try_recv() {
                    batch.push(more);
                }
                let alive = in_window(&this, cx, |this, _, cx| {
                    for p in batch {
                        this.host_progress(p, cx);
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn host_progress(&mut self, p: Progress, cx: &mut Context<Self>) {
        let Some(run) = self.hosts.run.as_mut() else { return };
        match p {
            Progress::Said(Said::Step(s)) => {
                run.progress = None;
                run.steps.push((s, Vec::new()));
            }
            Progress::Said(Said::Note(n)) => match run.steps.last_mut() {
                Some((_, notes)) => notes.push(n),
                None => run.steps.push((n, Vec::new())),
            },
            Progress::Said(Said::Progress(done, of)) => run.progress = Some((done, of)),
            Progress::Done(host, result) => {
                // what was learned is kept, even when a later step failed.
                let mut list = Hosts::load(&self.hosts.home);
                list.put((*host).clone());
                if let Err(e) = list.save(&self.hosts.home) {
                    self.error = Some(format!("Couldn't save the host: {e}"));
                }
                let ok = result.is_ok();
                let (switch, id) = (run.switch_after, run.host.clone());
                run.finish(result);
                self.hosts_reload();
                if ok && switch {
                    self.switch_host(Some(id), cx);
                } else if ok && self.hosts.list.current.as_deref() == Some(id.as_str()) {
                    // shown now: connect again, to the daemon as it is now.
                    self.cmd(Cmd::Host(Some(id)));
                }
            }
        }
    }

    /// the add form's fields, made when the page shows it (inputs need the window).
    pub(crate) fn ensure_host_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.hosts.relay_input.is_none() {
            let url = match &self.hosts.net.relay {
                tessel_remote::net::Relay::Own(u) => u.clone(),
                _ => String::new(),
            };
            self.hosts.relay_input = Some(cx.new(|cx| {
                let mut s = InputState::new(window, cx).placeholder("https://relay.example.com");
                s.set_value(url, window, cx);
                s
            }));
        }
        if let Some(which) = self.hosts.flow_next.take() {
            match which {
                Some(id) => self.setup_flow_bring(id, window, cx),
                None => self.setup_flow_new(window, cx),
            }
        }
        if !self.hosts.adding || self.hosts.form.is_some() {
            return;
        }
        let field = |placeholder: &'static str, value: &str, window: &mut Window, cx: &mut Context<Self>| {
            let value = value.to_owned();
            cx.new(|cx| {
                let mut s = InputState::new(window, cx).placeholder(placeholder);
                s.set_value(value, window, cx);
                s
            })
        };
        let saved: serde_json::Value = std::fs::read(tessel_remote::vercel::config(&self.hosts.home)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let has_token = super::INDOORS.load(std::sync::atomic::Ordering::Relaxed) || tessel_remote::vercel::token().is_some();
        self.hosts.form = Some(HostForm {
            vercel: false,
            name: field("Build server", "", window, cx),
            ssh: field("you@host.example.com, or a Host from ~/.ssh/config", "", window, cx),
            key: field("~/.ssh/id_ed25519", "", window, cx),
            port: field("7731", &tessel_remote::quic::DEFAULT_PORT.to_string(), window, cx),
            vcpus: 2,
            keep_disk: true,
            token: cx.new(|cx| InputState::new(window, cx).placeholder("vcp_…").masked(true)),
            team: field("team_…", saved["team"].as_str().unwrap_or(""), window, cx),
            project: field("prj_…", saved["project"].as_str().unwrap_or(""), window, cx),
            has_token,
            changing_token: false,
        });
        if let Some(f) = &self.hosts.form {
            f.ssh.update(cx, |s, cx| s.focus(window, cx));
        }
    }

    /// the setup flow, for a new box (opened at the next frame, which has the window).
    pub(crate) fn add_host_open(&mut self, cx: &mut Context<Self>) {
        self.hosts.flow_next = Some(None);
        cx.notify();
    }

    /// the box the form describes, checked (and its vercel token and project
    /// kept, if it's a sandbox): with its udp port. what's wrong, if anything is.
    pub(crate) fn form_host(&mut self, cx: &mut Context<Self>) -> Result<(Host, u16), String> {
        let Some(f) = self.hosts.form.as_ref() else { return Err("…".into()) };
        let text = |e: &Entity<InputState>, cx: &App| e.read(cx).value().trim().to_owned();
        let name = text(&f.name, cx);
        if f.vercel {
            if name.is_empty() {
                return Err("Name the sandbox: it's how Vercel knows it, and how it's found again.".into());
            }
            let token = text(&f.token, cx);
            if !token.is_empty() {
                tessel_remote::vercel::save_token(&token).map_err(|e| format!("Couldn't keep the token in the keychain: {e}"))?;
            }
            if !f.has_token && token.is_empty() {
                return Err("Paste a Vercel token (vercel.com › Account Settings › Tokens).".into());
            }
            let (team, project) = (text(&f.team, cx), text(&f.project, cx));
            if team.is_empty() || project.is_empty() {
                return Err("Say which Vercel team and project the sandbox goes in.".into());
            }
            let cfg = serde_json::json!({"team": team, "project": project});
            std::fs::write(tessel_remote::vercel::config(&self.hosts.home), serde_json::to_vec_pretty(&cfg).unwrap_or_default()).map_err(|e| format!("Couldn't save the team and project: {e}"))?;
            let mut host = Host::sandbox(&name, f.vcpus);
            if let Some(sb) = host.vercel.as_mut() {
                sb.persistent = f.keep_disk;
            }
            Ok((host, tessel_remote::quic::DEFAULT_PORT))
        } else {
            let (ssh, port) = (text(&f.ssh, cx), text(&f.port, cx));
            if ssh.is_empty() {
                return Err("Say how ssh reaches it: you@host, or a Host from your ~/.ssh/config.".into());
            }
            let port = if port.is_empty() { tessel_remote::quic::DEFAULT_PORT } else { port.parse::<u16>().map_err(|_| format!("{port} isn't a port."))? };
            let mut host = Host::new(&name, &ssh);
            host.key = Some(text(&f.key, cx)).filter(|k| !k.is_empty());
            Ok((host, port))
        }
    }

    /// stop a sandbox now, off the ui thread (it would stop by itself soon after nothing shows it).
    fn host_stop(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.hosts.list.get(id).cloned() else { return };
        if self.hosts.list.current.as_deref() == Some(id) {
            self.switch_host(None, cx);
        }
        let home = self.hosts.home.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let r = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string()).and_then(|rt| rt.block_on(tessel_remote::vercel::stop(&home, &host)).map_err(|e| format!("{e:#}")));
            let _ = tx.send(r);
        });
        self.hosts.said = Some("Stopping…".into());
        cx.spawn_in(window, async move |this, cx| {
            let r = rx.await.unwrap_or_else(|_| Err("it went away".into()));
            let _ = in_window(&this, cx, |this, _, cx| {
                this.hosts.said = Some(match r {
                    Ok(true) => "Stopped. Its disk is kept; showing it again starts it.".into(),
                    Ok(false) => "It wasn't running.".into(),
                    Err(e) => e,
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// say something under the shown machine's name; `fade` takes it away after a while.
    fn host_doing(&mut self, what: impl Into<String>, fade: bool, cx: &mut Context<Self>) {
        let what = what.into();
        self.hosts.doing = Some(what.clone());
        if fade {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(std::time::Duration::from_secs(6)).await;
                let _ = this.update(cx, |this, cx| {
                    if this.hosts.doing.as_deref() == Some(what.as_str()) {
                        this.hosts.doing = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    /// drop the connection to the machine shown and dial it again, keeping what's on screen.
    pub(crate) fn host_redial(&mut self, cx: &mut Context<Self>) {
        self.model.connection = crate::model::Connection::Connecting;
        self.cmd(Cmd::Redial);
        cx.notify();
    }

    /// restart tessel on the machine shown: its terminals and agents carry on
    /// under the new daemon.
    pub(crate) fn host_restart_tessel(&mut self, now: bool, cx: &mut Context<Self>) {
        let carries = crate::bridge::CARRIES_TURNS.load(std::sync::atomic::Ordering::Relaxed);
        let busy = if carries { 0 } else { self.model.sessions.iter().filter(|s| s.run_state.is_busy() || crate::shell::working_below(s)).count() };
        let what = match busy {
            _ if now => "Restarting tessel now…".to_owned(),
            0 => "Restarting tessel…".to_owned(),
            1 => "Restarting once 1 chat finishes its turn…".to_owned(),
            n => format!("Restarting once {n} chats finish their turns…"),
        };
        self.hosts.restarting = true;
        self.host_doing(what, false, cx);
        self.cmd(Cmd::Ask { tag: "host.restart", req: tessel_proto::Request::DaemonRestart { now, wait_secs: None, bin: None } });
    }

    pub(crate) fn host_restart_answer(&mut self, result: Result<tessel_proto::Response, String>, cx: &mut Context<Self>) {
        self.hosts.restarting = false;
        match result {
            Ok(tessel_proto::Response::Restarted { terminals, agents, cut_short, .. }) => {
                let n = |k: u32, one: &str| if k == 1 { format!("1 {one}") } else { format!("{k} {one}s") };
                let mut said = format!("Restarted. {} and {} carried on", n(terminals, "terminal"), n(agents, "agent"));
                if cut_short > 0 {
                    said.push_str(&format!(", {} cut short", n(cut_short, "turn")));
                }
                self.host_doing(said, true, cx);
            }
            Ok(_) => self.host_doing("Its tessel is too old to restart this way. Update tessel there.", true, cx),
            Err(e) => {
                self.hosts.doing = None;
                self.error = Some(format!("Couldn't restart tessel there: {e}"));
                cx.notify();
            }
        }
    }

    /// stop a sandbox and start it again: a fresh machine on the same disk.
    /// what was running there stops; the window dials it again, which starts it.
    pub(crate) fn host_reboot(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.hosts.list.get(id).cloned() else { return };
        let home = self.hosts.home.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let r = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string()).and_then(|rt| rt.block_on(tessel_remote::vercel::stop(&home, &host)).map_err(|e| format!("{e:#}")));
            let _ = tx.send(r);
        });
        self.host_doing("Stopping the sandbox…", false, cx);
        cx.spawn_in(window, async move |this, cx| {
            let r = rx.await.unwrap_or_else(|_| Err("it went away".into()));
            let _ = in_window(&this, cx, |this, _, cx| match r {
                Ok(_) => {
                    this.host_doing("Starting it again…", true, cx);
                    this.host_redial(cx);
                }
                Err(e) => {
                    this.hosts.doing = None;
                    this.error = Some(format!("Couldn't restart the sandbox: {e}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// take a host off this mac's list. a sandbox goes from vercel too
    /// (`in_vercel`): it, and the disk it kept. asked twice, either way.
    fn host_remove(&mut self, id: &str, in_vercel: bool, window: &mut Window, cx: &mut Context<Self>) {
        let mark = format!("{id}{}", if in_vercel { "" } else { "#tessel" });
        if self.hosts.confirm_remove.as_deref() != Some(mark.as_str()) {
            self.hosts.confirm_remove = Some(mark);
            cx.notify();
            return;
        }
        self.hosts.confirm_remove = None;
        let host = self.hosts.list.get(id).cloned();
        if self.hosts.list.current.as_deref() == Some(id) {
            self.switch_host(None, cx);
        }
        let Some(host) = host.filter(|h| in_vercel && h.vercel.is_some()) else {
            self.host_forget(id, cx);
            return;
        };
        // from vercel first: only once it's gone there does it leave the list,
        // so a failure never leaves a sandbox nobody can see.
        let home = self.hosts.home.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let r = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string()).and_then(|rt| rt.block_on(tessel_remote::vercel::delete(&home, &host)).map_err(|e| format!("{e:#}")));
            let _ = tx.send(r);
        });
        self.hosts.said = Some(format!("Deleting {id} from Vercel…"));
        let id = id.to_owned();
        cx.spawn_in(window, async move |this, cx| {
            let r = rx.await.unwrap_or_else(|_| Err("it went away".into()));
            let _ = in_window(&this, cx, |this, _, cx| {
                match r {
                    Ok(()) => {
                        this.hosts.said = Some(format!("Deleted {id}, in Vercel too."));
                        this.host_forget(&id, cx);
                    }
                    Err(e) => this.hosts.said = Some(format!("Couldn't delete it from Vercel, so it's still here: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// off this mac's list, and nothing else.
    fn host_forget(&mut self, id: &str, cx: &mut Context<Self>) {
        let mut list = Hosts::load(&self.hosts.home);
        list.remove(id);
        if let Err(e) = list.save(&self.hosts.home) {
            self.error = Some(format!("Couldn't save the hosts: {e}"));
        }
        if self.hosts.run.as_ref().is_some_and(|r| r.host == id && r.done.is_some()) {
            self.hosts.run = None;
        }
        self.hosts_reload();
        cx.notify();
    }

    /// claude's sign-in, in a terminal on the host the window shows.
    fn host_sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_settings(cx);
        self.run_in_terminal("claude".into(), crate::ui::Module::Terminal, window, cx);
    }

    // ---- drawing ------------------------------------------------------------------

    /// the top of the sidebar: which machine this is (a card with its
    /// picture, its name and how it's doing), and the others to switch to.
    pub(crate) fn host_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let me = cx.entity().downgrade();
        let label = self.host_label();
        let remote = self.on_host();
        let down = matches!(self.model.connection, crate::model::Connection::Down(_));
        let connecting = !matches!(self.model.connection, crate::model::Connection::Connected);
        let mut about = if self.factory_view && self.factory_on() {
            let busy = self.tasks.iter().filter(|t| !t.cleared && t.state != tessel_proto::task::TaskState::Planned && self.task_live(t)).count() + self.run_chats().filter(|s| self.chat_mark(s) == super::frame::Mark::Working).count();
            vec![match busy {
                0 => "Nothing running".to_owned(),
                n => format!("{n} running"),
            }]
        } else {
            let (chats, working) = (self.model.sessions.len(), self.model.working());
            let chats = if chats == 1 { "1 chat".to_owned() } else { format!("{chats} chats") };
            std::iter::once(chats).chain((working > 0).then(|| format!("{working} working"))).collect()
        };
        if remote {
            about.push(via_words(&self.hosts.via).to_owned());
        }
        let about = if let Some(d) = self.hosts.doing.clone().filter(|_| remote) {
            d
        } else if down && remote {
            "Reconnecting…".to_owned()
        } else if connecting {
            "Connecting…".to_owned()
        } else {
            about.join(" · ")
        };
        let icon = machine_icon(self.hosts.list.current());
        let width = (self.drawer("sidebar").map_or(280., |d| d.w.value()) - 16.).max(220.);
        let picker = Popover::new("host-picker-popover").rounded(crate::theme::z(crate::theme::R_FLOAT))
            .p_0()
            .anchor(Anchor::TopLeft)
            .trigger(
                Button::new("host-picker")
                    .ghost()
                    .w_full()
                    .h(px(PICKER_H))
                    .px(px(8.))
                    .rounded(theme::z(theme::by_height(PICKER_H)))
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .gap(px(10.))
                            .child(super::avatar::machine(icon, 28., theme::nested(theme::by_height(PICKER_H), (PICKER_H - 28.) / 2.), &p))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(1.))
                                    .child(div().truncate().set(Type::Body).font_weight(FontWeight::SEMIBOLD).text_color(p.label).child(label))
                                    .child(div().truncate().set(Type::Subheadline).text_color(if down && remote { p.blocked } else { p.tertiary }).child(about)),
                            )
                            .child(Icon::empty().path("icons/chevron-down.svg").size(z(14.)).text_color(p.tertiary)),
                    ),
            )
            .content(move |_, _, cx| {
                let popover = cx.entity();
                let Some(shell) = me.upgrade() else { return div().into_any_element() };
                let this = shell.read(cx);
                let p = this.palette.get();
                let current = this.hosts.list.current.clone();
                let go = |to: Option<String>| {
                    let (me, popover) = (me.clone(), popover.clone());
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        popover.update(cx, |st, cx| st.dismiss(window, cx));
                        let _ = me.update(cx, |this, cx| this.switch_host(to.clone(), cx));
                    }
                };
                let machine = |id: SharedString, icon: &'static str, name: String, note: String, on: bool| {
                    h_flex()
                        .id(id)
                        .test_support()
                        .min_h(px(44.))
                        .px(px(8.))
                        .gap(px(10.))
                        .rounded(px(theme::R_TILE))
                        .when(on, |d| d.bg(p.selection))
                        .when(!on, |d| d.hover(|d| d.bg(p.hover)))
                        .child(super::avatar::machine(icon, 26., 6., &p))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(div().truncate().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child(name))
                                .when(!note.is_empty(), |d| d.child(div().truncate().set(Type::Subheadline).text_color(p.tertiary).child(note))),
                        )
                };
                let mut list = v_flex().w(px(width)).p(px(6.)).gap(px(2.)).child(
                    machine("host-mac".into(), "laptop", this_machine().to_owned(), String::new(), current.is_none()).on_click(go(None)),
                );
                for h in &this.hosts.list.hosts {
                    let note = if !h.ready() {
                        this.unready_words(&h.id).to_owned()
                    } else {
                        let arch = h.arch.as_deref().map_or_else(|| "Linux".to_owned(), |a| format!("Linux {a}"));
                        match h.transport {
                            Transport::Quic => arch,
                            Transport::Ssh => format!("{arch} · over SSH"),
                            Transport::Vercel => format!("{arch} · Vercel sandbox"),
                        }
                    };
                    let on = current.as_deref() == Some(h.id.as_str());
                    list = list.child(machine(SharedString::from(format!("host-{}", h.id)), machine_icon(Some(h)), h.name.clone(), note, on).on_click(go(Some(h.id.clone()))));
                }
                // what can be done to the machine shown, right here.
                if let Some(h) = current.as_deref().and_then(|id| this.hosts.list.get(id)) {
                    let (id, sandbox) = (h.id.clone(), h.vercel.is_some());
                    let busy = this.hosts.run.as_ref().is_some_and(|r| r.done.is_none());
                    let act = |f: Box<dyn Fn(&mut Shell, &mut Window, &mut Context<Shell>)>| {
                        let (me, popover) = (me.clone(), popover.clone());
                        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                            popover.update(cx, |st, cx| st.dismiss(window, cx));
                            let _ = me.update(cx, |this, cx| f(this, window, cx));
                        }
                    };
                    list = list
                        .child(theme::float_sep(&p))
                        .child(theme::float_item(&p, "host-redial", Some("refresh-ccw"), "Reconnect", None, false).test_support().on_click(act(Box::new(|this, _, cx| this.host_redial(cx)))))
                        .child(if this.hosts.restarting {
                            theme::float_item(&p, "host-restart-now", Some("rotate-cw"), "Restart now", None, false)
                                .test_support()
                                .on_click(act(Box::new(|this, _, cx| this.host_restart_tessel(true, cx))))
                        } else {
                            theme::float_item(&p, "host-restart", Some("rotate-cw"), "Restart tessel there", None, false)
                                .test_support()
                                .on_click(act(Box::new(|this, _, cx| this.host_restart_tessel(false, cx))))
                        });
                    if !busy {
                        let to = id.clone();
                        list = list.child(
                            theme::float_item(&p, "host-update", Some("download"), "Update tessel there", None, false)
                                .test_support()
                                .on_click(act(Box::new(move |this, w, cx| this.host_setup(to.clone(), Options::default(), false, w, cx)))),
                        );
                    }
                    if sandbox {
                        let (again, stop) = (id.clone(), id.clone());
                        list = list
                            .child(
                                theme::float_item(&p, "host-reboot", Some("power"), "Restart the sandbox", None, false)
                                    .test_support()
                                    .on_click(act(Box::new(move |this, w, cx| this.host_reboot(&again, w, cx)))),
                            )
                            .child(
                                theme::float_item(&p, "host-stop", Some("square"), "Stop the sandbox", None, false)
                                    .test_support()
                                    .on_click(act(Box::new(move |this, w, cx| this.host_stop(&stop, w, cx)))),
                            );
                    }
                    list = list.child(
                        theme::float_item(&p, "host-disconnect", Some("unplug"), "Disconnect", None, false)
                            .test_support()
                            .on_click(act(Box::new(|this, _, cx| this.switch_host(None, cx)))),
                    );
                    list = list.child(theme::float_sep(&p));
                }
                let settings = |adding: bool| {
                    let (me, popover) = (me.clone(), popover.clone());
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        popover.update(cx, |st, cx| st.dismiss(window, cx));
                        let _ = me.update(cx, |this, cx| {
                            if adding {
                                this.add_host_open(cx);
                            } else {
                                this.settings_section = "hosts";
                                this.open_settings(cx);
                            }
                        });
                    }
                };
                list.child(
                    h_flex()
                        .id("host-add")
                        .test_support()
                        .min_h(px(40.))
                        .px(px(8.))
                        .gap(px(10.))
                        .rounded(px(theme::R_TILE))
                        .hover(|d| d.bg(p.hover))
                        .child(div().size(px(26.)).flex_shrink_0().flex().items_center().justify_center().rounded(px(6.)).bg(p.fill).child(Icon::empty().path("icons/plus.svg").size(z(14.)).text_color(p.label)))
                        .child(div().set(Type::Body).text_color(p.label).child("Add a host"))
                        .on_click(settings(true)),
                )
                .child(theme::float_sep(&p))
                .child(theme::float_item(&p, "host-manage", Some("settings-2"), "Manage hosts…", None, false).test_support().on_click(settings(false)))
                .into_any_element()
            });
        // a pane of glass of its own, in liquid glass.
        div().relative().child(super::glass_spot(theme::R_CARD)).child(picker).into_any_element()
    }

    fn unready_words(&self, id: &str) -> &'static str {
        match self.hosts.run.as_ref().is_some_and(|r| r.host == id && r.done.is_none()) {
            true => "Setting up",
            false => "Not set up yet",
        }
    }

    /// Settings › Hosts.
    pub(crate) fn hosts_settings(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette.get();
        let current = self.hosts.list.current.clone();
        let card = || super::cards::frame(&p).overflow_hidden();
        let connected = |id: &str| self.hosts.on.as_deref() == Some(id) && matches!(self.model.connection, crate::model::Connection::Connected);

        // this mac, then each host: what it is, how it's doing, and one menu.
        let mut machines = card().child(self.machine_row("mac", "laptop", this_machine().to_owned(), String::new(), current.is_none(), None, cx));
        for h in &self.hosts.list.hosts {
            let showing = current.as_deref() == Some(h.id.as_str());
            let mut about = if !h.ready() {
                self.unready_words(&h.id).to_owned()
            } else {
                match (&h.vercel, h.transport) {
                    (Some(v), _) => format!("Vercel sandbox · {} CPUs", v.vcpus),
                    (None, Transport::Ssh) => format!("{} · over SSH", h.ssh),
                    (None, _) => h.ssh.clone(),
                }
            };
            if showing && connected(&h.id) {
                about = format!("{about} · {}", via_words(&self.hosts.via));
            }
            let icon = if h.vercel.is_some() { "cloud" } else { "server" };
            machines = machines.child(self.machine_row(&h.id, icon, h.name.clone(), about, showing, Some(h), cx));
            if let Some(run) = self.hosts.run.as_ref().filter(|r| r.host == h.id) {
                machines = machines.child(self.setup_steps(run));
            }
        }
        v_flex()
            .gap(theme::z(12.))
            .child(machines)
            .children(self.hosts.said.clone().map(|t| div().px_1().set(Type::Callout).text_color(p.secondary).child(t)))
            .child(
                card()
                    .child(
                        h_flex()
                            .id("net-advanced")
                            .test_support()
                            .aria_label(if self.hosts.net_open { "Advanced, open" } else { "Advanced, closed" })
                            .h(theme::z(44.))
                            .px(theme::z(16.))
                            .gap(theme::z(8.))
                            .hover(|d| d.bg(p.hover))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.hosts.net_open = !this.hosts.net_open;
                                cx.notify();
                            }))
                            .child(div().flex_1().set(Type::Body).child("Advanced"))
                            .child(Icon::empty().path(if self.hosts.net_open { "icons/chevron-down.svg" } else { "icons/chevron-right.svg" }).size(z(14.)).text_color(p.secondary)),
                    )
                    .when(self.hosts.net_open, |d| d.child(self.net_settings(cx))),
            )
    }

    /// one machine in Settings › Hosts: its tile, name and state; clicking shows it.
    #[allow(clippy::too_many_arguments)]
    fn machine_row(&self, id: &str, icon: &'static str, name: String, about: String, showing: bool, host: Option<&Host>, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let to = host.map(|h| h.id.clone());
        let ready = host.is_none_or(Host::ready);
        let group = SharedString::from(format!("host-row-{id}"));
        h_flex()
            .id(group.clone())
            .test_support()
            .group(group.clone())
            .h(theme::z(52.))
            .px(theme::z(16.))
            .when(!showing && ready, |d| {
                let to = to.clone();
                d.hover(|d| d.bg(p.hover)).on_click(cx.listener(move |this, _, _, cx| this.switch_host(to.clone(), cx)))
            })
            .child(h_flex().flex_1().min_w_0().h_full().gap(theme::z(12.)).when(host.is_some(), |d| d.border_t_1().border_color(p.separator))
            .child(super::avatar::machine(icon, 28., 8., &p))
            .child(v_flex().flex_1().min_w_0().child(div().set(Type::Body).truncate().child(name)).when(!about.is_empty(), |d| d.child(div().set(Type::Subheadline).text_color(p.secondary).truncate().child(about))))
            .when(showing, |d| d.child(h_flex().gap_1().child(Icon::empty().path("icons/check.svg").size(z(13.)).text_color(p.accent)).child(div().set(Type::Subheadline).text_color(p.secondary).child("Current"))))
            .when(!ready, |d| {
                let run = self.hosts.run.as_ref().filter(|r| r.done.is_none());
                d.children(host.filter(|h| run.is_none_or(|r| r.host != h.id)).map(|h| {
                    let to = h.id.clone();
                    let button = theme::button(&p, SharedString::from(format!("host-{}-set-up", h.id)), "Set up", None, theme::ButtonKind::Secondary);
                    match run {
                        Some(_) => button.opacity(0.5).cursor_default().tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new("One setup at a time").build(window, cx)).test_support(),
                        None => button.on_click(cx.listener(move |this, _, window, cx| this.host_setup(to.clone(), Options::default(), false, window, cx))).test_support(),
                    }
                }))
            })
            .children(host.map(|h| self.host_menu(h, showing, cx))))
            .into_any_element()
    }

    /// what can be done to a host, in one menu.
    fn host_menu(&self, h: &Host, showing: bool, cx: &mut Context<Self>) -> AnyElement {
        let me = cx.entity().downgrade();
        let (id, ready, sandbox) = (h.id.clone(), h.ready(), h.vercel.is_some());
        div()
            .id(SharedString::from(format!("host-{id}-menu-zone")))
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                Popover::new(SharedString::from(format!("host-{id}-menu"))).rounded(crate::theme::z(crate::theme::R_FLOAT))
                    .p_0()
                    .anchor(Anchor::TopRight)
                    .trigger(Button::new(SharedString::from(format!("host-{id}-more"))).ghost().small().icon(Icon::empty().path("icons/ellipsis.svg")).tooltip("More"))
                    .content(move |_, _, cx| {
                        let popover = cx.entity();
                        let Some(shell) = me.upgrade() else { return div().into_any_element() };
                        let this = shell.read(cx);
                        let p = this.palette.get();
                        let armed = this.hosts.confirm_remove.as_deref() == Some(id.as_str());
                        let armed_here = this.hosts.confirm_remove.as_deref() == Some(format!("{id}#tessel").as_str());
                        let busy = this.hosts.run.as_ref().is_some_and(|r| r.done.is_none());
                        let act = |f: Box<dyn Fn(&mut Shell, &mut Window, &mut Context<Shell>)>, close: bool| {
                            let (me, popover) = (me.clone(), popover.clone());
                            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                                if close {
                                    popover.update(cx, |st, cx| st.dismiss(window, cx));
                                }
                                let _ = me.update(cx, |this, cx| f(this, window, cx));
                            }
                        };
                        let i = |s: &str| SharedString::from(format!("host-{id}-{s}"));
                        let mut list = theme::float_list(&p).w(px(232.));
                        if ready && !showing {
                            let to = id.clone();
                            list = list.child(theme::float_item(&p, i("show"), Some("monitor"), "Show", None, false).test_support().on_click(act(Box::new(move |this, _, cx| this.switch_host(Some(to.clone()), cx)), true)));
                        }
                        if ready {
                            let to = id.clone();
                            list = list.child(theme::float_item(&p, i("bring"), Some("package"), "Copy your Claude…", None, false).test_support().on_click(act(Box::new(move |this, w, cx| this.setup_flow_bring(to.clone(), w, cx)), true)));
                        }
                        if showing {
                            list = list.child(theme::float_item(&p, i("sign-in"), Some("log-in"), "Sign in to Claude there", None, false).test_support().on_click(act(Box::new(|this, w, cx| this.host_sign_in(w, cx)), true)));
                        }
                        if !busy {
                            let to = id.clone();
                            list = list.child(
                                theme::float_item(&p, i("setup"), Some("refresh-cw"), if ready { "Update tessel there" } else { "Set up" }, None, false)
                                    .test_support()
                                    .on_click(act(Box::new(move |this, w, cx| this.host_setup(to.clone(), Options::default(), false, w, cx)), true)),
                            );
                        }
                        if sandbox && ready {
                            let to = id.clone();
                            list = list.child(theme::float_item(&p, i("stop"), Some("square"), "Stop the sandbox", None, false).test_support().on_click(act(Box::new(move |this, w, cx| this.host_stop(&to, w, cx)), true)));
                        }
                        let to = id.clone();
                        let list = list.child(theme::float_sep(&p));
                        if !sandbox {
                            return list
                                .child(
                                    theme::float_danger(&p, i("remove"), Some("trash"), if armed { "Click again to remove" } else { "Remove" }, armed.then_some("Tessel stays installed there"))
                                        .test_support()
                                        .on_click(act(Box::new(move |this, w, cx| this.host_remove(&to, false, w, cx)), armed)),
                                )
                                .into_any_element();
                        }
                        // a sandbox: deleted in vercel too, unless you say otherwise.
                        let keep = id.clone();
                        list.child(
                            theme::float_danger(
                                &p,
                                i("remove"),
                                Some("trash"),
                                if armed { "Click again to delete" } else { "Delete the sandbox" },
                                armed.then_some("Gone from Vercel too, with its disk. This can't be undone"),
                            )
                            .test_support()
                            .on_click(act(Box::new(move |this, w, cx| this.host_remove(&to, true, w, cx)), armed)),
                        )
                        .child(
                            theme::float_item(&p, i("forget"), Some("x"), if armed_here { "Click again to remove" } else { "Remove from tessel only" }, None, false)
                                .test_support()
                                .on_click(act(Box::new(move |this, w, cx| this.host_remove(&keep, false, w, cx)), armed_here)),
                        )
                        .into_any_element()
                    }),
            )
            .into_any_element()
    }

    /// Settings › Hosts › Sandbox connections: how sandboxes are reached.
    fn net_settings(&self, cx: &mut Context<Self>) -> Div {
        use tessel_remote::net::{Relay, Via};
        let p = self.palette.get();
        let net = &self.hosts.net;
        let via = match net.via {
            Via::Auto => "auto",
            Via::Quic => "quic",
            Via::Ws => "ws",
        };
        let via_about = match net.via {
            Via::Auto => "Directly, or over the web when a network blocks that.",
            Via::Quic => "Fails on networks that block it, instead of going slower.",
            Via::Ws => "Works on every network, about a third slower.",
        };
        let relay = match &net.relay {
            Relay::N0 => "n0",
            Relay::Own(_) => "own",
            Relay::None => "none",
        };
        let relay_about = match &net.relay {
            Relay::N0 => "Helps this Mac and a sandbox find each other. It can't read what's sent.",
            Relay::Own(_) => "Nothing goes through anyone else's servers.",
            Relay::None => "Slower to connect, and fails on strict networks.",
        };
        let quic = net.via != Via::Ws;
        let mut block = v_flex()
            .when(self.on_host(), |d| d.child(self.setting_row("This connection", "", div().set(Type::Callout).text_color(p.secondary).child(self.hosts.via.clone()))))
            .child(self.setting_row(
                "Connect to sandboxes",
                via_about,
                self.segmented("net-via", &[("auto", "Auto"), ("quic", "Directly"), ("ws", "Over the web")], via, cx, |this, v, w, cx| {
                    this.set_net(|n| n.via = match v { "quic" => Via::Quic, "ws" => Via::Ws, _ => Via::Auto }, w, cx)
                }),
            ));
        if quic {
            block = block.child(self.setting_row(
                "Helper server",
                relay_about,
                self.segmented("net-relay", &[("n0", "Public"), ("own", "Your own"), ("none", "None")], relay, cx, |this, v, w, cx| {
                    let typed = this.hosts.relay_input.as_ref().map(|i| i.read(cx).value().trim().to_owned()).unwrap_or_default();
                    match v {
                        "own" if typed.is_empty() => {
                            this.hosts.said = Some("Type your server's address below, then press Use it.".into());
                            this.hosts.relay_own_next = true;
                            cx.notify();
                        }
                        "own" => this.set_net(|n| n.relay = Relay::Own(typed), w, cx),
                        "none" => this.set_net(|n| n.relay = Relay::None, w, cx),
                        _ => this.set_net(
                            |n| {
                                n.relay = Relay::N0;
                                n.lookup = true;
                            },
                            w,
                            cx,
                        ),
                    }
                }),
            ));
            if (matches!(net.relay, Relay::Own(_)) || self.hosts.relay_own_next)
                && let Some(input) = &self.hosts.relay_input
            {
                block = block.child(
                    h_flex()
                        .px_4()
                        .pb_2()
                        .gap_2()
                        .child(div().flex_1().rounded(px(theme::R_TILE)).border_1().border_color(p.separator).bg(p.raised).px_2().py_1().child(div().id("net-relay-url").test_support().child(Input::new(input).appearance(false))))
                        .child(theme::button(&p, "net-relay-use", "Use it", None, ButtonKind::Secondary).test_support().on_click(cx.listener(|this, _, window, cx| {
                            let url = this.hosts.relay_input.as_ref().map(|i| i.read(cx).value().trim().to_owned()).unwrap_or_default();
                            this.hosts.relay_own_next = false;
                            this.set_net(|n| n.relay = Relay::Own(url), window, cx);
                        }))),
                );
            }
            let own = matches!(net.relay, Relay::Own(_));
            let lookup = net.lookup;
            block = block.child(self.setting_row(
                "Public directory",
                if own { "Finds a sandbox by its key. Off, your own server does it." } else { "Finds a sandbox by its key. Turning it off needs your own server." },
                Switch::new("net-lookup").checked(lookup).disabled(!own).on_click(cx.listener(|this, on: &bool, window, cx| {
                    let on = *on;
                    this.set_net(|n| n.lookup = on, window, cx);
                })),
            ));
        }
        block
    }

    fn setup_steps(&self, run: &SetupRun) -> Div {
        let p = self.palette.get();
        let ready = matches!(run.done, Some(Ok(()))).then(|| format!("Ready, in {}s", run.took.unwrap_or_default().as_secs()));
        v_flex()
            .px_4()
            .pb_4()
            .pl(px(58.))
            .gap(z(12.))
            .child(self.steps_el(run))
            .children(ready.map(|t| div().set(Type::Subheadline).text_color(p.secondary).child(t)))
    }

    pub(crate) fn steps_el(&self, run: &SetupRun) -> Div {
        let p = self.palette.get();
        use super::frame::{Mark, mark};
        let row = |kind: Mark, words: String| h_flex().gap(z(10.)).items_start().child(mark(kind, true, &p).mt(z(1.))).child(div().flex_1().min_w_0().set(Type::Body).text_color(p.label).child(words));
        let mut list = v_flex().w_full().gap(z(12.));
        if run.steps.is_empty() && run.done.is_none() {
            list = list.child(row(Mark::Working, "Starting…".into()));
        }
        for part in parts(run) {
            let kind = match part.state {
                StepState::Going => Mark::Working,
                StepState::Failed => Mark::Failed,
                StepState::Skipped => Mark::Needs,
                StepState::Done => Mark::Done,
            };
            let bar = run.progress.filter(|_| part.state == StepState::Going);
            list = list.child(
                v_flex()
                    .w_full()
                    .gap(z(2.))
                    .child(row(kind, part.words))
                    .children(part.notes.into_iter().map(|note| div().pl(z(24.)).set(Type::Subheadline).text_color(p.secondary).child(note)))
                    .children(bar.map(|(done, of)| div().w_full().pl(z(24.)).pt(z(6.)).child(progress_bar(done, of, theme::working(&p), p.fill, p.secondary)))),
            );
        }
        if let Some(Err(e)) = &run.done {
            list = list.child(div().pl(z(24.)).set(Type::Callout).text_color(p.failed).child(e.clone()));
        }
        list
    }
}

/// how far something is: a thin bar, and "4.1 of 12.3 MB".
pub(crate) fn progress_bar(done: u64, of: u64, ink: Hsla, track: Hsla, words: Hsla) -> Div {
    let share = if of == 0 { 0.0 } else { (done as f32 / of as f32).clamp(0.0, 1.0) };
    let mb = |b: u64| b as f64 / 1_048_576.0;
    v_flex()
        .gap(px(5.))
        .w_full()
        .child(div().h(px(4.)).w_full().rounded_full().bg(track).child(div().h_full().w(relative(share)).rounded_full().bg(ink)))
        .child(div().text_size(px(12.)).text_color(words).child(format!("{:.1} of {:.1} MB", mb(done), mb(of))))
}

#[cfg(test)]
mod tests {
    use super::{SetupRun, StepState, parts};
    use core::prelude::v1::test;

    fn run(steps: &[(&str, &[&str])], done: Option<Result<(), String>>) -> SetupRun {
        let steps = steps.iter().map(|(s, n)| ((*s).to_owned(), n.iter().map(|n| (*n).to_owned()).collect())).collect();
        SetupRun { host: "a".into(), steps, progress: None, done, switch_after: false, started: std::time::Instant::now(), took: None }
    }

    #[test]
    fn a_finished_step_reads_as_done_and_one_that_gave_way_does_not() {
        let seen = |r: &SetupRun| parts(r).into_iter().map(|p| (p.words, p.state, p.notes)).collect::<Vec<_>>();
        let part = |words: &str, state, notes: &[&str]| (words.to_owned(), state, notes.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>());
        let r = run(
            &[
                ("Reaching sam@devbox over ssh", &[]),
                ("Copying tessel to devbox (linux x86_64)", &["tesseld, 12.3 MB"]),
                ("Letting this Mac in", &[]),
                ("Starting tessel's service", &[]),
                ("Installing Claude Code", &["couldn't install it (no curl)"]),
                ("Bringing your Claude", &["1.4 MB"]),
                ("Connecting over QUIC", &["timed out"]),
                ("Connecting over ssh", &[]),
            ],
            None,
        );
        assert_eq!(
            seen(&r),
            [
                part("Reached sam@devbox", StepState::Done, &[]),
                part("Installed tessel", StepState::Done, &[]),
                part("Setting up Claude", StepState::Skipped, &["Couldn't install it (no curl)"]),
                part("Connecting over SSH", StepState::Going, &["Timed out"]),
            ]
        );
        assert_eq!(seen(&run(&[("Connecting over QUIC", &[])], Some(Ok(())))), [part("Connected directly", StepState::Done, &[])]);
        assert_eq!(seen(&run(&[("Copying tessel in (linux arm64)", &["already up to date"])], Some(Err("no".into())))), [part("Installing tessel", StepState::Failed, &[])]);
    }
}
