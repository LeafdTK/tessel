//! `tesselctl mcp`: tessel as tools for an agent, over the model context
//! protocol on stdin/stdout.
//!
//! every agent tessel starts gets this server, scoped to its own session by
//! `TESSEL_SESSION`. through it an agent can do anything a person can click
//! (the window's command table) and draw live ui in its chat (surfaces).
//! it's this small binary, not a runtime: it starts in milliseconds and only
//! connects to the daemon when a tool is first used.

use tessel_client::Client;
use tessel_proto::surface::{KINDS, SurfaceOp};
use tessel_proto::{Request, Response, SessionId};
use std::time::Duration;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const WINDOW: &str = "Run a tessel window command: anything a person can click. Only when the person asks you to change the window. \
e.g. {\"cmd\":\"pane.show\",\"args\":{\"module\":\"changes\"}}, {\"cmd\":\"pane.size\",\"args\":{\"pane\":\"terminal\",\"size\":0.3}}. \
{\"cmd\":\"ui.ls\"} shows what's on screen; {\"cmd\":\"commands.list\"} lists every command.";

/// window commands an agent may not run. tessel's tools run without asking,
/// so anything that loses work or changes what agents may do stays with people.
const FOR_PEOPLE: &[(&str, &str)] = &[
    ("session.delete", "it deletes a session and its history"),
    ("daemon.set", "it changes what agents are allowed to do"),
    ("layout.reset", "it throws away the layout they made"),
];

const TEAM_GUIDE: &str = include_str!("../../../docs/your-teams.md");

fn tools() -> Value {
    let kinds: Vec<String> = KINDS.iter().map(|(k, about)| if about.is_empty() { (*k).to_owned() } else { format!("{k} ({about})") }).collect();
    let surface = format!(
        "Live UI in the chat, instead of markdown tables, ASCII art or status paragraphs, when a result reads better as UI \
(metrics, comparisons, checklists, progress, choices). ops: put (surface, node, region inline|pane), set (surface, element id or none for the top, props: merged in place), remove. \
An element is {{\"k\": kind, \"id\"?, \"p\": props, \"c\": children}}. Clicks and picks come back as <surface-event surface=… element=… act=… value=…/>. \
tessel draws it in its own style: you pick structure and tone, not colours. Kinds: {}.",
        kinds.join("; ")
    );
    json!([
        {
            "name": "tessel_window",
            "description": WINDOW,
            "inputSchema": {"type": "object", "properties": {
                "cmd": {"type": "string", "description": "a command id, like pane.split"},
                "args": {"type": "object"}
            }, "required": ["cmd"]}
        },
        {
            "name": "tessel_layout",
            "description": "Read or replace the window layout (ui.json), only when asked. A write answers with what the checker found. Format: ui/README.md in tessel's home.",
            "inputSchema": {"type": "object", "properties": {
                "json": {"type": "object", "description": "the new ui.json; leave out to read the current one"}
            }}
        },
        {
            "name": "tessel_terminal",
            "description": "A terminal of the person's own, only when they ask for one. Run your own commands with Bash. \
ops: open (command: what to run, or leave out for a shell; show: put it in a new pane, only when the person asked for one, default false) -> its id; \
run (term, command: typed, then return); send (term, text: typed as is; \\u0003 is ctrl-c); \
read (term, history: also what scrolled away) -> its text; wait (term, text: until the screen shows it, or leave out to wait for it to exit; timeout seconds, default 30); \
list; close (term).",
            "inputSchema": {"type": "object", "properties": {
                "op": {"type": "string", "enum": ["open", "run", "send", "read", "wait", "list", "close"]},
                "term": {"type": "integer"},
                "command": {"type": "string"},
                "text": {"type": "string"},
                "show": {"type": "boolean"},
                "history": {"type": "boolean"},
                "timeout": {"type": "number"}
            }, "required": ["op"]}
        },
        {
            "name": "tessel_browser",
            "description": "A real browser page the person watches live. Use it to check UI you build: open (no url: this workspace's server), use it, screenshot it. \
snapshot gives an outline with refs (e12) to act on; take a new one after navigating. \
ops: open (url?), back, forward, reload, snapshot (root?), read (text, with selectors), screenshot, click (ref | selector | x,y), type (text, ref|selector?), select (value, ref|selector), key, scroll (dy, dx).",
            "inputSchema": {"type": "object", "properties": {
                "op": {"type": "string", "enum": ["open", "back", "forward", "reload", "snapshot", "read", "screenshot", "click", "type", "select", "key", "scroll"]},
                "url": {"type": "string"},
                "ref": {"type": "string", "description": "an element from a snapshot: e12"},
                "root": {"type": "string", "description": "snapshot: only under this ref or selector"},
                "value": {"type": "string", "description": "select: the option's value or text"},
                "selector": {"type": "string", "description": "a CSS selector, as read gives them"},
                "x": {"type": "number"},
                "y": {"type": "number"},
                "text": {"type": "string"},
                "key": {"type": "string"},
                "dx": {"type": "number"},
                "dy": {"type": "number"}
            }, "required": ["op"]}
        },
        {
            "name": "tessel_workflow_save",
            "description": "Save a tessel workflow (YAML), to run again from a form. It answers with problems: fix and save until it's clean.",
            "inputSchema": {"type": "object", "properties": {
                "name": {"type": "string"},
                "yaml": {"type": "string"}
            }, "required": ["name", "yaml"]}
        },
        {
            "name": "tessel_prove",
            "description": "Check your finished change: the repository's verify commands, its house rules (.tessel/rules) and independent reviewers. Answers with what failed and where.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "tessel_task",
            "description": "Tasks, ids by prefix. add (title, about: one plain line for them, spec, repo, after, goal, ready, land, plan, accept), accept (items: a goal's; id, accept: a step's), note (text, after; alone: only those), tell, decide, remember, outcome, due (text), finish (land), choose (index), settings (patch), repo (title, owner, design), notify (kind, text), link (id, port, download): a URL, slack (text, files, id): tells them",
            "inputSchema": {"type": "object", "properties": {
                "op": {"type": "string", "enum": ["add", "list", "show", "note", "start", "land", "drop", "clear", "restore", "tell", "choose", "settings", "outcome", "presence", "decide", "repo", "notify", "remember", "accept", "walk", "due", "link", "slack", "finish"]},
                "plan": {"type": "boolean"},
                "owner": {"type": "string"},
                "design": {"type": "string"},
                "kind": {"type": "string"},
                "patch": {"type": "object"},
                "index": {"type": "integer"},
                "files": {"type": "array"},
                "port": {"type": "integer"},
                "repo": {"type": "string"},
                "id": {"type": "string"},
                "goal": {"type": "string"},
                "title": {"type": "string"},
                "spec": {"type": "string"},
                "about": {"type": "string"},
                "text": {"type": "string"},
                "after": {"type": "array", "items": {"type": "string"}},
                "alone": {"type": "boolean"},
                "accept": {"type": "array", "items": {"type": "string"}},
                "items": {"type": "array", "items": {"type": "object"}},
                "ready": {"type": "boolean"},
                "land": {"type": "string"},
                "share": {"type": "boolean"},
                "download": {"type": "boolean"},
                "fresh": {"type": "boolean"}
            }, "required": ["op"]}
        },
        {
            "name": "tessel_team",
            "description": "Your team's work with other teams. call (workflow: \"team/what\", with: what it takes, by name) hands work over; status says how what was handed over went; remember (text) keeps one line the team needs next time.",
            "inputSchema": {"type": "object", "properties": {
                "op": {"type": "string", "enum": ["call", "status", "remember"]},
                "workflow": {"type": "string"},
                "with": {"type": "object", "additionalProperties": {"type": "string"}},
                "text": {"type": "string"}
            }, "required": ["op"]}
        },
        {
            "name": "tessel_team",
            "description": "The person's teams. call (workflow: \"team/what\", with: what it takes, by name) hands work over; ask (team: its id, text) passes on what none of its work fits; status says how what was handed over went; guide says how a team and its workflows are written; propose (id, why, yaml: the TEAM.yaml, workflows: each one's YAML by its name) puts a new team to the person, who decides. For a ready-made team, propose with only its id and why. Proposing an id again replaces what waits.",
            "inputSchema": {"type": "object", "properties": {
                "op": {"type": "string", "enum": ["call", "ask", "status", "guide", "propose"]},
                "team": {"type": "string"},
                "text": {"type": "string"},
                "workflow": {"type": "string"},
                "with": {"type": "object", "additionalProperties": {"type": "string"}},
                "id": {"type": "string", "description": "lowercase letters, digits and dashes"},
                "why": {"type": "string", "description": "a line or two for the person"},
                "yaml": {"type": "string"},
                "workflows": {"type": "object", "additionalProperties": {"type": "string"}}
            }, "required": ["op"]}
        },
        {
            "name": "tessel_slack",
            "description": "Read a Slack channel through tessel (use this, not other Slack tools) and file a task for each thing asked there.",
            "inputSchema": {"type": "object", "properties": {
                "channel": {"type": "string"},
                "repo": {"type": "string"},
                "since": {"type": "string", "description": "YYYY-MM-DD or 7d"},
                "note": {"type": "string"},
                "start": {"type": "boolean"}
            }, "required": ["channel"]}
        },
        {
            "name": "tessel_ask",
            "description": "Ask the person and wait, as a small form in the chat, instead of ending your turn with a question. A few fields, the likely answer first. Answers come back as JSON by field id.",
            "inputSchema": {"type": "object", "properties": {
                "title": {"type": "string"},
                "note": {"type": "string"},
                "fields": {"type": "array", "items": {"type": "object", "properties": {
                    "id": {"type": "string"},
                    "label": {"type": "string"},
                    "type": {"type": "string", "enum": ["text", "long", "select", "multiselect", "toggle"]},
                    "options": {"type": "array", "items": {"type": "string"}},
                    "optional": {"type": "boolean"},
                    "placeholder": {"type": "string"}
                }, "required": ["id", "label"]}},
                "submit": {"type": "string"}
            }, "required": ["fields"]}
        },
        {
            "name": "tessel_surface",
            "description": surface,
            "inputSchema": {"type": "object", "properties": {
                "op": {"type": "string", "enum": ["put", "set", "remove"]},
                "surface": {"type": "string"},
                "node": {"type": "object"},
                "region": {"type": "string", "enum": ["inline", "pane"], "description": "put: where it shows (default inline)"},
                "element": {"type": "string", "description": "set: the id of the element to change; leave out for the surface's top element"},
                "props": {"type": "object", "description": "set: props to merge (null removes one)"}
            }, "required": ["op", "surface"]}
        }
    ])
}

