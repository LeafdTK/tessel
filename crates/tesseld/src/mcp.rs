use serde_json::{Value, json};
use crate::web::{Answer, Http, Place};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tessel_proto::Choice;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::oneshot;

#[derive(Clone, Debug, PartialEq)]
pub struct Server {
    pub command: String,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
}

fn stdio_server(v: &Value) -> Option<Server> {
    let kind = v.get("type").and_then(Value::as_str).unwrap_or("stdio");
    if kind != "stdio" {
        return None;
    }
    Some(Server {
        command: v.get("command")?.as_str()?.to_owned(),
        args: v.get("args").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()).unwrap_or_default(),
        env: v.get("env").and_then(Value::as_object).map(|o| o.iter().filter_map(|(k, x)| x.as_str().map(|s| (k.clone(), s.to_owned()))).collect()).unwrap_or_default(),
    })
}

pub fn server_config(name: &str, user_home: &Path, cwd: Option<&Path>) -> Result<Server, String> {
    let read = |p: &Path| std::fs::read_to_string(p).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
    if let Some(cwd) = cwd {
        for dir in cwd.ancestors() {
            if let Some(v) = read(&dir.join(".mcp.json")).and_then(|c| c.get("mcpServers")?.get(name).cloned()) {
                return stdio_server(&v).ok_or_else(|| format!("{name} isn't a server tessel can start itself (only local ones are)"));
            }
        }
    }
    let config = read(&user_home.join(".claude.json")).unwrap_or(Value::Null);
    let project = cwd.and_then(|c| config.get("projects")?.get(c.to_str()?)?.get("mcpServers")?.get(name).cloned());
    let found = project.or_else(|| config.get("mcpServers")?.get(name).cloned()).ok_or_else(|| format!("there's no tool server called {name} in Claude's settings"))?;
    stdio_server(&found).ok_or_else(|| format!("{name} isn't a server tessel can start itself (only local ones are)"))
}

const VERSION: &str = "2025-06-18";
const MOST_PAGES: usize = 50;
const MOST_TOOLS: usize = 1000;
const LISTS_IN: Duration = Duration::from_secs(45);
const CALLS_IN: Duration = Duration::from_secs(300);
const RESTS_AFTER: Duration = Duration::from_secs(300);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Challenge {
    pub metadata: Option<String>,
    pub scope: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fail {
    SignIn(Challenge),
    Said(String),
}

impl From<String> for Fail {
    fn from(why: String) -> Self {
        Fail::Said(why)
    }
}

impl Fail {
    pub fn why(self) -> String {
        match self {
            Fail::SignIn(_) => "it wants you to sign in".into(),
            Fail::Said(why) => why,
        }
    }
}

fn hello(id: u64) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "initialize", "params": {"protocolVersion": VERSION, "capabilities": {}, "clientInfo": {"name": "tessel", "version": env!("CARGO_PKG_VERSION")}}})
}

fn ready() -> Value {
    json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
}

fn answered(msg: &Value, id: u64) -> Option<Result<Value, String>> {
    if msg.get("id").and_then(Value::as_u64) != Some(id) || msg.get("method").is_some() {
        return None;
    }
    Some(match msg.get("error") {
        Some(e) => Err(short(e.get("message").and_then(Value::as_str).unwrap_or("the server said no"))),
        None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
    })
}

fn short(said: &str) -> String {
    crate::team::one_line(said, 300)
}

struct Open {
    id: Option<String>,
    version: String,
}

pub struct Remote {
    at: Place,
    http: Arc<Http>,
    open: tokio::sync::Mutex<Option<Arc<Open>>>,
    next: AtomicU64,
}

impl Remote {
    pub fn new(at: Place, http: Arc<Http>) -> Self {
        Self { at, http, open: tokio::sync::Mutex::default(), next: AtomicU64::new(1) }
    }

