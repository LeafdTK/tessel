//! running claude and talking to it.
//!
//! split in two so the protocol handling can be tested without a process:
//! a `Transport` is just lines in, lines out, an exit code and a way to kill
//! it. `drive` puts the claude protocol on top of any transport.

use super::normalize::{ClaudeNormalizer, unhandled_control_request};
use super::wire;
use crate::backend::{Agent, AgentOutput, Backend, Released, SpawnOpts, Spawned};
use std::os::fd::OwnedFd;
use anyhow::Context;
use tessel_proto::{Attachment, ModelInfo, PermissionDecision, PermissionRequest};
use std::io::Write;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

pub struct Transport {
    /// lines we write to the agent (no trailing newline).
    pub stdin: mpsc::UnboundedSender<String>,
    /// lines the agent writes. closes when the agent's output ends.
    pub stdout: mpsc::UnboundedReceiver<String>,
    /// resolves after stdout closes; dropped unanswered when the process was
    /// let go of rather than ended.
    pub exit: oneshot::Receiver<Option<i32>>,
    pub pid: Option<u32>,
    pub kill: Arc<dyn Fn() + Send + Sync>,
    /// how to let go of the process, when it can be.
    pub releaser: Option<Releaser>,
}

type Give<T> = oneshot::Sender<oneshot::Sender<Option<T>>>;

/// asks each of the tasks around a process to stop and give back its pipe.
pub struct Releaser {
    pid: u32,
    stdin: Give<OwnedFd>,
    stdout: Give<(OwnedFd, Vec<u8>)>,
    stderr: Give<OwnedFd>,
}

impl Releaser {
    async fn release(self) -> Option<Released> {
        async fn ask<T>(give: Give<T>) -> Option<T> {
            let (tx, rx) = oneshot::channel();
            give.send(tx).ok()?;
            rx.await.ok().flatten()
        }
        let stdin = ask(self.stdin).await?;
        let (stdout, unread) = ask(self.stdout).await?;
        let stderr = ask(self.stderr).await?;
        Some(Released { pid: self.pid, stdin, stdout, stderr, unread, carried: None })
    }
}

struct ClaudeAgent {
    stdin: mpsc::UnboundedSender<String>,
    kill: Arc<dyn Fn() + Send + Sync>,
    pid: Option<u32>,
    next_request: AtomicU64,
    releaser: std::sync::Mutex<Option<Releaser>>,
    drained: std::sync::Mutex<Option<oneshot::Receiver<serde_json::Value>>>,
}

impl ClaudeAgent {
    fn write(&self, v: serde_json::Value) {
        // if the process is gone the send fails; the Exited event tells the story.
        let _ = self.stdin.send(v.to_string());
    }
}

impl Agent for ClaudeAgent {
    fn send_user(&self, text: &str, attachments: &[Attachment]) {
        self.write(wire::user_message(text, attachments));
    }

    fn set_model(&self, model: &str) {
        let n = self.next_request.fetch_add(1, Ordering::Relaxed);
        self.write(wire::set_model(&format!("tessel-model-{n}"), model));
    }

    fn set_mode(&self, mode: &str) {
        let n = self.next_request.fetch_add(1, Ordering::Relaxed);
        self.write(wire::set_permission_mode(&format!("tessel-mode-{n}"), mode));
    }

    fn apply_settings(&self, settings: &serde_json::Value) {
        let n = self.next_request.fetch_add(1, Ordering::Relaxed);
        self.write(wire::apply_flag_settings(&format!("tessel-flags-{n}"), settings));
    }

    fn set_allowed(&self, rules: &[tessel_proto::AllowRule], ask: &[String]) {
        self.apply_settings(&super::always::settings(rules, ask));
    }

    fn mcp_status(&self) {
        let n = self.next_request.fetch_add(1, Ordering::Relaxed);
        self.write(wire::mcp_status(&format!("tessel-mcp-{n}")));
    }

    fn answer(&self, request: &PermissionRequest, decision: &PermissionDecision) {
        self.write(wire::permission_response(request, decision));
    }

    fn interrupt(&self) {
        let n = self.next_request.fetch_add(1, Ordering::Relaxed);
        self.write(wire::interrupt(&format!("tessel-interrupt-{n}")));
    }

    fn kill(&self) {
        (self.kill)();
    }

    fn pid(&self) -> Option<u32> {
        self.pid
    }

    fn release(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Released>> + Send>> {
        let releaser = self.releaser.lock().unwrap().take();
        let drained = self.drained.lock().unwrap().take();
        Box::pin(async move {
            let mut released = releaser?.release().await?;
            if let Some(rx) = drained {
                released.carried = tokio::time::timeout(Duration::from_secs(5), rx).await.ok().and_then(Result::ok);
            }
            Some(released)
        })
    }

    fn can_hand_over(&self) -> bool {
        self.releaser.lock().unwrap().is_some()
    }
}

/// speak the claude protocol over a transport.
pub fn drive(transport: Transport, raw_log: Option<PathBuf>) -> Spawned {
    drive_from(transport, raw_log, ClaudeNormalizer::new())
}

fn drive_from(mut transport: Transport, raw_log: Option<PathBuf>, mut normalizer: ClaudeNormalizer) -> Spawned {
    let (out_tx, out_rx) = mpsc::unbounded_channel();
    let (drained_tx, drained_rx) = oneshot::channel();
    let stdin = transport.stdin.clone();
    let agent = ClaudeAgent {
        stdin: transport.stdin,
        kill: transport.kill,
        pid: transport.pid,
        next_request: AtomicU64::new(1),
        releaser: std::sync::Mutex::new(transport.releaser),
        drained: std::sync::Mutex::new(Some(drained_rx)),
    };
    tokio::spawn(async move {
        let mut log = raw_log.and_then(|p| {
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            std::fs::OpenOptions::new().create(true).append(true).open(p).ok()
        });
        while let Some(line) = transport.stdout.recv().await {
            if let Some(f) = log.as_mut() {
                // one write per line, so a crash can only ever lose a whole line.
                let mut buf = Vec::with_capacity(line.len() + 1);
                buf.extend_from_slice(line.as_bytes());
                buf.push(b'\n');
                let _ = f.write_all(&buf);
            }
            // never leave the cli waiting on a request we don't understand.
            if let Some(id) = unhandled_control_request(&line) {
                let _ = stdin.send(wire::control_error(&id, "tessel does not handle this request").to_string());
            }
            let events = normalizer.push_line(&line);
            let msg = if events.is_empty() { AgentOutput::Alive } else { AgentOutput::Events(events) };
            if out_tx.send(msg).is_err() {
                break;
            }
        }
        match transport.exit.await {
            Ok(code) => {
                let _ = out_tx.send(AgentOutput::Exited { code });
            }
            Err(_) => {
                let _ = drained_tx.send(serde_json::to_value(&normalizer).unwrap_or_default());
            }
        }
    });
    Spawned { agent: Box::new(agent), output: out_rx }
}

/// the real thing.
fn signed_in(cmd: &mut tokio::process::Command) {
    if let Ok(t) = std::fs::read_to_string(tessel_proto::local::home().join("remote").join("claude-token"))
        && !t.trim().is_empty()
    {
        cmd.env("CLAUDE_CODE_OAUTH_TOKEN", t.trim());
    }
}

pub struct ClaudeBackend {
    pub program: PathBuf,
    /// environment to run the agent in. `None` inherits ours.
    pub env: Option<Vec<(String, String)>>,
    /// appended to every invocation, e.g. `--permission-mode default`.
    pub extra_args: Vec<String>,
}

impl ClaudeBackend {
    pub fn args(opts: &SpawnOpts) -> Vec<String> {
        Self::args_with(opts, &serde_json::Value::Null)
    }

