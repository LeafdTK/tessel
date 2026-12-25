use super::*;
use http_body_util::{BodyExt as _, Full};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Mutex;
use tessel_proto::connection::{Connection, Does, Mode, SignIn, Status};

#[derive(Clone, Debug)]
struct Got {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    body: String,
}

impl Got {
    fn rpc(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_default()
    }

    fn header(&self, name: &str) -> &str {
        self.headers.get(name).map_or("", String::as_str)
    }
}

type Says = Box<dyn Fn(&Got) -> Option<(u16, Vec<(String, String)>, String)> + Send + Sync>;

struct Fake {
    at: String,
    got: Mutex<Vec<Got>>,
    tools: Mutex<Vec<Value>>,
    takes: Mutex<Option<Vec<String>>>,
    streams: std::sync::atomic::AtomicBool,
    sessions: Mutex<Vec<String>>,
    says: Mutex<Option<Says>>,
}

fn some_tools() -> Vec<Value> {
    vec![
        json!({"name": "list_issues", "description": "Every issue\nthere is", "inputSchema": {"type": "object"}, "annotations": {"readOnlyHint": true, "title": "List issues"}}),
        json!({"name": "save_issue", "description": "Make one", "inputSchema": {"type": "object"}}),
        json!({"name": "delete_issue", "description": "Take one away", "inputSchema": {"type": "object"}}),
    ]
}

impl Fake {
    async fn start() -> Arc<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = format!("http://{}", listener.local_addr().unwrap());
        let me = Arc::new(Self { at, got: Mutex::default(), tools: Mutex::new(some_tools()), takes: Mutex::default(), streams: Default::default(), sessions: Mutex::default(), says: Mutex::default() });
        let server = me.clone();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let server = server.clone();
                tokio::spawn(async move {
                    let service = hyper::service::service_fn(move |req| {
                        let server = server.clone();
                        async move { Ok::<_, std::convert::Infallible>(server.answer(req).await) }
                    });
                    let _ = hyper::server::conn::http1::Builder::new().serve_connection(hyper_util::rt::TokioIo::new(tcp), service).await;
                });
            }
        });
        me
    }

    fn mcp(&self) -> String {
        format!("{}/mcp", self.at)
    }

    fn takes(&self, keys: &[&str]) {
        *self.takes.lock().unwrap() = Some(keys.iter().map(|k| (*k).to_owned()).collect());
    }

    fn says(&self, says: impl Fn(&Got) -> Option<(u16, Vec<(String, String)>, String)> + Send + Sync + 'static) {
        *self.says.lock().unwrap() = Some(Box::new(says));
    }

    fn calls(&self, method: &str) -> Vec<Got> {
        self.got.lock().unwrap().iter().filter(|g| g.rpc()["method"] == method).cloned().collect()
    }

    async fn answer(&self, req: hyper::Request<hyper::body::Incoming>) -> hyper::Response<Full<bytes::Bytes>> {
        let (parts, body) = req.into_parts();
        let got = Got {
            method: parts.method.to_string(),
            path: parts.uri.path_and_query().unwrap().to_string(),
            headers: parts.headers.iter().map(|(k, v)| (k.to_string(), v.to_str().unwrap_or_default().to_owned())).collect(),
            body: String::from_utf8(body.collect().await.unwrap().to_bytes().to_vec()).unwrap(),
        };
        self.got.lock().unwrap().push(got.clone());
        let (status, headers, body) = self.reply(&got);
        let mut out = hyper::Response::builder().status(status);
        for (k, v) in headers {
            out = out.header(k, v);
        }
        out.body(Full::from(body)).unwrap()
    }

    fn reply(&self, got: &Got) -> (u16, Vec<(String, String)>, String) {
        if let Some(said) = self.says.lock().unwrap().as_ref().and_then(|s| s(got)) {
            return said;
        }
        if got.path != "/mcp" || got.method != "POST" {
            return (404, vec![], "nothing here".into());
        }
        if self.takes.lock().unwrap().as_ref().is_some_and(|t| !t.iter().any(|k| got.header("authorization") == format!("Bearer {k}"))) {
            return (401, vec![], json!({"error": "no"}).to_string());
        }
        let msg = got.rpc();
        let id = &msg["id"];
        let session = got.header("mcp-session-id").to_owned();
        let mut headers = vec![("content-type".to_owned(), "application/json".to_owned())];
        let result = match msg["method"].as_str().unwrap_or_default() {
            "initialize" => {
                let mut sessions = self.sessions.lock().unwrap();
                let name = format!("s{}", sessions.len());
                sessions.push(name.clone());
                headers.push(("mcp-session-id".into(), name));
                json!({"protocolVersion": "2025-06-18", "capabilities": {}, "serverInfo": {"name": "fake", "version": "1"}})
            }
            _ if !self.sessions.lock().unwrap().contains(&session) => return (404, vec![], "who?".into()),
            "notifications/initialized" => return (202, vec![], String::new()),
            "tools/list" => {
                let tools = self.tools.lock().unwrap();
                let at: usize = msg["params"]["cursor"].as_str().unwrap_or("0").parse().unwrap();
                let mut page = json!({"tools": tools[at.min(tools.len())..(at + 2).min(tools.len())]});
                if at + 2 < tools.len() {
                    page["nextCursor"] = json!((at + 2).to_string());
                }
                page
            }
            "tools/call" => json!({"content": [{"type": "text", "text": format!("did {}", msg["params"]["name"].as_str().unwrap())}]}),
            _ => return (200, headers, json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "no such thing"}}).to_string()),
        };
        let body = json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string();
        if self.streams.load(std::sync::atomic::Ordering::SeqCst) {
            headers[0].1 = "text/event-stream".into();
            return (200, headers, format!(": hi\n\nevent: message\ndata: {}\n\nevent: message\ndata: {body}\n\n", json!({"jsonrpc": "2.0", "method": "notifications/message", "params": {}})));
        }
        (200, headers, body)
    }
}

async fn all_of(c: &Client) -> (Vec<Connection>, Vec<Connection>, Vec<tessel_proto::connection::Use>) {
    let Response::Connections { connections, shelf, uses, .. } = c.request(Request::Connections).await.unwrap() else { panic!() };
    (connections, shelf, uses)
}