    async fn post(&self, signed: &[(String, String)], open: Option<&Open>, msg: &Value, patience: Duration) -> Result<Answer, Fail> {
        let mut headers = vec![("accept".to_owned(), "application/json, text/event-stream".to_owned())];
        if let Some(o) = open {
            headers.push(("mcp-protocol-version".into(), o.version.clone()));
            headers.extend(o.id.iter().map(|id| ("mcp-session-id".to_owned(), id.clone())));
        }
        headers.extend_from_slice(signed);
        let got = self.http.send("POST", &self.at, &headers, Some(("application/json", msg.to_string())), patience).await?;
        let host = &self.at.host;
        match got.status {
            200..=299 => Ok(got),
            401 => {
                let said = got.header("www-authenticate").unwrap_or_default();
                Err(Fail::SignIn(Challenge { metadata: said_in(said, "resource_metadata"), scope: said_in(said, "scope") }))
            },
            300..=399 => Err(Fail::Said(format!("{host} sent tessel to another address, and it doesn't take a sign-in there: put the new address in the file"))),
            status => {
                let id = msg.get("id").and_then(Value::as_u64).unwrap_or_default();
                let said = got.whole().await.ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).and_then(|v| v.pointer("/error/message").and_then(Value::as_str).map(short).or_else(|| answered(&v, id)?.err()));
                Err(Fail::Said(match (status, said) {
                    (404, _) if open.is_some_and(|o| o.id.is_some()) => GONE.to_owned(),
                    (403, None) => format!("{host} doesn't allow that with this sign-in"),
                    (429, None) => format!("{host} wants fewer calls: try again in a minute"),
                    (_, Some(said)) => format!("{host}: {said}"),
                    (_, None) => format!("{host} answered with an error ({status})"),
                }))
            }
        }
    }

    async fn ask(&self, signed: &[(String, String)], open: Option<&Open>, msg: Value, patience: Duration) -> Result<(Value, Option<String>), Fail> {
        let id = msg.get("id").and_then(Value::as_u64).unwrap_or_default();
        let late = || Fail::Said(format!("{} took too long to answer", self.at.host));
        let lost = || Fail::Said(format!("{} answered with something that isn't MCP", self.at.host));
        tokio::time::timeout(patience, async {
            let mut got = self.post(signed, open, &msg, patience).await?;
            let session = got.header("mcp-session-id").map(str::to_owned);
            if !got.header("content-type").is_some_and(|t| t.starts_with("text/event-stream")) {
                let body: Value = serde_json::from_slice(&got.whole().await?).map_err(|_| lost())?;
                let all = body.as_array().cloned().unwrap_or_else(|| vec![body]);
                let result = all.iter().find_map(|m| answered(m, id)).ok_or_else(lost)?;
                return Ok((result?, session));
            }
            let mut events = Events::default();
            while let Some(part) = got.next().await? {
                for data in events.take(&part) {
                    if let Some(result) = serde_json::from_str::<Value>(&data).ok().and_then(|m| answered(&m, id)) {
                        return Ok((result?, session));
                    }
                }
            }
            Err(Fail::Said(format!("{} stopped before answering", self.at.host)))
        })
        .await
        .map_err(|_| late())?
    }

    fn id(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed)
    }

    async fn opened(&self, signed: &[(String, String)]) -> Result<Arc<Open>, Fail> {
        let mut open = self.open.lock().await;
        if let Some(o) = &*open {
            return Ok(o.clone());
        }
        let (hello, id) = self.ask(signed, None, hello(self.id()), LISTS_IN).await?;
        let o = Arc::new(Open { id, version: hello.get("protocolVersion").and_then(Value::as_str).unwrap_or(VERSION).to_owned() });
        self.post(signed, Some(&o), &ready(), LISTS_IN).await?.whole().await?;
        *open = Some(o.clone());
        Ok(o)
    }

    async fn request(&self, signed: &[(String, String)], method: &str, params: &Value, patience: Duration) -> Result<Value, Fail> {
        for again in [true, false] {
            let open = self.opened(signed).await?;
            let msg = json!({"jsonrpc": "2.0", "id": self.id(), "method": method, "params": params});
            match self.ask(signed, Some(&open), msg, patience).await {
                Err(Fail::Said(why)) if why == GONE && again => *self.open.lock().await = None,
                other => return other.map(|(v, _)| v),
            }
        }
        Err(Fail::Said(GONE.into()))
    }

    pub async fn tools_unsigned(&self) -> Result<(), Fail> {
        self.request(&[], "tools/list", &json!({}), LISTS_IN).await.map(|_| ())
    }

    pub async fn forget(&self) {
        *self.open.lock().await = None;
    }
}