    pub fn args_with(opts: &SpawnOpts, user: &serde_json::Value) -> Vec<String> {
        let lean = opts.lean.as_ref();
        let mut args: Vec<String> = wire::base_args().into_iter().map(str::to_owned).collect();
        if opts.resume {
            args.extend(["--resume".to_owned(), opts.agent_session_id.clone()]);
            if opts.fork {
                args.push("--fork-session".to_owned());
            }
            if let Some(at) = &opts.resume_at {
                args.extend(["--resume-session-at".to_owned(), at.clone()]);
            }
        } else {
            args.extend(["--session-id".to_owned(), opts.agent_session_id.clone()]);
        }
        if let Some(model) = &opts.model {
            args.extend(["--model".to_owned(), model.clone()]);
        }
        if let Some(effort) = opts.effort.as_ref().or_else(|| lean.and_then(|l| l.effort.as_ref())) {
            args.extend(["--effort".to_owned(), effort.clone()]);
        }
        let mut settings = serde_json::json!({"includeCoAuthoredBy": false, "attribution": {"commit": "", "pr": ""}});
        if opts.fast {
            settings["fastMode"] = serde_json::json!(true);
        }
        if lean.is_some() {
            super::lean::settings(user, &mut settings);
        }
        let foreman = opts.tools.iter().any(|t| t.env.iter().any(|(k, _)| k == "TESSEL_FOREMAN"));
        if foreman || lean.is_some() {
            settings["autoCompactEnabled"] = serde_json::json!(true);
            args.extend(["--autocompact".to_owned(), super::lean::COMPACT_AT.to_string()]);
        }
        let guard = opts.tools.as_ref().and_then(|t| t.guard.as_ref());
        if lean.is_some_and(|l| l.talks || guard.is_some()) {
            settings["claudeMdExcludes"] = serde_json::json!(super::lean::left_out());
        }
        if let Some(g) = guard {
            settings["permissions"] = serde_json::json!({"defaultMode": if g.strict { "default" } else { "auto" }, "allow": g.allow, "ask": g.ask, "deny": g.deny});
        }
        if let Some(ask) = opts.tools.as_ref().map(|t| &t.ask).filter(|a| !a.is_empty()) {
            let mut all = settings["permissions"]["ask"].as_array().cloned().unwrap_or_default();
            all.extend(ask.iter().map(|a| serde_json::json!(a)));
            settings["permissions"]["ask"] = serde_json::json!(all);
        }
        let on_a_task = opts.env.iter().any(|(k, _)| k == "TESSEL_TASK");
        if let Some(t) = opts.tools.as_ref().filter(|_| on_a_task) {
            let command = format!("'{}' too-much", t.command.to_string_lossy().replace('\'', "'\\''"));
            settings["hooks"] = serde_json::json!({"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": command, "timeout": 10}]}]});
        }
        args.extend(["--settings".to_owned(), settings.to_string()]);
        if let Some(l) = lean {
            args.extend(
                ["--setting-sources", if guard.is_some_and(|g| g.strict) { "" } else { "project" }, "--strict-mcp-config", "--exclude-dynamic-system-prompt-sections"].into_iter().map(str::to_owned),
            );
            args.extend(["--disallowedTools".to_owned(), super::lean::denied(l).join(",")]);
        }
        match (guard, &opts.permission_mode) {
            (Some(g), _) => args.extend(["--permission-mode".to_owned(), if g.strict { "default" } else { "auto" }.to_owned()]),
            (None, Some(mode)) => args.extend(["--permission-mode".to_owned(), mode.clone()]),
            (None, None) => {}
        }
        if let Some(g) = guard.filter(|g| !g.only.is_empty()) {
            args.extend(["--tools".to_owned(), g.only.join(",")]);
        }
        for dir in &opts.add_dirs {
            args.extend(["--add-dir".to_owned(), dir.to_string_lossy().into_owned()]);
        }
        let mut note = match (guard, lean) {
            (Some(g), _) => g.note.clone(),
            (None, Some(l)) if !l.talks => super::lean::NOTE.to_owned(),
            (None, _) => wire::HOST_NOTE.to_owned(),
        };
        if opts.tools.is_some() {
            // the server itself is added once it's running (see `first_lines`).
            // tessel's own tools only touch tessel (its window, this session's
            // surfaces), so they don't stop to ask. the few that would need a
            // person are refused by the server itself.
            if guard.is_none() {
                args.extend(["--allowedTools".to_owned(), "mcp__tessel".to_owned()]);
            }
            // the note about how replies are shown grows a paragraph about the tools.
            note.push_str(wire::TOOLS_NOTE);
            if !foreman {
                note.push_str(wire::SERVERS_NOTE);
            }
            if on_a_task {
                note.push_str(wire::TASK_NOTE);
            }
            if opts.no_comments {
                note.push_str(wire::NO_COMMENTS_NOTE);
            }
            if !on_a_task && tessel_proto::proof::has_house_rules(&opts.cwd) {
                note.push_str(wire::PROVE_NOTE);
            }
            // visual mode: the person watches, so the agent is told. nothing
            // else changes for it: its own Bash is what they see run.
            if opts.visual {
                note.push_str(wire::VISUAL_NOTE);
            }
            if let Some(tools) = &opts.tools {
                note.push_str(&tools.note);
            }
        }
        if let Some(i) = args.iter().position(|a| a == wire::HOST_NOTE) {
            args[i] = note;
        }
        args
    }

    pub fn job_args(&self, job: &crate::backend::Job) -> Vec<String> {
        let mut args: Vec<String> = Vec::new();
        if let Some(profile) = &job.sandbox {
            args.extend(["-p".into(), profile.clone(), self.program.to_string_lossy().into_owned()]);
        }
        let system = if job.lean.is_some() { format!("{}{}", job.system, super::lean::JOB_NOTE) } else { job.system.clone() };
        let mut tools: Vec<&str> = job.tools.split(',').filter(|t| !t.is_empty()).collect();
        if job.lean.as_ref().is_some_and(|l| l.web) {
            tools.extend(super::lean::WEB.iter().filter(|w| !job.tools.split(',').any(|t| t == **w)));
        }
        let tools = tools.join(",");
        args.extend(
            ["-p", "--model", &job.model, "--output-format", "json", "--tools", &tools, "--strict-mcp-config", "--setting-sources", "", "--system-prompt", &system]
                .into_iter()
                .map(str::to_owned),
        );
        if let Some(effort) = job.lean.as_ref().and_then(|l| l.effort.as_ref()) {
            args.extend(["--effort".into(), effort.clone()]);
        }
        if let Some(heard) = &job.after {
            args.extend(["--resume".into(), heard.session.clone(), "--fork-session".into()]);
        }
        if job.act {
            args.extend(["--permission-mode".into(), "bypassPermissions".into()]);
        }
        for d in &job.dirs {
            args.extend(["--add-dir".into(), d.to_string_lossy().into_owned()]);
        }
        args
    }

    /// what's written to the agent before anything else: tessel's tool server,
    /// added while the agent starts rather than on its command line.
    pub fn first_lines(opts: &SpawnOpts) -> Vec<String> {
        let Some(tools) = &opts.tools else { return Vec::new() };
        let env: serde_json::Map<String, serde_json::Value> = tools.env.iter().map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone()))).collect();
        // always loaded: not deferred behind the agent's tool search, where a
        // tool it isn't told about is a tool it never thinks to use.
        let mut all = serde_json::Map::new();
        if opts.lean.is_some() {
            all.extend(tools.found.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        all.extend(tools.servers.iter().map(|(k, v)| (k.clone(), v.clone())));
        all.insert("tessel".into(), serde_json::json!({"type": "stdio", "command": tools.command, "args": ["mcp"], "env": env, "alwaysLoad": true}));
        let servers = serde_json::Value::Object(all);
        vec![wire::mcp_set_servers("tessel-tools", &servers).to_string()]
    }
}

pub fn own_cost(result: &serde_json::Value, before: f64) -> f64 {
    let all = result.get("total_cost_usd").and_then(serde_json::Value::as_f64).unwrap_or(0.0);
    if all >= before { all - before } else { all }
}

pub fn usage_of(result: &serde_json::Value) -> tessel_proto::TurnUsage {
    let n = |k: &str| result.get("usage").and_then(|u| u.get(k)).and_then(serde_json::Value::as_u64).unwrap_or(0);
    tessel_proto::TurnUsage { input: n("input_tokens"), output: n("output_tokens"), cache_read: n("cache_read_input_tokens"), cache_write: n("cache_creation_input_tokens") }
}

/// pick the model list out of the answer to `initialize`.
pub fn parse_models(line: &str, request_id: &str) -> Option<Vec<ModelInfo>> {
    parse_catalog(line, request_id).map(|c| c.models)
}

