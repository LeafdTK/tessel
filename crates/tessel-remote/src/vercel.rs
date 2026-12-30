//! a dev box in a vercel sandbox: a firecracker vm that vercel keeps, named,
//! snapshotted when it stops and resumed from the snapshot when it's next
//! wanted. it has no ssh and no udp, so it's set up through vercel's api and
//! reached with websockets through its https route (see `ws`).
//!
//! it runs only while it's wanted: the window showing it keeps pushing its
//! timeout out a little at a time, and once nothing does it stops by itself
//! (and its disk is kept). showing it again resumes it.
//!
//! the api token is the person's, kept in the keychain (`tesselctl secret
//! vercel`); the team and project are in `~/.tessel/vercel.json`.

use crate::hosts::{Host, Transport};
use crate::setup::{Options, Said};
use anyhow::{Context, bail};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// how long a sandbox runs without being asked again, and how often it's asked.
const LEASE: Duration = Duration::from_secs(10 * 60);
const RENEW: Duration = Duration::from_secs(4 * 60);

const API_LIMIT_S: u64 = 60;

pub const GATES: [u16; 4] = [7734, 7735, 7736, 7737];

pub const ROUTES: &str = "app-routes.json";

/// a sandbox the host lives in.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Sandbox {
    /// its name in the project.
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default = "two")]
    pub vcpus: u32,
    /// its own `PATH` (where its runtimes are), learned at setup: tessel's folders go in front.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// its disk is kept when it stops (vercel snapshots it, and restores it
    /// when it wakes). off: it starts fresh from the image every time.
    #[serde(default = "yes")]
    pub persistent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
}

fn based(mut body: Value, image: Option<&str>) -> Value {
    match image {
        Some(i) => body["image"] = json!(i),
        None => body["runtime"] = json!("node24"),
    }
    body
}

pub const SNAPSHOTS_KEPT: usize = 2;

fn thrifty(mut body: Value) -> Value {
    if body["persistent"] == json!(true) {
        body["keepLastSnapshots"] = json!({"count": SNAPSHOTS_KEPT});
    }
    body
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub id: String,
    pub bytes: u64,
    pub created_ms: u64,
}