const GONE: &str = "the server forgot who was asking";

fn said_in(challenge: &str, name: &str) -> Option<String> {
    let low = challenge.to_ascii_lowercase();
    let at = low.match_indices(&format!("{name}=")).map(|(i, m)| (i, i + m.len())).find(|(i, _)| *i == 0 || low[..*i].ends_with([' ', ',']))?.1;
    let rest = &challenge[at..];
    let value = match rest.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next(),
        None => rest.split([',', ' ']).next(),
    }?;
    Some(value.to_owned()).filter(|u| !u.is_empty())
}

#[derive(Default)]
struct Events {
    held: Vec<u8>,
    data: Vec<String>,
}

impl Events {
    fn take(&mut self, part: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        self.held.extend_from_slice(part);
        while let Some(end) = self.held.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.held.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\n', '\r']);
            if line.is_empty() {
                if !self.data.is_empty() {
                    out.push(std::mem::take(&mut self.data).join("\n"));
                }
            } else if let Some(d) = line.strip_prefix("data:") {
                self.data.push(d.strip_prefix(' ').unwrap_or(d).to_owned());
            }
        }
        out
    }
}

const LAST_WORDS: Duration = Duration::from_secs(2);

type Waiting = Arc<Mutex<Option<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>>;

struct Running {
    stdin: tokio::sync::Mutex<tokio::process::ChildStdin>,
    waiting: Waiting,
    last: Arc<Mutex<String>>,
    used: Mutex<Instant>,
    group: Option<i32>,
    _child: tokio::process::Child,
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(pid) = self.group {
            unsafe { libc::killpg(pid, libc::SIGTERM) };
        }
    }
}

impl Running {
    fn start(server: &Server) -> Result<Self, String> {
        let mut child = Command::new(&server.command)
            .args(&server.args)
            .envs(&server.env)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("couldn't start {}: {e}", server.command))?;
        let stdin = child.stdin.take().ok_or("no input to the server")?;
        let mut lines = BufReader::new(child.stdout.take().ok_or("no output from the server")?).lines();
        let mut errors = BufReader::new(child.stderr.take().ok_or("no errors from the server")?).lines();
        let waiting: Waiting = Arc::new(Mutex::new(Some(HashMap::new())));
        let last = Arc::new(Mutex::new(String::new()));
        let said = last.clone();
        let quiet = tokio::spawn(async move {
            while let Ok(Some(line)) = errors.next_line().await {
                if !line.trim().is_empty() {
                    *said.lock().unwrap() = short(&line);
                }
            }
        });
        let (heard, said) = (waiting.clone(), last.clone());
        tokio::spawn(async move {
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
                let Some(id) = msg.get("id").and_then(Value::as_u64) else { continue };
                let Some(result) = answered(&msg, id) else { continue };
                if let Some(tx) = heard.lock().unwrap().as_mut().and_then(|w| w.remove(&id)) {
                    let _ = tx.send(result);
                }
            }
            let _ = tokio::time::timeout(LAST_WORDS, quiet).await;
            let why = said.lock().unwrap().clone();
            let why = if why.is_empty() { "the server stopped before answering".to_owned() } else { format!("the server stopped before answering: {why}") };
            for (_, tx) in heard.lock().unwrap().take().into_iter().flatten() {
                let _ = tx.send(Err(why.clone()));
            }
        });
        Ok(Self { stdin: tokio::sync::Mutex::new(stdin), waiting, last, used: Mutex::new(Instant::now()), group: child.id().map(|p| p as i32), _child: child })
    }

    fn stopped(&self) -> bool {
        self.waiting.lock().unwrap().is_none()
    }

    fn rests(&self) -> bool {
        self.used.lock().unwrap().elapsed() >= RESTS_AFTER && self.waiting.lock().unwrap().as_ref().is_none_or(HashMap::is_empty)
    }

    async fn write(&self, msg: &Value) -> Result<(), String> {
        self.stdin.lock().await.write_all(format!("{msg}\n").as_bytes()).await.map_err(|_| self.gone())
    }

    fn gone(&self) -> String {
        let why = self.last.lock().unwrap().clone();
        if why.is_empty() { "the server stopped".to_owned() } else { format!("the server stopped: {why}") }
    }

    async fn ask(&self, id: u64, msg: Value, patience: Duration) -> Result<Value, String> {
        *self.used.lock().unwrap() = Instant::now();
        let (tx, rx) = oneshot::channel();
        self.waiting.lock().unwrap().as_mut().ok_or_else(|| self.gone())?.insert(id, tx);
        if self.write(&msg).await.is_err() {
            return match tokio::time::timeout(LAST_WORDS + Duration::from_millis(500), rx).await {
                Ok(Ok(result)) => result,
                _ => Err(self.gone()),
            };
        }
        let got = tokio::time::timeout(patience, rx).await;
        *self.used.lock().unwrap() = Instant::now();
        match got {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err("the server stopped before answering".into()),
            Err(_) => {
                if let Some(w) = self.waiting.lock().unwrap().as_mut() {
                    w.remove(&id);
                }
                Err(format!("it took longer than {}s", patience.as_secs()))
            }
        }
    }
}