fn keep_shot(png: &str, url: &str) -> Option<String> {
    use base64::Engine as _;
    let dir = std::path::PathBuf::from(std::env::var_os("TESSEL_SHOTS")?);
    std::fs::create_dir_all(&dir).ok()?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(png).ok()?;
    let n = std::fs::read_dir(&dir).map(|d| d.flatten().count()).unwrap_or(0) + 1;
    let page = url.split("://").nth(1).unwrap_or(url).split_once('/').map_or("", |(_, p)| p);
    let slug: String = page.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect::<String>().trim_matches('-').chars().take(40).collect();
    let path = dir.join(format!("{n:02}-{}.png", if slug.is_empty() { "home" } else { &slug }));
    std::fs::write(&path, bytes).ok()?;
    Some(path.to_string_lossy().into_owned())
}

struct Server {
    client: Option<Client>,
    session: Option<SessionId>,
    /// a screenshot the last tool took, sent along with its words.
    image: Option<String>,
}

impl Server {
    async fn client(&mut self) -> anyhow::Result<&Client> {
        // the daemon went (a restart hands over to a new one): connect to the one there is now.
        if self.client.as_ref().is_some_and(Client::is_closed) {
            self.client = None;
        }
        if self.client.is_none() {
            let home = tessel_proto::local::home();
            let (c, _, _) = tessel_client::connect_or_start(&home, "tesselctl-mcp").await?;
            self.client = Some(c);
        }
        Ok(self.client.as_ref().expect("just set"))
    }

    /// ask the daemon. a connection that went (the daemon restarted) is made
    /// again and the question asked once more; nothing waits for ever.
    async fn ask(&mut self, req: Request) -> anyhow::Result<Response> {
        let first = self.client().await?.request(req.clone()).await;
        match first {
            Err(tessel_client::ClientError::Closed) => {
                self.client = None;
                Ok(self.client().await?.request(req).await?)
            }
            other => Ok(other?),
        }
    }

    async fn repo_asked(&mut self, asked: &str) -> anyhow::Result<String> {
        let asked = asked.trim();
        if asked.is_empty() {
            return Ok(std::env::current_dir()?.to_string_lossy().into_owned());
        }
        if asked.starts_with(['/', '~']) {
            return Ok(asked.to_owned());
        }
        let want = asked.to_lowercase();
        let groups = match self.ask(Request::Settings).await? {
            Response::Settings { settings } => settings.groups,
            _ => Vec::new(),
        };
        let folder = |r: &str| std::path::Path::new(r).file_name().map(|f| f.to_string_lossy().to_lowercase()).unwrap_or_default();
        let found = groups.iter().find(|g| g.name.to_lowercase() == want).and_then(|g| g.repos.first().cloned()).or_else(|| groups.iter().flat_map(|g| g.repos.iter()).find(|r| folder(r) == want).cloned());
        Ok(found.unwrap_or_else(|| asked.to_owned()))
    }

    async fn window(&mut self, cmd: &str, args: Value) -> anyhow::Result<Value> {
        if let Some((_, why)) = FOR_PEOPLE.iter().find(|(c, _)| *c == cmd) {
            anyhow::bail!("{cmd} is for the person to do, not an agent: {why}. ask them if it's needed");
        }
        // a window that doesn't answer is said to, rather than waited on for ever.
        let reply = within(Duration::from_secs(30), "the window", self.ask(Request::UiExec { window: None, cmd: cmd.to_owned(), args })).await??;
        match reply {
            Response::UiResult { value } => Ok(value),
            other => anyhow::bail!("unexpected reply: {other:?}"),
        }
    }

    async fn own_app(&mut self, place: tessel_proto::AppPlace, see: String, edits: bool) -> anyhow::Result<String> {
        let session = self.session.ok_or_else(|| anyhow::anyhow!("a link belongs to a chat, and this agent wasn't started by tessel"))?;
        let by = std::time::Instant::now() + OWN_APP_COMES_UP;
        let mut last = None;
        loop {
            let ask = Request::AppLink { task: None, session: Some(session), port: None, close: false, edits, routes: Vec::new(), see: see.clone(), place: Some(place.clone()) };
            match self.ask(ask).await {
                Ok(Response::AppLink { url: Some(url), port, running: true, .. }) => return Ok(own_linked(&url, port, edits, &tessel_proto::task::versions_told(&tessel_proto::local::home().join("knobs").join(format!("{session}.json")).to_string_lossy()))),
                Ok(Response::AppLink { url, port, .. }) => last = url.map(|u| (u, port)).or(last),
                Ok(other) => anyhow::bail!("unexpected reply: {other:?}"),
                Err(e) => {
                    let said = self.last_ran(session).await.unwrap_or_default();
                    anyhow::bail!("{e:#}{said}");
                }
            }
            if std::time::Instant::now() >= by {
                let Some((url, port)) = last else { anyhow::bail!("it still hasn't started: ask again in a minute") };
                let said = self.last_ran(session).await.unwrap_or_default();
                return Ok(format!("{url}\nNothing answers on port {port} yet. If it's still installing, ask again; if it listens somewhere else, make the command listen on $TESSEL_PORT.{said}"));
            }
            tokio::time::sleep(OWN_APP_ASKS).await;
        }
    }

    async fn last_ran(&mut self, session: tessel_proto::SessionId) -> Option<String> {
        let Ok(Response::Terms { terms }) = self.ask(Request::TermList).await else { return None };
        let term = terms.iter().filter(|t| t.session == Some(session) && t.agent && !t.command.is_empty()).map(|t| t.id).max()?;
        let Ok(Response::TermText { text }) = self.ask(Request::TermCapture { term, history: true, format: None }).await else { return None };
        let lines: Vec<&str> = text.lines().map(str::trim_end).filter(|l| !l.is_empty()).collect();
        let from = lines.len().saturating_sub(30);
        (!lines.is_empty()).then(|| format!("\n\nWhat it printed last:\n{}", lines[from..].join("\n")))
    }