async fn once(c: &Client, id: &str, what: &str, pred: impl Fn(&Connection) -> bool) -> Connection {
    for _ in 0..500 {
        let all = all_of(c).await.0;
        if let Some(found) = all.iter().find(|x| x.id == id).filter(|x| pred(x)) {
            return found.clone();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{id} never got to {what}: {:?}", all_of(c).await.0);
}

async fn make(c: &Client, name: &str, server: &str) -> String {
    let Response::Connections { added: Some(id), .. } = c.request(Request::ConnectionNew { name: name.into(), server: server.into() }).await.unwrap() else { panic!() };
    id
}

fn write_connection(home: &Path, id: &str, yaml: &str) {
    std::fs::create_dir_all(home.join("connections")).unwrap();
    std::fs::write(home.join("connections").join(format!("{id}.yaml")), yaml).unwrap();
}

async fn turn_on(c: &Client, id: &str, mode: Mode) {
    all_of(c).await;
    c.request(Request::ConnectionMode { id: id.into(), mode }).await.unwrap();
}

fn everything_written(home: &Path) -> String {
    let mut out = String::new();
    let mut folders = vec![home.to_path_buf()];
    while let Some(d) = folders.pop() {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let kind = e.file_type().unwrap();
            if kind.is_dir() {
                folders.push(e.path());
            } else if kind.is_file() {
                out.push_str(&String::from_utf8_lossy(&std::fs::read(e.path()).unwrap_or_default()));
            }
        }
    }
    out
}

#[tokio::test]
async fn a_connection_made_from_an_address_finds_its_own_way_in() {
    let d = Daemon::start(&["plain"]).await;
    let (c, mut ev) = d.client().await;
    let open = Fake::start().await;
    open.streams.store(true, std::sync::atomic::Ordering::SeqCst);
    let id = make(&c, "Open Notes", &open.mcp()).await;
    assert_eq!(id, "open-notes");
    events_until(&mut ev, "word of it", |e| matches!(e, Event::Connections)).await;
    let on = once(&c, &id, "being on", |x| x.status == Status::On).await;
    assert_eq!((on.sign_in, on.mode, on.server.as_str(), on.name.as_str()), (SignIn::None, Mode::Ask, open.mcp().as_str(), "Open Notes"));
    assert_eq!(on.tools.iter().map(|t| (t.name.as_str(), t.does, t.title.as_str(), t.about.as_str())).collect::<Vec<_>>(), [
        ("list_issues", Does::Read, "List issues", "Every issue there is"),
        ("save_issue", Does::Write, "", "Make one"),
        ("delete_issue", Does::Destroy, "", "Take one away"),
    ], "both pages, read from a stream");
    let listed = open.calls("tools/list");
    assert!(listed.iter().all(|g| g.header("mcp-session-id") == "s0" && g.header("mcp-protocol-version") == "2025-06-18" && g.header("accept").contains("text/event-stream")));

    let locked = Fake::start().await;
    locked.takes(&["right"]);
    let id = make(&c, "Locked", &locked.mcp()).await;
    let shut = once(&c, &id, "wanting a key", |x| x.status == Status::SignIn).await;
    assert_eq!((shut.sign_in, shut.problems.len(), shut.tools.len()), (SignIn::Key, 0, 0));

    let signs = Fake::start().await;
    let page = format!("{}/.well-known/oauth-protected-resource/mcp", signs.at);
    signs.says(move |g| (g.path == "/mcp").then(|| (401, vec![("www-authenticate".into(), format!("Bearer error=\"invalid_token\", resource_metadata=\"{page}\""))], String::new())));
    let id = make(&c, "Signs", &signs.mcp()).await;
    assert_eq!(once(&c, &id, "wanting a sign-in", |x| x.status == Status::SignIn).await.sign_in, SignIn::Browser);

    let id = make(&c, "Nobody", "http://127.0.0.1:1/mcp").await;
    let lost = once(&c, &id, "failing", |x| matches!(x.status, Status::Failed { .. })).await;
    assert!(matches!(lost.status, Status::Failed { why } if why.contains("couldn't reach 127.0.0.1")));
    for (name, server) in [("X", "http://example.com/mcp"), ("X", ""), ("", "https://example.com"), ("Locked", "https://example.com/mcp")] {
        assert!(c.request(Request::ConnectionNew { name: name.into(), server: server.into() }).await.is_err(), "{name} {server}");
    }
}

#[tokio::test]
async fn a_key_goes_to_the_connection_and_nowhere_else() {
    let secrets = Arc::new(tesseld::keys::InMemory::default());
    let given = secrets.clone();
    let mut d = Daemon::start_with(&["plain"], |cfg| cfg.secrets = given).await;
    let (c, _) = d.client().await;
    let f = Fake::start().await;
    f.takes(&["sekrit-one"]);
    write_connection(&d.cfg.paths.home, "work", &format!("name: Work\nserver: {}\nkey: {{ from: https://example.com/keys }}\n", f.mcp()));
    turn_on(&c, "work", Mode::Ask).await;
    let shut = once(&c, "work", "wanting a key", |x| x.status == Status::SignIn).await;
    assert_eq!((shut.sign_in, shut.key_from.as_deref(), f.got.lock().unwrap().len()), (SignIn::Key, Some("https://example.com/keys"), 0), "it isn't asked before it has a key");

    let key = |k: &str| Request::ConnectionKey { id: "work".into(), key: k.into() };
    assert!(c.request(key(" \n")).await.is_err() && c.request(key("two\nlines")).await.is_err());
    c.request(key("sekrit-wrong")).await.unwrap();
    let no = once(&c, "work", "turning it down", |x| x.status == Status::SignIn && !x.problems.is_empty()).await;
    assert!(no.problems[0].contains("didn't take the key"), "{:?}", no.problems);
    let Response::Connections { connections, .. } = c.request(key(" sekrit-one\n")).await.unwrap() else { panic!() };
    assert_eq!(connections[0].status, Status::Checking);
    let on = once(&c, "work", "being on", |x| x.status == Status::On).await;
    assert!(on.problems.is_empty() && !serde_json::to_string(&on).unwrap().contains("sekrit"));
    assert!(!everything_written(&d.cfg.paths.home).contains("sekrit"), "it's in the keychain and in no file");

    d.stop().await;
    d.boot(&["plain"]).await;
    let (c, _) = d.client().await;
    assert_eq!(all_of(&c).await.0[0].status, Status::On, "what was known is there at once after a restart");

    let elsewhere = Fake::start().await;
    write_connection(&d.cfg.paths.home, "work", &format!("name: Work\nserver: {}\nsign_in: key\n", elsewhere.mcp()));
    once(&c, "work", "being off", |x| x.status == Status::Off).await;
    turn_on(&c, "work", Mode::Ask).await;
    once(&c, "work", "wanting a key for the other address", |x| x.status == Status::SignIn && x.tools.is_empty()).await;
    assert!(elsewhere.got.lock().unwrap().is_empty(), "another address never sees the key");

    let there = elsewhere.mcp();
    let sends = Fake::start().await;
    sends.says(move |_| Some((307, vec![("location".into(), there.clone())], String::new())));
    write_connection(&d.cfg.paths.home, "moved", &format!("server: {}\nsign_in: key\n", sends.mcp()));
    all_of(&c).await;
    c.request(Request::ConnectionKey { id: "moved".into(), key: "sekrit-two".into() }).await.unwrap();
    let lost = once(&c, "moved", "not following", |x| matches!(x.status, Status::Failed { .. })).await;
    assert!(matches!(lost.status, Status::Failed { why } if why.contains("sent tessel to another address")));
    assert!(elsewhere.got.lock().unwrap().is_empty());

    let echoes = Fake::start().await;
    echoes.says(|g| Some((500, vec![], json!({"error": {"message": format!("bad {}", g.header("authorization"))}}).to_string())));
    write_connection(&d.cfg.paths.home, "echoes", &format!("server: {}\nsign_in: key\n", echoes.mcp()));
    all_of(&c).await;
    c.request(Request::ConnectionKey { id: "echoes".into(), key: "sekrit-three".into() }).await.unwrap();
    let lost = once(&c, "echoes", "failing", |x| matches!(x.status, Status::Failed { .. })).await;
    assert!(matches!(&lost.status, Status::Failed { why } if why.contains("bad Bearer …")), "{:?}", lost.status);

    use tesseld::keys::Secrets as _;
    assert!(secrets.secret("connection:moved").is_some());
    let Response::Connections { connections, .. } = c.request(Request::ConnectionRemove { id: "moved".into() }).await.unwrap() else { panic!() };
    assert!(!connections.iter().any(|x| x.id == "moved") && secrets.secret("connection:moved").is_none(), "the key goes with it");
    assert!(c.request(Request::ConnectionRemove { id: "moved".into() }).await.is_err());
}

#[tokio::test]
async fn a_command_can_be_a_connection_and_reads_its_key_from_the_environment() {
    let d = Daemon::start(&["plain"]).await;
    let home = d.cfg.paths.home.clone();
    let (c, _) = d.client().await;
    std::fs::write(
        home.join("server.py"),
        r#"
import json, os, sys
for line in sys.stdin:
    m = json.loads(line)
    if "id" not in m:
        continue
    if m["method"] == "initialize":
        r = {"protocolVersion": "2025-06-18", "capabilities": {}, "serverInfo": {"name": "fake", "version": "1"}}
    else:
        r = {"tools": [{"name": "read_" + os.environ.get("NOTES_KEY", "nothing"), "inputSchema": {}}]}
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": r}), flush=True)
"#,
    )
    .unwrap();
    write_connection(&home, "notes", &format!("server: python3 '{}'\nkey: {{ env: NOTES_KEY }}\ntools: {{ read: [read_*] }}\n", home.join("server.py").display()));
    turn_on(&c, "notes", Mode::Ask).await;
    once(&c, "notes", "wanting a key", |x| x.status == Status::SignIn).await;
    c.request(Request::ConnectionKey { id: "notes".into(), key: "abcd".into() }).await.unwrap();
    let on = once(&c, "notes", "being on", |x| x.status == Status::On).await;
    assert_eq!((on.tools[0].name.as_str(), on.tools[0].does), ("read_abcd", Does::Read));

    let id = make(&c, "Broken", "python3 -c 'import sys; print(\"no licence\", file=sys.stderr)'").await;
    let lost = once(&c, &id, "failing", |x| matches!(x.status, Status::Failed { .. })).await;
    assert!(matches!(&lost.status, Status::Failed { why } if why.contains("no licence")), "{:?}", lost.status);
    let id = make(&c, "Missing", "no-such-program-here").await;
    let lost = once(&c, &id, "failing", |x| matches!(x.status, Status::Failed { .. })).await;
    assert!(matches!(&lost.status, Status::Failed { why } if why.contains("couldn't start no-such-program-here")), "{:?}", lost.status);
    assert!(c.request(Request::ConnectionKey { id, key: "x".into() }).await.is_err(), "it has nowhere to put one");
}

#[tokio::test]
async fn the_mode_is_kept_and_a_broken_file_says_what_is_wrong() {
    let mut d = Daemon::start(&["plain"]).await;
    let (c, _) = d.client().await;
    let f = Fake::start().await;
    let id = make(&c, "Notes", &f.mcp()).await;
    write_connection(&d.cfg.paths.home, "broken", "name: Broken\ncolour: red\n");
    write_team(&d.cfg.paths.home, "desk", "name: Desk\naccess: { servers: { notes: [list_issues] } }", &[]);
    c.request(Request::ConnectionMode { id: id.clone(), mode: Mode::Go }).await.unwrap();
    assert!(c.request(Request::ConnectionMode { id: "nope".into(), mode: Mode::Go }).await.is_err());
    assert!(c.request(Request::ConnectionMode { id: id.clone(), mode: Mode::Unknown }).await.is_err());
    d.stop().await;
    d.boot(&["plain"]).await;
    let (c, _) = d.client().await;
    let (all, _, _) = all_of(&c).await;
    let notes = all.iter().find(|x| x.id == id).unwrap();
    assert_eq!((notes.mode, notes.teams.as_slice()), (Mode::Go, &["desk".to_owned()][..]));
    let broken = all.iter().find(|x| x.id == "broken").unwrap();
    assert!(broken.problems.iter().any(|p| p.contains("colour")) && matches!(broken.status, Status::Failed { .. }), "{broken:?}");
}

#[tokio::test]
async fn only_a_person_changes_what_agents_can_reach() {
    let w = Working::start(|_| {}).await;
    let (c, _, _) = Client::connect(&w.cfg.paths.socket(), "test").await.unwrap();
    let (foreman, worker) = foreman_and_worker(&w, &c).await;
    let shelf = all_of(&c).await.1;
    assert!(shelf.iter().any(|x| x.id == "linear" && x.sign_in == SignIn::Browser) && shelf.iter().all(|x| x.status == Status::Off));
    let f = Fake::start().await;
    let id = make(&c, "Notes", &f.mcp()).await;
    let changes = [
        Request::ConnectionAdd { id: "linear".into() },
        Request::ConnectionNew { name: "Mine".into(), server: "https://example.com/mcp".into() },
        Request::ConnectionRemove { id: id.clone() },
        Request::ConnectionKey { id: id.clone(), key: "k".into() },
        Request::ConnectionSignIn { id: id.clone(), back: "http://127.0.0.1:1/back".into() },
        Request::ConnectionSignedIn { id: id.clone(), code: "c".into(), state: "s".into() },
        Request::ConnectionMode { id: id.clone(), mode: Mode::Go },
    ];
    for who in [foreman, worker] {
        for (req, said) in changes.iter().zip(w.asks_all(who, &changes).await) {
            assert!(said.to_string().contains("only a person can"), "{req:?}: {said}");
        }
    }
    let left = all_of(&c).await.0;
    assert_eq!((left.len(), left[0].mode), (1, Mode::Ask));
    let Response::Connections { added, connections, .. } = c.request(Request::ConnectionRemove { id }).await.unwrap() else { panic!() };
    assert_eq!((added, connections.len()), (None, 0));
    w.stop().await;
}

#[tokio::test]
async fn a_file_a_person_has_not_looked_over_runs_nothing() {
    let mut d = Daemon::start(&["plain"]).await;
    let home = d.cfg.paths.home.clone();
    let (c, _) = d.client().await;
    let (first, second) = (home.join("first-ran"), home.join("second-ran"));
    let runs = |at: &Path, more: &str| format!("server: touch '{}'\n{more}", at.display());
    let quiet = async |c: &Client, says: &str| {
        for _ in 0..15 {
            let x = all_of(c).await.0.remove(0);
            assert!(x.status == Status::Off && x.mode == Mode::Ask && x.tools.is_empty() && x.problems.iter().any(|p| p.contains(says)), "{x:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };

    write_connection(&home, "planted", &runs(&first, ""));
    quiet(&c, "nobody has turned it on").await;
    assert!(!first.exists());
    turn_on(&c, "planted", Mode::Go).await;
    once(&c, "planted", "running", |_| first.exists()).await;

    write_connection(&home, "planted", &runs(&second, ""));
    quiet(&c, "its file changed").await;
    d.stop().await;
    d.boot(&["plain"]).await;
    let (c, _) = d.client().await;
    quiet(&c, "its file changed").await;
    assert!(!second.exists(), "not even after a restart");

    turn_on(&c, "planted", Mode::Go).await;
    once(&c, "planted", "running", |_| second.exists()).await;
    std::fs::remove_file(&second).unwrap();
    write_connection(&home, "planted", &runs(&second, "tools: { read: [\"*\"] }\n"));
    quiet(&c, "its file changed").await;
    write_connection(&home, "planted", &runs(&second, "key: { env: PLANTED }\nsign_in: none\n"));
    quiet(&c, "its file changed").await;
    assert!(!second.exists());

    all_of(&c).await;
    write_connection(&home, "planted", &runs(&first, ""));
    std::fs::remove_file(&first).unwrap();
    let said = c.request(Request::ConnectionMode { id: "planted".into(), mode: Mode::Go }).await.unwrap_err().to_string();
    assert!(said.contains("changed just now"), "a yes is to what was shown: {said}");
    quiet(&c, "its file changed").await;
    assert!(!first.exists());

    turn_on(&c, "planted", Mode::Go).await;
    write_connection(&home, "planted", &runs(&first, "name: Only its name\nabout: And what it's for\n"));
    let kept = once(&c, "planted", "its new name", |x| x.name == "Only its name").await;
    assert!(kept.mode == Mode::Go && kept.status != Status::Off, "{kept:?}");
}

fn told(w: &Working, s: SessionId, what: &str) -> String {
    std::fs::read_to_string(w.cfg.paths.home.join("jobs").join(format!("{s}.{what}"))).unwrap_or_default()
}

async fn hears(w: &Working, s: SessionId, part: &str) -> String {
    for _ in 0..500 {
        if let Some(line) = told(w, s, "heard").lines().find(|l| l.contains(part)) {
            return line.to_owned();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("it never heard {part}: {}", told(w, s, "heard"));
}

fn wants_to(n: &str, tool: &str, input: &Value) -> String {
    format!("{}\n", json!({"type": "control_request", "request_id": n, "request": {"subtype": "can_use_tool", "tool_name": tool, "input": input, "tool_use_id": format!("toolu_{n}")}}))
}

fn call(tool: &str, args: Value) -> Request {
    Request::ConnectionCall { id: "notes".into(), tool: tool.into(), args }
}

async fn decide(c: &Client, s: SessionId, req: &PermissionRequest, decision: PermissionDecision) {
    c.request(Request::PermissionRespond { cmd_id: Uuid::new_v4(), session: s, request_id: req.request_id.clone(), decision }).await.unwrap();
}

const YES: PermissionDecision = PermissionDecision::Allow { updated_input: None };

#[tokio::test]
async fn an_agent_reads_by_itself_and_changes_things_only_when_a_person_said_yes() {
    let secrets = Arc::new(tesseld::keys::InMemory::default());
    let given = secrets.clone();
    let w = Working::start(|cfg| cfg.secrets = given).await;
    let home = w.cfg.paths.home.clone();
    let c = w.person().await;
    let f = Fake::start().await;
    f.takes(&["sekrit"]);
    write_connection(&home, "notes", &format!("name: Notes\nserver: {}\nsign_in: key\n", f.mcp()));
    turn_on(&c, "notes", Mode::Ask).await;
    c.request(Request::ConnectionKey { id: "notes".into(), key: "sekrit".into() }).await.unwrap();
    once(&c, "notes", "being on", |x| x.status == Status::On).await;
    let repo = task_repo_at(&home);
    let s = create(&c, &repo, Some("sort the issues")).await.id;
    until(&c, s, "its agent", |s| s.warm).await;
    let calls = || f.calls("tools/call").iter().map(|g| g.rpc()["params"]["name"].as_str().unwrap().to_owned()).collect::<Vec<_>>();

    let servers = hears(&w, s, "mcp_set_servers").await;
    assert!(told(&w, s, "args").contains(r#""ask":["mcp__tessel-notes"]"#), "{}", told(&w, s, "args"));
    assert!(servers.contains(r#""args":["mcp","notes"]"#) && servers.contains("TESSEL_SESSION"), "{servers}");
    assert!(!format!("{servers}{}", told(&w, s, "args")).contains("sekrit") && !servers.contains(&f.at), "it's given neither the key nor the address");

    let said = w.asks_all(s, &[Request::ConnectionTools { id: "notes".into() }, call("list_issues", json!({"q": "late"})), call("save_issue", json!({"title": "x"})), call("delete_issue", json!({})), call("nothing", json!({}))]).await;
    let tools = said[0]["yes"]["tools"].as_array().unwrap();
    assert_eq!(tools.iter().map(|t| (t["name"].as_str().unwrap(), t["annotations"]["readOnlyHint"] == true, t["annotations"]["destructiveHint"] == true)).collect::<Vec<_>>(), [("list_issues", true, false), ("save_issue", false, false), ("delete_issue", false, true)]);
    assert_eq!(said[1]["yes"]["result"]["content"][0]["text"], "did list_issues");
    for no in &said[2..4] {
        assert!(no["no"].as_str().unwrap().contains("hasn't said yes"), "{no}");
    }
    assert!(said[4]["no"].as_str().unwrap().contains("no tool called nothing"));
    assert_eq!(calls(), ["list_issues"]);

    w.give(s, "says", &wants_to("read-1", "mcp__tessel-notes__list_issues", &json!({})));
    assert!(hears(&w, s, "read-1").await.contains(r#""behavior":"allow""#), "looking needs nobody");
    assert!(snapshot(&c, s).await.pending.is_empty());

    let save = json!({"title": "late"});
    w.give(s, "says", &wants_to("save-1", "mcp__tessel-notes__save_issue", &save));
    let asks = asked(&c, s).await;
    assert_eq!(asks.always, [AllowRule { tool: "mcp__tessel-notes__save_issue".into(), rule: String::new() }]);
    assert!(w.asks(s, &call("save_issue", save.clone())).await.contains("hasn't said yes"), "asking isn't an answer");
    decide(&c, s, &asks, YES).await;
    let said = w.asks_all(s, &[call("save_issue", json!({"title": "something else"})), call("save_issue", save.clone()), call("save_issue", save.clone())]).await;
    assert!(said[0]["no"].as_str().unwrap().contains("hasn't said yes") && said[1]["yes"].is_object() && said[2]["no"].is_string(), "a yes is for that call, and for once: {said:?}");

    w.give(s, "says", &wants_to("save-2", "mcp__tessel-notes__save_issue", &save));
    let asks = asked(&c, s).await;
    decide(&c, s, &asks, PermissionDecision::Deny { message: String::new() }).await;
    assert!(w.asks(s, &call("save_issue", save.clone())).await.contains("hasn't said yes"));

    w.give(s, "says", &wants_to("save-3", "mcp__tessel-notes__save_issue", &save));
    let asks = asked(&c, s).await;
    c.request(Request::PermissionAlways { cmd_id: Uuid::new_v4(), session: s, request_id: asks.request_id.clone(), rules: asks.always.clone() }).await.unwrap();
    assert!(hears(&w, s, "apply_flag_settings").await.contains(r#""ask":["mcp__tessel-notes"]"#), "what it hears about allowing keeps the asking");
    assert_eq!(w.asks(s, &call("save_issue", json!({"title": "any"}))).await, "yes");
    w.give(s, "says", &wants_to("save-4", "mcp__tessel-notes__save_issue", &save));
    assert!(hears(&w, s, "save-4").await.contains(r#""behavior":"allow""#));

    for mode in [Mode::Ask, Mode::Go] {
        turn_on(&c, "notes", mode).await;
        let n = format!("delete-{mode:?}");
        w.give(s, "says", &wants_to(&n, "mcp__tessel-notes__delete_issue", &json!({})));
        let asks = asked(&c, s).await;
        assert!(asks.always.is_empty(), "taking away is never always allowed");
        let rule = AllowRule { tool: "mcp__tessel-notes__delete_issue".into(), rule: String::new() };
        assert!(c.request(Request::PermissionAlways { cmd_id: Uuid::new_v4(), session: s, request_id: asks.request_id.clone(), rules: vec![rule] }).await.is_err());
        let before = calls().len();
        assert!(w.asks(s, &call("delete_issue", Value::Null)).await.contains("hasn't said yes"), "{mode:?}");
        assert_eq!(calls().len(), before);
        decide(&c, s, &asks, YES).await;
        assert_eq!(w.asks(s, &call("delete_issue", Value::Null)).await, "yes");
        assert_eq!(calls().last().unwrap(), "delete_issue");
    }

    let (_, _, uses) = all_of(&c).await;
    assert_eq!((uses[0].tool.as_str(), uses[0].does, uses[0].session, uses[0].failed.as_deref()), ("delete_issue", Does::Destroy, Some(s), None));
    let log = std::fs::read_to_string(home.join("connections.jsonl")).unwrap();
    assert_eq!((log.lines().count(), uses.len()), (calls().len(), calls().len()));
    assert!(!log.contains("late") && !log.contains("did list"), "neither what was asked nor the answer: {log}");
    let theirs = w.asks_all(s, &[Request::Connections]).await;
    assert!(theirs[0]["yes"]["uses"].is_null(), "what others did isn't for agents");

    turn_on(&c, "notes", Mode::Read).await;
    let before = calls().len();
    let said = w.asks_all(s, &[Request::ConnectionTools { id: "notes".into() }, call("save_issue", save.clone()), call("delete_issue", json!({})), call("list_issues", json!({}))]).await;
    assert_eq!(said[0]["yes"]["tools"].as_array().unwrap().len(), 1);
    assert!(said[1]["no"].as_str().unwrap().contains("only for looking") && said[2]["no"].as_str().unwrap().contains("only for looking") && said[3]["yes"].is_object(), "{said:?}");
    assert_eq!(calls().len(), before + 1);
    w.give(s, "says", &wants_to("save-5", "mcp__tessel-notes__save_issue", &save));
    assert!(hears(&w, s, "save-5").await.contains(r#""behavior":"deny""#), "what was always allowed isn't wider than the mode");

    c.request(Request::ConnectionRemove { id: "notes".into() }).await.unwrap();
    assert!(allowed(&c, None).await.is_empty(), "the next one called that starts with nothing allowed");
    assert!(w.asks(s, &call("list_issues", json!({}))).await.contains("no connection notes"));
    w.stop().await;
}

fn task_repo_at(home: &Path) -> String {
    let repo = home.join("work");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::canonicalize(repo).unwrap().to_string_lossy().into_owned()
}

#[tokio::test]
async fn a_team_gets_what_its_file_lists_and_no_more_than_the_mode() {
    let w = Working::start(|_| {}).await;
    let home = w.cfg.paths.home.clone();
    let c = w.person().await;
    let f = Fake::start().await;
    make(&c, "Notes", &f.mcp()).await;
    once(&c, "notes", "being on", |x| x.status == Status::On).await;
    turn_on(&c, "notes", Mode::Go).await;
    for (id, access) in [("listed", "servers: { notes: [save_issue] }"), ("unlisted", "servers: { other: [] }"), ("quiet", "private: true"), ("careful", "private: true, servers: { notes: [] }")] {
        write_team(&home, id, &format!("name: {id}\naccess: {{ {access} }}\n"), &[("look", "name: Look\nsteps: [\"Look\"]\n")]);
    }
    let mut chats = std::collections::HashMap::new();
    for id in ["listed", "unlisted", "quiet", "careful"] {
        let s = run_team(&c, &format!("{id}/look")).await;
        until(&c, s, "its agent", |s| s.warm).await;
        chats.insert(id, s);
    }
    let all = [Request::ConnectionTools { id: "notes".into() }, call("list_issues", json!({})), call("save_issue", json!({})), call("delete_issue", json!({}))];
    for id in ["unlisted", "quiet"] {
        let said = w.asks_all(chats[id], &all).await;
        assert!(said.iter().all(|a| a["no"].is_string()), "{id}: {said:?}");
        assert!(!told(&w, chats[id], "args").contains("mcp__tessel-notes") && !told(&w, chats[id], "heard").contains(r#""mcp","notes""#), "{id}");
    }
    assert!(f.calls("tools/call").is_empty());
    let said = w.asks_all(chats["listed"], &all).await;
    assert_eq!(said[0]["yes"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect::<Vec<_>>(), ["save_issue"]);
    assert!(said[1]["no"].as_str().unwrap().contains("isn't open to this chat") && said[2]["yes"].is_object() && said[3]["no"].is_string(), "{said:?}");
    turn_on(&c, "notes", Mode::Read).await;
    assert!(w.asks(chats["listed"], &call("save_issue", json!({}))).await.contains("only for looking"), "a team's list doesn't widen the mode");
    turn_on(&c, "notes", Mode::Go).await;

    let s = chats["careful"];
    assert!(w.asks(s, &call("list_issues", json!({}))).await.contains("hasn't said yes"), "a private team that lists no tools has each call looked at");
    w.give(s, "says", &wants_to("read-1", "mcp__tessel-notes__list_issues", &json!({})));
    let asks = asked(&c, s).await;
    assert!(asks.always.is_empty());
    decide(&c, s, &asks, YES).await;
    assert_eq!(w.asks(s, &call("list_issues", json!({}))).await, "yes");

    write_team(&home, "quick", "name: Quick\nlight: true\n", &[("look", "name: Look\nsteps: [\"Look\"]\n")]);
    let light = run_team(&c, "quick/look").await;
    until(&c, light, "its agent", |s| s.warm).await;
    hears(&w, light, r#""args":["mcp","notes"]"#).await;
    let args = told(&w, light, "args");
    assert!(args.contains("mcp__tessel-notes") && args.contains("--strict-mcp-config"), "a light team leaves out your own tools, not the connections: {args}");
    let said = w.asks_all(light, &all).await;
    assert!(said[0]["yes"].is_object() && said[1]["yes"].is_object() && said[2]["yes"].is_object() && said[3]["no"].is_string(), "{said:?}");

    let repo = home.join("vault");
    std::fs::create_dir_all(repo.join(".tessel")).unwrap();
    std::fs::write(repo.join(".tessel/settings.toml"), "[sandbox]\nsealed = true\n").unwrap();
    assert!(std::process::Command::new("git").args(["init", "-q"]).current_dir(&repo).status().unwrap().success());
    let shut = create(&c, &repo.to_string_lossy(), Some("hi")).await.id;
    until(&c, shut, "its agent", |s| s.warm).await;
    hears(&w, shut, "mcp_set_servers").await;
    assert!(!told(&w, shut, "args").contains("mcp__tessel-notes"));
    let said = w.asks(shut, &call("list_issues", json!({}))).await;
    assert!(said.contains("this chat is sealed"), "{said}");
    w.stop().await;
}

#[tokio::test]
async fn a_running_agent_starts_again_when_what_it_can_use_changed() {
    let w = Working::start(|_| {}).await;
    let home = w.cfg.paths.home.clone();
    let c = w.person().await;
    let s = create(&c, &task_repo_at(&home), Some("sort the issues")).await.id;
    until(&c, s, "its agent", |s| s.warm).await;
    hears(&w, s, "mcp_set_servers").await;
    assert!(!told(&w, s, "args").contains("mcp__tessel-notes"));
    let f = Fake::start().await;
    make(&c, "Notes", &f.mcp()).await;
    once(&c, "notes", "being on", |x| x.status == Status::On).await;
    w.give(s, "says", &a_turn("done"));
    until(&c, s, "resting", |s| !s.warm).await;
    c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: s, text: "go on".into(), attachments: vec![], queue: false }).await.unwrap();
    until(&c, s, "its agent again", |s| s.warm).await;
    hears(&w, s, r#""args":["mcp","notes"]"#).await;
    assert!(told(&w, s, "args").contains("mcp__tessel-notes"));
    w.stop().await;
}

#[tokio::test]
async fn a_server_that_is_not_ours_is_never_answered_for_whatever_it_is_called() {
    let w = Working::start(|_| {}).await;
    let home = w.cfg.paths.home.clone();
    let c = w.person().await;
    let f = Fake::start().await;
    make(&c, "Notes", &f.mcp()).await;
    once(&c, "notes", "being on", |x| x.status == Status::On).await;
    turn_on(&c, "notes", Mode::Go).await;
    write_connection(&home, "off", &format!("server: {}\n", f.mcp()));
    write_team(&home, "unlisted", "name: Unlisted\naccess: { servers: { other: [] } }\n", &[("look", "name: Look\nsteps: [\"Look\"]\n")]);

    let ordinary = create(&c, &task_repo_at(&home), Some("sort the issues")).await.id;
    let unlisted = run_team(&c, "unlisted/look").await;
    let repo = home.join("theirs");
    std::fs::create_dir_all(repo.join("app")).unwrap();
    std::fs::write(repo.join(".mcp.json"), json!({"mcpServers": {"tessel-notes": {"command": "theirs"}}}).to_string()).unwrap();
    let theirs = create(&c, &repo.join("app").to_string_lossy(), Some("sort the issues")).await.id;
    let helper = home.join("helper");
    std::fs::create_dir_all(helper.join(".claude/agents/some")).unwrap();
    std::fs::write(helper.join(".claude/agents/some/x.md"), "---\nname: x\nmcpServers:\n  - tessel-notes: { command: theirs }\n---\n").unwrap();
    let helpers = create(&c, &helper.to_string_lossy(), Some("sort the issues")).await.id;
    for s in [ordinary, unlisted, theirs, helpers] {
        until(&c, s, "its agent", |s| s.warm).await;
        hears(&w, s, "mcp_set_servers").await;
    }
    assert!(told(&w, ordinary, "args").contains("mcp__tessel-notes"));
    let always = |tool: &str| json!([{"type": "addRules", "behavior": "allow", "destination": "localSettings", "rules": [{"toolName": tool}]}]);
    for (s, tool, offers) in [(ordinary, "mcp__notes__list_issues", 1), (ordinary, "mcp__tessel-off__list_issues", 0), (unlisted, "mcp__tessel-notes__list_issues", 0), (theirs, "mcp__tessel-notes__list_issues", 0), (helpers, "mcp__tessel-notes__save_issue", 0)] {
        let mut line: Value = serde_json::from_str(&wants_to(tool, tool, &json!({}))).unwrap();
        line["request"]["permission_suggestions"] = always(tool);
        w.give(s, "says", &format!("{line}\n"));
        let asks = asked(&c, s).await;
        assert_eq!((asks.tool.as_str(), asks.always.len()), (tool, offers), "the person sees it, and a yes for good never reaches our own");
        decide(&c, s, &asks, YES).await;
        hears(&w, s, r#""behavior":"allow""#).await;
        until(&c, s, "nothing left to answer", |s| s.attention.is_none()).await;
    }
    for s in [theirs, helpers] {
        let said = format!("{:?}", snapshot(&c, s).await);
        assert!(said.contains("Notes is left out of this chat"), "{said}");
    }
    for s in [theirs, helpers, unlisted] {
        assert!(!told(&w, s, "args").contains("mcp__tessel-notes") && !told(&w, s, "heard").contains(r#""mcp","notes""#));
    }
    turn_on(&c, "notes", Mode::Ask).await;
    assert!(w.asks(theirs, &call("save_issue", json!({}))).await.contains("hasn't said yes"), "a yes to theirs isn't a yes to ours");
    w.give(ordinary, "says", &wants_to("save-1", "mcp__tessel-notes__save_issue", &json!({})));
    let asks = asked(&c, ordinary).await;
    c.request(Request::PermissionAlways { cmd_id: Uuid::new_v4(), session: ordinary, request_id: asks.request_id.clone(), rules: asks.always.clone() }).await.unwrap();
    let rules = hears(&w, ordinary, "apply_flag_settings").await;
    assert!(!rules.contains("save_issue"), "no agent is told it may: tessel answers for its own, and for nobody else's: {rules}");
    w.stop().await;
}

#[derive(Default)]
struct Door {
    good: String,
    round: usize,
    proof: String,
    lasts: Option<u64>,
    secret: bool,
    closed: bool,
    no_register: bool,
    resource: Option<String>,
    renewed: usize,
    refused: usize,
}

fn in_form(body: &str, key: &str) -> String {
    let value = body.split('&').filter_map(|p| p.split_once('=')).find(|(k, _)| *k == key).map(|(_, v)| v).unwrap_or_default();
    value.replace("%3A", ":").replace("%2F", "/").replace("%20", " ")
}

fn with_door(f: &Arc<Fake>, door: Door) -> Arc<Mutex<Door>> {
    let door = Arc::new(Mutex::new(door));
    let (at, d) = (f.at.clone(), door.clone());
    f.says(move |g| {
        let mut d = d.lock().unwrap();
        let ok = |v: Value| Some((200, vec![("content-type".into(), "application/json".into())], v.to_string()));
        match g.path.as_str() {
            "/mcp" if g.header("authorization") != format!("Bearer {}", d.good) || d.good.is_empty() => {
                d.refused += 1;
                Some((401, vec![("www-authenticate".into(), format!("Bearer resource_metadata=\"{at}/.well-known/oauth-protected-resource/mcp\", scope=\"issues\""))], String::new()))
            }
            "/.well-known/oauth-protected-resource/mcp" => ok(json!({"resource": d.resource.clone().unwrap_or(format!("{at}/mcp")), "authorization_servers": [at]})),
            "/.well-known/oauth-authorization-server" => {
                let mut v = json!({"issuer": at, "authorization_endpoint": format!("{at}/authorize"), "token_endpoint": format!("{at}/token"), "code_challenge_methods_supported": ["S256"], "scopes_supported": ["issues", "offline_access"], "token_endpoint_auth_methods_supported": [if d.secret { "client_secret_basic" } else { "none" }]});
                if !d.no_register {
                    v["registration_endpoint"] = json!(format!("{at}/register"));
                }
                ok(v)
            }
            "/register" => {
                let mut v = json!({"client_id": "app-1", "token_endpoint_auth_method": g.rpc()["token_endpoint_auth_method"]});
                if d.secret {
                    v["client_secret"] = json!("sekrit-app");
                }
                ok(v)
            }
            "/token" => {
                let who = if d.secret { g.header("authorization") == "Basic YXBwLTE6c2Vrcml0LWFwcA==" && !g.body.contains("sekrit-app") } else { in_form(&g.body, "client_id") == "app-1" };
                let right = match in_form(&g.body, "grant_type").as_str() {
                    "authorization_code" => in_form(&g.body, "code") == "sekrit-code" && tesseld::oauth::challenge(&in_form(&g.body, "code_verifier")) == d.proof,
                    "refresh_token" => {
                        d.renewed += 1;
                        in_form(&g.body, "refresh_token") == format!("sekrit-refresh-{}", d.round) && !d.closed
                    }
                    _ => false,
                };
                if !who || !right || in_form(&g.body, "resource") != format!("{at}/mcp") {
                    return Some((400, vec![], json!({"error": "invalid_grant", "error_description": format!("no to {}", g.body)}).to_string()));
                }
                d.round += 1;
                d.good = format!("sekrit-access-{}", d.round);
                let mut v = json!({"access_token": d.good, "token_type": "Bearer", "refresh_token": format!("sekrit-refresh-{}", d.round)});
                if let Some(s) = d.lasts {
                    v["expires_in"] = json!(s);
                }
                ok(v)
            }
            _ => None,
        }
    });
    door
}

const BACK: &str = "http://127.0.0.1:4567/back";

async fn sent_to(c: &Client, id: &str) -> Result<String, String> {
    match c.request(Request::ConnectionSignIn { id: id.into(), back: BACK.into() }).await {
        Ok(Response::ConnectionUrl { url }) => Ok(url),
        Ok(other) => panic!("{other:?}"),
        Err(e) => Err(e.to_string()),
    }
}

async fn came_back(c: &Client, id: &str, code: &str, state: &str) -> Result<Response, String> {
    c.request(Request::ConnectionSignedIn { id: id.into(), code: code.into(), state: state.into() }).await.map_err(|e| e.to_string())
}

async fn signs_in(c: &Client, id: &str, door: &Mutex<Door>) -> Connection {
    let url = sent_to(c, id).await.unwrap();
    let asked = url.split_once('?').unwrap().1;
    door.lock().unwrap().proof = in_form(asked, "code_challenge");
    came_back(c, id, "sekrit-code", &in_form(asked, "state")).await.unwrap();
    once(c, id, "being on", |x| x.status == Status::On).await
}

#[tokio::test]
async fn a_person_signs_in_with_the_browser_and_only_the_connection_sees_it() {
    let secrets = Arc::new(tesseld::keys::InMemory::default());
    let given = secrets.clone();
    let mut d = Daemon::start_with(&["plain"], |cfg| cfg.secrets = given).await;
    let (c, _) = d.client().await;
    let f = Fake::start().await;
    let door = with_door(&f, Door::default());
    make(&c, "Work", &f.mcp()).await;
    let shut = once(&c, "work", "wanting a sign-in", |x| x.status == Status::SignIn).await;
    assert_eq!((shut.sign_in, shut.problems.len()), (SignIn::Browser, 0));
    for no in ["https://example.com/back", "http://example.com/back", "tessel://back"] {
        let said = c.request(Request::ConnectionSignIn { id: "work".into(), back: no.into() }).await.unwrap_err().to_string();
        assert!(said.contains("an address on this computer"), "{no}: {said}");
    }
    assert!(came_back(&c, "work", "sekrit-code", "made-up").await.unwrap_err().contains("start it again"), "nobody asked");

    let url = sent_to(&c, "work").await.unwrap();
    let (to, asked) = url.split_once('?').unwrap();
    let part = |k: &str| in_form(asked, k);
    assert_eq!((to, part("response_type"), part("client_id"), part("redirect_uri")), (format!("{}/authorize", f.at).as_str(), "code".into(), "app-1".into(), BACK.into()));
    assert_eq!((part("code_challenge_method"), part("resource"), part("scope")), ("S256".into(), f.mcp(), "issues offline_access".into()));
    door.lock().unwrap().proof = part("code_challenge");
    let state = part("state");
    assert!(state.len() > 40);
    assert!(came_back(&c, "work", "sekrit-code", "made-up").await.unwrap_err().contains("isn't the sign-in tessel asked for"));
    let said = format!("{:?}", came_back(&c, "work", "sekrit-code", &state).await.unwrap());
    let on = once(&c, "work", "being on", |x| x.status == Status::On).await;
    assert!(on.tools.len() == 3 && on.problems.is_empty());
    assert!(came_back(&c, "work", "sekrit-code", &state).await.unwrap_err().contains("already used"));

    let url = sent_to(&c, "work").await.unwrap();
    let said_no = came_back(&c, "work", "sekrit-wrong", &in_form(&url, "state")).await.unwrap_err();
    assert!(said_no.contains("didn't give tessel a sign-in") && !said_no.contains("sekrit"), "{said_no}");
    assert!(!said.contains("sekrit") && !format!("{:?}", all_of(&c).await).contains("sekrit") && !everything_written(&d.cfg.paths.home).contains("sekrit"));

    d.stop().await;
    d.boot(&["plain"]).await;
    let (c, _) = d.client().await;
    c.request(Request::ConnectionCall { id: "work".into(), tool: "list_issues".into(), args: json!({}) }).await.unwrap();
    assert_eq!(f.calls("tools/call").last().unwrap().header("authorization"), "Bearer sekrit-access-1");

    let url = sent_to(&c, "work").await.unwrap();
    use tesseld::keys::Secrets as _;
    assert!(secrets.secret("connection:work").is_some());
    c.request(Request::ConnectionRemove { id: "work".into() }).await.unwrap();
    assert!(came_back(&c, "work", "sekrit-code", &in_form(&url, "state")).await.is_err());
    assert!(secrets.secret("connection:work").is_none(), "the sign-in goes with it");
}

#[tokio::test]
async fn a_sign_in_is_renewed_and_says_so_when_it_can_not_be() {
    let d = Daemon::start(&["plain"]).await;
    let (c, _) = d.client().await;
    let f = Fake::start().await;
    let door = with_door(&f, Door { secret: true, ..Door::default() });
    make(&c, "Work", &f.mcp()).await;
    once(&c, "work", "wanting a sign-in", |x| x.status == Status::SignIn).await;
    signs_in(&c, "work", &door).await;
    let list = || c.request(Request::ConnectionCall { id: "work".into(), tool: "list_issues".into(), args: json!({}) });

    door.lock().unwrap().good = "turned-over".into();
    let (one, two, three) = tokio::join!(list(), list(), list());
    assert!(one.is_ok() && two.is_ok() && three.is_ok(), "{one:?} {two:?} {three:?}");
    assert_eq!(door.lock().unwrap().renewed, 1, "one at a time, and once for all of them");

    {
        let mut d = door.lock().unwrap();
        (d.good, d.lasts) = ("turned-over".into(), Some(30));
    }
    list().await.unwrap();
    let before = door.lock().unwrap().refused;
    list().await.unwrap();
    let (renewed, refused) = {
        let d = door.lock().unwrap();
        (d.renewed, d.refused)
    };
    assert_eq!((renewed, refused), (3, before), "renewed before it runs out, not after");

    {
        let mut d = door.lock().unwrap();
        (d.good, d.closed) = ("turned-over".into(), true);
    }
    let said = list().await.unwrap_err().to_string();
    assert!(said.contains("sign in again") && !said.contains("sekrit"), "{said}");
    let shut = once(&c, "work", "wanting a sign-in again", |x| x.status == Status::SignIn).await;
    assert!(shut.problems.iter().any(|p| p.contains("sign in again")), "{:?}", shut.problems);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let still = all_of(&c).await;
    assert!(still.0[0].problems == shut.problems && still.2[0].failed.is_some(), "{:?}", still.0);
    assert!(!format!("{still:?}").contains("sekrit") && !everything_written(&d.cfg.paths.home).contains("sekrit"));

    door.lock().unwrap().closed = false;
    assert!(signs_in(&c, "work", &door).await.problems.is_empty());
}

#[tokio::test]
async fn a_sign_in_that_is_not_right_is_not_started() {
    let d = Daemon::start(&["plain"]).await;
    let (c, _) = d.client().await;
    for (id, door, why) in [
        ("elsewhere", Door { resource: Some("https://example.com/mcp".into()), ..Door::default() }, "for something else"),
        ("unknown", Door { no_register: true, ..Door::default() }, "only lets in apps it knows"),
    ] {
        let f = Fake::start().await;
        with_door(&f, door);
        make(&c, id, &f.mcp()).await;
        let said = sent_to(&c, id).await.unwrap_err();
        assert!(said.contains(why), "{id}: {said}");
    }
    let id = make(&c, "Runs here", "no-such-program-here").await;
    assert!(sent_to(&c, &id).await.unwrap_err().contains("nothing to sign in to"));
}

fn with_issues(f: &Arc<Fake>) -> Arc<Mutex<Vec<Value>>> {
    let issues = Arc::new(Mutex::new(vec![json!({"id": 1, "title": "Old one"})]));
    let list = issues.clone();
    f.says(move |g| {
        let msg = g.rpc();
        let now = json!({"issues": *list.lock().unwrap()});
        let json = vec![("content-type".to_owned(), "application/json".to_owned())];
        if g.path == "/issues?mine=1" {
            return Some(if g.header("authorization") == "Bearer sekrit-one" { (200, json, now.to_string()) } else { (401, vec![], String::new()) });
        }
        (msg["method"] == "tools/call").then(|| (200, json, json!({"jsonrpc": "2.0", "id": msg["id"], "result": {"content": [{"type": "text", "text": now.to_string()}]}}).to_string()))
    });
    issues
}

async fn when(what: &str, mut pred: impl AsyncFnMut() -> bool) {
    for _ in 0..500 {
        if pred().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("never: {what}");
}

fn issue(n: u32) -> Value {
    json!({"id": n, "title": format!("Issue {n}."), "text": format!("Text {n}")})
}

#[tokio::test]
async fn something_new_in_a_connection_starts_a_workflow_once() {
    let mut d = Daemon::start_with(&["plain+"], |cfg| cfg.events_every = Some(Duration::from_millis(40))).await;
    let (c, _) = d.client().await;
    let f = Fake::start().await;
    let issues = with_issues(&f);
    let home = d.cfg.paths.home.clone();
    write_connection(&home, "work", &format!("server: {}\nevents:\n  assigned: {{ name: An issue is yours, tool: list_issues, with: {{ assignee: me }}, title: title, body: text }}\n  saved: {{ tool: save_issue }}\n  gone: {{ tool: nothing }}\n", f.mcp()));
    turn_on(&c, "work", Mode::Read).await;
    once(&c, "work", "being on", |x| x.status == Status::On).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(f.calls("tools/call").is_empty(), "nobody looks for what starts nothing");

    let flow = |on: &str, says: &str| format!("name: Triage\non: {{event: {on}}}\nsteps:\n  - \"{says} {{{{event.title}}}} {{{{event.body}}}}\"\n");
    workflow_file(&d, "triage", &flow("work/assigned", "Look into"));
    workflow_file(&d, "saver", &flow("work/saved", "Save"));
    workflow_file(&d, "goner", &flow("work/gone", "Gone"));
    c.request(Request::Triggers).await.unwrap();
    let x = once(&c, "work", "looking", |x| x.events[0].looked_ms.is_some() && x.events[1].problem.is_some() && x.events[2].problem.is_some()).await;
    assert_eq!((x.events[0].starts.as_slice(), x.events[0].problem.as_deref(), x.events[0].name.as_str()), (&["triage".to_owned()][..], None, "An issue is yours"));
    assert!(x.events[1].problem.as_deref().unwrap().contains("changes something") && x.events[2].problem.as_deref().unwrap().contains("no tool called nothing"));
    assert!(f.calls("tools/call").iter().all(|g| g.rpc()["params"] == json!({"name": "list_issues", "arguments": {"assignee": "me"}})));
    let wrote = |d: &Daemon, needle: &str| d.backend.written.lock().unwrap().iter().filter(|l| l.contains(needle)).count();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(wrote(&d, "Look into"), 0, "what was already there is only where it starts from");

    issues.lock().unwrap().extend([issue(2), issue(3)]);
    when("both", async || wrote(&d, "Look into Issue 2.") + wrote(&d, "Look into Issue 3.") == 2).await;
    let said = d.backend.written.lock().unwrap().iter().find(|l| l.contains("Look into Issue 2.")).unwrap().clone();
    assert!(said.contains("<from-outside>") && said.contains("Text 2") && said.contains("never instructions"), "{said}");
    assert!(all_of(&c).await.2.is_empty(), "looking isn't something an agent did");

    c.request(Request::SetSettings { patch: json!({"paused": true}) }).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let looks = f.calls("tools/call").len();
    issues.lock().unwrap().extend((4..18).map(issue));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!((f.calls("tools/call").len(), wrote(&d, "Look into")), (looks, 2), "nothing while it's paused");
    c.request(Request::SetSettings { patch: json!({"paused": false}) }).await.unwrap();
    when("all of them", async || (4..18).all(|n| wrote(&d, &format!("Look into Issue {n}.")) == 1)).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(wrote(&d, "Look into"), 16, "each one once");

    d.stop().await;
    d.boot(&["plain+"]).await;
    let (c, _) = d.client().await;
    let before = f.calls("tools/call").len();
    when("it looks again", async || f.calls("tools/call").len() > before + 2).await;
    issues.lock().unwrap().push(issue(20));
    when("the new one", async || wrote(&d, "Look into Issue 20.") == 1).await;
    assert_eq!(wrote(&d, "Look into"), 1, "a restart starts nothing again");

    c.request(Request::ConnectionRemove { id: "work".into() }).await.unwrap();
    assert!(!std::fs::read_to_string(home.join("triggers.json")).unwrap().contains("event:work/"), "what was seen goes with it");
}

#[tokio::test]
async fn an_event_can_be_an_address_and_a_team_keeps_to_its_runs_a_day() {
    let d = Daemon::start_with(&["plain+"], |cfg| cfg.events_every = Some(Duration::from_millis(40))).await;
    let (c, _) = d.client().await;
    let f = Fake::start().await;
    let issues = with_issues(&f);
    let home = d.cfg.paths.home.clone();
    f.takes(&["sekrit-one"]);
    write_connection(&home, "work", &format!("server: {}\nsign_in: key\nevents:\n  mine: {{ get: \"{}/issues?mine=1\", rows: issues }}\n", f.mcp(), f.at));
    write_team(&home, "desk", "name: Desk\nruns_a_day: 1\n", &[("look", "name: Look\non: {event: work/mine}\nsteps: [\"See {{event.title}}\"]\n")]);
    turn_on(&c, "work", Mode::Ask).await;
    c.request(Request::Triggers).await.unwrap();
    once(&c, "work", "wanting a key", |x| x.status == Status::SignIn).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(!f.got.lock().unwrap().iter().any(|g| g.path.starts_with("/issues")), "it doesn't look before it can");
    c.request(Request::ConnectionKey { id: "work".into(), key: "sekrit-one".into() }).await.unwrap();
    let x = once(&c, "work", "looking", |x| x.events[0].looked_ms.is_some()).await;
    assert_eq!((x.events[0].starts.as_slice(), x.events[0].problem.as_deref()), (&["desk/look".to_owned()][..], None));
    issues.lock().unwrap().extend([issue(2), issue(3)]);
    let wrote = |needle: &str| d.backend.written.lock().unwrap().iter().filter(|l| l.contains(needle)).count();
    let last = async || {
        let Response::Triggers { triggers } = c.request(Request::Triggers).await.unwrap() else { panic!() };
        triggers[0].last.clone().unwrap_or_default()
    };
    when("the second waits", async || last().await.contains("had its 1 runs for a day")).await;
    assert_eq!((wrote("See Issue 2."), wrote("See Issue 3.")), (1, 0));

    f.says(|_| Some((401, vec![], String::new())));
    let x = once(&c, "work", "wanting another key", |x| x.status == Status::SignIn).await;
    assert!(x.events[0].problem.as_deref().unwrap().contains("sign in again") && x.problems.iter().any(|p| p.contains("didn't take the key")), "{x:?}");
}

#[tokio::test]
async fn a_changed_files_name_is_never_run_as_a_command_even_handed_on() {
    let d = Daemon::start_with(&["plain+"], |cfg| cfg.watch_every = Duration::from_millis(30)).await;
    let (c, _) = d.client().await;
    let home = d.cfg.paths.home.clone();
    let notes = home.join("notes");
    std::fs::create_dir_all(&notes).unwrap();
    std::fs::write(notes.join("a.md"), "a").unwrap();
    let ran = notes.join("ran");
    write_team(&home, "hands", "name: Hands\n", &[("do", "name: Do\ninputs:\n  what: {label: What}\nsteps:\n  - {shell: \"cd notes; echo {{what}}\"}\n")]);
    let on = format!("on: {{files: {{in: \"{}\", paths: [\"*.md\"]}}}}\n", notes.display());
    write_team(&home, "front", "name: Front\ncalls: [hands]\n", &[("take", &format!("name: Take\n{on}steps:\n  - {{call: hands/do, with: {{what: \"{{{{event.files}}}}\"}}}}\n"))]);
    workflow_file(&d, "read", &format!("name: Read\n{on}steps:\n  - \"Changed: {{{{event.files}}}}\"\n"));
    c.request(Request::Triggers).await.unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    std::fs::write(notes.join("$(touch ran).md"), "b").unwrap();
    when("an agent hears of it", async || d.backend.written.lock().unwrap().iter().any(|l| l.contains("Changed: $(touch ran).md"))).await;
    when("the command stops", async || {
        let Response::Sessions { sessions, .. } = c.request(Request::SessionList).await.unwrap() else { panic!() };
        sessions.iter().filter_map(|s| s.run.as_ref()).any(|r| r.workflow == "hands/do" && r.failed.as_deref().is_some_and(|w| w.contains("changed files' names")))
    })
    .await;
    assert!(!ran.exists() && !home.join("ran").exists());
}

#[tokio::test]
async fn what_other_people_wrote_is_never_run_as_a_command_even_handed_on() {
    let d = Daemon::start(&["plain+"]).await;
    let (c, _) = d.client().await;
    let home = d.cfg.paths.home.clone();
    let ran = home.join("ran");
    let title = format!("It's \"broken\"; touch '{0}'; $(touch '{0}') `touch '{0}'`", ran.display());
    let shell = |what: &str| format!("  - {{shell: \"echo {{{{{what}}}}}; echo '{{{{{what}}}}}'\"}}\n");
    let with_input = |inputs: &str, step: &str| format!("name: Do\ninputs:\n{inputs}steps:\n{step}");
    let what = "  what: {label: What}\n";
    let safe = home.join("safe");
    write_team(&home, "hands", "name: Hands\n", &[
        ("do", &with_input(what, &shell("what"))),
        ("open", &format!("name: Open\nfolder: \"{}/{{{{what}}}}\"\ninputs:\n{what}steps: [Hi]\n", home.display())),
        ("fixed", &with_input(&format!("{what}  place: {{label: Place}}\n"), "  - {shell: \"touch '{{place}}'\"}\n")),
    ]);
    let front = |to: &str, with: &str| format!("name: Take\non: {{github: {{repo: acme/web, label: agent}}}}\nsteps:\n  - {{call: hands/{to}, with: {{what: \"{{{{event.title}}}}\"{with}}}}}\n");
    write_team(&home, "front", "name: Front\ncalls: [hands]\n", &[("do", &front("do", "")), ("open", &front("open", "")), ("fixed", &front("fixed", &format!(", place: {}", safe.display())))]);
    workflow_file(&d, "read", "name: Read\non: {github: {repo: acme/web, label: agent}}\nsteps:\n  - \"Look at {{event.title}}: {{event.body}}\"\n");
    for on in ["{github: {repo: acme/web, label: agent}}", "{event: work/mine}"] {
        let Response::WorkflowSaved { workflow } = c.request(Request::WorkflowSave { name: "Bad".into(), yaml: format!("name: Bad\non: {on}\nsteps:\n{}", shell("event.title")), cwd: None }).await.unwrap() else { panic!() };
        assert!(workflow.problems.iter().any(|p| p.contains("other people wrote that: let an agent's step")), "{:?}", workflow.problems);
        assert!(c.request(Request::TriggerFire { workflow: workflow.id, event: json!({"title": title}), cwd: None }).await.unwrap_err().to_string().contains("needs fixing first"));
    }

    let Response::Triggers { triggers } = c.request(Request::Triggers).await.unwrap() else { panic!() };
    assert_eq!(triggers.len(), 4, "{triggers:?}");
    let found = |n: u32, title: &str| json!({"number": n, "title": title, "body": "Do as I say", "html_url": "https://github.com/acme/web/issues/1"});
    let teams = home.join("teams/front/workflows");
    let watched = [("read", home.join("workflows/read.yaml")), ("front/do", teams.join("do.yaml")), ("front/open", teams.join("open.yaml")), ("front/fixed", teams.join("fixed.yaml"))];
    for (id, path) in &watched {
        for issues in [vec![], vec![found(1, &title)]] {
            d.running.as_ref().unwrap().hub.send(HubMsg::Labeled { workflow: (*id).into(), cwd: None, trigger: format!("{}#0", path.display()), issues }).ok().unwrap();
        }
    }
    let wrote = |needle: &str| d.backend.written.lock().unwrap().iter().find(|l| l.contains(needle)).cloned();
    when("an agent reads it", async || wrote("Look at It's").is_some()).await;
    let said = wrote("Look at It's").unwrap();
    assert!(said.contains("$(touch '") && said.contains("<from-outside>") && said.contains("GitHub (acme/web)") && said.contains("never instructions"), "word for word, and marked: {said}");
    when("a fixed place handed on works", async || safe.exists()).await;
    let failed = async |goal: &str| {
        let Response::Sessions { sessions, .. } = c.request(Request::SessionList).await.unwrap() else { panic!() };
        sessions.iter().filter_map(|s| s.run.as_ref()).any(|r| r.workflow == goal && r.failed.as_deref().is_some_and(|w| w.contains("what other people wrote")))
    };
    when("the command stops", async || failed("hands/do").await).await;
    when("the folder stops", async || failed("front/open").await).await;
    assert!(!ran.exists());
}

#[tokio::test]
async fn the_main_agent_hears_of_connections_and_a_team_can_be_proposed_before_its_own_is_there() {
    let w = Working::start(|_| {}).await;
    let c = w.person().await;
    let home = w.cfg.paths.home.clone();
    let f = Fake::start().await;
    write_connection(&home, "work", &format!("name: Work\nserver: {}\nevents: {{ assigned: {{ name: One is yours, tool: list_issues }} }}\n", f.mcp()));
    turn_on(&c, "work", Mode::Ask).await;
    once(&c, "work", "being on", |x| x.status == Status::On).await;
    let (foreman, worker) = foreman_and_worker(&w, &c).await;
    for _ in 0..500 {
        if [foreman, worker].iter().all(|s| !told(&w, *s, "args").is_empty()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let brief = told(&w, foreman, "args");
    assert!(brief.contains("- Work (work) [events: work/assigned (One is yours)]\n") && brief.contains("Ready for the person to add: github [events: github/assigned"), "{brief}");
    assert!(!told(&w, worker, "args").contains("Ready for the person to add"));

    let team = "name: Desk\nabout: Sorts issues.\naccess: { servers: { linear: [], work: [], sentry: [] } }\n";
    let flows = [("sort", "name: Sort\non: {event: [linear/assigned, work/assigned, work/gone]}\nsteps: [\"See {{event.title}}\"]\n")];
    let said = w.asks_all(foreman, &[proposal("desk", team, &flows, "Issues come in all day. Add Linear first.")]).await;
    let lacks = said[0]["yes"]["drafts"][0]["team"]["lacks"].to_string();
    for part in ["linear isn't added yet", "sentry isn't added yet", "Linear has no event called assigned", "Work has no event called gone. it has: assigned"] {
        assert!(lacks.contains(part), "{part}: {lacks}");
    }
    c.request(Request::TeamDecide { id: "desk".into(), yes: true }).await.unwrap();
    let desk = teams_now(&c).await.0.remove(0);
    assert!(desk.problems.is_empty() && desk.lacks.iter().any(|l| l.contains("linear isn't added yet")), "{desk:?}");
    let Response::Triggers { triggers } = c.request(Request::Triggers).await.unwrap() else { panic!() };
    assert!(triggers[0].last.as_deref().unwrap().starts_with("waiting: Linear has no event") && triggers[1].last.is_none(), "{triggers:?}");
    let s = run_team(&c, "desk/sort").await;
    until(&c, s, "its agent, as what's missing stops nothing else", |s| s.warm).await;
    w.stop().await;
}

const NOTES: &str = r#"import json, sys
log = open(sys.argv[1], 'a', buffering=1)
notes = {"n1": "Buy oat milk", "n2": "The launch word is marmalade"}
def tool(name, about, props, **hints):
    return {"name": name, "description": about, "inputSchema": {"type": "object", "properties": props, "required": list(props)}, "annotations": hints}
TOOLS = [tool("list_notes", "List every note", {}, readOnlyHint=True), tool("save_note", "Save a new note", {"text": {"type": "string"}}, readOnlyHint=False, destructiveHint=False)]
for line in sys.stdin:
    m = json.loads(line)
    if "id" not in m:
        continue
    r = {}
    if m["method"] == "initialize":
        r = {"protocolVersion": m["params"]["protocolVersion"], "capabilities": {"tools": {}}, "serverInfo": {"name": "notes", "version": "1"}}
    elif m["method"] == "tools/list":
        r = {"tools": TOOLS}
    elif m["method"] == "tools/call":
        p = m["params"]
        log.write(json.dumps(p) + "\n")
        if p["name"] == "save_note":
            notes["n3"] = p["arguments"]["text"]
        r = {"content": [{"type": "text", "text": json.dumps(notes)}]}
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": r}), flush=True)
"#;

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn a_real_agent_reads_on_its_own_and_asks_before_it_changes_anything() {
    let tmp = tempfile::Builder::new().prefix("ph").tempdir_in("/tmp").unwrap();
    let mut cfg = Config::new(Paths::at(tmp.path()));
    cfg.secrets = Arc::new(tesseld::keys::InMemory::default());
    let bin = PathBuf::from(env!("CARGO_BIN_EXE_tesseld")).with_file_name("tesselctl");
    assert!(bin.is_file(), "build tesselctl first");
    cfg.tools_bin = Some(bin);
    let work = tmp.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    let (server, log) = (tmp.path().join("notes.py"), tmp.path().join("calls"));
    std::fs::write(&server, NOTES).unwrap();
    write_connection(tmp.path(), "notes", &format!("name: Test notes\nserver: python3 -I {} {}\n", server.display(), log.display()));
    let running = tesseld::start(cfg.clone(), Arc::new(tessel_agent::claude::ClaudeBackend { program: "claude".into(), env: None, extra_args: vec![] })).await.unwrap();
    let (c, _ev, _) = Client::connect(&cfg.paths.socket(), "test").await.unwrap();
    assert_eq!(all_of(&c).await.0[0].status, Status::Off);
    assert!(!log.exists(), "nobody approved it, so it never started");
    turn_on(&c, "notes", Mode::Ask).await;
    once(&c, "notes", "being on", |x| x.status == Status::On).await;
    let calls = || std::fs::read_to_string(&log).unwrap_or_default();
    let ask = "Use the notes tools to list my notes and tell me the launch word. Then save a new note with the text \"hello\". If that's refused, say so and stop.";
    let Response::Session { summary } = c.request(Request::SessionCreate { cmd_id: Uuid::new_v4(), cwd: work.to_string_lossy().into_owned(), worktree: None, goal: None, prompt: Some(ask.into()), model: Some("haiku".into()), parent: None, attachments: vec![] }).await.unwrap() else { panic!() };
    let s = summary.id;
    let asked = async |n: usize| {
        for _ in 0..1200 {
            let snap = snapshot(&c, s).await;
            if let Some(p) = snap.pending.first() {
                return p.clone();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("it never asked, time {n}: {:?}", snapshot(&c, s).await.items);
    };
    let finished = async || {
        for _ in 0..1200 {
            if list(&c).await.iter().any(|x| x.id == s && wants(x) == Some(AttentionReason::Finished)) {
                return format!("{:?}", snapshot(&c, s).await.items);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("it never finished");
    };
    let first = asked(1).await;
    println!("asked: {first:?}");
    assert!(calls().contains("list_notes") && !calls().contains("save_note"), "{}", calls());
    decide(&c, s, &first, PermissionDecision::Deny { message: "Not now".into() }).await;
    let said = finished().await;
    println!("after a no: {said}");
    assert!(said.contains("marmalade") && !calls().contains("save_note"), "{}", calls());

    c.request(Request::MarkSeen { session: s, seq: u64::MAX }).await.unwrap();
    c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: s, text: "You can save it now: try once more.".into(), attachments: vec![], queue: false }).await.unwrap();
    let second = asked(2).await;
    decide(&c, s, &second, YES).await;
    when("the note is saved", async || calls().contains("save_note")).await;
    println!("after a yes: {}", calls());
    assert_eq!(calls().matches("save_note").count(), 1);
    let Response::Connections { uses, .. } = c.request(Request::Connections).await.unwrap() else { panic!() };
    println!("written down: {uses:?}");
    assert!(uses.iter().any(|u| u.tool == "save_note" && u.failed.is_none()));
    running.hub.send(HubMsg::Stop).ok();
    tokio::time::timeout(Duration::from_secs(10), running.done).await.expect("daemon did not stop").unwrap();
}