#[derive(Default)]
pub struct Local {
    running: tokio::sync::Mutex<Option<Arc<Running>>>,
    next: AtomicU64,
}

impl Local {
    async fn up(self: &Arc<Self>, server: &Server, patience: Duration) -> Result<Arc<Running>, String> {
        let mut running = self.running.lock().await;
        if let Some(r) = running.as_ref().filter(|r| !r.stopped()) {
            return Ok(r.clone());
        }
        let r = Arc::new(Running::start(server)?);
        let id = self.id();
        r.ask(id, hello(id), patience).await?;
        r.write(&ready()).await?;
        *running = Some(r.clone());
        let me = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(RESTS_AFTER / 5).await;
                let Some(me) = me.upgrade() else { return };
                let mut running = me.running.lock().await;
                if running.as_ref().is_none_or(|r| r.stopped() || r.rests()) {
                    *running = None;
                    return;
                }
            }
        });
        Ok(r)
    }

    fn id(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed) + 1
    }

    async fn request(self: &Arc<Self>, server: &Server, method: &str, params: &Value, patience: Duration) -> Result<Value, String> {
        let r = self.up(server, patience).await?;
        let id = self.id();
        r.ask(id, json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}), patience).await
    }

    pub async fn stop(&self) {
        *self.running.lock().await = None;
    }
}

pub enum Client {
    Remote(Remote),
    Local { server: Server, local: Arc<Local> },
}

#[derive(Clone, Debug, Default)]
pub struct Signed {
    pub headers: Vec<(String, String)>,
    pub env: Vec<(String, String)>,
}

impl Client {
    async fn request(&self, signed: &Signed, method: &str, params: &Value, patience: Duration) -> Result<Value, Fail> {
        match self {
            Client::Remote(r) => r.request(&signed.headers, method, params, patience).await,
            Client::Local { server, local } => {
                let server = Server { env: server.env.clone().into_iter().chain(signed.env.iter().cloned()).collect(), ..server.clone() };
                Ok(local.request(&server, method, params, patience).await?)
            }
        }
    }

    pub async fn tools(&self, signed: &Signed) -> Result<Vec<Value>, Fail> {
        let mut out: Vec<Value> = Vec::new();
        let mut params = json!({});
        for _ in 0..MOST_PAGES {
            let page = self.request(signed, "tools/list", &params, LISTS_IN).await?;
            let tools = page.get("tools").and_then(Value::as_array).ok_or_else(|| Fail::Said("it didn't say which tools it has".into()))?;
            out.extend(tools.iter().filter(|t| t.get("name").is_some_and(Value::is_string)).cloned());
            match page.get("nextCursor").and_then(Value::as_str).filter(|c| !c.is_empty() && out.len() < MOST_TOOLS) {
                Some(next) => params = json!({"cursor": next}),
                None => break,
            }
        }
        out.truncate(MOST_TOOLS);
        Ok(out)
    }

    pub async fn call(&self, signed: &Signed, tool: &str, args: &Value) -> Result<Value, Fail> {
        let args = if args.is_null() { json!({}) } else { args.clone() };
        self.request(signed, "tools/call", &json!({"name": tool, "arguments": args}), CALLS_IN).await
    }