    async fn terminal(&mut self, args: &Value) -> anyhow::Result<String> {
        let op = args.get("op").and_then(Value::as_str).unwrap_or("");
        let term = || args.get("term").and_then(Value::as_u64).ok_or_else(|| anyhow::anyhow!("{op} needs \"term\" (open or list gives one)"));
        let text_of = |r: Response| match r {
            Response::TermText { text } => Ok(text),
            other => Err(anyhow::anyhow!("unexpected reply: {other:?}")),
        };
        Ok(match op {
            // a command, run where the person sees it: its own terminal, which the
            // window shows in the session's terminal pane (visual mode follows it).
            "open" => {
                let command: Vec<String> = args.get("command").and_then(Value::as_str).filter(|c| !c.trim().is_empty()).map(|c| vec![c.to_owned()]).unwrap_or_default();
                let session = self.session;
                let reply = self.ask(Request::TermOpen { session, cwd: None, command, cols: 120, rows: 32, agent: false }).await?;
                let Response::Term { info } = reply else { anyhow::bail!("unexpected reply") };
                // a pane for it: a new terminal pane shows a running one of this session that no pane shows.
                let shown = if args.get("show").and_then(Value::as_bool).unwrap_or(false) {
                    match self.window("terminal.new", json!({})).await {
                        Ok(_) => " and shown in a pane".to_owned(),
                        Err(e) => format!(" (not shown: {e})"),
                    }
                } else {
                    String::new()
                };
                format!("terminal {} is running in {}{shown}", info.id, info.cwd)
            }
            "run" | "send" => {
                let mut text = args.get(if op == "run" { "command" } else { "text" }).and_then(Value::as_str).unwrap_or("").to_owned();
                if op == "run" {
                    text.push('\r');
                }
                let term = term()?;
                self.ask(Request::TermInput { term, text }).await?;
                "typed".to_owned()
            }
            "read" => {
                let (term, history) = (term()?, args.get("history").and_then(Value::as_bool).unwrap_or(false));
                text_of(self.ask(Request::TermCapture { term, history, format: None }).await?)?
            }
            "wait" => {
                let term = term()?;
                let text = args.get("text").and_then(Value::as_str).map(str::to_owned);
                let timeout_ms = (args.get("timeout").and_then(Value::as_f64).unwrap_or(30.0).clamp(0.1, 600.0) * 1000.0) as u64;
                match self.ask(Request::TermWait { term, text, timeout_ms }).await? {
                    Response::TermText { text } => format!("the screen now:\n{text}"),
                    Response::Term { info } => format!("it exited with {}", info.exited.unwrap_or(-1)),
                    other => anyhow::bail!("unexpected reply: {other:?}"),
                }
            }
            "list" => {
                let Response::Terms { terms } = self.ask(Request::TermList).await? else { anyhow::bail!("unexpected reply") };
                let mine: Vec<String> = terms
                    .iter()
                    .filter(|t| self.session.is_none() || t.session == self.session)
                    .map(|t| format!("{}: {} in {}{}", t.id, if t.command.is_empty() { "shell".to_owned() } else { t.command.join(" ") }, t.cwd, t.exited.map(|c| format!(" (exited {c})")).unwrap_or_default()))
                    .collect();
                if mine.is_empty() { "no terminals".to_owned() } else { mine.join("\n") }
            }
            "close" => {
                let term = term()?;
                self.ask(Request::TermClose { term }).await?;
                "closed".to_owned()
            }
            other => anyhow::bail!("tessel_terminal has no op {other:?}: open, run, send, read, wait, list or close"),
        })
    }

