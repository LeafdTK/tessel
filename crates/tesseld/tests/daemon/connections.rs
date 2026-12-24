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