    pub async fn stop(&self) {
        match self {
            Client::Remote(r) => r.forget().await,
            Client::Local { local, .. } => local.stop().await,
        }
    }
}

pub async fn call(server: &Server, tool: &str, args: Value, timeout: Duration) -> Result<Value, String> {
    let client = Client::Local { server: server.clone(), local: Arc::default() };
    let result = tokio::time::timeout(timeout, client.call(&Signed::default(), tool, &args)).await.map_err(|_| format!("{tool} took longer than {}s", timeout.as_secs()))?;
    said(&result.map_err(Fail::why)?)
}

pub fn said(result: &Value) -> Result<Value, String> {
    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        return Err(texts(result).join(" "));
    }
    if let Some(s) = result.get("structuredContent").filter(|v| !v.is_null()) {
        return Ok(match s.get("result") {
            Some(inner) if s.as_object().is_some_and(|o| o.len() == 1) => inner.clone(),
            _ => s.clone(),
        });
    }
    let parts: Vec<Value> = texts(result).iter().map(|t| serde_json::from_str(t).unwrap_or_else(|_| Value::String(t.clone()))).collect();
    Ok(match parts.len() {
        1 => parts.into_iter().next().unwrap_or(Value::Null),
        _ => Value::Array(parts),
    })
}

fn texts(result: &Value) -> Vec<String> {
    result.get("content").and_then(Value::as_array).map(|c| c.iter().filter_map(|p| p.get("text").and_then(Value::as_str).map(str::to_owned)).collect()).unwrap_or_default()
}

pub fn rows(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(a) => a.clone(),
        Value::Object(o) => o.values().find(|x| x.is_array()).map(rows).unwrap_or_else(|| vec![v.clone()]),
        Value::String(s) => match serde_json::from_str::<Value>(s) {
            Ok(parsed) if !parsed.is_string() => rows(&parsed),
            _ => s.lines().map(str::trim).filter(|l| !l.is_empty()).map(|l| Value::String(l.to_owned())).collect(),
        },
        _ => Vec::new(),
    }
}

pub fn field(row: &Value, name: &str) -> Option<String> {
    let mut at = row;
    for part in name.split('.') {
        at = at.get(part)?;
    }
    Some(crate::workflow::plain(at)).filter(|s| !s.is_empty())
}