    /// the browser the person watches: open, look, click, type.
    async fn browser(&mut self, args: &Value) -> anyhow::Result<String> {
        use tessel_proto::BrowserAct;
        let session = self.session.ok_or_else(|| anyhow::anyhow!("the browser belongs to a session, and this agent wasn't started by tessel"))?;
        let s = |k: &str| args.get(k).and_then(Value::as_str).map(str::to_owned);
        let n = |k: &str| args.get(k).and_then(Value::as_f64);
        let op = s("op").ok_or_else(|| anyhow::anyhow!("tessel_browser needs \"op\""))?;
        let act = match op.as_str() {
            "open" => BrowserAct::Open { url: s("url") },
            "back" => BrowserAct::Back,
            "forward" => BrowserAct::Forward,
            "reload" => BrowserAct::Reload,
            "read" => BrowserAct::Read,
            "snapshot" => BrowserAct::Snapshot { root: s("root") },
            "select" => BrowserAct::Select { value: s("value").ok_or_else(|| anyhow::anyhow!("select needs \"value\""))?, r#ref: s("ref"), selector: s("selector") },
            "screenshot" => BrowserAct::Screenshot,
            "click" => BrowserAct::Click { r#ref: s("ref"), selector: s("selector"), x: n("x"), y: n("y") },
            "type" => BrowserAct::Type { text: s("text").ok_or_else(|| anyhow::anyhow!("type needs \"text\""))?, r#ref: s("ref"), selector: s("selector") },
            "key" => BrowserAct::Key { key: s("key").ok_or_else(|| anyhow::anyhow!("key needs \"key\": Enter, Tab, Escape…"))? },
            "scroll" => BrowserAct::Scroll { dx: n("dx").unwrap_or(0.0), dy: n("dy").unwrap_or(400.0), x: n("x"), y: n("y") },
            other => anyhow::bail!("tessel_browser has no op {other:?}: open, back, forward, reload, snapshot, read, screenshot, click, type, select, key or scroll"),
        };
        let reply = within(Duration::from_secs(90), "the browser", self.ask(Request::Browser { session, act, agent: true })).await??;
        let Response::Browser { state, text, image } = reply else { anyhow::bail!("unexpected reply: {reply:?}") };
        let at = format!("{} ({})", if state.title.is_empty() { "untitled" } else { &state.title }, state.url);
        Ok(match (text, image) {
            (Some(text), _) => text,
            (None, Some(png)) => {
                let kept = keep_shot(&png, &state.url);
                self.image = Some(png);
                match kept {
                    Some(path) => format!("the page now: {at}. saved for the pull request as {path}"),
                    None => format!("the page now: {at}"),
                }
            }
            (None, None) => format!("done. the page: {at}"),
        })
    }

    /// run one tool. the text is what the agent reads back.
    async fn call(&mut self, name: &str, args: &Value) -> anyhow::Result<String> {
        let text = |v: Value| if v.is_null() { "done".to_owned() } else { serde_json::to_string_pretty(&v).unwrap_or_default() };
        Ok(match name {
            "tessel_window" => {
                let cmd = args.get("cmd").and_then(Value::as_str).ok_or_else(|| anyhow::anyhow!("tessel_window needs \"cmd\""))?;
                text(self.window(cmd, args.get("args").cloned().unwrap_or(json!({}))).await?)
            }
            "tessel_window_state" => text(self.window("ui.ls", json!({})).await?),
            "tessel_commands" => {
                let all = self.window("commands.list", json!({})).await?;
                let mut out = String::new();
                let mut seen = std::collections::HashSet::new();
                for c in all.as_array().into_iter().flatten() {
                    let id = c["id"].as_str().unwrap_or("");
                    if seen.insert(id.to_owned()) {
                        out.push_str(&format!("{id}: {}{}\n", c["title"].as_str().unwrap_or(""), c["args"].as_str().filter(|a| !a.is_empty()).map(|a| format!(": {a}")).unwrap_or_default()));
                    }
                }
                out
            }
            "tessel_layout" => match args.get("json") {
                Some(json) => text(self.window("layout.set", json!({"json": json})).await?),
                None => text(self.window("layout.get", json!({})).await?),
            },
            "tessel_surface" => {
                let session = self.session.ok_or_else(|| anyhow::anyhow!("surfaces belong to a session, and this agent wasn't started by tessel"))?;
                let mut op = args.clone();
                if let Some(o) = op.as_object_mut() {
                    o.retain(|_, v| !v.is_null());
                }
                let op: SurfaceOp = serde_json::from_value(op).map_err(|e| anyhow::anyhow!("that isn't a surface op: {e}"))?;
                self.ask(Request::SurfaceOp { session, op }).await?;
                "done: it's on screen".to_owned()
            }
            "tessel_team" => {
                let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("").trim().to_owned();
                match s("op").as_str() {
                    "remember" => {
                        let id = std::env::var("TESSEL_TEAM").map_err(|_| anyhow::anyhow!("this agent isn't in a team"))?;
                        self.ask(Request::TeamRemember { id, text: s("text"), forget: false }).await?;
                        "kept: the team gets it from now on".to_owned()
                    }
                    op @ ("call" | "status") => {
                        let workflow = if op == "call" { s("workflow") } else { String::new() };
                        if op == "call" && workflow.is_empty() {
                            anyhow::bail!("say which work, like general/look-into");
                        }
                        let with = args.get("with").and_then(Value::as_object).map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_str().map_or_else(|| v.to_string(), str::to_owned))).collect()).unwrap_or_default();
                        match self.ask(Request::TeamCall { workflow, with }).await? {
                            Response::Said { text } => text,
                            other => anyhow::bail!("unexpected reply: {other:?}"),
                        }
                    }
                    "ask" => {
                        let (id, said) = (s("team"), s("text"));
                        if id.is_empty() || said.is_empty() {
                            anyhow::bail!("say which team (its id) and what it should hear (text)");
                        }
                        match self.ask(Request::TeamSay { id, text: said }).await? {
                            Response::Said { text } => text,
                            other => anyhow::bail!("unexpected reply: {other:?}"),
                        }
                    }
                    "guide" => format!("{TEAM_GUIDE}\n## Everything a workflow can have\n\n{}", tessel_proto::workflow::FORMAT),
                    "propose" => {
                        let id = s("id");
                        let mut workflows = std::collections::BTreeMap::new();
                        for (name, yaml) in args.get("workflows").and_then(Value::as_object).into_iter().flatten() {
                            let yaml = yaml.as_str().ok_or_else(|| anyhow::anyhow!("workflows.{name} is its YAML, as text"))?;
                            workflows.insert(name.trim_end_matches(".yaml").to_owned(), yaml.to_owned());
                        }
                        let yaml = args.get("yaml").and_then(Value::as_str).unwrap_or("").to_owned();
                        match self.ask(Request::TeamDraft { id: id.clone(), yaml, workflows, why: s("why") }).await {
                            Ok(reply) => {
                                let lacks = match reply {
                                    Response::Teams { drafts, .. } => drafts.into_iter().find(|d| d.team.id == id).map(|d| d.team.lacks).unwrap_or_default(),
                                    _ => Vec::new(),
                                };
                                let needs = if lacks.is_empty() { String::new() } else { format!(". tell them what it needs first, which only they can do: {}", lacks.join("; ")) };
                                format!("proposed {id}. it waits for the person: nothing of it runs before they say yes, and you hear what they chose{needs}")
                            }
                            Err(e) => anyhow::bail!("not proposed: {e:#}. op guide says how a team is written"),
                        }
                    }
                    other => anyhow::bail!("tessel_team has no op {other}: call, ask, status, remember, guide, propose"),
                }
            }
            "tessel_workflow_save" => {
                let name = args.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
                let yaml = args.get("yaml").and_then(Value::as_str).unwrap_or("").to_owned();
                match self.ask(Request::WorkflowSave { name, yaml, cwd: None }).await {
                    Ok(Response::WorkflowSaved { workflow }) if workflow.problems.is_empty() => format!("saved {} at {}. it's in the person's workflows now", workflow.name, workflow.path),
                    Ok(Response::WorkflowSaved { workflow }) => format!("saved at {}, but it has problems to fix, then save again:\n- {}\n\n{}", workflow.path, workflow.problems.join("\n- "), tessel_proto::workflow::FORMAT),
                    Ok(other) => anyhow::bail!("unexpected reply: {other:?}"),
                    Err(e) => anyhow::bail!("{e:#}\n\n{}", tessel_proto::workflow::FORMAT),
                }
            }
            "tessel_task" => {
                let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
                let line = |t: &tessel_proto::task::Task| format!("{} {} {}{}", t.id, board_word(t), t.title, if t.deps.is_empty() { String::new() } else { format!(" (after {})", t.deps.join(", ")) });
                match s("op").as_str() {
                    "add" => {
                        let repo = self.repo_asked(&s("repo")).await?;
                        let deps = args.get("after").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
                        let ready = args.get("ready").and_then(Value::as_bool).unwrap_or(false);
                        let plan = args.get("plan").and_then(Value::as_bool).unwrap_or(false);
                        let goal = s("goal").trim_start_matches('@').to_lowercase();
                        let parent = if goal.is_empty() {
                            None
                        } else {
                            let Response::Tasks { tasks } = self.ask(Request::TaskList).await? else { anyhow::bail!("couldn't read the board") };
                            let hits: Vec<String> = tasks.iter().filter(|t| t.plan && t.id.to_lowercase().starts_with(&goal)).map(|t| t.id.clone()).collect();
                            match hits.as_slice() {
                                [one] => Some(one.clone()),
                                [] => anyhow::bail!("no goal {goal}"),
                                _ => anyhow::bail!("{goal} matches {} goals: give more of its id", hits.len()),
                            }
                        };
                        let open = match self.ask(Request::TaskList).await? {
                            Response::Tasks { tasks } => tasks,
                            other => anyhow::bail!("unexpected reply: {other:?}"),
                        };
                        if !plan && !on_a_task() {
                            fits(&s("spec"), open.iter().any(|t| t.repo == repo && !t.plan && !t.state.finished()))?;
                        }
                        match self.ask(Request::TaskCreate { repo, title: s("title"), spec: s("spec"), deps, parent, ready, budget_usd: None, plan, from: self.session, attachments: Vec::new(), land: land_asked(&s("land"))?, accept: accept_ids(args), walk: false, about: s("about") }).await? {
                            Response::Task { task } => format!("added {}{}{}{}", line(&task), waits_for_a_start(&task), waits_for_files(&task, &open), one_after_another(&task, &open)),
                            other => anyhow::bail!("unexpected reply: {other:?}"),
                        }
                    }
                    op @ ("show" | "start" | "land" | "drop" | "clear" | "restore" | "tell" | "choose" | "walk" | "due" | "finish") => {
                        let want = s("id").trim_start_matches('@').to_lowercase();
                        let tasks = match self.ask(Request::TaskList).await? {
                            Response::Tasks { tasks } => tasks,
                            other => anyhow::bail!("unexpected reply: {other:?}"),
                        };
                        let t = crate::one_task(&tasks, &want)?;
                        if matches!(op, "land" | "drop") && t.plan && !t.accept.is_empty() {
                            anyhow::bail!("{GOALS_CLOSE_BY_WALKING}");
                        }
                        if op == "show" {
                            show_task(t)
                        } else {
                            use tessel_proto::task::TaskAct;
                            let act = match op {
                                "start" => TaskAct::Ready,
                                "land" => TaskAct::Land,
                                "drop" => TaskAct::Drop { why: s("text") },
                                "clear" => TaskAct::Clear,
                                "restore" => TaskAct::Restore,
                                "walk" => TaskAct::Walk,
                                "due" => {
                                    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or_default();
                                    TaskAct::Due { due_ms: crate::due_ms(&s("text"), now)? }
                                }
                                "finish" => TaskAct::Lands { land: land_asked(&s("land"))?.unwrap_or_default() },
                                "tell" => TaskAct::Change { text: s("text") },
                                _ => TaskAct::Choose { index: args.get("index").and_then(Value::as_u64).unwrap_or(0) as usize },
                            };
                            match self.ask(Request::TaskAct { id: t.id.clone(), act }).await? {
                                Response::Task { task } => format!("{op}: {}", line(&task)),
                                other => anyhow::bail!("unexpected reply: {other:?}"),
                            }
                        }
                    }
                    "accept" => {
                        let id = Some(s("id").trim_start_matches('@').to_owned()).filter(|i| !i.is_empty()).or_else(|| std::env::var("TESSEL_TASK").ok()).ok_or_else(|| anyhow::anyhow!("accept is for a goal's planner: give the id of the goal or the step"))?;
                        let accept = match args.get("items").filter(|i| i.is_array()) {
                            Some(items) => serde_json::from_value(Value::Array(items.as_array().into_iter().flatten().map(|i| { let mut i = i.clone(); if i.get("id").is_none() { i["id"] = json!(""); } i }).collect())).map_err(|e| anyhow::anyhow!("those aren't acceptance items: {e}"))?,
                            None => accept_ids(args),
                        };
                        match self.ask(Request::TaskAccept { id, accept }).await? {
                            Response::Task { task } => format!("{} {}:\n{}", if task.plan { "the goal's list" } else { "what it finishes" }, task.id, task.accept.iter().map(|a| format!("- {}{}: {}", a.id, if a.hidden { " (hidden)" } else { "" }, a.title)).collect::<Vec<_>>().join("\n")),
                            other => anyhow::bail!("unexpected reply: {other:?}"),
                        }
                    }
                    "slack" => {
                        let id = Some(s("id").trim_start_matches('@').to_lowercase()).filter(|i| !i.is_empty());
                        let task = match id {
                            Some(want) => {
                                let Response::Tasks { tasks } = self.ask(Request::TaskList).await? else { anyhow::bail!("unexpected reply") };
                                Some(crate::one_task(&tasks, &want)?.id.clone())
                            }
                            None => None,
                        };
                        let files = args.get("files").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
                        match self.ask(Request::SlackSend { text: s("text"), files, task }).await? {
                            Response::Said { text } => text,
                            other => anyhow::bail!("unexpected reply: {other:?}"),
                        }
                    }
                    "link" => {
                        let id = Some(s("id").trim_start_matches('@').to_lowercase()).filter(|i| !i.is_empty());
                        let task = match id {
                            Some(want) => {
                                let Response::Tasks { tasks } = self.ask(Request::TaskList).await? else { anyhow::bail!("unexpected reply") };
                                Some(crate::one_task(&tasks, &want)?.id.clone())
                            }
                            None => None,
                        };
                        if args.get("download").and_then(Value::as_bool).unwrap_or(false) {
                            let task = task.ok_or_else(|| anyhow::anyhow!("download needs the id of a task or a goal"))?;
                            let fresh = args.get("fresh").and_then(Value::as_bool).unwrap_or(false);
                            return Ok(match self.ask(Request::Download { task, fresh, note: s("text") }).await? {
                                Response::Downloads { task: Some(t), .. } => format!("It's being built as task {t}. The link reaches you here by itself when it's ready: say so in a line and stop."),
                                Response::Downloads { files, .. } => crate::downloads(&files),
                                other => anyhow::bail!("unexpected reply: {other:?}"),
                            });
                        }
                        if !s("path").trim().is_empty() {
                            if task.is_some() {
                                anyhow::bail!("path opens a copy of your own, id opens a task's: give one of them");
                            }
                            let place = tessel_proto::AppPlace { dir: s("path"), run: s("run"), page: s("page") };
                            return self.own_app(place, s("text"), !args.get("share").and_then(Value::as_bool).unwrap_or(false)).await;
                        }
                        let session = self.session.filter(|_| task.is_none());
                        let port = args.get("port").and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok());
                        match self.ask(Request::AppLink { task, session, port, close: false, edits: !args.get("share").and_then(Value::as_bool).unwrap_or(false), routes: Vec::new(), see: s("text"), place: None }).await? {
                            Response::AppLink { url: Some(url), port, running, apps, .. } => crate::linked(&url, port, running) + &tessel_proto::task::other_apps(&apps),
                            Response::AppLink { task: Some(t), .. } => format!("It's coming up in its own sandbox as task {t}. The link reaches you here by itself as soon as the app answers: say so in a line and stop."),
                            other => anyhow::bail!("unexpected reply: {other:?}"),
                        }
                    }
                    "outcome" => {
                        let id = Some(s("id")).filter(|i| !i.is_empty()).or_else(|| std::env::var("TESSEL_TASK").ok()).ok_or_else(|| anyhow::anyhow!("outcome is for a task's own agent"))?;
                        match self.ask(Request::TaskAct { id, act: tessel_proto::task::TaskAct::Outcome { kind: s("kind"), why: s("text") } }).await? {
                            Response::Task { task } => format!("reported: it's checked when you finish ({})", task.id),
                            other => anyhow::bail!("unexpected reply: {other:?}"),
                        }
                    }
                    "settings" => {
                        let (yours, factory) = split_patch(args.get("patch"));
                        let Response::Profile { profile, .. } = self.ask(Request::Profile).await? else { anyhow::bail!("unexpected reply") };
                        let profile = if yours.is_empty() {
                            profile
                        } else {
                            match self.ask(Request::ProfileSet { profile: with_yours(profile, yours)? }).await? {
                                Response::Profile { profile, .. } => profile,
                                other => anyhow::bail!("unexpected reply: {other:?}"),
                            }
                        };
                        let answer = if factory.is_empty() { self.ask(Request::Settings).await? } else { self.ask(Request::SetSettings { patch: Value::Object(factory) }).await? };
                        let Response::Settings { settings } = answer else { anyhow::bail!("unexpected reply: {answer:?}") };
                        let mut all = serde_json::to_value(&settings)?;
                        for (k, v) in yours_of(&profile) {
                            all[k] = v;
                        }
                        serde_json::to_string_pretty(&all)?
                    }
                    "notify" => {
                        let session = self.session.ok_or_else(|| anyhow::anyhow!("notify is for an agent in a tessel session"))?;
                        let kind = if s("kind").trim() == "blocked" { "blocked" } else { "review" };
                        match self.ask(Request::SessionNotify { session, kind: kind.into(), text: s("text") }).await? {
                            Response::Ack => "told them".to_owned(),
                            other => anyhow::bail!("unexpected reply: {other:?}"),
                        }
                    }
                    "presence" => match self.ask(Request::Presence).await? {
                        Response::Presence { here, idle_ms } => {
                            let mins = idle_ms / 60_000;
                            if here { format!("here (last active {mins} min ago): ask them") } else { format!("away (quiet for {mins} min): decide with what you know, and record each decision with op decide") }
                        }
                        other => anyhow::bail!("unexpected reply: {other:?}"),
                    },
                    "remember" => match self.ask(Request::Remember { text: s("text") }).await? {
                        Response::Ack => "remembered: every repository and agent gets it from now on".to_owned(),
                        other => anyhow::bail!("unexpected reply: {other:?}"),
                    },
                    "decide" => {
                        let want = s("id").trim_start_matches('@').to_lowercase();
                        let tasks = match self.ask(Request::TaskList).await? {
                            Response::Tasks { tasks } => tasks,
                            other => anyhow::bail!("unexpected reply: {other:?}"),
                        };
                        let id = own_task(&want, &tasks, std::env::var("TESSEL_TASK").ok()).ok_or_else(|| anyhow::anyhow!("decide needs the id of the task it belongs to"))?;
                        match self.ask(Request::Decided { id, text: s("text") }).await? {
                            Response::Task { task } => format!("recorded on {}: they'll see it and can keep or change it", task.id),
                            other => anyhow::bail!("unexpected reply: {other:?}"),
                        }
                    }
                    "repo" => {
                        let owner = Some(s("owner")).filter(|o| !o.trim().is_empty());
                        let design = Some(s("design")).filter(|d| !d.trim().is_empty());
                        match self.ask(Request::RepoCreate { name: s("title"), owner, design }).await? {
                            Response::Repo { path, url } => format!("made {url}, checked out at {path}; it's a project now: add tasks with repo set to its name"),
                            other => anyhow::bail!("unexpected reply: {other:?}"),
                        }
                    }
                    "note" => {
                        let tasks = match self.ask(Request::TaskList).await? {
                            Response::Tasks { tasks } => tasks,
                            other => anyhow::bail!("unexpected reply: {other:?}"),
                        };
                        let id = own_task(&s("id").trim_start_matches('@').to_lowercase(), &tasks, std::env::var("TESSEL_TASK").ok()).ok_or_else(|| anyhow::anyhow!("note needs the id of the task it belongs to"))?;
                        let asked: Option<Vec<String>> = args.get("after").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect());
                        let alone = args.get("alone").and_then(Value::as_bool).unwrap_or(false);
                        let waits = asked.map(|asked| waits_for(tasks.iter().find(|t| t.id == id).map_or(&[], |t| &t.deps), asked, alone));
                        match self.ask(Request::TaskEdit { id, title: None, spec: None, resume: None, deps: waits, note: Some(s("text")) }).await? {
                            Response::Task { task } => format!("noted on {}{}", line(&task), one_after_another(&task, &tasks)),
                            other => anyhow::bail!("unexpected reply: {other:?}"),
                        }
                    }
                    _ => match self.ask(Request::TaskList).await? {
                        Response::Tasks { tasks } => {
                            if std::env::var("TESSEL_FOREMAN").is_ok_and(|f| f == "everywhere") {
                                return Ok(everywhere(&tasks, s("repo").trim()));
                            }
                            let here = std::env::current_dir().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
                            let mine: Vec<String> = tasks.iter().filter(|t| here.starts_with(&t.repo) || t.repo.starts_with(&here)).map(line).collect();
                            if mine.is_empty() { "no tasks here".to_owned() } else { mine.join("\n") }
                        }
                        other => anyhow::bail!("unexpected reply: {other:?}"),
                    },
                }
            }
            "tessel_slack" => {
                let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("").trim().to_owned();
                let here = std::env::current_dir()?;
                let repo = if !s("repo").is_empty() { self.repo_asked(&s("repo")).await? } else { std::process::Command::new("git").arg("-C").arg(&here).args(["rev-parse", "--show-toplevel"]).output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned()).unwrap_or_else(|| here.to_string_lossy().into_owned()) };
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or_default();
                let since = match s("since") {
                    w if w.is_empty() => None,
                    w => Some(crate::since_secs(&w, now)?),
                };
                let ready = args.get("start").and_then(Value::as_bool).unwrap_or(false);
                match self.ask(Request::SlackRead { repo, channel: s("channel"), since, note: s("note"), ready }).await? {
                    Response::SlackRead { read, filed, skipped, channel } => {
                        let mut out = format!("Read {read} messages in {channel}, skipped {skipped} already filed, filed {} task(s)", filed.len());
                        if let Response::Tasks { tasks } = self.ask(Request::TaskList).await? {
                            for id in &filed {
                                if let Some(t) = tasks.iter().find(|t| &t.id == id) {
                                    out.push_str(&format!("\n{} {}", t.id, t.title));
                                }
                            }
                        }
                        out
                    }
                    other => anyhow::bail!("unexpected reply: {other:?}"),
                }
            }
            "tessel_prove" => {
                let session = self.session.ok_or_else(|| anyhow::anyhow!("proving belongs to a session, and this agent wasn't started by tessel"))?;
                if on_a_task() {
                    let Response::Said { text } = self.ask(Request::TryOut { session }).await? else { anyhow::bail!("unexpected reply") };
                    return Ok(text);
                }
                let current = |r: Response| match r {
                    Response::Sessions { sessions } => sessions.into_iter().find(|s| s.id == session).and_then(|s| s.proof),
                    _ => None,
                };
                let before = current(self.ask(Request::SessionList).await?).map(|p| p.started_ms);
                self.ask(Request::ProofRun { session, anyway: false }).await?;
                loop {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    let Some(p) = current(self.ask(Request::SessionList).await?) else { continue };
                    if Some(p.started_ms) != before && p.verdict.done() {
                        break p.report();
                    }
                }
            }
            "tessel_ask" => {
                let session = self.session.ok_or_else(|| anyhow::anyhow!("asking belongs to a session, and this agent wasn't started by tessel"))?;
                match self.ask(Request::Ask { session, form: args.clone() }).await? {
                    Response::Answered { answers } => serde_json::to_string(&answers)?,
                    other => anyhow::bail!("unexpected reply: {other:?}"),
                }
            }
            "tessel_terminal" => self.terminal(args).await?,
            "tessel_browser" => self.browser(args).await?,
            other => anyhow::bail!("there's no tool {other}"),
        })
    }
}