/// the models (with their effort levels and fast mode) and slash commands an
/// `initialize` answer lists.
pub fn parse_servers(line: &str, request_id: &str) -> Option<Vec<crate::backend::OwnServer>> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    let r = v.get("response").filter(|_| v.get("type").and_then(|t| t.as_str()) == Some("control_response"))?;
    if r.get("request_id").and_then(|i| i.as_str()) != Some(request_id) {
        return None;
    }
    let text = |m: &serde_json::Value, k: &str| m.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_owned();
    let list = r.get("response")?.get("mcpServers")?.as_array()?;
    Some(
        list.iter()
            .filter_map(|m| {
                let config = m.get("config").filter(|c| c.is_object())?.clone();
                let name = text(m, "name");
                (!name.is_empty() && name != "tessel").then(|| crate::backend::OwnServer {
                    found: tessel_proto::profile::FoundServer { transport: text(&config, "type"), scope: text(m, "scope"), status: text(m, "status"), name },
                    config,
                })
            })
            .collect(),
    )
}

pub fn parse_catalog(line: &str, request_id: &str) -> Option<tessel_proto::Catalog> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    let r = v.get("response").filter(|_| v.get("type").and_then(|t| t.as_str()) == Some("control_response"))?;
    if r.get("request_id").and_then(|i| i.as_str()) != Some(request_id) {
        return None;
    }
    let text = |m: &serde_json::Value, k: &str| m.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_owned();
    let answer = r.get("response")?;
    let models = answer
        .get("models")?
        .as_array()?
        .iter()
        .filter(|m| m.get("value").and_then(|x| x.as_str()).is_some_and(|x| !x.is_empty()))
        .map(|m| ModelInfo {
            value: text(m, "value"),
            id: text(m, "resolvedModel"),
            name: text(m, "displayName"),
            description: text(m, "description"),
            efforts: if m.get("supportsEffort").and_then(|x| x.as_bool()) == Some(true) {
                m.get("supportedEffortLevels").and_then(|x| x.as_array()).into_iter().flatten().filter_map(|x| x.as_str().map(str::to_owned)).collect()
            } else {
                Vec::new()
            },
            fast: m.get("supportsFastMode").and_then(|x| x.as_bool()) == Some(true),
        })
        .collect();
    let commands = answer
        .get("commands")
        .and_then(|c| c.as_array())
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let name = text(c, "name");
            (!name.is_empty()).then(|| tessel_proto::SlashCommand { name, description: text(c, "description"), hint: text(c, "argumentHint") })
        })
        .collect();
    Some(tessel_proto::Catalog { models, commands })
}

impl Backend for ClaudeBackend {
    /// start a throwaway agent, ask it what it can run as, and stop it. no
    /// message is sent, so nothing is spent.
    fn one_shot(&self, prompt: String, model: &str) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<String>> + Send>> {
        let mut cmd = tokio::process::Command::new(&self.program);
        // the question goes on stdin: a diff can be longer than an argument may be.
        cmd.args(["-p", "--model", model, "--output-format", "text", "--tools", "", "--setting-sources", "", "--system-prompt", "Answer exactly what is asked, in the form asked for."])
            .current_dir(std::env::temp_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(env) = &self.env {
            cmd.env_clear().envs(env.iter().map(|(k, v)| (k, v)));
        }
        signed_in(&mut cmd);
        Box::pin(async move {
            let mut child = cmd.spawn().context("could not start the agent")?;
            let mut stdin = child.stdin.take().context("no stdin")?;
            stdin.write_all(prompt.as_bytes()).await?;
            drop(stdin);
            let out = tokio::time::timeout(std::time::Duration::from_secs(90), child.wait_with_output()).await.context("the agent took too long")??;
            if !out.status.success() {
                anyhow::bail!("the agent failed: {}", String::from_utf8_lossy(&out.stderr).trim());
            }
            Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
        })
    }

    fn job(&self, job: crate::backend::Job) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<crate::backend::Reviewed>> + Send>> {
        let args = self.job_args(&job);
        let mut cmd = tokio::process::Command::new(if job.sandbox.is_some() { std::path::PathBuf::from("/usr/bin/sandbox-exec") } else { self.program.clone() });
        cmd.args(&args).current_dir(&job.cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        if let Some(env) = &self.env {
            cmd.env_clear().envs(env.iter().map(|(k, v)| (k, v)));
        }
        signed_in(&mut cmd);
        cmd.envs(job.env.iter().map(|(k, v)| (k, v)));
        if job.lean.is_some() {
            for k in super::lean::dropped_env() {
                cmd.env_remove(k);
            }
            cmd.envs(super::lean::env());
        }
        if !job.act {
            cmd.env(super::lean::CACHE_FOR.0, super::lean::CACHE_FOR.1);
        }
        let (prompt, minutes, before) = (job.prompt, job.minutes.max(1), job.after.map_or(0.0, |h| h.cost_usd));
        Box::pin(async move {
            let mut child = cmd.spawn().context("could not start the agent")?;
            let mut stdin = child.stdin.take().context("no stdin")?;
            stdin.write_all(prompt.as_bytes()).await?;
            drop(stdin);
            let out = tokio::time::timeout(std::time::Duration::from_secs(minutes * 60), child.wait_with_output())
                .await
                .map_err(|_| anyhow::anyhow!("it took longer than {minutes} minutes"))??;
            let v: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|_| anyhow::anyhow!("the agent failed: {}", String::from_utf8_lossy(&out.stderr).trim()))?;
            let text = v.get("result").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
            if v.get("is_error").and_then(serde_json::Value::as_bool) == Some(true) {
                anyhow::bail!("the agent failed: {text}");
            }
            let session = v.get("session_id").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
            Ok(crate::backend::Reviewed { text, cost_usd: own_cost(&v, before), usage: usage_of(&v), session })
        })
    }

    fn carries_on(&self) -> bool {
        true
    }

    fn models(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<tessel_proto::Catalog>> + Send>> {
        let mut cmd = tokio::process::Command::new(&self.program);
        cmd.args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"])
            .current_dir(std::env::temp_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if let Some(env) = &self.env {
            cmd.env_clear().envs(env.iter().map(|(k, v)| (k, v)));
        }
        Box::pin(async move {
            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    anyhow::bail!("claude code isn't installed on this machine (`curl -fsSL https://claude.ai/install.sh | bash` installs it)")
                }
                Err(e) => return Err(e).context("could not start the agent to ask for its models"),
            };
            let mut stdin = child.stdin.take().context("no stdin")?;
            let stdout = child.stdout.take().context("no stdout")?;
            let ask = wire::initialize("tessel-models").to_string() + "\n";
            stdin.write_all(ask.as_bytes()).await?;
            stdin.flush().await?;
            let read = async {
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Some(models) = parse_catalog(&line, "tessel-models") {
                        return Some(models);
                    }
                }
                None
            };
            let models = tokio::time::timeout(Duration::from_secs(15), read).await;
            drop(stdin);
            let _ = child.kill().await;
            match models {
                Ok(Some(models)) => Ok(models),
                Ok(None) => anyhow::bail!("the agent exited without listing its models"),
                Err(_) => anyhow::bail!("the agent took too long to list its models"),
            }
        })
    }