pub fn choices(result: &Value, label: Option<&str>, value: Option<&str>) -> Vec<Choice> {
    let first = |row: &Value, names: &[&str]| names.iter().find_map(|n| field(row, n));
    rows(result)
        .iter()
        .filter_map(|row| {
            if let Value::String(s) = row {
                return Some(Choice { value: s.clone(), label: s.clone(), note: None });
            }
            let label = match label {
                Some(t) => crate::workflow::render_with(t, |n| field(row, n)),
                None => first(row, &["name", "title", "label", "course_code"])?,
            };
            let value = match value {
                Some(t) => crate::workflow::render_with(t, |n| field(row, n)),
                None => first(row, &["id", "value", "name", "title"])?,
            };
            (!label.is_empty() && !value.is_empty()).then_some(Choice { value, label, note: None })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_server_that_dies_at_once_still_gets_to_say_why() {
        for _ in 0..3 {
            let server = Server { command: "sh".into(), args: vec!["-c".into(), "exec <&- >&-; sleep 0.5; echo no licence >&2".into()], env: HashMap::new() };
            let why = Arc::new(Local::default()).request(&server, "tools/list", &json!({}), Duration::from_secs(5)).await.unwrap_err();
            assert!(why.contains("no licence"), "{why}");
        }
    }

    #[test]
    fn what_a_refusal_says_about_signing_in_is_read() {
        let said = r#"Bearer error="invalid_token", resource_metadata="https://a.example/.well-known/x", Scope="read write""#;
        assert_eq!(said_in(said, "resource_metadata").as_deref(), Some("https://a.example/.well-known/x"));
        assert_eq!(said_in(said, "scope").as_deref(), Some("read write"));
        assert_eq!(said_in("Bearer insufficient_scope=1, resource_metadata=https://b.example/y", "scope"), None);
        assert_eq!(said_in("Bearer resource_metadata=https://b.example/y, x=1", "resource_metadata").as_deref(), Some("https://b.example/y"));
        assert_eq!(said_in("Bearer", "scope"), None);
    }

    #[test]
    fn an_answer_that_comes_in_pieces_is_put_together() {
        let mut e = Events::default();
        assert!(e.take(b": hi\r\n\r\nevent: message\r\nda").is_empty());
        assert!(e.take(b"ta: {\"a\":\r\ndata: 1}\r\n").is_empty());
        assert_eq!(e.take(b"\r\ndata: 2\n\n"), ["{\"a\":\n1}", "2"]);
    }

    #[test]
    fn a_tools_rows_become_choices_whatever_shape_they_come_in() {
        let courses = json!([{"id": 42, "name": "Calculus II", "term": "Fall"}, {"id": 7, "name": "Physics"}, {"id": 9}]);
        let c = choices(&courses, None, None);
        assert_eq!(c.iter().map(|c| (c.value.as_str(), c.label.as_str())).collect::<Vec<_>>(), [("42", "Calculus II"), ("7", "Physics")], "a row with no name is left out");
        let c = choices(&json!({"items": courses}), Some("{{name}} · {{term}}"), Some("{{id}}"));
        assert_eq!(c[0].label, "Calculus II · Fall");
        assert_eq!(choices(&json!("[{\"id\":1,\"title\":\"Midterm\"}]"), None, None)[0].label, "Midterm");
        assert_eq!(choices(&json!("Limits\nSeries\n"), None, None).len(), 2);
    }

    #[test]
    fn a_server_is_found_in_claudes_settings_and_a_remote_one_is_said_to_be() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(".claude.json"), json!({"mcpServers": {"canvas": {"type": "stdio", "command": "/py", "args": ["server.py"], "env": {"K": "v"}}, "docs": {"type": "http", "url": "https://x"}}}).to_string()).unwrap();
        let s = server_config("canvas", tmp.path(), None).unwrap();
        assert_eq!((s.command.as_str(), s.args.as_slice(), s.env.get("K").map(String::as_str)), ("/py", &["server.py".to_owned()][..], Some("v")));
        assert!(server_config("docs", tmp.path(), None).unwrap_err().contains("only local ones"));
        assert!(server_config("nope", tmp.path(), None).unwrap_err().contains("no tool server called nope"));
    }

    #[tokio::test]
    async fn a_tool_is_called_over_stdio_like_claude_would() {
        let tmp = tempfile::tempdir().unwrap();
        let script = tmp.path().join("server.py");
        std::fs::write(
            &script,
            r#"
import json, sys
for line in sys.stdin:
    m = json.loads(line)
    if m.get("method") == "initialize":
        print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": {"protocolVersion": "2025-06-18", "capabilities": {}, "serverInfo": {"name": "fake", "version": "1"}}}), flush=True)
    elif m.get("method") == "tools/call":
        rows = [{"id": 1, "name": "Course " + str(m["params"]["arguments"].get("n", 0))}]
        print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": {"content": [{"type": "text", "text": json.dumps(rows)}], "structuredContent": {"result": rows}}}), flush=True)
"#,
        )
        .unwrap();
        let server = Server { command: "python3".into(), args: vec![script.to_string_lossy().into_owned()], env: HashMap::new() };
        let got = call(&server, "list_courses", json!({"n": 3}), Duration::from_secs(20)).await.unwrap();
        assert_eq!(choices(&got, None, None), [Choice { value: "1".into(), label: "Course 3".into(), note: None }]);
    }
}

#[cfg(test)]
mod live {
    #[tokio::test]
    #[ignore]
    async fn canvas_courses_for_real() {
        let home = std::path::PathBuf::from(std::env::var("HOME").unwrap());
        let s = super::server_config("canvas", &home, None).unwrap();
        let t = std::time::Instant::now();
        let got = super::call(&s, "list_courses", serde_json::Value::Null, std::time::Duration::from_secs(60)).await.unwrap();
        let c = super::choices(&got, None, None);
        println!("{} courses in {:?}: {:?}", c.len(), t.elapsed(), c.iter().map(|c| &c.label).take(8).collect::<Vec<_>>());
        assert!(!c.is_empty());
    }
}