fn on_a_task() -> bool {
    std::env::var_os("TESSEL_TASK").is_some()
}

fn beat_every() -> Duration {
    Duration::from_millis(std::env::var("TESSEL_MCP_BEAT_MS").ok().and_then(|v| v.parse().ok()).filter(|ms| *ms > 0).unwrap_or(60_000))
}

/// serve until stdin closes.
pub async fn serve() -> anyhow::Result<()> {
    let session = std::env::var("TESSEL_SESSION").ok().and_then(|s| s.parse().ok());
    let mut server = Server { client: None, session, image: None };
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut out = tokio::io::stdout();
    let mut later: std::collections::VecDeque<Value> = std::collections::VecDeque::new();
    let mut open = true;
    loop {
        let msg = match later.pop_front() {
            Some(m) => m,
            None if !open => break,
            None => match lines.next_line().await? {
                Some(line) => match serde_json::from_str::<Value>(&line) {
                    Ok(m) => m,
                    Err(_) => continue,
                },
                None => break,
            },
        };
        // notifications have no id and want no answer.
        let Some(id) = msg.get("id").cloned() else { continue };
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let result = match method {
            "initialize" => Ok(json!({
                "protocolVersion": params.get("protocolVersion").cloned().unwrap_or(json!("2025-06-18")),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "tessel", "version": env!("CARGO_PKG_VERSION")}
            })),
            "ping" => Ok(json!({})),
            "tools/list" => {
                let ruled = on_a_task() || std::env::current_dir().is_ok_and(|d| tessel_proto::proof::has_house_rules(&d));
                let mut all = tools();
                if on_a_task() && let Some(t) = all.as_array_mut().into_iter().flatten().find(|t| t["name"] == "tessel_prove") {
                    t["description"] = json!("Check your committed change so far: the quick checks answer now. When other computers are free, the whole browser suites run there while you carry on, and what they find comes to you as a message.");
                }
                let slack = !cfg!(target_os = "macos") || std::fs::read_to_string(tessel_proto::local::home().join("keys.toml")).is_ok_and(|k| k.lines().any(|l| l.trim().trim_start_matches("name").trim_start_matches([' ', '=']).trim_matches('"') == "slack"));
                let (teamed, foreman) = (std::env::var_os("TESSEL_TEAM").is_some(), std::env::var_os("TESSEL_FOREMAN").is_some());
                if foreman && let Some(t) = all.as_array_mut().into_iter().flatten().find(|t| t["name"] == "tessel_task") {
                    for more in ["path", "run", "page"] {
                        t["inputSchema"]["properties"][more] = json!({"type": "string"});
                    }
                }
                let listed: Vec<&Value> = all
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|t| (ruled || t["name"] != "tessel_prove") && (slack || t["name"] != "tessel_slack") && team_tool_for(t, teamed, foreman))
                    .collect();
                Ok(json!({"tools": listed}))
            }
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                // a backstop: one call never holds up every call after it (they're answered in turn).
                // waiting on a terminal may take as long as it was asked to.
                let asked = args.get("timeout").and_then(Value::as_f64).unwrap_or(0.0).clamp(0.0, 3600.0);
                let limit = if name == "tessel_prove" { Duration::from_secs(if on_a_task() { 12 * 60 } else { 45 * 60 }) } else if name == "tessel_ask" { Duration::from_secs(24 * 3600) } else { Duration::from_secs_f64(150f64.max(asked + 30.0)) };
                let token = params.get("_meta").and_then(|m| m.get("progressToken")).cloned();
                let waited = {
                    let call = tokio::time::timeout(limit, server.call(&name, &args));
                    tokio::pin!(call);
                    let mut beat = tokio::time::interval(beat_every());
                    beat.tick().await;
                    let mut beats = 0u64;
                    loop {
                        tokio::select! {
                            done = &mut call => break Some(done),
                            _ = beat.tick(), if token.is_some() => {
                                beats += 1;
                                let still = json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": {"progressToken": token, "progress": beats, "message": "still waiting"}});
                                out.write_all(format!("{still}\n").as_bytes()).await?;
                                out.flush().await?;
                            }
                            line = lines.next_line(), if open => match line? {
                                None => {
                                    open = false;
                                    if name == "tessel_ask" {
                                        break None;
                                    }
                                }
                                Some(line) => {
                                    let Ok(m) = serde_json::from_str::<Value>(&line) else { continue };
                                    if m["method"] == "notifications/cancelled" && m["params"]["requestId"] == id {
                                        break None;
                                    }
                                    later.push_back(m);
                                }
                            },
                        }
                    }
                };
                let Some(waited) = waited else {
                    server.client = None;
                    continue;
                };
                let done = match waited {
                    Ok(done) => done,
                    Err(_) => {
                        // the connection it was waiting on may be the trouble: the next call makes a new one.
                        server.client = None;
                        Err(anyhow::anyhow!("{name} didn't finish in {}s, so it was given up on. tessel may need restarting", limit.as_secs()))
                    }
                };
                Ok(match done {
                    Ok(text) => {
                        let mut content = vec![json!({"type": "text", "text": text})];
                        if let Some(png) = server.image.take() {
                            content.push(json!({"type": "image", "data": png, "mimeType": "image/png"}));
                        }
                        json!({"content": content, "isError": false})
                    }
                    Err(e) => json!({"content": [{"type": "text", "text": format!("{e:#}")}], "isError": true}),
                })
            }
            other => Err(json!({"code": -32601, "message": format!("tessel doesn't do {other}")})),
        };
        let reply = match result {
            Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
            Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": e}),
        };
        out.write_all(format!("{reply}\n").as_bytes()).await?;
        out.flush().await?;
    }
    Ok(())
}