    fn own_servers(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<Vec<crate::backend::OwnServer>>> + Send>> {
        let mut cmd = tokio::process::Command::new(&self.program);
        cmd.args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"])
            .current_dir(std::env::temp_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if let Some(env) = &self.env {
            cmd.env_clear().envs(env.iter().map(|(k, v)| (k, v)));
        }
        Box::pin(async move {
            let mut child = cmd.spawn().context("could not start the agent to ask for its MCP servers")?;
            let mut stdin = child.stdin.take().context("no stdin")?;
            let mut lines = BufReader::new(child.stdout.take().context("no stdout")?).lines();
            let started = std::time::Instant::now();
            let mut last: Option<Vec<crate::backend::OwnServer>> = None;
            for n in 0..30 {
                let id = format!("tessel-mcp-{n}");
                stdin.write_all((wire::mcp_status(&id).to_string() + "\n").as_bytes()).await?;
                stdin.flush().await?;
                let read = async {
                    while let Ok(Some(line)) = lines.next_line().await {
                        if let Some(found) = parse_servers(&line, &id) {
                            return Some(found);
                        }
                    }
                    None
                };
                let Ok(Some(found)) = tokio::time::timeout(Duration::from_secs(10), read).await else { break };
                let steady = last.as_ref().is_some_and(|l| l.len() == found.len());
                let connectors = found.iter().any(|s| s.found.scope == "claudeai");
                last = Some(found);
                if steady && (connectors || started.elapsed() > Duration::from_secs(6)) || started.elapsed() > Duration::from_secs(20) {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            drop(stdin);
            let _ = child.kill().await;
            last.context("the agent didn't list its MCP servers")
        })
    }

    fn adopt(&self, r: Released, raw_log: Option<PathBuf>) -> anyhow::Result<Spawned> {
        use tokio::net::unix::pipe;
        let stdin = pipe::Sender::from_owned_fd(r.stdin).context("the agent's input")?;
        let stdout = pipe::Receiver::from_owned_fd(r.stdout).context("the agent's output")?;
        let stderr = pipe::Receiver::from_owned_fd(r.stderr).context("the agent's errors")?;
        let (stdin_tx, stdin_rx) = mpsc::unbounded_channel::<String>();
        let stderr_log = raw_log.as_ref().map(|p| p.with_file_name("stderr.log"));
        // what was written before the handover is read first.
        let stdout = tokio::io::AsyncReadExt::chain(std::io::Cursor::new(r.unread), stdout);
        let (releaser, exit_rx, exited, stdout_rx) = pipes(r.pid, stdin, stdout, stderr, stdin_rx, stderr_log, None);
        let kill = killer(Some(r.pid), exited);
        let normalizer = r.carried.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
        Ok(drive_from(Transport { stdin: stdin_tx, stdout: stdout_rx, exit: exit_rx, pid: Some(r.pid), kill, releaser: Some(releaser) }, raw_log, normalizer))
    }

    fn spawn(&self, opts: SpawnOpts) -> anyhow::Result<Spawned> {
        let mut cmd = match &opts.sandbox {
            Some(profile) => {
                let mut c = tokio::process::Command::new("/usr/bin/sandbox-exec");
                c.arg("-p").arg(profile).arg(&self.program);
                c
            }
            None => tokio::process::Command::new(&self.program),
        };
        let user = if opts.lean.is_some() { super::lean::user_settings() } else { serde_json::Value::Null };
        cmd.args(Self::args_with(&opts, &user))
            .args(&self.extra_args)
            .current_dir(&opts.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // its own process group, so we can stop it *and* everything it started.
            .process_group(0);
        if let Some(env) = &self.env {
            cmd.env_clear().envs(env.iter().map(|(k, v)| (k, v)));
        }
        cmd.envs(opts.env.iter().map(|(k, v)| (k, v)));
        if opts.lean.is_some() {
            for k in super::lean::dropped_env() {
                cmd.env_remove(k);
            }
            cmd.envs(super::lean::env());
        }
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && opts.cwd.is_dir() => {
                anyhow::bail!("claude code isn't installed on this machine (`curl -fsSL https://claude.ai/install.sh | bash` installs it)")
            }
            Err(e) => return Err(e).with_context(|| format!("could not start {} in {}", self.program.display(), opts.cwd.display())),
        };
        let pid = child.id();
        let child_stdin = child.stdin.take().context("no stdin")?;
        let child_stdout = child.stdout.take().context("no stdout")?;
        let child_stderr = child.stderr.take().context("no stderr")?;

        let (stdin_tx, stdin_rx) = mpsc::unbounded_channel::<String>();
        for line in Self::first_lines(&opts) {
            let _ = stdin_tx.send(line);
        }
        let stderr_log = opts.raw_log.as_ref().map(|p| p.with_file_name("stderr.log"));
        let (releaser, exit_rx, exited, stdout_rx) = pipes(pid.unwrap_or(0), child_stdin, child_stdout, child_stderr, stdin_rx, stderr_log, Some(child));
        let kill = killer(pid, exited);
        Ok(drive(Transport { stdin: stdin_tx, stdout: stdout_rx, exit: exit_rx, pid, kill, releaser: pid.map(|_| releaser) }, opts.raw_log))
    }
}

/// a pipe that can be given back as a file descriptor.
trait IntoFd {
    fn into_fd(self) -> Option<OwnedFd>;
}
impl IntoFd for tokio::process::ChildStdin {
    fn into_fd(self) -> Option<OwnedFd> {
        self.into_owned_fd().ok()
    }
}
impl IntoFd for tokio::process::ChildStdout {
    fn into_fd(self) -> Option<OwnedFd> {
        self.into_owned_fd().ok()
    }
}
impl IntoFd for tokio::process::ChildStderr {
    fn into_fd(self) -> Option<OwnedFd> {
        self.into_owned_fd().ok()
    }
}
impl IntoFd for tokio::net::unix::pipe::Sender {
    fn into_fd(self) -> Option<OwnedFd> {
        self.into_blocking_fd().ok()
    }
}
impl IntoFd for tokio::net::unix::pipe::Receiver {
    fn into_fd(self) -> Option<OwnedFd> {
        self.into_blocking_fd().ok()
    }
}
impl<R: IntoFd + tokio::io::AsyncRead> IntoFd for tokio::io::Chain<std::io::Cursor<Vec<u8>>, R> {
    fn into_fd(self) -> Option<OwnedFd> {
        self.into_inner().1.into_fd()
    }
}

type Pipes = (Releaser, oneshot::Receiver<Option<i32>>, Arc<AtomicBool>, mpsc::UnboundedReceiver<String>);

/// the three tasks around an agent's pipes: lines in, lines out, errors to
/// the log. each stops and gives its pipe back when asked, for a handover.
/// `child`: when it's ours, waited on for its exit code; when it was taken
/// over, its end is seen as its output ending and the process going.
fn pipes<I, O, E>(
    pid: u32,
    mut stdin: I,
    stdout: O,
    stderr: E,
    mut lines_in: mpsc::UnboundedReceiver<String>,
    stderr_log: Option<PathBuf>,
    child: Option<tokio::process::Child>,
) -> Pipes
where
    I: tokio::io::AsyncWrite + IntoFd + Unpin + Send + 'static,
    O: tokio::io::AsyncRead + IntoFd + Unpin + Send + 'static,
    E: tokio::io::AsyncRead + IntoFd + Unpin + Send + 'static,
{
    let (give_in, mut want_in) = oneshot::channel::<oneshot::Sender<Option<OwnedFd>>>();
    let (give_out, mut want_out) = oneshot::channel::<oneshot::Sender<Option<(OwnedFd, Vec<u8>)>>>();
    let (give_err, mut want_err) = oneshot::channel::<oneshot::Sender<Option<OwnedFd>>>();
    let (stdout_tx, stdout_rx) = mpsc::unbounded_channel::<String>();
    let (exit_tx, exit_rx) = oneshot::channel();
    let exited = Arc::new(AtomicBool::new(false));

    tokio::spawn(async move {
        loop {
            tokio::select! {
                line = lines_in.recv() => {
                    let Some(line) = line else { return };
                    let mut buf = line.into_bytes();
                    buf.push(b'\n');
                    if stdin.write_all(&buf).await.is_err() || stdin.flush().await.is_err() {
                        return;
                    }
                }
                Ok(back) = &mut want_in => {
                    while let Ok(line) = lines_in.try_recv() {
                        let mut buf = line.into_bytes();
                        buf.push(b'\n');
                        if stdin.write_all(&buf).await.is_err() {
                            break;
                        }
                    }
                    let _ = stdin.flush().await;
                    let _ = back.send(stdin.into_fd());
                    return;
                }
            }
        }
    });

    // stderr must be drained or a chatty agent blocks. kept beside the raw log.
    tokio::spawn(async move {
        let mut file = stderr_log.and_then(|p| std::fs::OpenOptions::new().create(true).append(true).open(p).ok());
        let mut lines = BufReader::new(stderr).lines();
        loop {
            tokio::select! {
                line = lines.next_line() => match line {
                    Ok(Some(line)) => {
                        if let Some(f) = file.as_mut() {
                            let _ = writeln!(f, "{line}");
                        }
                    }
                    _ => return,
                },
                Ok(back) = &mut want_err => {
                    let _ = back.send(lines.into_inner().into_inner().into_fd());
                    return;
                }
            }
        }
    });

    let exited_flag = exited.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        loop {
            tokio::select! {
                line = lines.next_line() => match line {
                    Ok(Some(line)) => {
                        if stdout_tx.send(line).is_err() {
                            break;
                        }
                    }
                    _ => break,
                },
                // `next_line` is cancel safe: a line half read stays in the buffer, and goes along.
                Ok(back) = &mut want_out => {
                    let buf = lines.into_inner();
                    let unread = buf.buffer().to_vec();
                    let _ = back.send(buf.into_inner().into_fd().map(|fd| (fd, unread)));
                    // exit_tx is dropped unanswered: let go of, not ended.
                    return;
                }
            }
        }
        drop(stdout_tx);
        let code = match child {
            Some(mut child) => child.wait().await.ok().and_then(|s| s.code()),
            None => {
                // not ours to wait on: its output ending is the sign; give it a moment to go.
                for _ in 0..50 {
                    if unsafe { libc::kill(pid as i32, 0) } != 0 {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                None
            }
        };
        exited_flag.store(true, Ordering::SeqCst);
        let _ = exit_tx.send(code);
    });

    (Releaser { pid, stdin: give_in, stdout: give_out, stderr: give_err }, exit_rx, exited, stdout_rx)
}

/// stop a process and everything it started: politely, then not.
fn killer(pid: Option<u32>, exited: Arc<AtomicBool>) -> Arc<dyn Fn() + Send + Sync> {
    Arc::new(move || {
        let Some(pid) = pid else { return };
        if exited.load(Ordering::SeqCst) {
            return;
        }
        signal_group(pid, libc::SIGTERM);
        let exited = exited.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(5));
            if !exited.load(Ordering::SeqCst) {
                signal_group(pid, libc::SIGKILL);
            }
        });
    })
}

fn signal_group(pid: u32, signal: i32) {
    // negative pid = the whole process group. the agent was started as a group leader.
    unsafe {
        libc::kill(-(pid as i32), signal);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// a stand-in agent that says back every line it's given.
    fn echo_agent(dir: &std::path::Path) -> ClaudeBackend {
        let script = dir.join("echo-agent");
        std::fs::write(&script, "#!/bin/sh\nwhile IFS= read -r l; do printf '%s\\n' \"$l\"; done\n").unwrap();
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        ClaudeBackend { program: script, env: None, extra_args: vec![] }
    }

    async fn next(out: &mut mpsc::UnboundedReceiver<AgentOutput>) -> Option<AgentOutput> {
        tokio::time::timeout(Duration::from_secs(5), out.recv()).await.ok().flatten()
    }

    #[tokio::test]
    async fn a_running_agent_is_let_go_of_and_taken_over_without_noticing() {
        let dir = std::env::temp_dir().join(format!("tessel-handoff-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let backend = echo_agent(&dir);
        let opts = SpawnOpts { cwd: dir.clone(), agent_session_id: "a".into(), resume: false, fork: false, resume_at: None, model: None, permission_mode: None, effort: None, fast: false, no_comments: false, visual: false, add_dirs: vec![], raw_log: None, tools: None, env: vec![], sandbox: None, lean: None };
        let Spawned { agent, mut output } = backend.spawn(opts).unwrap();
        agent.send_user("before", &[]);
        assert!(matches!(next(&mut output).await, Some(AgentOutput::Events(_) | AgentOutput::Alive)), "it talks");
        let pid = agent.pid().unwrap();

        let released = agent.release().await.expect("let go of");
        assert_eq!(released.pid, pid);
        drop(agent);
        // the old side goes quiet without saying it ended, and the process lives on.
        assert!(next(&mut output).await.is_none(), "no exit is reported for a handover");
        assert_eq!(unsafe { libc::kill(pid as i32, 0) }, 0, "still running");

        let Spawned { agent, mut output } = backend.adopt(released, None).unwrap();
        assert_eq!(agent.pid(), Some(pid));
        agent.send_user("after", &[]);
        assert!(matches!(next(&mut output).await, Some(AgentOutput::Events(_) | AgentOutput::Alive)), "the same process answers the new side");

        agent.kill();
        loop {
            match next(&mut output).await {
                Some(AgentOutput::Exited { .. }) => break,
                Some(_) => continue,
                None => panic!("its end is seen even though it isn't ours to wait on"),
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_block_half_streamed_at_the_handover_carries_on_into_the_same_item() {
        let dir = std::env::temp_dir().join(format!("tessel-handoff-mid-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ev = |e: &str| format!(r#"{{"type":"stream_event","event":{e},"parent_tool_use_id":null,"api_message_id":"msg_1"}}"#);
        let start = ev(r#"{"type":"message_start","message":{"id":"msg_1","model":"claude-opus-5-5","content":[]}}"#);
        let block = ev(r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#);
        let first = ev(r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hel"}}"#);
        let second = ev(r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"lo"}}"#);
        std::fs::write(dir.join("out-1"), format!("{start}\n{block}\n{first}\n")).unwrap();
        std::fs::write(dir.join("out-2"), format!("{second}\n")).unwrap();
        let script = dir.join("scripted-agent");
        std::fs::write(&script, format!("#!/bin/sh\nn=1\nwhile IFS= read -r l; do cat '{}'/out-$n; n=$((n+1)); done\n", dir.display())).unwrap();
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let backend = ClaudeBackend { program: script, env: None, extra_args: vec![] };
        let opts = SpawnOpts { cwd: dir.clone(), agent_session_id: "a".into(), resume: false, fork: false, resume_at: None, model: None, permission_mode: None, effort: None, fast: false, no_comments: false, visual: false, add_dirs: vec![], raw_log: None, tools: None, env: vec![], sandbox: None, lean: None };
        let Spawned { agent, mut output } = backend.spawn(opts).unwrap();
        assert!(agent.can_hand_over());
        agent.send_user("go", &[]);
        let mut item = None;
        while item.is_none() {
            if let Some(AgentOutput::Events(evs)) = next(&mut output).await {
                item = evs.into_iter().find_map(|e| match e {
                    tessel_proto::AgentEvent::Delta { item_id, text } if text == "hel" => Some(item_id),
                    _ => None,
                });
            }
        }

        let released = agent.release().await.expect("let go of mid-block");
        assert!(released.carried.is_some(), "what it was reading goes along");
        drop(agent);
        let Spawned { agent, mut output } = backend.adopt(released, None).unwrap();
        agent.send_user("more", &[]);
        let mut carried_on = None;
        while carried_on.is_none() {
            match next(&mut output).await {
                Some(AgentOutput::Events(evs)) => {
                    carried_on = evs.into_iter().find_map(|e| match e {
                        tessel_proto::AgentEvent::Delta { item_id, text } if text == "lo" => Some(item_id),
                        _ => None,
                    })
                }
                Some(_) => {}
                None => panic!("nothing came after the handover"),
            }
        }
        assert_eq!(carried_on, item, "the rest of the block lands in the block it began");
        agent.kill();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_model_list_is_read_from_the_handshake_and_nothing_else() {
        let line = r#"{"type":"control_response","response":{"subtype":"success","request_id":"tessel-models","response":{"models":[
            {"value":"default","resolvedModel":"claude-opus-5-5","displayName":"Default (recommended)","description":"Opus 5.5"},
            {"value":"sonnet","displayName":"Sonnet 5.5"},{"value":""}]}}}"#;
        let models = parse_models(line, "tessel-models").unwrap();
        assert_eq!(models.len(), 2, "an entry with nothing to ask for is dropped");
        assert_eq!((models[0].value.as_str(), models[0].name.as_str(), models[0].description.as_str()), ("default", "Default (recommended)", "Opus 5.5"));
        assert_eq!((models[0].id.as_str(), models[1].id.as_str()), ("claude-opus-5-5", ""), "the id it resolves to, when the agent says");
        assert_eq!(parse_models(line, "someone-else"), None);
        assert_eq!(parse_models(r#"{"type":"system","subtype":"init"}"#, "tessel-models"), None);
    }

    fn tessel_agent_tools() -> crate::backend::AgentTools {
        crate::backend::AgentTools { command: "/bin/tesselctl".into(), env: vec![], note: String::new(), servers: Default::default(), found: Default::default(), guard: None, ask: Vec::new() }
    }

    #[test]
    fn effort_and_fast_mode_are_asked_for_at_start() {
        let opts = SpawnOpts { cwd: "/tmp".into(), agent_session_id: "abc".into(), resume: false, fork: false, resume_at: None, model: None, permission_mode: None, effort: Some("xhigh".into()), fast: true, no_comments: false, visual: false, add_dirs: vec![], raw_log: None, tools: None, env: vec![], sandbox: None, lean: None };
        let args = ClaudeBackend::args(&opts);
        assert!(args.windows(2).any(|w| w == ["--effort", "xhigh"]));
        let settings = |args: &[String]| serde_json::from_str::<serde_json::Value>(&args[args.iter().position(|a| a == "--settings").unwrap() + 1]).unwrap();
        assert_eq!(settings(&args)["fastMode"], serde_json::json!(true));
        let plain_opts = || SpawnOpts { effort: None, fast: false, ..opts.clone() };
        let plain = ClaudeBackend::args(&plain_opts());
        assert!(!plain.iter().any(|a| a == "--effort"));
        assert!(settings(&plain).get("fastMode").is_none());
        assert_eq!(settings(&plain)["includeCoAuthoredBy"], serde_json::json!(false), "commits are yours, with no co-author added");
        assert_eq!(settings(&plain)["attribution"], serde_json::json!({"commit": "", "pr": ""}));
        let quiet = ClaudeBackend::args(&SpawnOpts { no_comments: true, tools: Some(tessel_agent_tools()), ..plain_opts() });
        assert!(quiet.iter().any(|a| a.contains("Don't write code comments")), "with comments off, the agent is told");
        assert!(!ClaudeBackend::args(&SpawnOpts { tools: Some(tessel_agent_tools()), ..plain_opts() }).iter().any(|a| a.contains("Don't write code comments")));
    }

    #[test]
    fn the_catalog_keeps_each_model_s_effort_levels_fast_mode_and_the_slash_commands() {
        let line = r#"{"type":"control_response","response":{"subtype":"success","request_id":"q","response":{"models":[
            {"value":"opus","resolvedModel":"claude-opus-5-5","displayName":"Opus 5.5","description":"d","supportsEffort":true,"supportedEffortLevels":["low","high","max"],"supportsFastMode":true},
            {"value":"claude-haiku-4-5","resolvedModel":"claude-haiku-4-5","displayName":"Haiku 4.5","description":"d"}],
            "commands":[{"name":"review","description":"Review it","argumentHint":"<pr>"}]}}}"#;
        let c = parse_catalog(line, "q").unwrap();
        assert_eq!(c.models[0].efforts, ["low", "high", "max"]);
        assert!(c.models[0].fast && !c.models[1].fast);
        assert!(c.models[1].efforts.is_empty(), "no effort without supportsEffort");
        assert_eq!((c.commands[0].name.as_str(), c.commands[0].hint.as_str()), ("review", "<pr>"));
    }

    #[test]
    fn an_agent_given_tessels_tools_gets_them_scoped_to_its_session_and_is_told_why() {
        let tools = crate::backend::AgentTools { command: "/opt/tessel/tesselctl".into(), env: vec![("TESSEL_SESSION".into(), "s-1".into())], note: "\n\nAbout the person you work for, in their words:\nI run Orchard.".into(), servers: serde_json::json!({"linear": {"type": "http", "url": "https://mcp.linear.app/mcp"}}).as_object().cloned().unwrap(), found: serde_json::json!({"claude.ai Datadog": {"type": "claudeai-proxy", "url": "https://mcp-proxy.anthropic.com/v1/mcp/mcpsrv_1", "id": "mcpsrv_1"}, "linear": {"type": "http", "url": "https://old.example/mcp"}}).as_object().cloned().unwrap(), guard: None, ask: Vec::new() };
        let opts = SpawnOpts { cwd: "/tmp".into(), agent_session_id: "abc".into(), resume: false, fork: false, resume_at: None, model: None, permission_mode: None, effort: None, fast: false, no_comments: false, visual: false, add_dirs: vec![], raw_log: None, tools: Some(tools), env: vec![], sandbox: None, lean: None };
        let args = ClaudeBackend::args(&opts);
        // not on the command line: that makes the agent wait for every server before starting.
        assert!(!args.iter().any(|a| a == "--mcp-config"));
        let first = ClaudeBackend::first_lines(&opts);
        let req: serde_json::Value = serde_json::from_str(&first[0]).unwrap();
        assert_eq!(req["request"]["subtype"], "mcp_set_servers");
        let tessel = &req["request"]["servers"]["tessel"];
        assert_eq!(tessel["command"], "/opt/tessel/tesselctl");
        assert_eq!(tessel["args"][0], "mcp");
        assert_eq!(tessel["env"]["TESSEL_SESSION"], "s-1");
        assert_eq!(tessel["alwaysLoad"], true, "in front of the agent, not behind its tool search");
        assert_eq!(req["request"]["servers"]["linear"]["url"], "https://mcp.linear.app/mcp", "your own servers come along");
        assert!(args.windows(2).any(|w| w[0] == "--append-system-prompt" && w[1].contains("I run Orchard.")), "and what you said about yourself");
        assert!(args.windows(2).any(|w| w[0] == "--append-system-prompt" && w[1].contains("tessel_surface") && w[1].contains("```mermaid")), "one note, both parts");
        let told = |env: &str| {
            let tools = opts.tools.clone().map(|t| crate::backend::AgentTools { env: vec![(env.to_owned(), "here".to_owned())], ..t });
            ClaudeBackend::args(&SpawnOpts { tools, ..opts.clone() }).iter().any(|a| a.contains("Start servers on this workspace's ports"))
        };
        assert!(told("TESSEL_SESSION") && !told("TESSEL_FOREMAN"), "who runs the board shows an app with a link, not a server of its own");
        let sums_up = |env: &str| {
            let tools = opts.tools.clone().map(|t| crate::backend::AgentTools { env: vec![(env.to_owned(), "here".to_owned())], ..t });
            let args = ClaudeBackend::args(&SpawnOpts { tools, ..opts.clone() });
            let on = args.windows(2).any(|w| w[0] == "--settings" && w[1].contains(r#""autoCompactEnabled":true"#));
            (on, args.windows(2).any(|w| w == ["--autocompact", "300000"]))
        };
        assert_eq!(sums_up("TESSEL_FOREMAN"), (true, true), "the size alone does nothing where the machine's settings turn it off");
        assert_eq!(sums_up("TESSEL_SESSION"), (false, false), "your own chats follow your own settings");
        assert_eq!(args.iter().filter(|a| *a == "--append-system-prompt").count(), 1);
        assert!(args.windows(2).any(|w| w == ["--allowedTools", "mcp__tessel"]), "they run without a permission prompt");
        assert!(ClaudeBackend::first_lines(&SpawnOpts { tools: None, ..opts.clone() }).is_empty());
        assert!(req["request"]["servers"].get("claude.ai Datadog").is_none(), "a chat loads claude's own servers itself");
        let worker = ClaudeBackend::first_lines(&SpawnOpts { lean: Some(tessel_proto::lean_default("build")), ..opts.clone() });
        let worker: serde_json::Value = serde_json::from_str(&worker[0]).unwrap();
        assert_eq!(worker["request"]["servers"]["claude.ai Datadog"]["type"], "claudeai-proxy", "a factory worker is handed them");
        assert_eq!(worker["request"]["servers"]["linear"]["url"], "https://mcp.linear.app/mcp", "what you set in tessel wins over the same name in claude");
        assert_eq!(worker["request"]["servers"]["tessel"]["command"], "/opt/tessel/tesselctl");

        // visual mode: told it's watched; its tools stay as they are.
        let watched = ClaudeBackend::args(&SpawnOpts { visual: true, ..opts.clone() });
        assert!(watched.windows(2).any(|w| w[0] == "--append-system-prompt" && w[1].contains("Visual mode is on") && w[1].contains("Use Bash as you always would")));
        assert!(!watched.iter().any(|a| a == "--disallowedTools"), "Bash stays: it's what they watch");
        assert!(!ClaudeBackend::args(&opts).iter().any(|a| a.contains("Visual mode")), "and nothing of it otherwise");
    }

    #[test]
    fn a_guarded_agent_can_only_do_what_it_is_allowed_and_is_told_its_job() {
        let user = serde_json::json!({"permissions": {"defaultMode": "bypassPermissions", "allow": ["Bash(*)"]}});
        let guard = crate::backend::Guard { note: "You're the support agent.".into(), allow: vec!["Read".into(), "Bash(kubectl get:*)".into()], ask: vec!["Bash(kubectl delete:*)".into()], deny: vec!["Read(~/.kube/**)".into()], strict: false, only: vec![] };
        let mut tools = tessel_agent_tools();
        tools.guard = Some(guard);
        let opts = SpawnOpts { lean: Some(tessel_proto::lean_default("plan")), permission_mode: Some("bypassPermissions".into()), tools: Some(tools), ..chat_opts() };
        let args = ClaudeBackend::args_with(&opts, &user);
        assert_eq!(value_of(&args, "--permission-mode"), Some("auto"), "the classifier runs the everyday, whatever the session asked for");
        let settings = settings_of(&args);
        assert_eq!(settings["permissions"]["allow"], serde_json::json!(["Read", "Bash(kubectl get:*)"]), "the person's own allow-everything doesn't come along");
        assert_eq!(settings["permissions"]["defaultMode"], "auto");
        assert_eq!(settings["permissions"]["ask"], serde_json::json!(["Bash(kubectl delete:*)"]), "what changes things always comes to a person");
        assert_eq!(settings["permissions"]["deny"], serde_json::json!(["Read(~/.kube/**)"]));
        assert_eq!(value_of(&args, "--allowedTools"), None, "tessel's own tools are allowed one by one too, by its guard");
        let note = value_of(&args, "--append-system-prompt").unwrap();
        assert!(note.starts_with("You're the support agent.") && !note.contains("background worker"), "{note}");
    }

    #[test]
    fn a_strict_guard_asks_about_the_rest_and_reads_no_settings_from_its_folder() {
        let guard = crate::backend::Guard { note: "You're the Reader.".into(), allow: vec!["Read(//w/**)".into()], ask: vec![], deny: vec!["Bash".into()], strict: true, only: vec!["Read".into(), "Edit".into()] };
        let mut tools = tessel_agent_tools();
        tools.guard = Some(guard);
        let opts = SpawnOpts { lean: Some(tessel_proto::LeanSetup::default()), permission_mode: Some("bypassPermissions".into()), tools: Some(tools), ..chat_opts() };
        let args = ClaudeBackend::args_with(&opts, &serde_json::Value::Null);
        assert_eq!(value_of(&args, "--permission-mode"), Some("default"));
        assert_eq!(value_of(&args, "--tools"), Some("Read,Edit"), "a tool nobody listed isn't there");
        assert_eq!(value_of(&args, "--setting-sources"), Some(""), "what it writes in its folder can't change its rules");
        assert_eq!(settings_of(&args)["permissions"]["defaultMode"], "default");
    }

    #[test]
    fn claude_s_own_servers_are_read_from_its_status_with_their_configs() {
        let line = serde_json::json!({"type": "control_response", "response": {"subtype": "success", "request_id": "tessel-mcp-1", "response": {"mcpServers": [
            {"name": "claude.ai Slack", "status": "connected", "scope": "claudeai", "config": {"type": "claudeai-proxy", "url": "https://mcp-proxy.anthropic.com/v1/mcp/mcpsrv_9", "id": "mcpsrv_9"}},
            {"name": "canvas", "status": "pending", "scope": "user", "config": {"type": "stdio", "command": "python", "args": ["server.py"]}},
            {"name": "hidden", "status": "connected", "scope": "user"},
            {"name": "tessel", "status": "connected", "scope": "dynamic", "config": {"type": "stdio", "command": "tesselctl"}}
        ]}}})
        .to_string();
        assert!(parse_servers(&line, "tessel-mcp-0").is_none(), "only the answer to this question");
        let found = parse_servers(&line, "tessel-mcp-1").unwrap();
        assert_eq!(found.iter().map(|s| (s.found.name.as_str(), s.found.transport.as_str(), s.found.scope.as_str())).collect::<Vec<_>>(), [("claude.ai Slack", "claudeai-proxy", "claudeai"), ("canvas", "stdio", "user")], "a server without a config can't be handed on, and tessel is tessel's");
        assert_eq!(found[0].config["id"], "mcpsrv_9");
    }

    fn chat_opts() -> SpawnOpts {
        SpawnOpts { cwd: "/tmp".into(), agent_session_id: "abc".into(), resume: false, fork: false, resume_at: None, model: None, permission_mode: None, effort: None, fast: false, no_comments: true, visual: false, add_dirs: vec![], raw_log: None, tools: Some(tessel_agent_tools()), env: vec![("TESSEL_TASK".into(), "t1".into())], sandbox: None, lean: None }
    }

    fn settings_of(args: &[String]) -> serde_json::Value {
        serde_json::from_str(&args[args.iter().position(|a| a == "--settings").unwrap() + 1]).unwrap()
    }

    fn value_of<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        args.iter().position(|a| a == flag).map(|i| args[i + 1].as_str())
    }

    #[test]
    fn a_chat_keeps_the_person_s_own_setup() {
        let user = serde_json::json!({"permissions": {"defaultMode": "auto"}, "hooks": {"Stop": []}});
        let args = ClaudeBackend::args_with(&chat_opts(), &user);
        for flag in ["--setting-sources", "--strict-mcp-config", "--disallowedTools", "--autocompact", "--exclude-dynamic-system-prompt-sections", "--effort"] {
            assert!(!args.iter().any(|a| a == flag), "{flag} is only for factory work");
        }
        let settings = settings_of(&args);
        assert!(settings.get("permissions").is_none() && settings.get("env").is_none(), "nothing is copied into a chat's settings");
        let note = value_of(&args, "--append-system-prompt").unwrap();
        assert!(note.starts_with(wire::HOST_NOTE) && !note.contains("background worker"));
    }

    #[test]
    fn a_factory_worker_loads_only_the_project_and_tessel_and_works_quietly() {
        let user = serde_json::json!({
            "permissions": {"defaultMode": "auto", "allow": ["Bash(cargo *)"]},
            "env": {"CLAUDE_CODE_PLUGIN_DIRS": "/mine", "ANTHROPIC_BASE_URL": "https://gw"},
            "hooks": {"Stop": []},
            "enabledPlugins": {"x@y": true},
            "statusLine": {"type": "command"},
            "effortLevel": "high"
        });
        let build = tessel_proto::lean_default("build");
        let args = ClaudeBackend::args_with(&SpawnOpts { lean: Some(build.clone()), ..chat_opts() }, &user);
        assert_eq!(value_of(&args, "--setting-sources"), Some("project"), "no user CLAUDE.md, skills, plugins or hooks");
        assert!(args.iter().any(|a| a == "--strict-mcp-config"), "no MCP servers but tessel's own");
        assert!(args.iter().any(|a| a == "--exclude-dynamic-system-prompt-sections"));
        assert_eq!(value_of(&args, "--autocompact"), Some("300000"));
        assert_eq!(value_of(&args, "--effort"), None, "a builder thinks as much as its model does");
        let denied: Vec<&str> = value_of(&args, "--disallowedTools").unwrap().split(',').collect();
        for t in ["NotebookEdit", "EnterWorktree", "Workflow"] {
            assert!(denied.contains(&t), "{t} is denied to a build worker");
        }
        for t in ["WebSearch", "WebFetch", "Task", "Agent"] {
            assert!(!denied.contains(&t), "a builder looks things up and hands parts on: {t}");
        }
        assert!(!denied.contains(&"Bash") && !denied.contains(&"Edit") && !denied.iter().any(|d| d.starts_with("mcp__")));
        assert!(args.windows(2).any(|w| w == ["--allowedTools", "mcp__tessel"]), "tessel's tools stay");
        assert!(!ClaudeBackend::first_lines(&SpawnOpts { lean: Some(build.clone()), ..chat_opts() }).is_empty(), "tessel's server is still added");

        let settings = settings_of(&args);
        assert_eq!(settings["permissions"]["defaultMode"], "auto", "the person's permissions carry over, or every tool would stop to ask");
        assert_eq!(settings["env"]["ANTHROPIC_BASE_URL"], "https://gw");
        assert!(settings["env"].get("CLAUDE_CODE_PLUGIN_DIRS").is_none());
        assert_eq!(settings["env"]["BASH_MAX_OUTPUT_LENGTH"], "12000");
        assert_eq!(settings["env"]["CLAUDE_CODE_DISABLE_AUTO_MEMORY"], "1");
        assert!(settings["hooks"]["PreToolUse"][0]["hooks"][0]["command"].as_str().unwrap().ends_with("' too-much") && settings["hooks"].as_object().unwrap().len() == 1, "only tessel's own: {}", settings["hooks"]);
        assert!(settings_of(&ClaudeBackend::args_with(&SpawnOpts { env: vec![], ..chat_opts() }, &user)).get("hooks").is_none(), "a chat runs what it likes");
        assert!(settings.get("enabledPlugins").is_none() && settings.get("statusLine").is_none());
        assert_eq!(settings["attribution"], serde_json::json!({"commit": "", "pr": ""}));

        let note = value_of(&args, "--append-system-prompt").unwrap();
        assert!(note.starts_with(super::super::lean::NOTE) && note.contains("at most 3 short lines"));
        assert!(!note.contains("```mermaid"), "nobody reads its replies, so it isn't told how they're drawn");
        assert!(note.contains(wire::TASK_NOTE) && note.contains(wire::NO_COMMENTS_NOTE) && note.contains("tessel_surface"), "the notes it had stay");

        let chosen = ClaudeBackend::args_with(&SpawnOpts { lean: Some(build), effort: Some("high".into()), ..chat_opts() }, &user);
        assert_eq!(value_of(&chosen, "--effort"), Some("high"), "an effort set on the session wins");

        assert!(settings_of(&args).get("claudeMdExcludes").is_none(), "a builder keeps the person's rules where its project is under them");
        let talks = tessel_proto::LeanSetup { web: true, subagents: true, talks: true, ..Default::default() };
        let light = ClaudeBackend::args_with(&SpawnOpts { lean: Some(talks), ..chat_opts() }, &user);
        let left_out = settings_of(&light)["claudeMdExcludes"].as_array().unwrap().iter().filter_map(|v| v.as_str()).map(str::to_owned).collect::<Vec<_>>();
        assert!(left_out.len() >= 2 && left_out.iter().all(|p| p.starts_with('/') && p.ends_with("/CLAUDE.md")), "{left_out:?}");
        assert!(light.iter().any(|a| a == "--strict-mcp-config") && light.iter().any(|a| a.starts_with(wire::HOST_NOTE)), "a clean start, for somebody who answers");
        let plan = ClaudeBackend::args_with(&SpawnOpts { lean: tessel_proto::DaemonSettings::default().lean_for("plan"), ..chat_opts() }, &user);
        let denied: Vec<&str> = value_of(&plan, "--disallowedTools").unwrap().split(',').collect();
        assert!(!denied.contains(&"WebFetch") && !denied.contains(&"Task"), "a planner researches");
        assert!(!plan.iter().any(|a| a == "--effort"), "planning thinks as it did");
        assert_eq!(settings_of(&plan)["effortLevel"], "high");
    }

    #[test]
    fn a_lean_job_thinks_less_and_answers_tersely() {
        let backend = ClaudeBackend { program: "claude".into(), env: None, extra_args: vec![] };
        let job = crate::backend::Job::review("p".into(), "/tmp".into(), "sonnet");
        let plain = backend.job_args(&job);
        assert!(!plain.iter().any(|a| a == "--effort"));
        assert!(!value_of(&plain, "--system-prompt").unwrap().contains("Work silently"));
        let lean = backend.job_args(&crate::backend::Job { lean: tessel_proto::DaemonSettings::default().lean_for("test"), ..job.clone() });
        assert_eq!(value_of(&lean, "--effort"), Some("medium"));
        assert_eq!((value_of(&plain, "--tools"), value_of(&lean, "--tools")), (Some("Read,Grep,Glob"), Some("Read,Grep,Glob,WebSearch,WebFetch")), "a tester can look things up");
        assert!(value_of(&lean, "--system-prompt").unwrap().ends_with(super::super::lean::JOB_NOTE));
        let review = backend.job_args(&crate::backend::Job { lean: tessel_proto::DaemonSettings::default().lean_for("review"), ..job });
        assert!(!review.iter().any(|a| a == "--effort"), "the final review thinks as it did");
        assert_eq!(value_of(&review, "--tools"), Some("Read,Grep,Glob"));
        let off = tessel_proto::DaemonSettings { lean: false, ..Default::default() };
        assert!(off.lean_for("build").is_none(), "lean can be turned off");
    }

    #[test]
    fn a_job_can_carry_on_from_what_another_one_was_told() {
        let backend = ClaudeBackend { program: "claude".into(), env: None, extra_args: vec![] };
        let job = crate::backend::Job::review("p".into(), "/tmp".into(), "sonnet");
        let alone = backend.job_args(&job);
        assert!(!alone.iter().any(|a| a == "--resume" || a == "--fork-session"));
        let after = backend.job_args(&crate::backend::Job { after: Some(crate::backend::Heard { session: "abc".into(), cost_usd: 0.2 }), ..job });
        assert!(after.windows(3).any(|w| w == ["--resume", "abc", "--fork-session"]));
        assert_eq!(after.iter().filter(|a| !["--resume", "abc", "--fork-session"].contains(&a.as_str())).cloned().collect::<Vec<_>>(), alone, "anything else that differs would read it all again");
        let cost = |all: f64| own_cost(&serde_json::json!({"total_cost_usd": all}), 0.2);
        assert!((cost(0.25) - 0.05).abs() < 1e-9 && (cost(0.05) - 0.05).abs() < 1e-9, "what it carried on from is only counted once");
    }

    #[test]
    fn a_job_s_tokens_are_read_from_its_answer() {
        let v = serde_json::json!({"result": "ok", "usage": {"input_tokens": 3, "output_tokens": 40, "cache_read_input_tokens": 9000, "cache_creation_input_tokens": 1200}});
        assert_eq!(usage_of(&v), tessel_proto::TurnUsage { input: 3, output: 40, cache_read: 9000, cache_write: 1200 });
        assert!(usage_of(&serde_json::json!({"result": "ok"})).is_zero());
    }

    #[test]
    fn first_spawn_names_the_session_and_later_ones_resume_it() {
        let mut opts = SpawnOpts { cwd: "/tmp".into(), agent_session_id: "abc".into(), resume: false, fork: false, resume_at: None, model: None, permission_mode: None, effort: None, fast: false, no_comments: false, visual: false, add_dirs: vec![], raw_log: None, tools: None, env: vec![], sandbox: None, lean: None };
        let args = ClaudeBackend::args(&opts);
        assert!(args.windows(2).any(|w| w == ["--session-id", "abc"]));
        assert!(!args.iter().any(|a| a == "--resume"));
        assert!(args.windows(2).any(|w| w == ["--permission-prompt-tool", "stdio"]));

        opts.resume = true;
        opts.model = Some("haiku".into());
        opts.permission_mode = Some("plan".into());
        opts.add_dirs = vec!["/work/other".into(), "/work/third".into()];
        let args = ClaudeBackend::args(&opts);
        assert!(args.windows(2).any(|w| w == ["--resume", "abc"]));
        assert!(args.windows(2).any(|w| w == ["--system-prompt-snapshot", "off"]), "picked up again, it follows what it is told now and not on its first day");
        assert!(!args.iter().any(|a| a == "--session-id"));
        assert!(!args.iter().any(|a| a == "--fork-session"), "a resume carries on the same conversation");
        let forked = ClaudeBackend::args(&SpawnOpts { fork: true, ..opts.clone() });
        assert!(forked.windows(3).any(|w| w == ["--resume", "abc", "--fork-session"]), "a fork starts from it under a new id");
        let cut = ClaudeBackend::args(&SpawnOpts { fork: true, resume_at: Some("u1".into()), ..opts.clone() });
        assert!(cut.windows(2).any(|w| w == ["--resume-session-at", "u1"]), "a fork from before a message stops there");
        assert!(args.windows(2).any(|w| w == ["--model", "haiku"]));
        assert!(args.windows(2).any(|w| w == ["--permission-mode", "plan"]));
        assert!(args.windows(2).any(|w| w == ["--add-dir", "/work/other"]) && args.windows(2).any(|w| w == ["--add-dir", "/work/third"]));
        assert!(args.windows(2).any(|w| w == ["--thinking-display", "summarized"]), "or thinking arrives empty");
        assert!(args.windows(2).any(|w| w[0] == "--append-system-prompt" && w[1].contains("```mermaid") && w[1].contains("$$")), "or the agent never learns it may draw");
    }
}