pub fn older(mut all: Vec<Snapshot>, current: &str, keep: usize) -> Vec<Snapshot> {
    all.sort_by_key(|s| std::cmp::Reverse(s.created_ms));
    all.into_iter().skip(keep.max(1)).filter(|s| s.id != current).collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Spent {
    pub hours: f64,
    pub cpu_hours: f64,
    pub vcpus: u32,
}

impl Spent {
    pub fn usd(&self) -> f64 {
        self.hours * f64::from(self.vcpus) * 2.0 * MEMORY_GB_HOUR + self.cpu_hours * CPU_HOUR
    }
}

const MEMORY_GB_HOUR: f64 = 0.0212;
const CPU_HOUR: f64 = 0.128;

fn two() -> u32 {
    2
}

fn yes() -> bool {
    true
}

/// the sizes vercel has: CPUs, with 2 GB of memory each.
pub const SIZES: [u32; 6] = [1, 2, 4, 8, 16, 32];

/// the account: the token, and where sandboxes go.
pub struct Account {
    token: String,
    team: String,
    project: String,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
pub struct Saved {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub me: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub always_on: bool,
}

impl Saved {
    pub fn load(home: &Path) -> Saved {
        std::fs::read(config(home)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
}

pub fn token_file(home: &Path) -> PathBuf {
    home.join("secrets").join("vercel")
}

/// `~/.tessel/vercel.json`: the team and project sandboxes are made in.
pub fn config(home: &Path) -> PathBuf {
    home.join("vercel.json")
}

/// the token: `$VERCEL_TOKEN`, else the keychain's.
pub fn token() -> Option<String> {
    if let Ok(t) = std::env::var("VERCEL_TOKEN")
        && !t.trim().is_empty()
    {
        return Some(t.trim().to_owned());
    }
    let home = std::env::var_os("TESSEL_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".tessel")));
    if let Some(t) = home.and_then(|h| std::fs::read_to_string(token_file(&h)).ok()).map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()) {
        return Some(t);
    }
    let out = std::process::Command::new("security").args(["find-generic-password", "-s", "tessel", "-a", "vercel", "-w"]).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned()).filter(|t| !t.is_empty())
}

/// keep the token in the keychain (what Settings › Hosts does with one pasted in).
pub fn save_token(token: &str) -> anyhow::Result<()> {
    let ok = std::process::Command::new("security")
        .args(["add-generic-password", "-U", "-s", "tessel", "-a", "vercel", "-l", "tessel: vercel key", "-w", token.trim()])
        .status()?
        .success();
    anyhow::ensure!(ok, "the keychain said no");
    Ok(())
}

const HEADERS_DIR: &str = "tessel-vercel-";

struct Headers(PathBuf);

impl Headers {
    fn write(token: &str, extra: &[(&str, &str)]) -> std::io::Result<Headers> {
        static SWEPT: std::sync::Once = std::sync::Once::new();
        SWEPT.call_once(|| sweep(&std::env::temp_dir(), Duration::from_secs(3600)));
        let dir = std::env::temp_dir().join(format!("{HEADERS_DIR}{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let made = Headers(dir.join(format!("{:x}.cfg", rand_u64())));
        let mut f = std::fs::OpenOptions::new().create(true).write(true).truncate(true).mode(0o600).open(&made.0)?;
        writeln!(f, "header = \"Authorization: Bearer {token}\"")?;
        for (k, v) in extra {
            writeln!(f, "header = \"{k}: {v}\"")?;
        }
        Ok(made)
    }
}

impl Drop for Headers {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn sweep(tmp: &Path, idle: Duration) {
    for e in std::fs::read_dir(tmp).into_iter().flatten().flatten() {
        let name = e.file_name();
        let ours = name.to_str().and_then(|n| n.strip_prefix(HEADERS_DIR)).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        let old = e.metadata().ok().filter(|m| m.is_dir()).and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok()).is_some_and(|age| age >= idle);
        if ours && old {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

impl Account {
    pub fn load(home: &Path, sandbox: &Sandbox) -> anyhow::Result<Account> {
        let token = token().context("no vercel token: `tesselctl secret vercel`, or paste one in Settings › Hosts")?;
        let saved = Saved::load(home);
        let team = sandbox.team.clone().or(saved.team).or_else(|| std::env::var("VERCEL_TEAM_ID").ok()).context("which vercel team? (team in ~/.tessel/vercel.json)")?;
        let project = sandbox.project.clone().or(saved.project).or_else(|| std::env::var("VERCEL_PROJECT_ID").ok()).context("which vercel project? (project in ~/.tessel/vercel.json)")?;
        Ok(Account { token, team, project })
    }

    /// one call to the api: the token goes to curl in a file only its owner reads, never in an argument.
    async fn call(&self, method: &str, path: &str, body: Option<Vec<u8>>, content_type: &str, extra: &[(&str, &str)], limit: u64) -> anyhow::Result<(u16, Vec<u8>)> {
        let cfg = Headers::write(&self.token, extra)?;
        let sep = if path.contains('?') { '&' } else { '?' };
        let url = format!("https://api.vercel.com{path}{sep}teamId={}", self.team);
        let mut cmd = tokio::process::Command::new("curl");
        cmd.args(["-sS", "-m", &limit.to_string(), "-K"]).arg(&cfg.0).args(["-X", method, "-w", "\n%{http_code}", "-H", &format!("Content-Type: {content_type}")]);
        if body.is_some() {
            cmd.args(["--data-binary", "@-"]);
        }
        cmd.arg(&url).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).kill_on_drop(true);
        let mut child = cmd.spawn().context("running curl")?;
        let mut stdin = child.stdin.take().context("curl's stdin")?;
        let feed = tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            if let Some(b) = body {
                let _ = stdin.write_all(&b).await;
            }
            let _ = stdin.shutdown().await;
        });
        let out = child.wait_with_output().await;
        drop(cfg);
        feed.abort();
        let out = out?;
        anyhow::ensure!(out.status.success(), "reaching vercel: {}", String::from_utf8_lossy(&out.stderr).trim());
        let mut text = out.stdout;
        let at = text.iter().rposition(|b| *b == b'\n').unwrap_or(0);
        let code = String::from_utf8_lossy(&text[at..]).trim().parse::<u16>().unwrap_or(0);
        text.truncate(at);
        Ok((code, text))
    }

    async fn api(&self, method: &str, path: &str, body: Option<Value>) -> anyhow::Result<Value> {
        patient(MOST_PATIENCE, || self.api_once(method, path, body.clone())).await
    }

    async fn api_once(&self, method: &str, path: &str, body: Option<Value>) -> anyhow::Result<Value> {
        let body = body.map(|b| serde_json::to_vec(&b)).transpose()?.or_else(|| (method == "POST").then(|| b"{}".to_vec()));
        let (code, text) = match self.call(method, path, body.clone(), "application/json", &[], API_LIMIT_S).await {
            Ok(r) => r,
            Err(_) => self.call(method, path, body, "application/json", &[], API_LIMIT_S).await?,
        };
        let v: Value = serde_json::from_slice(&text).unwrap_or(Value::Null);
        if code >= 400 || code == 0 {
            let why = v["error"]["message"].as_str().or(v["message"].as_str()).map(str::to_owned).unwrap_or_else(|| String::from_utf8_lossy(&text).chars().take(300).collect());
            bail!(ApiError { code, why });
        }
        Ok(v)
    }
}

const MOST_PATIENCE: Duration = Duration::from_secs(150);

async fn patient<T, F: Future<Output = anyhow::Result<T>>>(most: Duration, mut ask: impl FnMut() -> F) -> anyhow::Result<T> {
    let since = std::time::Instant::now();
    for turn in 0.. {
        let e = match ask().await {
            Ok(v) => return Ok(v),
            Err(e) => e,
        };
        let Some(full) = e.downcast_ref::<ApiError>().filter(|a| a.code == 429) else { return Err(e) };
        let wait = pause(&full.why, turn, rand_u64());
        if since.elapsed() + wait > most {
            return Err(e);
        }
        tokio::time::sleep(wait).await;
    }
    unreachable!()
}

fn pause(why: &str, turn: u32, dice: u64) -> Duration {
    let said = why.split("wait about ").nth(1).and_then(|s| s.split(' ').next()?.parse::<u64>().ok()).unwrap_or(2);
    let base = (said.clamp(1, 20) * 1000).saturating_mul(1 << turn.min(4)).min(20_000);
    Duration::from_millis(base + dice % (base / 2 + 1))
}

#[derive(Debug)]
struct ApiError {
    code: u16,
    why: String,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "vercel said {}: {}", self.code, self.why)
    }
}

impl std::error::Error for ApiError {}

pub(crate) fn rand_u64() -> u64 {
    let mut b = [0u8; 8];
    let _ = ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b);
    u64::from_le_bytes(b)
}

/// a running session of a sandbox, as the api says.
#[derive(Clone, Debug, Default)]
pub struct Now {
    pub session: String,
    pub status: String,
    pub started_ms: u64,
    pub timeout_ms: u64,
}

#[derive(Clone, Debug)]
pub struct Session {
    pub id: String,
    /// it had stopped, and was started from its snapshot just now: nothing runs in it yet.
    pub resumed: bool,
    /// where its websocket service is reached (its route for `ws::PORT`).
    pub url: Option<String>,
    pub gates: BTreeMap<u16, String>,
    pub arch: String,
}

fn published() -> Vec<u16> {
    std::iter::once(crate::ws::PORT).chain(GATES).collect()
}

fn routes_of(v: &Value) -> BTreeMap<u16, String> {
    let route = |r: &Value| Some((u16::try_from(r["port"].as_u64()?).ok()?, r["url"].as_str()?.to_owned()));
    v["routes"].as_array().into_iter().flatten().filter_map(route).collect()
}

fn gates_of(v: &Value) -> BTreeMap<u16, String> {
    routes_of(v).into_iter().filter(|(p, _)| GATES.contains(p)).collect()
}

fn session_of(v: &Value) -> anyhow::Result<Session> {
    let id = v["session"]["id"].as_str().context("vercel didn't say which session")?.to_owned();
    let url = routes_of(v).remove(&crate::ws::PORT);
    let arch = v["sandbox"]["architecture"].as_str().or(v["session"]["architecture"].as_str()).unwrap_or("amd64").to_owned();
    Ok(Session { id, url, gates: gates_of(v), arch, resumed: v["resumed"].as_bool().unwrap_or(false) })
}

impl Account {
    /// the sandbox, running: resumed from its snapshot if it had stopped. none if there's no such sandbox.
    pub async fn wake(&self, sb: &Sandbox) -> anyhow::Result<Option<Session>> {
        match self.api("GET", &format!("/v2/sandboxes/{}?projectId={}&resume=true", sb.name, self.project), None).await {
            Ok(v) => session_of(&v).map(Some),
            Err(e) if e.downcast_ref::<ApiError>().is_some_and(|a| a.code == 404) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn team(&self) -> &str {
        &self.team
    }

    pub fn project(&self) -> &str {
        &self.project
    }

    pub async fn now(&self, name: &str) -> anyhow::Result<Option<Now>> {
        match self.api("GET", &format!("/v2/sandboxes/{name}?projectId={}", self.project), None).await {
            Ok(v) => Ok(Some(Now {
                session: v["session"]["id"].as_str().unwrap_or_default().to_owned(),
                status: v["sandbox"]["status"].as_str().or(v["session"]["status"].as_str()).unwrap_or_default().to_owned(),
                started_ms: v["session"]["startedAt"].as_u64().unwrap_or(0),
                timeout_ms: v["session"]["timeout"].as_u64().unwrap_or(0),
            })),
            Err(e) if e.downcast_ref::<ApiError>().is_some_and(|a| a.code == 404) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub async fn open_gates(&self, name: &str) -> anyhow::Result<BTreeMap<u16, String>> {
        let at = format!("/v2/sandboxes/{name}?projectId={}", self.project);
        let now = self.api("GET", &at, None).await?;
        let open = routes_of(&now);
        if GATES.iter().all(|g| open.contains_key(g)) {
            return Ok(gates_of(&now));
        }
        let ports: std::collections::BTreeSet<u16> = open.into_keys().chain(published()).collect();
        let made = gates_of(&self.api("PATCH", &at, Some(json!({ "ports": ports }))).await?);
        anyhow::ensure!(!made.is_empty(), "vercel gave {name} no public address");
        Ok(made)
    }

    pub async fn remove(&self, name: &str) -> anyhow::Result<()> {
        match self.api("DELETE", &format!("/v2/sandboxes/{name}?projectId={}&deleteOrphanSnapshots=true", self.project), None).await {
            Ok(_) => Ok(()),
            Err(e) if e.downcast_ref::<ApiError>().is_some_and(|a| a.code == 404) => Ok(()),
            Err(e) => Err(e),
        }
    }

    pub async fn named(&self, prefix: &str) -> anyhow::Result<Vec<String>> {
        let (mut out, mut cursor) = (Vec::new(), String::new());
        for _ in 0..10 {
            let v = self.api("GET", &format!("/v2/sandboxes?project={}&namePrefix={prefix}&sortBy=name&limit=50{cursor}", self.project), None).await?;
            out.extend(v["sandboxes"].as_array().into_iter().flatten().filter_map(|s| s["name"].as_str().map(str::to_owned)));
            match v["pagination"]["next"].as_str().filter(|n| !n.is_empty()) {
                Some(n) => cursor = format!("&cursor={n}"),
                None => break,
            }
        }
        Ok(out)
    }

    pub async fn snapshots(&self, name: &str) -> anyhow::Result<Vec<Snapshot>> {
        let (mut out, mut cursor) = (Vec::new(), String::new());
        for _ in 0..40 {
            let v = self.api("GET", &format!("/v2/sandboxes/snapshots?project={}&name={name}&limit=50{cursor}", self.project), None).await?;
            for s in v["snapshots"].as_array().into_iter().flatten().filter(|s| s["status"] == "created") {
                out.push(Snapshot { id: s["id"].as_str().unwrap_or_default().to_owned(), bytes: s["sizeBytes"].as_u64().unwrap_or(0), created_ms: s["createdAt"].as_u64().unwrap_or(0) });
            }
            match v["pagination"]["next"].as_str().filter(|n| !n.is_empty()) {
                Some(n) => cursor = format!("&cursor={n}"),
                None => break,
            }
        }
        Ok(out)
    }

    pub async fn keep_only(&self, name: &str, keep: usize) -> anyhow::Result<(usize, u64)> {
        let current = self.snapshot_of(name).await?;
        let old = older(self.snapshots(name).await?, &current, keep);
        let mut gone = (0, 0);
        for s in old {
            self.api("DELETE", &format!("/v2/sandboxes/snapshots/{}", s.id), None).await?;
            gone = (gone.0 + 1, gone.1 + s.bytes);
        }
        self.api("PATCH", &format!("/v2/sandboxes/{name}?projectId={}", self.project), Some(json!({"keepLastSnapshots": {"count": keep.clamp(1, 10)}}))).await?;
        Ok(gone)
    }

    pub async fn spent(&self, name: &str) -> anyhow::Result<Spent> {
        let at = format!("/v2/sandboxes/{name}?projectId={}", self.project);
        let mut v = self.api("GET", &at, None).await?;
        if v["sandbox"]["status"] == "running"
            && let Some(id) = v["session"]["id"].as_str()
        {
            self.stop(id).await?;
        }
        for _ in 0..30 {
            if v["sandbox"]["status"] == "stopped" {
                break;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
            v = self.api("GET", &at, None).await?;
        }
        let hours = |k: &str| v["sandbox"][k].as_f64().unwrap_or(0.0) / 3_600_000.0;
        Ok(Spent { hours: hours("totalDurationMs"), cpu_hours: hours("totalActiveCpuDurationMs"), vcpus: v["sandbox"]["vcpus"].as_u64().unwrap_or(0) as u32 })
    }

    pub async fn snapshot_of(&self, name: &str) -> anyhow::Result<String> {
        let v = self.api("GET", &format!("/v2/sandboxes/{name}?projectId={}", self.project), None).await?;
        v["sandbox"]["currentSnapshotId"].as_str().map(str::to_owned).with_context(|| format!("{name} has no snapshot yet (stop it once so vercel takes one)"))
    }

    pub async fn create_from(&self, name: &str, vcpus: u32, snapshot: &str) -> anyhow::Result<Session> {
        self.fork(name, vcpus, snapshot, false, LEASE).await
    }

    pub async fn lend(&self, name: &str, vcpus: u32, snapshot: &str, most: Duration) -> anyhow::Result<Session> {
        self.fork(name, vcpus, snapshot, false, most).await
    }

    pub async fn image_from(&self, name: &str, vcpus: u32, snapshot: &str, timeout: Duration) -> anyhow::Result<Session> {
        self.fork(name, vcpus, snapshot, true, timeout).await
    }

    async fn fork(&self, name: &str, vcpus: u32, snapshot: &str, persistent: bool, timeout: Duration) -> anyhow::Result<Session> {
        let v = self
            .api(
                "POST",
                "/v2/sandboxes",
                Some(thrifty(json!({
                    "name": name,
                    "projectId": self.project,
                    "ports": published(),
                    "timeout": timeout.as_millis() as u64,
                    "runtime": "node24",
                    "resources": {"vcpus": vcpus, "memory": vcpus * 2048},
                    "persistent": persistent,
                    "source": {"type": "snapshot", "snapshotId": snapshot},
                }))),
            )
            .await?;
        session_of(&v)
    }

    pub async fn create_for(&self, sb: &Sandbox, timeout: Duration) -> anyhow::Result<Session> {
        let v = self
            .api(
                "POST",
                "/v2/sandboxes",
                Some(based(
                    json!({
                        "name": sb.name,
                        "projectId": self.project,
                        "timeout": timeout.as_millis() as u64,
                        "resources": {"vcpus": sb.vcpus, "memory": sb.vcpus * 2048},
                        "persistent": sb.persistent,
                    }),
                    sb.image.as_deref(),
                )),
            )
            .await?;
        session_of(&v)
    }

    /// a new sandbox, its websocket port open to the world (behind the token).
    pub async fn create(&self, sb: &Sandbox) -> anyhow::Result<Session> {
        let body = |timeout: u64| {
            based(
                json!({
                    "name": sb.name,
                    "projectId": self.project,
                    "ports": published(),
                    "timeout": timeout,
                    "resources": {"vcpus": sb.vcpus, "memory": sb.vcpus * 2048},
                    "persistent": sb.persistent,
                }),
                sb.image.as_deref(),
            )
        };
        let v = self.api("POST", "/v2/sandboxes", Some(thrifty(body(LEASE.as_millis() as u64)))).await?;
        session_of(&v)
    }

    /// run `command` there and wait for it: its exit code and what it printed.
    pub async fn run(&self, session: &str, command: &str, args: &[&str], env: &[(&str, &str)]) -> anyhow::Result<(i64, String)> {
        let env: serde_json::Map<String, Value> = env.iter().map(|(k, v)| ((*k).to_owned(), Value::String((*v).to_owned()))).collect();
        let body = json!({"command": command, "args": args, "env": env, "wait": true, "logs": true});
        let (code, text) = self.call("POST", &format!("/v2/sandboxes/sessions/{session}/cmd"), Some(serde_json::to_vec(&body)?), "application/json", &[], 900).await?;
        anyhow::ensure!(code < 400, "vercel said {code}: {}", String::from_utf8_lossy(&text).chars().take(300).collect::<String>());
        let (mut out, mut exit) = (String::new(), None);
        for line in text.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
            let Ok(v) = serde_json::from_slice::<Value>(line) else { continue };
            if let Some(d) = v["data"].as_str() {
                out.push_str(d);
            }
            if let Some(c) = v["command"]["exitCode"].as_i64() {
                exit = Some(c);
            }
        }
        Ok((exit.unwrap_or(-1), out))
    }

    /// start `command` there and leave it running.
    pub async fn start(&self, session: &str, command: &str, args: &[&str], env: &[(&str, &str)]) -> anyhow::Result<()> {
        let env: serde_json::Map<String, Value> = env.iter().map(|(k, v)| ((*k).to_owned(), Value::String((*v).to_owned()))).collect();
        self.api("POST", &format!("/v2/sandboxes/sessions/{session}/cmd"), Some(json!({"command": command, "args": args, "env": env}))).await?;
        Ok(())
    }

    /// files into `dir` there, from a gzipped tarball, saying how far it's got.
    /// vercel sometimes stops reading an upload part way and never says so:
    /// one that makes no progress for a while is given up on and tried again.
    pub async fn upload(&self, session: &str, dir: &str, tgz: Vec<u8>, say: &mut (dyn FnMut(Said) + Send)) -> anyhow::Result<()> {
        const TRIES: u32 = 3;
        let mut last = None;
        for attempt in 1..=TRIES {
            match self.upload_once(session, dir, &tgz, say).await {
                Ok(()) => return Ok(()),
                Err(e) => {
                    if attempt < TRIES {
                        say(Said::Note(format!("it stalled; trying again ({} of {TRIES})", attempt + 1)));
                    }
                    last = Some(e);
                }
            }
        }
        Err(last.unwrap_or_else(|| anyhow::anyhow!("copying files failed")))
    }

    async fn upload_once(&self, session: &str, dir: &str, tgz: &[u8], say: &mut (dyn FnMut(Said) + Send)) -> anyhow::Result<()> {
        use tokio::io::AsyncWriteExt;
        let cfg = Headers::write(&self.token, &[("x-cwd", dir)])?;
        let url = format!("https://api.vercel.com/v2/sandboxes/sessions/{session}/fs/write?teamId={}", self.team);
        let mut cmd = tokio::process::Command::new("curl");
        // slower than a byte a second for 20 seconds is stuck, not slow.
        cmd.args(["-sS", "-m", "600", "--speed-limit", "1", "--speed-time", "20", "-K"])
            .arg(&cfg.0)
            .args(["-X", "POST", "-w", "\n%{http_code}", "-H", "Content-Type: application/gzip", "--data-binary", "@-"])
            .arg(&url)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn().context("running curl")?;
        let mut stdin = child.stdin.take().context("curl's stdin")?;
        let total = tgz.len() as u64;
        say(Said::Progress(0, total));
        // fed in pieces, so what's gone is known as it goes.
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<u64>();
        let body = tgz.to_vec();
        let feed = tokio::spawn(async move {
            let mut sent = 0u64;
            for piece in body.chunks(64 * 1024) {
                if stdin.write_all(piece).await.is_err() {
                    break;
                }
                sent += piece.len() as u64;
                let _ = tx.send(sent);
            }
            let _ = stdin.shutdown().await;
        });
        let mut wait = Box::pin(child.wait_with_output());
        let mut shown = 0u64;
        let out = loop {
            tokio::select! {
                out = &mut wait => break out,
                Some(sent) = rx.recv() => {
                    // a step a percent or so, not one a piece.
                    if sent == total || sent - shown >= total / 100 {
                        shown = sent;
                        say(Said::Progress(sent, total));
                    }
                }
            }
        };
        drop(cfg);
        feed.abort();
        let out = out?;
        anyhow::ensure!(out.status.success(), "copying files: {}", String::from_utf8_lossy(&out.stderr).trim());
        let mut text = out.stdout;
        let at = text.iter().rposition(|b| *b == b'\n').unwrap_or(0);
        let code = String::from_utf8_lossy(&text[at..]).trim().parse::<u16>().unwrap_or(0);
        text.truncate(at);
        anyhow::ensure!((1..400).contains(&code), "copying files: vercel said {code}: {}", String::from_utf8_lossy(&text).chars().take(300).collect::<String>());
        say(Said::Progress(total, total));
        Ok(())
    }

    /// a little longer.
    pub async fn extend(&self, session: &str, by: Duration) -> anyhow::Result<()> {
        self.api("POST", &format!("/v2/sandboxes/sessions/{session}/extend-timeout"), Some(json!({"duration": by.as_millis() as u64}))).await?;
        Ok(())
    }

    /// stop it now: its disk is snapshotted, for next time.
    pub async fn stop(&self, session: &str) -> anyhow::Result<()> {
        self.api("POST", &format!("/v2/sandboxes/sessions/{session}/stop"), Some(json!({}))).await?;
        Ok(())
    }
}

/// the token this mac shows a sandbox host, kept beside its keys.
fn token_path(home: &Path, id: &str) -> PathBuf {
    crate::identity::dir(home).join(format!("{id}.token"))
}

fn read_token(home: &Path, id: &str) -> anyhow::Result<String> {
    Ok(std::fs::read_to_string(token_path(home, id)).context("this mac has no token for it (set it up again)")?.trim().to_owned())
}

/// the sandbox user's home there.
pub const THERE: &str = "/home/vercel-sandbox";

pub const FRESH_IDENTITY: &str = "rm -f \"$HOME/.tessel/remote/host.iroh\" \"$HOME/.tessel/remote/client.iroh\" \"$HOME/.tessel/remote/authorized\" \"$HOME/.tessel/remote/ws-token\" \"$HOME/.tessel/remote/keep.pid\"";

pub const STOP_KEEP: &str = "f=\"$TESSEL_HOME/remote/keep.pid\"; [ -f \"$f\" ] && kill \"$(cat \"$f\")\" 2>/dev/null; rm -f \"$f\"";

pub fn service_env(home: &str, path: Option<&str>) -> Vec<(String, String)> {
    let theirs = path.unwrap_or("/vercel/runtimes/node24/bin:/usr/local/bin:/usr/bin:/bin:/usr/local/sbin:/usr/sbin");
    vec![
        ("TESSEL_HOME".into(), format!("{home}/.tessel")),
        ("PATH".into(), format!("{home}/.tessel/bin:{home}/.local/bin:{theirs}")),
        ("SHELL".into(), "/bin/bash".into()),
    ]
}

async fn start_service(acct: &Account, session: &str, home: &str, path: Option<&str>, net: &crate::net::Net) -> anyhow::Result<()> {
    let mut env = service_env(home, path);
    env.push(net.to_env());
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    acct.start(session, &format!("{home}/.tessel/bin/tesselctl"), &["remote", "keep", "--port", &crate::ws::PORT.to_string()], &env).await
}

/// stops pushing a sandbox's timeout out once nothing holds it.
pub struct Lease(tokio::task::AbortHandle);

impl Drop for Lease {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// the host's sandbox, running and reachable, as fast as it can be: dialed
/// by key at once (a sandbox that's running answers straight away), while
/// it's woken through the api in case it isn't. once woken, its service is
/// started if this is a fresh session, and it's dialed again. websockets,
/// through its https route, if quic by key can't get through at all. it's
/// kept running for as long as the link is held.
pub async fn connect(home: &Path, host: &Host) -> anyhow::Result<crate::Link> {
    let sb = host.vercel.clone().context("it isn't a vercel sandbox")?;
    let acct = Arc::new(Account::load(home, &sb)?);
    let token = read_token(home, &host.id)?;
    let there = host.home.clone().unwrap_or_else(|| THERE.to_owned());
    let net = crate::net::Net::load(home);
    let by_key = net.via != crate::net::Via::Ws && host.iroh.is_some();
    let mut woken = {
        let (acct, sb) = (acct.clone(), sb.clone());
        tokio::spawn(async move { acct.wake(&sb).await })
    };
    let dial = |within: Duration| {
        let (home, id) = (home.to_owned(), host.iroh.clone());
        async move {
            match id {
                Some(id) => crate::p2p::Link::connect(&home, &id, within).await,
                None => bail!("it has no iroh id (set it up again)"),
            }
        }
    };
    // running already: it answers by key in well under a second, and the
    // wake only matters for keeping it running, which can catch up. stopped:
    // the wake says it resumed it, and waiting on the dial is no use.
    let first = async {
        if by_key { dial(Duration::from_secs(3)).await } else { bail!("websockets were asked for") }
    };
    tokio::pin!(first);
    // the dial, already over (and failed): it isn't waited on again.
    let mut dialled = false;
    let woke = tokio::select! {
        r = &mut first => match r {
            Ok(l) => {
                let lease = lease(async move { Ok(woken.await??.context("the sandbox went")?.id) }, acct.clone());
                return Ok(crate::Link::P2p(l, Some(lease)));
            }
            Err(_) => {
                dialled = true;
                woken.await
            }
        },
        w = &mut woken => w,
    };
    let session = woke??.with_context(|| format!("there's no sandbox {} in the project any more (set it up again)", sb.name))?;
    // it was running all along: the dial is the way in, once it lands.
    if !session.resumed
        && !dialled
        && let Ok(l) = first.await
    {
        let id = session.id.clone();
        return Ok(crate::Link::P2p(l, Some(lease(async move { Ok(id) }, acct))));
    }
    let url = session.url.clone().context("the sandbox has no route for tessel's port")?;
    // woken just now (or its service had stopped): nothing listens yet.
    if session.resumed || crate::ws::Link::connect(&url, &token).await.is_err() {
        start_service(&acct, &session.id, &there, sb.path.as_deref(), &net).await?;
    }
    let id = session.id.clone();
    let lease = lease(async move { Ok(id) }, acct);
    let dialled = if by_key { dial(Duration::from_secs(12)).await } else { Err(anyhow::anyhow!("websockets were asked for")) };
    match dialled {
        Ok(l) => Ok(crate::Link::P2p(l, Some(lease))),
        Err(e) if net.via == crate::net::Via::Quic => Err(e.context("quic by key didn't get through (Settings › Hosts allows websockets too)")),
        Err(e) => {
            if by_key {
                eprintln!("tessel: quic by key didn't get through ({e:#}); using websockets");
            }
            let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
            loop {
                match crate::ws::Link::connect(&url, &token).await {
                    Ok(l) => break Ok(crate::Link::Ws(l.held_by_arc(lease))),
                    Err(e) if tokio::time::Instant::now() >= deadline => return Err(e.context("tessel's service there didn't come up")),
                    Err(_) => tokio::time::sleep(Duration::from_millis(500)).await,
                }
            }
        }
    }
}

async fn renew(acct: &Account, session: &str) -> anyhow::Result<()> {
    let v = acct.api("GET", &format!("/v2/sandboxes/sessions/{session}"), None).await?;
    let started = v["session"]["startedAt"].as_u64().unwrap_or(0);
    let timeout = v["session"]["timeout"].as_u64().unwrap_or(0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    if let Some(by) = lease_extension(now, started, timeout) {
        acct.extend(session, Duration::from_millis(by)).await?;
    }
    Ok(())
}

pub fn lease_extension(now_ms: u64, started_ms: u64, timeout_ms: u64) -> Option<u64> {
    let want = (now_ms.saturating_sub(started_ms) + LEASE.as_millis() as u64).min(24 * 3600 * 1000 - 60_000);
    (want > timeout_ms + 30_000).then(|| want - timeout_ms)
}

/// keep a sandbox running while this is held: its timeout pushed out now,
/// and again every few minutes. `session` says which, when it knows.
fn lease(session: impl std::future::Future<Output = anyhow::Result<String>> + Send + 'static, acct: Arc<Account>) -> Arc<Lease> {
    let task = tokio::spawn(async move {
        let id = match session.await {
            Ok(id) => id,
            Err(e) => {
                eprintln!("tessel: keeping the sandbox running: {e:#}");
                return;
            }
        };
        loop {
            if let Err(e) = renew(&acct, &id).await {
                eprintln!("tessel: keeping the sandbox running: {e:#}");
            }
            tokio::time::sleep(RENEW).await;
        }
    });
    Arc::new(Lease(task.abort_handle()))
}

/// what was gathered on the mac, brought into the host's sandbox (woken if it had stopped).
pub async fn bring(home: &Path, host: &Host, tgz: Vec<u8>, say: &mut (dyn FnMut(Said) + Send)) -> anyhow::Result<()> {
    let sb = host.vercel.clone().context("it isn't a vercel sandbox")?;
    let acct = Account::load(home, &sb)?;
    let session = acct.wake(&sb).await?.context("the sandbox isn't there any more")?;
    let there = host.home.clone().unwrap_or_else(|| THERE.to_owned());
    let (code, out) = acct.run(&session.id, "sh", &["-c", "rm -rf \"$HOME/.tessel/bring\" && mkdir -p \"$HOME/.tessel/bring\""], &[]).await?;
    anyhow::ensure!(code == 0, "bringing your claude: {out}");
    acct.upload(&session.id, &format!("{there}/.tessel/bring"), tgz, say).await?;
    let mut env = service_env(&there, sb.path.as_deref());
    env.push(crate::net::Net::load(home).to_env());
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let (code, out) = acct.run(&session.id, "sh", &["-c", crate::setup::BRING], &env).await?;
    anyhow::ensure!(code == 0, "bringing your claude: {out}");
    for line in out.lines().filter(|l| !l.trim().is_empty()) {
        say(Said::Note(line.trim().to_owned()));
    }
    Ok(())
}

/// tell a running sandbox's service the settings as they are now (its relay,
/// its lookup): it starts again with them. a stopped one gets them when it next starts.
pub async fn reconfigure(home: &Path, host: &Host) -> anyhow::Result<bool> {
    let sb = host.vercel.clone().context("it isn't a vercel sandbox")?;
    let acct = Account::load(home, &sb)?;
    let v = acct.api("GET", &format!("/v2/sandboxes/{}?projectId={}", sb.name, acct.project), None).await?;
    if v["sandbox"]["status"].as_str() != Some("running") {
        return Ok(false);
    }
    let id = v["session"]["id"].as_str().context("no session")?.to_owned();
    let there = host.home.clone().unwrap_or_else(|| THERE.to_owned());
    let _ = acct.run(&id, "sh", &["-c", "pkill -f '[t]esselctl remote serve-ws'; true"], &[]).await;
    start_service(&acct, &id, &there, sb.path.as_deref(), &crate::net::Net::load(home)).await?;
    Ok(true)
}

/// delete the host's sandbox from vercel: it, its sessions, and the disk it
/// kept (its snapshots no other sandbox uses). can't be undone. one that's
/// already gone is fine.
pub async fn delete(home: &Path, host: &Host) -> anyhow::Result<()> {
    let sb = host.vercel.clone().context("it isn't a vercel sandbox")?;
    let acct = Account::load(home, &sb)?;
    match acct.api("DELETE", &format!("/v2/sandboxes/{}?projectId={}&deleteOrphanSnapshots=true", sb.name, acct.project), None).await {
        Ok(_) => Ok(()),
        Err(e) if e.downcast_ref::<ApiError>().is_some_and(|a| a.code == 404) => Ok(()),
        Err(e) => Err(e),
    }
}

pub fn key_header(format: &str, secret: &str) -> String {
    use base64::Engine as _;
    let mut out = format.replace("{key}", secret);
    while let Some(start) = out.find("{basic:") {
        let Some(len) = out[start..].find('}') else { break };
        let user = out[start + 7..start + len].to_owned();
        let encoded = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{secret}"));
        out.replace_range(start..start + len + 1, &encoded);
    }
    out
}

pub fn key_policy(keys: &[(tessel_proto::keys::KeyInfo, String)]) -> Value {
    let mut limited: std::collections::BTreeMap<String, Vec<Value>> = Default::default();
    let mut open: std::collections::BTreeMap<String, Value> = Default::default();
    let mut refusal: std::collections::BTreeMap<String, Value> = Default::default();
    for (k, secret) in keys.iter().filter(|(_, s)| !s.is_empty()) {
        let headers = json!({k.header.to_ascii_lowercase(): key_header(&k.format, secret)});
        let transform = json!([{"headers": headers}]);
        let methods = (!k.methods.is_empty()).then(|| k.methods.iter().map(|m| m.to_ascii_uppercase()).collect::<Vec<_>>());
        if methods.is_none() && k.paths.is_empty() {
            for h in &k.hosts {
                open.entry(h.clone()).or_insert_with(|| json!({"transform": transform}));
            }
            continue;
        }
        let paths: Vec<Option<Value>> = if k.paths.is_empty() {
            vec![None]
        } else {
            k.paths.iter().map(|p| Some(match p.strip_suffix('*') {
                Some(prefix) => json!({"startsWith": prefix}),
                None => json!({"exact": p}),
            })).collect()
        };
        for path in paths {
            let mut m = serde_json::Map::new();
            if let Some(ms) = &methods {
                m.insert("method".into(), json!(ms));
            }
            if let Some(p) = path {
                m.insert("path".into(), p);
            }
            for h in &k.hosts {
                limited.entry(h.clone()).or_default().push(json!({"transform": transform, "match": Value::Object(m.clone())}));
                refusal.entry(h.clone()).or_insert_with(|| json!({"response": {"statusCode": 403, "contentType": "text/plain", "body": format!("tessel: the {} key isn't allowed to do that", k.name)}}));
            }
        }
    }
    let mut allow = serde_json::Map::new();
    let hosts: std::collections::BTreeSet<String> = limited.keys().chain(open.keys()).cloned().collect();
    for h in hosts {
        let mut rules = limited.remove(&h).unwrap_or_default();
        match open.remove(&h) {
            Some(rule) => rules.push(rule),
            None => rules.extend(refusal.remove(&h)),
        }
        allow.insert(h, Value::Array(rules));
    }
    if allow.is_empty() {
        return json!({"mode": "allow-all"});
    }
    allow.insert("*".into(), json!([]));
    json!({"allow": allow})
}

pub async fn share_keys(home: &Path, host: &Host, keys: &[(tessel_proto::keys::KeyInfo, String)]) -> anyhow::Result<()> {
    let sb = host.vercel.clone().context("it isn't a vercel sandbox")?;
    let acct = Account::load(home, &sb)?;
    let policy = key_policy(keys);
    acct.api("PATCH", &format!("/v2/sandboxes/{}?projectId={}", sb.name, acct.project), Some(json!({"networkPolicy": policy}))).await?;
    let v = acct.api("GET", &format!("/v2/sandboxes/{}?projectId={}", sb.name, acct.project), None).await?;
    if v["sandbox"]["status"].as_str() == Some("running")
        && let Some(id) = v["session"]["id"].as_str()
    {
        acct.api("POST", &format!("/v2/sandboxes/sessions/{id}/network-policy"), Some(policy)).await?;
    }
    Ok(())
}

pub const TAILNET_UP: &str = r#"#!/bin/sh
d="$HOME/.tessel/tailscale"
s="$d/tailscaled.sock"
[ -x "$d/tailscaled" ] && [ -s "$d/authkey" ] || exit 0
alive() { "$d/tailscale" --socket="$s" status --json >/dev/null 2>&1; }
running() { "$d/tailscale" --socket="$s" status --json 2>/dev/null | grep -q '"BackendState": *"Running"'; }
if ! running; then
  if [ -s "$d/tailscaled.pid" ]; then kill "$(cat "$d/tailscaled.pid")" 2>/dev/null; sleep 1; fi
  rm -f "$s"
  TS_ASSUME_NETWORK_UP_FOR_TEST=1 nohup "$d/tailscaled" --tun=userspace-networking --socks5-server=localhost:1055 --outbound-http-proxy-listen=localhost:1056 --state=mem: --socket="$s" >>"$d/tailscaled.log" 2>&1 &
  echo $! > "$d/tailscaled.pid"
  i=0
  while [ $i -lt 40 ] && ! alive; do sleep 0.5; i=$((i+1)); done
  "$d/tailscale" --socket="$s" up --authkey="$(cat "$d/authkey")" --accept-routes --hostname="$(cat "$d/name" 2>/dev/null || echo tessel-sandbox)" --timeout=60s
fi
"$d/tailscale" --socket="$s" ip -4
"#;

const TAILNET_INSTALL: &str = r#"set -e
umask 077
d="$HOME/.tessel/tailscale"
mkdir -p "$d" "$HOME/.tessel/bin" "$HOME/.tessel/support/.kube"
cd "$d"
if [ ! -x "$d/tailscaled" ]; then
  t=$(curl -fsSL 'https://pkgs.tailscale.com/stable/?mode=json' | grep -o "tailscale_[0-9.]*_${TS_ARCH}\.tgz" | head -1)
  [ -n "$t" ] || { echo "couldn't tell which tailscale is current"; exit 1; }
  curl -fsSL "https://pkgs.tailscale.com/stable/$t" | tar xz --strip-components=1
  chmod 755 "$d/tailscale" "$d/tailscaled"
fi
if [ ! -x "$HOME/.tessel/bin/kubectl" ]; then
  k=$(curl -fsSL https://dl.k8s.io/release/stable.txt)
  curl -fsSL -o "$HOME/.tessel/bin/kubectl" "https://dl.k8s.io/release/$k/bin/linux/${TS_ARCH}/kubectl"
  chmod 755 "$HOME/.tessel/bin/kubectl"
fi
printf %s "$TS_AUTHKEY" > "$d/authkey"
printf %s "$TS_NAME" > "$d/name"
printf %s "$UP" > "$d/up.sh"
chmod 700 "$d/up.sh"
if [ -n "$KUBE" ]; then printf %s "$KUBE" > "$HOME/.tessel/support/.kube/config"; fi
echo installed
"#;

pub async fn run_there(home: &Path, host: &Host, script: &str) -> anyhow::Result<(i64, String)> {
    let sb = host.vercel.clone().context("it isn't a vercel sandbox")?;
    let acct = Account::load(home, &sb)?;
    let session = acct.wake(&sb).await?.context("the sandbox isn't running: tesselctl host update it first")?;
    let env = service_env(host.home.as_deref().unwrap_or(THERE), sb.path.as_deref());
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    acct.run(&session.id, "sh", &["-c", script], &env).await
}

pub async fn always_on(home: &Path, host: &Host, on: bool, say: &mut (dyn FnMut(Said) + Send)) -> anyhow::Result<()> {
    let sb = host.vercel.clone().context("it isn't a vercel sandbox")?;
    let acct = Account::load(home, &sb)?;
    let session = match acct.wake(&sb).await? {
        Some(s) => s,
        None => bail!("there's no sandbox {} any more (set it up again)", sb.name),
    };
    let there = host.home.clone().unwrap_or_else(|| THERE.to_owned());
    let saved = Saved { team: Some(acct.team.clone()), project: Some(acct.project.clone()), me: Some(sb.name.clone()), always_on: on };
    let token = if on { acct.token.clone() } else { String::new() };
    let mut env = service_env(&there, sb.path.as_deref());
    env.push(("SAVED".into(), serde_json::to_string(&saved)?));
    env.push(("VTOKEN".into(), token));
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    say(Said::Step(if on { "Keeping it running without this Mac" } else { "Letting it stop when nothing uses it" }.into()));
    let script = "umask 077; mkdir -p \"$TESSEL_HOME/secrets\" && printf %s \"$SAVED\" > \"$TESSEL_HOME/vercel.json\" && if [ -n \"$VTOKEN\" ]; then printf %s \"$VTOKEN\" > \"$TESSEL_HOME/secrets/vercel\"; else rm -f \"$TESSEL_HOME/secrets/vercel\"; fi";
    let (code, out) = acct.run(&session.id, "sh", &["-c", script], &env).await?;
    anyhow::ensure!(code == 0, "writing its settings: {out}");
    say(Said::Step("Restarting its keeper".into()));
    let (code, out) = acct.run(&session.id, "sh", &["-c", &format!("{STOP_KEEP}; pkill -f '[t]esselctl remote serve-ws'; true")], &env).await?;
    anyhow::ensure!(code == 0, "stopping its keeper: {out}");
    start_service(&acct, &session.id, &there, sb.path.as_deref(), &crate::net::Net::load(home)).await?;
    if on {
        acct.extend(&session.id, Duration::from_secs(40 * 60)).await?;
    }
    Ok(())
}

pub async fn tailnet(home: &Path, host: &Host, authkey: &str, kubeconfig: Option<&str>, say: &mut (dyn FnMut(Said) + Send)) -> anyhow::Result<String> {
    let sb = host.vercel.clone().context("it isn't a vercel sandbox")?;
    let acct = Account::load(home, &sb)?;
    let session = acct.wake(&sb).await?.context("the sandbox isn't running: tesselctl host update it first")?;
    let arch = if session.arch == "arm64" { "arm64" } else { "amd64" };
    let name = format!("tessel-{}", sb.name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect::<String>());
    say(Said::Step("Installing tailscale and kubectl there".into()));
    let (code, out) = acct
        .run(&session.id, "sh", &["-c", TAILNET_INSTALL], &[("TS_ARCH", arch), ("TS_AUTHKEY", authkey), ("TS_NAME", name.as_str()), ("UP", TAILNET_UP), ("KUBE", kubeconfig.unwrap_or(""))])
        .await?;
    anyhow::ensure!(code == 0, "installing tailscale: {}", out.trim().lines().last().unwrap_or("it failed"));
    say(Said::Step("Joining your tailnet".into()));
    acct.start(&session.id, "sh", &["-c", "\"$HOME/.tessel/tailscale/up.sh\" >\"$HOME/.tessel/tailscale/up.log\" 2>&1"], &[]).await?;
    let mut ip = String::new();
    for _ in 0..30 {
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let (code, out) = acct.run(&session.id, "sh", &["-c", "\"$HOME/.tessel/tailscale/tailscale\" --socket=\"$HOME/.tessel/tailscale/tailscaled.sock\" ip -4 2>/dev/null"], &[]).await?;
        if code == 0 && out.trim().starts_with("100.") {
            ip = out.trim().to_owned();
            break;
        }
    }
    if ip.is_empty() {
        let (_, log) = acct.run(&session.id, "sh", &["-c", "tail -5 \"$HOME/.tessel/tailscale/up.log\" \"$HOME/.tessel/tailscale/tailscaled.log\" 2>/dev/null"], &[]).await?;
        anyhow::bail!("it didn't join the tailnet: {}", log.trim());
    }
    if kubeconfig.is_some() {
        say(Said::Step("Reaching the cluster through it".into()));
        let env = service_env(host.home.as_deref().unwrap_or(THERE), sb.path.as_deref());
        let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let (code, out) = acct.run(&session.id, "sh", &["-c", "KUBECONFIG=\"$HOME/.tessel/support/.kube/config\" kubectl get nodes --request-timeout=20s 2>&1 | head -4"], &env).await?;
        anyhow::ensure!(code == 0 && !out.contains("rror"), "joined the tailnet as {ip}, but the cluster didn't answer: {}", out.trim());
        return Ok(format!("{name} is on your tailnet as {ip}, and reaches the cluster:\n{}", out.trim()));
    }
    Ok(format!("{name} is on your tailnet as {ip}"))
}

pub async fn snapshots(home: &Path, host: &Host, keep: Option<usize>) -> anyhow::Result<String> {
    let sb = host.vercel.clone().context("it isn't a vercel sandbox")?;
    let acct = Account::load(home, &sb)?;
    let gb = |bytes: u64| bytes as f64 / 1e9;
    if let Some(keep) = keep {
        let (n, bytes) = acct.keep_only(&sb.name, keep).await?;
        return Ok(format!("{}: deleted {n} old snapshots ({:.0} GB, about ${:.0} a month), and it keeps the newest {} from now on", sb.name, gb(bytes), gb(bytes) * 0.08, keep.clamp(1, 10)));
    }
    let all = acct.snapshots(&sb.name).await?;
    let bytes: u64 = all.iter().map(|s| s.bytes).sum();
    Ok(format!("{}: {} snapshots, {:.0} GB, about ${:.0} a month", sb.name, all.len(), gb(bytes), gb(bytes) * 0.08))
}

/// stop the host's sandbox now (it would by itself, soon after nothing shows it).
pub async fn stop(home: &Path, host: &Host) -> anyhow::Result<bool> {
    let sb = host.vercel.clone().context("it isn't a vercel sandbox")?;
    let acct = Account::load(home, &sb)?;
    let v = acct.api("GET", &format!("/v2/sandboxes/{}?projectId={}", sb.name, acct.project), None).await?;
    if v["sandbox"]["status"].as_str() != Some("running") {
        return Ok(false);
    }
    let id = v["session"]["id"].as_str().context("no session")?;
    acct.stop(id).await?;
    Ok(true)
}

/// set a sandbox host up: the sandbox made (or woken), tessel copied in, this
/// mac's token put there, claude installed, the service started, connected.
pub async fn setup(home: &Path, host: &mut Host, opts: &Options, say: &mut (dyn FnMut(Said) + Send)) -> anyhow::Result<()> {
    let sb = host.vercel.clone().context("it isn't a vercel sandbox")?;
    let acct = Account::load(home, &sb)?;
    say(Said::Step(format!("Starting the sandbox {}", sb.name)));
    let session = match acct.wake(&sb).await? {
        Some(s) => {
            say(Said::Note("it was there already: woken from its snapshot".into()));
            s
        }
        None => acct.create(&sb).await?,
    };
    let url = session.url.clone().context("the sandbox has no route for tessel's port")?;
    let (code, out) = acct.run(&session.id, "sh", &["-c", "printf '%s\\n' \"$HOME\"; if command -v claude >/dev/null 2>&1 || [ -x \"$HOME/.local/bin/claude\" ]; then echo claude; else echo -; fi; printf '%s\\n' \"$PATH\"; mkdir -p \"$HOME/.tessel/bin\""], &[]).await?;
    anyhow::ensure!(code == 0, "couldn't look around in the sandbox: {out}");
    let lines: Vec<&str> = out.lines().map(str::trim).collect();
    let there = lines.first().copied().filter(|h| h.starts_with('/')).unwrap_or(THERE).to_owned();
    let has_claude = lines.get(1) == Some(&"claude");
    // its own PATH, without tessel's folders (they go in front).
    let theirs: Vec<&str> = lines.get(2).copied().unwrap_or("").split(':').filter(|d| !d.is_empty() && !d.contains("/.tessel/") && !d.ends_with("/.local/bin")).collect();
    let mut sb = sb;
    sb.path = (!theirs.is_empty()).then(|| theirs.join(":"));
    host.vercel = Some(sb.clone());
    let arch = if session.arch == "arm64" { "aarch64" } else { "x86_64" };
    host.arch = Some(arch.to_owned());
    host.home = Some(there.clone());

    say(Said::Step(format!("Copying tessel in (linux {arch})")));
    let bins = crate::setup::binaries("linux", arch)?;
    let dir = bins[0].parent().context("no folder")?.to_owned();
    let tar = tokio::process::Command::new("tar").env("COPYFILE_DISABLE", "1").arg("-czf").arg("-").arg("-C").arg(&dir).args(["tesseld", "tesselctl"]).output().await?;
    anyhow::ensure!(tar.status.success(), "packing tessel: {}", String::from_utf8_lossy(&tar.stderr));
    acct.upload(&session.id, &format!("{there}/.tessel/bin"), tar.stdout, say).await?;

    say(Said::Step("Letting this Mac in".into()));
    let token = crate::ws::new_token()?;
    let (code, out) = acct
        .run(&session.id, "sh", &["-c", "umask 077; mkdir -p \"$HOME/.tessel/remote\" && printf %s \"$TESSEL_TOKEN\" > \"$HOME/.tessel/remote/ws-token\" && chmod 755 \"$HOME/.tessel/bin/tesseld\" \"$HOME/.tessel/bin/tesselctl\""], &[("TESSEL_TOKEN", &token)])
        .await?;
    anyhow::ensure!(code == 0, "putting the token there: {out}");
    if !session.gates.is_empty() {
        let routes = serde_json::to_string(&session.gates)?;
        let (code, out) = acct.run(&session.id, "sh", &["-c", &format!("printf %s \"$ROUTES\" > \"$HOME/.tessel/{ROUTES}\"")], &[("ROUTES", &routes)]).await?;
        anyhow::ensure!(code == 0, "saying where its apps are reached: {out}");
    }
    std::fs::create_dir_all(crate::identity::dir(home))?;
    {
        let mut f = std::fs::OpenOptions::new().create(true).write(true).truncate(true).mode(0o600).open(token_path(home, &host.id))?;
        f.write_all(token.as_bytes())?;
    }
    // and by key, for quic through the nats: its id, and this mac's let in.
    let env = service_env(&there, sb.path.as_deref());
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let me = crate::p2p::client_id(home)?;
    let (code, out) = acct.run(&session.id, "sh", &["-c", "tesselctl remote allow \"$MAC\" \"$NAME\" >/dev/null && tesselctl remote iroh-id"], &[env.as_slice(), &[("MAC", me.as_str()), ("NAME", crate::setup::machine_name().as_str())]].concat()).await?;
    anyhow::ensure!(code == 0, "letting this mac in by key: {out}");
    host.iroh = out.lines().map(str::trim).find(|l| l.starts_with("iroh:")).map(str::to_owned);

    if !has_claude && opts.claude {
        say(Said::Step("Installing Claude Code".into()));
        let (code, out) = acct.run(&session.id, "sh", &["-c", "curl -fsSL https://claude.ai/install.sh | bash"], &[]).await?;
        if code != 0 {
            say(Said::Note(format!("couldn't install it ({}); install claude there yourself", out.trim().lines().last().unwrap_or("it failed"))));
        }
    }

    if let Some(tgz) = crate::setup::packed(opts, say)? {
        let (code, out) = acct.run(&session.id, "sh", &["-c", "rm -rf \"$HOME/.tessel/bring\" && mkdir -p \"$HOME/.tessel/bring\""], &[]).await?;
        anyhow::ensure!(code == 0, "bringing your claude: {out}");
        acct.upload(&session.id, &format!("{there}/.tessel/bring"), tgz, say).await?;
        let env = service_env(&there, sb.path.as_deref());
        let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let (code, out) = acct.run(&session.id, "sh", &["-c", crate::setup::BRING], &env).await?;
        anyhow::ensure!(code == 0, "bringing your claude: {out}");
        for line in out.lines().filter(|l| !l.trim().is_empty()) {
            say(Said::Note(line.trim().to_owned()));
        }
    }

    say(Said::Step("Starting tessel's service".into()));
    // a service from an earlier setup holds the port (this one has the new
    // token), and a daemon from then is older than what was just copied in:
    // it hands over, its terminals and agents carrying on.
    let net = crate::net::Net::load(home);
    let env = service_env(&there, sb.path.as_deref());
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let restart = "if [ -S \"$TESSEL_HOME/tesseld.sock\" ]; then tesselctl daemon restart --now 2>&1; else echo fresh; fi; true";
    let first = acct.run(&session.id, "sh", &["-c", &format!("{STOP_KEEP}; pkill -f '[t]esselctl remote serve-ws'; {restart}")], &env).await.map(|(_, out)| out).unwrap_or_default();
    start_service(&acct, &session.id, &there, sb.path.as_deref(), &net).await?;
    if !first.contains("took over") && !first.contains("fresh") {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let again = acct.run(&session.id, "sh", &["-c", restart], &env).await.map(|(_, out)| out).unwrap_or_default();
        if !again.contains("took over") {
            say(Said::Note(format!("the daemon there kept running the old version: {}", again.lines().chain(first.lines()).rev().find(|l| !l.trim().is_empty()).unwrap_or("it didn't say why").trim())));
        }
    }

    say(Said::Step("Connecting".into()));
    host.address = Some(url);
    host.transport = Transport::Vercel;
    // its service was started a moment ago: its key can take a while to be
    // found by, so a first try that misses isn't the end.
    let mut tries = 0;
    let c = loop {
        tries += 1;
        match crate::connect(home, host, "tessel-setup").await {
            Ok(c) => break c,
            Err(e) if tries < 3 => {
                say(Said::Note(format!("not yet ({e:#}); trying again")));
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
            Err(e) => return Err(e),
        }
    };
    host.build = Some(c.welcome.build.clone());
    Ok(())
}

#[cfg(test)]
mod patience_tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn refused(code: u16, why: &str) -> anyhow::Error {
        ApiError { code, why: why.into() }.into()
    }

    #[test]
    fn a_refusal_says_how_long_to_wait_and_repeats_wait_longer() {
        let said = "Sandbox vCPU allocation limit exceeded; Retry: wait about 4 seconds before retrying this same request";
        assert_eq!(pause(said, 0, 0), Duration::from_secs(4));
        assert_eq!(pause(said, 1, 0), Duration::from_secs(8));
        assert_eq!(pause(said, 30, 0), Duration::from_secs(20));
        assert_eq!(pause("slow down", 0, 0), Duration::from_secs(2));
        assert_eq!(pause("wait about 9000 seconds", 0, 0), Duration::from_secs(20));
        assert!((0..500).all(|d| pause(said, 0, d * 7919) <= Duration::from_secs(6)));
    }

    #[tokio::test]
    async fn only_a_full_account_is_asked_again_and_not_forever() {
        let asked = AtomicU32::new(0);
        let got = patient(Duration::from_secs(30), || async {
            if asked.fetch_add(1, Ordering::Relaxed) == 0 { Err(refused(429, "wait about 1 seconds")) } else { Ok(7) }
        });
        assert_eq!(got.await.unwrap(), 7);
        assert_eq!(asked.swap(0, Ordering::Relaxed), 2);
        for (code, most) in [(500, 30_000), (429, 100)] {
            let got = patient(Duration::from_millis(most), || async {
                asked.fetch_add(1, Ordering::Relaxed);
                Err::<(), _>(refused(code, "no"))
            });
            assert!(got.await.is_err());
            assert_eq!(asked.swap(0, Ordering::Relaxed), 1);
        }
    }
}

#[cfg(test)]
mod lease_tests {
    use super::*;

    #[test]
    fn a_lease_keeps_a_sandbox_ten_minutes_ahead_and_never_stacks() {
        let start = 1_000_000;
        assert_eq!(lease_extension(start + 60_000, start, 600_000), Some(60_000), "a minute in, it's pushed one minute");
        assert_eq!(lease_extension(start + 60_000, start, 3_600_000), None, "far enough ahead already: nothing added");
        assert!(lease_extension(start + 23 * 3600 * 1000 + 59 * 60_000, start, 24 * 3600 * 1000 - 60_000).is_none(), "never past a day");
    }
}

#[cfg(test)]
mod key_tests {
    use super::*;
    use tessel_proto::keys::KeyInfo;

    #[test]
    fn keys_become_rules_that_add_the_secret_and_refuse_the_rest() {
        let gh = KeyInfo { name: "github".into(), hosts: vec!["api.github.com".into()], header: "Authorization".into(), format: "Bearer {key}".into(), methods: vec!["get".into()], paths: vec!["/repos/acme/*".into(), "/user".into()], ..Default::default() };
        let git = KeyInfo { name: "git".into(), hosts: vec!["github.com".into()], header: "authorization".into(), format: "Basic {basic:x-access-token}".into(), ..Default::default() };
        let p = key_policy(&[(gh, "ghp_1".into()), (git, "ghp_1".into()), (KeyInfo { name: "unset".into(), hosts: vec!["x.dev".into()], ..Default::default() }, String::new())]);
        let rules = p["allow"]["api.github.com"].as_array().unwrap();
        assert_eq!(rules[0]["match"], json!({"method": ["GET"], "path": {"startsWith": "/repos/acme/"}}));
        assert_eq!(rules[1]["match"]["path"], json!({"exact": "/user"}));
        assert_eq!(rules[0]["transform"][0]["headers"]["authorization"], "Bearer ghp_1");
        assert_eq!(rules[2]["response"]["statusCode"], 403, "what the key doesn't cover is refused, not sent bare");
        let git_rules = p["allow"]["github.com"].as_array().unwrap();
        assert_eq!(git_rules.len(), 1, "no limits, one rule");
        assert_eq!(git_rules[0]["transform"][0]["headers"]["authorization"], format!("Basic {}", base64::Engine::encode(&base64::engine::general_purpose::STANDARD, "x-access-token:ghp_1")));
        assert_eq!(p["allow"]["*"], json!([]), "everything else goes out as it is");
        assert!(p["allow"].get("x.dev").is_none(), "a key with no secret adds nothing");
        assert_eq!(key_policy(&[]), json!({"mode": "allow-all"}));
    }

    #[test]
    fn two_keys_for_one_host_both_apply_the_narrow_one_first() {
        let bot = KeyInfo { name: "slack".into(), hosts: vec!["slack.com".into()], header: "authorization".into(), format: "Bearer {key}".into(), ..Default::default() };
        let app = KeyInfo { name: "slack-app".into(), hosts: vec!["slack.com".into()], header: "authorization".into(), format: "Bearer {key}".into(), paths: vec!["/api/apps.connections.open".into()], ..Default::default() };
        for order in [vec![(bot.clone(), "xoxb-1".to_owned()), (app.clone(), "xapp-1".to_owned())], vec![(app.clone(), "xapp-1".to_owned()), (bot.clone(), "xoxb-1".to_owned())]] {
            let p = key_policy(&order);
            let rules = p["allow"]["slack.com"].as_array().unwrap();
            assert_eq!(rules.len(), 2, "{rules:?}");
            assert_eq!(rules[0]["match"]["path"], json!({"exact": "/api/apps.connections.open"}));
            assert_eq!(rules[0]["transform"][0]["headers"]["authorization"], "Bearer xapp-1");
            assert!(rules[1].get("match").is_none() && rules[1]["transform"][0]["headers"]["authorization"] == "Bearer xoxb-1", "everything else gets the bot's key, not a refusal");
        }
    }
}

#[cfg(test)]
mod headers_tests {
    use super::*;

    #[test]
    fn a_token_file_goes_when_its_call_is_cut_short() {
        let made = Headers::write("secret", &[("x-cwd", "/work")]).unwrap();
        let path = made.0.clone();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "header = \"Authorization: Bearer secret\"\nheader = \"x-cwd: /work\"\n");
        drop(made);
        assert!(!path.exists());
    }

    #[test]
    fn folders_left_by_a_killed_process_are_swept() {
        let tmp = std::env::temp_dir().join(format!("tessel-sweep-{:x}", rand_u64()));
        for d in ["tessel-vercel-12", "tessel-vercel-notes", "other"] {
            std::fs::create_dir_all(tmp.join(d)).unwrap();
        }
        sweep(&tmp, Duration::from_secs(3600));
        assert!(tmp.join("tessel-vercel-12").exists(), "one still in use stays");
        sweep(&tmp, Duration::ZERO);
        let left = ["tessel-vercel-12", "tessel-vercel-notes", "other"].map(|d| tmp.join(d).exists());
        std::fs::remove_dir_all(&tmp).unwrap();
        assert_eq!(left, [false, true, true]);
    }
}

#[cfg(test)]
mod kept {
    use super::*;

    #[test]
    fn a_box_keeps_its_newest_snapshots_and_never_loses_the_one_it_starts_from() {
        let s = |id: &str, at: u64| Snapshot { id: id.into(), bytes: 1, created_ms: at };
        let all = vec![s("a", 1), s("d", 4), s("b", 2), s("c", 3)];
        let gone = |current: &str, keep: usize| older(all.clone(), current, keep).into_iter().map(|s| s.id).collect::<Vec<_>>();
        assert_eq!(gone("d", 2), ["b", "a"]);
        assert_eq!(gone("a", 2), ["b"]);
        assert_eq!(gone("d", 0), ["c", "b", "a"], "one always stays");
        assert_eq!(thrifty(json!({"persistent": true}))["keepLastSnapshots"]["count"], 2);
        assert!(thrifty(json!({"persistent": false}))["keepLastSnapshots"].is_null());
        assert!((Spent { hours: 10.0, cpu_hours: 5.0, vcpus: 8 }.usd() - 4.032).abs() < 1e-9);
    }
}