/// `fut`, or after `limit` an error saying what didn't answer: a tool call must
/// end, so the agent can carry on (a frozen page, an older daemon).
async fn within<T>(limit: Duration, what: &str, fut: impl std::future::Future<Output = T>) -> anyhow::Result<T> {
    tokio::time::timeout(limit, fut).await.map_err(|_| anyhow::anyhow!("{what} didn't answer in {}s. the page may be frozen (a script that never yields), or tessel may need restarting", limit.as_secs()))
}

pub const GOALS_CLOSE_BY_WALKING: &str = "a goal closes only once someone has used the finished app: op walk asks for that. what's wrong with a step is told to that step";

fn team_tool_for(tool: &Value, teamed: bool, foreman: bool) -> bool {
    if tool["name"] != "tessel_team" {
        return true;
    }
    let proposes = tool["inputSchema"]["properties"]["why"].is_object();
    if proposes { foreman && !teamed } else { teamed }
}

const YOURS: [&str; 8] = ["about", "links", "slack_me", "slack_askers", "github_askers", "answer_slack", "claude_servers", "decide_when_away"];

type Fields = serde_json::Map<String, Value>;

fn split_patch(patch: Option<&Value>) -> (Fields, Fields) {
    patch.and_then(Value::as_object).cloned().unwrap_or_default().into_iter().partition(|(k, _)| YOURS.contains(&k.as_str()))
}

fn yours_of(p: &tessel_proto::profile::Profile) -> Vec<(&'static str, Value)> {
    let all = json!({"about": p.about, "links": p.links, "slack_me": p.slack_me, "slack_askers": p.slack_askers, "github_askers": p.github_askers, "answer_slack": p.answer_slack, "claude_servers": p.claude_servers, "decide_when_away": p.decide_when_away});
    YOURS.into_iter().map(|k| (k, all[k].clone())).collect()
}

fn with_yours(profile: tessel_proto::profile::Profile, patch: Fields) -> anyhow::Result<tessel_proto::profile::Profile> {
    let mut all = serde_json::to_value(&profile)?;
    for (k, v) in patch {
        all[k] = v;
    }
    let mut next: tessel_proto::profile::Profile = serde_json::from_value(all).map_err(|e| anyhow::anyhow!("that isn't a setting's value: {e}"))?;
    let slack_id = |id: &str| id.len() >= 6 && id.starts_with(['U', 'W']) && id.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
    next.slack_me = next.slack_me.trim().trim_matches(['<', '>', '@']).to_uppercase();
    if let Some(bad) = next.slack_askers.iter().chain(Some(&next.slack_me).filter(|m| !m.is_empty())).find(|id| !slack_id(id)) {
        anyhow::bail!("{bad} isn't a Slack member ID: they look like U0123ABCD, and it's in their Slack profile under ⋮, Copy member ID");
    }
    if !next.slack_me.is_empty() && !next.slack_askers.contains(&next.slack_me) {
        next.slack_askers.push(next.slack_me.clone());
    }
    Ok(next)
}

fn land_asked(land: &str) -> anyhow::Result<Option<String>> {
    tessel_proto::task::land_asked(land).map_err(|e| anyhow::anyhow!("land: {e}"))
}

fn accept_ids(args: &Value) -> Vec<tessel_proto::task::Accept> {
    args.get("accept").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(|id| tessel_proto::task::Accept { id: id.trim().to_owned(), ..Default::default() }).collect()
}

fn everywhere(tasks: &[tessel_proto::task::Task], repo: &str) -> String {
    use tessel_proto::task::TaskState;
    let folder = |t: &tessel_proto::task::Task| t.repo.rsplit('/').next().unwrap_or_default().to_owned();
    let over = |t: &tessel_proto::task::Task| match t.state {
        TaskState::Dropped => true,
        TaskState::Landed => t.landed.is_some() || t.pr.is_none(),
        _ => false,
    };
    let mine: Vec<String> = tasks
        .iter()
        .filter(|t| if repo.is_empty() { !over(t) } else { t.repo == repo || folder(t).eq_ignore_ascii_case(repo) })
        .map(|t| format!("{} [{}] {} {}", t.id, folder(t), board_word(t), t.title))
        .collect();
    match (mine.is_empty(), repo.is_empty()) {
        (false, _) => mine.join("\n"),
        (true, true) => "no open work anywhere".to_owned(),
        (true, false) => format!("no tasks in {repo}"),
    }
}

fn show_task(t: &tessel_proto::task::Task) -> String {
    let mut out = vec![format!("{} {:?} {}", t.id, t.state, t.title)];
    if !t.spec.trim().is_empty() {
        out.push(format!("spec: {}", t.spec.trim()));
    }
    if let Some(a) = &t.ask {
        out.push(format!("asks: {a}"));
    }
    if let Some(l) = &t.live {
        if !l.says.is_empty() {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
            out.push(format!("doing now, in its agent's words ({} min ago): {}", now.saturating_sub(l.at_ms) / 60_000, l.says));
        }
        for c in &l.checks {
            out.push(format!("check {:?}: {}", c.state, c.command));
        }
    }
    if let Some(d) = t.due_ms {
        out.push(format!("due: {}", crate::due_word(d)));
    }
    for a in t.accept.iter().filter(|a| !a.hidden) {
        out.push(format!("accept {}: {}; expect {}", a.id, a.title, a.expect));
    }
    match t.accept.iter().filter(|a| a.hidden).count() {
        0 => {}
        n => out.push(format!("accept: {n} more kept back for the final walk")),
    }
    for (n, o) in t.options.iter().enumerate() {
        out.push(format!("option {n}: {} {}", o.label, o.what));
    }
    if !t.changes.is_empty() {
        out.push(format!("changes: {}", t.changes.iter().map(|f| format!("{} +{} -{}", f.path, f.added, f.removed)).collect::<Vec<_>>().join(", ")));
    }
    for (k, v) in [("pr", &t.pr), ("commit", &t.link), ("review", &t.review), ("summary", &t.summary)] {
        if let Some(v) = v {
            out.push(format!("{k}: {v}"));
        }
    }
    if !t.shots.is_empty() {
        out.push(format!("screenshots: {}", t.shots.join(", ")));
    }
    for n in t.notes.iter().rev().take(8).rev() {
        out.push(format!("note by {}: {}", n.by, n.text));
    }
    out.join("\n")
}

fn board_word(t: &tessel_proto::task::Task) -> String {
    use tessel_proto::task::TaskState;
    if let Some(o) = t.outcome.as_ref().filter(|o| o.confirmed) {
        return format!("{} ({}{})", tessel_proto::task::outcome_word(&o.kind).replace(' ', "-"), o.why, t.pr.as_ref().map(|p| format!("; {p}")).unwrap_or_default());
    }
    let open = |t: &tessel_proto::task::Task| {
        for n in t.notes.iter().rev() {
            if n.by == "you" || n.text.starts_with("its pull request is ready") || n.text.starts_with("Pushed the fix") {
                return None;
            }
            if let Some(why) = n.text.strip_prefix("shipping it as a draft pull request with what's still open: ") {
                return Some(why.to_owned());
            }
        }
        None
    };
    match t.state {
        TaskState::Landed if t.landed.is_none() && t.pr.is_some() => match open(t) {
            Some(why) => format!("DRAFT-PR {} (still open: {why}; tell it to finish)", t.pr.clone().unwrap_or_default()),
            None => format!("PR-READY {}", t.pr.clone().unwrap_or_default()),
        },
        TaskState::Review if t.failure.is_some() && t.options.is_empty() => format!("STUCK ({})", t.ask.clone().unwrap_or_default()),
        TaskState::Review => format!("NEEDS-YOU ({})", t.ask.clone().unwrap_or_default()),
        s => format!("{s:?}").to_uppercase(),
    }
}

fn own_task(want: &str, tasks: &[tessel_proto::task::Task], own: Option<String>) -> Option<String> {
    tasks.iter().find(|t| !want.is_empty() && t.id.to_lowercase().starts_with(want)).map(|t| t.id.clone()).or(own.filter(|o| !o.is_empty()))
}

const LONG_SPEC: usize = 1500;

fn fits(spec: &str, others: bool) -> anyhow::Result<()> {
    let parts = tessel_proto::task::parts(spec).len();
    let most = tessel_proto::task::MOST_PARTS;
    anyhow::ensure!(parts <= most, "not filed: it has {parts} parts, and one agent does them one after another. File it as tasks of at most {most} parts that own different files, so they run side by side, or as one task with plan: true, which a planner splits. What they all need first (tokens, shared types) is a small task of its own that the others wait for with after.");
    anyhow::ensure!(parts > 0 || spec.chars().count() <= LONG_SPEC, "not filed: a spec this long needs a line `Parts:` naming, with commas between, each separate thing it builds or changes. More than {most} is more than one task.");
    anyhow::ensure!(!others || !tessel_proto::task::owns(spec).is_empty(), "not filed: other work is open in this repository, so end the spec with a line `Owns:` and the files or folders it changes, in backticks. Name the narrowest folders that are true: a task waits while another one is changing the same files.");
    Ok(())
}

fn waits_for(now: &[String], asked: Vec<String>, alone: bool) -> Vec<String> {
    if alone {
        return asked;
    }
    let mut all = now.to_vec();
    all.extend(asked.into_iter().filter(|a| !now.contains(a)));
    all
}

const LONG_LINE: usize = 3;

fn one_after_another(task: &tessel_proto::task::Task, open: &[tessel_proto::task::Task]) -> String {
    fn deep(t: &tessel_proto::task::Task, open: &[tessel_proto::task::Task], left: usize) -> usize {
        let first = |d: &String| open.iter().find(|o| o.id == *d && !o.state.finished());
        1 + if left == 0 { 0 } else { t.deps.iter().filter_map(first).map(|o| deep(o, open, left - 1)).max().unwrap_or(0) }
    }
    let n = deep(task, open, 12);
    if n <= LONG_LINE {
        return String::new();
    }
    format!("\nThat's {n} tasks one after another, so it takes as long as all of them together. Where one only shares files with the one before it and doesn't need what it makes, let them run side by side: note (id, after: only what it really needs, alone: true). Tessel keeps real clashes apart by itself.")
}

fn waits_for_files(task: &tessel_proto::task::Task, open: &[tessel_proto::task::Task]) -> String {
    let mine = tessel_proto::task::owns(&task.spec);
    open.iter()
        .filter(|o| o.repo == task.repo && o.id != task.id && o.state.active() && !task.deps.contains(&o.id))
        .find_map(|o| tessel_proto::task::in_the_way(&mine, o).map(|p| format!("\nIt waits for @{} (“{}”), which is changing {p} too. That's handled: it starts by itself once that one is nearly done or turns out to touch little of it.", o.id, o.title)))
        .unwrap_or_default()
}

fn waits_for_a_start(t: &tessel_proto::task::Task) -> &'static str {
    if t.state == tessel_proto::task::TaskState::Draft { DRAFTED } else { "" }
}

const OWN_APP_COMES_UP: Duration = Duration::from_secs(120);
const OWN_APP_ASKS: Duration = Duration::from_millis(1500);

fn own_linked(url: &str, port: u16, edits: bool, versions: &str) -> String {
    if !edits {
        return format!("{url}\nIt's up. This link is only to look at.");
    }
    format!(
        "{url}\nIt's up, on http://localhost:{port} for you. Give them the link exactly as it is, on a line of its own. What they say on the page or here is yours to change, in that copy: each file you save shows there at once, so save a first version early and change exactly what they said. Don't run test suites or builds while they look, and don't take more than one look yourself. Commit it, then say in one to three plain sentences what looks different: the page shows them your answer. Done on the page tells you to finish it. The link speaks to you as them, so for anyone else ask for one with share: true. It stops by itself when nobody looks and starts again when they come back.\n\n{versions}"
    )
}

const DRAFTED: &str = "\nIt's a draft: nobody works on it until it's started, and nobody is reminded of it. Unless they asked to look at it first, start it now with start (id) instead of asking them to.";

#[cfg(test)]
mod tests {
    #[test]
    fn where_work_lands_is_one_of_six() {
        assert_eq!(super::land_asked("").unwrap(), None);
        assert_eq!(super::land_asked(" branch:next ").unwrap().as_deref(), Some("branch:next"));
        assert!(super::land_asked("branch:").is_err() && super::land_asked("master").is_err());
    }

    #[test]
    fn work_filed_as_a_draft_says_that_nothing_starts_it() {
        let said = |state: &str| super::waits_for_a_start(&serde_json::from_value(serde_json::json!({"id": "t1", "title": "x", "repo": "/r", "state": state, "created_ms": 1, "updated_ms": 1})).unwrap());
        assert!(said("draft").contains("start it now"));
        assert_eq!((said("ready"), said("running")), ("", ""));
    }

    #[test]
    fn a_note_goes_to_the_task_it_names_or_the_agents_own() {
        let task = |id: &str| -> tessel_proto::task::Task { serde_json::from_value(serde_json::json!({"id": id, "title": id, "repo": "/r", "state": "running", "created_ms": 1, "updated_ms": 1})).unwrap() };
        let tasks = [task("tdd059"), task("t11111")];
        let own = || Some("tdd059".to_owned());
        assert_eq!(super::own_task("t111", &tasks, own()).as_deref(), Some("t11111"));
        assert_eq!(super::own_task("tbf191", &tasks, own()).as_deref(), Some("tdd059"), "the hub's name for it, on a worker");
        assert_eq!(super::own_task("", &tasks, own()).as_deref(), Some("tdd059"));
        assert_eq!(super::own_task("tbf191", &tasks, None), None);
    }

    use super::*;

    #[test]
    fn work_that_is_too_big_or_claims_no_files_isnt_filed() {
        assert!(super::fits("Fix the typo.", false).is_ok());
        let t = |id: &str, deps: &[&str]| -> tessel_proto::task::Task { serde_json::from_value(serde_json::json!({"id": id, "title": id, "repo": "/r", "deps": deps, "created_ms": 1, "updated_ms": 1})).unwrap() };
        let own = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(super::waits_for(&own(&["type", "dark"]), own(&["shimmer", "dark"]), false), ["type", "dark", "shimmer"], "one more to wait for doesn't forget the others");
        assert_eq!(super::waits_for(&own(&["type"]), own(&["dark"]), true), ["dark"]);
        let open = [t("a", &[]), t("b", &["a"]), t("c", &["b"])];
        assert_eq!(super::one_after_another(&open[2], &open), "");
        assert!(super::one_after_another(&t("d", &["c"]), &open).contains("4 tasks one after another"));
        assert!(super::fits("Fix the typo.", true).unwrap_err().to_string().contains("`Owns:`"));
        assert!(super::fits("Fix it.\nOwns: `src/a.rs`", true).is_ok());
        assert!(super::fits("Parts: a, b, c, d, e, f, g\nOwns: `src/`", true).unwrap_err().to_string().contains("7 parts"));
        assert!(super::fits(&"long ".repeat(400), false).unwrap_err().to_string().contains("`Parts:`"));
        assert!(super::fits(&format!("{}\nParts: a, b\nOwns: `src/`", "long ".repeat(400)), true).is_ok());
    }

    #[test]
    fn a_settings_patch_reaches_the_factory_or_the_person_and_a_slack_id_is_one() {
        let (yours, factory) = split_patch(Some(&json!({"slack_me": "<@u0123abcd>", "week_cap": 80})));
        assert!(yours.len() == 1 && factory["week_cap"] == 80);
        let p = with_yours(Default::default(), yours).unwrap();
        assert!(p.is_me("U0123ABCD"), "it can ask too: {p:?}");
        assert!(with_yours(p.clone(), split_patch(Some(&json!({"slack_me": "seb"}))).0).unwrap_err().to_string().contains("Copy member ID"));
        assert!(with_yours(p.clone(), split_patch(Some(&json!({"answer_slack": "maybe"}))).0).is_err());
        assert!(yours_of(&p).iter().all(|(k, v)| *k != "mcp" && !v.is_null()), "tool servers can hold keys, so they aren't shown");
    }

    #[test]
    fn work_everywhere_is_what_is_open_and_one_repository_is_all_of_it() {
        let task = |id: &str, repo: &str, state: &str| -> tessel_proto::task::Task { serde_json::from_value(json!({"id": id, "title": id, "repo": repo, "state": state, "created_ms": 1, "updated_ms": 1})).unwrap() };
        let tasks = [task("t1", "/r/shop", "running"), task("t2", "/r/shop", "landed"), task("t3", "/r/blog", "ready")];
        assert_eq!(everywhere(&tasks, ""), "t1 [shop] RUNNING t1\nt3 [blog] READY t3");
        assert_eq!(everywhere(&tasks, "Shop").lines().count(), 2);
        assert_eq!(everywhere(&tasks, "nope"), "no tasks in nope");
    }

    #[test]
    fn a_team_and_the_main_agent_each_get_their_own_team_tool() {
        let all = tools();
        let ops = |teamed, foreman| {
            let mine: Vec<&Value> = all.as_array().unwrap().iter().filter(|t| t["name"] == "tessel_team" && team_tool_for(t, teamed, foreman)).collect();
            assert!(mine.len() < 2, "one tool of that name at most");
            mine.first().map(|t| t["inputSchema"]["properties"]["op"]["enum"].clone())
        };
        assert_eq!(ops(false, false), None, "an ordinary agent has none");
        assert_eq!(ops(true, false), Some(json!(["call", "status", "remember"])));
        assert_eq!(ops(false, true), Some(json!(["call", "ask", "status", "guide", "propose"])));
    }

    #[test]
    fn a_screenshot_the_agent_takes_is_kept_for_the_pull_request_named_for_its_page() {
        use base64::Engine as _;
        let dir = std::env::temp_dir().join(format!("tessel-shots-{}", uuid::Uuid::new_v4()));
        unsafe { std::env::set_var("TESSEL_SHOTS", &dir) };
        let png = base64::engine::general_purpose::STANDARD.encode(b"png");
        let first = keep_shot(&png, "http://localhost:41000/projects/demo?tab=notes").unwrap();
        let second = keep_shot(&png, "http://localhost:41000/").unwrap();
        assert!(first.ends_with("01-projects-demo-tab-notes.png"), "{first}");
        assert!(second.ends_with("02-home.png"), "{second}");
        assert_eq!(std::fs::read(&first).unwrap(), b"png");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
