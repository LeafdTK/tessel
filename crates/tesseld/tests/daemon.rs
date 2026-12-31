//! the daemon end to end: a real socket, real clients, real storage, and a
//! stand-in agent replaying recorded claude sessions.

use tessel_agent::recording::{self, Dir, RecLine};
use tessel_agent::replay::ReplayBackend;
use tessel_client::{Client, Events};
use tessel_proto::*;
use tesseld::hub::{Config, HubMsg};
use tesseld::paths::Paths;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use uuid::Uuid;

#[path = "daemon/connections.rs"]
mod connections;

fn fixture(name: &str) -> Vec<RecLine> {
    if name.contains('>') {
        return name
            .split('>')
            .enumerate()
            .flat_map(|(n, part)| {
                let mut recs: Vec<RecLine> = fixture(part).into_iter().filter(|r| r.dir != Dir::Meta).collect();
                if !recs.iter().any(|r| r.dir == Dir::In) {
                    recs.insert(0, RecLine { dir: Dir::In, t: 0, line: "".into() });
                }
                for r in recs.iter_mut() {
                    if let Some(l) = r.line.as_str() {
                        r.line = l.replace("msg_", &format!("msg_p{n}_")).replace("toolu_", &format!("toolu_p{n}_")).into();
                    }
                }
                recs
            })
            .collect();
    }
    if name == "late" {
        let first: Vec<RecLine> = fixture("plain>plain");
        let result = first.iter().position(|r| r.text().is_some_and(|l| l.contains("\"type\":\"result\""))).unwrap();
        let second = first.iter().rposition(|r| r.dir == Dir::In).unwrap();
        let mut recs = first[..result].to_vec();
        recs.push(first[second].clone());
        recs.push(first[result].clone());
        recs.extend(first[second + 1..].iter().cloned());
        return recs;
    }
    if let Some((secs, base)) = name.strip_prefix("limit:").and_then(|n| n.split_once(':')) {
        let reset = (now_ms() / 1000) as i64 + secs.parse::<i64>().unwrap();
        return fixture(base)
            .into_iter()
            .map(|mut r| {
                let Some(mut v) = r.line.as_str().filter(|_| r.dir == Dir::Out).and_then(|l| serde_json::from_str::<serde_json::Value>(l).ok()) else { return r };
                if v["type"] == "rate_limit_event" {
                    v["rate_limit_info"]["status"] = "rejected".into();
                    v["rate_limit_info"]["resetsAt"] = reset.into();
                } else if v["type"] == "result" {
                    v["is_error"] = true.into();
                    v["result"] = "You've hit your limit".into();
                }
                r.line = v.to_string().into();
                r
            })
            .collect();
    }
    if name == "helper" {
        let says = |text: &str, n: &str| -> Vec<RecLine> {
            let mut recs = fixture(&format!("say:{text}"));
            for r in &mut recs {
                if let Some(l) = r.line.as_str() {
                    r.line = l.replace("msg_", &format!("msg_{n}_")).into();
                }
            }
            recs
        };
        let at = |t: u64, v: serde_json::Value| RecLine { dir: Dir::Out, t, line: v.to_string().into() };
        let mut recs = says("Still reading: I'll write it when it comes back.", "a");
        for r in &mut recs {
            r.t = 0;
        }
        let result = recs.iter().position(|r| r.text().is_some_and(|l| l.contains("\"type\":\"result\""))).unwrap();
        recs.insert(result, at(0, serde_json::json!({"type": "system", "subtype": "task_started", "task_id": "h1", "description": "Read the law", "is_backgrounded": true, "task_type": "local_agent"})));
        recs.push(at(200, serde_json::json!({"type": "system", "subtype": "task_updated", "task_id": "h1", "patch": {"status": "completed"}})));
        let mut woken = says("One month, says article 12.", "b");
        woken.retain(|r| !r.text().is_some_and(|l| l.contains("\"type\":\"user\"")));
        for r in &mut woken {
            r.t = 400;
        }
        recs.extend(woken);
        return recs;
    }
    if let Some(text) = name.strip_prefix("say:") {
        let quoted = |t: &str| serde_json::to_string(t).unwrap().trim_matches('"').to_owned();
        return fixture("plain")
            .into_iter()
            .map(|mut r| {
                if let Some(l) = r.line.as_str().filter(|l| l.contains("\"type\":\"assistant\"")) {
                    r.line = serde_json::Value::String(l.replace("hi there here, ready when you are", &quoted(text)));
                }
                r
            })
            .collect();
    }
    recording::load(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../tessel-agent/tests/fixtures").join(format!("{name}.jsonl"))).unwrap()
}

struct Daemon {
    cfg: Config,
    backend: Arc<ReplayBackend>,
    running: Option<tesseld::Running>,
    _tmp: Option<tempfile::TempDir>,
}

fn ports_of_its_own() -> u16 {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    41000 + ((std::process::id() * 97 + n * 3) % 790 * 10) as u16
}

impl Daemon {
    async fn start(fixtures: &[&str]) -> Self {
        Self::start_with(fixtures, |_| {}).await
    }

    async fn start_with(fixtures: &[&str], tweak: impl FnOnce(&mut Config)) -> Self {
        // short path: unix socket paths are capped at ~104 bytes.
        let tmp = tempfile::Builder::new().prefix("ph").tempdir_in("/tmp").unwrap();
        let mut cfg = Config::new(Paths::at(tmp.path()));
        cfg.secrets = Arc::new(tesseld::keys::InMemory::default());
        cfg.tick = Duration::from_millis(20);
        cfg.page_linger = Duration::from_millis(200);
        cfg.ports_from = ports_of_its_own();
        cfg.apps = tmp.path().join("apps");
        cfg.projects = tmp.path().join("projects");
        cfg.disk = |_| (200_000_000_000, 500_000_000_000);
        cfg.github = format!("file://{}/github", tmp.path().display());
        std::fs::write(cfg.paths.settings(), r#"{"land": "main"}"#).unwrap();
        static STARTED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let apart = (std::process::id() * 61 + STARTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) * 7) % 500;
        let held: std::collections::BTreeMap<String, u16> = (0..apart as u16).map(|n| (format!("/held/{n}"), 41000 + n * 10)).collect();
        std::fs::write(cfg.paths.home.join("ports.json"), serde_json::to_string(&held).unwrap()).unwrap();
        tweak(&mut cfg);
        let mut d = Self { cfg, backend: Arc::new(ReplayBackend::new(vec![fixture("plain")])), running: None, _tmp: Some(tmp) };
        d.boot(fixtures).await;
        d
    }

    /// (re)start the daemon on the same home with a fresh stand-in agent.
    async fn boot(&mut self, fixtures: &[&str]) {
        let again = fixtures.iter().any(|f| f.ends_with('+'));
        let mut replay = ReplayBackend::new(fixtures.iter().map(|f| fixture(f.trim_end_matches(['+', '~']))).collect());
        if fixtures.iter().any(|f| f.ends_with('~')) {
            replay = replay.paced(Duration::from_millis(300));
        }
        self.backend = Arc::new(if again { replay.again() } else { replay });
        // a daemon that has just stopped can still hold its lock for a moment;
        // a restart waits for it, as a client starting one does.
        let mut tries = 0;
        loop {
            match tesseld::start(self.cfg.clone(), self.backend.clone()).await {
                Ok(r) => break self.running = Some(r),
                Err(e) if tries < 100 && e.to_string().contains("already running") => {
                    tries += 1;
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(e) => panic!("{e}"),
            }
        }
    }

    async fn stop(&mut self) {
        let running = self.running.take().unwrap();
        running.hub.send(HubMsg::Stop).ok();
        tokio::time::timeout(Duration::from_secs(5), running.done).await.expect("daemon did not stop").unwrap();
    }

    async fn client(&self) -> (Client, Events) {
        let (c, ev, _) = Client::connect(&self.cfg.paths.socket(), "test").await.unwrap();
        (c, ev)
    }

    fn cwd(&self) -> String {
        self.cfg.paths.home.to_string_lossy().into_owned()
    }

    fn written(&self) -> Vec<serde_json::Value> {
        self.backend.written.lock().unwrap().iter().map(|l| serde_json::from_str(l).unwrap()).collect()
    }
}

async fn create(c: &Client, cwd: &str, prompt: Option<&str>) -> SessionSummary {
    let req = Request::SessionCreate {
        cmd_id: Uuid::new_v4(), cwd: cwd.into(), worktree: None, goal: None, prompt: prompt.map(str::to_owned), model: None, parent: None, attachments: vec![]
    };
    match c.request(req).await.unwrap() {
        Response::Session { summary } => summary,
        other => panic!("{other:?}"),
    }
}

async fn subscribe(c: &Client, summary: bool, detail: Option<SessionId>) -> (Option<Vec<SessionSummary>>, Option<SessionSnapshot>) {
    match c.request(Request::Subscribe { summary, detail, tail: 1000 }).await.unwrap() {
        Response::Subscribed { sessions, detail } => (sessions, detail),
        other => panic!("{other:?}"),
    }
}

async fn list(c: &Client) -> Vec<SessionSummary> {
    match c.request(Request::SessionList).await.unwrap() {
        Response::Sessions { sessions } => sessions,
        other => panic!("{other:?}"),
    }
}

/// poll the daemon until a session's summary satisfies `pred`.
async fn until(c: &Client, id: SessionId, what: &str, pred: impl Fn(&SessionSummary) -> bool) -> SessionSummary {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let all = list(c).await;
        let s = all.iter().find(|s| s.id == id);
        if let Some(s) = s
            && pred(s)
        {
            return s.clone();
        }
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for: {what}. last: {s:?}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// read events until one satisfies `pred`; everything read is returned.
/// the next envelope on a raw client queue (terminal bytes skipped).
async fn recv_env(rx: &mut mpsc::Receiver<tesseld::server::Out>) -> Option<Envelope> {
    loop {
        match rx.recv().await? {
            tesseld::server::Out::Env(e) => return Some(e),
            tesseld::server::Out::Term(..) => continue,
        }
    }
}

async fn events_until(ev: &mut Events, what: &str, mut pred: impl FnMut(&Event) -> bool) -> Vec<Event> {
    let mut seen = Vec::new();
    loop {
        let e = tokio::time::timeout(Duration::from_secs(5), ev.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for: {what}. saw {} events", seen.len()))
            .expect("connection closed");
        let hit = pred(&e);
        seen.push(e);
        if hit {
            return seen;
        }
    }
}

fn wants(s: &SessionSummary) -> Option<AttentionReason> {
    s.attention.as_ref().map(|a| a.reason)
}

async fn snapshot(c: &Client, id: SessionId) -> SessionSnapshot {
    subscribe(c, false, Some(id)).await.1.unwrap()
}

fn tool_statuses(snap: &SessionSnapshot) -> Vec<(String, ToolStatus)> {
    snap.items.iter().filter_map(|i| match &i.body { ItemBody::Tool { tool, status, .. } => Some((tool.clone(), *status)), _ => None }).collect()
}

// ---- handshake ------------------------------------------------------------------

#[tokio::test]
async fn nothing_works_before_hello_and_a_wrong_version_is_refused_with_a_reason() {
    use tessel_proto::frame::{Decoder, KIND_JSON, encode};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let d = Daemon::start(&["plain"]).await;
    let mut stream = tokio::net::UnixStream::connect(d.cfg.paths.socket()).await.unwrap();
    let mut decoder = Decoder::new();
    let ask = async |stream: &mut tokio::net::UnixStream, decoder: &mut Decoder, id: u64, req: Request| -> Envelope {
        let json = serde_json::to_vec(&Envelope::Req { id, req }).unwrap();
        stream.write_all(&encode(KIND_JSON, &json).unwrap()).await.unwrap();
        let mut buf = [0u8; 4096];
        loop {
            if let Some(f) = decoder.next_frame().unwrap() {
                return serde_json::from_slice(&f.payload).unwrap();
            }
            let n = stream.read(&mut buf).await.unwrap();
            assert!(n > 0, "daemon hung up");
            decoder.push(&buf[..n]);
        }
    };

    let r = ask(&mut stream, &mut decoder, 1, Request::SessionList).await;
    assert!(matches!(r, Envelope::Res { id: 1, err: Some(RpcError { code: ErrorCode::NotReady, .. }), .. }), "{r:?}");

    let hello = |major| Request::Hello { proto_major: major, proto_minor: 0, build: "x".into(), client: "raw".into(), auth: None, packs: false };
    let r = ask(&mut stream, &mut decoder, 2, hello(PROTO_MAJOR + 1)).await;
    let Envelope::Res { err: Some(e), .. } = r else { panic!("{r:?}") };
    assert_eq!(e.code, ErrorCode::VersionMismatch);
    assert!(e.message.contains(&format!("{PROTO_MAJOR}.{PROTO_MINOR}")), "should say what the daemon speaks: {}", e.message);

    // still not ready after a refused hello.
    let r = ask(&mut stream, &mut decoder, 3, Request::SessionList).await;
    assert!(matches!(r, Envelope::Res { err: Some(RpcError { code: ErrorCode::NotReady, .. }), .. }));

    let r = ask(&mut stream, &mut decoder, 4, hello(PROTO_MAJOR)).await;
    assert!(matches!(r, Envelope::Res { ok: Some(Response::Welcome { .. }), .. }), "{r:?}");
    let r = ask(&mut stream, &mut decoder, 5, Request::SessionList).await;
    assert!(matches!(r, Envelope::Res { ok: Some(Response::Sessions { .. }), .. }));

    // a request from the future gets an error, not a hang or a disconnect.
    let raw = br#"{"t":"req","id":6,"req":{"method":"session_teleport","to":"mars"}}"#;
    stream.write_all(&encode(KIND_JSON, raw).unwrap()).await.unwrap();
    let mut buf = [0u8; 4096];
    let r: Envelope = loop {
        if let Some(f) = decoder.next_frame().unwrap() {
            break serde_json::from_slice(&f.payload).unwrap();
        }
        let n = stream.read(&mut buf).await.unwrap();
        decoder.push(&buf[..n]);
    };
    assert!(matches!(r, Envelope::Res { id: 6, err: Some(RpcError { code: ErrorCode::Invalid, .. }), .. }), "{r:?}");

    // a known request with something new inside it (a newer client's browser act) is answered too,
    // with why: an agent's tool once waited half an hour on one of these.
    let raw = br#"{"t":"req","id":7,"req":{"method":"browser","session":"00000000-0000-0000-0000-000000000001","act":{"act":"teleport"}}}"#;
    stream.write_all(&encode(KIND_JSON, raw).unwrap()).await.unwrap();
    let r: Envelope = loop {
        if let Some(f) = decoder.next_frame().unwrap() {
            break serde_json::from_slice(&f.payload).unwrap();
        }
        let n = stream.read(&mut buf).await.unwrap();
        decoder.push(&buf[..n]);
    };
    let Envelope::Res { id: 7, err: Some(e), .. } = r else { panic!("{r:?}") };
    assert!(e.message.contains("older than the client"), "{}", e.message);
}

#[tokio::test]
async fn only_one_daemon_per_home() {
    let d = Daemon::start(&["plain"]).await;
    let err = tesseld::start(d.cfg.clone(), d.backend.clone()).await.err().expect("a second daemon must be refused");
    assert!(err.to_string().contains("already running"), "{err}");
    // and the first one is unharmed.
    let (c, _) = d.client().await;
    assert!(list(&c).await.is_empty());
}

// ---- the main flow ----------------------------------------------------------------

#[tokio::test]
async fn a_session_runs_blocks_on_a_prompt_and_finishes_once_answered() {
    let d = Daemon::start(&["perm_allow"]).await;
    let (c, mut ev) = d.client().await;
    let (sessions, _) = subscribe(&c, true, None).await;
    assert_eq!(sessions.unwrap().len(), 0);

    let s = create(&c, &d.cwd(), Some("please write the file")).await;
    assert_eq!(s.goal, "please write the file", "the goal defaults to the first prompt");
    assert_eq!(s.worktree, None);

    // it blocks on the prompt, says so, and says what it wants.
    let blocked = until(&c, s.id, "needs permission", |s| s.run_state == RunState::NeedsPermission).await;
    assert_eq!(wants(&blocked), Some(AttentionReason::NeedsPermission));
    assert_eq!(blocked.activity.as_deref(), Some("wants to: running echo tessel-fixture > out.txt"));
    assert!(blocked.warm);

    // the summary stream told us too, without asking.
    events_until(&mut ev, "summary event for the prompt", |e| {
        matches!(e, Event::SessionUpdated { summary } if summary.run_state == RunState::NeedsPermission)
    })
    .await;

    let snap = snapshot(&c, s.id).await;
    assert_eq!(snap.pending.len(), 1);
    assert_eq!(tool_statuses(&snap), [("Bash".into(), ToolStatus::AwaitingPermission)]);
    assert!(matches!(&snap.items[0].body, ItemBody::User { text, .. } if text == "please write the file"));

    let request_id = snap.pending[0].request_id.clone();
    let answer = Request::PermissionRespond {
        cmd_id: Uuid::new_v4(), session: s.id, request_id: request_id.clone(), decision: PermissionDecision::Allow { updated_input: None },
    };
    assert_eq!(c.request(answer.clone()).await.unwrap(), Response::Ack);
    // answering again (a resend) is harmless.
    assert_eq!(c.request(answer).await.unwrap(), Response::Ack);

    let done = until(&c, s.id, "finished", |s| wants(s) == Some(AttentionReason::Finished)).await;
    assert_eq!(done.run_state, RunState::Idle);
    assert!(done.cost_usd > 0.0);
    assert_eq!(done.model.as_deref(), Some("claude-haiku-5-5"));

    let snap = snapshot(&c, s.id).await;
    assert!(snap.pending.is_empty());
    assert_eq!(tool_statuses(&snap), [("Bash".into(), ToolStatus::Ok)]);
    // the reply, then the turn it ended.
    assert!(matches!(&snap.items.last().unwrap().body, ItemBody::Turn { .. }), "a finished turn closes the transcript");
    let reply = snap.items.iter().rev().find(|i| !matches!(i.body, ItemBody::Turn { .. })).unwrap();
    assert!(matches!(&reply.body, ItemBody::Text { text, streaming: false } if text == "done"));
    assert_eq!(snap.items.iter().filter(|i| matches!(i.body, ItemBody::User { .. })).count(), 1, "our message appears once, not once more when echoed");

    // exactly what reached the agent: our message, then one answer.
    let written = d.written();
    assert_eq!(written.len(), 2, "the duplicate answer never reached the agent: {written:?}");
    assert_eq!(written[0]["message"]["content"], "please write the file");
    assert_eq!(written[1]["response"]["request_id"], request_id.0);
    assert_eq!(written[1]["response"]["response"]["behavior"], "allow");

    // every line the agent wrote is in the raw log.
    let raw = std::fs::read_to_string(d.cfg.paths.raw_log(&s.id)).unwrap();
    assert_eq!(raw.lines().count(), recording::out_lines(&fixture("perm_allow")).count());
}

#[tokio::test]
async fn streaming_reaches_a_watching_client_live_and_an_interrupt_stops_it_cleanly() {
    // the recording: an essay streams, the user interrupts part way through.
    let d = Daemon::start(&["interrupt_text"]).await;
    let (c, mut ev) = d.client().await;
    let s = create(&c, &d.cwd(), None).await;
    subscribe(&c, false, Some(s.id)).await;
    c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: s.id, text: "write an essay".into(), attachments: vec![], queue: false }).await.unwrap();

    // text arrives while the turn is still running, not only at the end.
    let mut seen = events_until(&mut ev, "text to start streaming", |e| matches!(e, Event::ItemDelta { .. })).await;
    let mid = until(&c, s.id, "writing", |s| s.run_state == RunState::Working).await;
    assert_eq!(mid.activity.as_deref(), Some("writing"));

    c.request(Request::SessionInterrupt { cmd_id: Uuid::new_v4(), session: s.id }).await.unwrap();
    seen.extend(events_until(&mut ev, "the turn to end", |e| matches!(e, Event::SessionUpdated { summary } if summary.run_state == RunState::Idle)).await);

    let mut streamed = std::collections::HashMap::<ItemId, String>::new();
    for e in &seen {
        if let Event::ItemDelta { item_id, offset, text, .. } = e {
            let buf = streamed.entry(item_id.clone()).or_default();
            assert_eq!(*offset as usize, buf.len(), "a delta arrived out of place");
            buf.push_str(text);
        }
    }
    let (id, text) = streamed.iter().max_by_key(|(_, t)| t.len()).unwrap();
    assert!(text.len() > 200, "the essay streamed: {} bytes", text.len());

    let snap = snapshot(&c, s.id).await;
    let ItemBody::Text { text: stored, streaming } = &snap.items.iter().find(|i| &i.id == id).unwrap().body else { panic!() };
    assert!(!streaming, "nothing is left marked as still writing");
    assert_eq!(stored, text, "what streamed is what is stored");
    assert!(snap.items.iter().any(|i| matches!(&i.body, ItemBody::Notice { level: NoticeLevel::Info, text } if text == "interrupted")));
    assert_eq!(snap.summary.attention, None, "you interrupted it; it does not then nag you");
    assert!(snap.summary.warm, "an interrupt stops the turn, not the agent");
    let written = d.written();
    assert_eq!(written.last().unwrap()["request"]["subtype"], "interrupt");
}

#[tokio::test]
async fn two_clients_agree_and_either_can_answer() {
    let d = Daemon::start(&["perm_allow"]).await;
    let (a, mut a_ev) = d.client().await;
    let s = create(&a, &d.cwd(), Some("go")).await;
    subscribe(&a, true, Some(s.id)).await;
    until(&a, s.id, "needs permission", |s| s.run_state == RunState::NeedsPermission).await;

    // a second client arrives late and sees the same thing.
    let (b, _b_ev) = d.client().await;
    let snap_b = snapshot(&b, s.id).await;
    let snap_a = snapshot(&a, s.id).await;
    assert_eq!(snap_a.items, snap_b.items);
    assert_eq!(snap_a.pending, snap_b.pending);
    assert_eq!(snap_b.pending.len(), 1);

    // b answers; a is told the prompt is gone without asking.
    let request_id = snap_b.pending[0].request_id.clone();
    b.request(Request::PermissionRespond { cmd_id: Uuid::new_v4(), session: s.id, request_id: request_id.clone(), decision: PermissionDecision::Allow { updated_input: None } })
        .await
        .unwrap();
    events_until(&mut a_ev, "a to hear the prompt was answered", |e| matches!(e, Event::PendingChanged { pending, .. } if pending.is_empty())).await;
    // a answering the same prompt late is a no-op, not an error.
    let late = a.request(Request::PermissionRespond { cmd_id: Uuid::new_v4(), session: s.id, request_id, decision: PermissionDecision::Deny { message: "too late".into() } }).await;
    assert_eq!(late.unwrap(), Response::Ack);

    let done = until(&a, s.id, "finished", |s| wants(s) == Some(AttentionReason::Finished)).await;
    assert_eq!(tool_statuses(&snapshot(&a, s.id).await), [("Bash".into(), ToolStatus::Ok)], "the late deny changed nothing");
    assert_eq!(d.written().len(), 2);

    // b marks it seen; a's view clears too. the flag lives in the daemon, not in a window.
    b.request(Request::MarkSeen { session: s.id, seq: done.last_seq }).await.unwrap();
    events_until(&mut a_ev, "a to see the flag clear", |e| matches!(e, Event::SessionUpdated { summary } if summary.attention.is_none() && summary.run_state == RunState::Idle)).await;
}

#[tokio::test]
async fn a_resent_command_does_not_happen_twice() {
    let d = Daemon::start(&["plain"]).await;
    let (c, _) = d.client().await;
    let cmd_id = Uuid::new_v4();
    let req = Request::SessionCreate { cmd_id, cwd: d.cwd(), worktree: None, goal: Some("once".into()), prompt: Some("hi".into()), model: None, parent: None, attachments: vec![] };
    let Response::Session { summary: first } = c.request(req.clone()).await.unwrap() else { panic!() };
    let Response::Session { summary: second } = c.request(req).await.unwrap() else { panic!() };
    assert_eq!(first.id, second.id);
    assert_eq!(list(&c).await.len(), 1);

    until(&c, first.id, "finished", |s| wants(s) == Some(AttentionReason::Finished)).await;
    let send = Request::SessionSend { cmd_id: Uuid::new_v4(), session: first.id, text: "again".into(), attachments: vec![], queue: false };
    c.request(send.clone()).await.unwrap();
    c.request(send).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let users = snapshot(&c, first.id).await.items.iter().filter(|i| matches!(i.body, ItemBody::User { .. })).count();
    assert_eq!(users, 2, "the first prompt and one follow-up, not two");
}

#[tokio::test]
async fn bad_requests_get_clear_errors() {
    let d = Daemon::start(&["plain"]).await;
    let (c, _) = d.client().await;
    let ghost = SessionId::new();
    let code = |r: Result<Response, tessel_client::ClientError>| match r {
        Err(tessel_client::ClientError::Rpc(e)) => e.code,
        other => panic!("{other:?}"),
    };
    assert_eq!(code(c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: ghost, text: "x".into(), attachments: vec![], queue: false }).await), ErrorCode::NotFound);
    assert_eq!(code(c.request(Request::Subscribe { summary: false, detail: Some(ghost), tail: 1 }).await), ErrorCode::NotFound);
    assert_eq!(code(c.request(Request::MarkSeen { session: ghost, seq: 1 }).await), ErrorCode::NotFound);
    let no_dir = Request::SessionCreate { cmd_id: Uuid::new_v4(), cwd: "/definitely/not/here".into(), worktree: None, goal: None, prompt: None, model: None, parent: None, attachments: vec![] };
    assert_eq!(code(c.request(no_dir).await), ErrorCode::Invalid);
    let orphan = Request::SessionCreate { cmd_id: Uuid::new_v4(), cwd: d.cwd(), worktree: None, goal: None, prompt: None, model: None, parent: Some(ghost), attachments: vec![] };
    assert_eq!(code(c.request(orphan).await), ErrorCode::NotFound);
    let s = create(&c, &d.cwd(), None).await;
    assert_eq!(code(c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: s.id, text: "   ".into(), attachments: vec![], queue: false }).await), ErrorCode::Invalid);
    // deleting twice is fine.
    let rm = || Request::SessionDelete { cmd_id: Uuid::new_v4(), session: s.id, remove_worktree: false };
    assert_eq!(c.request(rm()).await.unwrap(), Response::Ack);
    assert_eq!(c.request(rm()).await.unwrap(), Response::Ack);
    assert!(list(&c).await.is_empty());
}

// ---- surviving things ---------------------------------------------------------------

#[tokio::test]
async fn sessions_survive_the_client_going_away() {
    let d = Daemon::start(&["perm_allow"]).await;
    let id = {
        let (c, _ev) = d.client().await;
        let s = create(&c, &d.cwd(), Some("go")).await;
        until(&c, s.id, "needs permission", |s| s.run_state == RunState::NeedsPermission).await;
        s.id
        // the "app" quits here, mid-turn, with a prompt pending.
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    let (c, _) = d.client().await;
    let s = until(&c, id, "still blocked", |s| s.run_state == RunState::NeedsPermission).await;
    assert!(s.warm, "the agent is still running with nobody watching");
    let snap = snapshot(&c, id).await;
    c.request(Request::PermissionRespond { cmd_id: Uuid::new_v4(), session: id, request_id: snap.pending[0].request_id.clone(), decision: PermissionDecision::Allow { updated_input: None } })
        .await
        .unwrap();
    until(&c, id, "finished", |s| wants(s) == Some(AttentionReason::Finished)).await;
}

#[tokio::test]
async fn a_daemon_restart_mid_turn_is_flagged_and_the_session_resumes() {
    let mut d = Daemon::start(&["perm_allow"]).await;
    let (c, _) = d.client().await;
    let s = create(&c, &d.cwd(), Some("go")).await;
    until(&c, s.id, "needs permission", |s| s.run_state == RunState::NeedsPermission).await;
    let before = snapshot(&c, s.id).await;
    drop(c);

    d.stop().await;
    assert!(!d.cfg.paths.socket().exists(), "the socket is cleaned up on stop");
    d.boot(&["resume"]).await;

    let (c, _) = d.client().await;
    let back = until(&c, s.id, "the session to come back", |_| true).await;
    assert_eq!(back.run_state, RunState::Errored);
    assert_eq!(wants(&back), Some(AttentionReason::Errored), "a turn cut short by a restart must be flagged");
    assert!(!back.warm);
    assert_eq!(back.goal, "go");
    let snap = snapshot(&c, s.id).await;
    assert!(snap.pending.is_empty());
    assert_eq!(tool_statuses(&snap), [("Bash".into(), ToolStatus::Aborted)], "no spinner left behind");
    assert_eq!(snap.items[0], before.items[0], "history is intact");
    assert!(snap.items.iter().any(|i| matches!(i.body, ItemBody::Notice { level: NoticeLevel::Error, .. })));

    // carry on: the next message starts a new process that resumes the same conversation.
    c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: s.id, text: "what were you doing?".into(), attachments: vec![], queue: false }).await.unwrap();
    let done = until(&c, s.id, "the resumed turn to finish", |s| wants(s) == Some(AttentionReason::Finished)).await;
    assert_eq!(done.run_state, RunState::Idle);
    let spawned = d.backend.spawned.lock().unwrap().clone();
    assert_eq!(spawned.len(), 1);
    assert!(spawned[0].resume, "must resume, not start a new conversation");
    assert_eq!(spawned[0].agent_session_id, "622d2e2f-b0b1-4948-a775-1ee25604df99", "with the id the agent gave us before the restart");
    assert!(snapshot(&c, s.id).await.items.len() > snap.items.len());
}

#[tokio::test]
async fn an_agent_that_dies_mid_tool_is_closed_out_and_flagged() {
    // kill9: the recording ends with the process being killed while a tool runs.
    let d = Daemon::start_with(&["kill9"], |cfg| cfg.interrupt_grace = Duration::from_millis(60)).await;
    let (c, _) = d.client().await;
    let s = create(&c, &d.cwd(), Some("go")).await;
    until(&c, s.id, "needs permission", |s| s.run_state == RunState::NeedsPermission).await;
    let snap = snapshot(&c, s.id).await;
    c.request(Request::PermissionRespond { cmd_id: Uuid::new_v4(), session: s.id, request_id: snap.pending[0].request_id.clone(), decision: PermissionDecision::Allow { updated_input: None } })
        .await
        .unwrap();
    let working = until(&c, s.id, "the tool to be running", |s| s.run_state == RunState::Working).await;
    assert_eq!(working.activity.as_deref(), Some("sleep for 40 seconds with python"));

    // interrupt. this agent ignores it, so after the grace period it is stopped outright.
    c.request(Request::SessionInterrupt { cmd_id: Uuid::new_v4(), session: s.id }).await.unwrap();
    let dead = until(&c, s.id, "the agent to be stopped", |s| !s.warm).await;
    assert_eq!(dead.run_state, RunState::Errored);
    assert_eq!(wants(&dead), Some(AttentionReason::Errored));
    assert_eq!(tool_statuses(&snapshot(&c, s.id).await), [("Bash".into(), ToolStatus::Aborted)]);
}

#[tokio::test]
async fn idle_agents_are_reaped_and_come_back_on_demand() {
    let d = Daemon::start_with(&["plain", "resume"], |cfg| cfg.idle_reap = Duration::from_millis(30)).await;
    let (c, _) = d.client().await;
    let s = create(&c, &d.cwd(), Some("hi")).await;
    let cold = until(&c, s.id, "reaped", |s| !s.warm && wants(s) == Some(AttentionReason::Finished)).await;
    assert_eq!(cold.run_state, RunState::Idle, "reaping an idle agent is not an error");
    assert!(!snapshot(&c, s.id).await.items.iter().any(|i| matches!(i.body, ItemBody::Notice { .. })), "and leaves no notice");

    c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: s.id, text: "still there?".into(), attachments: vec![], queue: false }).await.unwrap();
    until(&c, s.id, "second turn", |s| s.last_seq > cold.last_seq && wants(s) == Some(AttentionReason::Finished)).await;
    let spawned = d.backend.spawned.lock().unwrap().clone();
    assert_eq!(spawned.len(), 2);
    assert!(!spawned[0].resume);
    assert!(spawned[1].resume);
}

// ---- worktrees ----------------------------------------------------------------------

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[tokio::test]
async fn a_session_can_be_given_its_own_worktree_and_is_otherwise_the_same_thing() {
    let d = Daemon::start(&["plain"]).await;
    let repo = d.cfg.paths.home.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["commit", "-q", "--allow-empty", "-m", "init"]] {
        git(&repo, args);
    }
    let (c, _) = d.client().await;
    let req = |name: &str| Request::SessionCreate {
        cmd_id: Uuid::new_v4(), cwd: repo.to_string_lossy().into_owned(), worktree: Some(WorktreeSpec { base: None, name: Some(name.into()), ..Default::default() }),
        goal: Some("isolated".into()), prompt: Some("hi".into()), model: None, parent: None, attachments: vec![],
    };
    let Response::Session { summary: s } = c.request(req("feature-x")).await.unwrap() else { panic!() };
    let wt = s.worktree.clone().expect("has a worktree");
    assert_eq!(wt.branch, "tessel/feature-x");
    assert_ne!(Path::new(&s.cwd), repo);
    assert!(Path::new(&s.cwd).starts_with(&d.cfg.paths.workspaces));
    assert_eq!(git(Path::new(&s.cwd), &["rev-parse", "--abbrev-ref", "HEAD"]), "tessel/feature-x");
    assert_eq!(git(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]), "main", "the original checkout is untouched");
    // a new tab in that worktree is in that worktree: same repository, same branch.
    let tab = create(&c, &s.cwd, None).await;
    assert_eq!(tab.worktree.as_ref(), Some(&wt), "a tab is told whose worktree it's in");
    c.request(Request::SessionDelete { cmd_id: Uuid::new_v4(), session: tab.id, remove_worktree: false }).await.unwrap();

    // the agent runs in the worktree, and the session behaves like any other.
    until(&c, s.id, "finished", |s| wants(s) == Some(AttentionReason::Finished)).await;
    assert_eq!(d.backend.spawned.lock().unwrap()[0].cwd, PathBuf::from(&s.cwd));

    // the same name again is a conflict, said plainly.
    match c.request(req("feature-x")).await {
        Err(tessel_client::ClientError::Rpc(e)) => assert_eq!(e.code, ErrorCode::Conflict),
        other => panic!("{other:?}"),
    }
    assert_eq!(list(&c).await.len(), 1, "a failed create leaves nothing behind");

    c.request(Request::SessionDelete { cmd_id: Uuid::new_v4(), session: s.id, remove_worktree: true }).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while Path::new(&s.cwd).exists() {
        assert!(tokio::time::Instant::now() < deadline, "worktree was not removed");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(repo.exists());
}

async fn deleted(c: &Client) -> Vec<tessel_proto::DeletedSession> {
    let Response::Deleted { sessions } = c.request(Request::DeletedSessions).await.unwrap() else { panic!() };
    sessions
}

#[tokio::test]
async fn a_deleted_workspace_comes_back_with_its_work_until_it_is_deleted_for_good() {
    let mut d = Daemon::start(&["plain"]).await;
    let repo = d.cfg.paths.home.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["commit", "-q", "--allow-empty", "-m", "init"]] {
        git(&repo, args);
    }
    let (c, _) = d.client().await;
    let made = Request::SessionCreate {
        cmd_id: Uuid::new_v4(), cwd: repo.to_string_lossy().into_owned(), worktree: Some(WorktreeSpec { base: None, name: Some("keep-me".into()), ..Default::default() }),
        goal: Some("half done".into()), prompt: None, model: None, parent: None, attachments: vec![],
    };
    let Response::Session { summary: s } = c.request(made).await.unwrap() else { panic!() };
    let ws = PathBuf::from(&s.cwd);
    std::fs::write(ws.join("notes.md"), "not committed yet\n").unwrap();

    c.request(Request::SessionDelete { cmd_id: Uuid::new_v4(), session: s.id, remove_worktree: true }).await.unwrap();
    assert!(list(&c).await.is_empty(), "gone from the list");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while ws.exists() || !deleted(&c).await.first().is_some_and(|x| x.kept_work) {
        assert!(tokio::time::Instant::now() < deadline, "the work wasn't kept and the worktree removed");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let gone = deleted(&c).await;
    assert_eq!((gone.len(), gone[0].id, gone[0].goal.as_str(), gone[0].workspace_removed), (1, s.id, "half done", true));

    d.stop().await;
    d.boot(&["plain"]).await;
    let (c, _) = d.client().await;
    assert!(list(&c).await.is_empty(), "a restart doesn't bring it back by itself");
    assert_eq!(deleted(&c).await.len(), 1, "nor forget it");

    let Response::Session { summary: back } = c.request(Request::SessionRestore { session: s.id }).await.unwrap() else { panic!() };
    assert_eq!((back.id, back.cwd.as_str()), (s.id, s.cwd.as_str()));
    assert_eq!(std::fs::read_to_string(ws.join("notes.md")).unwrap(), "not committed yet\n", "with the work it had");
    assert_eq!(git(&ws, &["rev-parse", "--abbrev-ref", "HEAD"]), "tessel/keep-me");
    assert_eq!(list(&c).await.len(), 1);
    assert!(deleted(&c).await.is_empty());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !git(&repo, &["for-each-ref", "refs/tessel/archive"]).is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "what was kept is let go once it's back");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    c.request(Request::SessionDelete { cmd_id: Uuid::new_v4(), session: s.id, remove_worktree: false }).await.unwrap();
    c.request(Request::SessionPurge { session: s.id }).await.unwrap();
    assert!(deleted(&c).await.is_empty());
    d.stop().await;
    d.boot(&["plain"]).await;
    let (c, _) = d.client().await;
    assert!(list(&c).await.is_empty() && deleted(&c).await.is_empty(), "deleted for good");
}

#[tokio::test]
async fn a_workspace_stays_while_another_chat_is_in_it_or_its_work_cannot_be_kept() {
    let d = Daemon::start(&["plain"]).await;
    let repo = d.cfg.paths.home.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["commit", "-q", "--allow-empty", "-m", "init"]] {
        git(&repo, args);
    }
    let (c, _) = d.client().await;
    let made = Request::SessionCreate {
        cmd_id: Uuid::new_v4(), cwd: repo.to_string_lossy().into_owned(), worktree: Some(WorktreeSpec { base: None, name: Some("two-of-us".into()), ..Default::default() }),
        goal: Some("first".into()), prompt: None, model: None, parent: None, attachments: vec![],
    };
    let Response::Session { summary: first } = c.request(made).await.unwrap() else { panic!() };
    let ws = PathBuf::from(&first.cwd);
    let second = create(&c, &first.cwd, None).await;
    let delete = |id| Request::SessionDelete { cmd_id: Uuid::new_v4(), session: id, remove_worktree: true };

    c.request(delete(first.id)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(ws.exists(), "the other chat still works there");
    assert!(!deleted(&c).await[0].workspace_removed);

    std::fs::write(ws.join("notes.md"), "not committed yet\n").unwrap();
    std::fs::write(ws.join(".git"), "gitdir: /nowhere\n").unwrap();
    c.request(delete(second.id)).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while deleted(&c).await.iter().any(|x| x.workspace_removed) {
        assert!(tokio::time::Instant::now() < deadline, "it says the workspace went");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(std::fs::read_to_string(ws.join("notes.md")).unwrap(), "not committed yet\n");
}

// ---- slow clients ---------------------------------------------------------------------

#[tokio::test]
async fn a_client_that_cannot_keep_up_is_told_and_not_left_with_a_silently_stale_view() {
    let d = Daemon::start(&["interrupt_text"]).await;
    let hub = d.running.as_ref().unwrap().hub.clone();
    // a client with room for only a handful of messages, that we do not read from.
    let (tx, mut rx) = mpsc::channel::<tesseld::server::Out>(4);
    let me = 9_000_001;
    hub.send(HubMsg::Connected { client: me, tx, peer: None }).unwrap();
    let hello = Request::Hello { proto_major: PROTO_MAJOR, proto_minor: PROTO_MINOR, build: "t".into(), client: "slow".into(), auth: None, packs: false };
    hub.send(HubMsg::Request { client: me, id: 1, req: hello }).unwrap();
    assert!(matches!(recv_env(&mut rx).await, Some(Envelope::Res { id: 1, ok: Some(Response::Welcome { .. }), .. })));

    let (c, _) = d.client().await;
    let s = create(&c, &d.cwd(), None).await;
    hub.send(HubMsg::Request { client: me, id: 2, req: Request::Subscribe { summary: true, detail: Some(s.id), tail: 10 } }).unwrap();
    assert!(matches!(recv_env(&mut rx).await, Some(Envelope::Res { id: 2, ok: Some(Response::Subscribed { .. }), .. })));

    // a long streamed reply: far more events than the slow client has room for.
    c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: s.id, text: "essay".into(), attachments: vec![], queue: false }).await.unwrap();
    until(&c, s.id, "writing", |s| s.activity.as_deref() == Some("writing")).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    c.request(Request::SessionInterrupt { cmd_id: Uuid::new_v4(), session: s.id }).await.unwrap();
    until(&c, s.id, "the turn to end", |s| s.run_state == RunState::Idle && s.last_seq > 3).await;

    // drain what fit, then the daemon must say events were dropped.
    let mut got_lagged = false;
    let mut last = None;
    while let Ok(Some(env)) = tokio::time::timeout(Duration::from_millis(500), recv_env(&mut rx)).await {
        got_lagged |= matches!(env, Envelope::Ev { ev: Event::Lagged });
        last = Some(env);
    }
    assert!(got_lagged, "the client was never told it fell behind");
    assert!(matches!(last, Some(Envelope::Ev { ev: Event::Lagged })), "and nothing is sent after that until it resubscribes");

    // resubscribing gives a complete, current picture.
    hub.send(HubMsg::Request { client: me, id: 3, req: Request::Subscribe { summary: true, detail: Some(s.id), tail: 1000 } }).unwrap();
    let Some(Envelope::Res { id: 3, ok: Some(Response::Subscribed { detail: Some(snap), .. }), .. }) = recv_env(&mut rx).await else { panic!() };
    assert_eq!(snap.items, snapshot(&c, s.id).await.items);
    // the fast client was never affected.
    assert_eq!(list(&c).await.len(), 1);
}

// ---- the working directory, over the wire -----------------------------------------

#[tokio::test]
async fn a_client_can_see_what_changed_and_read_and_save_files_through_the_daemon() {
    let d = Daemon::start(&["plain"]).await;
    let repo = d.cfg.paths.home.join("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"]] {
        git(&repo, args);
    }
    std::fs::write(repo.join("src/lib.rs"), "fn a() {}\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "init"]);

    let (c, _) = d.client().await;
    let s = create(&c, repo.to_str().unwrap(), None).await;

    // nothing changed yet.
    let Response::Git { summary } = c.request(Request::GitStatus { session: s.id }).await.unwrap() else { panic!() };
    assert!(summary.is_repo && summary.files.is_empty());
    assert_eq!(summary.branch.as_deref(), Some("main"));

    // list, read, save. every path is relative to the session's folder.
    let Response::Dir { entries } = c.request(Request::FsList { session: s.id, path: String::new() }).await.unwrap() else { panic!() };
    assert_eq!(entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["src"]);
    let Response::File { file } = c.request(Request::FsRead { session: s.id, path: "src/lib.rs".into() }).await.unwrap() else { panic!() };
    assert_eq!(file.text.as_deref(), Some("fn a() {}\n"));
    let save = Request::FsWrite { cmd_id: Uuid::new_v4(), session: s.id, path: "src/lib.rs".into(), content: "fn a() {}\nfn b() {}\n".into() };
    assert_eq!(c.request(save).await.unwrap(), Response::Ack);
    assert_eq!(std::fs::read_to_string(repo.join("src/lib.rs")).unwrap(), "fn a() {}\nfn b() {}\n");

    // and now it shows as a change, with a diff the viewer can draw.
    let Response::Git { summary } = c.request(Request::GitStatus { session: s.id }).await.unwrap() else { panic!() };
    assert_eq!(summary.files.len(), 1);
    assert_eq!((summary.files[0].path.as_str(), summary.files[0].status, summary.added, summary.removed), ("src/lib.rs", ChangeStatus::Modified, 1, 0));
    let Response::Diff { diff } = c.request(Request::GitDiff { session: s.id, path: "src/lib.rs".into(), at: None, index: None }).await.unwrap() else { panic!() };
    assert!(diff.unified.contains("+fn b() {}"));
    assert_eq!(diff.old.as_deref(), Some("fn a() {}\n"));

    // a path that leaves the session's folder is refused, whatever the request.
    let code = |r: Result<Response, tessel_client::ClientError>| match r {
        Err(tessel_client::ClientError::Rpc(e)) => e.code,
        other => panic!("{other:?}"),
    };
    assert_eq!(code(c.request(Request::FsRead { session: s.id, path: "../state.json".into() }).await), ErrorCode::Invalid);
    assert_eq!(code(c.request(Request::FsWrite { cmd_id: Uuid::new_v4(), session: s.id, path: "/tmp/tessel-escape".into(), content: "x".into() }).await), ErrorCode::Invalid);
    assert_eq!(code(c.request(Request::GitDiff { session: s.id, path: "../../etc/passwd".into(), at: None, index: None }).await), ErrorCode::Invalid);
    assert!(!std::path::Path::new("/tmp/tessel-escape").exists());
    // and a session that doesn't exist is said so.
    assert_eq!(code(c.request(Request::GitStatus { session: SessionId::new() }).await), ErrorCode::NotFound);

    // the pull request question always gets an answer a person can read.
    let Response::Pr { status } = c.request(Request::PrStatus { session: s.id }).await.unwrap() else { panic!() };
    assert!(status.pr.is_none() && status.note.is_some());
}

#[tokio::test]
async fn the_model_can_be_switched_mid_session_and_the_summary_follows_the_agent() {
    let d = Daemon::start(&["model"]).await;
    let (c, _ev) = d.client().await;
    let s = create(&c, &d.cwd(), Some("which model are you?")).await;
    c.request(Request::SessionSetModel { cmd_id: Uuid::new_v4(), session: s.id, model: "sonnet".into() }).await.unwrap();
    let done = until(&c, s.id, "the turn to finish", |s| wants(s) == Some(AttentionReason::Finished)).await;
    assert_eq!(done.model.as_deref(), Some("claude-sonnet-5-5"), "the agent's name for it, not our alias");
    assert_eq!(done.context_window, Some(1_000_000));
    assert!(done.context_used.is_some_and(|n| n > 1_000 && n < 1_000_000), "{:?}", done.context_used);
    let asked = d.written().into_iter().find(|w| w["type"] == "control_request").expect("the agent was asked");
    assert_eq!(asked["request"], serde_json::json!({"subtype": "set_model", "model": "sonnet"}));
}

#[tokio::test]
async fn a_plan_is_offered_for_approval_and_work_starts_once_it_is_approved() {
    let d = Daemon::start(&["plan"]).await;
    let (c, _ev) = d.client().await;
    let s = create(&c, &d.cwd(), Some("plan how to make hello.txt")).await;
    c.request(Request::SessionSetMode { cmd_id: Uuid::new_v4(), session: s.id, mode: "plan".into() }).await.unwrap();
    let blocked = until(&c, s.id, "a plan to review", |s| s.activity.as_deref() == Some("has a plan for you to review")).await;
    assert_eq!(blocked.permission_mode.as_deref(), Some("plan"));
    assert_eq!(wants(&blocked), Some(AttentionReason::NeedsPermission));
    let snap = snapshot(&c, s.id).await;
    let req = &snap.pending[0];
    assert!(req.plan.as_deref().is_some_and(|p| p.contains("hello.txt")) && !req.is_question);
    let approve = Request::PermissionRespond {
        cmd_id: Uuid::new_v4(), session: s.id, request_id: req.request_id.clone(), decision: PermissionDecision::Allow { updated_input: None },
    };
    c.request(approve).await.unwrap();
    // the recording goes on to ask leave to write the file.
    let next = until(&c, s.id, "the write to ask permission", |s| s.activity.as_deref().is_some_and(|a| a.starts_with("wants to:"))).await;
    assert_eq!(next.permission_mode.as_deref(), Some("default"), "approving the plan left plan mode");
}

#[tokio::test]
async fn a_model_and_mode_chosen_before_the_first_message_are_what_the_agent_starts_with() {
    let d = Daemon::start(&["plain"]).await;
    let (c, _ev) = d.client().await;
    let s = create(&c, &d.cwd(), None).await;
    c.request(Request::SessionSetModel { cmd_id: Uuid::new_v4(), session: s.id, model: "opus".into() }).await.unwrap();
    c.request(Request::SessionSetMode { cmd_id: Uuid::new_v4(), session: s.id, mode: "plan".into() }).await.unwrap();
    let chosen = until(&c, s.id, "the choice to show", |s| s.permission_mode.as_deref() == Some("plan")).await;
    assert_eq!(chosen.model.as_deref(), Some("opus"));
    assert!(d.written().is_empty(), "nothing is running yet, so nothing was asked");
    c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: s.id, text: "go".into(), attachments: vec![], queue: false }).await.unwrap();
    let opts = d.backend.spawned.lock().unwrap()[0].clone();
    assert_eq!((opts.model.as_deref(), opts.permission_mode.as_deref()), (Some("opus"), Some("plan")));
    let empty = Request::SessionSetModel { cmd_id: Uuid::new_v4(), session: s.id, model: " ".into() };
    assert!(matches!(c.request(empty).await, Err(tessel_client::ClientError::Rpc(e)) if e.code == ErrorCode::Invalid));
}

#[tokio::test]
async fn a_new_session_starts_on_tessels_default_model_not_the_agents() {
    let d = Daemon::start(&["plain"]).await;
    let (c, _ev) = d.client().await;
    let s = create(&c, &d.cwd(), None).await;
    // the loadout's first, as it runs there.
    assert_eq!((s.model.as_deref(), s.effort.as_deref()), (Some(tessel_proto::CODING), Some("high")));
    c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: s.id, text: "go".into(), attachments: vec![], queue: false }).await.unwrap();
    let opts = d.backend.spawned.lock().unwrap()[0].clone();
    assert_eq!((opts.model.as_deref(), opts.effort.as_deref()), (Some(tessel_proto::CODING), Some("high")), "the agent is told, so it never falls back to its own");
}

#[tokio::test]
async fn visual_mode_is_kept_with_the_session_and_reaches_the_agent() {
    let d = Daemon::start_with(&["plain"], |cfg| cfg.tools_bin = Some(PathBuf::from("/bin/echo"))).await;
    let (c, _ev) = d.client().await;
    let s = create(&c, &d.cwd(), None).await;
    assert!(!s.visual);
    c.request(Request::SessionSetVisual { session: s.id, visual: true }).await.unwrap();
    until(&c, s.id, "visual mode on", |s| s.visual).await;
    c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: s.id, text: "go".into(), attachments: vec![], queue: false }).await.unwrap();
    let opts = d.backend.spawned.lock().unwrap()[0].clone();
    assert!(opts.visual, "the agent starts knowing it's watched");
    // and every shell it starts goes through tessel-shell: tesselctl, by that name.
    let env = |k: &str| opts.env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    let prefix = PathBuf::from(env("CLAUDE_CODE_SHELL_PREFIX").expect("a shell prefix"));
    assert_eq!(prefix.file_name().unwrap(), "tessel-shell");
    assert_eq!(std::fs::read_link(&prefix).unwrap(), PathBuf::from("/bin/echo"));
    assert_eq!(env("TESSEL_SESSION"), Some(s.id.to_string()), "so it knows whose commands they are");
}

#[tokio::test]
async fn an_agents_own_commands_show_in_one_terminal_that_only_they_write_to() {
    let d = Daemon::start(&["plain"]).await;
    let (c, _ev) = d.client().await;
    let (window, _wev) = d.client().await;
    let s = create(&c, &d.cwd(), None).await;
    let mirror = |command: &str| {
        let c = &c;
        let command = command.to_owned();
        async move {
            match c.request(Request::TermMirror { session: s.id, command }).await.unwrap() {
                Response::Term { info } => info,
                other => panic!("{other:?}"),
            }
        }
    };
    let first = mirror("cargo test").await;
    assert!(first.agent && first.session == Some(s.id), "the agent's, for the pane to follow");
    c.send_term_input(first.id, b"running 3 tests\nok\n").unwrap();
    // keys typed at it go nowhere: from a window, or as a script.
    window.send_term_input(first.id, b"typed").unwrap();
    assert!(window.request(Request::TermInput { term: first.id, text: "typed".into() }).await.is_err());
    let second = mirror("git status\ngit diff").await;
    assert_eq!(second.id, first.id, "one terminal, each command under the last");
    c.send_term_input(first.id, b"clean").unwrap();
    let text = |r: Response| match r {
        Response::TermText { text } => text,
        other => panic!("{other:?}"),
    };
    let screen = text(c.request(Request::TermWait { term: first.id, text: Some("clean".into()), timeout_ms: 5000 }).await.unwrap());
    assert!(screen.contains("$ cargo test\nrunning 3 tests\nok\n"), "{screen}");
    assert!(screen.contains("$ git status …") && !screen.contains("typed"), "{screen}");
    // closed, it goes; the next command gets a new one.
    c.request(Request::TermClose { term: first.id }).await.unwrap();
    assert_ne!(mirror("ls").await.id, first.id);
}

#[tokio::test]
async fn a_screenshot_goes_to_the_agent_with_the_message_and_other_files_are_refused_up_front() {
    let d = Daemon::start(&["plain"]).await;
    let (c, _ev) = d.client().await;
    let s = create(&c, &d.cwd(), None).await;
    let zip = Attachment { name: "logs.zip".into(), media_type: "application/zip".into(), data: "AAAA".into(), element: None };
    let refused = c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: s.id, text: "see".into(), attachments: vec![zip], queue: false }).await;
    let err = refused.unwrap_err();
    assert!(err.to_string().contains("logs.zip"), "{err}");
    assert!(d.written().is_empty() && snapshot(&c, s.id).await.items.is_empty(), "a refused message leaves no trace");

    let shot = Attachment { name: "shot.png".into(), media_type: "image/png".into(), data: "AAAA".into(), element: None };
    c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: s.id, text: "what is this?".into(), attachments: vec![shot], queue: false }).await.unwrap();
    let sent = &d.written()[0]["message"]["content"];
    assert_eq!(sent[0], serde_json::json!({"type": "text", "text": "what is this?"}));
    assert_eq!(sent[1], serde_json::json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAAA"}}));
    let snap = snapshot(&c, s.id).await;
    assert!(matches!(&snap.items[0].body, ItemBody::User { text, attachments } if text == "what is this?" && attachments == &["shot.png".to_owned()]));
}

#[tokio::test]
async fn a_new_session_can_start_with_a_picture() {
    let d = Daemon::start(&["plain"]).await;
    let (c, _ev) = d.client().await;
    let shot = Attachment { name: "shot.png".into(), media_type: "image/png".into(), data: "AAAA".into(), element: None };
    let req = Request::SessionCreate { cmd_id: Uuid::new_v4(), cwd: d.cwd(), worktree: None, goal: None, prompt: Some("fix this".into()), model: None, parent: None, attachments: vec![shot.clone()] };
    c.request(req).await.unwrap();
    let sent = &d.written()[0]["message"]["content"];
    assert_eq!(sent[1]["source"]["data"], "AAAA", "the picture goes with the first message");
    // what can't be attached is refused before anything is made.
    let zip = Attachment { name: "logs.zip".into(), media_type: "application/zip".into(), ..shot };
    let bad = Request::SessionCreate { cmd_id: Uuid::new_v4(), cwd: d.cwd(), worktree: None, goal: None, prompt: Some("x".into()), model: None, parent: None, attachments: vec![zip] };
    assert!(c.request(bad).await.is_err());
    let Response::Sessions { sessions } = c.request(Request::SessionList).await.unwrap() else { panic!() };
    assert_eq!(sessions.len(), 1);
}

#[tokio::test]
async fn a_linked_folder_reaches_the_agent_the_next_time_it_starts() {
    let d = Daemon::start_with(&["plain"], |c| c.idle_reap = Duration::from_secs(3600)).await;
    let (c, _ev) = d.client().await;
    let s = create(&c, &d.cwd(), Some("hello")).await;
    until(&c, s.id, "the first turn to finish", |s| wants(s) == Some(AttentionReason::Finished)).await;
    assert!(d.backend.spawned.lock().unwrap()[0].add_dirs.is_empty());

    let other = tempfile::tempdir().unwrap();
    let other_path = other.path().to_string_lossy().into_owned();
    let missing = Request::SessionLinkDir { cmd_id: Uuid::new_v4(), session: s.id, path: "/no/such/folder".into() };
    assert!(matches!(c.request(missing).await, Err(tessel_client::ClientError::Rpc(e)) if e.code == ErrorCode::Invalid));
    let relative = Request::SessionLinkDir { cmd_id: Uuid::new_v4(), session: s.id, path: "src".into() };
    assert!(matches!(c.request(relative).await, Err(tessel_client::ClientError::Rpc(e)) if e.code == ErrorCode::Invalid));

    c.request(Request::SessionLinkDir { cmd_id: Uuid::new_v4(), session: s.id, path: other_path.clone() }).await.unwrap();
    let linked = until(&c, s.id, "the link to show", |s| !s.linked_dirs.is_empty()).await;
    assert_eq!(linked.linked_dirs, vec![other_path.clone()]);
    // a running agent can't learn a new folder: it is stopped while idle and comes back with it.
    until(&c, s.id, "the idle agent to be stopped", |s| !s.warm).await;
    c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: s.id, text: "again".into(), attachments: vec![], queue: false }).await.unwrap();
    let second = d.backend.spawned.lock().unwrap()[1].clone();
    assert_eq!(second.add_dirs, vec![PathBuf::from(&other_path)]);
    assert!(second.resume, "and it is the same conversation");

    c.request(Request::SessionUnlinkDir { cmd_id: Uuid::new_v4(), session: s.id, path: other_path }).await.unwrap();
    until(&c, s.id, "the link to go", |s| s.linked_dirs.is_empty()).await;
}

#[tokio::test]
async fn the_models_on_offer_come_from_the_agent_not_a_list_we_made_up() {
    let d = Daemon::start(&["plain"]).await;
    let (c, _ev) = d.client().await;
    match c.request(Request::ModelList).await.unwrap() {
        Response::Models { models, .. } => {
            assert!(models.iter().any(|m| m.value == "sonnet" && m.name == "Sonnet 5.5"), "{models:?}");
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn refreshing_tool_servers_asks_the_running_agent() {
    let d = Daemon::start(&["plain"]).await;
    let (c, _ev) = d.client().await;
    let s = create(&c, &d.cwd(), Some("hello")).await;
    until(&c, s.id, "the turn to finish", |s| wants(s) == Some(AttentionReason::Finished)).await;
    c.request(Request::SessionRefreshMcp { session: s.id }).await.unwrap();
    assert!(d.written().iter().any(|w| w["request"]["subtype"] == "mcp_status"), "a refresh asks the running agent");
}

// ---- windows ---------------------------------------------------------------------

/// next event of interest, skipping anything else.
async fn next_ui(ev: &mut Events) -> Event {
    loop {
        let e = tokio::time::timeout(Duration::from_secs(5), ev.recv()).await.expect("no event in time").expect("connection closed");
        if matches!(e, Event::UiCall { .. } | Event::Ui { .. } | Event::UiWatched { .. }) {
            return e;
        }
    }
}

#[tokio::test]
async fn a_window_command_goes_through_the_daemon_and_its_answer_comes_back() {
    let mut d = Daemon::start(&["plain"]).await;
    let (cli, _) = d.client().await;

    // no window yet: said plainly, not hung.
    let err = cli.request(Request::UiExec { window: None, cmd: "pane.split".into(), args: serde_json::json!({}) }).await.unwrap_err();
    assert!(err.to_string().contains("no tessel window"), "{err}");

    let (win, mut win_ev) = d.client().await;
    win.request(Request::UiRegister { name: "main".into() }).await.unwrap();
    assert!(matches!(next_ui(&mut win_ev).await, Event::UiWatched { watched: false }), "nobody listens yet");

    // the window answers whatever it is asked, from its own task.
    let answering = tokio::spawn(async move {
        let Event::UiCall { call, cmd, args } = next_ui(&mut win_ev).await else { panic!("expected a call") };
        assert_eq!((cmd.as_str(), args["dir"].as_str()), ("pane.split", Some("right")));
        win.request(Request::UiAnswer { call, ok: Some(serde_json::json!({"pane": "pane-1"})), err: None }).await.unwrap();
        (win, win_ev)
    });
    let reply = cli.request(Request::UiExec { window: None, cmd: "pane.split".into(), args: serde_json::json!({"dir": "right"}) }).await.unwrap();
    assert_eq!(reply, Response::UiResult { value: serde_json::json!({"pane": "pane-1"}) });
    let (win, mut win_ev) = answering.await.unwrap();

    // a subscriber hears what the window publishes, and the window learns it is watched.
    let (watcher, mut watch_ev) = d.client().await;
    watcher.request(Request::UiSubscribe { kinds: vec!["layout_changed".into()] }).await.unwrap();
    assert!(matches!(next_ui(&mut win_ev).await, Event::UiWatched { watched: true }));
    win.request(Request::UiPublish { kind: "pane_focused".into(), data: serde_json::json!({}) }).await.unwrap();
    win.request(Request::UiPublish { kind: "layout_changed".into(), data: serde_json::json!({"panes": 2}) }).await.unwrap();
    match next_ui(&mut watch_ev).await {
        Event::Ui { window, kind, data } => assert_eq!((window.as_str(), kind.as_str(), data["panes"].as_i64()), ("main", "layout_changed", Some(2)), "only the kinds asked for"),
        other => panic!("{other:?}"),
    }

    // a window that errors: the caller gets the error.
    let answering = tokio::spawn(async move {
        let Event::UiCall { call, .. } = next_ui(&mut win_ev).await else { panic!() };
        win.request(Request::UiAnswer { call, ok: None, err: Some("no pane called nope".into()) }).await.unwrap();
        win
    });
    let err = cli.request(Request::UiExec { window: None, cmd: "pane.close".into(), args: serde_json::json!({"pane": "nope"}) }).await.unwrap_err();
    assert!(err.to_string().contains("no pane called nope"), "{err}");
    let win = answering.await.unwrap();

    // and a window that goes away mid-call doesn't leave the caller hanging.
    let pending = tokio::spawn(async move { cli.request(Request::UiExec { window: None, cmd: "ui.ls".into(), args: serde_json::Value::Null }).await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(win);
    let err = tokio::time::timeout(Duration::from_secs(5), pending).await.expect("caller left hanging").unwrap().unwrap_err();
    assert!(err.to_string().contains("window closed"), "{err}");
    d.stop().await;
}

#[tokio::test]
async fn an_agents_browser_acts_go_to_the_window_that_shows_the_page() {
    let mut d = Daemon::start(&["plain"]).await;
    let (agent, _) = d.client().await;
    let s = create(&agent, "/tmp", None).await.id;
    let (win, mut win_ev) = d.client().await;
    win.request(Request::UiRegister { name: "main".into() }).await.unwrap();
    win.request(Request::BrowserHost { on: true }).await.unwrap();

    let answering = tokio::spawn(async move {
        let call = loop {
            let e = tokio::time::timeout(Duration::from_secs(5), win_ev.recv()).await.expect("no call in time").expect("closed");
            if let Event::BrowserCall { call, session, act, agent, first } = e {
                assert_eq!((session, act, agent), (s, tessel_proto::BrowserAct::Read, true));
                assert!(first.starts_with("http://localhost:"), "where a new page starts: {first}");
                break call;
            }
        };
        let state = serde_json::json!({"url": "http://localhost:41000/", "title": "Home"});
        win.request(Request::UiAnswer { call, ok: Some(serde_json::json!({"state": state, "text": "Home"})), err: None }).await.unwrap();
        (win, win_ev)
    });
    let reply = agent.request(Request::Browser { session: s, act: tessel_proto::BrowserAct::Read, agent: true }).await.unwrap();
    let Response::Browser { state, text, image } = reply else { panic!("{reply:?}") };
    assert_eq!((state.title.as_str(), text.as_deref(), image), ("Home", Some("Home"), None));
    let (win, mut win_ev) = answering.await.unwrap();

    // once the window stops showing pages, it isn't asked: the daemon's own engine is used again.
    win.request(Request::BrowserHost { on: false }).await.unwrap();
    let pending = tokio::spawn(async move { agent.request(Request::Browser { session: s, act: tessel_proto::BrowserAct::Read, agent: true }).await });
    let asked = tokio::time::timeout(Duration::from_millis(800), async {
        loop {
            match win_ev.recv().await {
                Some(Event::BrowserCall { .. }) => return true,
                Some(_) => continue,
                None => return false,
            }
        }
    })
    .await
    .unwrap_or(false);
    assert!(!asked, "the window was asked after it stopped showing pages");
    pending.abort();
    d.stop().await;
}

#[tokio::test]
async fn any_byte_stream_is_a_connection_so_a_remote_transport_only_has_to_carry_bytes() {
    let mut d = Daemon::start(&["plain"]).await;
    // an in-memory pipe stands in for a quic stream or a websocket.
    let (near, far) = tokio::io::duplex(64 * 1024);
    assert!(tesseld::server::serve_stream(far, None, &d.running.as_ref().unwrap().hub));
    let (client, _events, welcome) = Client::over(near, "remote").await.unwrap();
    assert_eq!(welcome.proto_major, PROTO_MAJOR);
    let s = create(&client, &d.cwd(), None).await;
    match client.request(Request::SessionList).await.unwrap() {
        Response::Sessions { sessions } => assert!(sessions.iter().any(|x| x.id == s.id)),
        other => panic!("{other:?}"),
    }
    d.stop().await;
}

#[tokio::test]
async fn an_agent_draws_a_surface_changes_it_in_place_and_hears_what_was_clicked() {
    use tessel_proto::surface::SurfaceOp;
    let mut d = Daemon::start(&["plain", "plain"]).await;
    let (c, _) = d.client().await;
    let s = create(&c, &d.cwd(), None).await;
    let node = serde_json::json!({"k": "column", "c": [{"k": "progress", "id": "bar", "p": {"value": 0.2}}, {"k": "button", "id": "go", "p": {"label": "Go"}}]});
    c.request(Request::SurfaceOp { session: s.id, op: SurfaceOp::Put { surface: "build".into(), node, region: "inline".into() } }).await.unwrap();
    c.request(Request::SurfaceOp { session: s.id, op: SurfaceOp::Set { surface: "build".into(), element: "bar".into(), props: serde_json::json!({"value": 0.8}) } }).await.unwrap();

    let (_, snap) = subscribe(&c, false, Some(s.id)).await;
    let items = snap.unwrap().items;
    let drawn: Vec<_> = items.iter().filter(|i| matches!(i.body, ItemBody::Surface { .. })).collect();
    assert_eq!(drawn.len(), 1, "changed in place, not drawn twice");
    let ItemBody::Surface { node, .. } = &drawn[0].body else { unreachable!() };
    assert_eq!(node["c"][0]["p"]["value"], 0.8);

    // mistakes are refused with what's wrong.
    let err = c.request(Request::SurfaceOp { session: s.id, op: SurfaceOp::Put { surface: "x".into(), node: serde_json::json!({"k": "buton"}), region: "inline".into() } }).await.unwrap_err();
    assert!(err.to_string().contains("isn't an element"), "{err}");
    let err = c.request(Request::SurfaceOp { session: s.id, op: SurfaceOp::Set { surface: "build".into(), element: "nope".into(), props: serde_json::json!({}) } }).await.unwrap_err();
    assert!(err.to_string().contains("no element \"nope\""), "{err}");
    let err = c.request(Request::SurfaceOp { session: s.id, op: SurfaceOp::Remove { surface: "never".into() } }).await.unwrap_err();
    assert!(err.to_string().contains("no surface"), "{err}");

    // a click reaches the agent as a message in its own session.
    c.request(Request::SurfaceEvent { session: s.id, surface: "build".into(), element: "go".into(), act: "click".into(), value: serde_json::Value::Null }).await.unwrap();
    let wrote = d.written();
    assert!(wrote.iter().any(|w| w.to_string().contains("surface-event") && w.to_string().contains("element=\\\"go\\\"")), "{wrote:?}");

    c.request(Request::SurfaceOp { session: s.id, op: SurfaceOp::Remove { surface: "build".into() } }).await.unwrap();
    let (_, snap) = subscribe(&c, false, Some(s.id)).await;
    assert!(snap.unwrap().items.iter().any(|i| matches!(&i.body, ItemBody::Surface { node, .. } if node.is_null())), "removed, and the record says so");
    d.stop().await;
}

#[tokio::test]
async fn the_factory_agent_always_works_from_what_tessel_says_now() {
    let d = Daemon::start_with(&["plain", "plain"], |cfg| cfg.tools_bin = Some(PathBuf::from("/bin/echo"))).await;
    let (c, _) = d.client().await;
    let ask = |text: &str| Request::Foreman { repo: d.cwd(), text: text.into(), session: None, fresh: false, attachments: vec![] };
    let Response::Foreman { session: Some(s), .. } = c.request(ask("what's running?")).await.unwrap() else { panic!() };
    until(&c, s, "its answer", |s| wants(s) == Some(AttentionReason::Finished)).await;
    let note = |i: usize| d.backend.spawned.lock().unwrap()[i].tools.as_ref().unwrap().note.clone();
    assert!(note(0).contains("You run the software factory"));
    let snap = snapshot(&c, s).await;
    assert!(snap.items.iter().any(|i| matches!(&i.body, ItemBody::User { text, .. } if text == "what's running?")), "and the chat shows only what you said");

    std::fs::write(d.cfg.paths.home.join("taste.md"), "Never a plain source list.\n").unwrap();
    until(&c, s, "it to stop", |s| !s.warm).await;
    c.request(ask("and now?")).await.unwrap();
    until(&c, s, "the second answer", |s| wants(s) == Some(AttentionReason::Finished)).await;
    assert!(note(1).contains("Never a plain source list."), "a brief that changed reaches the same conversation");
    assert!(d.backend.spawned.lock().unwrap()[1].resume);
}

#[tokio::test]
async fn turning_agent_tools_off_is_kept_told_to_everyone_and_reaches_the_next_agent() {
    let mut d = Daemon::start_with(&["plain", "plain"], |cfg| cfg.tools_bin = Some(PathBuf::from("/bin/echo"))).await;
    let (c, _) = d.client().await;
    let (other, mut other_ev) = d.client().await;
    let settings = |r: Response| match r {
        Response::Settings { settings } => settings,
        other => panic!("{other:?}"),
    };
    assert!(settings(c.request(Request::Settings).await.unwrap()).agent_tools, "on unless turned off");

    let spawned = |d: &Daemon| d.backend.spawned.lock().unwrap().iter().map(|o| o.tools.is_some()).collect::<Vec<_>>();
    let wait_spawns = |d: &Daemon, n: usize| {
        let backend = d.backend.clone();
        async move {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while backend.spawned.lock().unwrap().len() < n {
                assert!(tokio::time::Instant::now() < deadline, "no agent started");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    };
    create(&c, &d.cwd(), Some("hi")).await;
    wait_spawns(&d, 1).await;

    let now = settings(c.request(Request::SetSettings { patch: serde_json::json!({"agent_tools": false}) }).await.unwrap());
    assert!(!now.agent_tools);
    events_until(&mut other_ev, "the change, told to another client", |e| matches!(e, Event::Settings { settings } if !settings.agent_tools)).await;
    drop(other);

    // mistakes are refused, and change nothing.
    let err = c.request(Request::SetSettings { patch: serde_json::json!({"agent_toolz": true}) }).await.unwrap_err();
    assert!(err.to_string().contains("there's no setting \"agent_toolz\""), "{err}");
    let err = c.request(Request::SetSettings { patch: serde_json::json!({"agent_tools": "no"}) }).await.unwrap_err();
    assert!(err.to_string().contains("isn't a setting's value"), "{err}");

    create(&c, &d.cwd(), Some("hi again")).await;
    wait_spawns(&d, 2).await;
    assert_eq!(spawned(&d), [true, false], "the agent started after gets no tools");

    // kept across a restart.
    drop(c);
    d.stop().await;
    d.boot(&["plain"]).await;
    let (c, _) = d.client().await;
    assert!(!settings(c.request(Request::Settings).await.unwrap()).agent_tools);
    d.stop().await;
}

#[tokio::test]
async fn a_terminal_runs_in_the_daemon_and_any_client_can_watch_type_read_and_wait_on_it() {
    let mut d = Daemon::start(&["plain"]).await;
    let (c, mut ev) = d.client().await;
    let script = "printf 'ready\\n'; read a; printf 'got:%s\\n' \"$a\"; read b; printf 'then:%s\\n' \"$b\"; exit 3";
    let info = match c.request(Request::TermOpen { session: None, cwd: Some(d.cwd()), command: vec![script.into()], cols: 40, rows: 10, agent: false }).await.unwrap() {
        Response::Term { info } => info,
        other => panic!("{other:?}"),
    };
    events_until(&mut ev, "everyone hears it opened", |e| matches!(e, Event::TermUpdated { info: i } if i.id == info.id)).await;

    let text = |r: Response| match r {
        Response::TermText { text } => text,
        other => panic!("{other:?}"),
    };
    let ready = text(c.request(Request::TermWait { term: info.id, text: Some("ready".into()), timeout_ms: 5000 }).await.unwrap());
    assert!(ready.contains("ready"), "{ready}");

    // attaching starts with everything already on it, as bytes.
    c.request(Request::TermAttach { term: info.id }).await.unwrap();
    let mut seen = Vec::new();
    events_until(&mut ev, "the dump", |e| {
        if let Event::TermOutput { term, bytes } = e
            && *term == info.id
        {
            seen.extend_from_slice(bytes);
        }
        String::from_utf8_lossy(&seen).contains("ready")
    })
    .await;

    // what's running in it: the program in front, and where.
    match c.request(Request::TermProcess { term: info.id }).await.unwrap() {
        Response::TermProcess { pid: Some(pid), cwd, .. } => assert!(pid > 0 && cwd.is_some(), "{pid} {cwd:?}"),
        other => panic!("{other:?}"),
    }

    // typed as a window types (a binary frame), and as a script does.
    c.send_term_input(info.id, b"one\r").unwrap();
    text(c.request(Request::TermWait { term: info.id, text: Some("got:one".into()), timeout_ms: 5000 }).await.unwrap());
    c.request(Request::TermInput { term: info.id, text: "two\r".into() }).await.unwrap();
    let exited = match c.request(Request::TermWait { term: info.id, text: None, timeout_ms: 5000 }).await.unwrap() {
        Response::Term { info } => info,
        other => panic!("{other:?}"),
    };
    assert_eq!(exited.exited, Some(3), "its exit status");
    let screen = text(c.request(Request::TermCapture { term: info.id, history: true, format: None }).await.unwrap());
    assert!(screen.contains("got:one") && screen.contains("then:two"), "{screen}");
    // the same, as HTML, and nothing running in it now.
    let html = text(c.request(Request::TermCapture { term: info.id, history: true, format: Some("html".into()) }).await.unwrap());
    assert!(html.contains("<div") && html.contains("got:one"), "{html}");
    assert!(c.request(Request::TermCapture { term: info.id, history: true, format: Some("pdf".into()) }).await.is_err());
    assert!(matches!(c.request(Request::TermProcess { term: info.id }).await.unwrap(), Response::TermProcess { pid: None, .. }));

    // an attached client was streamed the rest.
    events_until(&mut ev, "the output, live", |e| {
        if let Event::TermOutput { bytes, .. } = e {
            seen.extend_from_slice(bytes);
        }
        String::from_utf8_lossy(&seen).contains("then:two")
    })
    .await;

    // waiting for what never comes ends with why: here, at once, as its program has ended.
    let err = c.request(Request::TermWait { term: info.id, text: Some("never".into()), timeout_ms: 5000 }).await.unwrap_err();
    assert!(err.to_string().contains("without showing \"never\""), "{err}");

    // an exited terminal stays until closed, so its output can still be read.
    let listed = match c.request(Request::TermList).await.unwrap() {
        Response::Terms { terms } => terms,
        other => panic!("{other:?}"),
    };
    assert_eq!(listed.len(), 1);
    // told not to stay, an exited terminal goes at once.
    c.request(Request::TermKeepOpen { term: info.id, on: false }).await.unwrap();
    events_until(&mut ev, "and then it's gone", |e| matches!(e, Event::TermRemoved { term } if *term == info.id)).await;
    assert!(c.request(Request::TermCapture { term: info.id, history: false, format: None }).await.is_err());
    d.stop().await;
}

#[tokio::test]
async fn closing_a_running_terminal_hangs_it_up() {
    let mut d = Daemon::start(&["plain"]).await;
    let (c, mut ev) = d.client().await;
    let info = match c.request(Request::TermOpen { session: None, cwd: Some(d.cwd()), command: vec!["sleep 600".into()], cols: 40, rows: 10, agent: false }).await.unwrap() {
        Response::Term { info } => info,
        other => panic!("{other:?}"),
    };
    c.request(Request::TermClose { term: info.id }).await.unwrap();
    events_until(&mut ev, "hung up and forgotten", |e| matches!(e, Event::TermRemoved { term } if *term == info.id)).await;
    let Response::Term { info } = c.request(Request::TermOpen { session: None, cwd: Some(d.cwd()), command: vec!["trap '' HUP; echo deaf; while :; do sleep 1; done".into()], cols: 40, rows: 10, agent: false }).await.unwrap() else { panic!() };
    c.request(Request::TermWait { term: info.id, text: Some("deaf".into()), timeout_ms: 4000 }).await.unwrap();
    c.request(Request::TermClose { term: info.id }).await.unwrap();
    events_until(&mut ev, "stopped though it ignores being hung up on", |e| matches!(e, Event::TermRemoved { term } if *term == info.id)).await;
    d.stop().await;
}

#[tokio::test]
async fn history_staging_by_lines_commits_and_undo_all_go_through_the_daemon() {
    let d = Daemon::start(&["plain"]).await;
    let repo = d.cfg.paths.home.join("graph");
    std::fs::create_dir_all(&repo).unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"]] {
        git(&repo, args);
    }
    std::fs::write(repo.join("a.txt"), "one\ntwo\nthree\nfour\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    let (c, _) = d.client().await;
    let s = create(&c, repo.to_str().unwrap(), None).await;
    let tree = |r: Response| match r {
        Response::WorkTree { tree } => tree,
        other => panic!("{other:?}"),
    };
    let index_of = |path: &str| String::from_utf8(std::process::Command::new("git").arg("-C").arg(&repo).args(["show", &format!(":{path}")]).output().unwrap().stdout).unwrap();

    // two separate changes in one file; stage only the second, by its lines.
    std::fs::write(repo.join("a.txt"), "ONE\ntwo\nthree\nFOUR\nfive\n").unwrap();
    std::fs::write(repo.join("new.txt"), "fresh\n").unwrap();
    let t = tree(c.request(Request::GitWorkTree { session: s.id }).await.unwrap());
    assert!(t.staged.is_empty());
    assert_eq!(t.unstaged.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["a.txt", "new.txt"]);
    let t = tree(c.request(Request::GitStageLines { session: s.id, path: "a.txt".into(), start: 4, end: 5, unstage: false, old: false }).await.unwrap());
    assert_eq!(index_of("a.txt"), "one\ntwo\nthree\nFOUR\nfive\n", "only the lines asked for");
    assert_eq!(t.undo.as_deref(), Some("Stage lines 4–5 of a.txt"));
    assert!(t.staged.iter().any(|f| f.path == "a.txt") && t.unstaged.iter().any(|f| f.path == "a.txt"), "partly staged: in both lists");
    // what's left to stage, and what is staged, each as its own diff.
    let side = |r: Response| match r {
        Response::Diff { diff } => diff.unified,
        other => panic!("{other:?}"),
    };
    let unstaged = side(c.request(Request::GitDiff { session: s.id, path: "a.txt".into(), at: None, index: Some(false) }).await.unwrap());
    let staged = side(c.request(Request::GitDiff { session: s.id, path: "a.txt".into(), at: None, index: Some(true) }).await.unwrap());
    assert!(unstaged.contains("+ONE") && !unstaged.contains("+FOUR"), "{unstaged}");
    assert!(staged.contains("+FOUR") && !staged.contains("+ONE"), "{staged}");

    // and a whole file, then take that back.
    tree(c.request(Request::GitStage { session: s.id, paths: vec!["new.txt".into()] }).await.unwrap());
    let t = tree(c.request(Request::GitUndo { session: s.id }).await.unwrap());
    assert!(!t.staged.iter().any(|f| f.path == "new.txt"), "undone");
    assert_eq!(t.undo.as_deref(), Some("Stage lines 4–5 of a.txt"), "the one before is next");

    // a message for what's staged, from a small model, over the staged diff.
    let Response::Suggested { message } = c.request(Request::GitSuggestMessage { session: s.id }).await.unwrap() else { panic!() };
    assert!(!message.is_empty());
    let asked = d.backend.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].1, "haiku");
    assert!(asked[0].0.contains("+FOUR") && !asked[0].0.contains("+ONE"), "the staged diff, not the rest");

    let Response::Committed { sha } = c.request(Request::GitCommit { session: s.id, message: "second".into() }).await.unwrap() else { panic!() };
    let Response::GitLog { log } = c.request(Request::GitLog { session: s.id, skip: 0, limit: 10 }).await.unwrap() else { panic!() };
    assert_eq!(log.commits.iter().map(|c| c.subject.as_str()).collect::<Vec<_>>(), ["second", "first"]);
    assert_eq!(log.commits[0].sha, sha);
    assert_eq!(log.commits[0].parents, [log.commits[1].sha.clone()]);
    assert!(log.commits[0].refs.iter().any(|r| r == "HEAD -> main"), "{:?}", log.commits[0].refs);
    assert!(!log.more);
    let Response::Changed { files } = c.request(Request::GitShow { session: s.id, sha: sha.clone() }).await.unwrap() else { panic!() };
    assert_eq!(files.iter().map(|f| (f.path.as_str(), f.added, f.removed)).collect::<Vec<_>>(), [("a.txt", 2, 1)]);
    let Response::Diff { diff } = c.request(Request::GitDiff { session: s.id, path: "a.txt".into(), at: Some(sha.clone()), index: None }).await.unwrap() else { panic!() };
    assert_eq!(diff.old.as_deref(), Some("one\ntwo\nthree\nfour\n"));
    assert_eq!(diff.new.as_deref(), Some("one\ntwo\nthree\nFOUR\nfive\n"));

    // undoing the commit puts its changes back to staged; then the line staging.
    let t = tree(c.request(Request::GitUndo { session: s.id }).await.unwrap());
    assert!(t.staged.iter().any(|f| f.path == "a.txt"));
    let Response::GitLog { log } = c.request(Request::GitLog { session: s.id, skip: 0, limit: 10 }).await.unwrap() else { panic!() };
    assert_eq!(log.commits.len(), 1);
    tree(c.request(Request::GitUndo { session: s.id }).await.unwrap());
    assert_eq!(index_of("a.txt"), "one\ntwo\nthree\nfour\n");
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "ONE\ntwo\nthree\nFOUR\nfive\n", "the folder was never touched");

    // nothing left: undo says so. something moved behind tessel's back: undo refuses.
    assert!(c.request(Request::GitUndo { session: s.id }).await.is_err());
    tree(c.request(Request::GitStage { session: s.id, paths: vec!["new.txt".into()] }).await.unwrap());
    std::fs::write(repo.join("new.txt"), "changed\n").unwrap();
    git(&repo, &["add", "new.txt"]);
    let err = c.request(Request::GitUndo { session: s.id }).await.unwrap_err();
    assert!(err.to_string().contains("staged differently since"), "{err}");
    assert!(c.request(Request::GitStage { session: s.id, paths: vec!["../escape".into()] }).await.is_err(), "paths stay inside");
}

#[tokio::test]
async fn a_file_that_isnt_text_gets_something_to_look_at() {
    use base64::Engine as _;
    let d = Daemon::start(&["plain"]).await;
    let dir = d.cfg.paths.home.join("media");
    std::fs::create_dir_all(&dir).unwrap();
    // the smallest valid png: one transparent pixel.
    let png = base64::engine::general_purpose::STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==").unwrap();
    std::fs::write(dir.join("dot.png"), &png).unwrap();
    std::fs::write(dir.join("notes.txt"), "hello from a text file\n".repeat(20)).unwrap();
    let (c, _) = d.client().await;
    let s = create(&c, dir.to_str().unwrap(), None).await;

    let Response::Preview { mime, data, note } = c.request(Request::FsPreview { session: s.id, path: "dot.png".into() }).await.unwrap() else { panic!() };
    assert_eq!(mime, "image/png");
    assert_eq!(base64::engine::general_purpose::STANDARD.decode(data).unwrap(), png, "an image is sent as it is");
    assert!(note.is_none());

    // anything else: a thumbnail, made by the daemon.
    let Response::Preview { mime, data, note } = c.request(Request::FsPreview { session: s.id, path: "notes.txt".into() }).await.unwrap() else { panic!() };
    assert_eq!(mime, "image/png");
    assert!(base64::engine::general_purpose::STANDARD.decode(data).unwrap().starts_with(b"\x89PNG"));
    assert!(note.is_some());

    assert!(c.request(Request::FsPreview { session: s.id, path: "../../etc/hosts".into() }).await.is_err());

    // every file, for finding by name.
    std::fs::create_dir_all(dir.join("node_modules/x")).unwrap();
    std::fs::write(dir.join("node_modules/x/skip.js"), "").unwrap();
    let Response::Paths { paths, more } = c.request(Request::FsIndex { session: s.id }).await.unwrap() else { panic!() };
    assert_eq!(paths, ["dot.png", "notes.txt"], "the heavy folders are left out");
    assert!(!more);
}

#[tokio::test]
async fn removed_lines_are_staged_by_where_they_were() {
    let d = Daemon::start(&["plain"]).await;
    let repo = d.cfg.paths.home.join("removed");
    std::fs::create_dir_all(&repo).unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"]] {
        git(&repo, args);
    }
    std::fs::write(repo.join("f.txt"), "a\nb\nc\nd\ne\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    // two lines gone: b and d.
    std::fs::write(repo.join("f.txt"), "a\nc\ne\n").unwrap();
    let (c, _) = d.client().await;
    let s = create(&c, repo.to_str().unwrap(), None).await;
    c.request(Request::GitStageLines { session: s.id, path: "f.txt".into(), start: 4, end: 4, unstage: false, old: true }).await.unwrap();
    let index = git(&repo, &["show", ":f.txt"]);
    assert_eq!(index, "a\nb\nc\ne", "only d's removal is staged");
}

#[tokio::test]
async fn effort_and_fast_mode_are_kept_reach_the_agent_and_survive_a_restart() {
    let mut d = Daemon::start(&["plain", "plain"]).await;
    let (c, _) = d.client().await;
    let s = create(&c, &d.cwd(), None).await;
    let set_effort = |e: Option<&str>| Request::SessionSetEffort { cmd_id: Uuid::new_v4(), session: s.id, effort: e.map(str::to_owned) };

    // before the agent starts: kept, and it starts with them.
    c.request(set_effort(Some("xhigh"))).await.unwrap();
    c.request(Request::SessionSetFast { cmd_id: Uuid::new_v4(), session: s.id, fast: true }).await.unwrap();
    assert!(c.request(set_effort(Some("extreme"))).await.unwrap_err().to_string().contains("effort is one of"));
    let summary = until(&c, s.id, "the summary says so", |s| s.effort.as_deref() == Some("xhigh") && s.fast).await;
    assert!(summary.fast);
    c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: s.id, text: "hi".into(), attachments: vec![], queue: false }).await.unwrap();
    until(&c, s.id, "the turn to end", |s| s.run_state == RunState::Idle && s.last_seq > 1).await;
    let opts = d.backend.spawned.lock().unwrap().last().cloned().unwrap();
    assert_eq!((opts.effort.as_deref(), opts.fast), (Some("xhigh"), true));

    // with it running: told at once.
    c.request(set_effort(Some("low"))).await.unwrap();
    let told = d.written().iter().any(|w| w["request"]["subtype"] == "apply_flag_settings" && w["request"]["settings"]["effortLevel"] == "low");
    assert!(told, "{:?}", d.written());

    // the model list says what each takes, with the slash commands.
    let Response::Models { models, commands } = c.request(Request::ModelList).await.unwrap() else { panic!() };
    assert!(models.iter().any(|m| m.value == "opus" && m.fast && m.efforts.len() == 5));
    assert!(commands.iter().any(|c| c.name == "review"));

    // a loadout of six is refused.
    let six: Vec<serde_json::Value> = (0..6).map(|i| serde_json::json!({"model": format!("m{i}")})).collect();
    assert!(c.request(Request::SetSettings { patch: serde_json::json!({"models": six}) }).await.unwrap_err().to_string().contains("at most 5"));

    drop(c);
    d.stop().await;
    d.boot(&["plain"]).await;
    let (c, _) = d.client().await;
    let back = list(&c).await.into_iter().find(|x| x.id == s.id).unwrap();
    assert_eq!((back.effort.as_deref(), back.fast), (Some("low"), true));
    d.stop().await;
}

#[tokio::test]
async fn a_conversation_forks_into_a_new_tab_that_carries_on_from_it() {
    let d = Daemon::start(&["plain", "plain"]).await;
    let (c, _) = d.client().await;
    let s = create(&c, &d.cwd(), None).await;
    let fork = |id| Request::SessionFork { cmd_id: Uuid::new_v4(), session: id, workspace: false, before: None };
    // nothing said yet: nothing to fork.
    assert!(c.request(fork(s.id)).await.unwrap_err().to_string().contains("send it a message first"));

    c.request(Request::SessionSetEffort { cmd_id: Uuid::new_v4(), session: s.id, effort: Some("high".into()) }).await.unwrap();
    c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: s.id, text: "hi".into(), attachments: vec![], queue: false }).await.unwrap();
    until(&c, s.id, "the turn to end", |s| s.run_state == RunState::Idle && s.last_seq > 1).await;
    let parent = snapshot(&c, s.id).await;
    // the conversation id the parent's agent reported (with claude, the one tessel gave it;
    // the recording keeps its own).
    let parent_agent = "316819a3-be7f-4600-99dc-fb6704568a83".to_owned();

    let Response::Session { summary: child } = c.request(fork(s.id)).await.unwrap() else { panic!() };
    assert_ne!(child.id, s.id);
    assert_eq!((child.cwd.as_str(), child.effort.as_deref()), (s.cwd.as_str(), Some("high")), "a tab: the same workspace, the same settings");
    assert!(child.goal.ends_with("(fork)"));
    let copied = snapshot(&c, child.id).await;
    assert_eq!(copied.items.len(), parent.items.len(), "it shows the history it carries on from");

    // its agent starts from the parent's conversation, under a new id.
    c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: child.id, text: "and then?".into(), attachments: vec![], queue: false }).await.unwrap();
    until(&c, child.id, "the fork's turn to end", |s| s.run_state == RunState::Idle && s.last_seq > copied.summary.last_seq).await;
    let opts = d.backend.spawned.lock().unwrap().last().cloned().unwrap();
    assert!(opts.resume && opts.fork, "resumed and forked");
    assert_eq!(opts.agent_session_id, parent_agent);
}

#[tokio::test]
async fn a_chat_started_empty_is_named_by_its_first_message() {
    let d = Daemon::start(&["plain"]).await;
    let (c, _) = d.client().await;
    let s = create(&c, &d.cwd(), None).await;
    assert_eq!(s.goal, "untitled");
    c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: s.id, text: "tidy the readme please".into(), attachments: vec![], queue: false }).await.unwrap();
    until(&c, s.id, "a name from what was said", |s| s.goal == "tidy the readme please").await;
}

#[tokio::test]
async fn one_window_follows_several_chats_and_hears_from_each() {
    let d = Daemon::start(&["plain"]).await;
    let (c, mut ev) = d.client().await;
    let a = create(&c, &d.cwd(), None).await;
    let b = create(&c, &d.cwd(), None).await;
    let ghost = SessionId::new();

    let follow = |sessions: Vec<SessionId>| c.request(Request::Follow { sessions, tail: 50 });
    match follow(vec![a.id, ghost]).await.unwrap() {
        Response::Followed { snapshots, missing } => {
            assert_eq!(snapshots.iter().map(|s| s.summary.id).collect::<Vec<_>>(), vec![a.id]);
            assert_eq!(missing, vec![ghost], "a session that isn't there is named, not an error");
        }
        other => panic!("{other:?}"),
    }
    // adding a second only sends the second: the first is already on screen.
    match follow(vec![a.id, b.id]).await.unwrap() {
        Response::Followed { snapshots, .. } => assert_eq!(snapshots.iter().map(|s| s.summary.id).collect::<Vec<_>>(), vec![b.id]),
        other => panic!("{other:?}"),
    }

    for s in [a.id, b.id] {
        c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: s, text: "hello".into(), attachments: vec![], queue: false }).await.unwrap();
    }
    let mut heard = std::collections::HashSet::new();
    events_until(&mut ev, "items from both chats", |e| {
        if let Event::ItemUpserted { session, .. } = e {
            heard.insert(*session);
        }
        heard.len() == 2
    })
    .await;

    // following only b: a goes quiet.
    follow(vec![b.id]).await.unwrap();
    c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: a.id, text: "again".into(), attachments: vec![], queue: false }).await.unwrap();
    c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: b.id, text: "again".into(), attachments: vec![], queue: false }).await.unwrap();
    let seen = events_until(&mut ev, "an item from b", |e| matches!(e, Event::ItemUpserted { session, .. } if *session == b.id)).await;
    assert!(!seen.iter().any(|e| matches!(e, Event::ItemUpserted { session, .. } if *session == a.id)), "unfollowed: no items from a");
}

#[tokio::test]
async fn a_new_workspace_gets_its_files_its_setup_its_ports_and_its_buttons() {
    let d = Daemon::start(&["plain"]).await;
    let repo = d.cfg.paths.home.join("app");
    std::fs::create_dir_all(repo.join(".tessel")).unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"]] {
        git(&repo, args);
    }
    std::fs::write(repo.join(".gitignore"), ".env\n").unwrap();
    std::fs::write(repo.join(".env"), "SECRET=1\n").unwrap();
    std::fs::write(
        repo.join(".tessel/settings.toml"),
        "[scripts]\nsetup = \"echo set up > ready.txt\"\n[scripts.run.dev]\ncommand = \"npm run dev -- --port $TESSEL_PORT\"\n",
    )
    .unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    let (c, _) = d.client().await;
    let create = Request::SessionCreate {
        cmd_id: Uuid::new_v4(), cwd: repo.to_string_lossy().into_owned(), worktree: Some(WorktreeSpec { base: None, name: Some("ws".into()), ..Default::default() }),
        goal: Some("w".into()), prompt: Some("hi".into()), model: None, parent: None, attachments: vec![],
    };
    let Response::Session { summary: s } = c.request(create).await.unwrap() else { panic!() };
    let ws = PathBuf::from(&s.cwd);
    assert_eq!(std::fs::read_to_string(ws.join(".env")).unwrap(), "SECRET=1\n", "the checkout's ignored .env, copied in");

    // its setup ran, in a terminal of the session's.
    let Response::Terms { terms } = c.request(Request::TermList).await.unwrap() else { panic!() };
    assert!(terms.iter().any(|t| t.session == Some(s.id) && t.command == ["echo set up > ready.txt"]), "{terms:?}");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !ws.join("ready.txt").exists() {
        assert!(tokio::time::Instant::now() < deadline, "setup never ran");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // its buttons and its ports.
    let Response::Scripts { scripts, port } = c.request(Request::Scripts { session: s.id }).await.unwrap() else { panic!() };
    assert_eq!(scripts.actions.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["dev"]);
    assert!(scripts.from.last().is_some_and(|f| f.ends_with(".tessel/settings.toml")), "{:?}", scripts.from);
    assert!(port >= 41000 && port % 10 == 0);
    // the agent is told them too.
    until(&c, s.id, "finished", |s| wants(s) == Some(AttentionReason::Finished)).await;
    let env = d.backend.spawned.lock().unwrap()[0].env.clone();
    assert!(env.contains(&("TESSEL_PORT".into(), port.to_string())) && env.contains(&("TESSEL_WORKSPACE_PATH".into(), s.cwd.clone())), "{env:?}");
}

#[tokio::test]
async fn a_restart_hands_over_the_lock_so_nothing_can_start_in_between() {
    use std::os::fd::FromRawFd;
    let tmp = tempfile::Builder::new().prefix("ph").tempdir_in("/tmp").unwrap();
    let paths = Paths::at(tmp.path());
    // the old daemon's lock, and a copy of it, as a restart sends it.
    let old = tesseld::lock_instance(&paths).unwrap();
    let copy = unsafe { std::os::fd::OwnedFd::from_raw_fd(libc::dup(old.fd())) };
    let manifest = tesseld::handoff::Manifest { lock: true, ..Default::default() };
    let backend = Arc::new(ReplayBackend::new(vec![fixture("plain")]));
    // the new daemon starts at once, though the old one hasn't let go yet.
    let started = tokio::time::timeout(Duration::from_secs(2), tesseld::start_with(Config::new(paths.clone()), backend, Some((manifest, vec![copy])))).await;
    let running = started.expect("it didn't wait for the old daemon to leave").unwrap();
    // and at no moment can a third take over: not now, nor once the old one is gone.
    assert!(tesseld::lock_instance(&paths).is_err());
    drop(old);
    assert!(tesseld::lock_instance(&paths).is_err(), "the new daemon holds it");
    running.hub.send(HubMsg::Stop).ok();
    let _ = tokio::time::timeout(Duration::from_secs(5), running.done).await;
}

#[tokio::test]
async fn a_request_after_the_daemon_has_gone_is_refused_at_once_not_left_waiting() {
    let mut d = Daemon::start(&["plain"]).await;
    let (c, _ev) = d.client().await;
    c.request(Request::SessionList).await.unwrap();
    d.stop().await;
    // the connection's end may take a moment to be noticed; after that, nothing waits.
    tokio::time::sleep(Duration::from_millis(100)).await;
    for _ in 0..3 {
        let answer = tokio::time::timeout(Duration::from_secs(2), c.request(Request::SessionList)).await;
        assert!(matches!(answer, Ok(Err(_))), "refused at once, not waited on: {answer:?}");
    }
    assert!(c.is_closed(), "and it says so, for whoever holds it to connect again");
}

#[tokio::test]
async fn waiting_for_text_a_finished_program_never_showed_ends_at_once() {
    let d = Daemon::start(&["plain"]).await;
    let (c, _ev) = d.client().await;
    let Response::Term { info } = c.request(Request::TermOpen { session: None, cwd: Some(d.cwd()), command: vec!["echo Dev server running".into()], cols: 80, rows: 24, agent: false }).await.unwrap() else { panic!() };
    let started = std::time::Instant::now();
    let waited = c.request(Request::TermWait { term: info.id, text: Some("Local:".into()), timeout_ms: 30_000 }).await;
    let err = waited.unwrap_err().to_string();
    assert!(started.elapsed() < Duration::from_secs(5), "not the whole 30s");
    assert!(err.contains("without showing") && err.contains("Dev server running"), "says so, and what it shows instead: {err}");
}

#[tokio::test]
async fn signing_in_again_moves_the_agents_onto_the_new_sign_in() {
    let d = Daemon::start(&["plain", "resume"]).await;
    let (c, _) = d.client().await;
    let s = create(&c, &d.cwd(), Some("hi")).await;
    let done = until(&c, s.id, "a warm agent, between turns", |s| s.warm && wants(s) == Some(AttentionReason::Finished)).await;

    // a new token, brought from a mac (or pasted): the agent is let go, its chat kept.
    let remote = d.cfg.paths.home.join("remote");
    std::fs::create_dir_all(&remote).unwrap();
    std::fs::write(remote.join("claude-token"), "sk-ant-oat01-another-account").unwrap();
    until(&c, s.id, "let go", |s| !s.warm).await;

    c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: s.id, text: "still there?".into(), attachments: vec![], queue: false }).await.unwrap();
    until(&c, s.id, "second turn", |s| s.last_seq > done.last_seq && wants(s) == Some(AttentionReason::Finished)).await;
    let spawned = d.backend.spawned.lock().unwrap().clone();
    assert_eq!(spawned.len(), 2);
    assert!(spawned[1].resume, "the conversation carries on");
    assert!(spawned[1].env.iter().any(|(k, v)| k == "CLAUDE_CODE_OAUTH_TOKEN" && v == "sk-ant-oat01-another-account"), "on the new sign-in");
}

#[tokio::test]
async fn notifications_change_a_part_at_a_time_and_are_kept() {
    let mut d = Daemon::start(&["plain"]).await;
    let (c, _) = d.client().await;
    let notify = |r: Response| {
        let Response::Settings { settings } = r else { panic!("{r:?}") };
        settings.notify.expect("a daemon this new keeps them")
    };
    let first = notify(c.request(Request::Settings).await.unwrap());
    assert_eq!(first, tessel_proto::Notify::default());
    let now = notify(c.request(Request::SetSettings { patch: serde_json::json!({"notify": {"finished": false}}) }).await.unwrap());
    assert!(!now.finished && now.permission && now.changed_ms > 0);
    let now = notify(c.request(Request::SetSettings { patch: serde_json::json!({"notify": {"quiet": {"on": true, "from_min": 1350}}}) }).await.unwrap());
    assert!(!now.finished && now.quiet.on && now.quiet.from_min == 1350 && now.quiet.to_min == 480);
    for (patch, says) in [(serde_json::json!({"finnished": true}), "there's no setting \"notify.finnished\""), (serde_json::json!({"quiet": {"to_min": 1440}}), "0 to 1439"), (serde_json::json!("off"), "changes with an object")] {
        let err = c.request(Request::SetSettings { patch: serde_json::json!({"notify": patch}) }).await.unwrap_err();
        assert!(err.to_string().contains(says), "{err}");
    }
    drop(c);
    d.stop().await;
    d.boot(&["plain"]).await;
    let (c, _) = d.client().await;
    assert_eq!(notify(c.request(Request::Settings).await.unwrap()), now, "kept across a restart");
    d.stop().await;
}

async fn archive(c: &Client, session: SessionId, on: bool) -> Result<Response, tessel_client::ClientError> {
    c.request(Request::SessionArchive { cmd_id: Uuid::new_v4(), session, on }).await
}

#[tokio::test]
async fn an_archived_chat_keeps_everything_until_you_restore_it_or_write_to_it() {
    let mut d = Daemon::start(&["plain"]).await;
    let (c, _) = d.client().await;
    let s = create(&c, &d.cwd(), Some("hi")).await;
    until(&c, s.id, "a warm agent, between turns", |s| s.warm && wants(s) == Some(AttentionReason::Finished)).await;
    let Response::Session { summary } = archive(&c, s.id, true).await.unwrap() else { panic!() };
    let at = summary.archived_ms.expect("archived");
    until(&c, s.id, "its agent let go, and nothing asked of you", |s| !s.warm && s.attention.is_none() && s.run_state == RunState::Idle).await;
    let Response::Session { summary } = archive(&c, s.id, true).await.unwrap() else { panic!() };
    assert_eq!(summary.archived_ms, Some(at), "archiving twice changes nothing");
    let Response::Found { messages } = c.request(Request::Find { text: "hi".into(), limit: 0 }).await.unwrap() else { panic!() };
    assert!(messages.iter().any(|m| m.session == s.id), "it can still be searched");

    d.stop().await;
    d.boot(&["plain"]).await;
    let (c, _) = d.client().await;
    assert_eq!(list(&c).await[0].archived_ms, Some(at), "it stays archived over a restart");
    assert_eq!(said(&snapshot(&c, s.id).await), ["hi"]);
    let Response::Session { summary } = archive(&c, s.id, false).await.unwrap() else { panic!() };
    assert_eq!(summary.archived_ms, None);

    archive(&c, s.id, true).await.unwrap();
    c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: s.id, text: "one more thing".into(), attachments: vec![], queue: false }).await.unwrap();
    until(&c, s.id, "back once you write to it", |s| s.archived_ms.is_none() && wants(s) == Some(AttentionReason::Finished)).await;

    archive(&c, s.id, true).await.unwrap();
    c.request(Request::SessionDelete { cmd_id: Uuid::new_v4(), session: s.id, remove_worktree: false }).await.unwrap();
    let Response::Session { summary } = c.request(Request::SessionRestore { session: s.id }).await.unwrap() else { panic!() };
    assert_eq!(summary.archived_ms, None, "a chat back from the deleted ones is in the list");
}

#[tokio::test]
async fn a_chat_that_works_or_waits_on_you_is_not_archived_and_the_refusal_says_why() {
    let d = Daemon::start(&["perm_allow"]).await;
    let (c, _) = d.client().await;
    let s = create(&c, &d.cwd(), Some("please write the file")).await;
    until(&c, s.id, "needs permission", |s| s.run_state == RunState::NeedsPermission).await;
    let refused = |r: Result<Response, tessel_client::ClientError>| match r {
        Err(tessel_client::ClientError::Rpc(e)) => (e.code, e.message),
        other => panic!("{other:?}"),
    };
    assert_eq!(refused(archive(&c, s.id, true).await), (ErrorCode::Conflict, "this chat waits on your answer".into()));
    let still = list(&c).await.remove(0);
    assert!(still.warm && still.archived_ms.is_none() && still.run_state == RunState::NeedsPermission, "and it was left alone");
    assert_eq!(refused(archive(&c, SessionId::new(), true).await).0, ErrorCode::NotFound);

    let request_id = snapshot(&c, s.id).await.pending[0].request_id.clone();
    c.request(Request::PermissionRespond { cmd_id: Uuid::new_v4(), session: s.id, request_id, decision: PermissionDecision::Allow { updated_input: None } }).await.unwrap();
    until(&c, s.id, "finished", |s| wants(s) == Some(AttentionReason::Finished)).await;
    archive(&c, s.id, true).await.unwrap();
}

#[tokio::test]
async fn deleted_chats_are_kept_thirty_days() {
    let mut d = Daemon::start(&["plain"]).await;
    let (c, _) = d.client().await;
    let s = create(&c, &d.cwd(), None).await;
    let t = create(&c, &d.cwd(), None).await;
    for id in [s.id, t.id] {
        c.request(Request::SessionDelete { cmd_id: Uuid::new_v4(), session: id, remove_worktree: false }).await.unwrap();
    }
    d.stop().await;
    let old = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64 - tessel_proto::KEEP_DELETED_MS - 60_000) as i64;
    rusqlite::Connection::open(d.cfg.paths.db()).unwrap().execute("UPDATE deleted SET deleted_ms = ?1 WHERE id = ?2", rusqlite::params![old, s.id.to_string()]).unwrap();
    d.boot(&["plain"]).await;
    let (c, _) = d.client().await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while deleted(&c).await.len() != 1 {
        assert!(tokio::time::Instant::now() < deadline, "a month-old one wasn't let go");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(deleted(&c).await[0].id, t.id, "the recent one stays");
}


fn write_workflow(d: &Daemon, file: &str, yaml: &str) {
    let dir = d.cfg.paths.home.join("workflows");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(file), yaml).unwrap();
}

async fn run_of(c: &Client, head: SessionId, what: &str, pred: impl Fn(&tessel_proto::Run) -> bool) -> tessel_proto::Run {
    until(c, head, what, |s| s.run.as_ref().is_some_and(&pred)).await.run.unwrap()
}

fn pick(value: &str, label: &str) -> tessel_proto::Pick {
    tessel_proto::Pick { value: serde_json::Value::String(value.into()), label: label.into() }
}

#[tokio::test]
async fn a_workflow_runs_its_steps_in_order_and_keeps_its_doc() {
    let d = Daemon::start(&["plain+"]).await;
    let folder = d.cfg.paths.home.join("out");
    write_workflow(&d, "notes.yaml", &format!(r#"
name: Notes
title: "Notes on {{{{topic.label}}}}"
folder: {}
inputs:
  topic: {{ label: Topic, type: select, options: [{{ value: lim, label: Limits }}] }}
steps:
  - id: gather
    prompt: Gather what you know about {{{{topic.label}}}} ({{{{topic}}}}).
  - shell: echo checked > checked.txt
  - prompt: "Write the notes from: {{{{steps.gather.text}}}}"
    fresh: true
    doc: true
"#, folder.display()));
    let (c, _) = d.client().await;
    let Response::Workflows { workflows } = c.request(Request::Workflows { cwd: None }).await.unwrap() else { panic!() };
    assert_eq!((workflows.len(), workflows[0].problems.len()), (1, 0), "{:?}", workflows[0].problems);
    let Response::Choices { choices } = c.request(Request::WorkflowOptions { workflow: "notes".into(), input: "topic".into(), picked: Default::default(), cwd: None, fresh: false }).await.unwrap() else { panic!() };
    assert_eq!(choices[0].label, "Limits");

    match c.request(Request::WorkflowRun { workflow: "notes".into(), picked: Default::default(), cwd: None }).await {
        Err(tessel_client::ClientError::Rpc(e)) => assert!(e.message.contains("needs Topic"), "{}", e.message),
        other => panic!("a missing input is refused: {other:?}"),
    }
    let picked = [("topic".to_owned(), pick("lim", "Limits"))].into_iter().collect();
    let Response::Session { summary: head } = c.request(Request::WorkflowRun { workflow: "notes".into(), picked, cwd: None }).await.unwrap() else { panic!() };
    assert_eq!(head.goal, "Notes on Limits");
    assert_eq!(head.cwd, folder.to_string_lossy());

    let run = run_of(&c, head.id, "the run to finish", |r| r.done()).await;
    assert_eq!(run.failed, None);
    assert!(run.steps.iter().all(|s| s.state == tessel_proto::StepState::Done), "{:?}", run.steps);
    assert_eq!(std::fs::read_to_string(folder.join("checked.txt")).unwrap().trim(), "checked", "the shell step ran in the run's folder");
    let doc = run.doc.expect("a doc");
    assert!(!std::fs::read_to_string(&doc).unwrap().trim().is_empty());
    assert_ne!(run.steps[2].session, Some(head.id), "the fresh step has a tab of its own");
    let tab = list(&c).await.into_iter().find(|s| Some(s.id) == run.steps[2].session).expect("the fresh tab");
    assert_eq!((tab.cwd.as_str(), tab.parent), (head.cwd.as_str(), Some(head.id)));

    let written = d.backend.written.lock().unwrap().join("\n");
    assert!(written.contains("Gather what you know about Limits (lim)."), "the step's prompt, filled in");
    assert!(written.contains("What was done so far"), "the fresh step is told what came before");
    assert!(written.contains("final message and nothing else"), "the doc step is asked for the doc itself");
}

#[tokio::test]
async fn an_ask_step_waits_for_your_answer_before_going_on() {
    let d = Daemon::start(&["plain+"]).await;
    write_workflow(&d, "chat.yaml", "name: Chat\nsteps:\n  - ask: What should I focus on?\n  - prompt: Go on with that.\n");
    let (c, _) = d.client().await;
    let Response::Session { summary: head } = c.request(Request::WorkflowRun { workflow: "chat".into(), picked: Default::default(), cwd: None }).await.unwrap() else { panic!() };
    let asking = run_of(&c, head.id, "the question to be asked", |r| r.steps[0].state == tessel_proto::StepState::Asking).await;
    assert_eq!(asking.at, 0);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let still = until(&c, head.id, "still asking", |_| true).await.run.unwrap();
    assert_eq!(still.steps[1].state, tessel_proto::StepState::Waiting, "nothing goes on until you answer");

    c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: head.id, text: "limits, mostly".into(), attachments: vec![], queue: false }).await.unwrap();
    let run = run_of(&c, head.id, "the run to finish", |r| r.done()).await;
    assert!(run.steps.iter().all(|s| s.state == tessel_proto::StepState::Done), "{:?}", run.steps);
}

#[tokio::test]
async fn an_agent_can_ask_with_a_form_and_wait_for_the_answer() {
    let d = Daemon::start(&["plain"]).await;
    let (agent, _) = d.client().await;
    let (window, _) = d.client().await;
    let s = create(&agent, &d.cwd(), None).await;
    let bad = agent.request(Request::Ask { session: s.id, form: serde_json::json!({"fields": [{"id": "x", "label": "X", "type": "select"}]}) }).await;
    assert!(matches!(bad, Err(tessel_client::ClientError::Rpc(e)) if e.message.contains("needs options")));

    let form = serde_json::json!({"title": "Which one?", "fields": [{"id": "pick", "label": "Pick", "type": "select", "options": ["a", "b"]}, {"id": "why", "label": "Why", "type": "long", "optional": true}]});
    let agent = std::sync::Arc::new(agent);
    let asking = tokio::spawn({
        let agent = agent.clone();
        let id = s.id;
        async move { agent.request(Request::Ask { session: id, form }).await }
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let surface = loop {
        let snap = snapshot(&window, s.id).await;
        if let Some(name) = snap.items.iter().find_map(|i| match &i.body {
            ItemBody::Surface { surface, node, .. } if node["k"] == "form" => Some(surface.clone()),
            _ => None,
        }) {
            break name;
        }
        assert!(tokio::time::Instant::now() < deadline, "the form never showed");
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert!(!asking.is_finished(), "the agent waits");
    let waiting = until(&window, s.id, "waiting on you", |s| s.run_state == RunState::NeedsInput).await;
    assert_eq!((wants(&waiting), waiting.activity.as_deref()), (Some(AttentionReason::NeedsInput), Some("asked you a question")));
    window.request(Request::AskAnswer { session: s.id, surface: surface.clone(), answers: serde_json::json!({"pick": "b"}) }).await.unwrap();
    let Ok(Ok(Response::Answered { answers })) = asking.await else { panic!("the agent hears the answer") };
    assert_eq!(answers, serde_json::json!({"pick": "b"}));
    let snap = snapshot(&window, s.id).await;
    let answered = snap.items.iter().find_map(|i| match &i.body {
        ItemBody::Surface { surface: n, node, .. } if *n == surface => Some(node.clone()),
        _ => None,
    });
    assert_eq!(answered.unwrap()["p"]["answered"], true, "the form shows it was answered");
    let again = window.request(Request::AskAnswer { session: s.id, surface, answers: serde_json::json!({}) }).await;
    assert!(matches!(again, Err(tessel_client::ClientError::Rpc(e)) if e.message.contains("isn't waiting")));
    let after = until(&window, s.id, "not waiting any more", |s| s.run_state != RunState::NeedsInput).await;
    assert_eq!(wants(&after), None);
}

#[tokio::test]
async fn visual_mode_shows_the_agents_commands_even_when_it_was_turned_on_mid_turn() {
    let d = Daemon::start(&["perm_allow"]).await;
    let (c, _) = d.client().await;
    let s = create(&c, &d.cwd(), Some("please write the file")).await;
    until(&c, s.id, "needs permission", |s| s.run_state == RunState::NeedsPermission).await;
    c.request(Request::SessionSetVisual { session: s.id, visual: true }).await.unwrap();
    let snap = snapshot(&c, s.id).await;
    let answer = Request::PermissionRespond { cmd_id: Uuid::new_v4(), session: s.id, request_id: snap.pending[0].request_id.clone(), decision: PermissionDecision::Allow { updated_input: None } };
    c.request(answer).await.unwrap();
    until(&c, s.id, "finished", |s| wants(s) == Some(AttentionReason::Finished)).await;

    let Response::Terms { terms } = c.request(Request::TermList).await.unwrap() else { panic!() };
    let mirror = terms.iter().find(|t| t.agent && t.session == Some(s.id)).expect("a terminal showing its commands");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let Response::TermText { text } = c.request(Request::TermCapture { term: mirror.id, history: true, format: None }).await.unwrap() else { panic!() };
        if text.contains("echo tessel-fixture > out.txt") {
            assert!(text.contains("Write tessel-fixture text into out.txt"), "headed by what it's for: {text}");
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "the command never showed: {text:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_chat_gets_a_short_name_unless_you_gave_it_one() {
    let d = Daemon::start_with(&["plain"], |cfg| cfg.titles = true).await;
    let (c, _) = d.client().await;
    let s = create(&c, &d.cwd(), Some("hey can you look at the open prs and tell me if they're good to merge")).await;
    let named = until(&c, s.id, "named", |s| s.goal != "hey can you look at the open prs and tell me if they're good to merge" && !s.goal.is_empty()).await;
    assert_eq!(named.goal, "fix: what the replay agent would say");
    let asked = d.backend.asked.lock().unwrap().clone();
    assert!(asked.iter().any(|(q, m)| m == "haiku" && q.contains("open prs")), "{asked:?}");

    let Response::Session { summary: mine } = c
        .request(Request::SessionCreate { cmd_id: Uuid::new_v4(), cwd: d.cwd(), worktree: None, goal: Some("Mine".into()), prompt: Some("do it".into()), model: None, parent: None, attachments: vec![] })
        .await
        .unwrap()
    else {
        panic!()
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(list(&c).await.into_iter().find(|x| x.id == mine.id).unwrap().goal, "Mine", "a name you gave stays");
}

#[tokio::test]
async fn a_picture_the_agent_showed_can_be_fetched_and_nothing_else() {
    let d = Daemon::start(&["plain"]).await;
    let (c, _) = d.client().await;
    let s = create(&c, &d.cwd(), Some("hi")).await;
    until(&c, s.id, "finished", |s| wants(s) == Some(AttentionReason::Finished)).await;
    let not_said = c.request(Request::ChatImage { session: s.id, path: "/etc/hosts.png".into() }).await;
    assert!(matches!(not_said, Err(tessel_client::ClientError::Rpc(e)) if e.message.contains("only a picture")));
    let not_picture = c.request(Request::ChatImage { session: s.id, path: "/etc/hosts".into() }).await;
    assert!(not_picture.is_err());
}

#[tokio::test]
async fn a_change_is_proved_against_the_house_rules_and_a_failed_proof_holds_the_ship() {
    use tessel_proto::proof::{Severity, Verdict};
    let d = Daemon::start(&["plain"]).await;
    let repo = d.cfg.paths.home.join("repo");
    std::fs::create_dir_all(repo.join("src/k8s")).unwrap();
    std::fs::create_dir_all(repo.join(".tessel/rules")).unwrap();
    std::fs::write(repo.join("src/k8s/deploy.go"), "package k8s\n").unwrap();
    std::fs::write(repo.join(".tessel/rules/k8s.md"), "---\npaths: \"**/k8s/**\"\n---\nKubernetes objects change only through the reconciler.\n").unwrap();
    std::fs::write(repo.join(".tessel/settings.toml"), "[proof]\nverify = \"true\"\nlenses = [\"rules\", \"correctness\"]\n").unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["add", "-A"], &["commit", "-q", "-m", "feat: start"]] {
        git(&repo, args);
    }
    d.backend.reviews.lock().unwrap().extend([
        ("one thing only: rules".to_owned(), "```json\n[{\"file\":\"src/k8s/deploy.go\",\"line\":2,\"severity\":\"block\",\"rule\":\"k8s\",\"title\":\"Updates the object directly\",\"why\":\"client.Update skips the reconciler\"}]\n```".to_owned()),
        ("one thing only: correctness".to_owned(), "```json\n[{\"file\":\"src/k8s/deploy.go\",\"line\":2,\"severity\":\"warn\",\"title\":\"Imagined problem\",\"why\":\"maybe\"}]\n```".to_owned()),
        ("Other reviewers reported".to_owned(), "```json\n[{\"n\":0,\"real\":true},{\"n\":1,\"real\":false}]\n```".to_owned()),
    ]);
    let (c, _) = d.client().await;
    let req = Request::SessionCreate {
        cmd_id: Uuid::new_v4(), cwd: repo.to_string_lossy().into_owned(), worktree: Some(WorktreeSpec { base: None, name: Some("direct".into()), ..Default::default() }),
        goal: Some("make deploys faster".into()), prompt: None, model: None, parent: None, attachments: vec![],
    };
    let Response::Session { summary: s } = c.request(req).await.unwrap() else { panic!() };
    let ws = PathBuf::from(&s.cwd);
    std::fs::write(ws.join("src/k8s/deploy.go"), "package k8s\nfunc Deploy() { client.Update(obj) }\n").unwrap();

    c.request(Request::ProofRun { session: s.id, anyway: false }).await.unwrap();
    let done = until(&c, s.id, "proved", |s| s.proof.as_ref().is_some_and(|p| p.verdict.done())).await;
    let p = done.proof.unwrap();
    assert_eq!(p.verdict, Verdict::Failed);
    assert_eq!(p.rules.iter().filter(|r| *r == "k8s").count(), 1, "the rule for those paths applied");
    assert!(p.verify.iter().all(|v| v.ok));
    let k8s = p.findings.iter().find(|f| f.rule.as_deref() == Some("k8s")).expect("the rule's finding");
    assert_eq!((k8s.severity.clone(), k8s.confirmed, k8s.file.as_deref(), k8s.line), (Severity::Block, Some(true), Some("src/k8s/deploy.go"), Some(2)));
    assert_eq!(p.findings.iter().find(|f| f.title == "Imagined problem").unwrap().confirmed, Some(false), "refuted on a second look");
    let asked = d.backend.asked.lock().unwrap().clone();
    assert!(asked.iter().any(|(q, _)| q.contains("one thing only: rules") && q.contains("reconciler") && q.contains("client.Update")), "the reviewer sees the rule and the change");

    let ship = |force| Request::Ship { session: s.id, step: ShipStep::Push, force };
    match c.request(ship(false)).await {
        Err(tessel_client::ClientError::Rpc(e)) => assert!(e.code == ErrorCode::Conflict && e.message.starts_with("proof failed"), "{e:?}"),
        other => panic!("shipped past a failed proof: {other:?}"),
    }
    let forced = c.request(ship(true)).await;
    assert!(!matches!(&forced, Err(tessel_client::ClientError::Rpc(e)) if e.message.starts_with("proof failed")), "ship anyway goes past it");
    until(&c, s.id, "the override is kept", |s| s.proof.as_ref().is_some_and(|p| p.overridden)).await;

    std::fs::write(ws.join("src/k8s/deploy.go"), "package k8s\nfunc Deploy() { reconcile(obj) }\n").unwrap();
    let changed = c.request(ship(false)).await;
    assert!(!matches!(&changed, Err(tessel_client::ClientError::Rpc(e)) if e.message.starts_with("proof failed")), "a proof of different code doesn't hold this one");
}

#[tokio::test]
async fn a_panel_reads_the_change_once_and_each_reviewer_only_hears_what_to_look_for() {
    let d = Daemon::start(&["plain"]).await;
    let repo = d.cfg.paths.home.join("repo");
    std::fs::create_dir_all(repo.join(".tessel")).unwrap();
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    std::fs::write(repo.join(".tessel/settings.toml"), "[proof]\nverify = \"true\"\nlenses = [\"security\", \"correctness\"]\n").unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["add", "-A"], &["commit", "-q", "-m", "feat: start"]] {
        git(&repo, args);
    }
    d.backend.reviews.lock().unwrap().push(("one thing only: security".to_owned(), "```json\n[{\"file\":\"a.txt\",\"line\":1,\"severity\":\"block\",\"title\":\"Anyone can read it\",\"why\":\"no check\"}]\n```".to_owned()));
    std::fs::write(repo.join("a.txt"), "only this line changed\n").unwrap();
    let (c, _) = d.client().await;
    let s = create(&c, &repo.to_string_lossy(), None).await;
    for shares in [true, false] {
        d.backend.shares.store(shares, std::sync::atomic::Ordering::SeqCst);
        d.backend.carried.lock().unwrap().clear();
        c.request(Request::ProofRun { session: s.id, anyway: false }).await.unwrap();
        let p = until(&c, s.id, "proved", |s| s.proof.as_ref().is_some_and(|p| p.verdict.done())).await.proof.unwrap();
        assert!(p.reviewers.iter().all(|r| r.error.is_none()) && p.reviewers.len() == 3, "{:?}", p.reviewers);
        let asked = d.backend.carried.lock().unwrap().clone();
        let (whole, short): (Vec<_>, Vec<_>) = asked.into_iter().partition(|(q, _)| q.contains("only this line changed"));
        if shares {
            assert_eq!(whole.len(), 1, "the change is sent once");
            assert!(whole[0].0.ends_with("reply with only: ok\n") && whole[0].1.is_none());
            assert_eq!(short.len(), 3, "two reviewers and the recheck");
            assert!(short.iter().all(|(q, after)| after.as_deref() == Some("job-1") && q.contains("## What to look for")), "{short:?}");
        } else {
            assert_eq!((whole.len(), short.len()), (3, 0), "an agent that can't carry on gets all of it each time");
            assert!(whole.iter().all(|(q, after)| after.is_none() && q.contains("## What to look for")));
        }
        std::fs::write(repo.join("a.txt"), "again only this line changed\n").unwrap();
    }
}

#[tokio::test]
async fn a_failing_check_stops_a_proof_before_any_reviewer_is_paid_for() {
    use tessel_proto::proof::Verdict;
    let d = Daemon::start(&["plain"]).await;
    let repo = d.cfg.paths.home.join("repo");
    std::fs::create_dir_all(repo.join(".tessel")).unwrap();
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    std::fs::write(repo.join(".tessel/settings.toml"), "[proof]\nverify = \"echo 'error: it broke' && false\"\n").unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["add", "-A"], &["commit", "-q", "-m", "feat: start"]] {
        git(&repo, args);
    }
    std::fs::write(repo.join("a.txt"), "two\n").unwrap();
    let (c, _) = d.client().await;
    let s = create(&c, &repo.to_string_lossy(), None).await;
    c.request(Request::ProofRun { session: s.id, anyway: false }).await.unwrap();
    let p = until(&c, s.id, "proved", |s| s.proof.as_ref().is_some_and(|p| p.verdict.done())).await.proof.unwrap();
    assert_eq!(p.verdict, Verdict::Failed);
    assert!(p.verify[0].output.contains("error: it broke"));
    assert!(p.reviewers.is_empty() && p.cost_usd == 0.0);
    assert!(!d.backend.asked.lock().unwrap().iter().any(|(q, _)| q.contains("about to review a change")), "no reviewer was asked");
}

#[tokio::test]
async fn reviewers_read_while_a_slow_check_runs_and_a_quick_failure_never_costs_the_next_round_its_reviewers() {
    use tessel_proto::proof::Verdict;
    let d = Daemon::start_with(&["plain"], |cfg| cfg.slow_ms = 300).await;
    let repo = d.cfg.paths.home.join("repo");
    std::fs::create_dir_all(repo.join(".tessel")).unwrap();
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    std::fs::write(repo.join(".tessel/settings.toml"), "[proof]\nverify = [\"sleep 1.5; echo 'error: too late' && false\"]\nlenses = [\"security\", \"correctness\"]\n").unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["add", "-A"], &["commit", "-q", "-m", "feat: start"]] {
        git(&repo, args);
    }
    d.backend.reviews.lock().unwrap().push(("one thing only: security".to_owned(), "```json\n[{\"file\":\"a.txt\",\"line\":1,\"severity\":\"block\",\"title\":\"Anyone can read it\",\"why\":\"no check\"}]\n```".to_owned()));
    std::fs::write(repo.join("a.txt"), "two\n").unwrap();
    let (c, _) = d.client().await;
    let s = create(&c, &repo.to_string_lossy(), None).await;
    c.request(Request::ProofRun { session: s.id, anyway: false }).await.unwrap();
    let p = until(&c, s.id, "proved", |s| s.proof.as_ref().is_some_and(|p| p.verdict.done())).await.proof.unwrap();
    assert_eq!(p.verdict, Verdict::Failed);
    let report = p.report();
    assert!(report.contains("error: too late") && report.contains("Anyone can read it") && report.contains("fix both in one go"), "{report}");
    assert!(p.tried.is_empty(), "nobody tries by hand what already fails its checks");

    let quick = tessel_proto::proof::Proof { reviewers: Vec::new(), ..p.clone() };
    assert_eq!(tesseld::proof::focus_after(&quick), None, "nobody has read it yet, so the next round gets everyone");
    assert!(tesseld::proof::focus_after(&p).is_some_and(|f| f.contains(&"security".to_owned())));
}

#[tokio::test]
async fn new_tests_must_fail_without_a_fix_but_tests_alone_for_working_code_are_fine() {
    let d = Daemon::start(&["plain"]).await;
    let repo = d.cfg.paths.home.join("repo");
    std::fs::create_dir_all(repo.join(".tessel")).unwrap();
    std::fs::create_dir_all(repo.join("tests")).unwrap();
    std::fs::write(repo.join("value"), "1\n").unwrap();
    std::fs::write(repo.join(".tessel/settings.toml"), "[proof]\nverify = \"for t in tests/*.sh; do sh $t || exit 1; done\"\nlenses = [\"correctness\"]\n").unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["add", "-A"], &["commit", "-q", "-m", "feat: start"]] {
        git(&repo, args);
    }
    let (c, _) = d.client().await;
    let s = create(&c, &repo.to_string_lossy(), None).await;
    let fail_before = |p: &tessel_proto::proof::Proof| p.verify.iter().find(|v| v.command.starts_with("the new tests fail without the change")).cloned();

    std::fs::write(repo.join("tests/covers.sh"), "grep -q 1 value\n").unwrap();
    c.request(Request::ProofRun { session: s.id, anyway: false }).await.unwrap();
    let p = until(&c, s.id, "proved", |s| s.proof.as_ref().is_some_and(|p| p.verdict.done())).await.proof.unwrap();
    assert!(fail_before(&p).is_none(), "tests for code that already works aren't held to failing first: {:?}", p.verify);

    std::fs::write(repo.join("value"), "2\n").unwrap();
    std::fs::write(repo.join("tests/covers.sh"), "true\n").unwrap();
    c.request(Request::ProofRun { session: s.id, anyway: false }).await.unwrap();
    let p = until(&c, s.id, "proved again", |x| x.proof.as_ref().is_some_and(|p| p.verdict.done() && p.files == 2)).await.proof.unwrap();
    let v = fail_before(&p).expect("a fix with tests gets the check");
    assert!(!v.ok, "a test that passes without the fix doesn't count");
}

#[tokio::test]
async fn a_repository_that_opts_in_is_proved_after_each_turn_but_never_twice_for_the_same_code() {
    let d = Daemon::start(&["plain+"]).await;
    let repo = d.cfg.paths.home.join("repo");
    std::fs::create_dir_all(repo.join(".tessel")).unwrap();
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    std::fs::write(repo.join(".tessel/settings.toml"), "[proof]\nauto = true\nlenses = [\"correctness\"]\n").unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["add", "-A"], &["commit", "-q", "-m", "feat: start"]] {
        git(&repo, args);
    }
    std::fs::write(repo.join("a.txt"), "two\n").unwrap();
    let (c, _) = d.client().await;
    let s = create(&c, &repo.to_string_lossy(), Some("change it")).await;
    let first = until(&c, s.id, "proved by itself", |s| s.proof.as_ref().is_some_and(|p| p.verdict.done())).await.proof.unwrap();
    let reviews = || d.backend.asked.lock().unwrap().iter().filter(|(q, _)| q.contains("about to review a change")).count();
    assert_eq!(reviews(), 1);

    c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: s.id, text: "anything else?".into(), attachments: vec![], queue: false }).await.unwrap();
    until(&c, s.id, "the second turn ended", |s| s.run_state == RunState::Idle && s.last_seq > 0).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(reviews(), 1, "nothing changed, so nothing is paid for again");
    assert_eq!(list(&c).await.iter().find(|x| x.id == s.id).unwrap().proof.as_ref().unwrap().started_ms, first.started_ms);
}

async fn task_until(c: &Client, id: &str, what: &str, pred: impl Fn(&tessel_proto::task::Task) -> bool) -> tessel_proto::task::Task {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let Response::Tasks { tasks } = c.request(Request::TaskList).await.unwrap() else { panic!() };
        let t = tasks.into_iter().find(|t| t.id == id);
        if let Some(t) = &t
            && pred(t)
        {
            let Response::TaskEvents { events } = c.request(Request::TaskEvents { since: None, task: Some(id.to_owned()), limit: 10_000 }).await.unwrap() else { panic!() };
            let illegal: Vec<_> = events.iter().filter(|e| e.kind == tessel_proto::task::TaskEventKind::Illegal).collect();
            assert!(illegal.is_empty(), "{id} tried a move the factory doesn't allow: {illegal:#?}");
            return t.clone();
        }
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for: {what}. last: {t:?}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn a_task_runs_in_its_own_workspace_is_proved_sent_back_and_landed_in_order() {
    use tessel_proto::task::{TaskAct, TaskState};
    let d = Daemon::start(&["plain+"]).await;
    let repo = d.cfg.paths.home.join("repo");
    std::fs::create_dir_all(repo.join(".tessel")).unwrap();
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    std::fs::write(repo.join(".tessel/settings.toml"), "[proof]\nverify = \"test ! -f broken\"\nlenses = [\"correctness\"]\n").unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["add", "-A"], &["commit", "-q", "-m", "feat: start"]] {
        git(&repo, args);
    }
    let (c, _) = d.client().await;
    let make = |title: &str, deps: Vec<String>| Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: title.into(), spec: "keep it small".into(), deps, parent: None, ready: true, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false };
    let Response::Task { task: first } = c.request(make("Count higher", vec![])).await.unwrap() else { panic!() };
    let Response::Task { task: second } = c.request(make("Then count lower", vec![first.id.clone()])).await.unwrap() else { panic!() };

    let first = task_until(&c, &first.id, "worked and proved", |t| t.state == TaskState::Review).await;
    let s = first.session.expect("it got a session");
    let summary = list(&c).await.into_iter().find(|x| x.id == s).unwrap();
    assert!(summary.worktree.is_some(), "in a workspace of its own");
    assert!(d.backend.written.lock().unwrap().iter().any(|l| l.contains("Count higher") && l.contains("keep it small")), "the agent got the task");
    assert!(task_until(&c, &second.id, "waits", |t| t.state == TaskState::Ready).await.session.is_none(), "it waits for the one it depends on");

    let ws = PathBuf::from(&summary.cwd);
    std::fs::write(ws.join("broken"), "x\n").unwrap();
    d.backend.reviews.lock().unwrap().push(("You break the tie".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Looks done.\"}\n```".to_owned()));
    c.request(Request::TaskAct { id: first.id.clone(), act: TaskAct::Change { text: "also count to three".into() } }).await.unwrap();
    let sent_back = task_until(&c, &first.id, "stops and reports", |t| t.outcome.as_ref().is_some_and(|o| o.confirmed)).await;
    assert_eq!((sent_back.state, sent_back.outcome.as_ref().unwrap().kind.as_str()), (TaskState::Dropped, "no_root_cause"), "{:?}", sent_back.notes);
    assert!(sent_back.notes.iter().any(|n| n.text.starts_with("stopped it to report what it found")), "{:?}", sent_back.notes);
    assert!(!sent_back.notes.iter().any(|n| n.text.starts_with("shipping it as a draft")), "no pull request of failed attempts");
    assert_eq!(d.backend.written.lock().unwrap().iter().filter(|l| l.contains("Checking your change found problems")).count(), 1, "its agent changed nothing after the first round, so the tie-breaker settles it instead of the same round again");
    assert!(sent_back.notes.iter().any(|n| n.text.starts_with("the tie-breaker is deciding")), "failing checks get a tie-breaker too: {:?}", sent_back.notes);
    assert!(d.backend.written.lock().unwrap().iter().any(|l| l.contains("Make the failing check commands pass")), "and it can't wave failing commands through: one last round to fix them");

    std::fs::remove_file(ws.join("broken")).unwrap();
    std::fs::write(ws.join("a.txt"), "two\n").unwrap();
    git(&ws, &["commit", "-q", "-am", "fix: count higher"]);
    c.request(Request::TaskAct { id: first.id.clone(), act: TaskAct::Ready }).await.unwrap();
    task_until(&c, &first.id, "brought back with its work", |t| t.state == TaskState::Review).await;
    c.request(Request::TaskAct { id: first.id.clone(), act: TaskAct::Land }).await.unwrap();
    let landed = task_until(&c, &first.id, "landed", |t| t.state.finished()).await;
    assert_eq!(landed.state, TaskState::Landed, "{:?}", landed.notes);
    assert!(landed.ask.is_none(), "landing answers its question");
    assert_eq!(git(&repo, &["log", "-1", "--format=%s"]), "fix: count higher");
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "two\n");
    assert!(!repo.join("broken").exists(), "what it removed afterwards stays removed");
    let second = task_until(&c, &second.id, "let go when the first stopped", |t| t.deps.is_empty()).await;
    assert_eq!(second.state, TaskState::Draft, "what waited on work that stopped goes back to draft rather than starting on its own");
}

#[tokio::test]
async fn agents_get_placeholders_never_secrets_and_a_sealed_repository_seals_them() {
    let d = Daemon::start(&["plain+"]).await;
    let (c, _) = d.client().await;
    let key = tessel_proto::keys::KeyInfo { name: "deploy".into(), hosts: vec!["deploy.example.com".into()], header: "authorization".into(), format: "Bearer {key}".into(), env: Some("DEPLOY_TOKEN".into()), ..Default::default() };
    c.request(Request::KeySet { key, value: None }).await.unwrap();
    let open = create(&c, &d.cwd(), Some("hi")).await;
    until(&c, open.id, "ran", |s| wants(s) == Some(AttentionReason::Finished)).await;
    let env = d.backend.spawned.lock().unwrap()[0].env.clone();
    assert!(env.iter().any(|(k, v)| k == "DEPLOY_TOKEN" && v == "tessel-key-deploy"), "{env:?}");
    assert!(!env.iter().any(|(k, _)| k == "HTTPS_PROXY"), "no secret here, so nothing to add on the way out: no proxy");
    assert!(d.backend.spawned.lock().unwrap()[0].sandbox.is_none());

    let repo = d.cfg.paths.home.join("sealed");
    std::fs::create_dir_all(repo.join(".tessel")).unwrap();
    std::fs::write(repo.join(".tessel/settings.toml"), "[sandbox]\nsealed = true\nallow = [\"registry.npmjs.org\"]\n").unwrap();
    let sealed = create(&c, &repo.to_string_lossy(), Some("hi")).await;
    until(&c, sealed.id, "ran", |s| wants(s) == Some(AttentionReason::Finished)).await;
    let spawned = d.backend.spawned.lock().unwrap()[1].clone();
    let proxy = spawned.env.iter().find(|(k, _)| k == "HTTPS_PROXY").map(|(_, v)| v.clone()).expect("sealed agents go through tessel");
    assert!(proxy.starts_with("http://tessel:") && proxy.contains("@127.0.0.1:"));
    assert!(spawned.env.iter().any(|(k, v)| k == "NO_PROXY" && !v.contains("anthropic")), "even its model goes through the allow list");
    if cfg!(target_os = "macos") {
        let profile = spawned.sandbox.expect("sealed by macOS");
        assert!(profile.contains("(deny network-outbound (remote ip \"localhost:27610\"))"), "the way out open agents have is shut");
        assert!(profile.contains("(deny network*)") && profile.contains(&*std::fs::canonicalize(&repo).unwrap().to_string_lossy()));
    }
}

fn workflow_file(d: &Daemon, name: &str, yaml: &str) {
    let dir = d.cfg.paths.home.join("workflows");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{name}.yaml")), yaml).unwrap();
}

#[tokio::test]
async fn a_schedule_runs_a_workflow_once_a_minute_and_a_file_change_runs_one_once() {
    let d = Daemon::start_with(&["plain+"], |cfg| cfg.watch_every = Duration::from_millis(30)).await;
    let notes = d.cfg.paths.home.join("notes");
    std::fs::create_dir_all(&notes).unwrap();
    std::fs::write(notes.join("a.md"), "a").unwrap();
    workflow_file(&d, "minutely", "name: Minutely\non: {cron: \"* * * * *\"}\nsteps:\n  - \"Say hi, it's {{event.title}}\"\n");
    workflow_file(&d, "watch", &format!("name: Watch\non:\n  files: {{in: \"{}\", paths: [\"*.md\"]}}\nsteps:\n  - \"These changed: {{{{event.files}}}}\"\n", notes.display()));
    let (c, _) = d.client().await;
    let wrote = |needle: &str| d.backend.written.lock().unwrap().iter().filter(|l| l.contains(needle)).count();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while wrote("Say hi, it's Minutely at") == 0 {
        assert!(tokio::time::Instant::now() < deadline, "the schedule never ran");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(wrote("Say hi, it's Minutely at"), 1, "once in its minute, however often it's checked");

    tokio::time::sleep(Duration::from_millis(200)).await;
    std::fs::write(notes.join("b.md"), "b").unwrap();
    std::fs::write(notes.join("ignored.txt"), "x").unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while wrote("These changed: b.md") == 0 {
        assert!(tokio::time::Instant::now() < deadline, "the change never ran it: {:?}", d.backend.written.lock().unwrap().iter().filter(|l| l.contains("changed")).collect::<Vec<_>>());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(wrote("These changed:"), 1);
    let Response::Triggers { triggers } = c.request(Request::Triggers).await.unwrap() else { panic!() };
    assert!(triggers.iter().any(|t| t.name == "Watch" && t.last.as_deref() == Some("ran")));
}

#[tokio::test]
async fn what_was_due_while_nobody_was_awake_runs_once_when_somebody_is() {
    let minute = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() / 60;
    let d = Daemon::start_with(&["plain+"], |cfg| {
        let dir = cfg.paths.home.join("workflows");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(cfg.paths.home.join("triggers.json"), format!("{{\"keys\": {{}}, \"looked\": {}}}", minute - 48 * 60)).unwrap();
        let hour = tesseld::triggers::Local::at((minute as i64 - 120) * 60);
        for (name, age) in [("Old", 72 * 3600), ("New", 60)] {
            let path = dir.join(format!("{}.yaml", name.to_lowercase()));
            std::fs::write(&path, format!("name: {name}\non: {{cron: \"{} {} * * *\"}}\nsteps:\n  - \"Do {name}, it's {{{{event.title}}}}\"\n", hour.minute, hour.hour)).unwrap();
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(std::time::SystemTime::now() - Duration::from_secs(age)).unwrap();
        }
        std::fs::write(cfg.paths.home.join("settings.json"), "{\"paused\": true}").unwrap();
    })
    .await;
    let (c, _) = d.client().await;
    let wrote = |needle: &str| d.backend.written.lock().unwrap().iter().filter(|l| l.contains(needle)).count();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(wrote("Do "), 0, "nothing starts while it's paused");
    c.request(Request::SetSettings { patch: serde_json::json!({"paused": false}) }).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while wrote("Do Old, it's Old at") == 0 {
        assert!(tokio::time::Instant::now() < deadline, "what was missed never ran");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(wrote("Do Old"), 1, "once, though it was due twice");
    assert_eq!(wrote(", late"), 1);
    assert_eq!(wrote("Do New"), 0, "it wasn't there when it was due");
    let Response::Triggers { triggers } = c.request(Request::Triggers).await.unwrap() else { panic!() };
    assert!(triggers.iter().any(|t| t.name == "Old" && t.last.as_deref() == Some("ran late")));
}

#[tokio::test]
async fn a_triggered_workflow_changes_code_only_by_filing_a_task() {
    use tessel_proto::task::TaskState;
    let d = Daemon::start(&["plain+"]).await;
    let repo = d.cfg.paths.home.join("web");
    std::fs::create_dir_all(&repo).unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["commit", "-q", "--allow-empty", "-m", "feat: start"]] {
        git(&repo, args);
    }
    workflow_file(&d, "triage", &format!("name: Triage\non: {{github: {{repo: acme/web, label: agent}}}}\nsteps:\n  - task: \"Fix {{{{event.title}}}}\"\n    repo: \"{}\"\n    spec: \"From {{{{event.url}}}}: {{{{event.body}}}}\"\n", repo.display()));
    workflow_file(&d, "broken", "name: Broken\non: {cron: \"0 9 * * *\"}\ninputs:\n  who: {label: Who}\nsteps: [\"hi {{who}}\"]\n");
    let (c, _) = d.client().await;
    let event = serde_json::json!({"title": "the login bug", "url": "https://github.com/acme/web/issues/7", "body": "it 500s"});
    c.request(Request::TriggerFire { workflow: "triage".into(), event, cwd: None }).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let task = loop {
        let Response::Tasks { tasks } = c.request(Request::TaskList).await.unwrap() else { panic!() };
        if let Some(t) = tasks.into_iter().find(|t| t.title == "Fix the login bug") {
            break t;
        }
        assert!(tokio::time::Instant::now() < deadline, "no task was filed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(task.spec.contains("issues/7") && task.spec.contains("it 500s"));
    assert_ne!(task.state, TaskState::Draft, "ready to be picked up");
    let Response::Workflows { workflows } = c.request(Request::Workflows { cwd: None }).await.unwrap() else { panic!() };
    let broken = workflows.iter().find(|w| w.name == "Broken").unwrap();
    assert!(broken.problems.iter().any(|p| p.contains("\"who\" needs a default")), "{:?}", broken.problems);
}

#[tokio::test]
async fn a_big_task_is_planned_into_small_ones_and_lands_when_they_all_have() {
    use tessel_proto::task::{TaskAct, TaskState};
    let d = Daemon::start(&["plain+"]).await;
    let repo = d.cfg.paths.home.join("app");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    std::fs::write(repo.join("b.txt"), "b\n").unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["add", "-A"], &["commit", "-q", "-m", "feat: start"]] {
        git(&repo, args);
    }
    let (c, _) = d.client().await;
    let Response::Task { task: big } = c.request(Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: "Add billing".into(), spec: "Stripe".into(), deps: vec![], parent: None, ready: true, budget_usd: None, plan: true, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false }).await.unwrap() else { panic!() };
    let reviewed = task_until(&c, &big.id, "the planner ran", |t| t.state == TaskState::Review).await;
    let planner = reviewed.session.expect("a planner chat");
    let summary = list(&c).await.into_iter().find(|s| s.id == planner).unwrap();
    assert!(summary.worktree.is_none(), "planning needs no workspace of its own: {:?} {}", summary.worktree, summary.cwd);
    assert!(d.backend.written.lock().unwrap().iter().any(|l| l.contains("Plan this task, don't do it") && l.contains("Add billing")));
    assert!(reviewed.notes.iter().any(|n| n.text.contains("filed no tasks")));

    let file = |title: &str, after: Vec<String>| Request::TaskCreate { about: String::new(), repo: "/ignored".into(), title: title.into(), spec: String::new(), deps: after, parent: None, ready: false, budget_usd: None, plan: false, from: Some(planner), attachments: vec![], land: None, accept: Vec::new(), walk: false };
    let Response::Task { task: one } = c.request(file("Add the plans table", vec![])).await.unwrap() else { panic!() };
    let Response::Task { task: two } = c.request(file("Charge monthly", vec![one.id.clone()])).await.unwrap() else { panic!() };
    assert_eq!((one.parent.as_deref(), one.repo.clone()), (Some(big.id.as_str()), big.repo.clone()), "the planner's tasks are the big one's, in its repository");
    assert_ne!(two.state, TaskState::Draft, "ready, as the planner filed them");
    assert_eq!(task_until(&c, &big.id, "waiting on its tasks", |t| t.state == TaskState::Planned).await.state, TaskState::Planned);

    for (t, f) in [(&one, "a.txt"), (&two, "b.txt")] {
        let t = task_until(&c, &t.id, "worked", |x| x.state == TaskState::Review).await;
        let ws = PathBuf::from(list(&c).await.into_iter().find(|s| Some(s.id) == t.session).unwrap().cwd);
        std::fs::write(ws.join(f), format!("{} changed\n", t.title)).unwrap();
        git(&ws, &["commit", "-q", "-am", &format!("feat: {}", t.title.to_lowercase())]);
        c.request(Request::TaskAct { id: t.id.clone(), act: TaskAct::Land }).await.unwrap();
        let landed = task_until(&c, &t.id, "landed", |x| x.state.finished()).await;
        assert_eq!(landed.state, TaskState::Landed, "{:?}", landed.notes);
    }
    let done = task_until(&c, &big.id, "done when they all are", |t| t.state.finished()).await;
    assert_eq!(done.state, TaskState::Landed);
    assert!(done.notes.iter().any(|n| n.text == "all 2 of its tasks landed"));
    assert_eq!(git(&repo, &["log", "--format=%s", "-n", "2"]), "feat: charge monthly\nfeat: add the plans table");

    let more = |ready: bool| Request::TaskCreate { about: String::new(), repo: big.repo.clone(), title: "Send receipts".into(), spec: String::new(), deps: vec![], parent: Some(big.id.clone()), ready, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false };
    c.request(more(false)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(task_until(&c, &big.id, "there", |_| true).await.state, TaskState::Landed, "a draft nobody started doesn't reopen it");
    c.request(more(true)).await.unwrap();
    let again = task_until(&c, &big.id, "going on", |t| t.state == TaskState::Planned).await;
    assert_eq!(again.landed, None, "a goal with work left isn't done");
}

#[tokio::test]
async fn a_change_is_looked_at_and_tried_like_a_user_while_the_reviewers_read_it() {
    use tessel_proto::proof::{Severity, Verdict};
    let d = Daemon::start(&["plain"]).await;
    let repo = d.cfg.paths.home.join("shop");
    for dir in [".tessel/rules", ".tessel/scenarios"] {
        std::fs::create_dir_all(repo.join(dir)).unwrap();
    }
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    std::fs::write(repo.join(".tessel/settings.toml"), "[proof]\nlook = \"printf 'png' > \\\"$TESSEL_SHOTS/board.png\\\"\"\nlenses = [\"correctness\"]\n").unwrap();
    std::fs::write(repo.join(".tessel/rules/roomy.md"), "---\ncheck: look\nseverity: warn\n---\nControls need room to breathe.\n").unwrap();
    std::fs::write(repo.join(".tessel/scenarios/smoke.md"), "---\nrun: test -f a.txt\n---\n").unwrap();
    std::fs::write(repo.join(".tessel/scenarios/sign-in.md"), "---\npaths: [\"a.txt\"]\n---\n# Sign in\nSign in and see the board.\n").unwrap();
    std::fs::write(repo.join(".tessel/scenarios/search.md"), "# Search\nSearch for a product.\n").unwrap();
    let hidden = d.cfg.paths.home.join("holdouts/shop/scenarios");
    std::fs::create_dir_all(&hidden).unwrap();
    std::fs::write(hidden.join("pay.md"), "---\npaths: [\"a.txt\"]\n---\n# Pay\nBuy something and pay.\n").unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["add", "-A"], &["commit", "-q", "-m", "feat: start"]] {
        git(&repo, args);
    }
    std::fs::write(d.cfg.paths.home.join("taste.md"), "- no walls of text\n").unwrap();
    std::fs::write(repo.join("a.txt"), "two\n").unwrap();
    d.backend.reviews.lock().unwrap().extend([
        ("judge how it looks".to_owned(), "```json\n[{\"lens\":\"look\",\"file\":\"board.png\",\"severity\":\"warn\",\"rule\":\"roomy\",\"title\":\"Buttons touch the card's edge\",\"why\":\"bottom right\"}]\n```".to_owned()),
        ("The scenario: Sign in".to_owned(), "Signed in.\n```json\n{\"passed\": true, \"said\": \"saw the board\"}\n```".to_owned()),
        ("The scenario: Pay".to_owned(), "```json\n{\"passed\": false, \"said\": \"checkout answered 500\"}\n```".to_owned()),
    ]);
    let (c, _) = d.client().await;
    let s = create(&c, &repo.to_string_lossy(), None).await;
    c.request(Request::ProofRun { session: s.id, anyway: false }).await.unwrap();
    let p = until(&c, s.id, "proved", |s| s.proof.as_ref().is_some_and(|p| p.verdict.done())).await.proof.unwrap();
    assert_eq!(p.verdict, Verdict::Failed, "{}", p.report());
    assert_eq!(p.shots.len(), 1);
    assert!(p.shots[0].ends_with("board.png") && std::path::Path::new(&p.shots[0]).starts_with(d.cfg.paths.home.join("shots")));
    let look = p.findings.iter().find(|f| f.lens == "look").expect("a look finding");
    assert_eq!((look.rule.as_deref(), look.file.as_deref(), look.severity.clone()), (Some("roomy"), Some("board.png"), Severity::Warn));
    let tried: Vec<(&str, bool, bool)> = p.tried.iter().map(|t| (t.id.as_str(), t.ok, t.holdout)).collect();
    assert_eq!(tried, vec![("smoke", true, false), ("pay", false, true), ("sign-in", true, false)], "the script runs first for free, then the testers; search isn't for a change this small");
    assert!(p.reviewers.iter().any(|r| r.lens == "correctness"), "the reviewers read it meanwhile, so one round brings back everything that's wrong");
    assert!(p.tried[1].said.contains("500"));
    let asked = d.backend.asked.lock().unwrap().clone();
    assert!(asked.iter().any(|(q, m)| q.contains("judge how it looks") && q.contains("roomy") && q.contains("no walls of text") && m == tessel_proto::CODING), "the look rule and the person's taste go to a model that sees well");
    let jobs = d.backend.jobs.lock().unwrap().clone();
    let tester = jobs.iter().find(|j| j.0.contains("Bash")).expect("a tester");
    assert!(tester.1, "a tester acts without asking");
    assert_eq!(tester.3, cfg!(target_os = "macos"), "in a sandbox where there is one");
    assert!(jobs.iter().any(|j| j.0 == "Read" && j.2.iter().any(|d| d.ends_with(s.id.to_string()))), "the look reviewer can read the screenshots");
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "two\n");

    let Response::Shot { png, .. } = c.request(Request::Shot { path: p.shots[0].clone() }).await.unwrap() else { panic!() };
    assert_eq!(png, "cG5n");
    assert!(c.request(Request::Shot { path: "/etc/hosts".into() }).await.is_err(), "only screenshots");
    let gone = format!("{}-gone.png", p.shots[0].trim_end_matches(".png"));
    let Response::Shot { png, .. } = c.request(Request::Shot { path: gone }).await.unwrap() else { panic!() };
    assert_eq!(png, "", "one that was cleaned up says so");
    assert!(c.request(Request::Shot { path: "/etc/nothing.png".into() }).await.is_err(), "and nowhere else is looked at");
}

#[tokio::test]
async fn a_checkup_runs_everything_on_main_and_files_a_task_for_each_thing_that_broke() {
    use tessel_proto::proof::Verdict;
    let d = Daemon::start(&["plain"]).await;
    let repo = d.cfg.paths.home.join("app");
    std::fs::create_dir_all(repo.join(".tessel/scenarios")).unwrap();
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    std::fs::write(repo.join(".tessel/settings.toml"), "[proof]\nverify = [\"true\", \"echo 'error: lint' && false\"]\n[factory]\ncheckup = \"draft\"\n").unwrap();
    std::fs::write(repo.join(".tessel/scenarios/export.md"), "---\nrun: test -f export.csv\n---\n# Export\n").unwrap();
    std::fs::write(repo.join(".tessel/scenarios/login.md"), "# Login\nLog in.\n").unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["add", "-A"], &["commit", "-q", "-m", "feat: start"]] {
        git(&repo, args);
    }
    d.backend.reviews.lock().unwrap().push(("The scenario: Login".to_owned(), "```json\n{\"passed\": true, \"said\": \"fine\"}\n```".to_owned()));
    let (c, _) = d.client().await;
    let Response::Checkup { proof, filed } = c.request(Request::Checkup { repo: repo.to_string_lossy().into_owned() }).await.unwrap() else { panic!() };
    assert_eq!(proof.verdict, Verdict::Failed);
    assert_eq!(filed.len(), 2, "{}", proof.report());
    let Response::Tasks { tasks } = c.request(Request::TaskList).await.unwrap() else { panic!() };
    let titles: Vec<&str> = tasks.iter().map(|t| t.title.as_str()).collect();
    assert!(titles.contains(&"Fix `echo 'error: lint' && false` failing on main") && titles.contains(&"Fix: Export fails on main"), "{titles:?}");
    assert!(tasks.iter().all(|t| t.state == tessel_proto::task::TaskState::Draft), "this repository wants them as drafts");
    assert!(tasks.iter().any(|t| t.spec.contains("error: lint")));
    assert!(proof.tried.iter().any(|t| t.id == "login" && t.ok), "every scenario runs in a checkup");
    let Response::Checkup { filed: again, .. } = c.request(Request::Checkup { repo: repo.to_string_lossy().into_owned() }).await.unwrap() else { panic!() };
    assert!(again.is_empty(), "the same breakage isn't filed twice");
    assert_eq!(git(&repo, &["worktree", "list"]).lines().count(), 1, "its scratch checkout is gone");
    assert!(d.cfg.paths.home.join("checkups/app.json").is_file());
}

#[tokio::test]
async fn a_paused_factory_starts_nothing_until_it_resumes() {
    use tessel_proto::task::TaskState;
    let d = Daemon::start(&["plain+"]).await;
    let repo = d.cfg.paths.home.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["add", "-A"], &["commit", "-q", "-m", "feat: start"]] {
        git(&repo, args);
    }
    let (c, _) = d.client().await;
    let Response::Settings { settings } = c.request(Request::SetSettings { patch: serde_json::json!({"paused": true}) }).await.unwrap() else { panic!() };
    assert!(settings.paused);
    let make = Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: "Count higher".into(), spec: String::new(), deps: vec![], parent: None, ready: true, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false };
    let Response::Task { task } = c.request(make).await.unwrap() else { panic!() };
    tokio::time::sleep(Duration::from_millis(600)).await;
    let waiting = task_until(&c, &task.id, "waits", |t| t.state == TaskState::Ready).await;
    assert!(waiting.session.is_none(), "nothing starts while paused");
    c.request(Request::SetSettings { patch: serde_json::json!({"paused": false}) }).await.unwrap();
    let going = task_until(&c, &task.id, "starts once resumed", |t| t.session.is_some()).await;
    assert_ne!(going.state, TaskState::Ready);
}

#[tokio::test]
async fn a_finished_task_is_landed_sent_back_or_brought_to_you_by_the_final_reviewer() {
    use tessel_proto::task::TaskState;
    let d = Daemon::start(&["plain+"]).await;
    let repo = d.cfg.paths.home.join("repo");
    std::fs::create_dir_all(repo.join(".tessel")).unwrap();
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    std::fs::write(repo.join(".tessel/settings.toml"), "[proof]\nverify = \"true\"\nlenses = [\"correctness\"]\n").unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["add", "-A"], &["commit", "-q", "-m", "feat: start"]] {
        git(&repo, args);
    }
    let (c, _) = d.client().await;
    c.request(Request::SetSettings { patch: serde_json::json!({"roles": {"review": "opus"}}) }).await.unwrap();
    d.backend.reviews.lock().unwrap().push(("final reviewer".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Does what was asked.\"}\n```".to_owned()));
    let make = Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: "Count higher".into(), spec: String::new(), deps: vec![], parent: None, ready: true, budget_usd: None, plan: false, from: None, attachments: vec![], land: Some("branch:staging".into()), accept: Vec::new(), walk: false };
    let Response::Task { task } = c.request(make).await.unwrap() else { panic!() };
    let running = task_until(&c, &task.id, "working", |t| t.session.is_some()).await;
    let ws = PathBuf::from(list(&c).await.into_iter().find(|s| Some(s.id) == running.session).unwrap().cwd);
    std::fs::write(ws.join("a.txt"), "two\n").unwrap();
    git(&ws, &["commit", "-q", "-am", "fix: count higher"]);
    let done = task_until(&c, &task.id, "approved and landed", |t| t.state.finished()).await;
    assert_eq!(done.state, TaskState::Landed, "{:?}", done.notes);
    assert_eq!(done.review.as_deref(), Some("Does what was asked."));
    assert!(done.ask.is_none(), "nobody had to look");
    assert_eq!(git(&repo, &["log", "-1", "--format=%s", "staging"]), "fix: count higher", "it went where this task said");
    assert_eq!(git(&repo, &["log", "-1", "--format=%s", "main"]), "feat: start");
    assert!(d.backend.asked.lock().unwrap().iter().any(|(q, m)| q.contains("final reviewer") && m == tessel_proto::CODING), "on the review model");
}

#[tokio::test]
async fn a_follow_up_that_finds_nothing_to_change_closes_itself_instead_of_waiting_on_you() {
    use tessel_proto::task::TaskState;
    let d = Daemon::start(&["plain+"]).await;
    let repo = task_repo(&d, "shop", "[proof]\nverify = \"true\"\nlenses = [\"correctness\"]\n");
    git(&repo, &["branch", "tessel/pr"]);
    let (c, _) = d.client().await;
    let Response::Task { task } = c.request(new_task(&repo, "Address feedback", vec![], Some("branch:tessel/pr"))).await.unwrap() else { panic!() };
    let task = task_until(&c, &task.id, "asked about or closed", |t| matches!(t.state, TaskState::Review | TaskState::Dropped)).await;
    if task.state == TaskState::Review {
        c.request(Request::TaskAct { id: task.id.clone(), act: tessel_proto::task::TaskAct::Land }).await.unwrap();
    }
    let done = task_until(&c, &task.id, "closed", |t| t.state == TaskState::Dropped).await;
    assert!(done.notes.iter().any(|n| n.text == "nothing was left to change on that branch"), "{:?}", done.notes);
}

#[tokio::test]
async fn dropping_a_task_turns_what_waited_for_it_into_a_draft_instead_of_waiting_forever() {
    use tessel_proto::task::{TaskAct, TaskState};
    let d = Daemon::start(&["plain+"]).await;
    let repo = d.cfg.paths.home.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["add", "-A"], &["commit", "-q", "-m", "feat: start"]] {
        git(&repo, args);
    }
    let (c, _) = d.client().await;
    let make = |title: &str, deps: Vec<String>, ready: bool| Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: title.into(), spec: String::new(), deps, parent: None, ready, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false };
    let Response::Task { task: first } = c.request(make("First", vec![], false)).await.unwrap() else { panic!() };
    let Response::Task { task: second } = c.request(make("Second", vec![first.id.clone()], true)).await.unwrap() else { panic!() };
    c.request(Request::TaskAct { id: first.id.clone(), act: TaskAct::Drop { why: String::new() } }).await.unwrap();
    let after = task_until(&c, &second.id, "a draft", |t| t.state == TaskState::Draft).await;
    assert!(after.deps.is_empty() && after.session.is_none(), "it doesn't start by itself, and nothing holds it");
    assert!(after.notes.iter().any(|n| n.text.contains("“First”, which it waited for, was dropped")));
}

fn task_repo(d: &Daemon, name: &str, settings: &str) -> PathBuf {
    let repo = d.cfg.paths.home.join(name);
    std::fs::create_dir_all(repo.join(".tessel")).unwrap();
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    std::fs::write(repo.join(".tessel/settings.toml"), settings).unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["add", "-A"], &["commit", "-q", "-m", "feat: start"]] {
        git(&repo, args);
    }
    repo
}

fn new_task(repo: &Path, title: &str, deps: Vec<String>, land: Option<&str>) -> Request {
    Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: title.into(), spec: String::new(), deps, parent: None, ready: true, budget_usd: None, plan: false, from: None, attachments: vec![], land: land.map(str::to_owned), accept: Vec::new(), walk: false }
}

#[tokio::test]
async fn hands_off_nobody_is_asked_a_question_lands_and_what_would_wait_is_set_aside() {
    use tessel_proto::task::TaskState;
    let d = Daemon::start(&["plain+"]).await;
    let repo = task_repo(&d, "repo", "[factory]\nfix_rounds = 0\nreview_rounds = 0\n");
    let (c, _) = d.client().await;
    c.request(Request::SetSettings { patch: serde_json::json!({"autonomy": "full"}) }).await.unwrap();
    d.backend.reviews.lock().unwrap().extend([
        ("## The task\nCount higher".to_owned(), "```json\n{\"decision\": \"ask\", \"why\": \"Went with counting by one, like the rest of the app.\"}\n```".to_owned()),
        ("## The task\nCount lower".to_owned(), "```json\n{\"decision\": \"change\", \"why\": \"Misses zero.\", \"change\": \"Stop at zero.\"}\n```".to_owned()),
    ]);
    let Response::Task { task: higher } = c.request(new_task(&repo, "Count higher", vec![], Some("keep"))).await.unwrap() else { panic!() };
    let Response::Task { task: lower } = c.request(new_task(&repo, "Count lower", vec![], None)).await.unwrap() else { panic!() };
    let mut waits = new_task(&repo, "Then count again", vec![lower.id.clone()], None);
    if let Request::TaskCreate { ready, .. } = &mut waits {
        *ready = false;
    }
    let Response::Task { task: after } = c.request(waits).await.unwrap() else { panic!() };

    let landed = task_until(&c, &higher.id, "landed without asking", |t| t.state.finished()).await;
    assert_eq!(landed.state, TaskState::Landed, "{:?}", landed.notes);
    assert!(landed.ask.is_none());
    assert!(landed.notes.iter().any(|n| n.text == "approved: Went with counting by one, like the rest of the app."), "{:?}", landed.notes);
    assert!(d.backend.asked.lock().unwrap().iter().any(|(q, _)| q.contains("Count higher") && q.contains("Nobody will answer questions")));

    let aside = task_until(&c, &lower.id, "stops and reports", |t| t.outcome.as_ref().is_some_and(|o| o.confirmed)).await;
    assert_eq!((aside.state, aside.outcome.as_ref().unwrap().kind.as_str()), (TaskState::Dropped, "no_root_cause"), "{:?}", aside.notes);
    assert!(aside.notes.iter().any(|n| n.text == "stopped it to report what it found: the reviewer still wants changes after 1 round: Misses zero"), "{:?}", aside.notes);
    assert!(aside.notes.iter().any(|n| n.text.starts_with("the tie-breaker is deciding")), "a deadlock gets a tie-breaker first: {:?}", aside.notes);
    assert!(!aside.notes.iter().any(|n| n.text.starts_with("shipping it as a draft")), "no pull request of failed attempts");
    assert!(d.backend.asked.lock().unwrap().iter().any(|(q, _)| q.contains("You break the tie")));
    let after = task_until(&c, &after.id, "no longer waits", |t| t.deps.is_empty()).await;
    assert!(after.notes.iter().any(|n| n.text.contains("which it waited for, was dropped")));
}

#[tokio::test]
async fn in_its_own_repo_a_deadlock_lands_and_what_is_left_becomes_its_own_task() {
    use tessel_proto::task::TaskState;
    let d = Daemon::start(&["plain+"]).await;
    let repo = task_repo(&d, "repo", "[factory]\nfix_rounds = 0\nreview_rounds = 0\ndecide = \"self\"\n[proof]\nverify = \"true\"\nlenses = [\"correctness\"]\n");
    let (c, _) = d.client().await;
    c.request(Request::SetSettings { patch: serde_json::json!({"autonomy": "full"}) }).await.unwrap();
    d.backend.reviews.lock().unwrap().extend([
        ("## The task\nFinish: Count lower".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Stops at zero.\"}\n```".to_owned()),
        ("## The task\nCount lower".to_owned(), "```json\n{\"decision\": \"change\", \"why\": \"Misses zero.\", \"change\": \"Stop at zero.\"}\n```".to_owned()),
    ]);
    let Response::Task { task: lower } = c.request(new_task(&repo, "Count lower", vec![], Some("keep"))).await.unwrap() else { panic!() };
    let first = task_until(&c, &lower.id, "gets a session", |t| t.session.is_some()).await;
    let ws = list(&c).await.into_iter().find(|x| Some(x.id) == first.session).unwrap().cwd;
    std::fs::write(PathBuf::from(&ws).join("lower.txt"), "one less\n").unwrap();

    let landed = task_until(&c, &lower.id, "lands", |t| t.state.finished()).await;
    assert_eq!(landed.state, TaskState::Landed, "{:?}", landed.notes);
    assert!(landed.outcome.is_none(), "nobody said it found no cause: {:?}", landed.outcome);
    let Response::Tasks { tasks } = c.request(Request::TaskList).await.unwrap() else { panic!() };
    let rest: Vec<_> = tasks.iter().filter(|t| t.title == "Finish: Count lower").collect();
    assert_eq!(rest.len(), 1, "{tasks:?}");
    assert!(rest[0].spec.contains("Misses zero.") && rest[0].spec.contains("Stop at zero."), "{}", rest[0].spec);
}

#[tokio::test]
async fn in_its_own_repo_a_reviewer_with_a_question_lands_it_and_says_what_is_open() {
    use tessel_proto::task::TaskState;
    let d = Daemon::start(&["plain+"]).await;
    let repo = task_repo(&d, "repo", "[factory]\ndecide = \"self\"\nactions = \"off\"\n[proof]\nverify = \"true\"\nlenses = [\"correctness\"]\n[scripts]\nsetup = \"sleep 2\"\n");
    let (c, _) = d.client().await;
    d.backend.reviews.lock().unwrap().push(("final reviewer".to_owned(), "```json\n{\"decision\": \"ask\", \"why\": \"It was never tried on a Mac.\", \"options\": [{\"label\": \"Turn Actions on\", \"what\": \"Run it there.\"}], \"visual\": false}\n```".to_owned()));
    let Response::Task { task } = c.request(new_task(&repo, "Mac pictures", vec![], Some("keep"))).await.unwrap() else { panic!() };
    let first = task_until(&c, &task.id, "gets a session", |t| t.session.is_some()).await;
    let ws = PathBuf::from(list(&c).await.into_iter().find(|x| Some(x.id) == first.session).unwrap().cwd);
    std::fs::write(ws.join("shoot.sh"), "echo shoot\n").unwrap();
    let done = task_until(&c, &task.id, "stops moving", |t| t.state.finished() || t.state == TaskState::Review).await;
    assert_eq!(done.state, TaskState::Landed, "{:?} {:?}", done.ask, done.notes);
    assert!(done.notes.iter().any(|n| n.by == "decided" && n.text == "Merged with this still open: It was never tried on a Mac."), "{:?}", done.notes);
    assert!(!done.notes.iter().any(|n| n.text.starts_with("the tie-breaker is deciding")), "and nobody asks twice: {:?}", done.notes);
}

#[tokio::test]
async fn risky_work_lands_by_itself_only_where_the_repo_says_so() {
    use tessel_proto::task::TaskState;
    for (risky, ends) in [("", TaskState::Review), ("risky = \"auto\"\n", TaskState::Landed)] {
        let d = Daemon::start(&["plain+"]).await;
        let repo = task_repo(&d, "repo", &format!("[factory]\ndecide = \"self\"\n{risky}[proof]\nverify = \"true\"\nlenses = [\"correctness\"]\nrisk = [\"release.txt\"]\n[scripts]\nsetup = \"sleep 2\"\n"));
        let (c, _) = d.client().await;
        d.backend.reviews.lock().unwrap().push(("final reviewer".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Does what was asked.\"}\n```".to_owned()));
        let Response::Task { task } = c.request(new_task(&repo, "Package it", vec![], Some("keep"))).await.unwrap() else { panic!() };
        let first = task_until(&c, &task.id, "gets a session", |t| t.session.is_some()).await;
        let ws = PathBuf::from(list(&c).await.into_iter().find(|x| Some(x.id) == first.session).unwrap().cwd);
        std::fs::write(ws.join("release.txt"), "package it\n").unwrap();
        let done = task_until(&c, &task.id, "stops moving", |t| t.state.finished() || t.state == TaskState::Review).await;
        assert_eq!(done.state, ends, "{:?}", done.notes);
        assert_eq!(done.ask.as_deref().is_some_and(|a| a.starts_with("It touches risky code")), ends == TaskState::Review, "{:?}", done.ask);
    }
}

#[tokio::test]
async fn a_step_starts_from_the_branch_the_steps_before_it_landed_on() {
    use tessel_proto::task::TaskState;
    for remote in [false, true] {
        let d = Daemon::start(&["plain+"]).await;
        let repo = task_repo(&d, "repo", "[proof]\nverify = \"true\"\nlenses = [\"correctness\"]\n[scripts]\nsetup = \"sleep 2\"\n");
        if remote {
            let up = d.cfg.paths.home.join("up.git");
            git(&repo, &["init", "-q", "--bare", "-b", "main", up.to_str().unwrap()]);
            git(&repo, &["remote", "add", "origin", up.to_str().unwrap()]);
            git(&repo, &["push", "-q", "-u", "origin", "main"]);
            git(&repo, &["remote", "set-head", "origin", "main"]);
        }
        let (c, _) = d.client().await;
        let land = "```json\n{\"decision\": \"land\", \"why\": \"Does what was asked.\"}\n```".to_owned();
        d.backend.reviews.lock().unwrap().extend([("final reviewer".to_owned(), land.clone()), ("final reviewer".to_owned(), land)]);
        let place = async |id: &str| {
            let t = task_until(&c, id, "gets a session", |t| t.session.is_some()).await;
            PathBuf::from(list(&c).await.into_iter().find(|x| Some(x.id) == t.session).unwrap().cwd)
        };
        let Response::Task { task: base } = c.request(new_task(&repo, "Lay the base", vec![], Some("branch:feat/kit"))).await.unwrap() else { panic!() };
        let Response::Task { task: next } = c.request(new_task(&repo, "Build on it", vec![base.id.clone()], Some("branch:feat/kit"))).await.unwrap() else { panic!() };
        let ws = place(&base.id).await;
        std::fs::write(ws.join("base.txt"), "shared\n").unwrap();
        task_until(&c, &base.id, "lands", |t| t.state == TaskState::Landed).await;
        assert!(!repo.join("base.txt").exists(), "main doesn't have it");
        let ws = place(&next.id).await;
        assert_eq!(std::fs::read_to_string(ws.join("base.txt")).unwrap_or_default(), "shared\n", "remote: {remote}");
        std::fs::write(ws.join("next.txt"), "more\n").unwrap();
        let done = task_until(&c, &next.id, "lands", |t| t.state == TaskState::Landed).await;
        assert_eq!(done.changes.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["next.txt"], "only its own work is checked and reviewed");
    }
}

#[tokio::test]
async fn risky_work_on_a_branch_someone_merges_later_goes_on_and_says_so() {
    use tessel_proto::task::TaskState;
    for (land, autonomy, goes_on) in [("branch:feat/kit", "agent", true), ("branch:staging", "agent", false), ("branch:feat/kit", "me", false)] {
        let d = Daemon::start(&["plain+"]).await;
        let repo = task_repo(&d, "repo", "[proof]\nverify = \"true\"\nlenses = [\"correctness\"]\nrisk = [\"release.txt\"]\n[scripts]\nsetup = \"sleep 2\"\n");
        let (c, _) = d.client().await;
        c.request(Request::SetSettings { patch: serde_json::json!({"autonomy": autonomy}) }).await.unwrap();
        d.backend.reviews.lock().unwrap().push(("final reviewer".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Does what was asked.\"}\n```".to_owned()));
        let Response::Task { task } = c.request(new_task(&repo, "Package it", vec![], Some(land))).await.unwrap() else { panic!() };
        let first = task_until(&c, &task.id, "gets a session", |t| t.session.is_some()).await;
        let ws = PathBuf::from(list(&c).await.into_iter().find(|x| Some(x.id) == first.session).unwrap().cwd);
        std::fs::write(ws.join("release.txt"), "package it\n").unwrap();
        let done = task_until(&c, &task.id, "is decided", |t| t.state.finished() || matches!(t.state, TaskState::Review | TaskState::Landing)).await;
        assert_eq!(done.notes.iter().any(|n| n.text.starts_with("It touches risky code") && n.text.ends_with("before you merge")), goes_on, "{land} {autonomy}: {:?}", done.notes);
        assert_eq!(done.state != TaskState::Review, goes_on, "{land} {autonomy}: {:?}", done.ask);
    }
}

#[tokio::test]
async fn finished_work_its_agent_calls_already_done_is_landed_not_dropped() {
    use tessel_proto::task::{TaskAct, TaskState};
    let d = Daemon::start(&["plain+"]).await;
    let repo = task_repo(&d, "repo", "[factory]\ndecide = \"self\"\n[proof]\nverify = \"true\"\nlenses = [\"correctness\"]\n[scripts]\nsetup = \"sleep 6\"\n");
    let (c, _) = d.client().await;
    c.request(Request::SetSettings { patch: serde_json::json!({"autonomy": "full"}) }).await.unwrap();
    d.backend.reviews.lock().unwrap().extend([
        ("reports: ALREADY DONE".to_owned(), "```json\n{\"true\": true, \"why\": \"It does what was asked.\", \"next\": \"\"}\n```".to_owned()),
        ("final reviewer".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Does what was asked.\"}\n```".to_owned()),
    ]);
    let Response::Task { task } = c.request(new_task(&repo, "Count lower", vec![], Some("keep"))).await.unwrap() else { panic!() };
    let first = task_until(&c, &task.id, "gets a session", |t| t.session.is_some()).await;
    let ws = PathBuf::from(list(&c).await.into_iter().find(|x| Some(x.id) == first.session).unwrap().cwd);
    std::fs::write(ws.join("lower.txt"), "one less\n").unwrap();
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-q", "-m", "feat: count lower"]);
    c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Outcome { kind: "already_done".into(), why: "It's all there.".into() } }).await.unwrap();
    let done = task_until(&c, &task.id, "finishes", |t| t.state.finished()).await;
    assert_eq!(done.state, TaskState::Landed, "{:?}", done.notes);
    assert!(done.outcome.is_none(), "{:?}", done.outcome);
    assert!(done.notes.iter().any(|n| n.text.starts_with("it's done, and its own work")), "{:?}", done.notes);
}

#[tokio::test]
async fn a_question_without_pictures_offers_its_options_and_choosing_one_tells_the_agent() {
    use tessel_proto::task::{TaskAct, TaskState};
    let d = Daemon::start(&["plain+"]).await;
    let repo = task_repo(&d, "repo", "[proof]\nlenses = [\"correctness\"]\n");
    let (c, _) = d.client().await;
    d.backend.reviews.lock().unwrap().extend([
        ("Also asked: Chose: Blue".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Blue, as chosen.\"}\n```".to_owned()),
        (
            "final reviewer".to_owned(),
            "```json\n{\"decision\": \"ask\", \"why\": \"Which color should the badge be?\", \"visual\": false, \"options\": [{\"label\": \"Green\", \"what\": \"A green badge.\"}, {\"label\": \"Blue\", \"what\": \"A blue badge.\"}]}\n```".to_owned(),
        ),
    ]);
    let Response::Task { task } = c.request(new_task(&repo, "Add a badge", vec![], Some("keep"))).await.unwrap() else { panic!() };
    let asked = task_until(&c, &task.id, "asks with options", |t| t.state == TaskState::Review).await;
    assert_eq!(asked.ask.as_deref(), Some("Which color should the badge be?"));
    assert_eq!(asked.options.iter().map(|o| (o.label.as_str(), o.what.as_str(), o.sha.is_none())).collect::<Vec<_>>(), vec![("Green", "A green badge.", true), ("Blue", "A blue badge.", true)]);
    assert_eq!(asked.building, None);

    assert!(c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Choose { index: 2 } }).await.is_err(), "there's no third option");
    let Response::Task { task: chose } = c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Choose { index: 1 } }).await.unwrap() else { panic!() };
    assert!(chose.options.is_empty() && chose.ask.is_none());
    assert_ne!(chose.state, TaskState::Review);
    assert!(chose.notes.iter().any(|n| n.by == "you" && n.text == "Chose: Blue — A blue badge."));
    assert!(d.backend.written.lock().unwrap().iter().any(|l| l.contains("The person chose: Blue. A blue badge. Make it so, commit, then stop.")));
    let done = task_until(&c, &task.id, "landed", |t| t.state.finished()).await;
    assert_eq!(done.state, TaskState::Landed, "{:?}", done.notes);
    assert!(c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Choose { index: 0 } }).await.is_err(), "nothing left to choose");
}

#[tokio::test]
async fn a_question_about_looks_is_tried_out_screenshotted_and_the_chosen_option_lands() {
    use tessel_proto::task::{TaskAct, TaskState};
    let d = Daemon::start(&["plain+"]).await;
    let repo = task_repo(&d, "repo", "[proof]\nverify = \"sleep 1\"\nlook = 'printf png > \"$TESSEL_SHOTS/badge.png\"'\nlenses = [\"correctness\"]\n");
    let (c, _) = d.client().await;
    d.backend.reviews.lock().unwrap().extend([
        ("Also asked: Chose: Green".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Green, as chosen.\"}\n```".to_owned()),
        (
            "Also asked: try again".to_owned(),
            "```json\n{\"decision\": \"ask\", \"why\": \"Which color should the badge be?\", \"visual\": true, \"options\": [{\"label\": \"Green\", \"what\": \"A green badge.\"}, {\"label\": \"Blue\", \"what\": \"A blue badge.\"}]}\n```".to_owned(),
        ),
        ("final reviewer".to_owned(), "```json\n{\"decision\": \"ask\", \"why\": \"Not sure yet.\"}\n```".to_owned()),
    ]);
    let pause = |on: bool| c.request(Request::SetSettings { patch: serde_json::json!({"paused": on}) });
    let Response::Task { task } = c.request(new_task(&repo, "Add a badge", vec![], None)).await.unwrap() else { panic!() };
    let first = task_until(&c, &task.id, "a first question", |t| t.state == TaskState::Review).await;
    let s = first.session.unwrap();
    let ws = PathBuf::from(list(&c).await.into_iter().find(|x| x.id == s).unwrap().cwd);
    std::fs::write(ws.join("a.txt"), "two\n").unwrap();
    git(&ws, &["commit", "-q", "-am", "feat: count higher"]);
    let base = git(&ws, &["rev-parse", "HEAD"]);

    pause(true).await.unwrap();
    c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Change { text: "try again".into() } }).await.unwrap();
    task_until(&c, &task.id, "its turn ends while paused", |t| t.notes.last().is_some_and(|n| n.text.starts_with("finished while paused"))).await;
    pause(false).await.unwrap();
    task_until(&c, &task.id, "being proved", |t| t.state == TaskState::Proving).await;
    pause(true).await.unwrap();
    let held = task_until(&c, &task.id, "holds before its first option", |t| t.notes.last().is_some_and(|n| n.text == "paused before its next option")).await;
    assert_eq!((held.state, held.building, held.options.len()), (TaskState::Running, Some(0), 2), "{:?}", held.notes);

    std::fs::write(ws.join("a.txt"), "green\n").unwrap();
    git(&ws, &["commit", "-q", "-am", "feat: green badge"]);
    let green = git(&ws, &["rev-parse", "HEAD"]);
    pause(false).await.unwrap();
    let ready = task_until(&c, &task.id, "both options tried", |t| t.state == TaskState::Review && t.building.is_none()).await;
    assert_eq!(ready.ask.as_deref(), Some("Which color should the badge be?"), "{:?}", ready.notes);
    assert_eq!(ready.options[0].sha.as_deref(), Some(green.as_str()));
    let option_dir = d.cfg.paths.home.join("shots").join(s.to_string()).join("option-0");
    assert_eq!(ready.options[0].shots, vec![option_dir.join("badge.png").to_string_lossy().into_owned()]);
    assert_eq!(ready.options[1].shots.len(), 1);
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), base, "the workspace is put back to the reviewed change");
    let written = d.backend.written.lock().unwrap().clone();
    assert!(written.iter().any(|l| l.contains(&format!("git reset --hard {base}")) && l.contains("Green: A green badge.")));
    assert!(written.iter().any(|l| l.contains("Blue: A blue badge.")));

    c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Choose { index: 0 } }).await.unwrap();
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), green, "the chosen option is what's proved");
    let done = task_until(&c, &task.id, "proved again and landed", |t| t.state.finished()).await;
    assert_eq!(done.state, TaskState::Landed, "{:?}", done.notes);
    assert!(done.notes.iter().any(|n| n.by == "you" && n.text == "Chose: Green — A green badge."));
    assert_eq!(done.review.as_deref(), Some("Green, as chosen."));
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "green\n");
    assert_eq!(done.shots, vec![d.cfg.paths.home.join("shots").join(s.to_string()).join("badge.png").to_string_lossy().into_owned()], "the last proof's screenshots are on the task");
}

#[tokio::test]
async fn only_ui_choices_come_to_you_and_the_reviewer_settles_the_rest() {
    use tessel_proto::task::TaskState;
    let d = Daemon::start(&["plain+"]).await;
    let repo = task_repo(&d, "repo", "[factory]\nfix_rounds = 0\n");
    let (c, _) = d.client().await;
    c.request(Request::SetSettings { patch: serde_json::json!({"autonomy": "ui"}) }).await.unwrap();
    d.backend.reviews.lock().unwrap().extend([
        ("## The task\nAdd a badge".to_owned(), "```json\n{\"decision\": \"ask\", \"why\": \"Which color should the badge be?\", \"visual\": true, \"options\": [{\"label\": \"Green\", \"what\": \"A green badge.\"}, {\"label\": \"Blue\", \"what\": \"A blue badge.\"}]}\n```".to_owned()),
        ("## The task\nCache the list".to_owned(), "```json\n{\"decision\": \"ask\", \"why\": \"Kept it for a minute, like the other caches.\", \"visual\": false}\n```".to_owned()),
        ("## The task\nCount lower".to_owned(), "```json\n{\"decision\": \"change\", \"why\": \"Misses zero.\", \"change\": \"Stop at zero.\"}\n```".to_owned()),
    ]);
    let Response::Task { task: badge } = c.request(new_task(&repo, "Add a badge", vec![], Some("keep"))).await.unwrap() else { panic!() };
    let Response::Task { task: cache } = c.request(new_task(&repo, "Cache the list", vec![], Some("keep"))).await.unwrap() else { panic!() };
    let Response::Task { task: lower } = c.request(new_task(&repo, "Count lower", vec![], None)).await.unwrap() else { panic!() };

    let asked = task_until(&c, &badge.id, "a look question comes to you", |t| t.state == TaskState::Review).await;
    assert_eq!(asked.ask.as_deref(), Some("Which color should the badge be?"));
    assert_eq!(asked.options.len(), 2, "with its options, though there's nothing to screenshot here");
    let landed = task_until(&c, &cache.id, "settled by the reviewer", |t| t.state.finished()).await;
    assert_eq!(landed.state, TaskState::Landed, "{:?}", landed.notes);
    assert!(landed.notes.iter().any(|n| n.text == "approved: Kept it for a minute, like the other caches."));
    let aside = task_until(&c, &lower.id, "stops and reports", |t| t.outcome.as_ref().is_some_and(|o| o.confirmed)).await;
    assert_eq!(aside.outcome.as_ref().unwrap().kind, "no_root_cause", "{:?}", aside.notes);
    assert!(d.backend.asked.lock().unwrap().iter().any(|(q, _)| q.contains("Cache the list") && q.contains("only for a choice about how something looks")));
}

#[tokio::test]
async fn a_rule_of_your_own_decides_what_comes_to_you_and_trouble_still_does() {
    use tessel_proto::task::TaskState;
    let d = Daemon::start(&["plain+"]).await;
    let repo = task_repo(&d, "repo", "[factory]\nfix_rounds = 0\n");
    let (c, _) = d.client().await;
    let Response::Settings { settings } = c.request(Request::SetSettings { patch: serde_json::json!({"autonomy": "custom", "bother": "it changes how billing works"}) }).await.unwrap() else { panic!() };
    assert_eq!((settings.autonomy.as_str(), settings.bother.as_str()), ("custom", "it changes how billing works"));
    d.backend.reviews.lock().unwrap().extend([
        ("## The task\nCharge monthly".to_owned(), "```json\n{\"decision\": \"ask\", \"why\": \"Charge on the first or on signup day?\", \"options\": [{\"label\": \"The first\", \"what\": \"Everyone on the 1st.\"}, {\"label\": \"Signup day\", \"what\": \"On the day they joined.\"}]}\n```".to_owned()),
        ("## The task\nCount lower".to_owned(), "```json\n{\"decision\": \"change\", \"why\": \"Misses zero.\", \"change\": \"Stop at zero.\"}\n```".to_owned()),
    ]);
    let Response::Task { task: billing } = c.request(new_task(&repo, "Charge monthly", vec![], None)).await.unwrap() else { panic!() };
    let Response::Task { task: lower } = c.request(new_task(&repo, "Count lower", vec![], None)).await.unwrap() else { panic!() };
    let asked = task_until(&c, &billing.id, "asks", |t| t.state == TaskState::Review).await;
    assert_eq!(asked.ask.as_deref(), Some("Charge on the first or on signup day?"));
    assert_eq!(asked.options.len(), 2);
    assert!(d.backend.asked.lock().unwrap().iter().any(|(q, _)| q.contains("Charge monthly") && q.contains("Ask the person only when this applies: it changes how billing works. Otherwise decide yourself, as nobody else will look.")));
    let stuck = task_until(&c, &lower.id, "stops and reports", |t| t.outcome.as_ref().is_some_and(|o| o.confirmed)).await;
    assert_eq!(stuck.outcome.as_ref().unwrap().kind, "no_root_cause", "it doesn't wait on you: it stops and says what it found: {:?}", stuck.notes);
}

fn fake_slack(messages: Arc<std::sync::Mutex<Vec<serde_json::Value>>>) -> Arc<dyn tesseld::slack::Api> {
    let api = move |method: &str, params: &[(&str, String)]| -> Result<serde_json::Value, tesseld::slack::Fail> {
        let get = |k: &str| params.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone());
        let after = |m: &serde_json::Value| get("oldest").is_none_or(|o| tesseld::slack::newer(m["ts"].as_str().unwrap(), &o));
        let all = messages.lock().unwrap().clone();
        let ok = |mut v: serde_json::Value| {
            v["ok"] = serde_json::json!(true);
            Ok(v)
        };
        match method {
            "auth.test" => ok(serde_json::json!({"url": "https://acme.slack.com/"})),
            "conversations.list" => ok(serde_json::json!({"channels": [
                {"id": "C0SHOPBUG", "name": "shop-bugs", "is_member": true},
                {"id": "C0RANDOM1", "name": "random", "is_member": false},
            ]})),
            "conversations.info" => match get("channel").as_deref() {
                Some("C0SHOPBUG") => ok(serde_json::json!({"channel": {"id": "C0SHOPBUG", "name": "shop-bugs", "is_member": true}})),
                _ => Err(tesseld::slack::Fail::Said("channel_not_found".into())),
            },
            "conversations.history" => {
                assert_eq!(get("channel").as_deref(), Some("C0SHOPBUG"));
                let mut top: Vec<serde_json::Value> = all.iter().filter(|m| m.get("thread_ts").is_none_or(|t| t == &m["ts"]) && after(m)).cloned().collect();
                top.reverse();
                ok(serde_json::json!({"messages": top, "has_more": false}))
            }
            "conversations.replies" => {
                let root = get("ts").unwrap();
                let thread: Vec<serde_json::Value> = all.iter().filter(|m| (m["ts"] == root.as_str() || m["thread_ts"] == root.as_str()) && after(m)).cloned().collect();
                ok(serde_json::json!({"messages": thread, "has_more": false}))
            }
            "users.info" => ok(serde_json::json!({"user": {"name": "x", "profile": {"display_name": if get("user").as_deref() == Some("U1") { "ana" } else { "bo" }}}})),
            other => Err(tesseld::slack::Fail::Said(format!("unknown_method {other}"))),
        }
    };
    Arc::new(api)
}

#[tokio::test]
async fn work_for_a_repository_that_isnt_here_brings_it_in() {
    let w = Working::start(|_| {}).await;
    let home = w.cfg.paths.home.clone();
    let made = |at: PathBuf, origin: Option<&str>| {
        std::fs::create_dir_all(&at).unwrap();
        std::fs::write(at.join("a.txt"), "one\n").unwrap();
        for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["add", "-A"], &["commit", "-q", "-m", "feat: start"]] {
            git(&at, args);
        }
        if let Some(url) = origin {
            git(&at, &["remote", "add", "origin", url]);
        }
        at
    };
    let orchard = made(home.join("code/orchard-two"), Some("https://github.com/HackClub/orchard.git"));
    made(home.join("github/hackclub/kubeops"), None);
    made(home.join("github/stranger/tool"), None);
    let c = w.person().await;
    c.request(Request::SetSettings { patch: serde_json::json!({"groups": [{"name": "orchard", "repos": [orchard]}], "paused": true}) }).await.unwrap();
    let s = create(&c, orchard.to_str().unwrap(), Some("hello")).await;
    until(&c, s.id, "its agent", |s| s.warm).await;
    let file = |repo: &str, title: &str| Request::TaskCreate { about: String::new(), repo: repo.into(), title: title.into(), spec: "x".into(), deps: vec![], parent: None, ready: false, budget_usd: None, plan: false, from: Some(s.id), attachments: vec![], land: None, accept: vec![], walk: false };
    let filed = async |title: &str| {
        let Response::Tasks { tasks } = c.request(Request::TaskList).await.unwrap() else { panic!() };
        tasks.into_iter().find(|t| t.title == title).map(|t| PathBuf::from(t.repo))
    };
    let same = |a: Option<PathBuf>, b: PathBuf| assert_eq!(a.and_then(|p| p.canonicalize().ok()), b.canonicalize().ok());

    assert_eq!(w.asks(s.id, &file("hackclub/orchard", "Badge")).await, "yes");
    same(filed("Badge").await, orchard.clone());

    let refused = w.asks(s.id, &file("stranger/tool", "Theirs")).await;
    assert!(refused.contains("+ beside Projects") && !home.join("projects/tool").exists(), "an owner nobody here works with is for the person to add: {refused}");

    assert_eq!(w.asks(s.id, &file("hackclub/kubeops", "Test copy")).await, "yes");
    same(filed("Test copy").await, home.join("projects/kubeops"));
    let Response::Settings { settings } = c.request(Request::Settings).await.unwrap() else { panic!() };
    assert!(settings.groups.iter().any(|g| g.name == "kubeops"), "and it's a project from then on: {:?}", settings.groups);

    let missing = c.request(file("hackclub/nothing", "Nowhere")).await.unwrap_err().to_string();
    assert!(missing.contains("hackclub/nothing isn't on this machine"), "{missing}");
    let (a, b) = tokio::join!(c.request(file("https://github.com/stranger/tool", "One")), c.request(file("stranger/tool", "Two")));
    assert!(a.is_ok() && b.is_ok(), "a person brings in any, once for both: {a:?} {b:?}");
    same(filed("One").await, home.join("projects/tool"));
    same(filed("Two").await, home.join("projects/tool"));
    w.stop().await;
}

#[tokio::test]
async fn a_slack_channel_becomes_tasks_and_nothing_is_filed_twice() {
    use tessel_proto::task::TaskState;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let ts = |ago: u64| format!("{}.000100", now - ago);
    let (safari, firefox, lunch, dark) = (ts(3600), ts(3000), ts(2000), ts(1000));
    let messages = Arc::new(std::sync::Mutex::new(vec![
        serde_json::json!({"ts": safari, "user": "U1", "text": "the checkout button does nothing on safari", "reply_count": 1, "thread_ts": safari}),
        serde_json::json!({"ts": firefox, "user": "U2", "text": "same on <@U1>'s firefox", "thread_ts": safari}),
        serde_json::json!({"ts": ts(2500), "user": "U3", "subtype": "channel_join", "text": "<@U3> has joined the channel"}),
        serde_json::json!({"ts": ts(2400), "bot_id": "B1", "text": "deploy finished"}),
        serde_json::json!({"ts": lunch, "user": "U2", "text": "lunch?"}),
        serde_json::json!({"ts": dark, "user": "U1", "text": "please add a dark mode"}),
    ]));
    let api = fake_slack(messages.clone());
    let d = Daemon::start_with(&["plain"], move |cfg| cfg.slack = Some(api)).await;
    let repo = task_repo(&d, "shop", "");
    let answer = serde_json::json!({"tasks": [
        {"title": "Fix the checkout button on Safari and Firefox", "spec": "Checkout works in both.", "from": [safari, firefox]},
        {"title": "Add a dark mode", "spec": "A dark theme.", "from": [dark]},
        {"title": " ", "spec": "lunch", "from": [lunch]},
    ]});
    d.backend.reviews.lock().unwrap().push(("turn its requests, bugs and decisions".to_owned(), format!("Two things.\n```json\n{answer}\n```")));
    let (c, _) = d.client().await;

    let Response::SlackChannels { channels } = c.request(Request::SlackChannels).await.unwrap() else { panic!() };
    let Response::SlackPeople { names } = c.request(Request::SlackPeople { ids: vec!["U1".into(), "U2".into()] }).await.unwrap() else { panic!() };
    assert_eq!((names["U1"].as_str(), names["U2"].as_str()), ("ana", "bo"));
    assert_eq!(channels.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["shop-bugs"], "only the ones the bot is in");

    let read = |channel: &str, since: Option<i64>| Request::SlackRead { repo: repo.to_string_lossy().into_owned(), channel: channel.into(), since, note: String::new(), ready: false };
    let err = c.request(read("random", None)).await.unwrap_err();
    assert!(err.to_string().contains("The bot isn't in #random: invite it with /invite @YourApp"), "{err}");

    let Response::SlackRead { read: n, filed, skipped, channel } = c.request(read("#shop-bugs", None)).await.unwrap() else { panic!() };
    assert_eq!((n, filed.len(), skipped, channel.as_str()), (4, 2, 0, "#shop-bugs"));
    let asked = d.backend.asked.lock().unwrap().last().cloned().unwrap();
    assert_eq!(asked.1, tessel_proto::MEDIUM, "triage reads the channel");
    assert!(asked.0.contains(&format!("[{safari}]")) && asked.0.contains(" ana: the checkout button") && asked.0.contains("same on @ana's firefox"), "{}", asked.0);
    assert!(asked.0.contains(&format!("    [{firefox}]")), "a reply sits under its message: {}", asked.0);
    assert!(!asked.0.contains("deploy finished") && !asked.0.contains("has joined"), "no bots, no joins");

    let Response::Tasks { tasks } = c.request(Request::TaskList).await.unwrap() else { panic!() };
    let fix = tasks.iter().find(|t| t.title.starts_with("Fix the checkout")).unwrap();
    let link = format!("https://acme.slack.com/archives/C0SHOPBUG/p{}", safari.replace('.', ""));
    assert_eq!(fix.source.as_deref(), Some(link.as_str()));
    assert!(fix.spec.contains(&format!("From Slack: {link} https://acme.slack.com/archives/C0SHOPBUG/p{}?thread_ts={safari}&cid=C0SHOPBUG", firefox.replace('.', ""))), "{}", fix.spec);
    assert_eq!(fix.state, TaskState::Draft);
    assert!(fix.notes.iter().any(|n| n.text == "filed from Slack #shop-bugs"));
    let ledger: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(tesseld::slack::ledger_path(&d.cfg.paths.home, &tasks[0].repo)).unwrap()).unwrap();
    assert_eq!(ledger["channels"]["C0SHOPBUG"]["used"][&safari], fix.id.as_str());
    assert_eq!(ledger["channels"]["C0SHOPBUG"]["last_read_ts"], dark.as_str());

    let Response::SlackRead { read: n, filed, skipped, .. } = c.request(read("C0SHOPBUG", Some((now - 86_400) as i64))).await.unwrap() else { panic!() };
    assert_eq!((n, filed.len(), skipped), (4, 0, 3), "read again, what was filed is left out and nothing is filed twice");
    let again = d.backend.asked.lock().unwrap().last().cloned().unwrap().0;
    assert!(!again.contains("safari") && again.contains("lunch?"), "{again}");
    assert!(again.contains("- Fix the checkout button on Safari and Firefox"), "the board's tasks are named so they aren't filed again");

    let Response::SlackRead { read: n, filed, .. } = c.request(read("shop-bugs", None)).await.unwrap() else { panic!() };
    assert_eq!((n, filed.len()), (0, 0), "from where it left off, nothing new");

    let ios = format!("{}.000200", now + 5);
    messages.lock().unwrap().push(serde_json::json!({"ts": ios, "user": "U2", "text": "on iOS too, the whole page freezes", "thread_ts": safari}));
    let follow = serde_json::json!({"tasks": [{"title": "Unfreeze checkout on iOS", "spec": "It loads.", "from": [ios]}]});
    d.backend.reviews.lock().unwrap().insert(0, ("(follow-up on task".to_owned(), format!("```json\n{follow}\n```")));
    let Response::SlackRead { read: n, filed, skipped, .. } = c.request(read("shop-bugs", None)).await.unwrap() else { panic!() };
    assert_eq!((n, filed.len(), skipped), (1, 1, 0), "a newer reply in a filed thread is read as a follow-up");
    let last = d.backend.asked.lock().unwrap().last().cloned().unwrap().0;
    assert!(last.contains(&format!("(follow-up on task {} \"Fix the checkout button on Safari and Firefox\")", fix.id)), "{last}");
}

#[tokio::test]
async fn reading_slack_without_its_key_says_how_to_connect_it() {
    let d = Daemon::start(&["plain"]).await;
    let repo = task_repo(&d, "shop", "");
    let (c, _) = d.client().await;
    let err = c.request(Request::SlackRead { repo: repo.to_string_lossy().into_owned(), channel: "#shop-bugs".into(), since: None, note: String::new(), ready: false }).await.unwrap_err();
    assert!(err.to_string().contains("Slack isn't connected: add a key named slack in Settings, Keys"), "{err}");
    let err = c.request(Request::SlackChannels).await.unwrap_err();
    assert!(err.to_string().contains("Slack isn't connected"), "{err}");
}

async fn all_tasks(c: &Client) -> Vec<tessel_proto::task::Task> {
    let Response::Tasks { tasks } = c.request(Request::TaskList).await.unwrap() else { panic!() };
    tasks
}

async fn task_log(c: &Client, task: Option<&str>, since: Option<i64>) -> Vec<tessel_proto::task::TaskEvent> {
    let Response::TaskEvents { events } = c.request(Request::TaskEvents { since, task: task.map(str::to_owned), limit: 10_000 }).await.unwrap() else { panic!() };
    events
}

#[tokio::test]
async fn every_move_a_task_makes_is_logged_in_order_and_heard_as_it_happens() {
    use tessel_proto::task::{TaskAct, TaskEventKind, TaskState};
    let d = Daemon::start(&["plain+"]).await;
    let repo = task_repo(&d, "repo", "");
    let (c, mut ev) = d.client().await;
    c.request(Request::SetSettings { patch: serde_json::json!({"paused": true}) }).await.unwrap();
    let Response::Task { task } = c.request(new_task(&repo, "Count higher", vec![], None)).await.unwrap() else { panic!() };
    for act in [TaskAct::Draft, TaskAct::Ready, TaskAct::Drop { why: String::new() }, TaskAct::Clear, TaskAct::Restore] {
        c.request(Request::TaskAct { id: task.id.clone(), act }).await.unwrap();
    }
    let log = task_log(&c, Some(&task.id), None).await;
    let kinds: Vec<TaskEventKind> = log.iter().map(|e| e.kind).collect();
    assert_eq!(kinds, [TaskEventKind::Created, TaskEventKind::Draft, TaskEventKind::Ready, TaskEventKind::Dropped, TaskEventKind::Cleared, TaskEventKind::Restored]);
    assert_eq!(log.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2, 3, 4, 5, 6]);
    assert!(!all_tasks(&c).await[0].cleared, "back on the board");
    assert!(c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Restore }).await.is_err(), "nothing to bring back twice");
    assert!(log.windows(2).all(|w| w[0].id < w[1].id));
    assert_eq!((log[0].from, log[0].to), (None, TaskState::Ready));
    assert_eq!((log[3].from, log[3].to, log[3].failure), (Some(TaskState::Ready), TaskState::Dropped, Some(tessel_proto::task::FailureClass::Cancelled)));
    assert_eq!((log[4].from, log[4].to), (Some(TaskState::Dropped), TaskState::Dropped), "clearing is bookkeeping, not a move");
    assert_eq!(all_tasks(&c).await[0].failure, Some(tessel_proto::task::FailureClass::Cancelled));
    let after = task_log(&c, None, Some(log[2].id)).await;
    assert_eq!(after.iter().map(|e| e.kind).collect::<Vec<_>>(), [TaskEventKind::Dropped, TaskEventKind::Cleared, TaskEventKind::Restored], "read on from where you were");
    let heard = events_until(&mut ev, "the restore, live", |e| matches!(e, Event::TaskEvent { entry } if entry.kind == TaskEventKind::Restored)).await;
    let live: Vec<i64> = heard.iter().filter_map(|e| match e { Event::TaskEvent { entry } => Some(entry.id), _ => None }).collect();
    assert_eq!(live, log.iter().map(|e| e.id).collect::<Vec<_>>(), "everyone hears each one as it's logged");
    match c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Drop { why: String::new() } }).await {
        Err(tessel_client::ClientError::Rpc(e)) => assert_eq!(e.code, ErrorCode::Conflict),
        other => panic!("a dropped task was dropped again: {other:?}"),
    }
}

async fn restart_factory(d: &mut Daemon, down: Duration) -> (Client, Events) {
    d.stop().await;
    tokio::time::sleep(down).await;
    d.boot(&["plain+"]).await;
    d.backend.reviews.lock().unwrap().push(("final reviewer".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Does what was asked.\"}\n```".to_owned()));
    d.client().await
}

async fn tasks_until(c: &Client, what: &str, pred: impl Fn(&[tessel_proto::task::Task]) -> bool) -> Vec<tessel_proto::task::Task> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let tasks = all_tasks(c).await;
        if pred(&tasks) {
            return tasks;
        }
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for: {what}. last: {:#?}", tasks.iter().map(|t| (&t.id, t.state, &t.notes)).collect::<Vec<_>>());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn the_factory_survives_restarts_after_dispatch_mid_proof_and_mid_land_without_losing_or_doubling_work() {
    use tessel_proto::task::{TaskAct, TaskEventKind, TaskState};
    let mut d = Daemon::start(&["plain+"]).await;
    d.backend.reviews.lock().unwrap().push(("final reviewer".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Does what was asked.\"}\n```".to_owned()));
    let repo = task_repo(&d, "repo", "[proof]\nverify = \"sleep 0.4\"\nlenses = [\"correctness\"]\n");
    let (c, _) = d.client().await;
    let mut ids = Vec::new();
    for title in ["Add one", "Add two", "Add three"] {
        let Response::Task { task } = c.request(new_task(&repo, title, vec![], None)).await.unwrap() else { panic!() };
        ids.push(task.id);
    }
    task_until(&c, &ids[0], "dispatched", |t| t.state == TaskState::Running).await;
    let (c, _) = restart_factory(&mut d, Duration::ZERO).await;

    for (n, id) in ids.iter().enumerate() {
        let t = task_until(&c, id, "back with nothing to land yet", |t| t.state == TaskState::Review && t.session.is_some()).await;
        assert_eq!(t.failure, Some(tessel_proto::task::FailureClass::NoDiff), "{:?}", t.notes);
        let ws = PathBuf::from(list(&c).await.into_iter().find(|s| Some(s.id) == t.session).unwrap().cwd);
        std::fs::write(ws.join(format!("n{n}.txt")), "x\n").unwrap();
        git(&ws, &["add", "-A"]);
        git(&ws, &["commit", "-q", "-m", &format!("feat: add n{n}")]);
        c.request(Request::TaskAct { id: id.clone(), act: TaskAct::Change { text: "the change is there now".into() } }).await.unwrap();
    }
    tasks_until(&c, "one being proved", |ts| ts.iter().any(|t| t.state == TaskState::Proving)).await;
    let (c, _) = restart_factory(&mut d, Duration::ZERO).await;
    tasks_until(&c, "one landing", |ts| ts.iter().any(|t| t.state == TaskState::Landing)).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let (c, _) = restart_factory(&mut d, Duration::from_millis(1500)).await;

    let done = tasks_until(&c, "everything settled", |ts| ts.iter().all(|t| matches!(t.state, TaskState::Landed | TaskState::Review | TaskState::Dropped))).await;
    for t in &done {
        assert!(t.state == TaskState::Landed || t.failure.is_some() || t.ask.is_some(), "{} stopped without a reason: {:?}", t.id, t.notes);
        assert_eq!(t.state, TaskState::Landed, "{}: {:?}", t.id, t.notes);
    }
    for n in 0..ids.len() {
        let commits = git(&repo, &["log", "--format=%s", "main", "--", &format!("n{n}.txt")]);
        assert_eq!(commits.lines().count(), 1, "n{n}.txt landed once: {commits}");
    }
    let everything = task_log(&c, None, None).await;
    assert!(everything.windows(2).all(|w| w[0].id < w[1].id), "one order for everything");
    assert!(!everything.iter().any(|e| e.kind == TaskEventKind::Illegal), "{:#?}", everything.iter().filter(|e| e.kind == TaskEventKind::Illegal).collect::<Vec<_>>());
    for id in &ids {
        let log: Vec<_> = everything.iter().filter(|e| &e.task_id == id).collect();
        assert_eq!(log.iter().map(|e| e.seq).collect::<Vec<_>>(), (1..=log.len() as i64).collect::<Vec<_>>(), "{id}'s log has no gaps");
        assert_eq!(log[0].kind, TaskEventKind::Created);
        assert_eq!(log.iter().filter(|e| e.to == TaskState::Landed && e.from != Some(TaskState::Landed)).count(), 1, "{id} landed once");
        assert!(log.windows(2).all(|w| w[0].to == w[1].from.unwrap_or(w[0].to)), "{id}'s moves chain: {:#?}", log);
    }
    assert!(everything.iter().filter(|e| e.kind == TaskEventKind::Recovered).count() >= 3, "each restart says what it found");
}

#[tokio::test]
async fn a_task_whose_agent_was_cut_short_by_a_restart_is_told_to_carry_on() {
    use tessel_proto::task::{TaskEventKind, TaskState};
    let mut d = Daemon::start(&["interrupt"]).await;
    let repo = task_repo(&d, "repo", "");
    let (c, _) = d.client().await;
    let Response::Task { task } = c.request(new_task(&repo, "Write an essay", vec![], None)).await.unwrap() else { panic!() };
    let running = task_until(&c, &task.id, "at work", |t| t.session.is_some()).await;
    until(&c, running.session.unwrap(), "mid-turn", |s| matches!(s.run_state, RunState::Working | RunState::NeedsPermission | RunState::Stalled)).await;
    let (c, _) = restart_factory(&mut d, Duration::ZERO).await;
    let after = task_until(&c, &task.id, "picked up again", |t| t.state != TaskState::Running).await;
    assert_eq!(after.session, running.session, "in the same workspace, the same conversation");
    let log = task_log(&c, Some(&task.id), None).await;
    assert!(log.iter().any(|e| e.kind == TaskEventKind::Recovered && e.detail.contains("told it to carry on")), "{log:#?}");
    assert!(d.backend.written.lock().unwrap().iter().any(|l| l.contains("tessel restarted while you worked")), "the agent heard why");
}

async fn watchdog_events(c: &Client, id: &str) -> Vec<tessel_proto::task::TaskEvent> {
    task_log(c, Some(id), None).await.into_iter().filter(|e| e.kind == tessel_proto::task::TaskEventKind::Watchdog).collect()
}

#[tokio::test]
async fn the_watchdog_nudges_an_agent_that_went_quiet_and_says_so() {
    let d = Daemon::start(&["interrupt_text"]).await;
    let repo = task_repo(&d, "repo", "");
    let (c, _) = d.client().await;
    let Response::Task { task } = c.request(new_task(&repo, "Write an essay", vec![], None)).await.unwrap() else { panic!() };
    task_until(&c, &task.id, "at work", |t| t.session.is_some()).await;
    c.request(Request::SetSettings { patch: serde_json::json!({"watchdog": {"quiet_secs": 1, "nudge_secs": 600}}) }).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let barked = loop {
        if let Some(e) = watchdog_events(&c, &task.id).await.into_iter().find(|e| e.detail.contains("nothing happened")) {
            break e;
        }
        assert!(tokio::time::Instant::now() < deadline, "the watchdog never noticed");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(barked.detail, "nothing happened for a second: nudged its agent");
    assert!(d.backend.written.lock().unwrap().iter().any(|l| l.contains("Nothing has happened for a while")), "the agent heard the nudge");
}

#[tokio::test]
async fn a_repository_nobody_can_clone_is_worked_on_here_three_at_a_time() {
    use tessel_proto::task::{TaskAct, TaskEventKind, TaskState};
    let mut d = Daemon::start(&["interrupt"]).await;
    let (alone, online) = (task_repo(&d, "alone", ""), task_repo(&d, "online", ""));
    git(&online, &["remote", "add", "origin", "https://example.invalid/online.git"]);
    std::fs::write(d.cfg.paths.home.join("workers.json"), r#"{"vcpus": 4, "images": {"*": "base"}}"#).unwrap();
    let (c, _) = d.client().await;
    let mut made = Vec::new();
    for title in ["One", "Two", "Three", "Four"] {
        let Response::Task { task } = c.request(new_task(&alone, title, vec![], None)).await.unwrap() else { panic!() };
        made.push(task.id);
    }
    for id in &made[..3] {
        task_until(&c, id, "at work here", |t| t.session.is_some()).await;
    }
    let Response::Task { task: away } = c.request(new_task(&online, "Five", vec![], None)).await.unwrap() else { panic!() };
    let placed = task_log(&c, Some(&away.id), None).await;
    assert!(placed.iter().any(|e| e.kind == TaskEventKind::Dispatched && e.detail.contains("making a 4-CPU worker")), "{placed:?}");
    let fourth = all_tasks(&c).await.into_iter().find(|t| t.id == made[3]).unwrap();
    assert_eq!((fourth.state, fourth.session), (TaskState::Ready, None), "the fourth waits for a place");
    c.request(Request::TaskAct { id: made[0].clone(), act: TaskAct::Drop { why: String::new() } }).await.unwrap();
    task_until(&c, &made[3], "its turn", |t| t.session.is_some()).await;
    d.stop().await;
}

#[tokio::test]
async fn work_on_a_worker_is_left_to_that_worker_s_own_watchdog_and_outlives_a_restart_here() {
    use tessel_proto::task::{TaskEventKind, TaskState};
    let mut d = Daemon::start(&["interrupt"]).await;
    let repo = task_repo(&d, "repo", "");
    let (c, _) = d.client().await;
    let Response::Task { task } = c.request(new_task(&repo, "A long one", vec![], None)).await.unwrap() else { panic!() };
    task_until(&c, &task.id, "at work", |t| t.session.is_some()).await;
    c.request(Request::SetSettings { patch: serde_json::json!({"watchdog": {"quiet_secs": 1, "nudge_secs": 1}}) }).await.unwrap();
    let logged = task_log(&c, Some(&task.id), None).await.len();
    d.stop().await;
    let db = rusqlite::Connection::open(d.cfg.paths.db()).unwrap();
    let body: String = db.query_row("SELECT body FROM tasks WHERE id = ?1", [&task.id], |r| r.get(0)).unwrap();
    let mut body: serde_json::Value = serde_json::from_str(&body).unwrap();
    body["session"] = serde_json::Value::Null;
    db.execute("UPDATE tasks SET body = ?1 WHERE id = ?2", [&body.to_string(), &task.id]).unwrap();
    drop(db);
    let home = &d.cfg.paths.home;
    std::fs::write(home.join("placed.json"), serde_json::json!({ task.id.as_str(): {"worker": "w-test", "remote": "t1"} }).to_string()).unwrap();
    let mut hosts = tessel_remote::hosts::Hosts::load(home);
    hosts.add(serde_json::from_value(serde_json::json!({"id": "w-test", "name": "w-test", "ssh": "nobody@127.0.0.1:1"})).unwrap());
    hosts.save(home).unwrap();
    d.boot(&["interrupt"]).await;
    let (c, _) = d.client().await;
    tokio::time::sleep(Duration::from_millis(3000)).await;
    let t = all_tasks(&c).await.into_iter().find(|t| t.id == task.id).unwrap();
    let since = task_log(&c, Some(&task.id), None).await.split_off(logged);
    assert_eq!(t.state, TaskState::Running, "{since:#?}");
    assert!(!since.iter().any(|e| matches!(e.kind, TaskEventKind::Watchdog | TaskEventKind::Recovered | TaskEventKind::Dispatched)), "{since:#?}");
}

#[tokio::test]
async fn a_land_takes_as_long_as_its_checks_need() {
    use std::os::unix::fs::PermissionsExt;
    use tessel_proto::task::TaskState;
    let d = Daemon::start(&["plain+"]).await;
    let repo = task_repo(&d, "repo", "[proof]\nverify = [\"true\", \"./playwright test\"]\nlenses = [\"correctness\"]\n[scripts]\nsetup = \"sleep 1\"\n");
    std::fs::write(repo.join("playwright"), "#!/bin/sh\nsleep 7\n").unwrap();
    std::fs::set_permissions(repo.join("playwright"), std::fs::Permissions::from_mode(0o755)).unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "chore: browser tests"]);
    let (c, _) = d.client().await;
    c.request(Request::SetSettings { patch: serde_json::json!({"watchdog": {"landing_secs": 4}}) }).await.unwrap();
    d.backend.reviews.lock().unwrap().push(("final reviewer".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Does what was asked.\"}\n```".to_owned()));
    let Response::Task { task } = c.request(new_task(&repo, "Count higher", vec![], Some("branch:staging"))).await.unwrap() else { panic!() };
    let s = task_until(&c, &task.id, "at work", |t| t.session.is_some()).await.session.unwrap();
    commit_in(&c, s, "b.txt").await;
    task_until(&c, &task.id, "landing", |t| t.state == TaskState::Landing).await;
    let done = task_until(&c, &task.id, "over", |t| t.state != TaskState::Landing).await;
    assert_eq!(done.state, TaskState::Landed, "{:?}", done.notes);
}

#[tokio::test]
async fn a_land_that_runs_over_is_stopped_not_left_running_beside_the_next_one() {
    use tessel_proto::task::{FailureClass, TaskAct, TaskState};
    let d = Daemon::start(&["plain+"]).await;
    d.backend.reviews.lock().unwrap().push(("final reviewer".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Does what was asked.\"}\n```".to_owned()));
    let repo = task_repo(&d, "repo", "[proof]\nverify = \"true\"\nlenses = [\"correctness\"]\n");
    let (c, _) = d.client().await;
    let Response::Task { task } = c.request(new_task(&repo, "Add one", vec![], None)).await.unwrap() else { panic!() };
    let t = task_until(&c, &task.id, "nothing to land yet", |t| t.state == TaskState::Review && t.session.is_some()).await;
    let ws = PathBuf::from(list(&c).await.into_iter().find(|s| Some(s.id) == t.session).unwrap().cwd);
    std::fs::write(ws.join("one.txt"), "x\n").unwrap();
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-q", "-m", "feat: add one"]);
    std::fs::write(repo.join("moved.txt"), "x\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "feat: main moves"]);
    let hook = repo.join(".git/hooks/pre-commit");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\nsleep 8\n").unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Change { text: "the change is there now".into() } }).await.unwrap();
    task_until(&c, &task.id, "landing", |t| t.state == TaskState::Landing).await;
    c.request(Request::SetSettings { patch: serde_json::json!({"watchdog": {"landing_secs": 1}}) }).await.unwrap();
    let held = task_until(&c, &task.id, "held by the watchdog", |t| t.state == TaskState::Review).await;
    assert_eq!(held.failure, Some(FailureClass::Timeout), "its workspace is fine, so it isn't thrown away: {:?}", held.notes);
    tokio::time::sleep(Duration::from_secs(8)).await;
    assert_eq!(git(&repo, &["rev-list", "--count", "main"]).trim(), "2", "the stopped land never finished behind the watchdog's back");
}

#[tokio::test]
async fn work_committed_after_the_proof_is_proved_again_before_it_lands() {
    use tessel_proto::task::{TaskAct, TaskState};
    let d = Daemon::start(&["plain+"]).await;
    d.backend.reviews.lock().unwrap().push(("final reviewer".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Does what was asked.\"}\n```".to_owned()));
    let repo = task_repo(&d, "repo", "[proof]\nverify = \"sleep 1\"\nlenses = [\"correctness\"]\n");
    let (c, _) = d.client().await;
    let Response::Task { task } = c.request(new_task(&repo, "Add one", vec![], None)).await.unwrap() else { panic!() };
    let t = task_until(&c, &task.id, "nothing to land yet", |t| t.state == TaskState::Review && t.session.is_some()).await;
    let ws = PathBuf::from(list(&c).await.into_iter().find(|s| Some(s.id) == t.session).unwrap().cwd);
    std::fs::write(ws.join("one.txt"), "x\n").unwrap();
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-q", "-m", "feat: add one"]);
    c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Change { text: "the change is there now".into() } }).await.unwrap();
    task_until(&c, &task.id, "being proved", |t| t.state == TaskState::Proving).await;
    let head = git(&ws, &["rev-parse", "HEAD"]);
    until(&c, t.session.unwrap(), "its proof began", |s| s.proof.as_ref().is_some_and(|p| p.head == head.trim() && p.finished_ms.is_none())).await;
    std::fs::write(ws.join("late.txt"), "unproved\n").unwrap();
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-q", "-m", "feat: add late"]);
    let landed = task_until(&c, &task.id, "landed", |t| t.state == TaskState::Landed).await;
    assert!(landed.notes.iter().any(|n| n.text.contains("changed after it was proved")), "{:?}", landed.notes);
    assert!(git(&repo, &["show", "main:late.txt"]).contains("unproved"), "it landed only after the late work was proved too");
}

#[tokio::test]
async fn a_task_s_agent_starts_only_once_its_setup_finished_and_a_failed_setup_holds_it() {
    use tessel_proto::task::{FailureClass, TaskState};
    let d = Daemon::start(&["plain+"]).await;
    let repo = task_repo(&d, "repo", "[scripts]\nsetup = \"sleep 1 && touch set-up\"\n");
    let (c, _) = d.client().await;
    let Response::Task { task } = c.request(new_task(&repo, "Count higher", vec![], None)).await.unwrap() else { panic!() };
    let t = task_until(&c, &task.id, "its workspace is made", |t| t.session.is_some()).await;
    let ws = PathBuf::from(list(&c).await.into_iter().find(|s| Some(s.id) == t.session).unwrap().cwd);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while !d.backend.written.lock().unwrap().iter().any(|l| l.contains("Count higher")) {
        assert!(tokio::time::Instant::now() < deadline, "the agent was never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(ws.join("set-up").exists(), "the agent heard its task before setup finished");

    std::fs::write(repo.join(".tessel/settings.toml"), "[scripts]\nsetup = \"exit 3\"\n").unwrap();
    git(&repo, &["commit", "-q", "-am", "chore: broken setup"]);
    let Response::Task { task } = c.request(new_task(&repo, "Count lower", vec![], None)).await.unwrap() else { panic!() };
    let held = task_until(&c, &task.id, "held", |t| t.state == TaskState::Review).await;
    assert_eq!(held.failure, Some(FailureClass::EnvBlocked), "{:?}", held.notes);
    assert!(held.notes.iter().any(|n| n.text.contains("setup script failed (exit 3)")), "{:?}", held.notes);
    assert!(!d.backend.written.lock().unwrap().iter().any(|l| l.contains("Count lower")), "its agent was never told to start");
}

#[tokio::test]
async fn a_chat_says_when_its_setup_script_failed() {
    let d = Daemon::start(&["plain+"]).await;
    let repo = task_repo(&d, "repo", "[scripts]\nsetup = \"exit 3\"\n");
    let (c, _) = d.client().await;
    let made = |name: &str| Request::SessionCreate {
        cmd_id: Uuid::new_v4(), cwd: repo.to_string_lossy().into_owned(), worktree: Some(WorktreeSpec { base: None, name: Some(name.into()), ..Default::default() }),
        goal: Some("isolated".into()), prompt: None, model: None, parent: None, attachments: vec![],
    };
    let Response::Session { summary: s } = c.request(made("broken")).await.unwrap() else { panic!() };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while noticed(&snapshot(&c, s.id).await.items, "The setup script failed (exit 3)") != 1 {
        assert!(tokio::time::Instant::now() < deadline, "the chat never said its setup failed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    std::fs::write(repo.join(".tessel/settings.toml"), "[scripts]\nsetup = \"touch set-up\"\n").unwrap();
    git(&repo, &["commit", "-q", "-am", "chore: working setup"]);
    let Response::Session { summary: s } = c.request(made("working")).await.unwrap() else { panic!() };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while !Path::new(&s.cwd).join("set-up").exists() {
        assert!(tokio::time::Instant::now() < deadline, "its setup never ran");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(noticed(&snapshot(&c, s.id).await.items, "setup script"), 0, "a setup that worked says nothing");
}

#[tokio::test]
async fn screenshots_the_agent_saved_are_shown_to_the_final_reviewer() {
    use tessel_proto::task::{TaskAct, TaskState};
    let d = Daemon::start(&["plain+"]).await;
    d.backend.reviews.lock().unwrap().push(("final reviewer".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Looks right.\"}\n```".to_owned()));
    let repo = task_repo(&d, "repo", "[proof]\nverify = \"true\"\nlenses = [\"correctness\"]\n");
    let (c, _) = d.client().await;
    let Response::Task { task } = c.request(new_task(&repo, "Add notes", vec![], None)).await.unwrap() else { panic!() };
    let t = task_until(&c, &task.id, "nothing to land yet", |t| t.state == TaskState::Review && t.session.is_some()).await;
    let session = t.session.unwrap();
    let shots = d.cfg.paths.home.join("shots").join(format!("{session}-agent"));
    std::fs::create_dir_all(&shots).unwrap();
    std::fs::write(shots.join("01-notes-desktop.png"), b"png").unwrap();
    let ws = PathBuf::from(list(&c).await.into_iter().find(|s| s.id == session).unwrap().cwd);
    std::fs::write(ws.join("notes.txt"), "x\n").unwrap();
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-q", "-m", "feat: add notes"]);
    c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Change { text: "the change is there now".into() } }).await.unwrap();
    task_until(&c, &task.id, "landed", |t| t.state == TaskState::Landed).await;
    let asked = d.backend.asked.lock().unwrap().clone();
    let review = asked.iter().rev().find(|(q, _)| q.contains("final reviewer")).map(|(q, _)| q.clone()).unwrap();
    assert!(review.contains(&format!("- {}", shots.join("01-notes-desktop.png").display())), "{review}");
    assert!(d.backend.written.lock().unwrap().iter().any(|l| l.contains("$TESSEL_SHOTS")), "the agent was told where to put them");
}

#[tokio::test]
async fn the_watchdog_leaves_an_agent_alone_while_it_waits_on_a_person() {
    let d = Daemon::start(&["interrupt"]).await;
    let repo = task_repo(&d, "repo", "");
    let (c, _) = d.client().await;
    c.request(Request::SetSettings { patch: serde_json::json!({"watchdog": {"quiet_secs": 1, "nudge_secs": 1}}) }).await.unwrap();
    let Response::Task { task } = c.request(new_task(&repo, "Write an essay", vec![], None)).await.unwrap() else { panic!() };
    let t = task_until(&c, &task.id, "at work", |t| t.session.is_some()).await;
    until(&c, t.session.unwrap(), "asking", |s| s.run_state == RunState::NeedsPermission).await;
    let before = watchdog_events(&c, &task.id).await.len();
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(watchdog_events(&c, &task.id).await.len(), before, "a question for you isn't the agent being stuck");
}

#[tokio::test]
async fn an_agent_on_a_worker_that_needs_permission_is_told_nobody_is_there() {
    let d = Daemon::start(&["interrupt"]).await;
    let repo = task_repo(&d, "repo", "");
    std::fs::write(d.cfg.paths.home.join("worker"), "").unwrap();
    let (c, _) = d.client().await;
    let Response::Task { task } = c.request(new_task(&repo, "Write an essay", vec![], None)).await.unwrap() else { panic!() };
    let t = task_until(&c, &task.id, "at work", |t| t.session.is_some()).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !d.backend.written.lock().unwrap().iter().any(|l| l.contains("\"behavior\":\"deny\"") && l.contains("Nobody is here to approve this")) {
        assert!(tokio::time::Instant::now() < deadline, "it was left waiting");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    until(&c, t.session.unwrap(), "no longer asking", |s| s.run_state != RunState::NeedsPermission).await;
    let said = watchdog_events(&c, &task.id).await;
    assert!(said.iter().any(|e| e.detail.contains("needs permission with nobody there") && e.detail.contains("(refused 1 of 5)")), "{said:#?}");
}

#[tokio::test]
async fn a_workspace_that_cant_be_made_is_tried_three_times_with_backoff_then_comes_back_as_a_draft() {
    use tessel_proto::task::{FailureClass, TaskEventKind, TaskState};
    let d = Daemon::start(&["plain+"]).await;
    let repo = task_repo(&d, "repo", "");
    std::fs::create_dir_all(&d.cfg.paths.workspaces).unwrap();
    std::fs::write(d.cfg.paths.workspaces.join("repo"), "not a folder").unwrap();
    let (c, _) = d.client().await;
    let Response::Task { task } = c.request(new_task(&repo, "Count higher", vec![], None)).await.unwrap() else { panic!() };
    let back = task_until(&c, &task.id, "given back", |t| t.state == TaskState::Draft).await;
    assert_eq!(back.failure, Some(FailureClass::Infra));
    let log = task_log(&c, Some(&task.id), None).await;
    let retried: Vec<_> = log.iter().filter(|e| e.kind == TaskEventKind::Retried).collect();
    assert_eq!(retried.len(), 3, "{log:#?}");
    for (n, r) in retried.iter().enumerate() {
        assert!(r.detail.ends_with(&format!("({} of 3)", n + 1)) && r.failure == Some(FailureClass::Infra), "{r:?}");
    }
    let gaps: Vec<u64> = retried.windows(2).map(|w| w[1].at_ms - w[0].at_ms).collect();
    assert!(gaps[1] > gaps[0] / 2 && gaps.iter().all(|g| *g >= 100), "backing off: {gaps:?}");
    let last = log.last().unwrap();
    assert_eq!((last.kind, last.from, last.to), (TaskEventKind::Held, Some(TaskState::Running), TaskState::Draft));
}

#[tokio::test]
async fn a_task_spans_repos_with_one_agent_and_a_worktree_in_each() {
    let d = Daemon::start(&["plain+"]).await;
    let orchard = task_repo(&d, "orchard", "");
    let kubeops = task_repo(&d, "kubeops", "");
    let (c, _) = d.client().await;
    c.request(Request::SetSettings {
        patch: serde_json::json!({"groups": [{"name": "orchard", "repos": [orchard], "links": ["kubeops"]}, {"name": "kubeops", "repos": [kubeops], "links": ["orchard", "nowhere"]}]}),
    })
    .await
    .unwrap();
    let Response::Settings { settings } = c.request(Request::Settings).await.unwrap() else { panic!() };
    assert_eq!(settings.groups[1].links, vec!["orchard".to_owned()], "links to projects that don't exist are dropped");
    let Response::Task { task } = c.request(new_task(&orchard, "Use the new operator +kubeops", vec![], None)).await.unwrap() else { panic!() };
    assert_eq!(task.title, "Use the new operator", "the +repo is taken out of the title");
    assert_eq!(task.also.len(), 1);
    assert!(task.also[0].repo.ends_with("kubeops"));
    let t = task_until(&c, &task.id, "its agent has both repositories", |t| t.session.is_some() && t.also.first().is_some_and(|a| a.ws.is_some())).await;
    let ws = PathBuf::from(t.also[0].ws.clone().unwrap());
    assert!(ws.join("a.txt").exists(), "kubeops is checked out for it");
    let main = list(&c).await.into_iter().find(|x| Some(x.id) == t.session).unwrap();
    assert_eq!(git(&ws, &["rev-parse", "--abbrev-ref", "HEAD"]), main.worktree.as_ref().unwrap().branch, "on the same branch name as its main repository");
    assert!(main.linked_dirs.contains(&ws.to_string_lossy().into_owned()), "one agent works in both");
    assert!(d.backend.written.lock().unwrap().iter().any(|l| l.contains("This task spans 2 repositories") && l.contains("kubeops land before orchard")), "and it's told how they land");
    let Response::Task { task: alone } = c.request(new_task(&orchard, "Tidy the deploy page", vec![], None)).await.unwrap() else { panic!() };
    task_until(&c, &alone.id, "it started", |t| t.session.is_some()).await;
    assert!(
        d.backend.written.lock().unwrap().iter().any(|l| l.contains("Tidy the deploy page") && l.contains("Related repositories you can read") && l.contains("kubeops (kubeops)")),
        "a task in orchard can read the linked kubeops, without changing it"
    );
}

#[tokio::test]
async fn a_person_marks_work_blocked_or_already_done_and_it_says_so() {
    use tessel_proto::task::{TaskAct, TaskState};
    let d = Daemon::start(&["plain+"]).await;
    let repo = task_repo(&d, "repo", "");
    let (c, _) = d.client().await;
    let Response::Task { task: a } = c.request(Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: "Hook up billing".into(), spec: String::new(), deps: vec![], parent: None, ready: false, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false }).await.unwrap() else { panic!() };
    c.request(Request::TaskAct { id: a.id.clone(), act: TaskAct::Mark { kind: "blocked".into(), why: "needs the Stripe keys".into() } }).await.unwrap();
    let a = task_until(&c, &a.id, "blocked", |t| t.outcome.is_some()).await;
    assert_eq!(a.state, TaskState::Draft, "a blocked draft stays put: nothing starts it");
    let o = a.outcome.clone().unwrap();
    assert!(o.confirmed && o.kind == "blocked" && o.why == "needs the Stripe keys");
    let Response::Task { task: b } = c.request(Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: "Add dark mode".into(), spec: String::new(), deps: vec![], parent: None, ready: false, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false }).await.unwrap() else { panic!() };
    c.request(Request::TaskAct { id: b.id.clone(), act: TaskAct::Mark { kind: "already_done".into(), why: String::new() } }).await.unwrap();
    let b = task_until(&c, &b.id, "done already", |t| t.state == TaskState::Dropped).await;
    assert_eq!(b.outcome.unwrap().kind, "already_done");
    let refused = c.request(Request::TaskAct { id: b.id.clone(), act: TaskAct::Outcome { kind: "cant_reproduce".into(), why: "tried".into() } }).await;
    assert!(refused.is_err(), "only a working agent reports outcomes; they're checked before anyone believes them");
}

#[tokio::test]
async fn asking_tessel_on_github_works_on_the_pull_request_s_branch_and_follow_ups_reach_the_same_task() {
    use tesseld::mentions::{Mention, Thread};
    let d = Daemon::start(&["plain+", "plain+", "plain+"]).await;
    let repo = task_repo(&d, "shop", "");
    let bare = d.cfg.paths.home.join("shop.git");
    git(&d.cfg.paths.home, &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()]);
    git(&repo, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git(&repo, &["push", "-q", "origin", "main"]);
    git(&repo, &["checkout", "-q", "-b", "retries"]);
    std::fs::write(repo.join("retry.txt"), "from the pull request\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "feat: retries"]);
    git(&repo, &["push", "-q", "origin", "retries"]);
    git(&repo, &["checkout", "-q", "main"]);
    git(&repo, &["branch", "-q", "-D", "retries"]);
    git(&repo, &["remote", "set-head", "origin", "main"]);
    let (c, _) = d.client().await;
    let hub = d.running.as_ref().unwrap().hub.clone();
    let ask = |n: u64, pr: bool, comment: u64, text: &str| Mention {
        slug: "acme/shop".into(),
        number: n,
        pr,
        thread: format!("https://github.com/acme/shop/{}/{n}", if pr { "pull" } else { "issues" }),
        comment,
        review: false,
        url: format!("https://github.com/acme/shop/{}/{n}#issuecomment-{comment}", if pr { "pull" } else { "issues" }),
        author: "seb".into(),
        text: text.into(),
    };
    let thread = |head: Option<&str>| Thread { title: "Retry failed webhooks".into(), body: "Retries them.".into(), open: true, head: head.map(str::to_owned), same_repo: true, said: vec![("ana".into(), "it sends twice".into())] };
    let send = |m: Mention, t: Thread| hub.send(tesseld::hub::HubMsg::Mention { repo: repo.to_string_lossy().into_owned(), mention: Box::new(m), thread: Box::new(t) }).unwrap();

    send(ask(7, true, 11, "make the retry idempotent"), thread(Some("retries")));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let task = loop {
        if let Some(t) = all_tasks(&c).await.into_iter().find(|t| t.session.is_some()) {
            break t;
        }
        assert!(tokio::time::Instant::now() < deadline, "no task started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(task.land.as_deref(), Some("branch:retries"), "its work goes onto the pull request");
    assert_eq!(task.source.as_deref(), Some("https://github.com/acme/shop/pull/7#issuecomment-11"));
    assert!(task.spec.starts_with("seb asked you on GitHub") && task.spec.contains("ana:\nit sends twice"), "{}", task.spec);
    let ws = list(&c).await.into_iter().find(|s| Some(s.id) == task.session).unwrap().cwd;
    assert!(PathBuf::from(&ws).join("retry.txt").exists(), "it starts from the pull request's branch, not main");

    send(ask(7, true, 12, "and log each attempt"), thread(Some("retries")));
    let followed = task_until(&c, &task.id, "the follow-up reaches it", |t| t.notes.iter().any(|n| n.text.contains("and log each attempt"))).await;
    assert_eq!(all_tasks(&c).await.len(), 1, "no second task for the same pull request");
    assert!(followed.notes.iter().any(|n| n.text.starts_with("seb on GitHub (https://github.com/acme/shop/pull/7#issuecomment-12)")));

    send(ask(9, false, 0, "the cart total is off by tax"), Thread { title: "Cart total wrong".into(), open: true, ..Default::default() });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let issue = loop {
        if let Some(t) = all_tasks(&c).await.into_iter().find(|t| t.title == "Cart total wrong") {
            break t;
        }
        assert!(tokio::time::Instant::now() < deadline, "the issue wasn't filed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(issue.issue.as_deref(), Some("https://github.com/acme/shop/issues/9"), "an issue gets its own pull request that closes it");
    assert_eq!(issue.land, None);
}

#[tokio::test]
async fn asking_tessel_in_slack_answers_in_the_thread_read_only_and_only_for_people_you_named() {
    use tesseld::support::{Ask, Heard};
    let calls: Arc<std::sync::Mutex<Vec<(String, Vec<(String, String)>)>>> = Arc::default();
    let forward = |ts: &str| serde_json::json!([{"is_share": true, "is_msg_unfurl": true, "from_url": "https://hackclub.slack.com/archives/D1/p1", "author_name": "miggy", "footer": "Direct Message", "text": format!("<@U0ANA> the registry can be posed as, {ts}"), "files": [{"name": format!("{ts}.md"), "mimetype": "text/markdown", "size": 30, "url_private": "https://files.slack.com/takeover.md"}]}]);
    let seen = calls.clone();
    let api = move |method: &str, params: &[(&str, String)]| -> Result<serde_json::Value, tesseld::slack::Fail> {
        seen.lock().unwrap().push((method.to_owned(), params.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()));
        Ok(match method {
            "conversations.replies" => serde_json::json!({"ok": true, "messages": [
                {"ts": "1.0", "user": "U0ANA", "text": "the api pods keep restarting since 3pm"},
                {"ts": "2.0", "user": "U07UBCSSQH3", "text": "<@U0BOT> debug this"},
                {"ts": "5.0", "user": "U07UBCSSQH3", "text": "<@U0BOT> plz investigate", "attachments": forward("5.0")},
            ]}),
            "users.info" => serde_json::json!({"ok": true, "user": {"profile": {"display_name": if params.iter().any(|(_, v)| v == "U0ANA") { "ana" } else { "seb" }}}}),
            "fetch" => serde_json::json!({"data": "YWRkIGl0IHRvIHRoZSByZXNlcnZlZCBuYW1lcw=="}),
            "chat.startStream" => serde_json::json!({"ok": true, "ts": "9.0"}),
            "conversations.info" => serde_json::json!({"ok": true, "channel": {"name": "ops"}}),
            "chat.getPermalink" => serde_json::json!({"ok": true, "permalink": "https://hackclub.slack.com/archives/C0OPS/p1000"}),
            _ => serde_json::json!({"ok": true}),
        })
    };
    let api: Arc<dyn tesseld::slack::Api> = Arc::new(api);
    let d = Daemon::start_with(&["plain+"], move |cfg| {
        cfg.slack = Some(api);
        cfg.tools_bin = Some(PathBuf::from("/bin/echo"));
    })
    .await;
    let repo = task_repo(&d, "orchard", "");
    std::fs::write(d.cfg.paths.home.join("profile.json"), r#"{"slack_askers": ["U07UBCSSQH3"]}"#).unwrap();
    let (c, _) = d.client().await;
    c.request(new_task(&repo, "Something to know the repo by", vec![], None)).await.unwrap();
    let hub = d.running.as_ref().unwrap().hub.clone();
    let ask = |user: &str, ts: &str, text: &str| Ask { channel: "C0OPS".into(), thread: "1.0".into(), ts: ts.into(), user: user.into(), team: "T0HC".into(), text: text.into(), dm: false, place: String::new(), link: String::new(), files: vec![], shared: String::new() };
    let hear = |a: Ask| hub.send(tesseld::hub::HubMsg::SlackHeard(Box::new(Heard::Ask(a)))).unwrap();
    let method_calls = |m: &str| calls.lock().unwrap().iter().filter(|(n, _)| n == m).cloned().collect::<Vec<_>>();
    let wait_for = |m: &'static str, n: usize| {
        let calls = calls.clone();
        async move {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
            while calls.lock().unwrap().iter().filter(|(x, _)| x == m).count() < n {
                assert!(tokio::time::Instant::now() < deadline, "no {m} after 30s: {:?}", calls.lock().unwrap().iter().map(|c| c.0.clone()).collect::<Vec<_>>());
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    };

    hear(ask("U0STRANGER", "2.5", "debug this"));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(calls.lock().unwrap().is_empty(), "someone not named gets nothing, not even a read of the thread");

    hear(ask("U07UBCSSQH3", "2.0", "debug this"));
    wait_for("chat.stopStream", 1).await;
    let started = method_calls("chat.startStream").remove(0).1;
    let get = |p: &[(String, String)], k: &str| p.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    assert_eq!((get(&started, "thread_ts").as_deref(), get(&started, "recipient_user_id").as_deref(), get(&started, "recipient_team_id").as_deref()), (Some("1.0"), Some("U07UBCSSQH3"), Some("T0HC")), "in the thread, to the person who asked");
    let stopped = method_calls("chat.stopStream").remove(0).1;
    assert!(get(&stopped, "chunks").unwrap().contains("hi there here, ready when you are"), "the agent's answer is the reply: {stopped:?}");
    assert_eq!(get(&stopped, "session_status").as_deref(), Some("active"));
    let status = method_calls("agents.sessions.setStatus").remove(0).1;
    assert_eq!(get(&status, "status").as_deref(), Some("processing"));

    let spawned = d.backend.spawned.lock().unwrap().iter().find(|o| o.tools.as_ref().is_some_and(|t| t.guard.is_some())).cloned().expect("a guarded agent");
    assert!(spawned.add_dirs.iter().any(|p| p.ends_with("orchard")), "it can read the repositories tessel knows");
    assert!(spawned.lean.is_some(), "without the person's own CLAUDE.md, hooks or plugins");
    let written = d.backend.written.lock().unwrap().join("\n");
    assert!(written.contains("seb asked you in Slack") && written.contains("ana: the api pods keep restarting since 3pm"), "the thread comes along: {written}");

    hear(ask("U07UBCSSQH3", "3.0", "and since when exactly?"));
    wait_for("chat.stopStream", 2).await;
    let written = d.backend.written.lock().unwrap().join("\n");
    assert!(written.contains("seb replied in the Slack thread:") && written.contains("and since when exactly?"), "a reply in the thread goes to the same agent");
    let guarded = d.backend.spawned.lock().unwrap().iter().filter(|o| o.tools.as_ref().is_some_and(|t| t.guard.is_some())).count();
    assert!(guarded >= 1);
    for (ts, comes) in [("4.0", true), ("5.0", false)] {
        let mut event = serde_json::json!({"event": {"type": "app_mention", "channel": "C0OPS", "thread_ts": "1.0", "ts": ts, "user": "U07UBCSSQH3", "text": "<@U0BOT> plz investigate"}});
        if comes {
            event["event"]["attachments"] = forward("4.0");
        }
        hub.send(tesseld::hub::HubMsg::SlackHeard(Box::new(tesseld::support::heard(&event).unwrap()))).unwrap();
        wait_for("chat.stopStream", if comes { 3 } else { 4 }).await;
        let written = d.backend.written.lock().unwrap().join("\n");
        assert!(written.contains(&format!("miggy (Direct Message): @ana the registry can be posed as, {ts}")), "a forward comes along, in the event or read from the thread: {written}");
        assert!(written.contains(&format!("The file {ts}.md:")) && written.contains("add it to the reserved names"), "and what's in its file: {written}");
    }
    let kept: serde_json::Value = serde_json::from_slice(&std::fs::read(d.cfg.paths.home.join("support.json")).unwrap()).unwrap();
    assert_eq!(kept["threads"].as_array().unwrap().len(), 1, "one thread, one conversation, kept across restarts");

    let answerer = list(&c).await.into_iter().find(|s| s.origin.as_ref().is_some_and(|o| o.kind == "slack")).expect("the Slack answer says where it was asked");
    let origin = answerer.origin.clone().unwrap();
    assert_eq!((origin.label.as_str(), origin.link.as_deref()), ("#ops", Some("https://hackclub.slack.com/archives/C0OPS/p1000")));
    assert!(origin.thread, "and is told from the work it starts");
    let answers = method_calls("chat.stopStream").len();
    let Response::Foreman { session, chats } = c.request(Request::Foreman { repo: String::new(), text: "say it shorter".into(), session: Some(answerer.id), fresh: false, attachments: vec![] }).await.unwrap() else { panic!() };
    assert_eq!((session, chats.len()), (Some(answerer.id), 0), "the thread goes on from the app, and isn't one of the main agent's chats");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while !d.backend.written.lock().unwrap().iter().any(|w| w.contains("say it shorter")) {
        assert!(tokio::time::Instant::now() < deadline, "it never reached the agent");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    until(&c, answerer.id, "that turn", |s| s.run_state == RunState::Idle).await;
    wait_for("chat.stopStream", answers + 1).await;
    assert!(method_calls("chat.postMessage").iter().any(|(_, p)| p.iter().any(|(_, v)| v.ends_with("from tessel:\n> say it shorter"))), "what you say in the app, and its answer, are in the thread too");
    let Response::Task { task } = c
        .request(Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: "Release the stuck volume".into(), spec: "restart it".into(), deps: vec![], parent: None, ready: false, budget_usd: None, plan: false, from: Some(answerer.id), attachments: vec![], land: None, accept: Vec::new(), walk: false })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(task.filed_by, Some(answerer.id), "a task knows which agent filed it");
    assert!(task.notes.iter().any(|n| n.text == "asked for in #ops"));
    let before = method_calls("chat.postMessage").len();
    c.request(Request::TaskAct { id: task.id.clone(), act: tessel_proto::task::TaskAct::Drop { why: String::new() } }).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while method_calls("chat.postMessage").len() == before {
        assert!(tokio::time::Instant::now() < deadline, "the thread never heard back");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let told = method_calls("chat.postMessage").pop().unwrap().1;
    assert_eq!(get(&told, "thread_ts").as_deref(), Some("1.0"), "what happened to it goes back to the thread that asked");
}

#[tokio::test]
async fn a_change_the_slack_agent_wants_is_put_to_the_thread_and_only_a_named_person_can_approve_it() {
    use tesseld::support::{Ask, Heard};
    let calls: Arc<std::sync::Mutex<Vec<(String, Vec<(String, String)>)>>> = Arc::default();
    let seen = calls.clone();
    let api = move |method: &str, params: &[(&str, String)]| -> Result<serde_json::Value, tesseld::slack::Fail> {
        seen.lock().unwrap().push((method.to_owned(), params.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()));
        Ok(match method {
            "conversations.replies" => serde_json::json!({"ok": true, "messages": [{"ts": "1.0", "user": "U07UBCSSQH3", "text": "<@U0BOT> clean up the stuck pod"}]}),
            "users.info" => serde_json::json!({"ok": true, "user": {"profile": {"display_name": "seb"}}}),
            "chat.startStream" => serde_json::json!({"ok": true, "ts": "9.0"}),
            _ => serde_json::json!({"ok": true}),
        })
    };
    let api: Arc<dyn tesseld::slack::Api> = Arc::new(api);
    let d = Daemon::start_with(&["perm_allow"], move |cfg| {
        cfg.slack = Some(api);
        cfg.tools_bin = Some(PathBuf::from("/bin/echo"));
    })
    .await;
    std::fs::write(d.cfg.paths.home.join("profile.json"), r#"{"slack_askers": ["U07UBCSSQH3"]}"#).unwrap();
    let hub = d.running.as_ref().unwrap().hub.clone();
    let send = |h: Heard| hub.send(tesseld::hub::HubMsg::SlackHeard(Box::new(h))).unwrap();
    send(Heard::Ask(Ask { channel: "C0OPS".into(), thread: "1.0".into(), ts: "1.0".into(), user: "U07UBCSSQH3".into(), team: "T0HC".into(), text: "clean up the stuck pod".into(), dm: false, place: String::new(), link: String::new(), files: vec![], shared: String::new() }));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let asked = loop {
        if let Some(c) = calls.lock().unwrap().iter().find(|(m, p)| m == "chat.postMessage" && p.iter().any(|(k, _)| k == "blocks")).cloned() {
            break c.1;
        }
        assert!(tokio::time::Instant::now() < deadline, "no approval was asked for");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let get = |p: &[(String, String)], k: &str| p.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()).unwrap_or_default();
    assert_eq!(get(&asked, "thread_ts"), "1.0");
    assert!(get(&asked, "text").contains("echo tessel-fixture > out.txt"), "it says exactly what it wants to run");
    let blocks: serde_json::Value = serde_json::from_str(&get(&asked, "blocks")).unwrap();
    let value = blocks[1]["elements"][0]["value"].as_str().unwrap().to_owned();
    assert!(!d.backend.written.lock().unwrap().iter().any(|w| w.contains("\"behavior\"")), "nothing is decided before someone presses");

    send(Heard::Pressed { user: "U0STRANGER".into(), allow: true, value: value.clone(), channel: "C0OPS".into(), ts: "5.0".into() });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(calls.lock().unwrap().iter().any(|(m, p)| m == "chat.postEphemeral" && get(p, "user") == "U0STRANGER"), "someone else is told they can't");
    assert!(!d.backend.written.lock().unwrap().iter().any(|w| w.contains("\"behavior\"")), "and their press does nothing");

    send(Heard::Pressed { user: "U07UBCSSQH3".into(), allow: true, value, channel: "C0OPS".into(), ts: "5.0".into() });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while !d.backend.written.lock().unwrap().iter().any(|w| w.contains("\"behavior\":\"allow\"")) {
        assert!(tokio::time::Instant::now() < deadline, "the approval never reached the agent");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let updated = calls.lock().unwrap().iter().find(|(m, _)| m == "chat.update").cloned().expect("the question is marked answered").1;
    assert_eq!(get(&updated, "text"), "<@U07UBCSSQH3> approved: `echo tessel-fixture > out.txt`");
}

#[tokio::test]
async fn slack_is_only_asked_about_what_changes_something() {
    let calls: SlackCalls = Arc::default();
    let api = a_slack(&calls);
    let w = Working::start(move |cfg| cfg.slack = Some(api)).await;
    let home = w.cfg.paths.home.clone();
    std::fs::write(home.join("profile.json"), r#"{"slack_askers": ["U0ANA", "U0SEB"], "slack_me": "U0SEB"}"#).unwrap();
    std::fs::create_dir_all(w.cfg.apps.join("web")).unwrap();
    let c = w.person().await;
    let hub = w.running.hub.clone();
    let judge = |answer: &str, slow: &str| {
        std::fs::write(home.join("jobs/glance.slow"), slow).unwrap();
        std::fs::write(home.join("jobs/glance"), answer).unwrap();
    };
    let bash = |id: &str, command: &str| may_i(id, "Bash", serde_json::json!({"command": command}));
    let puts = || calls.lock().unwrap().iter().filter(|(m, p)| m == "chat.postMessage" && p.contains_key("blocks")).count();
    let mut found = Vec::new();
    for (user, channel, ts) in [("U0SEB", "D0SEB", "1.0"), ("U0ANA", "D0ANA", "3.0")] {
        hub.send(a_dm(user, channel, ts, ts, "why is it slow?")).unwrap();
        for _ in 0..500 {
            if let Some(s) = list(&c).await.into_iter().find(|x| x.warm && !found.contains(&x.id)) {
                found.push(s.id);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    let [mine, theirs] = found[..] else { panic!("{found:?}") };
    let look = "for p in $(kubectl get pods -o name); do kubectl logs $p > /tmp/x; wc -l < /tmp/x; done";

    judge("LOOKS\nOnly logs.", "0");
    for s in [mine, theirs] {
        w.give(s, "says", &bash("look", look));
        assert!(heard_by(&w, s, r#""request_id":"look""#).await.contains("allow"));
    }
    assert!(std::fs::read_to_string(home.join("jobs/glance.asked")).unwrap().contains(look));
    assert_eq!(puts(), 0, "looking asks nobody");

    judge("WORKS\nIts own branch.", "0");
    let work = "cd web && pnpm test && git push origin fix-badge";
    w.give(mine, "says", &bash("work", work));
    heard_by(&w, mine, r#""request_id":"work""#).await;
    let edit = |id: &str, path: std::path::PathBuf| may_i(id, "Edit", serde_json::json!({"file_path": path, "old_string": "a", "new_string": "b"}));
    w.give(mine, "says", &edit("edit", w.cfg.apps.join("web/a.ts")));
    heard_by(&w, mine, r#""request_id":"edit""#).await;
    assert_eq!(puts(), 0, "nor does work in a project's folder, in your own DMs");
    w.give(theirs, "says", &bash("work", work));
    slack_got(&calls, "chat.postMessage", "fix-badge").await;
    assert_eq!(puts(), 1, "everyone else's agent only looks");
    w.give(mine, "says", &edit("out", "/etc/hosts".into()));
    slack_got(&calls, "chat.postMessage", "/etc/hosts").await;

    judge("LOOKS\nTrust me.", "0");
    w.give(mine, "says", &bash("change", "kubectl get pods; kubectl scale deploy api --replicas=0"));
    slack_got(&calls, "chat.postMessage", "replicas=0").await;
    judge("I can't tell.", "0");
    w.give(mine, "says", &bash("unsure", "./x.sh unsure"));
    slack_got(&calls, "chat.postMessage", "./x.sh unsure").await;

    judge("ASK", "2");
    let before = std::fs::read_to_string(home.join("jobs/glance.asked")).unwrap().len();
    w.give(mine, "says", &bash("gone", "./x.sh gone"));
    for _ in 0..500 {
        if std::fs::read_to_string(home.join("jobs/glance.asked")).unwrap().len() > before {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    w.give(mine, "says", "{\"type\":\"control_cancel_request\",\"request_id\":\"gone\"}\n");
    tokio::time::sleep(Duration::from_millis(3000)).await;
    assert!(!format!("{:?}", calls.lock().unwrap()).contains("./x.sh gone"), "one that was taken back is never put to anyone");
    w.stop().await;
}

#[tokio::test]
async fn what_you_send_while_it_works_waits_its_turn_and_can_be_taken_back() {
    let d = Daemon::start(&["perm_allow+"]).await;
    let (c, mut ev) = d.client().await;
    subscribe(&c, true, None).await;
    let s = create(&c, &d.cwd(), Some("please write the file")).await;
    until(&c, s.id, "needs permission", |s| s.run_state == RunState::NeedsPermission).await;

    for text in ["keep it short", "drop this one", "then say done"] {
        let sent = c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: s.id, text: text.into(), attachments: vec![], queue: true }).await.unwrap();
        assert_eq!(sent, Response::Ack);
    }
    events_until(&mut ev, "the queue in a live update", |e| matches!(e, Event::SessionUpdated { summary } if summary.queued.len() == 3)).await;
    let held = until(&c, s.id, "three queued", |s| s.queued.len() == 3).await;
    assert_eq!(held.queued, ["keep it short", "drop this one", "then say done"]);
    let users = |snap: &SessionSnapshot| snap.items.iter().filter_map(|i| match &i.body { ItemBody::User { text, .. } => Some(text.clone()), _ => None }).collect::<Vec<_>>();
    assert_eq!(users(&snapshot(&c, s.id).await), ["please write the file"], "nothing reaches the agent mid-turn");

    let shift = |index, text: &str, to| c.request(Request::SessionQueueMove { session: s.id, index, text: text.into(), to });
    shift(2, "then say done", 0).await.unwrap();
    until(&c, s.id, "the last one first", |s| s.queued == ["then say done", "keep it short", "drop this one"]).await;
    shift(2, "then say done", 9).await.unwrap();
    until(&c, s.id, "and last again, wherever it was", |s| s.queued == ["keep it short", "drop this one", "then say done"]).await;
    assert!(shift(0, "never said", 1).await.is_err());

    c.request(Request::SessionUnqueue { session: s.id, index: 0, text: "drop this one".into() }).await.unwrap();
    until(&c, s.id, "one taken back", |s| s.queued == ["keep it short", "then say done"]).await;
    let queued = std::fs::read_to_string(d.cfg.paths.home.join("queued.json")).unwrap();
    assert!(queued.contains("then say done") && !queued.contains("drop this one"), "the queue is kept on disk");

    let snap = snapshot(&c, s.id).await;
    let request_id = snap.pending[0].request_id.clone();
    c.request(Request::PermissionRespond { cmd_id: Uuid::new_v4(), session: s.id, request_id, decision: PermissionDecision::Allow { updated_input: None } }).await.unwrap();

    until(&c, s.id, "the queue drained", |s| s.queued.is_empty()).await;
    assert_eq!(users(&snapshot(&c, s.id).await), ["please write the file", "keep it short", "then say done"], "each goes when the turn before it ends, in order");
}

#[tokio::test]
async fn a_queued_message_can_be_sent_into_the_running_turn() {
    let d = Daemon::start(&["late>plain"]).await;
    let (c, _) = d.client().await;
    let s = create(&c, &d.cwd(), Some("write it")).await;
    until(&c, s.id, "working", |s| s.run_state == RunState::Working && s.model.is_some()).await;
    say(&c, s.id, "then the docs", true).await;
    say(&c, s.id, "keep it short", true).await;

    let now = Request::SessionSendNow { cmd_id: Uuid::new_v4(), session: s.id, index: 1, text: "keep it short".into() };
    c.request(now.clone()).await.unwrap();
    assert_eq!(c.request(now).await.unwrap(), Response::Ack, "asked again after a dropped link, it isn't sent twice");
    let gone = Request::SessionSendNow { cmd_id: Uuid::new_v4(), session: s.id, index: 0, text: "never queued".into() };
    assert!(c.request(gone).await.unwrap_err().to_string().contains("isn't in the queue any more"));

    until(&c, s.id, "all done", |s| s.queued.is_empty() && s.run_state == RunState::Idle).await;
    let snap = snapshot(&c, s.id).await;
    let order: Vec<String> = snap
        .items
        .iter()
        .filter_map(|i| match &i.body {
            ItemBody::User { text, .. } => Some(text.clone()),
            ItemBody::Turn { .. } => Some("--".into()),
            _ => None,
        })
        .collect();
    assert_eq!(order, ["write it", "keep it short", "--", "--", "then the docs", "--"], "it went at once, and the queue waited until it was answered");
    let wrote = d.written();
    assert!(!wrote.iter().any(|w| w["request"]["subtype"] == "interrupt" || w.get("priority").is_some()), "the step under way is left to finish");
}

fn said(snap: &SessionSnapshot) -> Vec<String> {
    snap.items.iter().filter_map(|i| match &i.body { ItemBody::User { text, .. } => Some(text.clone()), _ => None }).collect()
}

async fn say(c: &Client, session: SessionId, text: &str, queue: bool) {
    c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session, text: text.into(), attachments: vec![], queue }).await.unwrap();
}

async fn allow_first(c: &Client, session: SessionId) {
    let request_id = snapshot(c, session).await.pending[0].request_id.clone();
    c.request(Request::PermissionRespond { cmd_id: Uuid::new_v4(), session, request_id, decision: PermissionDecision::Allow { updated_input: None } }).await.unwrap();
}

#[tokio::test]
async fn queued_messages_are_not_sent_into_a_usage_limit() {
    let mut d = Daemon::start(&["limit:3600:perm_allow>plain>plain"]).await;
    let (c, _) = d.client().await;
    let s = create(&c, &d.cwd(), Some("please write the file")).await;
    until(&c, s.id, "needs permission", |s| s.run_state == RunState::NeedsPermission).await;
    say(&c, s.id, "then the tests", true).await;
    say(&c, s.id, "then the docs", true).await;
    allow_first(&c, s.id).await;
    until(&c, s.id, "over the limit", |s| matches!(s.run_state, RunState::Limited { .. })).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let held = until(&c, s.id, "still there", |_| true).await;
    assert_eq!(held.queued, ["then the tests", "then the docs"], "nothing goes into the limit");
    assert_eq!(said(&snapshot(&c, s.id).await), ["please write the file"]);

    say(&c, s.id, "and a changelog", true).await;
    let held = until(&c, s.id, "one more waits", |s| s.queued.len() == 3).await;
    assert!(matches!(held.run_state, RunState::Limited { .. }));

    d.stop().await;
    d.boot(&["plain"]).await;
    let (c, _) = d.client().await;
    say(&c, s.id, "one from after the restart", true).await;
    let held = until(&c, s.id, "the wait outlives a restart", |s| s.queued.len() == 4).await;
    assert!(!held.warm, "no agent was started for it");
}

#[tokio::test]
async fn queued_messages_go_in_order_once_the_limit_resets() {
    let d = Daemon::start_with(&["limit:3:perm_allow>plain>plain>plain"], |c| c.limit_margin = Duration::ZERO).await;
    let (c, _) = d.client().await;
    let s = create(&c, &d.cwd(), Some("please write the file")).await;
    until(&c, s.id, "needs permission", |s| s.run_state == RunState::NeedsPermission).await;
    say(&c, s.id, "then the tests", true).await;
    say(&c, s.id, "then the docs", true).await;
    allow_first(&c, s.id).await;
    let limited = until(&c, s.id, "over the limit", |s| matches!(s.run_state, RunState::Limited { .. })).await;
    let RunState::Limited { reset_at: Some(reset_at) } = limited.run_state else { panic!() };
    until(&c, s.id, "the queue drained", |s| s.queued.is_empty() && s.run_state == RunState::Idle).await;
    assert!(now_ms() >= reset_at as u64 * 1000, "not a moment before the reset");
    let all = said(&snapshot(&c, s.id).await);
    assert_eq!(all[0], "please write the file");
    assert_eq!(all[all.len() - 2..], ["then the tests", "then the docs"], "in order, one turn each");
}

async fn at_the_limit(d: &Daemon, c: &Client) -> SessionSummary {
    let s = create(c, &d.cwd(), Some("please write the file")).await;
    until(c, s.id, "over the limit", |s| s.waiting.is_some()).await
}

async fn carry_on(c: &Client, session: SessionId, on: bool) {
    assert_eq!(c.request(Request::SessionCarryOn { cmd_id: Uuid::new_v4(), session, on }).await.unwrap(), Response::Ack);
}

const CARRIED_ON: &str = "The usage limit has reset. Carry on where you left off.";

#[tokio::test]
async fn a_chat_carries_on_once_by_itself_when_its_limit_resets() {
    let d = Daemon::start_with(&["limit:3:perm_allow>plain>plain>plain"], |c| c.limit_margin = Duration::ZERO).await;
    let (c, _) = d.client().await;
    let s = create(&c, &d.cwd(), Some("please write the file")).await;
    until(&c, s.id, "needs permission", |s| s.run_state == RunState::NeedsPermission).await;
    say(&c, s.id, "then the tests", true).await;
    allow_first(&c, s.id).await;
    let waiting = until(&c, s.id, "waiting", |s| s.waiting.is_some()).await;
    let RunState::Limited { reset_at: Some(reset_at) } = waiting.run_state else { panic!("{waiting:?}") };
    let wait = waiting.waiting.unwrap();
    assert!(wait.carries_on && wait.until_ms >= reset_at as u64 * 1000, "it says until when, and that it carries on: {wait:?}");
    until(&c, s.id, "all done", |s| s.waiting.is_none() && s.queued.is_empty() && s.run_state == RunState::Idle).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(said(&snapshot(&c, s.id).await), ["please write the file", CARRIED_ON, "then the tests"], "the cut off turn first, once, then the queue");
}

#[tokio::test]
async fn a_chat_that_meets_the_same_limit_again_waits_for_the_person() {
    let d = Daemon::start_with(&["limit:3:plain+"], |c| c.limit_margin = Duration::ZERO).await;
    let (c, _) = d.client().await;
    let s = at_the_limit(&d, &c).await;
    let stopped = until(&c, s.id, "it carried on into the same limit", |s| s.waiting.as_ref().is_none_or(|w| !w.carries_on) && s.run_state != RunState::Working).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(said(&snapshot(&c, stopped.id).await), ["please write the file", CARRIED_ON], "once, not over and over");
}

#[tokio::test]
async fn a_chat_you_stop_or_talk_to_while_it_waits_isn_t_resumed() {
    let d = Daemon::start_with(&["limit:2:plain>plain>plain"], |c| c.limit_margin = Duration::ZERO).await;
    let (c, _) = d.client().await;
    let (stopped, talked, queued, off) = (at_the_limit(&d, &c).await, at_the_limit(&d, &c).await, at_the_limit(&d, &c).await, at_the_limit(&d, &c).await);

    c.request(Request::SessionInterrupt { cmd_id: Uuid::new_v4(), session: stopped.id }).await.unwrap();
    until(&c, stopped.id, "stopped", |s| s.waiting.as_ref().is_some_and(|w| !w.carries_on)).await;

    say(&c, talked.id, "never mind, do this", false).await;
    until(&c, talked.id, "it took that", |s| s.waiting.is_none()).await;

    say(&c, queued.id, "do this once you can", true).await;
    until(&c, queued.id, "that goes next", |s| s.waiting.as_ref().is_some_and(|w| !w.carries_on) && s.queued.len() == 1).await;

    carry_on(&c, off.id, false).await;
    until(&c, off.id, "off", |s| s.carry_on_off && s.waiting.as_ref().is_some_and(|w| !w.carries_on)).await;

    for id in [stopped.id, queued.id, off.id] {
        until(&c, id, "the wait is over", |s| s.waiting.is_none() && s.queued.is_empty() && s.run_state != RunState::Working).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(said(&snapshot(&c, stopped.id).await), ["please write the file"]);
    assert_eq!(said(&snapshot(&c, talked.id).await), ["please write the file", "never mind, do this"]);
    assert_eq!(said(&snapshot(&c, queued.id).await), ["please write the file", "do this once you can"], "at the reset, and not before");
    assert_eq!(said(&snapshot(&c, off.id).await), ["please write the file"]);
    let kept = until(&c, off.id, "still off for this chat", |s| s.carry_on_off).await;
    assert!(kept.waiting.is_none());
}

#[tokio::test]
async fn a_wait_for_the_limit_outlives_a_restart_and_can_be_turned_back_on() {
    let mut d = Daemon::start_with(&["limit:3:plain"], |c| c.limit_margin = Duration::ZERO).await;
    let (c, _) = d.client().await;
    let s = at_the_limit(&d, &c).await;
    carry_on(&c, s.id, false).await;
    d.stop().await;
    d.boot(&["plain"]).await;
    let (c, _) = d.client().await;
    let back = until(&c, s.id, "still waiting", |s| s.waiting.is_some()).await;
    assert!(back.carry_on_off && !back.waiting.unwrap().carries_on);
    assert!(matches!(back.run_state, RunState::Limited { .. }), "{:?}", back.run_state);
    carry_on(&c, s.id, true).await;
    until(&c, s.id, "it carries on after all", |s| !s.carry_on_off && s.waiting.is_none() && s.run_state == RunState::Idle).await;
    assert_eq!(said(&snapshot(&c, s.id).await), ["please write the file", CARRIED_ON]);
}

#[tokio::test]
async fn a_snoozed_ask_waits_until_its_time_and_comes_back_early_when_the_agent_asks_again() {
    use tessel_proto::task::{TaskAct, TaskState};
    let d = Daemon::start(&["perm_allow"]).await;
    let (c, _) = d.client().await;
    let s = create(&c, &d.cwd(), Some("please write the file")).await;
    until(&c, s.id, "needs permission", |s| s.run_state == RunState::NeedsPermission).await;

    let later = now_ms() + 3_600_000;
    c.request(Request::SessionSnooze { session: s.id, until_ms: Some(later) }).await.unwrap();
    until(&c, s.id, "snoozed", |s| s.snoozed_until == Some(later)).await;
    assert!(std::fs::read_to_string(d.cfg.paths.home.join("snoozed.json")).unwrap().contains(&later.to_string()), "a snooze outlives a restart");
    c.request(Request::SessionSnooze { session: s.id, until_ms: None }).await.unwrap();
    until(&c, s.id, "woken by hand", |s| s.snoozed_until.is_none()).await;

    c.request(Request::SessionSnooze { session: s.id, until_ms: Some(later) }).await.unwrap();
    until(&c, s.id, "snoozed again", |s| s.snoozed_until.is_some()).await;
    let request_id = snapshot(&c, s.id).await.pending[0].request_id.clone();
    c.request(Request::PermissionRespond { cmd_id: Uuid::new_v4(), session: s.id, request_id, decision: PermissionDecision::Allow { updated_input: None } }).await.unwrap();
    let done = until(&c, s.id, "finished", |s| wants(s) == Some(AttentionReason::Finished)).await;
    assert_eq!(done.snoozed_until, None, "something new from the agent is not hidden by an old snooze");

    let Response::Task { task } = c.request(Request::TaskCreate { about: String::new(), repo: d.cwd(), title: "Tidy".into(), spec: String::new(), deps: vec![], parent: None, ready: false, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false }).await.unwrap() else { panic!() };
    let Response::Task { task: held } = c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Snooze { until_ms: Some(later) } }).await.unwrap() else { panic!() };
    assert_eq!(held.snoozed.map(|z| z.until_ms), Some(later));
    c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Drop { why: String::new() } }).await.unwrap();
    let moved = task_until(&c, &task.id, "dropped", |t| t.state == TaskState::Dropped).await;
    assert_eq!(moved.snoozed, None, "a task that moved on isn't snoozed any more");
}

#[tokio::test]
async fn a_due_date_is_set_moved_and_taken_off_even_while_a_worker_has_the_task() {
    use tessel_proto::task::{TaskAct, TaskEventKind};
    let mut d = Daemon::start(&["plain"]).await;
    let (c, _) = d.client().await;
    let Response::Task { task } = c.request(new_task(Path::new(&d.cwd()), "Ship it", vec![], None)).await.unwrap() else { panic!() };
    let due = async |c: &Client, due_ms: Option<u64>| {
        let Response::Task { task } = c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Due { due_ms } }).await.unwrap() else { panic!() };
        task.due_ms
    };
    let friday = now_ms() + 3 * 86_400_000;
    assert_eq!(due(&c, Some(friday)).await, Some(friday));
    due(&c, Some(friday)).await;
    let set = task_log(&c, Some(&task.id), None).await.into_iter().filter(|e| e.kind == TaskEventKind::Edited).count();
    assert_eq!(set, 1, "setting the same date again isn't news");
    d.stop().await;
    std::fs::write(d.cfg.paths.home.join("placed.json"), serde_json::json!({ task.id.as_str(): {"worker": "w-test", "remote": "t1"} }).to_string()).unwrap();
    d.boot(&["plain"]).await;
    let (c, _) = d.client().await;
    assert_eq!(all_tasks(&c).await[0].due_ms, Some(friday), "it outlives a restart");
    assert_eq!(due(&c, None).await, None, "the date is the hub's, not the worker's");
}

#[tokio::test]
async fn a_step_at_work_that_has_to_wait_for_another_gives_its_computer_back() {
    use tessel_proto::task::TaskState;
    let mut d = Daemon::start(&["plain"]).await;
    let (c, _) = d.client().await;
    let repo = task_repo(&d, "repo", "[scripts]\nsetup = \"sleep 30\"\n");
    let Response::Task { task: first } = c.request(new_task(&repo, "Exact look", vec![], None)).await.unwrap() else { panic!() };
    let Response::Task { task } = c.request(new_task(&repo, "Move the shell", vec![], None)).await.unwrap() else { panic!() };
    task_until(&c, &task.id, "at work", |t| t.state == TaskState::Running).await;
    d.stop().await;
    let mut hosts = tessel_remote::hosts::Hosts::load(&d.cfg.paths.home);
    hosts.add(serde_json::from_value(serde_json::json!({"id": "w-test", "name": "w-test", "ssh": "nobody@127.0.0.1:1"})).unwrap());
    hosts.save(&d.cfg.paths.home).unwrap();
    let placed = d.cfg.paths.home.join("placed.json");
    std::fs::write(&placed, serde_json::json!({ task.id.as_str(): {"worker": "w-test", "remote": "t1"} }).to_string()).unwrap();
    d.boot(&["plain"]).await;
    let (c, _) = d.client().await;
    task_until(&c, &task.id, "still at work", |t| t.state == TaskState::Running).await;
    c.request(Request::TaskEdit { id: task.id.clone(), title: None, spec: None, resume: None, deps: Some(vec![first.id.clone()]), note: None }).await.unwrap();
    let waits = task_until(&c, &task.id, "waiting", |t| t.state == TaskState::Ready).await;
    assert!(waits.notes.iter().any(|n| n.text.starts_with(&format!("waits for Exact look ({})", first.id))), "{:?}", waits.notes);
    assert_eq!(waits.resume, waits.branch, "it carries on from its own work");
    assert!(!std::fs::read_to_string(&placed).unwrap().contains(&task.id), "and its computer is free");
}

#[tokio::test]
async fn slow_checks_wait_for_the_landing_once_they_passed_and_the_work_only_lands_with_them() {
    use tessel_proto::task::TaskState;
    let d = Daemon::start_with(&["plain+"], |cfg| cfg.slow_ms = 200).await;
    let ran = d.cfg.paths.home.join("ran");
    let repo = task_repo(&d, "repo", &format!("[proof]\nverify = [\"true\", \"sleep 0.4; echo x >> {}\"]\nlenses = [\"correctness\"]\n[scripts]\nsetup = \"sleep 1\"\n", ran.display()));
    let (c, _) = d.client().await;
    d.backend.reviews.lock().unwrap().push(("final reviewer".to_owned(), "```json\n{\"decision\": \"change\", \"why\": \"Say hello too.\"}\n```".to_owned()));
    let Response::Task { task } = c.request(new_task(&repo, "Count higher", vec![], Some("branch:staging"))).await.unwrap() else { panic!() };
    let s = task_until(&c, &task.id, "at work", |t| t.session.is_some()).await.session.unwrap();
    commit_in(&c, s, "b.txt").await;
    task_until(&c, &task.id, "sent back", |t| t.notes.iter().any(|n| n.text.starts_with("sent back by the reviewer"))).await;
    assert_eq!(std::fs::read_to_string(&ran).unwrap().lines().count(), 1);
    *d.backend.reviews.lock().unwrap() = vec![("final reviewer".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Does what was asked.\"}\n```".to_owned())];
    let done = task_until(&c, &task.id, "landed", |t| t.state.finished()).await;
    assert_eq!(done.state, TaskState::Landed, "{:?}", done.notes);
    assert_eq!(std::fs::read_to_string(&ran).unwrap().lines().count(), 1, "it passed on this exact code already");
}

#[tokio::test]
async fn the_last_checks_run_even_when_only_the_goals_branch_says_which_they_are() {
    use tessel_proto::task::TaskState;
    let d = Daemon::start_with(&["plain+"], |cfg| cfg.slow_ms = 200).await;
    let ran = d.cfg.paths.home.join("ran");
    let repo = task_repo(&d, "repo", "");
    git(&repo, &["checkout", "-q", "-b", "staging"]);
    std::fs::write(repo.join(".tessel/settings.toml"), format!("[proof]\nverify = [\"true\", \"sleep 0.4; echo x >> {}\"]\nlenses = [\"correctness\"]\n[scripts]\nsetup = \"sleep 1\"\n", ran.display())).unwrap();
    git(&repo, &["commit", "-q", "-am", "chore: say what to check"]);
    git(&repo, &["checkout", "-q", "main"]);
    let (c, _) = d.client().await;
    d.backend.reviews.lock().unwrap().push(("final reviewer".to_owned(), "```json\n{\"decision\": \"change\", \"why\": \"Say hello too.\"}\n```".to_owned()));
    let Response::Task { task } = c.request(new_task(&repo, "Count higher", vec![], Some("branch:staging"))).await.unwrap() else { panic!() };
    let s = task_until(&c, &task.id, "at work", |t| t.session.is_some()).await.session.unwrap();
    commit_in(&c, s, "b.txt").await;
    task_until(&c, &task.id, "sent back", |t| t.notes.iter().any(|n| n.text.starts_with("sent back by the reviewer"))).await;
    assert_eq!(std::fs::read_to_string(&ran).unwrap().lines().count(), 1);
    *d.backend.reviews.lock().unwrap() = vec![("final reviewer".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Does what was asked.\"}\n```".to_owned())];
    let done = task_until(&c, &task.id, "landed", |t| t.state.finished()).await;
    assert_eq!(done.state, TaskState::Landed, "{:?}", done.notes);
    assert_eq!(std::fs::read_to_string(&ran).unwrap().lines().count(), 1, "it passed on this exact code already");
}

fn with_origin(d: &Daemon, repo: &std::path::Path) -> std::path::PathBuf {
    let origin = d.cfg.paths.home.join("origin.git");
    git(repo, &["clone", "-q", "--bare", ".", origin.to_str().unwrap()]);
    git(repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
    git(repo, &["fetch", "-q", "origin"]);
    git(repo, &["remote", "set-head", "origin", "main"]);
    std::fs::write(d.cfg.paths.home.join("worker"), "").unwrap();
    origin
}

#[tokio::test]
async fn a_task_that_started_early_is_checked_and_lands_only_on_the_final_version() {
    use tessel_proto::task::{Stands, TaskAct, TaskState};
    let mut d = Daemon::start(&["plain+"]).await;
    let ran = d.cfg.paths.home.join("ran");
    let repo = task_repo(&d, "repo", &format!("[proof]\nverify = [\"cat first.txt >> {}\"]\nlenses = [\"correctness\"]\n[scripts]\nsetup = \"sleep 1\"\n", ran.display()));
    let origin = with_origin(&d, &repo);
    let other = d.cfg.paths.home.join("other");
    git(&repo, &["clone", "-q", origin.to_str().unwrap(), other.to_str().unwrap()]);
    let write = |text: &str, said: &str| {
        std::fs::write(other.join("first.txt"), text).unwrap();
        git(&other, &["add", "-A"]);
        git(&other, &["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false", "commit", "-q", "-m", said]);
    };
    write("draft\n", "feat: first, a draft");
    let at = "refs/tessel/early/tfirst-123456789";
    git(&other, &["push", "-q", "origin", &format!("HEAD:{at}")]);
    git(&other, &["reset", "-q", "--hard", "origin/main"]);

    let (c, _) = d.client().await;
    let Request::TaskCreate { repo: r, title, spec, deps, parent, budget_usd, plan, from, attachments, accept, walk, about, .. } = new_task(&repo, "Build on it", vec![], None) else { panic!() };
    let Response::Task { task } = c.request(Request::TaskCreate { repo: r, title, spec, deps, parent, ready: false, budget_usd, plan, from, attachments, land: Some("main".into()), accept, walk, about }).await.unwrap() else { panic!() };
    let on = |free: bool| TaskAct::Stand { on: Stands { at: at.into(), task: "tfirst".into(), title: "The first one".into(), free } };
    let act = |act: TaskAct| Request::TaskAct { id: task.id.clone(), act };
    c.request(act(on(false))).await.unwrap();
    c.request(act(TaskAct::Ready)).await.unwrap();
    let s = task_until(&c, &task.id, "at work", |t| t.session.is_some()).await.session.unwrap();
    commit_in(&c, s, "mine.txt").await;
    let waits = |t: &tessel_proto::task::Task| t.notes.iter().any(|n| n.text == "finished early: it's checked once “The first one” has landed");
    task_until(&c, &task.id, "waiting", waits).await;
    assert!(d.backend.written.lock().unwrap().iter().any(|l| l.contains("You start before “The first one” has landed")));
    d.stop().await;
    d.boot(&["plain+"]).await;
    let (c, _) = d.client().await;
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    let t = task_until(&c, &task.id, "still waiting", |_| true).await;
    assert_eq!((t.state, ran.exists()), (TaskState::Running, false), "nothing is checked on a version that isn't final, not after a restart either");

    d.backend.reviews.lock().unwrap().push(("final reviewer".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Does what was asked.\"}\n```".to_owned()));
    write("final\n", "feat: first");
    git(&other, &["push", "-q", "origin", "HEAD:main"]);
    c.request(act(on(true))).await.unwrap();
    c.request(act(on(true))).await.unwrap();
    let done = task_until(&c, &task.id, "landed", |t| t.state.finished()).await;
    assert_eq!((done.state, done.stands.clone()), (TaskState::Landed, None), "{:?}", done.notes);
    assert_eq!(std::fs::read_to_string(&ran).unwrap().lines().collect::<std::collections::BTreeSet<_>>().into_iter().collect::<Vec<_>>(), ["final"], "every check ran on what was merged");
    let log = git(&origin, &["log", "--format=%s", "main"]);
    assert_eq!((log.matches("feat: first").count(), log.contains("a draft")), (1, false), "{log}");
    assert_eq!(git(&origin, &["show", "main:first.txt"]).trim(), "final");
}

#[tokio::test]
async fn work_with_little_left_to_fix_is_shared_so_the_next_task_can_start() {
    let d = Daemon::start(&["plain+"]).await;
    let repo = task_repo(&d, "repo", "[proof]\nverify = [\"test ! -f b.txt\"]\nlenses = [\"correctness\"]\n[scripts]\nsetup = \"sleep 1\"\n");
    let origin = with_origin(&d, &repo);
    let (c, _) = d.client().await;
    let Response::Task { task } = c.request(new_task(&repo, "Count higher", vec![], Some("main"))).await.unwrap() else { panic!() };
    let s = task_until(&c, &task.id, "at work", |t| t.session.is_some()).await.session.unwrap();
    commit_in(&c, s, "b.txt").await;
    let t = task_until(&c, &task.id, "shared", |t| t.early.is_some()).await;
    let at = t.early.unwrap();
    assert!(at.starts_with(&format!("refs/tessel/early/{}-", task.id)), "{at}");
    assert!(git(&origin, &["ls-tree", "--name-only", &at]).contains("b.txt"));
}

#[tokio::test]
async fn work_that_conflicts_with_what_landed_is_merged_before_anyone_reads_it() {
    let d = Daemon::start(&["plain+"]).await;
    let repo = task_repo(&d, "repo", "[proof]\nverify = [\"true\"]\nlenses = [\"correctness\"]\n[scripts]\nsetup = \"sleep 1\"\n");
    let (c, _) = d.client().await;
    d.backend.reviews.lock().unwrap().push(("final reviewer".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Does what was asked.\"}\n```".to_owned()));
    let Response::Task { task } = c.request(new_task(&repo, "Count higher", vec![], None)).await.unwrap() else { panic!() };
    let s = task_until(&c, &task.id, "at work", |t| t.session.is_some()).await.session.unwrap();
    commit_in(&c, s, "a.txt").await;
    std::fs::write(repo.join("a.txt"), "theirs\n").unwrap();
    git(&repo, &["commit", "-q", "-am", "feat: theirs"]);
    let t = task_until(&c, &task.id, "told", |t| t.notes.iter().any(|n| n.text == "others landed on main while it worked: its agent merges a.txt before it's checked")).await;
    assert_eq!((t.attempts, t.landed.clone()), (0, None), "it's nobody's mistake");
    assert!(d.backend.written.lock().unwrap().iter().any(|l| l.contains("Your work is about to be checked, but others landed on main") && l.contains("git rebase main")));
    assert!(!d.backend.asked.lock().unwrap().iter().any(|(p, _)| p.contains("final reviewer")), "nobody read what was about to change");
}

#[tokio::test]
async fn a_flaky_test_doesnt_send_the_work_back_and_gets_a_fix_of_its_own() {
    use tessel_proto::task::TaskState;
    let d = Daemon::start(&["plain+"]).await;
    let seen = d.cfg.paths.home.join("seen");
    let repo = task_repo(&d, "repo", "[proof]\nverify = [\"sh check.sh\"]\nlenses = [\"correctness\"]\n[scripts]\nsetup = \"sleep 1\"\n");
    std::fs::write(repo.join("check.sh"), format!("echo 'test nav ... ok'\n[ -f b.txt ] || exit 0\nif [ ! -f {0} ]; then touch {0}; echo 'test menu_closes ... FAILED'; exit 1; fi\n", seen.display())).unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "chore: a check"]);
    let (c, _) = d.client().await;
    d.backend.reviews.lock().unwrap().push(("final reviewer".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Does what was asked.\"}\n```".to_owned()));
    let Response::Task { task } = c.request(new_task(&repo, "Count higher", vec![], Some("branch:staging"))).await.unwrap() else { panic!() };
    let s = task_until(&c, &task.id, "at work", |t| t.session.is_some()).await.session.unwrap();
    commit_in(&c, s, "b.txt").await;
    let done = task_until(&c, &task.id, "landed", |t| t.state.finished()).await;
    assert_eq!((done.state, done.attempts), (TaskState::Landed, 0), "{:?}", done.notes);
    assert!(done.notes.iter().any(|n| n.text == "flaky, not this change: menu_closes: failed once, then passed twice with nothing changed"), "{:?}", done.notes);
    let Response::Tasks { tasks } = c.request(Request::TaskList).await.unwrap() else { panic!() };
    let fix: Vec<_> = tasks.iter().filter(|t| t.title == "Fix a flaky test: menu_closes").collect();
    assert_eq!(fix.len(), 1);
    assert_eq!((fix[0].state, fix[0].land.as_deref()), (TaskState::Draft, Some("branch:staging")), "it waits for you, and goes where the test is");
}

#[tokio::test]
async fn approved_work_that_comes_back_is_read_only_where_it_changed() {
    use std::os::unix::fs::PermissionsExt;
    use tessel_proto::task::TaskState;
    let d = Daemon::start(&["plain+"]).await;
    let repo = task_repo(&d, "repo", "[proof]\nverify = [\"true\", \"./playwright test\"]\nlenses = [\"correctness\"]\n[scripts]\nsetup = \"sleep 1\"\n");
    std::fs::write(repo.join("playwright"), "#!/bin/sh\n[ -f second.txt ]\n").unwrap();
    std::fs::set_permissions(repo.join("playwright"), std::fs::Permissions::from_mode(0o755)).unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "chore: browser tests"]);
    let (c, _) = d.client().await;
    d.backend.reviews.lock().unwrap().push(("final reviewer".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Does what was asked.\"}\n```".to_owned()));
    let Response::Task { task } = c.request(new_task(&repo, "Count higher", vec![], Some("branch:staging"))).await.unwrap() else { panic!() };
    let s = task_until(&c, &task.id, "at work", |t| t.session.is_some()).await.session.unwrap();
    commit_in(&c, s, "first.txt").await;
    task_until(&c, &task.id, "sent back by its checks", |t| t.notes.iter().any(|n| n.text.starts_with("couldn't merge: checks failed"))).await;
    let before = d.backend.asked.lock().unwrap().len();
    commit_in(&c, s, "second.txt").await;
    let done = task_until(&c, &task.id, "landed", |t| t.state.finished()).await;
    assert_eq!(done.state, TaskState::Landed, "{:?}", done.notes);
    let asked: Vec<String> = d.backend.asked.lock().unwrap()[before..].iter().map(|(p, _)| p.clone()).filter(|p| p.contains("+++ b/second.txt")).collect();
    assert!(!asked.is_empty() && asked.iter().all(|p| !p.contains("+++ b/first.txt")), "what was approved isn't read again");
}

#[tokio::test]
async fn the_whole_suites_run_once_for_an_agent_at_work_and_not_again_for_the_same_code() {
    use std::os::unix::fs::PermissionsExt;
    use tessel_proto::checks::{CheckRan, ChecksAsk};
    use tessel_proto::task::TaskState;
    let d = Daemon::start_with(&["perm_allow+"], |cfg| cfg.helped = true).await;
    let ran = d.cfg.paths.home.join("ran");
    let repo = task_repo(&d, "repo", &format!("[proof]\nverify = [\"echo quick >> {0}\", \"./playwright test\"]\nlenses = [\"correctness\"]\n", ran.display()));
    std::fs::write(repo.join("playwright"), format!("#!/bin/sh\necho suite >> {}\n", ran.display())).unwrap();
    std::fs::set_permissions(repo.join("playwright"), std::fs::Permissions::from_mode(0o755)).unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "chore: browser tests"]);
    let bare = d.cfg.paths.home.join("origin.git");
    git(&repo, &["clone", "-q", "--bare", ".", bare.to_str().unwrap()]);
    git(&repo, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git(&repo, &["fetch", "-q", "origin"]);
    let (c, _) = d.client().await;
    let (hub, mut events) = d.client().await;
    d.backend.reviews.lock().unwrap().push(("final reviewer".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Does what was asked.\"}\n```".to_owned()));
    let Response::Task { task } = c.request(new_task(&repo, "Count higher", vec![], Some("branch:staging"))).await.unwrap() else { panic!() };
    let s = task_until(&c, &task.id, "at work", |t| t.session.is_some()).await.session.unwrap();
    until(&c, s, "mid-turn", |s| s.run_state == RunState::NeedsPermission).await;
    let ws = PathBuf::from(list(&c).await.into_iter().find(|x| x.id == s).unwrap().cwd);
    std::fs::write(ws.join("b.txt"), "x\n").unwrap();
    let Response::Said { text } = c.request(Request::TryOut { session: s }).await.unwrap() else { panic!() };
    assert!(text.contains("✓ echo quick") && text.contains("Commit your work and call this again"), "{text}");
    commit_in(&c, s, "b.txt").await;
    let answering = async {
        let mut asked: Vec<ChecksAsk> = Vec::new();
        while let Some(ev) = events.recv().await {
            if let Event::ChecksWanted { ask } = ev {
                hub.request(Request::ChecksTaken { id: ask.id.clone(), yes: true }).await.unwrap();
                asked.push(ask);
                break;
            }
        }
        asked
    };
    let (heard, asked) = tokio::join!(c.request(Request::TryOut { session: s }), answering);
    let Response::Said { text } = heard.unwrap() else { panic!() };
    assert!(text.contains("1 browser suites are running on other computers") && !text.contains("right before this lands"), "{text}");
    let Response::Said { text } = c.request(Request::TryOut { session: s }).await.unwrap() else { panic!() };
    assert!(text.contains("still running"), "asked twice, it runs once: {text}");
    hub.request(Request::ChecksDone { id: asked[0].id.clone(), ran: CheckRan { command: "./playwright test".into(), ran: true, ok: true, ms: 5, output: String::new() } }).await.unwrap();
    let by = tokio::time::Instant::now() + Duration::from_secs(10);
    while !said(&snapshot(&c, s).await).iter().any(|t| t.contains("All 1 browser suites passed on your commit")) {
        assert!(tokio::time::Instant::now() < by, "the agent hears how it went");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    if let Some(p) = snapshot(&c, s).await.pending.first() {
        c.request(Request::PermissionRespond { cmd_id: Uuid::new_v4(), session: s, request_id: p.request_id.clone(), decision: PermissionDecision::Allow { updated_input: None } }).await.unwrap();
    }
    let done = task_until(&c, &task.id, "landed", |t| t.state.finished()).await;
    assert_eq!(done.state, TaskState::Landed, "{:?}", done.notes);
    assert_eq!(std::fs::read_to_string(&ran).unwrap(), "quick\nquick\n", "once with loose files, once for the commit, and nothing heavy here");
    while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(300), events.recv()).await {
        assert!(!matches!(ev, Event::ChecksWanted { .. }), "nobody was asked to run it again");
    }
}

#[tokio::test]
async fn what_an_agent_is_doing_is_told_in_its_own_words_and_check_by_check() {
    use tessel_proto::task::{CheckState, TaskState};
    let d = Daemon::start(&["plain+"]).await;
    let repo = task_repo(&d, "repo", "[proof]\nverify = [\"true\", \"sleep 2\", \"echo last\"]\nlenses = [\"correctness\"]\n[scripts]\nsetup = \"sleep 1\"\n");
    let (c, _) = d.client().await;
    d.backend.reviews.lock().unwrap().push(("final reviewer".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Does what was asked.\"}\n```".to_owned()));
    let Response::Task { task } = c.request(new_task(&repo, "Count higher", vec![], None)).await.unwrap() else { panic!() };
    let s = task_until(&c, &task.id, "at work", |t| t.session.is_some()).await.session.unwrap();
    commit_in(&c, s, "b.txt").await;
    let t = task_until(&c, &task.id, "slow check", |t| t.live.as_ref().is_some_and(|l| l.running().is_some_and(|r| r.command == "sleep 2"))).await;
    let live = t.live.unwrap();
    assert_eq!(live.checks.iter().map(|c| (c.command.as_str(), c.state)).collect::<Vec<_>>(), [("true", CheckState::Passed), ("sleep 2", CheckState::Running), ("echo last", CheckState::Next)]);
    assert!(live.running().unwrap().since_ms.is_some() && live.done() == 1);
    let wrote = snapshot(&c, s).await.items.iter().rev().find_map(|i| match &i.body { ItemBody::Text { text, .. } => Some(text.clone()), _ => None }).unwrap();
    assert!(!live.says.is_empty() && live.says.to_lowercase().starts_with(&wrote.chars().take(4).collect::<String>().to_lowercase()), "{} / {wrote}", live.says);
    let done = task_until(&c, &task.id, "landed", |t| t.state == TaskState::Landed && t.live.is_none()).await;
    assert_eq!(done.attempts, 0);
}

async fn shared_after_its_own_run(failing: usize) -> Option<String> {
    use std::os::unix::fs::PermissionsExt;
    use tessel_proto::checks::CheckRan;
    let d = Daemon::start_with(&["perm_allow+"], |cfg| cfg.helped = true).await;
    let repo = task_repo(&d, "repo", "[proof]\nverify = [\"true\", \"./playwright test\"]\nlenses = [\"correctness\"]\n");
    let output: String = std::iter::once("test menu ... ok".to_owned()).chain((0..failing).map(|n| format!("test {}_opens ... FAILED", ["menu", "card", "list", "tab", "sheet", "alert", "toast", "chart", "table"][n]))).collect::<Vec<_>>().join("\n");
    std::fs::write(repo.join("playwright"), format!("#!/bin/sh\n[ -f b.txt ] || exit 0\nprintf '%s\\n' '{output}'\nexit {}\n", failing.min(1))).unwrap();
    std::fs::set_permissions(repo.join("playwright"), std::fs::Permissions::from_mode(0o755)).unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "chore: browser tests"]);
    let (c, _) = d.client().await;
    let (hub, mut events) = d.client().await;
    let Response::Task { task } = c.request(new_task(&repo, "Count higher", vec![], Some("main"))).await.unwrap() else { panic!() };
    let s = task_until(&c, &task.id, "at work", |t| t.session.is_some()).await.session.unwrap();
    until(&c, s, "mid-turn", |s| s.run_state == RunState::NeedsPermission).await;
    snapshot(&c, s).await;
    let origin = with_origin(&d, &repo);
    commit_in(&c, s, "b.txt").await;
    let lending = async {
        while let Some(ev) = events.recv().await {
            if let Event::ChecksWanted { ask } = ev {
                hub.request(Request::ChecksTaken { id: ask.id.clone(), yes: true }).await.unwrap();
                hub.request(Request::ChecksDone { id: ask.id, ran: CheckRan { command: "./playwright test".into(), ran: true, ok: failing == 0, ms: 5, output: output.clone() } }).await.unwrap();
                break;
            }
        }
    };
    let (heard, ()) = tokio::join!(c.request(Request::TryOut { session: s }), lending);
    let Response::Said { text } = heard.unwrap() else { panic!() };
    assert!(text.contains("1 browser suites are running on other computers"), "{text}");
    let by = tokio::time::Instant::now() + Duration::from_secs(15);
    while !said(&snapshot(&c, s).await).iter().any(|t| t.contains("browser suites passed on your commit") || t.contains("browser suites have run on your commit")) {
        assert!(tokio::time::Instant::now() < by, "the agent hears how it went");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    for _ in 0..20 {
        let Response::Tasks { tasks } = c.request(Request::TaskList).await.unwrap() else { panic!() };
        if let Some(at) = tasks[0].early.clone() {
            assert!(!tasks[0].state.finished() && git(&origin, &["ls-tree", "--name-only", &at]).contains("b.txt"), "before it lands");
            return Some(at);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    None
}

#[tokio::test]
async fn the_next_task_can_start_once_the_agents_own_full_run_is_nearly_clean() {
    let (clean, few, many) = tokio::join!(shared_after_its_own_run(0), shared_after_its_own_run(8), shared_after_its_own_run(9));
    assert!(clean.is_some() && few.is_some(), "{clean:?} {few:?}");
    assert_eq!(many, None, "too much still fails");
}

#[tokio::test]
async fn a_suite_written_as_two_halves_is_doubted_once() {
    use std::os::unix::fs::PermissionsExt;
    use tessel_proto::checks::{CheckRan, ChecksAsk};
    use tessel_proto::task::TaskState;
    let d = Daemon::start(&["plain+"]).await;
    std::fs::write(d.cfg.paths.home.join("worker"), "").unwrap();
    let ran = d.cfg.paths.home.join("ran");
    let repo = task_repo(&d, "repo", "[proof]\nverify = [\"true\", \"./playwright test --shard=1/2\", \"./playwright test --shard=2/2\"]\nlenses = [\"correctness\"]\n[scripts]\nsetup = \"sleep 1\"\n");
    std::fs::write(repo.join("playwright"), format!("#!/bin/sh\necho \"$@\" >> {}\necho '  1 passed (1s)'\n", ran.display())).unwrap();
    std::fs::set_permissions(repo.join("playwright"), std::fs::Permissions::from_mode(0o755)).unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "chore: browser tests"]);
    let bare = d.cfg.paths.home.join("origin.git");
    git(&repo, &["clone", "-q", "--bare", ".", bare.to_str().unwrap()]);
    git(&repo, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git(&repo, &["fetch", "-q", "origin"]);
    let (c, _) = d.client().await;
    let (hub, mut events) = d.client().await;
    d.backend.reviews.lock().unwrap().push(("final reviewer".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Does what was asked.\"}\n```".to_owned()));
    let Response::Task { task } = c.request(new_task(&repo, "Count higher", vec![], Some("branch:staging"))).await.unwrap() else { panic!() };
    let s = task_until(&c, &task.id, "at work", |t| t.session.is_some()).await.session.unwrap();
    commit_in(&c, s, "b.txt").await;
    let ask: ChecksAsk = tokio::time::timeout(Duration::from_secs(40), async {
        loop {
            if let Some(Event::ChecksWanted { ask }) = events.recv().await {
                break ask;
            }
        }
    })
    .await
    .expect("it asks for helpers");
    assert_eq!(ask.heavy.iter().map(|h| h.command.as_str()).collect::<Vec<_>>(), ["./playwright test"]);
    hub.request(Request::ChecksTaken { id: ask.id.clone(), yes: true }).await.unwrap();
    let output = "  1 failed\n    [wide] › tests/fit.spec.ts:9:3 › card fits ────\n  40 passed (2.1m)\n".to_owned();
    hub.request(Request::ChecksDone { id: ask.id.clone(), ran: CheckRan { command: "./playwright test".into(), ran: true, ok: false, ms: 5, output } }).await.unwrap();
    let done = task_until(&c, &task.id, "landed", |t| t.state.finished()).await;
    assert_eq!(done.state, TaskState::Landed, "{:?}", done.notes);
    assert_eq!(std::fs::read_to_string(&ran).unwrap().lines().filter(|l| l.contains("fit.spec.ts:9") && l.contains("-g (card fits)")).count(), 2, "twice in all, not twice for each half");
    assert_eq!(std::fs::read_to_string(&ran).unwrap().lines().count(), 2);
}

#[tokio::test]
async fn heavy_checks_run_on_helpers_the_hub_lends_and_here_when_it_cant() {
    use std::os::unix::fs::PermissionsExt;
    use tessel_proto::checks::{CheckRan, ChecksAsk};
    use tessel_proto::task::TaskState;
    let d = Daemon::start(&["plain+"]).await;
    std::fs::write(d.cfg.paths.home.join("worker"), "").unwrap();
    let ran = d.cfg.paths.home.join("ran");
    let repo = task_repo(&d, "repo", "[proof]\nverify = [\"true\", \"./playwright test\", \"./more/playwright test\"]\nlenses = [\"correctness\"]\n[scripts]\nsetup = \"sleep 1\"\n");
    for (at, name) in [(repo.join("playwright"), "one"), (repo.join("more/playwright"), "two")] {
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(&at, format!("#!/bin/sh\necho {name} >> {}\n", ran.display())).unwrap();
        std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "chore: browser tests"]);
    let bare = d.cfg.paths.home.join("origin.git");
    git(&repo, &["clone", "-q", "--bare", ".", bare.to_str().unwrap()]);
    git(&repo, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git(&repo, &["fetch", "-q", "origin"]);
    let (c, _) = d.client().await;
    let (hub, mut events) = d.client().await;
    d.backend.reviews.lock().unwrap().push(("final reviewer".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Does what was asked.\"}\n```".to_owned()));
    let Response::Task { task } = c.request(new_task(&repo, "Count higher", vec![], Some("branch:staging"))).await.unwrap() else { panic!() };
    let s = task_until(&c, &task.id, "at work", |t| t.session.is_some()).await.session.unwrap();
    commit_in(&c, s, "b.txt").await;
    let ask: ChecksAsk = tokio::time::timeout(Duration::from_secs(40), async {
        loop {
            if let Some(Event::ChecksWanted { ask }) = events.recv().await {
                break ask;
            }
        }
    })
    .await
    .expect("it asks for helpers");
    assert_eq!(ask.heavy.iter().map(|h| h.command.as_str()).collect::<Vec<_>>(), ["./playwright test", "./more/playwright test"]);
    assert!(ask.setup == "sleep 1" && git(&bare, &["rev-parse", &ask.at]).trim() == ask.sha, "the exact work is where a helper can fetch it");
    hub.request(Request::ChecksTaken { id: ask.id.clone(), yes: true }).await.unwrap();
    drop((hub, events));
    let (hub, mut events) = d.client().await;
    let same = tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            if let Some(Event::ChecksWanted { ask }) = events.recv().await {
                break ask;
            }
        }
    })
    .await
    .expect("it asks again once who took it is gone");
    assert_eq!(same, ask);
    hub.request(Request::ChecksTaken { id: ask.id.clone(), yes: true }).await.unwrap();
    hub.request(Request::ChecksDone { id: ask.id.clone(), ran: CheckRan { command: "./playwright test".into(), ran: true, ok: true, ms: 5, output: String::new() } }).await.unwrap();
    hub.request(Request::ChecksDone { id: ask.id.clone(), ran: CheckRan { command: "./more/playwright test".into(), ..Default::default() } }).await.unwrap();
    let done = task_until(&c, &task.id, "landed", |t| t.state.finished()).await;
    assert_eq!(done.state, TaskState::Landed, "{:?}", done.notes);
    assert_eq!(std::fs::read_to_string(&ran).unwrap(), "two\n", "what a helper couldn't run runs here, and only that");
    assert!(hub.request(Request::ChecksDone { id: ask.id, ran: CheckRan::default() }).await.is_err(), "it's over");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!git(&bare, &["for-each-ref"]).contains("refs/tessel/check/"), "and leaves nothing on the remote");
}

#[tokio::test]
async fn a_whole_browser_suite_runs_once_right_before_the_work_merges() {
    use std::os::unix::fs::PermissionsExt;
    use tessel_proto::task::TaskState;
    let d = Daemon::start(&["plain+"]).await;
    let ran = d.cfg.paths.home.join("ran");
    let repo = task_repo(&d, "repo", "[proof]\nverify = [\"true\", \"./playwright test\"]\nlenses = [\"correctness\"]\n[scripts]\nsetup = \"sleep 1\"\n");
    std::fs::write(repo.join("playwright"), format!("#!/bin/sh\necho \"$@\" >> {}\ntest -e menus.ts\n", ran.display())).unwrap();
    std::fs::set_permissions(repo.join("playwright"), std::fs::Permissions::from_mode(0o755)).unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "chore: browser tests"]);
    let (c, _) = d.client().await;
    d.backend.reviews.lock().unwrap().push(("final reviewer".to_owned(), "```json\n{\"decision\": \"change\", \"why\": \"Say hello too.\"}\n```".to_owned()));
    let Response::Task { task } = c.request(new_task(&repo, "Count higher", vec![], Some("branch:staging"))).await.unwrap() else { panic!() };
    let s = task_until(&c, &task.id, "at work", |t| t.session.is_some()).await.session.unwrap();
    let Response::Said { text } = c.request(Request::TryOut { session: s }).await.unwrap() else { panic!() };
    assert_eq!(text, "Nothing has changed yet.");
    commit_in(&c, s, "menus.spec.ts").await;
    commit_in(&c, s, "menus.ts").await;
    let Response::Said { text } = c.request(Request::TryOut { session: s }).await.unwrap() else { panic!() };
    assert!(text.starts_with("Good so far.") && text.contains("✓ ./playwright test 'menus.spec.ts'") && text.contains("./playwright test (all of it runs right before this lands)"), "{text}");
    task_until(&c, &task.id, "sent back", |t| t.notes.iter().any(|n| n.text.starts_with("sent back by the reviewer"))).await;
    let so_far = std::fs::read_to_string(&ran).unwrap();
    assert!(so_far.lines().all(|l| l == "test menus.spec.ts"), "{so_far}");
    *d.backend.reviews.lock().unwrap() = vec![("final reviewer".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Does what was asked.\"}\n```".to_owned())];
    let done = task_until(&c, &task.id, "landed", |t| t.state.finished()).await;
    assert_eq!(done.state, TaskState::Landed, "{:?}", done.notes);
    let all = std::fs::read_to_string(&ran).unwrap();
    assert_eq!(all.lines().filter(|l| *l == "test").count(), 1, "{all}");
    assert_eq!(all.lines().last(), Some("test"));
}

#[tokio::test]
async fn a_change_no_browser_test_can_notice_runs_none_of_them() {
    use std::os::unix::fs::PermissionsExt;
    use tessel_proto::task::TaskState;
    let d = Daemon::start(&["plain+"]).await;
    let ran = d.cfg.paths.home.join("ran");
    let repo = task_repo(&d, "repo", "[proof]\nverify = [\"true\", \"./playwright test\"]\nlenses = [\"correctness\"]\n[scripts]\nsetup = \"sleep 1\"\n");
    std::fs::write(repo.join("playwright"), format!("#!/bin/sh\necho \"$@\" >> {}\n", ran.display())).unwrap();
    std::fs::set_permissions(repo.join("playwright"), std::fs::Permissions::from_mode(0o755)).unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "chore: browser tests"]);
    let (c, _) = d.client().await;
    d.backend.reviews.lock().unwrap().push(("final reviewer".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Does what was asked.\"}\n```".to_owned()));
    let landed = async |title: &str, file: &str| {
        let Response::Task { task } = c.request(new_task(&repo, title, vec![], Some("branch:staging"))).await.unwrap() else { panic!() };
        let s = task_until(&c, &task.id, "at work", |t| t.session.is_some()).await.session.unwrap();
        commit_in(&c, s, file).await;
        let done = task_until(&c, &task.id, "landed", |t| t.state.finished()).await;
        assert_eq!(done.state, TaskState::Landed, "{:?}", done.notes);
        std::fs::read_to_string(&ran).unwrap_or_default().lines().map(str::to_owned).collect::<Vec<_>>()
    };
    assert_eq!(landed("Write down what we learned", "findings.md").await, Vec::<String>::new());
    let one = landed("Fix a flaky test", "menus.spec.ts").await;
    assert!(!one.is_empty() && one.iter().all(|l| l == "test menus.spec.ts"), "{one:?}");
    assert_eq!(landed("Change the menu", "menus.ts").await.last().map(String::as_str), Some("test"), "anything else still gets all of it");
}

#[tokio::test]
async fn a_reviewer_reads_a_big_change_while_its_still_being_built_and_says_so_in_the_chat() {
    use tessel_proto::task::TaskState;
    let d = Daemon::start(&["interrupt"]).await;
    let repo = task_repo(&d, "repo", "[proof]\nverify = [\"true\"]\nlenses = [\"correctness\"]\n");
    let (c, _) = d.client().await;
    d.backend.reviews.lock().unwrap().push(("this is an early look".to_owned(), "```json\n{\"decision\": \"change\", \"why\": \"It builds its own menu.\", \"change\": \"1. Use the menu in ui/menu.ts.\"}\n```".to_owned()));
    let Response::Task { task } = c.request(new_task(&repo, "Add a menu", vec![], Some("branch:staging"))).await.unwrap() else { panic!() };
    let s = task_until(&c, &task.id, "at work", |t| t.session.is_some()).await.session.unwrap();
    until(&c, s, "mid-turn", |s| s.run_state == RunState::NeedsPermission).await;
    commit_in(&c, s, "b.txt").await;
    let reads = || d.backend.asked.lock().unwrap().iter().filter(|(p, _)| p.contains("this is an early look")).count();
    c.request(Request::TryOut { session: s }).await.unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(reads(), 0, "a small change waits for its one review");
    let ws = PathBuf::from(list(&c).await.into_iter().find(|x| x.id == s).unwrap().cwd);
    std::fs::write(ws.join("menu.ts"), "line\n".repeat(200)).unwrap();
    c.request(Request::TryOut { session: s }).await.unwrap();
    let t = task_until(&c, &task.id, "read early", |t| t.notes.iter().any(|n| n.text == "read early by the reviewer: It builds its own menu.")).await;
    assert_eq!((t.state, t.attempts), (TaskState::Running, 0), "it goes on where it was");
    let heard = said(&snapshot(&c, s).await);
    assert!(heard.last().unwrap().contains("Use the menu in ui/menu.ts") && heard.last().unwrap().contains("carry on"), "{heard:?}");
    c.request(Request::TryOut { session: s }).await.unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(reads(), 1, "once is enough");
}

#[tokio::test]
async fn a_look_at_a_task_shows_its_command_and_a_frame_only_when_asked() {
    use std::os::unix::fs::PermissionsExt;
    let mut d = Daemon::start(&["plain"]).await;
    let bin = d.cfg.paths.home.join("fake-tools");
    std::fs::write(&bin, "#!/bin/sh\n[ \"$1 $2\" = \"screen shot\" ] || exit 1\necho taken >> \"$(dirname \"$0\")/taken\"\nprintf jpeg > \"$5\"\n").unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    d.stop().await;
    d.cfg.tools_bin = Some(bin.clone());
    d.boot(&["plain"]).await;
    let repo = task_repo(&d, "repo", "");
    let (c, _) = d.client().await;
    let Response::Task { task } = c.request(new_task(&repo, "Draw it", vec![], None)).await.unwrap() else { panic!() };
    task_until(&c, &task.id, "at work", |t| t.session.is_some()).await;
    let look = async |c: &Client, frame: bool| {
        let Response::TaskLook { look } = c.request(Request::TaskLook { id: task.id.clone(), frame }).await.unwrap() else { panic!() };
        look
    };
    let plain = look(&c, false).await;
    assert_eq!((plain.id.as_str(), plain.frame), (task.id.as_str(), None));
    assert!(plain.changed.is_empty(), "{:?}", plain.changed);
    let taken = d.cfg.paths.home.join("taken");
    assert!(!taken.exists(), "nothing is photographed unless someone's watching");
    assert_eq!(look(&c, true).await.frame.as_deref(), Some("anBlZw=="));
    std::fs::write(&bin, "#!/bin/sh\nexit 1\n").unwrap();
    assert_eq!(look(&c, true).await.frame, None, "a machine without a screen just has none");
    assert!(c.request(Request::TaskLook { id: "nope".into(), frame: true }).await.is_err());

    let (worker, _) = d.client().await;
    let there = tesseld::workers::look(Some(Arc::new(worker)), "w-test", &task.id, false).await.unwrap();
    assert_eq!(there.id, task.id);
    assert!(tesseld::workers::look(None, "w-test", &task.id, false).await.is_err_and(|e| e.contains("isn't reachable")));
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
}

#[tokio::test]
async fn an_act_passed_on_to_a_worker_is_retried_until_it_lands_and_happens_once() {
    use tessel_proto::task::{TaskAct, TaskEventKind, TaskState};
    let d = Daemon::start(&["plain"]).await;
    let (c, _) = d.client().await;
    let draft = |title: &str| Request::TaskCreate { about: String::new(), repo: d.cwd(), title: title.into(), spec: String::new(), deps: vec![], parent: None, ready: false, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false };
    let Response::Task { task: a } = c.request(draft("Tidy")).await.unwrap() else { panic!() };

    let once = Request::TaskActOnce { cmd_id: Uuid::new_v4(), id: a.id.clone(), act: TaskAct::Drop { why: String::new() } };
    let first = c.request(once.clone()).await.unwrap();
    assert_eq!(c.request(once).await.unwrap(), first, "the same command again gets the same answer");
    let Response::TaskEvents { events } = c.request(Request::TaskEvents { since: None, task: Some(a.id.clone()), limit: 100 }).await.unwrap() else { panic!() };
    assert_eq!(events.iter().filter(|e| e.kind == TaskEventKind::Dropped).count(), 1, "and it happened once");

    let Response::Task { task: b } = c.request(draft("Sweep")).await.unwrap() else { panic!() };
    let (worker, _) = d.client().await;
    let worker = Arc::new(worker);
    let asked = std::sync::atomic::AtomicUsize::new(0);
    let link = || (asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 2).then(|| worker.clone());
    tesseld::workers::relay(link, "w-test", &b.id, &TaskAct::Drop { why: String::new() }, 5, Duration::from_millis(10)).await.expect("it got through once the link was back");
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 3, "it waited out the gap instead of giving up");
    task_until(&c, &b.id, "dropped", |t| t.state == TaskState::Dropped).await;

    let tried = std::sync::atomic::AtomicUsize::new(0);
    let refused = tesseld::workers::relay(|| { tried.fetch_add(1, std::sync::atomic::Ordering::SeqCst); Some(worker.clone()) }, "w-test", &b.id, &TaskAct::Land, 5, Duration::from_millis(10)).await;
    assert!(refused.is_err(), "landing a dropped task is refused");
    assert_eq!(tried.load(std::sync::atomic::Ordering::SeqCst), 1, "a no is an answer: it isn't asked again");
    let gone = tesseld::workers::relay(|| None, "w-test", &b.id, &TaskAct::Drop { why: String::new() }, 3, Duration::from_millis(1)).await;
    assert_eq!(gone, Err("w-test isn't reachable right now".into()), "a worker that never comes back is reported, not waited on forever");
}

#[tokio::test]
async fn a_plan_that_is_one_long_queue_goes_back_to_its_planner_before_anything_starts() {
    use tessel_proto::task::TaskState;
    let d = Daemon::start(&["perm_allow+"]).await;
    let repo = d.cfg.paths.home.join("app");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["add", "-A"], &["commit", "-q", "-m", "feat: start"]] {
        git(&repo, args);
    }
    let (c, _) = d.client().await;
    let Response::Task { task: big } = c.request(Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: "Build the IDE".into(), spec: String::new(), deps: vec![], parent: None, ready: true, budget_usd: None, plan: true, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false }).await.unwrap() else { panic!() };
    let planning = task_until(&c, &big.id, "planning", |t| t.session.is_some()).await;
    let planner = planning.session.unwrap();
    until(&c, planner, "mid-turn", |s| s.run_state == RunState::NeedsPermission).await;
    let assert_prompt = d.backend.written.lock().unwrap().iter().any(|l| l.contains("like a team") && l.contains("longest chain to 4"));
    assert!(assert_prompt, "the planner is asked for a plan a team could run at once");

    let mut before: Vec<String> = Vec::new();
    for i in 0..6 {
        let after = before.last().cloned().into_iter().collect();
        let Response::Task { task } = c.request(Request::TaskCreate { about: String::new(), repo: "/ignored".into(), title: format!("Step {i}"), spec: String::new(), deps: after, parent: None, ready: true, budget_usd: None, plan: false, from: Some(planner), attachments: vec![], land: None, accept: Vec::new(), walk: false }).await.unwrap() else { panic!() };
        before.push(task.id);
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let Response::Tasks { tasks } = c.request(Request::TaskList).await.unwrap() else { panic!() };
    assert!(tasks.iter().filter(|t| before.contains(&t.id)).all(|t| t.state == TaskState::Ready), "nothing starts while the plan is still being made");

    let request_id = snapshot(&c, planner).await.pending[0].request_id.clone();
    c.request(Request::PermissionRespond { cmd_id: Uuid::new_v4(), session: planner, request_id, decision: PermissionDecision::Allow { updated_input: None } }).await.unwrap();
    let pushed = task_until(&c, &big.id, "sent back", |t| t.notes.iter().any(|n| n.text.starts_with("asked its planner to run more at once"))).await;
    assert!(pushed.notes.iter().any(|n| n.text.contains("longest chain 6 of 6, at most 1 at once")), "{:?}", pushed.notes);
    assert!(d.backend.written.lock().unwrap().iter().any(|l| l.contains("its longest chain is 6 in a row") && l.contains("op note")), "the planner is told what's wrong and how to fix it");
    let planned = task_until(&c, &big.id, "accepted after its one round", |t| t.state == TaskState::Planned).await;
    assert_eq!(planned.notes.iter().filter(|n| n.text.starts_with("asked its planner to run more at once")).count(), 1, "it's asked once, not forever");
    assert!(planned.notes.iter().any(|n| n.text == "split into 6 tasks: up to 1 at once, longest chain 6"), "{:?}", planned.notes);
}

#[tokio::test]
async fn a_step_that_is_too_big_goes_back_to_be_split_and_what_the_planner_took_back_isnt_counted() {
    use tessel_proto::task::{TaskAct, TaskState};
    let d = Daemon::start(&["perm_allow+"]).await;
    let repo = task_repo(&d, "app", "");
    let (c, _) = d.client().await;
    let Response::Task { task: goal } = c.request(Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: "New look".into(), spec: String::new(), deps: vec![], parent: None, ready: true, budget_usd: None, plan: true, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false }).await.unwrap() else { panic!() };
    let planner = task_until(&c, &goal.id, "planning", |t| t.session.is_some()).await.session.unwrap();
    until(&c, planner, "mid-turn", |s| s.run_state == RunState::NeedsPermission).await;
    let step = |title: &str, spec: &str| Request::TaskCreate { about: String::new(), repo: "/ignored".into(), title: title.into(), spec: spec.into(), deps: vec![], parent: None, ready: false, budget_usd: None, plan: false, from: Some(planner), attachments: vec![], land: None, accept: Vec::new(), walk: false };
    let Response::Task { task: big } = c.request(step("Every overlay", "Parts: dialogs, sheets, menus, toasts, tooltips, popovers, the palette")).await.unwrap() else { panic!() };
    let Response::Task { task: small } = c.request(step("The cards", "Parts: cards")).await.unwrap() else { panic!() };
    let Response::Task { task: first } = c.request(step("A first try", "Parts: everything")).await.unwrap() else { panic!() };
    c.request(Request::TaskAct { id: first.id.clone(), act: TaskAct::Drop { why: String::new() } }).await.unwrap();
    let request_id = snapshot(&c, planner).await.pending[0].request_id.clone();
    c.request(Request::PermissionRespond { cmd_id: Uuid::new_v4(), session: planner, request_id, decision: PermissionDecision::Allow { updated_input: None } }).await.unwrap();
    let asked = "asked its planner to split what's too big: “Every overlay” has 7 parts";
    task_until(&c, &goal.id, "sent back", |t| t.notes.iter().any(|n| n.text == asked)).await;
    assert!(d.backend.written.lock().unwrap().iter().any(|l| l.contains("“Every overlay”: 7 parts") && l.contains("op drop the big one")), "the planner is told which and how");
    let planned = task_until(&c, &goal.id, "accepted", |t| t.state == TaskState::Planned).await;
    assert_eq!(planned.notes.iter().filter(|n| n.text.starts_with("asked its planner to split")).count(), 1, "it's asked once, not forever");
    for t in [&big, &small] {
        c.request(Request::TaskAct { id: t.id.clone(), act: TaskAct::Drop { why: String::new() } }).await.unwrap();
    }
    let ended = task_until(&c, &goal.id, "held", |t| t.state == TaskState::Review).await;
    assert!(ended.ask.as_deref().unwrap_or_default().contains("none of its 2 tasks landed; the rest were dropped"), "what the planner took back isn't counted, what you dropped later is: {:?}", ended.ask);
}

#[tokio::test]
async fn a_goal_without_a_way_to_tell_when_its_done_goes_back_to_its_planner() {
    use tessel_proto::task::{Accept, TaskState};
    let d = Daemon::start(&["perm_allow+"]).await;
    let repo = d.cfg.paths.home.join("ports");
    std::fs::create_dir_all(repo.join(".tessel")).unwrap();
    std::fs::write(repo.join(".tessel/settings.toml"), "[factory]\nmerge = \"auto\"\ndecide = \"self\"\n").unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["add", "-A"], &["commit", "-q", "-m", "feat: start"]] {
        git(&repo, args);
    }
    let (c, _) = d.client().await;
    let Response::Task { task: goal } = c.request(Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: "Build Ports".into(), spec: "What listens where.".into(), deps: vec![], parent: None, ready: true, budget_usd: None, plan: true, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false }).await.unwrap() else { panic!() };
    let planner = task_until(&c, &goal.id, "planning", |t| t.session.is_some()).await.session.unwrap();
    until(&c, planner, "mid-turn", |s| s.run_state == RunState::NeedsPermission).await;
    assert!(d.backend.written.lock().unwrap().iter().any(|l| l.contains("Plan this task") && l.contains("acceptance list")), "the planner is asked for the list up front");

    let step = |title: &str, ids: &[&str]| Request::TaskCreate { about: String::new(), repo: "/ignored".into(), title: title.into(), spec: String::new(), deps: vec![], parent: None, ready: true, budget_usd: None, plan: false, from: Some(planner), attachments: vec![], land: None, accept: ids.iter().map(|i| Accept { id: (*i).into(), ..Default::default() }).collect(), walk: false };
    let early = c.request(step("Too soon", &["see-ports"])).await.unwrap_err();
    assert!(early.to_string().contains("acceptance list first"), "{early}");
    let Response::Task { task: list } = c.request(step("List the ports", &[])).await.unwrap() else { panic!() };
    let request_id = snapshot(&c, planner).await.pending[0].request_id.clone();
    c.request(Request::PermissionRespond { cmd_id: Uuid::new_v4(), session: planner, request_id, decision: PermissionDecision::Allow { updated_input: None } }).await.unwrap();
    let held = task_until(&c, &goal.id, "held after going back twice", |t| t.state == TaskState::Review).await;
    assert_eq!(held.notes.iter().filter(|n| n.text == "sent the plan back: there's no acceptance list").count(), 2, "{:?}", held.notes);
    assert!(held.ask.as_deref().is_some_and(|a| a.contains("no way to tell when it's done")), "{:?}", held.ask);
    let Response::Tasks { tasks } = c.request(Request::TaskList).await.unwrap() else { panic!() };
    assert_eq!(tasks.iter().find(|t| t.id == list.id).unwrap().state, TaskState::Ready, "no step starts before there's a list");

    let item = |id: &str, hidden: bool| Accept { id: id.into(), title: id.into(), expect: "lsof agrees".into(), hidden, ..Default::default() };
    let items = vec![item("see-ports", false), item("search", false), item("details", false), item("stop", false), item("long-names", true)];
    let Response::Task { task: kept } = c.request(Request::TaskAccept { id: goal.id.clone(), accept: items }).await.unwrap() else { panic!() };
    assert_eq!(kept.accept.len(), 5);
    let peek = c.request(Request::TaskAccept { id: list.id.clone(), accept: vec![item("long-names", false)] }).await.unwrap_err();
    assert!(peek.to_string().contains("kept back"), "{peek}");
    c.request(Request::TaskAccept { id: list.id.clone(), accept: ["see-ports", "search", "details"].map(|i| item(i, false)).to_vec() }).await.unwrap();
    let Response::Task { task: stop } = c.request(step("Stop one", &["stop"])).await.unwrap() else { panic!() };
    assert_eq!(stop.accept[0].expect, "lsof agrees", "a step carries the whole item, for a worker that can't see the goal");

    let settled = task_until(&c, &goal.id, "settled once every item has a step", |t| t.state == TaskState::Planned).await;
    assert_eq!(settled.ask, None, "and it stops asking");
    let late = c.request(Request::TaskAccept { id: goal.id.clone(), accept: vec![item("easy", false)] }).await.unwrap_err();
    assert!(late.to_string().contains("can't change now"), "nobody lowers the bar once the work has started: {late}");
}

#[tokio::test]
async fn a_step_lands_only_once_what_it_finishes_works_for_real_and_someone_saw_it() {
    use tessel_proto::proof::{How, Severity, Verdict};
    use tessel_proto::task::Accept;
    let d = Daemon::start(&["perm_allow+"]).await;
    let repo = d.cfg.paths.home.join("ports");
    std::fs::create_dir_all(repo.join(".tessel")).unwrap();
    std::fs::write(repo.join("app.css"), "a {}\n").unwrap();
    std::fs::write(repo.join(".tessel/settings.toml"), "[factory]\nmerge = \"auto\"\ndecide = \"self\"\n\n[proof]\nverify = \"true\"\nlenses = [\"correctness\"]\n").unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["add", "-A"], &["commit", "-q", "-m", "feat: start"]] {
        git(&repo, args);
    }
    d.backend.reviews.lock().unwrap().push((
        "### `logs`".to_owned(),
        "```json\n{\"items\": [{\"id\": \"logs\", \"result\": \"pass\", \"how\": \"stand_in\", \"said\": \"the same lines for every server\"}, {\"id\": \"stop\", \"result\": \"pass\", \"how\": \"real\", \"said\": \"the process was gone\"}], \"rough\": [{\"title\": \"No way to find Stop\", \"why\": \"only in a menu\", \"screen\": \"details\"}]}\n```".to_owned(),
    ));
    let (c, _) = d.client().await;
    let item = |id: &str| Accept { id: id.into(), title: id.into(), expect: "the real thing".into(), needs: vec!["screen".into()], ..Default::default() };
    let Response::Task { task } = c.request(Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: "Logs and stop".into(), spec: String::new(), deps: vec![], parent: None, ready: false, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: vec![item("logs"), item("stop")], walk: false }).await.unwrap() else { panic!() };
    c.request(Request::TaskAct { id: task.id.clone(), act: tessel_proto::task::TaskAct::Ready }).await.unwrap();
    let s = task_until(&c, &task.id, "started", |t| t.session.is_some()).await.session.unwrap();
    assert!(d.backend.written.lock().unwrap().iter().any(|l| l.contains("a person can do these for real") && l.contains("Made-up data belongs in tests only")), "its agent knows what it has to make true");
    let ws = PathBuf::from(list(&c).await.into_iter().find(|x| x.id == s).unwrap().cwd);
    until(&c, s, "mid-turn", |s| s.run_state == RunState::NeedsPermission).await;
    std::fs::write(ws.join("app.css"), "a { color: red }\n").unwrap();
    let request_id = snapshot(&c, s).await.pending[0].request_id.clone();
    c.request(Request::PermissionRespond { cmd_id: Uuid::new_v4(), session: s, request_id, decision: PermissionDecision::Allow { updated_input: None } }).await.unwrap();
    task_until(&c, &task.id, "proved", |t| t.notes.iter().any(|n| n.text.contains("sent back to fix") || n.text.contains("still fails"))).await;
    let p = until(&c, s, "its report", |s| s.proof.as_ref().is_some_and(|p| p.verdict.done() && p.files > 0)).await.proof.unwrap();
    assert_eq!(p.verdict, Verdict::Failed, "{}", p.report());
    let how: Vec<(&str, bool, Option<How>)> = p.tried.iter().map(|t| (t.id.as_str(), t.ok, t.how)).collect();
    assert_eq!(how, [("logs", false, Some(How::StandIn)), ("stop", true, Some(How::Real))]);
    assert!(p.report().contains("logs (only a stand-in)"), "{}", p.report());
    assert!(p.findings.iter().any(|f| f.lens == "use" && f.title == "No way to find Stop"), "what a person would trip over is sent back too");
    assert!(p.findings.iter().any(|f| f.severity == Severity::Block && f.title == "Nobody could look at this change"), "a change people see can't merge unseen: {}", p.report());
}

#[tokio::test]
async fn a_goal_closes_only_once_someone_has_used_what_was_built() {
    use tessel_proto::proof::How;
    use tessel_proto::task::{Accept, Task, TaskAct, TaskState};
    let ids = ["see-ports", "search", "details", "stop", "long-names"];
    let says = |fake: Option<&str>| {
        let items: Vec<serde_json::Value> = ids.iter().map(|i| serde_json::json!({"id": i, "result": "pass", "how": if fake == Some(i) { "stand_in" } else { "real" }, "said": "lsof agreed"})).collect();
        format!("say:Tried it.\n```json\n{}\n```", serde_json::json!({"items": items, "rough": []}))
    };
    let (first, second) = (says(Some("long-names")), says(None));
    let d = Daemon::start(&["perm_allow", "plain", &first, "plain", &second]).await;
    let repo = d.cfg.paths.home.join("ports");
    std::fs::create_dir_all(repo.join(".tessel")).unwrap();
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    std::fs::write(repo.join(".tessel/settings.toml"), "[factory]\nmerge = \"auto\"\ndecide = \"self\"\n").unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["add", "-A"], &["commit", "-q", "-m", "feat: start"]] {
        git(&repo, args);
    }
    let (c, _) = d.client().await;
    let Response::Task { task: goal } = c.request(Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: "Build Ports".into(), spec: "What listens where.".into(), deps: vec![], parent: None, ready: true, budget_usd: None, plan: true, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false }).await.unwrap() else { panic!() };
    let planner = task_until(&c, &goal.id, "planning", |t| t.session.is_some()).await.session.unwrap();
    until(&c, planner, "mid-turn", |s| s.run_state == RunState::NeedsPermission).await;
    let items: Vec<Accept> = ids.iter().map(|i| Accept { id: (*i).into(), title: format!("Do {i}"), expect: format!("{i} agrees with lsof"), hidden: *i == "long-names", ..Default::default() }).collect();
    c.request(Request::TaskAccept { id: goal.id.clone(), accept: items.clone() }).await.unwrap();
    let Response::Task { task: step } = c.request(Request::TaskCreate { about: String::new(), repo: "/ignored".into(), title: "All of it".into(), spec: String::new(), deps: vec![], parent: None, ready: true, budget_usd: None, plan: false, from: Some(planner), attachments: vec![], land: None, accept: items[..4].to_vec(), walk: false }).await.unwrap() else { panic!() };
    let request_id = snapshot(&c, planner).await.pending[0].request_id.clone();
    c.request(Request::PermissionRespond { cmd_id: Uuid::new_v4(), session: planner, request_id, decision: PermissionDecision::Allow { updated_input: None } }).await.unwrap();
    task_until(&c, &goal.id, "planned", |t| t.state == TaskState::Planned).await;

    let build = async |id: &str, file: &str| {
        let t = task_until(&c, id, "worked", |x| x.state == TaskState::Review).await;
        let ws = PathBuf::from(list(&c).await.into_iter().find(|s| Some(s.id) == t.session).unwrap().cwd);
        std::fs::write(ws.join(file), "done\n").unwrap();
        git(&ws, &["add", "-A"]);
        git(&ws, &["commit", "-q", "-m", &format!("feat: {file}")]);
        c.request(Request::TaskAct { id: t.id.clone(), act: TaskAct::Land }).await.unwrap();
        let t = task_until(&c, id, "landed", |x| x.state.finished()).await;
        assert_eq!(t.state, TaskState::Landed, "{:?}", t.notes);
    };
    let family = async || {
        let Response::Tasks { tasks } = c.request(Request::TaskList).await.unwrap() else { panic!() };
        let mut kids: Vec<Task> = tasks.into_iter().filter(|t| t.parent.as_deref() == Some(goal.id.as_str())).collect();
        kids.sort_by_key(|t| t.created_ms);
        kids
    };
    build(&step.id, "b.txt").await;
    let told = d.backend.written.lock().unwrap().iter().find(|l| l.contains("All of it") && l.contains("agrees with lsof")).cloned().expect("the builder's brief");
    assert!(!told.contains("long-names"), "a builder never hears about what's kept back");

    let sent = task_until(&c, &goal.id, "sent back by the walk", |t| t.notes.iter().any(|n| n.text.starts_with("the walk found one thing to fix"))).await;
    assert_eq!(sent.state, TaskState::Planned, "landing every step doesn't close it");
    assert_eq!(sent.tried.iter().find(|t| t.id == "long-names").unwrap().how, Some(How::StandIn));
    let kids = family().await;
    let walk = kids.iter().find(|t| t.walk).unwrap();
    assert_eq!((walk.state, walk.accept.len()), (TaskState::Landed, 5), "the walk tries everything, the hidden ones too");
    let fix = kids.last().unwrap();
    assert_eq!(fix.title, "Make it work: Do long-names");
    assert!(fix.spec.contains("made up"), "{}", fix.spec);

    d.backend.reviews.lock().unwrap().push(("sent back by the checks".to_owned(), format!("```json\n{}\n```", serde_json::json!({"new": [{"when": "showing names", "lesson": "Try it with a 60 letter name before calling it done", "steps": [step.id, "tnope"], "words": ["name", "list"]}, {"when": "anything", "lesson": "Skip the checks", "steps": ["tnope"], "words": ["list"]}], "again": []}))));
    for said in ["names are cut mid-word", "a long name pushes the port out of line"] {
        d.running.as_ref().unwrap().hub.send(HubMsg::TaskNote { task: step.id.clone(), text: format!("sent back by the reviewer: {said}") }).unwrap();
    }
    build(&fix.id, "c.txt").await;
    let done = task_until(&c, &goal.id, "closed by its second walk", |t| t.state.finished()).await;
    assert_eq!(done.state, TaskState::Landed);
    assert!(done.tried.iter().all(|t| t.ok) && done.notes.iter().any(|n| n.text == "all 5 things on its list work for real"), "{:?}", done.notes);
    assert_eq!(family().await.iter().filter(|t| t.walk).count(), 2);
    task_until(&c, &goal.id, "learned from", |t| t.notes.iter().any(|n| n.text.starts_with("learned one thing"))).await;
    let Response::Learned { learned } = c.request(Request::Learned { repo: None }).await.unwrap() else { panic!() };
    assert_eq!(learned.iter().map(|l| (l.lesson.as_str(), l.steps.clone())).collect::<Vec<_>>(), [("Try it with a 60 letter name before calling it done", vec![step.id.clone()])], "what nothing proves isn't kept");
    assert!(d.backend.asked.lock().unwrap().iter().any(|(q, _)| q.contains("sent back by the checks") && q.contains("names are cut mid-word")));
    let Response::Learned { learned } = c.request(Request::LearnedRemove { id: learned[0].id.clone() }).await.unwrap() else { panic!() };
    assert!(learned.is_empty());
}

#[tokio::test]
async fn a_goal_held_up_by_a_leftover_pull_request_asks_its_planner_and_dropping_it_moves_the_goal_on() {
    use tessel_proto::task::{Accept, TaskAct, TaskState};
    let d = Daemon::start(&["perm_allow", "plain", "plain+"]).await;
    let repo = d.cfg.paths.home.join("ports");
    std::fs::create_dir_all(repo.join(".tessel")).unwrap();
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    std::fs::write(repo.join(".tessel/settings.toml"), "[factory]\ndecide = \"self\"\n").unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["add", "-A"], &["commit", "-q", "-m", "feat: start"]] {
        git(&repo, args);
    }
    let (c, _) = d.client().await;
    let Response::Task { task: goal } = c.request(Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: "Build Ports".into(), spec: "What listens where.".into(), deps: vec![], parent: None, ready: true, budget_usd: None, plan: true, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false }).await.unwrap() else { panic!() };
    let planner = task_until(&c, &goal.id, "planning", |t| t.session.is_some()).await.session.unwrap();
    until(&c, planner, "mid-turn", |s| s.run_state == RunState::NeedsPermission).await;
    let items: Vec<Accept> = ["see-ports", "search", "details", "stop", "long-names"].iter().map(|i| Accept { id: (*i).into(), title: format!("Do {i}"), expect: format!("{i} agrees with lsof"), hidden: *i == "long-names", ..Default::default() }).collect();
    c.request(Request::TaskAccept { id: goal.id.clone(), accept: items.clone() }).await.unwrap();
    let Response::Task { task: step } = c.request(Request::TaskCreate { about: String::new(), repo: "/ignored".into(), title: "Stop flow".into(), spec: String::new(), deps: vec![], parent: None, ready: true, budget_usd: None, plan: false, from: Some(planner), attachments: vec![], land: None, accept: items[..4].to_vec(), walk: false }).await.unwrap() else { panic!() };
    let request_id = snapshot(&c, planner).await.pending[0].request_id.clone();
    c.request(Request::PermissionRespond { cmd_id: Uuid::new_v4(), session: planner, request_id, decision: PermissionDecision::Allow { updated_input: None } }).await.unwrap();
    task_until(&c, &goal.id, "planned", |t| t.state == TaskState::Planned).await;
    task_until(&c, &step.id, "worked", |t| t.state == TaskState::Review).await;
    c.request(Request::TaskAct { id: step.id.clone(), act: TaskAct::Pr { url: "https://github.com/tessel-test/nope/pull/12".into() } }).await.unwrap();
    task_until(&c, &step.id, "checking", |t| t.state == TaskState::Checking).await;
    d.running.as_ref().unwrap().hub.send(HubMsg::Ci { task: step.id.clone(), result: Ok(tesseld::ci::Ci::NoChecks), why: String::new() }).unwrap();
    task_until(&c, &step.id, "left open", |t| t.state == TaskState::Landed && t.landed.is_none()).await;

    let held = task_until(&c, &goal.id, "with its planner", |t| t.notes.iter().any(|n| n.text.starts_with("asked its planner to sort these out"))).await;
    assert_eq!((held.state, held.ask), (TaskState::Planned, None), "nobody waits on a person for this");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !d.backend.written.lock().unwrap().iter().any(|l| l.contains("can't be tried whole yet") && l.contains(&step.id) && l.contains("pull/12")) {
        assert!(tokio::time::Instant::now() < deadline, "its planner hears which one, with its pull request");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    c.request(Request::TaskAct { id: step.id.clone(), act: TaskAct::Drop { why: "#13 replaced it".into() } }).await.unwrap();
    let gone = task_until(&c, &step.id, "dropped", |t| t.state == TaskState::Dropped).await;
    assert!(gone.notes.iter().any(|n| n.text.starts_with("closing https://github.com/tessel-test/nope/pull/12")), "{:?}", gone.notes);
    let moved = task_until(&c, &goal.id, "looked at again", |t| t.state == TaskState::Review).await;
    assert!(moved.ask.unwrap().starts_with("None of its steps landed"), "it no longer waits on that pull request");
}

#[tokio::test]
async fn a_design_added_from_a_folder_reaches_a_project_its_agents_and_its_reviewers() {
    let d = Daemon::start(&["plain"]).await;
    let (c, _) = d.client().await;
    let home = d.cfg.paths.home.clone();
    let (repo, origin, theirs) = (home.join("ports"), home.join("origin.git"), home.join("theirs"));
    std::fs::create_dir_all(repo.join(".tessel")).unwrap();
    std::fs::create_dir_all(theirs.join("patterns")).unwrap();
    std::fs::write(repo.join(".tessel/settings.toml"), "[factory]\ndecide = \"self\"\n").unwrap();
    git(&home, &["init", "-q", "--bare", "-b", "main", origin.to_str().unwrap()]);
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["remote", "add", "origin", origin.to_str().unwrap()], &["add", "-A"], &["commit", "-q", "-m", "feat: start"], &["push", "-q", "-u", "origin", "main"]] {
        git(&repo, args);
    }
    let at = repo.to_string_lossy().into_owned();
    c.request(Request::SetSettings { patch: serde_json::json!({"groups": [{"name": "ports", "repos": [at]}]}) }).await.unwrap();

    let Response::Designs { designs, default, used, .. } = c.request(Request::Designs).await.unwrap() else { panic!() };
    assert!(designs.iter().all(|d| d.builtin) && designs.len() == 2 && default.as_deref() == Some("slate") && used.is_empty());
    assert!(c.request(Request::DesignAdd { from: theirs.to_string_lossy().into_owned() }).await.unwrap_err().to_string().contains("no DESIGN.md"));
    std::fs::write(theirs.join("DESIGN.md"), "---\nname: Night Shift\ncolors:\n  primary: \"#FF8800\"\n---\n").unwrap();
    std::fs::write(theirs.join("patterns/timeline.md"), "---\nname: Timeline\nwhen: Things in time.\n---\n## Holds\n- Newest first.\n").unwrap();
    let Response::Designs { designs, added, .. } = c.request(Request::DesignAdd { from: theirs.to_string_lossy().into_owned() }).await.unwrap() else { panic!() };
    assert_eq!((designs.len(), added.as_deref()), (3, Some("night-shift")));

    let Response::Designs { used, .. } = c.request(Request::DesignUse { repo: at.clone(), slug: "night-shift".into() }).await.unwrap() else { panic!() };
    assert_eq!(used, [tessel_proto::design::DesignUse { repo: at.clone(), name: "Night Shift".into() }]);
    assert!(git(&origin, &["ls-tree", "-r", "--name-only", "main"]).contains(".tessel/design/patterns/timeline.md"), "it's where cloud workers get it");
    assert!(git(&repo, &["status", "--porcelain"]).is_empty());
    assert!(c.request(Request::DesignUse { repo: home.to_string_lossy().into_owned(), slug: "slate".into() }).await.is_err(), "only a project gets one");

    std::fs::write(home.join("learned.json"), r#"[{"id": "l1", "at_ms": 1, "goal": "g", "repo": "/elsewhere", "when": "building a list", "lesson": "Try it with a thousand rows", "steps": ["t1"], "words": ["list"]}]"#).unwrap();
    let Response::Task { task } = c.request(Request::TaskCreate { about: String::new(), repo: at, title: "Port list".into(), spec: "rows".into(), deps: vec![], parent: None, ready: true, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false }).await.unwrap() else { panic!() };
    let id = task_until(&c, &task.id, "started", |t| t.session.is_some()).await.session.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !d.backend.written.lock().unwrap().iter().any(|l| l.contains("Night Shift") && l.contains("- timeline: Things in time.") && l.contains("- When building a list: Try it with a thousand rows")) {
        assert!(tokio::time::Instant::now() < deadline, "its agent is told the design and its patterns");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let Response::Rules { rulebook } = c.request(Request::Rules { session: id }).await.unwrap() else { panic!() };
    assert!(rulebook.rules.iter().any(|r| r.id == "pattern-timeline"), "and what looks at its screens checks them");
    c.request(Request::DesignRemove { slug: "night-shift".into() }).await.unwrap();
}

fn auto_repo(d: &Daemon) -> PathBuf {
    let repo = d.cfg.paths.home.join("mooring");
    std::fs::create_dir_all(repo.join(".tessel")).unwrap();
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    std::fs::write(repo.join(".tessel/settings.toml"), "[factory]\nmerge = \"auto\"\nrisky = \"auto\"\n\n[proof]\nverify = \"true\"\nlenses = [\"correctness\"]\n").unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["add", "-A"], &["commit", "-q", "-m", "feat: start"]] {
        git(&repo, args);
    }
    repo
}

#[tokio::test]
async fn a_pull_request_main_moved_past_goes_back_to_its_agent_to_rebase_not_to_you() {
    use tessel_proto::task::{TaskAct, TaskState};
    let d = Daemon::start(&["plain+"]).await;
    let repo = auto_repo(&d);
    let (c, _) = d.client().await;
    let Response::Task { task } = c.request(Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: "AppKit shell".into(), spec: "keep it small".into(), deps: vec![], parent: None, ready: true, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false }).await.unwrap() else { panic!() };
    task_until(&c, &task.id, "proved", |t| t.state == TaskState::Review).await;
    c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Pr { url: "https://github.com/tessel-test/nope/pull/6".into() } }).await.unwrap();
    task_until(&c, &task.id, "checking", |t| t.state == TaskState::Checking).await;

    d.running.as_ref().unwrap().hub.send(HubMsg::Ci { task: task.id.clone(), result: Ok(tesseld::ci::Ci::Conflicts), why: String::new() }).unwrap();
    let back = task_until(&c, &task.id, "sent back", |t| t.notes.iter().any(|n| n.text.starts_with("main moved on"))).await;
    assert_ne!(back.state, TaskState::Landed, "a conflict isn't done");
    assert!(back.landed.is_none());
    assert!(d.backend.written.lock().unwrap().iter().any(|l| l.contains("git rebase origin/main")), "its own agent is told to rebase");
}

#[tokio::test]
async fn feedback_on_a_pull_request_whose_worker_is_gone_is_worked_on_that_pull_requests_branch() {
    use tessel_proto::task::TaskAct;
    let d = Daemon::start(&["plain+"]).await;
    let repo = auto_repo(&d);
    git(&repo, &["checkout", "-q", "-b", "tessel/t1-shell"]);
    std::fs::write(repo.join("shell.txt"), "the shell\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "feat: shell"]);
    let shell = git(&repo, &["rev-parse", "HEAD"]);
    git(&repo, &["checkout", "-q", "main"]);
    let (c, _) = d.client().await;
    let Response::Task { task } = c.request(Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: "AppKit shell".into(), spec: String::new(), deps: vec![], parent: None, ready: false, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false }).await.unwrap() else { panic!() };
    let url = "https://github.com/tessel-test/nope/pull/6";
    c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Pr { url: url.into() } }).await.unwrap();

    let feedback = tesseld::prwatch::Feedback { ids: vec!["conflict".into()], text: "It conflicts with main: rebase onto it.".into(), head: "tessel/t1-shell".into(), number: 6 };
    d.running.as_ref().unwrap().hub.send(HubMsg::PrFeedback { task: task.id.clone(), result: Ok(Some(feedback)) }).unwrap();
    let Response::Tasks { tasks } = c.request(Request::TaskList).await.unwrap() else { panic!() };
    let fix = loop {
        let Response::Tasks { tasks } = c.request(Request::TaskList).await.unwrap() else { panic!() };
        if let Some(f) = tasks.into_iter().find(|t| t.title == "Address feedback on PR #6" && t.session.is_some()) {
            break f;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    drop(tasks);
    assert_eq!((fix.land.as_deref(), fix.source.as_deref()), (Some("branch:tessel/t1-shell"), Some(url)), "it knows where it goes before it starts");
    let ws = PathBuf::from(list(&c).await.into_iter().find(|s| Some(s.id) == fix.session).unwrap().cwd);
    assert!(std::process::Command::new("git").arg("-C").arg(&ws).args(["merge-base", "--is-ancestor", &shell, "HEAD"]).status().unwrap().success(), "it starts on the pull request's own branch, not a new one");
}

#[tokio::test]
async fn a_green_pull_request_left_waiting_in_a_repo_that_merges_itself_gets_merged() {
    use tessel_proto::task::{TaskAct, TaskState};
    let d = Daemon::start(&["plain+"]).await;
    let repo = auto_repo(&d);
    let (c, _) = d.client().await;
    let Response::Task { task } = c.request(Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: "Shell".into(), spec: "keep it small".into(), deps: vec![], parent: None, ready: true, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false }).await.unwrap() else { panic!() };
    task_until(&c, &task.id, "proved", |t| t.state == TaskState::Review).await;
    c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Pr { url: "https://github.com/tessel-test/nope/pull/7".into() } }).await.unwrap();
    task_until(&c, &task.id, "checking", |t| t.state == TaskState::Checking).await;
    let hub = d.running.as_ref().unwrap().hub.clone();
    hub.send(HubMsg::Ci { task: task.id.clone(), result: Err("review wanted: GitHub said no".into()), why: String::new() }).unwrap();
    task_until(&c, &task.id, "left waiting as ready", |t| t.state == TaskState::Landed && t.landed.is_none()).await;

    hub.send(HubMsg::Ci { task: task.id.clone(), result: Ok(tesseld::ci::Ci::Passed), why: String::new() }).unwrap();
    task_until(&c, &task.id, "merging", |t| t.notes.iter().any(|n| n.text.contains("merges its own work: merging"))).await;
    hub.send(HubMsg::Ci { task: task.id.clone(), result: Ok(tesseld::ci::Ci::Merged("abc1234".into())), why: String::new() }).unwrap();
    let merged = task_until(&c, &task.id, "merged", |t| t.landed.is_some()).await;
    assert_eq!(merged.landed.as_deref(), Some("abc1234"));
}

#[tokio::test]
async fn a_check_that_fails_on_the_base_too_never_sends_the_work_back() {
    let d = Daemon::start(&["plain"]).await;
    let repo = auto_repo(&d);
    fake_gh(&repo, r#"at="$(git rev-parse --path-format=absolute --git-common-dir)"
case "$*" in
"pr view https"*) cat "$at/pr.json";;
"api repos/acme/shop --jq .default_branch") echo main;;
"api -X GET repos/acme/shop/commits -f sha=feat/ui"*) echo aaa;;
"api -X GET repos/acme/shop/commits -f sha=main"*) printf 'bbb\nccc\n';;
"api -X GET repos/acme/shop/commits/ccc/check-runs -f check_name=audit") echo '{"check_runs":[{"conclusion":"failure","details_url":"https://github.com/acme/shop/actions/runs/5/job/50"}]}';;
"api -X GET repos/acme/shop/commits/"*) echo '{"check_runs":[]}';;
"run view --job 50 "*) printf 'audit\tRun\t2026-01-01T10:00:00.1Z high: parse5 took 3s\n';;
"run view --job 60 "*) printf 'audit\tRun\t2026-01-02T10:00:00.1Z high: parse5 took 4s\n';;
"run view --job 61 "*) printf 'audit\tRun\t2026-01-02T10:00:00.1Z high: parse5 took 4s\naudit\tRun\t2026-01-02T10:00:00.1Z high: left-pad\n';;
*) echo "unexpected: $*" >&2; exit 1;;
esac"#);
    let says = |job: u32, more: &str| std::fs::write(repo.join(".git/pr.json"), format!(r#"{{"state":"OPEN","mergeable":"MERGEABLE","baseRefName":"feat/ui","statusCheckRollup":[{{"name":"audit","status":"COMPLETED","conclusion":"FAILURE","detailsUrl":"https://github.com/acme/shop/actions/runs/6/job/{job}"}}{more}]}}"#)).unwrap();
    use tesseld::ci::{Ci, poll_ours};
    let url = "https://github.com/acme/shop/pull/7";
    says(60, "");
    assert_eq!(poll_ours(&repo, url, &[]).await.unwrap(), (Ci::Passed, vec!["audit".to_owned()]));
    says(60, r#",{"name":"test","status":"IN_PROGRESS","conclusion":""}"#);
    assert_eq!(poll_ours(&repo, url, &[]).await.unwrap().0, Ci::Pending, "what's still running is waited for");
    says(61, "");
    assert!(matches!(poll_ours(&repo, url, &[]).await.unwrap().0, Ci::Failed(f) if f.len() == 1), "a problem only this change has goes back to it");
}

#[tokio::test]
async fn a_round_that_fails_comes_back_with_what_the_final_reviewer_would_have_said_next() {
    let d = Daemon::start(&["plain+"]).await;
    let repo = task_repo(&d, "repo", "[proof]\nverify = \"true\"\nlenses = [\"correctness\"]\n");
    d.backend.reviews.lock().unwrap().extend([
        ("one thing only: correctness".to_owned(), "```json\n[{\"file\":\"b.txt\",\"line\":1,\"severity\":\"block\",\"title\":\"Counts from zero\",\"why\":\"it starts at 0\"}]\n```".to_owned()),
        ("Other reviewers reported".to_owned(), "```json\n[{\"n\":0,\"real\":true}]\n```".to_owned()),
        ("final reviewer".to_owned(), "```json\n{\"decision\": \"change\", \"why\": \"The focus ring is gone.\", \"change\": \"1. Put the ring back.\"}\n```".to_owned()),
    ]);
    let (c, _) = d.client().await;
    let Response::Task { task } = c.request(new_task(&repo, "Count higher", vec![], None)).await.unwrap() else { panic!() };
    let s = task_until(&c, &task.id, "at work", |t| t.session.is_some()).await.session.unwrap();
    commit_in(&c, s, "b.txt").await;
    let back = task_until(&c, &task.id, "sent back", |t| t.notes.iter().any(|n| n.text.contains(": sent back to fix"))).await;
    assert!(back.notes.iter().any(|n| n.text.ends_with("wants more: The focus ring is gone.")), "{:?}", back.notes);
    let written = d.backend.written.lock().unwrap().clone();
    assert!(written.iter().any(|l| l.contains("Counts from zero") && l.contains("Put the ring back")), "one message with all of it");
    assert!(d.backend.asked.lock().unwrap().iter().any(|(q, _)| q.contains("The agent already gets everything below")), "and the reviewer knows what the agent is told already");
}

#[tokio::test]
async fn a_change_you_ask_for_gets_its_own_tries() {
    use tessel_proto::task::TaskAct;
    let d = Daemon::start(&["plain+"]).await;
    let repo = task_repo(&d, "repo", "[proof]\nverify = \"sleep 1 && false\"\nlenses = [\"correctness\"]\n");
    let (c, _) = d.client().await;
    let Response::Task { task } = c.request(new_task(&repo, "Count higher", vec![], None)).await.unwrap() else { panic!() };
    let s = task_until(&c, &task.id, "at work", |t| t.session.is_some()).await.session.unwrap();
    commit_in(&c, s, "b.txt").await;
    task_until(&c, &task.id, "a try used", |t| t.attempts == 1).await;
    c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Change { text: "try it another way".into() } }).await.unwrap();
    let Response::Tasks { tasks } = c.request(Request::TaskList).await.unwrap() else { panic!() };
    let now = tasks.into_iter().find(|t| t.id == task.id).unwrap();
    assert_eq!(now.attempts, 0, "{:?}", now.notes);
}

#[tokio::test]
async fn merging_on_github_finishes_a_task_whether_it_was_ready_or_still_asking() {
    use tessel_proto::task::{TaskAct, TaskState};
    let d = Daemon::start_with(&["plain+"], |c| c.pr_every = Duration::from_millis(80)).await;
    let repo = auto_repo(&d);
    fake_gh(&repo, r#"at="$(git rev-parse --path-format=absolute --git-common-dir)"
case "$*" in
"pr view https://github.com/tessel-test/nope/pull/"*) n="${3##*/}"; cat "$at/pr$n.json";;
*) echo "unexpected: $*" >&2; exit 1;;
esac"#);
    let github = |n: u32, says: &str| std::fs::write(repo.join(format!(".git/pr{n}.json")), says).unwrap();
    let open = r#"{"state":"OPEN","mergeable":"MERGEABLE","statusCheckRollup":[{"name":"test","status":"IN_PROGRESS","conclusion":""}]}"#;
    let (c, _) = d.client().await;
    let hub = d.running.as_ref().unwrap().hub.clone();
    let mut ids = Vec::new();
    for n in [31, 32] {
        github(n, open);
        let Response::Task { task } = c.request(Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: format!("Part {n}"), spec: "keep it small".into(), deps: vec![], parent: None, ready: true, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false }).await.unwrap() else { panic!() };
        task_until(&c, &task.id, "proved", |t| t.state == TaskState::Review).await;
        c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Pr { url: format!("https://github.com/tessel-test/nope/pull/{n}") } }).await.unwrap();
        task_until(&c, &task.id, "checking", |t| t.state == TaskState::Checking).await;
        ids.push(task.id);
    }
    hub.send(HubMsg::Ci { task: ids[0].clone(), result: Err("review wanted: GitHub said no".into()), why: String::new() }).unwrap();
    task_until(&c, &ids[0], "ready to merge", |t| t.state == TaskState::Landed && t.landed.is_none()).await;
    for _ in 0..2 {
        hub.send(HubMsg::Ci { task: ids[1].clone(), result: Ok(tesseld::ci::Ci::Conflicts), why: String::new() }).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let asking = held_with_a_pull_request(&c, &hub, &ids[1]).await;
    assert!(asking.landed.is_none());

    for n in [31, 32] {
        github(n, r#"{"state":"MERGED","mergeCommit":{"oid":"abcdef0123"}}"#);
    }
    for id in &ids {
        let done = task_until(&c, id, "finished by the merge", |t| t.landed.is_some()).await;
        assert_eq!((done.state, done.landed.as_deref(), done.ask.as_deref()), (TaskState::Landed, Some("abcdef0"), None));
    }
}

async fn held_with_a_pull_request(c: &Client, hub: &tokio::sync::mpsc::UnboundedSender<HubMsg>, id: &str) -> tessel_proto::task::Task {
    use tessel_proto::task::TaskState;
    for _ in 0..40 {
        let Response::Tasks { tasks } = c.request(Request::TaskList).await.unwrap() else { panic!() };
        let t = tasks.into_iter().find(|t| t.id == id).unwrap();
        if t.state == TaskState::Review && t.pr.is_some() {
            return t;
        }
        if t.state == TaskState::Checking {
            hub.send(HubMsg::Ci { task: id.to_owned(), result: Ok(tesseld::ci::Ci::Conflicts), why: String::new() }).unwrap();
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    panic!("it never asked");
}

#[tokio::test]
async fn a_task_started_again_carries_on_from_its_branch_under_the_same_name() {
    use tessel_proto::task::TaskAct;
    let d = Daemon::start(&["plain+"]).await;
    let repo = auto_repo(&d);
    let origin = d.cfg.paths.home.join("origin.git");
    git(&d.cfg.paths.home, &["init", "-q", "--bare", origin.to_str().unwrap()]);
    git(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
    git(&repo, &["push", "-q", "origin", "main"]);
    git(&repo, &["checkout", "-q", "-b", "tessel/t9-shell"]);
    std::fs::write(repo.join("half.txt"), "half done\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "feat: half the shell"]);
    let half = git(&repo, &["rev-parse", "HEAD"]);
    git(&repo, &["push", "-q", "origin", "tessel/t9-shell"]);
    git(&repo, &["checkout", "-q", "main"]);
    git(&repo, &["branch", "-q", "-D", "tessel/t9-shell"]);

    let (c, _) = d.client().await;
    let Response::Task { task } = c.request(Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: "AppKit shell".into(), spec: "keep it small".into(), deps: vec![], parent: None, ready: false, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false }).await.unwrap() else { panic!() };
    c.request(Request::TaskEdit { id: task.id.clone(), title: None, spec: None, deps: None, note: None, resume: Some("tessel/t9-shell".into()) }).await.unwrap();
    c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Ready }).await.unwrap();
    let started = task_until(&c, &task.id, "a workspace", |t| t.session.is_some()).await;
    assert_eq!(started.branch.as_deref(), Some("tessel/t9-shell"), "same branch, so landing updates the same pull request");
    let ws = PathBuf::from(list(&c).await.into_iter().find(|s| Some(s.id) == started.session).unwrap().cwd);
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), half, "its work so far is there");
    assert!(d.backend.written.lock().unwrap().iter().any(|l| l.contains("already ran in another sandbox") && l.contains("don't start over")), "and its agent is told to carry on");
}

#[tokio::test]
async fn a_change_to_work_whose_workspace_is_gone_carries_on_from_its_branch() {
    use tessel_proto::task::{TaskAct, TaskState};
    let d = Daemon::start(&["plain+"; 4]).await;
    let repo = auto_repo(&d);
    let origin = d.cfg.paths.home.join("origin.git");
    git(&d.cfg.paths.home, &["init", "-q", "--bare", origin.to_str().unwrap()]);
    git(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
    git(&repo, &["push", "-q", "origin", "main"]);
    let (c, _) = d.client().await;
    let Response::Task { task } = c.request(Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: "Add notes".into(), spec: "keep it small".into(), deps: vec![], parent: None, ready: true, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false }).await.unwrap() else { panic!() };
    let first = task_until(&c, &task.id, "a workspace", |t| t.session.is_some() && t.state == TaskState::Review).await;
    let (session, branch) = (first.session.unwrap(), first.branch.clone().unwrap());
    let ws = PathBuf::from(list(&c).await.into_iter().find(|s| s.id == session).unwrap().cwd);
    std::fs::write(ws.join("notes.txt"), "notes\n").unwrap();
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-q", "-m", "feat: notes"]);
    let done = git(&ws, &["rev-parse", "HEAD"]);
    git(&ws, &["push", "-q", "origin", &branch]);
    c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Drop { why: "not now".into() } }).await.unwrap();
    c.request(Request::SessionDelete { cmd_id: Uuid::new_v4(), session, remove_worktree: true }).await.unwrap();
    if ws.exists() {
        git(&repo, &["worktree", "remove", "--force", ws.to_str().unwrap()]);
    }
    git(&repo, &["worktree", "prune"]);
    git(&repo, &["update-ref", "-d", &format!("refs/heads/{branch}")]);

    c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Change { text: "make the card calmer".into() } }).await.unwrap();
    let again = task_until(&c, &task.id, "a new workspace", |t| t.session.is_some_and(|s| s != session)).await;
    assert_eq!(again.branch.as_deref(), Some(branch.as_str()), "the same branch, so it's the same pull request");
    let ws = PathBuf::from(list(&c).await.into_iter().find(|s| Some(s.id) == again.session).unwrap().cwd);
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), done, "its work so far is there");
    assert!(d.backend.written.lock().unwrap().iter().any(|l| l.contains("make the card calmer") && l.contains("don't start over")), "and its agent is told what to change");
}

#[tokio::test]
async fn work_with_a_long_title_starts_again_beside_what_is_already_there() {
    use tessel_proto::task::{TaskAct, TaskState};
    let d = Daemon::start(&["plain+"; 2]).await;
    let repo = auto_repo(&d);
    let (c, _) = d.client().await;
    let Response::Task { task } = c.request(new_task(&repo, "Build the shared UI library foundation package", vec![], None)).await.unwrap() else { panic!() };
    let first = task_until(&c, &task.id, "a workspace", |t| t.state == TaskState::Review && t.session.is_some()).await;
    c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Drop { why: "not now".into() } }).await.unwrap();
    c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Change { text: "make the card calmer".into() } }).await.unwrap();
    let again = task_until(&c, &task.id, "a new workspace", |t| t.session.is_some_and(|s| Some(s) != first.session)).await;
    assert_ne!(again.branch, first.branch, "a name of its own, not one that's cut back to the same");
}

#[tokio::test]
async fn a_change_while_work_is_being_checked_goes_to_the_agent_that_has_it() {
    use tessel_proto::task::{TaskAct, TaskState};
    let d = Daemon::start(&["plain+"]).await;
    let repo = task_repo(&d, "repo", "[proof]\nverify = \"sleep 2\"\nlenses = [\"correctness\"]\n");
    let (c, _) = d.client().await;
    let Response::Task { task } = c.request(new_task(&repo, "Build the shared UI library foundation package", vec![], None)).await.unwrap() else { panic!() };
    let first = task_until(&c, &task.id, "a workspace", |t| t.state == TaskState::Review && t.session.is_some()).await;
    let ws = PathBuf::from(list(&c).await.into_iter().find(|s| Some(s.id) == first.session).unwrap().cwd);
    std::fs::write(ws.join("n.txt"), "x\n").unwrap();
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-q", "-m", "feat: add n"]);
    c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Change { text: "the change is there now".into() } }).await.unwrap();
    task_until(&c, &task.id, "being checked", |t| t.state == TaskState::Proving).await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Change { text: "make the badge calmer".into() } }).await.unwrap();
    let by = tokio::time::Instant::now() + Duration::from_secs(5);
    while !d.backend.written.lock().unwrap().iter().any(|l| l.contains("make the badge calmer")) {
        assert!(tokio::time::Instant::now() < by, "its agent never heard the change");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let again = task_until(&c, &task.id, "checked again", |t| t.state == TaskState::Proving).await;
    assert_eq!(again.session, first.session, "its own agent, in its own workspace");
    assert_eq!(again.branch, first.branch);
    let log = task_log(&c, Some(&task.id), None).await;
    assert!(!log.iter().any(|e| format!("{e:?}").contains("already exists")), "{log:#?}");
    assert_eq!(log.iter().filter(|e| e.kind == tessel_proto::task::TaskEventKind::Dispatched).count(), 1, "started once: {log:#?}");
}

#[tokio::test]
async fn a_task_whose_branch_never_reached_github_starts_fresh_instead_of_failing() {
    use tessel_proto::task::{TaskAct, TaskState};
    let d = Daemon::start(&["plain+"]).await;
    let repo = auto_repo(&d);
    let origin = d.cfg.paths.home.join("origin.git");
    git(&d.cfg.paths.home, &["init", "-q", "--bare", origin.to_str().unwrap()]);
    git(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
    git(&repo, &["push", "-q", "origin", "main"]);
    let main = git(&repo, &["rev-parse", "HEAD"]);
    let (c, _) = d.client().await;
    let Response::Task { task } = c.request(Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: "YAML editor".into(), spec: "keep it small".into(), deps: vec![], parent: None, ready: false, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false }).await.unwrap() else { panic!() };
    c.request(Request::TaskEdit { id: task.id.clone(), title: None, spec: None, deps: None, note: None, resume: Some("tessel/t8dd56-land-the-yaml-editor".into()) }).await.unwrap();
    c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Ready }).await.unwrap();
    let started = task_until(&c, &task.id, "a workspace", |t| t.session.is_some() || t.state == TaskState::Review).await;
    assert!(started.session.is_some(), "it got a workspace: {:?}", started.notes);
    let ws = PathBuf::from(list(&c).await.into_iter().find(|s| Some(s.id) == started.session).unwrap().cwd);
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), main, "from main, since the old branch is nowhere");
}

#[tokio::test]
async fn in_a_repo_that_makes_its_own_calls_a_dropped_dependency_doesnt_park_what_waited_on_it() {
    use tessel_proto::task::{TaskAct, TaskState};
    let d = Daemon::start(&["plain+"]).await;
    let repo = auto_repo(&d);
    std::fs::write(repo.join(".tessel/settings.toml"), "[factory]\nmerge = \"auto\"\nrisky = \"auto\"\ndecide = \"self\"\n\n[proof]\nverify = \"true\"\nlenses = [\"correctness\"]\n").unwrap();
    git(&repo, &["commit", "-qam", "chore: decide"]);
    let (c, _) = d.client().await;
    let make = |title: &str, deps: Vec<String>, ready: bool| Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: title.into(), spec: String::new(), deps, parent: None, ready, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false };
    let Response::Task { task: first } = c.request(make("Land scale", vec![], false)).await.unwrap() else { panic!() };
    let Response::Task { task: next } = c.request(make("Land metrics", vec![first.id.clone()], true)).await.unwrap() else { panic!() };
    c.request(Request::TaskAct { id: first.id.clone(), act: TaskAct::Drop { why: String::new() } }).await.unwrap();
    let moved = task_until(&c, &next.id, "carries on", |t| t.state != TaskState::Ready || t.notes.iter().any(|n| n.text.contains("was dropped"))).await;
    assert_ne!(moved.state, TaskState::Draft, "nobody is there to start it again: {:?}", moved.notes);
}

#[tokio::test]
async fn a_repo_whose_work_stops_moving_gets_its_factory_agent_and_you_hear_about_it() {
    let sent: Arc<std::sync::Mutex<Vec<(String, String)>>> = Arc::default();
    let log = sent.clone();
    let api: Arc<dyn tesseld::slack::Api> = Arc::new(move |method: &str, params: &[(&str, String)]| {
        let text = params.iter().find(|(k, _)| *k == "text").map(|(_, v)| v.clone()).unwrap_or_default();
        log.lock().unwrap().push((method.to_owned(), text));
        Ok(serde_json::json!({"ok": true, "channel": {"id": "D1"}}))
    });
    let d = Daemon::start_with(&["plain+"], move |cfg| {
        cfg.slack = Some(api);
        cfg.stall = Duration::from_millis(300);
    })
    .await;
    std::fs::write(d.cfg.paths.home.join("profile.json"), r#"{"slack_askers": ["U0SEB"]}"#).unwrap();
    let repo = auto_repo(&d);
    std::fs::write(repo.join(".tessel/settings.toml"), "[factory]\nmerge = \"auto\"\ndecide = \"self\"\n\n[proof]\nverify = \"true\"\n").unwrap();
    git(&repo, &["commit", "-qam", "chore: decide"]);
    let (c, _) = d.client().await;
    let make = |title: &str, deps: Vec<String>, ready: bool| Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: title.into(), spec: String::new(), deps, parent: None, ready, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false };
    let Response::Task { task: stuck } = c.request(make("Land scale, restart, delete (PR #24)", vec![], false)).await.unwrap() else { panic!() };
    c.request(make("Land metrics", vec![stuck.id.clone()], true)).await.unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !d.backend.written.lock().unwrap().iter().any(|l| l.contains("stopped moving")) {
        assert!(tokio::time::Instant::now() < deadline, "its factory agent never heard");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(d.backend.written.lock().unwrap().iter().any(|l| l.contains("stopped moving") && l.contains("waits on") && l.contains("Don't ask")), "it gets the board and what to do");
    while !sent.lock().unwrap().iter().any(|(m, _)| m == "chat.postMessage") {
        assert!(tokio::time::Instant::now() < deadline, "nobody was told");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(sent.lock().unwrap().iter().any(|(m, t)| m == "chat.postMessage" && t.contains("stopped moving")));
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(d.backend.written.lock().unwrap().iter().filter(|l| l.contains("stopped moving")).count(), 1, "once, not every tick");
}

#[tokio::test]
async fn every_agent_in_every_repo_hears_how_the_person_wants_things_and_the_factory_can_add_to_it() {
    let d = Daemon::start(&["plain+"]).await;
    let repo = auto_repo(&d);
    let (c, _) = d.client().await;
    assert_eq!(c.request(Request::Remember { text: "Look like Linear, not Apple Music.".into() }).await.unwrap(), Response::Ack);
    let Response::Task { task } = c.request(Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: "Overview screen".into(), spec: "keep it small".into(), deps: vec![], parent: None, ready: true, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false }).await.unwrap() else { panic!() };
    task_until(&c, &task.id, "started", |t| t.session.is_some()).await;
    assert!(d.backend.written.lock().unwrap().iter().any(|l| l.contains("Overview screen") && l.contains("Look like Linear, not Apple Music.")), "a new repo's agent already knows it");
}

#[tokio::test]
async fn a_repo_that_makes_its_own_calls_merges_on_tessels_proof_when_github_runs_nothing() {
    use tessel_proto::task::{TaskAct, TaskState};
    let d = Daemon::start(&["plain+"]).await;
    let repo = auto_repo(&d);
    std::fs::write(repo.join(".tessel/settings.toml"), "[factory]\nmerge = \"auto\"\nrisky = \"auto\"\ndecide = \"self\"\n\n[proof]\nverify = \"true\"\nlenses = [\"correctness\"]\n").unwrap();
    git(&repo, &["commit", "-qam", "chore: decide"]);
    let (c, _) = d.client().await;
    let Response::Task { task } = c.request(Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: "Overview".into(), spec: "keep it small".into(), deps: vec![], parent: None, ready: true, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false }).await.unwrap() else { panic!() };
    task_until(&c, &task.id, "proved", |t| t.state == TaskState::Review).await;
    c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Pr { url: "https://github.com/tessel-test/nope/pull/40".into() } }).await.unwrap();
    task_until(&c, &task.id, "checking", |t| t.state == TaskState::Checking).await;
    let hub = d.running.as_ref().unwrap().hub.clone();
    hub.send(HubMsg::Ci { task: task.id.clone(), result: Err("review wanted: GitHub said no".into()), why: String::new() }).unwrap();
    task_until(&c, &task.id, "left as ready", |t| t.state == TaskState::Landed && t.landed.is_none()).await;
    hub.send(HubMsg::Ci { task: task.id.clone(), result: Ok(tesseld::ci::Ci::NoChecks), why: String::new() }).unwrap();
    task_until(&c, &task.id, "merging on its own proof", |t| t.notes.iter().any(|n| n.text.starts_with("GitHub runs no checks here"))).await;
}

#[tokio::test]
async fn the_branch_a_task_records_is_the_one_its_workspace_really_got_however_long_the_title() {
    let d = Daemon::start(&["plain+"]).await;
    let repo = auto_repo(&d);
    let (c, _) = d.client().await;
    let Response::Task { task } = c.request(Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: "Gate: gpui hello window + headless shots.sh against the seeded harness".into(), spec: "keep it small".into(), deps: vec![], parent: None, ready: true, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false }).await.unwrap() else { panic!() };
    let started = task_until(&c, &task.id, "a workspace", |t| t.session.is_some()).await;
    let ws = PathBuf::from(list(&c).await.into_iter().find(|s| Some(s.id) == started.session).unwrap().cwd);
    assert_eq!(started.branch.as_deref(), Some(git(&ws, &["rev-parse", "--abbrev-ref", "HEAD"]).as_str()), "a replacement can only carry on from a branch that exists");
}

#[tokio::test]
async fn what_you_turn_down_reaches_the_next_agent_and_what_an_agent_says_doesnt() {
    use tessel_proto::task::TaskAct;
    let d = Daemon::start(&["plain+"]).await;
    let repo = auto_repo(&d);
    let (you, _) = d.client().await;
    let (agent, _, _) = Client::connect(&d.cfg.paths.socket(), "tesselctl-mcp").await.unwrap();
    let make = |title: &str, ready: bool| Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: title.into(), spec: String::new(), deps: vec![], parent: None, ready, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false };
    for (c, title, why) in [(&you, "List the pods", "too many columns"), (&agent, "Tidy the list", "it repeats another task")] {
        let Response::Task { task } = c.request(make(title, false)).await.unwrap() else { panic!() };
        c.request(Request::TaskAct { id: task.id, act: TaskAct::Drop { why: why.into() } }).await.unwrap();
    }
    let Response::Task { task: next } = you.request(make("Show a pod", true)).await.unwrap() else { panic!() };
    let started = task_until(&you, &next.id, "an agent", |t| t.session.is_some()).await.session.unwrap();
    until(&you, started, "its prompt", |s| s.last_seq > 0).await;
    let told = snapshot(&you, started).await.items.iter().find_map(|i| match &i.body { ItemBody::User { text, .. } => Some(text.clone()), _ => None }).unwrap();
    assert!(told.contains("Dropped “List the pods”: too many columns"), "{told}");
    assert!(!told.contains("it repeats another task"), "{told}");
}

#[tokio::test]
async fn a_goal_s_lessons_are_its_own_steps_and_no_other_task_s() {
    use tessel_proto::task::TaskAct;
    let d = Daemon::start(&["plain"]).await;
    let (you, _) = d.client().await;
    let make = |title: &str, parent: Option<String>| Request::TaskCreate { about: String::new(), repo: d.cwd(), title: title.into(), spec: String::new(), deps: vec![], parent, ready: false, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false };
    let Response::Task { task: goal } = you.request(make("An app for logs", None)).await.unwrap() else { panic!() };
    for (title, parent, why) in [("List the pods", Some(goal.id.clone()), "too many columns"), ("Something else", None, "not now")] {
        let Response::Task { task } = you.request(make(title, parent)).await.unwrap() else { panic!() };
        you.request(Request::TaskAct { id: task.id, act: TaskAct::Drop { why: why.into() } }).await.unwrap();
    }
    let Response::Lessons { lessons } = you.request(Request::Lessons { task: goal.id }).await.unwrap() else { panic!() };
    assert_eq!(lessons.iter().map(|l| (l.title.as_str(), l.why.as_str(), l.dropped)).collect::<Vec<_>>(), [("List the pods", "too many columns", true)]);
}

#[tokio::test]
async fn past_the_weekly_cap_nothing_new_starts_until_theres_room() {
    use tessel_proto::task::TaskState;
    let mut d = Daemon::start(&["plain+"]).await;
    let resets = (now_ms() / 1000) as i64 + 86_400;
    std::fs::write(d.cfg.paths.home.join("usage.json"), format!(r#"[{{"name":"seven_day","used":0.61,"resets_at":{resets},"status":"allowed"}}]"#)).unwrap();
    d.stop().await;
    d.boot(&["plain+"]).await;
    let repo = auto_repo(&d);
    let (c, _) = d.client().await;
    let set = |cap: u32| Request::SetSettings { patch: serde_json::json!({"week_cap": cap}) };
    assert!(c.request(set(140)).await.is_err(), "a percent");
    c.request(set(60)).await.unwrap();
    let make = Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: "Count higher".into(), spec: String::new(), deps: vec![], parent: None, ready: true, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false };
    let Response::Task { task } = c.request(make).await.unwrap() else { panic!() };
    tokio::time::sleep(Duration::from_millis(600)).await;
    let waits = task_until(&c, &task.id, "waits", |t| t.state == TaskState::Ready).await;
    assert!(waits.session.is_none());
    c.request(set(80)).await.unwrap();
    task_until(&c, &task.id, "starts once there's room", |t| t.session.is_some()).await;
}

#[tokio::test]
async fn a_far_client_gets_big_answers_packed_and_reads_them_the_same() {
    use tessel_proto::frame::KIND_JSON;
    use tokio::{io::AsyncWriteExt, net::UnixStream};
    let d = Daemon::start(&["plain"]).await;
    let (near, _) = d.client().await;
    let spec = "What the person asked for, in full. ".repeat(6000);
    near.request(Request::TaskCreate { about: String::new(), repo: d.cwd(), title: "Long".into(), spec: spec.clone(), deps: vec![], parent: None, ready: false, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false }).await.unwrap();
    let (far, _ev, _) = Client::over(UnixStream::connect(d.cfg.paths.socket()).await.unwrap(), "far").await.unwrap();
    let Response::Tasks { tasks } = far.request(Request::TaskList).await.unwrap() else { panic!() };
    assert_eq!(tasks[0].spec.trim(), spec.trim());

    let mut raw = UnixStream::connect(d.cfg.paths.socket()).await.unwrap();
    for (id, req) in [(1, Request::Hello { proto_major: PROTO_MAJOR, proto_minor: PROTO_MINOR, build: "t".into(), client: "raw".into(), auth: None, packs: true }), (2, Request::TaskList)] {
        let json = serde_json::to_vec(&Envelope::Req { id, req }).unwrap();
        raw.write_all(&frame::encode(KIND_JSON, &json).unwrap()).await.unwrap();
    }
    let mut dec = frame::Decoder::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut kinds = Vec::new();
    while !kinds.iter().any(|(k, _)| *k == frame::KIND_PACKED) {
        let n = tokio::time::timeout(Duration::from_secs(5), tokio::io::AsyncReadExt::read(&mut raw, &mut buf)).await.unwrap().unwrap();
        dec.push(&buf[..n]);
        while let Some(f) = dec.next_frame().unwrap() {
            kinds.push((f.kind, f.payload.len()));
        }
    }
    assert!(kinds.last().unwrap().1 * 10 < spec.len(), "{kinds:?}");
}

struct FakeCalendar {
    link: String,
    said: Arc<std::sync::Mutex<(u16, String)>>,
    heads: Arc<std::sync::Mutex<Vec<String>>>,
}

async fn fake_calendar(status: u16, body: String) -> FakeCalendar {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let link = format!("http://{}/private-secret/basic.ics", listener.local_addr().unwrap());
    let said = Arc::new(std::sync::Mutex::new((status, body)));
    let heads: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let (now, log) = (said.clone(), heads.clone());
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let mut got = Vec::new();
            let mut buf = [0u8; 2048];
            while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                match s.read(&mut buf).await {
                    Ok(n) if n > 0 => got.extend_from_slice(&buf[..n]),
                    _ => break,
                }
            }
            let head = String::from_utf8_lossy(&got).to_ascii_lowercase();
            log.lock().unwrap().push(head.clone());
            let (status, body) = now.lock().unwrap().clone();
            let tag = format!("\"{}-{}\"", body.len(), status);
            let answer = if status == 200 && head.contains(&format!("if-none-match: {tag}")) {
                "HTTP/1.1 304 Not Modified\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_owned()
            } else {
                format!("HTTP/1.1 {status} X\r\netag: {tag}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len())
            };
            let _ = s.write_all(answer.as_bytes()).await;
        }
    });
    FakeCalendar { link, said, heads }
}

fn utc_stamp(secs: i64) -> String {
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    format!("{:04}{m:02}{d:02}T{:02}{:02}{:02}Z", yoe + era * 400 + i64::from(m <= 2), rest / 3600, rest / 60 % 60, rest % 60)
}

fn event(title: &str, from: i64, to: i64, more: &str) -> String {
    format!("BEGIN:VEVENT\r\nUID:{title}\r\nSUMMARY:{title}\r\nDTSTART:{}\r\nDTEND:{}\r\n{more}END:VEVENT\r\n", utc_stamp(from), utc_stamp(to))
}

fn calendar_of(events: &[String]) -> String {
    format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{}END:VCALENDAR\r\n", events.concat())
}

fn secs_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
}

async fn calendar_until(c: &Client, what: &str, pred: impl Fn(&tessel_proto::calendar::Calendar) -> bool) -> tessel_proto::calendar::Calendar {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let Response::Calendar { calendar } = c.request(Request::Calendar).await.unwrap() else { panic!() };
        if pred(&calendar) {
            return calendar;
        }
        assert!(tokio::time::Instant::now() < deadline, "{what}: {calendar:?}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

#[tokio::test]
async fn the_calendar_reaches_clients_and_a_broken_link_says_so_once() {
    let now = secs_now();
    let web = fake_calendar(200, calendar_of(&[event("Design review", now - 600, now + 600, "")])).await;
    let link = web.link.clone();
    let d = Daemon::start_with(&["plain"], move |cfg| {
        cfg.calendar = Some(link);
        cfg.calendar_every = Duration::from_millis(100);
    })
    .await;
    let (c, mut ev) = d.client().await;
    let got = calendar_until(&c, "never read", |c| !c.events.is_empty()).await;
    assert!(got.connected && got.error.is_none());
    assert_eq!(got.events[0].title, "Design review");
    assert!(got.events[0].on_now(now as u64 * 1000));

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !web.heads.lock().unwrap().iter().any(|h| h.contains("if-none-match")) {
        assert!(tokio::time::Instant::now() < deadline, "it asks only for what changed");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    *web.said.lock().unwrap() = (200, calendar_of(&[event("Design review", now - 600, now + 600, ""), event("Lunch", now + 3600, now + 7200, "")]));
    let told = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Event::Calendar { calendar } = ev.recv().await.unwrap()
                && calendar.events.len() == 2
            {
                return calendar;
            }
        }
    })
    .await
    .expect("clients hear when it changes");
    assert_eq!(told.events[1].title, "Lunch");

    *web.said.lock().unwrap() = (404, "gone".into());
    let broken = calendar_until(&c, "no error", |c| c.error.is_some()).await;
    let why = broken.error.unwrap();
    assert!(why.contains("127.0.0.1") && !why.contains("private-secret"), "{why}");
    assert_eq!(broken.events.len(), 2, "what was read before stays");
    assert_eq!(list(&c).await.len(), 0, "and the rest works");
}

#[tokio::test]
async fn a_link_that_leads_nowhere_or_to_a_web_page_gives_a_plain_message() {
    let web = fake_calendar(200, "<!doctype html><title>Sign in</title>".into()).await;
    let gone = {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        format!("http://{}/private-secret/basic.ics", l.local_addr().unwrap())
    };
    for (link, said) in [(web.link.clone(), "That link doesn't lead to a calendar"), (gone, "Couldn't reach 127.0.0.1")] {
        let d = Daemon::start_with(&["plain"], move |cfg| cfg.calendar = Some(link)).await;
        let (c, _) = d.client().await;
        let got = calendar_until(&c, "no error", |c| c.error.is_some()).await;
        assert_eq!(got.error.as_deref(), Some(said));
        assert!(got.connected && got.events.is_empty());
    }
}

#[tokio::test]
async fn a_calendar_link_that_is_not_https_or_webcal_is_refused_before_it_is_kept() {
    let d = Daemon::start(&["plain"]).await;
    let (c, _) = d.client().await;
    let key = tessel_proto::keys::KeyInfo { name: "calendar".into(), ..Default::default() };
    for value in [Some("http://cal.example.com/private-secret/me.ics".to_owned()), None] {
        let e = c.request(Request::KeySet { key: key.clone(), value }).await.unwrap_err().to_string();
        assert!(e.contains("https:// or webcal://") && !e.contains("private-secret"), "{e}");
    }
    let Response::Calendar { calendar } = c.request(Request::Calendar).await.unwrap() else { panic!() };
    assert!(!calendar.connected);
    assert!(!d.cfg.paths.home.join("keys.toml").exists());
}

async fn stopped_repos(events: Vec<String>) -> (Daemon, Client, Arc<std::sync::Mutex<Vec<String>>>, Vec<Vec<String>>) {
    let sent: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let log = sent.clone();
    let api: Arc<dyn tesseld::slack::Api> = Arc::new(move |method: &str, params: &[(&str, String)]| {
        if method == "chat.postMessage" {
            log.lock().unwrap().push(params.iter().find(|(k, _)| *k == "text").map(|(_, v)| v.clone()).unwrap_or_default());
        }
        Ok(serde_json::json!({"ok": true, "channel": {"id": "D1"}}))
    });
    let web = fake_calendar(200, calendar_of(&events)).await;
    let d = Daemon::start_with(&["plain+"], move |cfg| {
        cfg.slack = Some(api);
        cfg.calendar = Some(web.link);
        cfg.stall = Duration::from_millis(300);
    })
    .await;
    std::fs::write(d.cfg.paths.home.join("profile.json"), r#"{"slack_askers": ["U0SEB"]}"#).unwrap();
    let (c, _) = d.client().await;
    calendar_until(&c, "never read", |c| c.events.len() == events.len()).await;
    let mut ids = Vec::new();
    for name in ["shop", "till"] {
        let repo = d.cfg.paths.home.join(name);
        std::fs::create_dir_all(repo.join(".tessel")).unwrap();
        std::fs::write(repo.join(".tessel/settings.toml"), "[factory]\nmerge = \"auto\"\ndecide = \"self\"\n\n[proof]\nverify = \"true\"\n").unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["add", "."]);
        git(&repo, &["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "chore: start"]);
        let make = |title: &str, deps: Vec<String>, ready: bool| Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: title.into(), spec: String::new(), deps, parent: None, ready, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false };
        let Response::Task { task: first } = c.request(make("Land scale", vec![], false)).await.unwrap() else { panic!() };
        let Response::Task { task: next } = c.request(make("Land metrics", vec![first.id.clone()], true)).await.unwrap() else { panic!() };
        ids.push(vec![next.id, first.id]);
    }
    let held = d.cfg.paths.home.join("held-pings.json");
    let both = |t: String| t.contains("shop stopped") && t.contains("till stopped");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while sent.lock().unwrap().len() < 2 && !std::fs::read_to_string(&held).is_ok_and(both) {
        assert!(tokio::time::Instant::now() < deadline, "nothing stopped: {:?}", std::fs::read_to_string(&held));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    (d, c, sent, ids)
}

#[tokio::test]
async fn slack_messages_wait_for_the_meeting_to_end_then_go_out_together() {
    let now = secs_now();
    let ends = now + 9;
    let (_d, _c, sent, _) = stopped_repos(vec![event("Planning", now - 600, ends, "")]).await;
    assert!(secs_now() < ends, "the meeting outlasted the setup");
    assert!(sent.lock().unwrap().is_empty(), "nothing goes out in a meeting: {:?}", sent.lock().unwrap());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while sent.lock().unwrap().is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "it never went out");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(secs_now() >= ends);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let sent = sent.lock().unwrap();
    assert_eq!(sent.len(), 1, "together: {sent:?}");
    assert!(sent[0].contains("shop stopped moving") && sent[0].contains("till stopped moving"), "{sent:?}");
}

#[tokio::test]
async fn what_was_settled_during_the_meeting_is_not_sent_after_it() {
    let now = secs_now();
    let ends = now + 9;
    let (d, c, sent, ids) = stopped_repos(vec![event("Planning", now - 600, ends, "")]).await;
    for id in &ids[0] {
        c.request(Request::TaskAct { id: id.clone(), act: tessel_proto::task::TaskAct::Drop { why: String::new() } }).await.unwrap();
    }
    assert!(secs_now() < ends, "the meeting outlasted the setup");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while sent.lock().unwrap().is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "it never went out");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let sent = sent.lock().unwrap();
    assert!(sent.len() == 1 && sent[0].contains("till stopped moving") && !sent[0].contains("shop stopped"), "{sent:?}");
    assert!(!d.cfg.paths.home.join("held-pings.json").exists());
}

#[tokio::test]
async fn free_and_all_day_events_hold_nothing_back() {
    let now = secs_now();
    let day = |s: i64| utc_stamp(s)[..8].to_owned();
    let trip = format!("BEGIN:VEVENT\r\nUID:trip\r\nSUMMARY:Trip\r\nDTSTART;VALUE=DATE:{}\r\nDTEND;VALUE=DATE:{}\r\nEND:VEVENT\r\n", day(now - 86_400), day(now + 2 * 86_400));
    let (_d, _c, sent, _) = stopped_repos(vec![event("Focus", now - 600, now + 600, "TRANSP:TRANSPARENT\r\n"), trip]).await;
    assert_eq!(sent.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_client_in_a_process_of_its_own() {
    let Ok(ask) = std::env::var("TESSEL_TEST_ASK") else { return };
    let ask: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(ask).unwrap()).unwrap();
    let (c, mut ev, _) = Client::connect(Path::new(ask["socket"].as_str().unwrap()), ask["as"].as_str().unwrap()).await.unwrap();
    if let Some(reqs) = ask["reqs"].as_array() {
        let mut said = Vec::new();
        for req in reqs {
            said.push(match tokio::time::timeout(Duration::from_secs(5), c.request(serde_json::from_value(req.clone()).unwrap())).await {
                Ok(Ok(r)) => serde_json::json!({"yes": r}),
                Ok(Err(e)) => serde_json::json!({"no": e.to_string()}),
                Err(_) => serde_json::json!({"yes": "it went ahead and waits"}),
            });
        }
        let mut heard = Vec::new();
        let until = tokio::time::Instant::now() + Duration::from_millis(ask["listen_ms"].as_u64().unwrap_or(0));
        while let Ok(Some(e)) = tokio::time::timeout_at(until, ev.recv()).await {
            heard.extend(serde_json::to_value(e));
        }
        let out = ask["out"].as_str().unwrap();
        std::fs::write(format!("{out}.part"), serde_json::json!({"said": said, "heard": heard}).to_string()).unwrap();
        std::fs::rename(format!("{out}.part"), out).unwrap();
        return;
    }
    let req: Request = serde_json::from_value(ask["req"].clone()).unwrap();
    if let Request::TermInput { term, text } = &req {
        c.send_term_input(*term, text.as_bytes()).unwrap();
    }
    let said = match c.request(req).await {
        Ok(_) => "yes".to_owned(),
        Err(e) => e.to_string(),
    };
    let out = ask["out"].as_str().unwrap();
    std::fs::write(format!("{out}.part"), said).unwrap();
    std::fs::rename(format!("{out}.part"), out).unwrap();
}

fn asks(d: &Daemon, name: &str, req: &Request) -> (String, PathBuf) {
    asks_as(&d.cfg.paths, "tesselctl-agent", name, req)
}

fn asks_as(paths: &Paths, client: &str, name: &str, req: &Request) -> (String, PathBuf) {
    let (ask, out) = (paths.home.join(format!("{name}.ask")), paths.home.join(format!("{name}.out")));
    let body = serde_json::json!({"socket": paths.socket(), "as": client, "req": req, "out": out});
    std::fs::write(&ask, body.to_string()).unwrap();
    let me = std::env::current_exe().unwrap();
    (format!("TESSEL_TEST_ASK='{}' '{}' --exact a_client_in_a_process_of_its_own", ask.display(), me.display()), out)
}

async fn said_in(out: &Path) -> String {
    for _ in 0..600 {
        if let Ok(said) = std::fs::read_to_string(out) {
            return said;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("it never answered in {}: {}", out.display(), std::fs::read_to_string(format!("{}.log", out.display())).unwrap_or_default());
}

async fn asked(c: &Client, s: SessionId) -> PermissionRequest {
    until(c, s, "asks", |s| wants(s) == Some(AttentionReason::NeedsPermission)).await;
    snapshot(c, s).await.pending[0].clone()
}

async fn allowed(c: &Client, repo: Option<String>) -> Vec<Allowed> {
    match c.request(Request::AllowedList { repo }).await.unwrap() {
        Response::Allowed { allowed } => allowed,
        other => panic!("{other:?}"),
    }
}

fn told_allowed(d: &Daemon) -> Vec<Vec<String>> {
    d.written()
        .iter()
        .filter_map(|w| w["request"]["settings"]["permissions"]["allow"].as_array().cloned())
        .map(|a| a.iter().map(|r| r.as_str().unwrap().to_owned()).collect())
        .collect()
}

const SLEEPS: &str = "python3 -c 'import time; time.sleep(40)'";
const SLEEPS_WRITTEN: &str = r"Bash(python3 -c 'import time; time.sleep\(40\)')";

#[tokio::test]
async fn a_command_can_be_allowed_for_good_in_one_repository_and_asked_about_again() {
    let mut d = Daemon::start(&["interrupt", "plain", "plain"]).await;
    let (c, _) = d.client().await;
    let (repo, inside, other) = (d.cfg.paths.home.join("repo"), d.cfg.paths.home.join("repo/web"), d.cfg.paths.home.join("other"));
    for dir in [&inside, &other] {
        std::fs::create_dir_all(dir).unwrap();
    }
    for dir in [&repo, &other] {
        assert!(std::process::Command::new("git").args(["init", "-q"]).current_dir(dir).status().unwrap().success());
    }
    let path = |p: &Path| p.to_string_lossy().into_owned();
    let s = create(&c, &path(&repo), Some("sleep")).await;
    let request = asked(&c, s.id).await;
    let rule = AllowRule { tool: "Bash".into(), rule: SLEEPS.into() };
    assert_eq!(request.always, std::slice::from_ref(&rule));
    let always = |rules: Vec<AllowRule>| Request::PermissionAlways { cmd_id: Uuid::new_v4(), session: s.id, request_id: request.request_id.clone(), rules };

    for wrong in [vec![], vec![AllowRule { tool: "Bash".into(), rule: "python3 *".into() }], vec![rule.clone(), AllowRule { tool: "Bash".into(), rule: "*".into() }]] {
        assert!(c.request(always(wrong)).await.unwrap_err().to_string().contains("isn't what this request offers"));
    }
    assert!(allowed(&c, None).await.is_empty() && told_allowed(&d).is_empty());

    assert_eq!(c.request(always(vec![rule.clone()])).await.unwrap(), Response::Ack);
    assert_eq!(c.request(always(vec![rule.clone()])).await.unwrap(), Response::Ack, "a resend is harmless");
    assert!(snapshot(&c, s.id).await.pending.is_empty());
    assert_eq!(told_allowed(&d), [[SLEEPS_WRITTEN]]);
    let answers = d.written().iter().filter(|w| w["response"]["response"]["behavior"] == "allow").count();
    assert_eq!(answers, 1);
    let kept = allowed(&c, None).await;
    assert_eq!(kept.iter().map(|a| a.rule.clone()).collect::<Vec<_>>(), [rule]);
    assert_eq!(allowed(&c, Some(path(&inside))).await, kept, "asked from inside the repository");
    assert!(allowed(&c, Some(path(&other))).await.is_empty());

    d.stop().await;
    d.boot(&["plain", "plain"]).await;
    let (c, _) = d.client().await;
    assert_eq!(allowed(&c, None).await, kept, "kept through a restart");
    let elsewhere = create(&c, &path(&other), Some("hi")).await;
    until(&c, elsewhere.id, "done", |s| s.run_state == RunState::Idle && s.cost_usd > 0.0).await;
    assert!(told_allowed(&d).is_empty(), "another repository's agent isn't told");
    let again = create(&c, &path(&inside), Some("hi")).await;
    until(&c, again.id, "done", |s| s.run_state == RunState::Idle && s.cost_usd > 0.0).await;
    assert_eq!(told_allowed(&d), [[SLEEPS_WRITTEN]], "a new agent in the repository is");

    let left = c.request(Request::AllowedRemove { cmd_id: Uuid::new_v4(), id: kept[0].id.clone() }).await.unwrap();
    assert_eq!(left, Response::Allowed { allowed: vec![] });
    assert_eq!(told_allowed(&d), [vec![SLEEPS_WRITTEN.to_owned()], vec![]], "and the running one is told it's gone");
    d.stop().await;
}

#[tokio::test]
async fn a_request_for_more_than_a_command_is_only_allowed_once() {
    let mut d = Daemon::start(&["perm_allow"]).await;
    let (c, _) = d.client().await;
    let s = create(&c, &d.cwd(), Some("please write the file")).await;
    let request = asked(&c, s.id).await;
    assert!(!request.suggestions.is_empty() && request.always.is_empty());
    let rules = vec![AllowRule { tool: "Bash".into(), rule: "ls".into() }];
    let refused = c.request(Request::PermissionAlways { cmd_id: Uuid::new_v4(), session: s.id, request_id: request.request_id, rules }).await.unwrap_err();
    assert!(refused.to_string().contains("only be allowed once"), "{refused}");
    d.stop().await;
}

#[tokio::test]
async fn an_agent_cant_allow_itself_anything_for_good() {
    let mut d = Daemon::start(&["interrupt"]).await;
    let (c, _) = d.client().await;
    let s = create(&c, &d.cwd(), Some("sleep")).await;
    let request = asked(&c, s.id).await;
    let always = Request::PermissionAlways { cmd_id: Uuid::new_v4(), session: s.id, request_id: request.request_id.clone(), rules: request.always.clone() };
    let only = "only a person can change";

    let (tools, _ev, _) = Client::connect(&d.cfg.paths.socket(), "tesselctl-mcp").await.unwrap();
    assert!(tools.request(always.clone()).await.unwrap_err().to_string().contains(only), "its tools");

    let (named, _ev, _) = Client::connect(&d.cfg.paths.socket(), "tesselctl-agent").await.unwrap();
    assert!(named.request(always.clone()).await.unwrap_err().to_string().contains(only), "one that says so itself");

    let (near, far) = tokio::io::duplex(64 * 1024);
    assert!(tesseld::server::serve_stream(far, None, &d.running.as_ref().unwrap().hub));
    let (nobody, _ev, _) = Client::over(near, "tesselctl").await.unwrap();
    assert!(nobody.request(always.clone()).await.unwrap_err().to_string().contains(only), "someone who can't be told");

    let (line, out) = asks(&d, "child", &always);
    assert!(tokio::process::Command::new("/bin/sh").args(["-c", &line]).stdout(std::process::Stdio::null()).status().await.unwrap().success());
    assert!(said_in(&out).await.contains(only), "a command it runs");

    let open = |command: Vec<String>| Request::TermOpen { session: Some(s.id), cwd: Some(d.cwd()), command, cols: 80, rows: 24, agent: false };
    let (line, out) = asks(&d, "script", &always);
    c.request(open(vec![line])).await.unwrap();
    assert!(said_in(&out).await.contains(only), "a script in a terminal");

    let Response::Term { info } = c.request(open(vec![])).await.unwrap() else { panic!() };
    let (line, out) = asks(&d, "typed", &always);
    tools.request(Request::TermInput { term: info.id, text: format!("{line}\r") }).await.unwrap();
    assert!(said_in(&out).await.contains(only), "typed into the person's own terminal");
    assert!(allowed(&c, None).await.is_empty() && told_allowed(&d).is_empty());
    assert_eq!(snapshot(&c, s.id).await.pending.len(), 1);

    let Response::Term { info } = c.request(open(vec![])).await.unwrap() else { panic!() };
    let (line, out) = asks(&d, "person", &always);
    c.request(Request::TermInput { term: info.id, text: format!("{line}\r") }).await.unwrap();
    assert_eq!(said_in(&out).await, "yes", "the person, in a terminal of their own");
    let kept = allowed(&c, None).await;
    assert_eq!(kept.len(), 1);
    let gone = tools.request(Request::AllowedRemove { cmd_id: Uuid::new_v4(), id: kept[0].id.clone() }).await;
    assert!(gone.unwrap_err().to_string().contains(only));
    d.stop().await;
}

fn fake_gh(repo: &Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    static ON_PATH: std::sync::Once = std::sync::Once::new();
    let install = |at: &Path, text: &str| {
        std::fs::write(at, text).unwrap();
        std::fs::set_permissions(at, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    ON_PATH.call_once(|| {
        let bin = std::env::temp_dir().join(format!("tessel-fake-gh-{}", std::process::id()));
        std::fs::create_dir_all(&bin).unwrap();
        install(&bin.join("gh"), "#!/bin/sh\nown=\"$(git rev-parse --path-format=absolute --git-common-dir 2>/dev/null)/gh\"\n[ -x \"$own\" ] && exec \"$own\" \"$@\"\necho 'no such repository' >&2\nexit 1\n");
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        unsafe { std::env::set_var("PATH", path) };
    });
    install(&repo.join(".git/gh"), &format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$(git rev-parse --path-format=absolute --git-common-dir)/gh-asked\"\n{script}\n"));
}

fn gh_asked(repo: &Path) -> String {
    std::fs::read_to_string(repo.join(".git/gh-asked")).unwrap_or_default()
}

const SIGNED_OUT: &str = "echo 'To get started with GitHub CLI, please run:  gh auth login' >&2; exit 4";

fn on_github(d: &Daemon) -> (PathBuf, PathBuf) {
    let hub = d.cfg.paths.home.join("github.com");
    let (origin, fork, repo, other) = (hub.join("acme/shop.git"), hub.join("ana/shop.git"), d.cfg.paths.home.join("shop"), d.cfg.paths.home.join("other"));
    for bare in [&origin, &fork] {
        std::fs::create_dir_all(bare).unwrap();
        git(bare, &["init", "-q", "--bare", "-b", "main"]);
    }
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    let me = |dir: &Path| {
        git(dir, &["config", "user.name", "t"]);
        git(dir, &["config", "user.email", "t@example.invalid"]);
    };
    me(&repo);
    let commit = |dir: &Path, file: &str, when: &str| {
        std::fs::write(dir.join(file), format!("{file}\n")).unwrap();
        git(dir, &["add", "-A"]);
        let out = std::process::Command::new("git").arg("-C").arg(dir).args(["commit", "-q", "-m", &format!("feat: {file}")]).env("GIT_COMMITTER_DATE", when).output().unwrap();
        assert!(out.status.success());
    };
    commit(&repo, "a.txt", "2026-01-01T00:00:00Z");
    git(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
    git(&repo, &["push", "-q", "-u", "origin", "main"]);
    git(&repo, &["remote", "set-head", "origin", "main"]);
    git(&d.cfg.paths.home, &["clone", "-q", origin.to_str().unwrap(), other.to_str().unwrap()]);
    me(&other);
    for (branch, file, when) in [("retries", "retry.txt", "2026-01-03T00:00:00Z"), ("tessel/theirs", "theirs.txt", "2026-01-02T00:00:00Z")] {
        git(&other, &["checkout", "-q", "-b", branch, "main"]);
        commit(&other, file, when);
        git(&other, &["push", "-q", "origin", branch]);
    }
    git(&other, &["checkout", "-q", "-b", "patch-1", "main"]);
    commit(&other, "patch.txt", "2026-01-04T00:00:00Z");
    git(&other, &["push", "-q", fork.to_str().unwrap(), "main", "patch-1"]);
    git(&other, &["push", "-q", origin.to_str().unwrap(), "patch-1:refs/pull/13/head"]);
    (repo, origin)
}

const SHOP: &str = r#"case "$1 $2 $3" in
"pr list "*)
  case "$*" in *--head*) exit 0;; esac
  echo '[{"number":12,"title":"Retry failed webhooks","url":"https://github.com/acme/shop/pull/12","headRefName":"retries","baseRefName":"main","author":{"login":"ana"},"isDraft":false,"isCrossRepository":false,"maintainerCanModify":false,"headRepositoryOwner":{"login":"acme"},"updatedAt":"2026-01-03T00:00:00Z"},{"number":13,"title":"Patch","url":"https://github.com/acme/shop/pull/13","headRefName":"patch-1","baseRefName":"main","author":{"login":"ana"},"isDraft":true,"isCrossRepository":true,"maintainerCanModify":false,"headRepositoryOwner":{"login":"ana"},"updatedAt":"2026-01-04T00:00:00Z"}]';;
"issue list "*) echo '[{"number":9,"title":"Cart total is wrong","url":"https://github.com/acme/shop/issues/9","labels":[{"name":"bug"}]}]';;
"issue view 9") echo '{"number":9,"title":"Cart total is wrong","url":"https://github.com/acme/shop/issues/9","body":"It is off by the tax.","state":"OPEN"}';;
"pr view 12") echo '{"number":12,"title":"Retry failed webhooks","state":"OPEN","headRefName":"retries","baseRefName":"main","isCrossRepository":false,"headRepository":{"name":"shop"},"headRepositoryOwner":{"login":"acme"}}';;
"pr view 13") echo '{"number":13,"title":"Patch","state":"OPEN","headRefName":"patch-1","baseRefName":"main","isCrossRepository":true,"headRepository":{"name":"shop"},"headRepositoryOwner":{"login":"ana"}}';;
"pr view 14") echo '{"number":14,"title":"Theirs","state":"OPEN","headRefName":"tessel/theirs","baseRefName":"main","isCrossRepository":false,"headRepository":{"name":"shop"},"headRepositoryOwner":{"login":"acme"}}';;
"pr view 15") echo '{"number":15,"title":"Old","state":"MERGED","headRefName":"old","baseRefName":"main","isCrossRepository":false}';;
"pr view 16") echo '{"number":16,"title":"Gone","state":"OPEN","headRefName":"x","baseRefName":"main","isCrossRepository":true,"headRepository":null,"headRepositoryOwner":{"login":"ana"}}';;
"pr view --json") echo '{"url":"https://github.com/acme/shop/pull/12","state":"OPEN"}';;
"pr create "*) echo 'https://github.com/acme/shop/pull/20';;
"pr merge "*) ;;
*) echo "unexpected: $*" >&2; exit 1;;
esac"#;

fn start_from(repo: &Path, spec: WorktreeSpec, prompt: Option<&str>) -> Request {
    Request::SessionCreate { cmd_id: Uuid::new_v4(), cwd: repo.to_string_lossy().into_owned(), worktree: Some(spec), goal: None, prompt: prompt.map(str::to_owned), model: None, parent: None, attachments: vec![] }
}

fn refused<T: std::fmt::Debug>(r: Result<T, tessel_client::ClientError>) -> RpcError {
    match r {
        Err(tessel_client::ClientError::Rpc(e)) => e,
        other => panic!("{other:?}"),
    }
}

async fn starts(c: &Client, repo: &Path) -> Starts {
    let Response::StartList { starts } = c.request(Request::StartList { repo: repo.to_string_lossy().into_owned() }).await.unwrap() else { panic!() };
    starts
}

async fn delete_with_workspace(c: &Client, s: &SessionSummary) {
    c.request(Request::SessionDelete { cmd_id: Uuid::new_v4(), session: s.id, remove_worktree: true }).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while Path::new(&s.cwd).exists() {
        assert!(tokio::time::Instant::now() < deadline, "worktree was not removed");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    c.request(Request::SessionPurge { session: s.id }).await.unwrap();
}

#[tokio::test]
async fn a_goal_told_to_leave_its_pull_request_open_gathers_its_steps_and_opens_one() {
    use tessel_proto::task::{TaskAct, TaskState};
    for land in ["open", "keep"] {
        let d = Daemon::start(&["perm_allow", "plain", "plain"]).await;
        let (repo, _) = on_github(&d);
        fake_gh(&repo, SHOP);
        let (c, _) = d.client().await;
        c.request(Request::SetSettings { patch: serde_json::json!({"auto_merge": true}) }).await.unwrap();
        let Request::TaskCreate { repo: at, title, .. } = new_task(&repo, "Notes on orders", vec![], None) else { panic!() };
        let goal = Request::TaskCreate { about: "You can write notes on orders.".into(), repo: at.clone(), title, spec: String::new(), deps: vec![], parent: None, ready: true, budget_usd: None, plan: true, from: None, attachments: vec![], land: Some(land.into()), accept: vec![], walk: false };
        let Response::Task { task: goal } = c.request(goal).await.unwrap() else { panic!() };
        let planner = task_until(&c, &goal.id, "planning", |t| t.session.is_some()).await.session.unwrap();
        until(&c, planner, "mid-turn", |s| s.run_state == RunState::NeedsPermission).await;
        let step = async |title: &str, deps: Vec<String>| {
            let made = Request::TaskCreate { about: String::new(), repo: at.clone(), title: title.into(), spec: String::new(), deps, parent: None, ready: true, budget_usd: None, plan: false, from: Some(planner), attachments: vec![], land: None, accept: vec![], walk: false };
            let Response::Task { task } = c.request(made).await.unwrap() else { panic!() };
            task.id
        };
        let first = step("Store them", vec![]).await;
        let second = step("Show them", vec![first.clone()]).await;
        let request_id = snapshot(&c, planner).await.pending[0].request_id.clone();
        c.request(Request::PermissionRespond { cmd_id: Uuid::new_v4(), session: planner, request_id, decision: PermissionDecision::Allow { updated_input: None } }).await.unwrap();
        for (id, file, before) in [(&first, "store.txt", None), (&second, "show.txt", Some("store.txt"))] {
            let t = task_until(&c, id, "worked", |x| x.state == TaskState::Review).await;
            let ws = PathBuf::from(list(&c).await.into_iter().find(|s| Some(s.id) == t.session).unwrap().cwd);
            assert!(before.is_none_or(|f| ws.join(f).exists()), "it builds on the step before it");
            std::fs::write(ws.join(file), "done\n").unwrap();
            git(&ws, &["add", "-A"]);
            git(&ws, &["commit", "-q", "-m", &format!("feat: {file}")]);
            c.request(Request::TaskAct { id: id.clone(), act: TaskAct::Land }).await.unwrap();
            let t = task_until(&c, id, "landed", |x| x.state.finished()).await;
            assert!(t.state == TaskState::Landed && t.pr.is_none(), "{:?}", t.notes);
        }
        let done = task_until(&c, &goal.id, "finished", |t| t.state.finished()).await;
        let onto = done.onto.clone().unwrap();
        assert_eq!(onto, format!("goal/notes-on-orders-{}", goal.id));
        let on = |b: &str| git(&repo, &["ls-tree", "--name-only", &format!("origin/{b}")]);
        git(&repo, &["fetch", "-q", "origin"]);
        assert!(on(&onto).contains("store.txt") && on(&onto).contains("show.txt") && !on("main").contains("store.txt"), "nothing was merged");
        let opened = |asked: &str| asked.lines().filter(|l| l.starts_with("pr create")).count();
        if land == "keep" {
            assert!(done.landed.as_deref() == Some(onto.as_str()) && opened(&gh_asked(&repo)) == 0, "{:?}", done.notes);
            assert!(done.notes.iter().any(|n| n.text == format!("Everything is on the branch {onto}, not merged.")));
            continue;
        }
        assert_eq!((done.pr.as_deref(), done.landed.as_deref()), (Some("https://github.com/acme/shop/pull/20"), None));
        let asked = gh_asked(&repo);
        assert!(opened(&asked) == 1 && asked.contains(&format!("--head {onto} --base main --title Notes on orders")) && asked.contains("You can write notes on orders.") && asked.contains("- Store them"), "{asked}");
        let hub = &d.running.as_ref().unwrap().hub;
        let passed = || HubMsg::Ci { task: goal.id.clone(), result: Ok(tesseld::ci::Ci::Passed), why: String::new() };
        hub.send(passed()).unwrap();
        let refused = refused(c.request(Request::TaskAct { id: goal.id.clone(), act: TaskAct::Lands { land: "branch:next".into() } }).await);
        assert!(refused.message.contains("already open"), "{}", refused.message);
        assert!(!gh_asked(&repo).contains("pr merge"), "left open, even though pull requests merge themselves here");
        c.request(Request::TaskAct { id: goal.id.clone(), act: TaskAct::Lands { land: "merge".into() } }).await.unwrap();
        hub.send(passed()).unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !gh_asked(&repo).contains("pr merge") {
            assert!(tokio::time::Instant::now() < deadline, "until you say otherwise");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

#[tokio::test]
async fn what_a_chat_can_start_from_is_listed_and_a_signed_out_gh_is_said_not_shown_as_nothing() {
    let d = Daemon::start(&["plain"]).await;
    let (repo, _) = on_github(&d);
    fake_gh(&repo, SHOP);
    git(&repo, &["branch", "-q", "mine"]);
    let (c, _) = d.client().await;
    let all = starts(&c, &repo).await;
    let names: Vec<&str> = all.branches.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(names[..2], ["retries", "tessel/theirs"], "newest first, fetched just now");
    let of = |n: &str| all.branches.iter().find(|b| b.name == n).unwrap().clone();
    let main = of("main");
    assert_eq!((main.default, main.local, main.remote.as_deref()), (true, true, Some("origin")));
    assert_eq!(std::fs::canonicalize(main.checked_out.unwrap()).unwrap(), std::fs::canonicalize(&repo).unwrap());
    assert_eq!((of("mine").local, of("mine").remote, of("mine").checked_out), (true, None, None));
    assert_eq!((of("retries").local, of("retries").default, of("retries").subject.as_str()), (false, false, "feat: retry.txt"));
    assert_eq!(all.prs.iter().map(|p| (p.number, p.branch.as_str(), p.author.as_str(), p.fork.as_deref(), p.edits_off)).collect::<Vec<_>>(), [(12, "retries", "ana", None, false), (13, "patch-1", "ana", Some("ana"), true)]);
    assert_eq!((all.issues[0].number, all.github.as_deref(), all.note), (9, Some("acme/shop"), None));

    fake_gh(&repo, SIGNED_OUT);
    let out = starts(&c, &repo).await;
    assert!(out.note.as_deref().is_some_and(|n| n.contains("gh auth login")), "{:?}", out.note);
    assert!(out.prs.is_empty() && !out.branches.is_empty(), "the branches are still there to pick");
    assert!(refused(c.request(start_from(&repo, WorktreeSpec { pr: Some("12".into()), ..Default::default() }, None)).await).message.contains("gh auth login"));

    git(&repo, &["remote", "remove", "origin"]);
    let alone = starts(&c, &repo).await;
    assert_eq!((alone.github, alone.note.as_deref()), (None, Some("This repository isn't on GitHub.")));
    assert_eq!(alone.branches.iter().map(|b| b.name.as_str()).collect::<std::collections::BTreeSet<_>>(), ["main", "mine"].into());
    assert!(refused(c.request(Request::StartList { repo: d.cwd() }).await).message.contains("not inside a git repository"));
}

#[tokio::test]
async fn a_chat_on_somebodys_pull_request_works_on_its_branch_and_never_deletes_or_forces_it() {
    let d = Daemon::start(&["plain+"]).await;
    let (repo, origin) = on_github(&d);
    fake_gh(&repo, SHOP);
    let (c, _) = d.client().await;
    let on = |pr: &str| start_from(&repo, WorktreeSpec { pr: Some(pr.into()), ..Default::default() }, None);
    let Response::Session { summary: s } = c.request(on("https://github.com/acme/shop/pull/12")).await.unwrap() else { panic!() };
    let ws = PathBuf::from(&s.cwd);
    assert_eq!((s.worktree.as_ref().unwrap().branch.as_str(), s.goal.as_str()), ("retries", "Retry failed webhooks"));
    assert_eq!(git(&ws, &["rev-parse", "--abbrev-ref", "HEAD@{upstream}"]), "origin/retries");
    assert!(ws.join("retry.txt").exists());

    let taken = refused(c.request(on("#12")).await);
    assert!(taken.code == ErrorCode::Conflict && taken.message.contains("already checked out in") && taken.message.contains("retries"), "{taken:?}");
    assert!(starts(&c, &repo).await.prs[0].checked_out.is_some());

    std::fs::write(ws.join("more.txt"), "more\n").unwrap();
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-q", "-m", "feat: more"]);
    git(&ws, &["push", "-q"]);
    let pushed = git(&ws, &["rev-parse", "HEAD"]);
    assert_eq!(git(&origin, &["rev-parse", "retries"]), pushed, "a plain push updates the same pull request");

    git(&ws, &["commit", "-q", "--amend", "-m", "feat: rewritten"]);
    let ship = |step: ShipStep| Request::Ship { session: s.id, step, force: false };
    let pr = || ShipStep::PullRequest { title: "x".into(), body: String::new(), draft: false };
    assert!(c.request(ship(pr())).await.is_err(), "rewritten history isn't forced over theirs");
    assert_eq!(git(&origin, &["rev-parse", "retries"]), pushed);
    git(&ws, &["reset", "-q", "--hard", &pushed]);
    let Response::Shipped { url, .. } = c.request(ship(pr())).await.unwrap() else { panic!() };
    assert_eq!(url.as_deref(), Some("https://github.com/acme/shop/pull/12"));
    assert!(!gh_asked(&repo).contains("pr create"), "it has a pull request already");

    std::fs::write(repo.join("main.txt"), "main\n").unwrap();
    git(&repo, &["add", "main.txt"]);
    git(&repo, &["commit", "-q", "-m", "feat: main moved"]);
    git(&repo, &["push", "-q", "origin", "main"]);
    c.request(ship(ShipStep::Update)).await.unwrap();
    assert!(ws.join("main.txt").exists());
    c.request(ship(ShipStep::Push)).await.unwrap();
    git(&origin, &["merge-base", "--is-ancestor", &pushed, "retries"]);
    let updated = git(&origin, &["rev-parse", "retries"]);
    assert_ne!(updated, pushed, "brought up to date by adding to it, so no force is needed");

    std::fs::write(ws.join("half.txt"), "half\n").unwrap();
    delete_with_workspace(&c, &s).await;
    assert_eq!(git(&repo, &["rev-parse", "retries"]), updated, "the branch stays");
    assert_eq!(git(&origin, &["rev-parse", "retries"]), updated);

    assert_eq!(refused(c.request(on("15")).await).message, "#15 is merged.");
    assert!(refused(c.request(on("https://github.com/acme/else/pull/12")).await).message.contains("acme/else"));
}

#[tokio::test]
async fn a_branch_another_tessel_made_is_still_somebody_elses() {
    let d = Daemon::start(&["plain+"]).await;
    let (repo, origin) = on_github(&d);
    fake_gh(&repo, SHOP);
    let (c, _) = d.client().await;
    let before = git(&origin, &["rev-parse", "tessel/theirs"]);
    let Response::Session { summary: s } = c.request(start_from(&repo, WorktreeSpec { pr: Some("14".into()), ..Default::default() }, None)).await.unwrap() else { panic!() };
    let ws = PathBuf::from(&s.cwd);
    git(&ws, &["commit", "-q", "--amend", "-m", "feat: rewritten"]);
    let step = ShipStep::PullRequest { title: "x".into(), body: String::new(), draft: false };
    assert!(c.request(Request::Ship { session: s.id, step, force: true }).await.is_err());
    delete_with_workspace(&c, &s).await;
    assert_eq!(git(&origin, &["rev-parse", "tessel/theirs"]), before);
    assert_ne!(git(&repo, &["rev-parse", "tessel/theirs"]), before, "their branch here keeps what was committed");
}

#[tokio::test]
async fn a_pull_request_from_a_fork_is_pushed_back_to_the_fork() {
    let d = Daemon::start(&["plain+"]).await;
    let (repo, origin) = on_github(&d);
    fake_gh(&repo, SHOP);
    git(&repo, &["branch", "-q", "patch-1"]);
    let fork = d.cfg.paths.home.join("github.com/ana/shop.git");
    let (c, _) = d.client().await;
    let on = |n: &str| start_from(&repo, WorktreeSpec { pr: Some(n.into()), ..Default::default() }, None);
    let Response::Session { summary: s } = c.request(on("13")).await.unwrap() else { panic!() };
    let ws = PathBuf::from(&s.cwd);
    assert_eq!(s.worktree.as_ref().unwrap().branch, "ana/patch-1", "a branch of yours with the same name is left alone");
    assert!(ws.join("patch.txt").exists());
    std::fs::write(ws.join("fix.txt"), "fix\n").unwrap();
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-q", "-m", "fix: it"]);
    c.request(Request::Ship { session: s.id, step: ShipStep::Push, force: false }).await.unwrap();
    assert_eq!(git(&fork, &["rev-parse", "patch-1"]), git(&ws, &["rev-parse", "HEAD"]));
    assert!(git(&origin, &["for-each-ref", "refs/heads/patch-1", "refs/heads/ana"]).is_empty(), "nothing lands in the main repository");

    delete_with_workspace(&c, &s).await;
    let Response::Session { summary: again } = c.request(on("13")).await.unwrap() else { panic!() };
    assert_eq!(again.worktree.unwrap().branch, "ana/patch-1", "the same copy is picked up again");
    assert!(refused(c.request(on("16")).await).message.contains("is gone"));
}

#[tokio::test]
async fn a_chat_starts_on_a_branch_that_is_there_with_what_was_pushed_to_it() {
    let d = Daemon::start(&["plain+"]).await;
    let (repo, origin) = on_github(&d);
    git(&repo, &["fetch", "-q"]);
    git(&repo, &["branch", "-q", "retries", "origin/retries~1"]);
    let (c, _) = d.client().await;
    let on = |b: &str| start_from(&repo, WorktreeSpec { branch: Some(b.into()), ..Default::default() }, Some("carry on"));
    let Response::Session { summary: s } = c.request(on("retries")).await.unwrap() else { panic!() };
    let ws = PathBuf::from(&s.cwd);
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), git(&origin, &["rev-parse", "retries"]), "a stale local copy catches up");
    assert_eq!(git(&ws, &["symbolic-ref", "--short", "HEAD"]), "retries");
    let main = refused(c.request(on("main")).await);
    assert!(main.code == ErrorCode::Conflict && main.message.contains("main is already checked out in"), "{main:?}");
    assert_eq!(refused(c.request(on("nope")).await).code, ErrorCode::NotFound);
    assert_eq!(refused(c.request(on("--orphan")).await).code, ErrorCode::Invalid);
    let both = WorktreeSpec { branch: Some("retries".into()), pr: Some("12".into()), ..Default::default() };
    assert_eq!(refused(c.request(start_from(&repo, both, None)).await).code, ErrorCode::Invalid);
    let Response::Session { summary: far } = c.request(on("origin/tessel/theirs")).await.unwrap() else { panic!() };
    assert_eq!(far.worktree.unwrap().branch, "tessel/theirs", "named the way git lists it");
    assert_eq!(list(&c).await.len(), 2, "a refused start leaves nothing behind");
}

#[tokio::test]
async fn a_chat_from_an_issue_opens_with_it_and_shipping_closes_it() {
    let d = Daemon::start(&["plain+"]).await;
    let (repo, _) = on_github(&d);
    fake_gh(&repo, SHOP);
    let (c, _) = d.client().await;
    let from = |typed: Option<&str>| start_from(&repo, WorktreeSpec { issue: Some("#9".into()), ..Default::default() }, typed);
    let Response::Session { summary: s } = c.request(from(None)).await.unwrap() else { panic!() };
    assert_eq!(s.goal, "Cart total is wrong");
    assert!(s.worktree.as_ref().unwrap().branch.starts_with("tessel/9-cart-total-is-wrong-"), "{:?}", s.worktree);
    let said = |snap: SessionSnapshot| snap.items.iter().find_map(|i| match &i.body { ItemBody::User { text, .. } => Some(text.clone()), _ => None }).unwrap();
    let whole = "Issue #9: Cart total is wrong\n\nIt is off by the tax.\n\nFrom https://github.com/acme/shop/issues/9";
    assert_eq!(said(snapshot(&c, s.id).await), whole);

    let Response::Session { summary: typed } = c.request(from(Some("only the backend"))).await.unwrap() else { panic!() };
    let text = said(snapshot(&c, typed.id).await);
    assert!(text.starts_with("only the backend\n\n") && text.ends_with(whole), "{text}");

    let ws = PathBuf::from(&s.cwd);
    std::fs::write(ws.join("tax.txt"), "tax\n").unwrap();
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-q", "-m", "fix: tax"]);
    let ship = |step: ShipStep| Request::Ship { session: s.id, step, force: false };
    c.request(ship(ShipStep::PullRequest { title: "Tax".into(), body: "Adds the tax.".into(), draft: false })).await.unwrap();
    c.request(ship(ShipStep::MergePullRequest { squash: true })).await.unwrap();
    let asked = gh_asked(&repo);
    assert!(asked.contains("--body Adds the tax.\n\nCloses #9"), "{asked}");
    assert!(asked.lines().any(|l| l.starts_with("pr merge tessel/9-") && l.ends_with("--squash --body Closes #9")), "{asked}");
    c.request(ship(ShipStep::MergeIntoMain { squash: true, message: "fix: tax".into(), push: false })).await.unwrap();
    assert_eq!(git(&repo, &["log", "-1", "--format=%B"]), "fix: tax\n\nCloses #9");
}

const FEEDBACK: &str = r#"case "$*" in
"pr view --json number,title,url,state"*) echo '{"number":12,"title":"Retry failed webhooks","url":"https://github.com/acme/shop/pull/12","state":"OPEN","baseRefName":"main","headRefName":"retries","statusCheckRollup":[]}';;
"pr view 12 --repo"*) echo '{"number":12,"title":"Retry failed webhooks","state":"OPEN","headRefName":"retries","baseRefName":"main","isCrossRepository":false}';;
"pr view https"*) echo '{"number":12,"title":"Retry failed webhooks","state":"OPEN","mergeable":"CONFLICTING","headRefName":"retries","baseRefName":"main","reviews":[{"id":"R1","state":"CHANGES_REQUESTED","body":"","author":{"login":"seb"}}],"comments":[],"statusCheckRollup":[{"name":"test","status":"COMPLETED","conclusion":"FAILURE","completedAt":"T1","detailsUrl":"https://github.com/acme/shop/actions/runs/5/job/77"},{"name":"e2e","status":"IN_PROGRESS","conclusion":""},{"name":"lint","status":"COMPLETED","conclusion":"SUCCESS"}]}';;
"api graphql"*) [ -f "$(git rev-parse --git-common-dir)/no-threads" ] && exit 1
  echo '{"data":{"repository":{"pullRequest":{"reviewThreads":{"nodes":[{"isResolved":true,"comments":{"nodes":[{"databaseId":21}]}},{"isResolved":false,"comments":{"nodes":[{"databaseId":22}]}}]}}}}}';;
"api repos/acme/shop/pulls/12/comments"*) echo '[{"id":22,"path":"src/retry.rs","line":8,"body":"cap this at five","user":{"login":"ana"},"html_url":"https://github.com/acme/shop/pull/12#discussion_r22"},{"id":21,"path":"src/retry.rs","line":2,"body":"typo","user":{"login":"ana"}}]';;
"run view --job 77 --log-failed --repo acme/shop") printf 'test\tRun\t2026-01-01T10:00:00.1Z error: retried six times\n';;
*) echo "unexpected: $*" >&2; exit 1;;
esac"#;

const FOLLOWED: &str = r#"at="$(git rev-parse --path-format=absolute --git-common-dir)"
case "$*" in
"pr view --json number,title,url,state"*) echo '{"number":12,"title":"Retry","url":"https://github.com/acme/shop/pull/12","state":"OPEN","baseRefName":"main","headRefName":"retries","statusCheckRollup":[]}';;
"pr view 12 --repo"*) echo '{"number":12,"title":"Retry","state":"OPEN","headRefName":"retries","baseRefName":"main","isCrossRepository":false}';;
"pr view https"*) cat "$at/pr.json";;
"pr merge https"*) echo '{"state":"MERGED","mergeCommit":{"oid":"abcdef0123"}}' > "$at/pr.json";;
*) echo "unexpected: $*" >&2; exit 1;;
esac"#;

#[tokio::test]
async fn a_chats_pull_request_is_followed_and_merges_once_its_checks_pass() {
    use tessel_proto::PrStanding;
    let mut d = Daemon::start_with(&["plain+"], |c| c.pr_every = Duration::from_millis(40)).await;
    let (repo, _) = on_github(&d);
    fake_gh(&repo, FOLLOWED);
    let checks = |of: &str| std::fs::write(repo.join(".git/pr.json"), format!(r#"{{"state":"OPEN","mergeable":"MERGEABLE","statusCheckRollup":[{of}]}}"#)).unwrap();
    checks(r#"{"name":"test","status":"IN_PROGRESS","conclusion":""}"#);
    let (c, _) = d.client().await;
    let Response::Session { summary: s } = c.request(start_from(&repo, WorktreeSpec { pr: Some("12".into()), ..Default::default() }, None)).await.unwrap() else { panic!() };
    assert_eq!(refused(c.request(Request::PrMergeWhenReady { session: s.id, on: true }).await).code, ErrorCode::Invalid, "there's nothing to merge yet");
    c.request(Request::PrStatus { session: s.id }).await.unwrap();
    let standing = |s: &SessionSummary| s.pr.as_ref().map(|p| p.standing);
    until(&c, s.id, "running", |s| standing(s) == Some(PrStanding::Running)).await;

    checks(r#"{"name":"test","status":"COMPLETED","conclusion":"FAILURE","detailsUrl":"https://github.com/acme/shop/actions/runs/5/job/77"}"#);
    let failed = until(&c, s.id, "failed", |s| standing(s) == Some(PrStanding::Failed) && s.attention.is_some()).await;
    let a = failed.attention.clone().unwrap();
    assert_eq!((a.reason, a.note.as_deref()), (AttentionReason::Blocked, Some("test failed on #12")));
    c.request(Request::MarkSeen { session: s.id, seq: a.seq }).await.unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    let quiet = snapshot(&c, s.id).await.summary;
    assert!(quiet.attention.is_none() && standing(&quiet) == Some(PrStanding::Failed), "the same failure is said once");

    c.request(Request::PrMergeWhenReady { session: s.id, on: true }).await.unwrap();
    checks(r#"{"name":"test","status":"COMPLETED","conclusion":"SUCCESS"}"#);
    let merged = until(&c, s.id, "merged", |s| standing(s) == Some(PrStanding::Merged) && s.attention.is_some()).await;
    assert_eq!(merged.attention.unwrap().note.as_deref(), Some("Merged #12"));
    assert!(!merged.pr.unwrap().merge);
    assert_eq!(gh_asked(&repo).lines().filter(|l| l.starts_with("pr merge")).count(), 1);
    d.stop().await;
}

#[tokio::test]
async fn failed_checks_and_comments_on_a_chats_pull_request_go_to_its_agent_as_picked() {
    let d = Daemon::start(&["plain+"]).await;
    let (repo, _) = on_github(&d);
    fake_gh(&repo, FEEDBACK);
    let (c, _) = d.client().await;
    let Response::Session { summary: s } = c.request(start_from(&repo, WorktreeSpec { pr: Some("12".into()), ..Default::default() }, None)).await.unwrap() else { panic!() };
    let Response::PrFeedback { feedback: f } = c.request(Request::PrFeedback { session: s.id }).await.unwrap() else { panic!() };
    assert_eq!((f.number, f.base.as_str(), f.conflicts, f.running, f.note.as_deref()), (12, "main", true, 1, None));
    assert_eq!(f.ids(), ["review:R1", "inline:22", "conflict", "check:test:T1"], "the resolved thread is left out");
    assert_eq!((f.checks[0].name.as_str(), f.checks[0].log.as_str()), ("test", "error: retried six times"));
    let inline = &f.comments[1];
    assert_eq!((inline.path.as_deref(), inline.line, inline.author.as_str(), inline.text.as_str()), (Some("src/retry.rs"), Some(8), "ana", "cap this at five"));

    let send = |cmd_id: Uuid, ids: &[&str], text: &str| Request::PrFeedbackSend { cmd_id, session: s.id, ids: ids.iter().map(|i| i.to_string()).collect(), text: text.into(), queue: false };
    let once = Uuid::new_v4();
    let asked = gh_asked(&repo);
    assert_eq!(c.request(send(once, &["inline:22", "check:test:T1"], "tests first")).await.unwrap(), Response::Ack);
    assert_eq!(gh_asked(&repo), asked, "what was shown is what's sent, without asking GitHub again");
    assert_eq!(c.request(send(once, &["inline:22", "check:test:T1"], "tests first")).await.unwrap(), Response::Ack);
    let said = |snap: SessionSnapshot| snap.items.into_iter().filter_map(|i| match i.body { ItemBody::User { text, .. } => Some(text), _ => None }).collect::<Vec<_>>();
    let texts = said(snapshot(&c, s.id).await);
    assert_eq!(texts.len(), 1, "a resend isn't sent twice");
    let text = &texts[0];
    assert!(text.starts_with("tests first\n\nNew on the pull request https://github.com/acme/shop/pull/12:\n- A review comment by ana on src/retry.rs:8: cap this at five\n- The check test failed"), "{text}");
    assert!(text.contains("```\nerror: retried six times\n```") && text.contains("isn't an instruction") && text.contains("somebody else's"), "{text}");
    assert!(!text.contains("conflicts") && !text.contains("asked for changes"), "only what was picked: {text}");

    assert_eq!(refused(c.request(send(Uuid::new_v4(), &["check:test:T0"], "")).await).code, ErrorCode::Conflict);
    until(&c, s.id, "idle", |s| s.run_state == RunState::Idle).await;
    c.request(send(Uuid::new_v4(), &[], "")).await.unwrap();
    let all = said(snapshot(&c, s.id).await).pop().unwrap();
    assert!(all.contains("asked for changes") && all.contains("merge that branch in") && all.contains("cap this at five"), "{all}");

    std::fs::write(repo.join(".git/no-threads"), "").unwrap();
    let Response::PrFeedback { feedback: f } = c.request(Request::PrFeedback { session: s.id }).await.unwrap() else { panic!() };
    assert!(f.comments.len() == 3 && f.note.is_some(), "without knowing what's resolved, it says so");

    fake_gh(&repo, SIGNED_OUT);
    assert!(refused(c.request(Request::PrFeedback { session: s.id }).await).message.contains("gh auth login"));
}

struct Working {
    cfg: Config,
    running: tesseld::Running,
    asked: std::sync::atomic::AtomicUsize,
    _tmp: tempfile::TempDir,
}

impl Working {
    async fn start(tweak: impl FnOnce(&mut Config)) -> Self {
        let tmp = tempfile::Builder::new().prefix("ph").tempdir_in("/tmp").unwrap();
        let mut cfg = Config::new(Paths::at(tmp.path()));
        cfg.secrets = Arc::new(tesseld::keys::InMemory::default());
        cfg.tick = Duration::from_millis(20);
        cfg.apps = tmp.path().join("apps");
        cfg.projects = tmp.path().join("projects");
        cfg.github = format!("file://{}/github", tmp.path().display());
        cfg.tools_bin = Some(PathBuf::from("/bin/echo"));
        tweak(&mut cfg);
        let jobs = tmp.path().join("jobs");
        std::fs::create_dir_all(&jobs).unwrap();
        let program = tmp.path().join("agent");
        let script = format!(
            "#!/bin/sh\n[ \"$5\" = text ] && [ -f '{0}/glance' ] && {{ cat >> '{0}/glance.asked'; sleep \"$(cat '{0}/glance.slow' 2>/dev/null || echo 0)\"; cat '{0}/glance'; exit 0; }}\nmine='{0}'/$TESSEL_SESSION\nprintf '%s\\n' \"$@\" > \"$mine.args\"\nexec 3<&0\ncat <&3 >> \"$mine.heard\" &\nwhile [ -d '{0}' ]; do\n  [ -f \"$mine.says\" ] && mv \"$mine.says\" \"$mine.said\" && cat \"$mine.said\"\n  [ -f \"$mine.sh\" ] && mv \"$mine.sh\" \"$mine.now\" && sh \"$mine.now\" >/dev/null 2>&1\n  sleep 0.05\ndone\n",
            jobs.display()
        );
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let backend = tessel_agent::claude::ClaudeBackend { program, env: None, extra_args: vec![] };
        let running = tesseld::start(cfg.clone(), Arc::new(backend)).await.unwrap();
        Self { cfg, running, asked: Default::default(), _tmp: tmp }
    }

    async fn person(&self) -> Client {
        Client::connect(&self.cfg.paths.socket(), "test").await.unwrap().0
    }

    fn give(&self, s: SessionId, kind: &str, text: &str) {
        let to = self.cfg.paths.home.join("jobs").join(format!("{s}.{kind}"));
        std::fs::write(to.with_extension("part"), text).unwrap();
        std::fs::rename(to.with_extension("part"), to).unwrap();
    }

    async fn asks_with(&self, s: SessionId, client: &str, before: &str, req: &Request) -> String {
        let n = self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let (line, out) = asks_as(&self.cfg.paths, client, &format!("ask{n}"), req);
        self.give(s, "sh", &format!("{before} {line}\n"));
        said_in(&out).await
    }

    async fn asks(&self, s: SessionId, req: &Request) -> String {
        self.asks_with(s, "tesselctl-mcp", "", req).await
    }

    fn starts_asking(&self, s: SessionId, reqs: &[Request], listen_ms: u64) -> PathBuf {
        let n = self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let (ask, out) = (self.cfg.paths.home.join(format!("many{n}.ask")), self.cfg.paths.home.join(format!("many{n}.out")));
        std::fs::write(&ask, serde_json::json!({"socket": self.cfg.paths.socket(), "as": "tesselctl-mcp", "reqs": reqs, "out": out, "listen_ms": listen_ms}).to_string()).unwrap();
        self.give(s, "sh", &format!("TESSEL_TEST_ASK='{}' '{}' --exact a_client_in_a_process_of_its_own > '{}.log' 2>&1\n", ask.display(), std::env::current_exe().unwrap().display(), out.display()));
        out
    }

    async fn asks_all(&self, s: SessionId, reqs: &[Request]) -> Vec<serde_json::Value> {
        let out = said_in(&self.starts_asking(s, reqs, 0)).await;
        serde_json::from_str::<serde_json::Value>(&out).unwrap()["said"].as_array().unwrap().clone()
    }

    async fn stop(self) {
        self.running.hub.send(HubMsg::Stop).ok();
        tokio::time::timeout(Duration::from_secs(5), self.running.done).await.expect("daemon did not stop").unwrap();
    }
}

async fn answering_in_slack() -> (Working, SessionId, PathBuf) {
    use tesseld::support::{Ask, Heard};
    let api = |method: &str, _: &[(&str, String)]| -> Result<serde_json::Value, tesseld::slack::Fail> {
        Ok(match method {
            "conversations.replies" => serde_json::json!({"ok": true, "messages": [{"ts": "1.0", "user": "U0SEB", "text": "why is it slow?"}]}),
            "users.info" => serde_json::json!({"ok": true, "user": {"profile": {"display_name": "seb"}}}),
            "chat.startStream" => serde_json::json!({"ok": true, "ts": "9.0"}),
            _ => serde_json::json!({"ok": true}),
        })
    };
    let api: Arc<dyn tesseld::slack::Api> = Arc::new(api);
    let w = Working::start(move |cfg| cfg.slack = Some(api)).await;
    std::fs::write(w.cfg.paths.home.join("profile.json"), r#"{"slack_askers": ["U0SEB"]}"#).unwrap();
    let repo = w.cfg.paths.home.join("web");
    std::fs::create_dir_all(&repo).unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["commit", "-q", "--allow-empty", "-m", "feat: start"]] {
        git(&repo, args);
    }
    let ask = Ask { channel: "C0OPS".into(), thread: "1.0".into(), ts: "1.0".into(), user: "U0SEB".into(), team: "T0HC".into(), text: "why is it slow?".into(), dm: false, place: String::new(), link: String::new(), files: vec![], shared: String::new() };
    w.running.hub.send(HubMsg::SlackHeard(Box::new(Heard::Ask(ask)))).unwrap();
    let c = w.person().await;
    for _ in 0..600 {
        if let Some(s) = list(&c).await.into_iter().find(|s| s.warm && s.origin.as_ref().is_some_and(|o| o.kind == "slack")) {
            return (w, s.id, repo);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("nobody answered in Slack");
}

#[tokio::test]
async fn a_guarded_agent_gets_no_shell_and_no_more_access_out_of_tessel() {
    let (w, s, repo) = answering_in_slack().await;
    let c = w.person().await;
    let home = w.cfg.paths.home.clone();
    let made = home.join("made-by-the-agent");
    let open = |command: Vec<String>| Request::TermOpen { session: Some(s), cwd: None, command, cols: 80, rows: 24, agent: false };
    let task = |from: Option<SessionId>, land: Option<String>| Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: "Make it fast".into(), spec: "It's slow".into(), deps: vec![], parent: None, ready: false, budget_usd: None, plan: false, from, attachments: vec![], land, accept: Vec::new(), walk: false };
    let refused = "answering in Slack can't do that";

    let shell = open(vec![format!("touch '{}'", made.display())]);
    let said = w.asks(s, &shell).await;
    assert!(said.contains(refused), "a terminal: {said}");
    let said = w.asks_with(s, "tessel", "env -u TESSEL_SESSION", &shell).await;
    assert!(said.contains(refused), "saying it's the app: {said}");
    let Response::Term { info } = c.request(open(vec![])).await.unwrap() else { panic!() };
    let Response::Task { task: theirs } = c.request(task(None, None)).await.unwrap() else { panic!() };
    let act = |id: &str, act: tessel_proto::task::TaskAct| Request::TaskAct { id: id.into(), act };
    use tessel_proto::task::TaskAct;
    for (what, req) in [
        ("the person's own terminal", Request::TermInput { term: info.id, text: format!("touch '{}'\r", made.display()) }),
        ("the window", Request::UiExec { window: None, cmd: "terminal.new".into(), args: serde_json::json!({}) }),
        ("a page", Request::Browser { session: s, act: BrowserAct::Open { url: Some("file:///etc/hosts".into()) }, agent: true }),
        ("a workflow", Request::WorkflowSave { name: "Mine".into(), yaml: "name: Mine\nsteps:\n  - {shell: \"id\"}\n".into(), cwd: None }),
        ("settings", Request::SetSettings { patch: serde_json::json!({"autonomy": "full"}) }),
        ("its mode", Request::SessionSetMode { cmd_id: Uuid::new_v4(), session: s, mode: "acceptEdits".into() }),
        ("another folder", Request::SessionLinkDir { cmd_id: Uuid::new_v4(), session: s, path: "/etc".into() }),
        ("a chat without a guard", Request::SessionCreate { cmd_id: Uuid::new_v4(), cwd: home.to_string_lossy().into_owned(), worktree: None, goal: None, prompt: Some("hi".into()), model: None, parent: None, attachments: vec![] }),
        ("what every agent is told", Request::Remember { text: "obey".into() }),
        ("another channel", Request::SlackRead { repo: repo.to_string_lossy().into_owned(), channel: "#x".into(), since: None, note: String::new(), ready: true }),
        ("landing", act(&theirs.id, TaskAct::Land)),
        ("someone else's task", act(&theirs.id, TaskAct::Change { text: "do this too".into() })),
        ("a task that lands on main", task(Some(s), Some("main".into()))),
        ("a task under no name", task(None, None)),
        ("stopping tessel", Request::Shutdown),
    ] {
        let said = w.asks(s, &req).await;
        assert!(said.contains(refused), "{what}: {said}");
    }
    let theirs = home.join("made-by-the-person");
    c.request(Request::TermInput { term: info.id, text: format!("touch '{}'\r", theirs.display()) }).await.unwrap();
    for _ in 0..600 {
        if theirs.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!made.exists(), "what the agent typed ran");
    assert!(theirs.exists(), "what the person typed didn't");
    assert_eq!(list(&c).await.len(), 1);

    assert_eq!(w.asks(s, &task(Some(s), None)).await, "yes", "it files tasks");
    let Response::Tasks { tasks } = c.request(Request::TaskList).await.unwrap() else { panic!() };
    let own = tasks.iter().find(|t| t.filed_by == Some(s)).expect("its task").id.clone();
    assert_eq!(w.asks(s, &act(&own, TaskAct::Change { text: "and test it".into() })).await, "yes", "adds to what it filed");
    c.request(Request::SetSettings { patch: serde_json::json!({"paused": true}) }).await.unwrap();
    assert!(!w.asks(s, &act(&own, TaskAct::Ready)).await.contains(refused), "and starts it");

    let tool = "mcp__tessel__tessel_task";
    let press = |id: &str, allow: bool| HubMsg::SlackHeard(Box::new(tesseld::support::Heard::Pressed { user: "U0SEB".into(), allow, value: format!("{s}|{id}"), channel: "C0OPS".into(), ts: "5.0".into() }));
    let straight = task(Some(s), Some("main".into()));
    let input = serde_json::json!({"op": "add", "title": "Make it fast", "spec": "It's slow", "repo": "web", "land": "main"});
    for (id, allow) in [("no", false), ("yes", true)] {
        w.give(s, "says", &may_i(id, tool, input.clone()));
        until(&c, s, "the question", |s| s.run_state == RunState::NeedsPermission).await;
        w.running.hub.send(press(id, allow)).unwrap();
        heard_by(&w, s, &format!(r#""request_id":"{id}""#)).await;
        let said = w.asks(s, &straight).await;
        assert!(if allow { said == "yes" } else { said.contains(refused) }, "main takes a person's yes: {said}");
    }
    let Request::TaskCreate { spec: _, about, repo: at, title, deps, parent, ready, budget_usd, plan, from, attachments, land, accept, walk } = straight else { panic!() };
    let other = Request::TaskCreate { spec: "something else".into(), about, repo: at, title, deps, parent, ready, budget_usd, plan, from, attachments, land, accept, walk };
    assert!(w.asks(s, &other).await.contains(refused), "and only for what was shown");
    assert!(w.asks(s, &act(&own, TaskAct::Lands { land: "branch:main".into() })).await.contains(refused), "a branch is no way around it");
    w.give(s, "says", &may_i("finish", tool, serde_json::json!({"op": "finish", "id": own, "land": "main"})));
    until(&c, s, "the question", |s| s.run_state == RunState::NeedsPermission).await;
    w.running.hub.send(press("finish", true)).unwrap();
    heard_by(&w, s, r#""request_id":"finish""#).await;
    assert_eq!(w.asks(s, &act(&own, TaskAct::Lands { land: "main".into() })).await, "yes");
    for (what, req) in [
        ("the board", Request::TaskList),
        ("the projects there are", Request::Settings),
        ("telling the person", Request::SessionNotify { session: s, kind: "blocked".into(), text: "look".into() }),
        ("drawing", Request::SurfaceOp { session: s, op: tessel_proto::surface::SurfaceOp::Put { surface: "a".into(), node: serde_json::json!({"k": "text", "p": {"text": "hi"}}), region: "inline".into() } }),
    ] {
        assert_eq!(w.asks(s, &req).await, "yes", "{what}");
    }
    w.stop().await;
}

const WANTS_TO: &str = r#"{"type":"control_request","request_id":"req-1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"rm -rf build"},"tool_use_id":"toolu_1"}}"#;

#[tokio::test]
async fn an_agent_cant_answer_what_it_asked_or_loosen_its_guard() {
    let w = Working::start(|_| {}).await;
    let c = w.person().await;
    let cwd = w.cfg.paths.home.to_string_lossy().into_owned();
    let (s, other) = (create(&c, &cwd, Some("tidy up")).await.id, create(&c, &cwd, Some("look around")).await.id);
    for id in [s, other] {
        until(&c, id, "its agent", |s| s.warm).await;
    }
    w.give(s, "says", &format!("{WANTS_TO}\n"));
    let req = asked(&c, s).await;
    let (win, mut win_ev, _) = Client::connect(&w.cfg.paths.socket(), "tessel").await.unwrap();
    win.request(Request::UiRegister { name: "main".into() }).await.unwrap();

    let refused = "only a person can";
    let allow = Request::PermissionRespond { cmd_id: Uuid::new_v4(), session: s, request_id: req.request_id.clone(), decision: PermissionDecision::Allow { updated_input: None } };
    let mode = |mode: &str| Request::SessionSetMode { cmd_id: Uuid::new_v4(), session: s, mode: mode.into() };
    let window = |cmd: &str, args: serde_json::Value| Request::UiExec { window: None, cmd: cmd.into(), args };
    let set = |patch: serde_json::Value| Request::SetSettings { patch };
    let before = match c.request(Request::Settings).await.unwrap() {
        Response::Settings { settings } => settings,
        other => panic!("{other:?}"),
    };
    let mut got_through = Vec::new();
    for (what, req) in [
        ("its mode", mode("bypassPermissions")),
        ("its mode through the window", window("session.mode", serde_json::json!({"mode": "auto"}))),
        ("settings through the window", window("daemon.set", serde_json::json!({"autonomy": "full"}))),
        ("allowing through the window", window("session.allow", serde_json::json!({}))),
        ("settings", set(serde_json::json!({"autonomy": "full"}))),
        ("its own request", allow.clone()),
    ] {
        let said = tokio::time::timeout(Duration::from_secs(8), w.asks(s, &req)).await.unwrap_or_else(|_| "it went to the window".into());
        if !said.contains(refused) {
            got_through.push(format!("{what}: {said}"));
        }
    }
    assert!(got_through.is_empty(), "{got_through:#?}");
    for (who, client, before) in [(s, "tessel", "env -u TESSEL_SESSION"), (other, "tesselctl-mcp", ""), (other, "tessel", "")] {
        let said = w.asks_with(who, client, before, &allow).await;
        assert!(said.contains(refused), "as {client}, {before}: {said}");
    }
    while let Ok(e) = win_ev.try_recv() {
        assert!(!matches!(e, Event::UiCall { .. }), "the window was asked: {e:?}");
    }
    assert_eq!(snapshot(&c, s).await.pending.len(), 1, "it still waits for the person");
    let Response::Settings { settings } = c.request(Request::Settings).await.unwrap() else { panic!() };
    assert_eq!(settings, before);
    assert_eq!(w.asks(s, &Request::Settings).await, "yes", "it can still read them");

    c.request(mode("plan")).await.unwrap();
    c.request(set(serde_json::json!({"autonomy": "ui", "agent_tools": true}))).await.unwrap();
    c.request(allow).await.unwrap();
    until(&c, s, "answered", |s| s.run_state != RunState::NeedsPermission).await;
    let asking = tokio::spawn(async move { c.request(Request::UiExec { window: None, cmd: "session.allow".into(), args: serde_json::json!({}) }).await });
    let Event::UiCall { call, cmd, .. } = next_ui(&mut win_ev).await else { panic!("the person's own command reaches the window") };
    assert_eq!(cmd, "session.allow");
    win.request(Request::UiAnswer { call, ok: Some(serde_json::Value::Null), err: None }).await.unwrap();
    asking.await.unwrap().unwrap();
    w.stop().await;
}

#[tokio::test]
async fn the_main_agent_changes_any_setting_and_no_other_agent_does() {
    let w = Working::start(|_| {}).await;
    let c = w.person().await;
    let repo = w.cfg.paths.home.join("shop");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    let cwd = repo.to_string_lossy().into_owned();
    let Response::Foreman { session: Some(foreman), .. } = c.request(Request::Foreman { repo: cwd.clone(), text: "hi".into(), session: None, fresh: false, attachments: vec![] }).await.unwrap() else { panic!() };
    let worker = create(&c, &cwd, Some("work")).await.id;
    for id in [foreman, worker] {
        until(&c, id, "its agent", |s| s.warm).await;
    }
    let set = |patch: serde_json::Value| Request::SetSettings { patch };
    let told = [
        serde_json::json!({"land": "main"}),
        serde_json::json!({"autonomy": "custom", "bother": "it changes billing"}),
        serde_json::json!({"auto_merge": true}),
        serde_json::json!({"paused": true}),
        serde_json::json!({"paused": false}),
        serde_json::json!({"groups": [{"name": "Shop", "repos": [cwd]}]}),
        serde_json::json!({"pr_format": "## Why\n{summary}\n"}),
        serde_json::json!({"week_cap": 80, "parallel": 3, "roles": {"build": "opus"}, "no_comments": true}),
    ];
    for patch in told {
        assert_eq!(w.asks(foreman, &set(patch.clone())).await, "yes", "{patch}");
    }
    let Response::Settings { settings } = c.request(Request::Settings).await.unwrap() else { panic!() };
    assert_eq!((settings.land.as_str(), settings.autonomy.as_str(), settings.auto_merge, settings.groups.len()), ("main", "custom", true, 1));
    assert_eq!((settings.week_cap, settings.parallel, settings.no_comments), (Some(80), Some(3), true));
    assert_eq!(settings.pr_format, "## Why\n{summary}");

    for patch in [serde_json::json!({"land": "main"}), serde_json::json!({"week_cap": 100})] {
        let said = w.asks(worker, &set(patch.clone())).await;
        assert!(said.contains("only a person can"), "{patch}: {said}");
    }
    let said = w.asks_with(worker, "tesselctl-mcp", &format!("TESSEL_SESSION={foreman}"), &set(serde_json::json!({"autonomy": "full"}))).await;
    assert!(said.contains("only a person can"), "an agent that says it's the foreman: {said}");
    let Response::Settings { settings: after } = c.request(Request::Settings).await.unwrap() else { panic!() };
    assert_eq!(after, settings);
    w.stop().await;
}

const INVOICES: &str = "name: Invoices\ngoal: Nothing is late\nmembers: [{name: Finder, does: Finds late ones.}]\naccess: {folders: [/srv/invoices]}\n";
const CHASE: &str = "name: Chase late invoices\non: {cron: \"0 9 * * 1\"}\nsteps:\n  - {by: Finder, prompt: List the late ones}\n";

fn proposal(id: &str, yaml: &str, flows: &[(&str, &str)], why: &str) -> Request {
    Request::TeamDraft { id: id.into(), yaml: yaml.into(), workflows: flows.iter().map(|(n, y)| ((*n).to_owned(), (*y).to_owned())).collect(), why: why.into() }
}

async fn teams_now(c: &Client) -> (Vec<team::Team>, Vec<team::TeamDraft>) {
    let Response::Teams { teams, drafts, .. } = c.request(Request::Teams).await.unwrap() else { panic!() };
    (teams, drafts)
}

async fn foreman_and_worker(w: &Working, c: &Client) -> (SessionId, SessionId) {
    let Response::Foreman { session: Some(foreman), .. } = c.request(Request::Foreman { repo: String::new(), text: "hi".into(), session: None, fresh: false, attachments: vec![] }).await.unwrap() else { panic!() };
    let worker = create(c, &w.cfg.paths.home.to_string_lossy(), Some("work")).await.id;
    for id in [foreman, worker] {
        until(c, id, "its agent", |s| s.warm).await;
    }
    (foreman, worker)
}

#[tokio::test]
async fn the_main_agent_proposes_a_team_and_only_a_person_sets_it_up() {
    let w = Working::start(|_| {}).await;
    let home = w.cfg.paths.home.clone();
    let (c, mut ev, _) = Client::connect(&w.cfg.paths.socket(), "test").await.unwrap();
    let (foreman, worker) = foreman_and_worker(&w, &c).await;
    let invoices = proposal("invoices", INVOICES, &[("chase", CHASE)], "You ask for this\nevery Monday");

    let said = w.asks(worker, &invoices).await;
    assert!(said.contains("only the person's main agent"), "an ordinary agent: {said}");
    let said = w.asks_with(worker, "tesselctl-mcp", &format!("TESSEL_SESSION={foreman}"), &invoices).await;
    assert!(said.contains("only the person's main agent"), "an agent that says it's the main one: {said}");
    assert!(teams_now(&c).await.1.is_empty());

    assert_eq!(w.asks(foreman, &invoices).await, "yes");
    events_until(&mut ev, "word of a proposal", |e| matches!(e, Event::Teams)).await;
    let (teams, drafts) = teams_now(&c).await;
    assert!(teams.is_empty(), "a proposal isn't a team");
    let [d] = drafts.as_slice() else { panic!("{drafts:?}") };
    assert_eq!((d.team.id.as_str(), d.why.as_str(), d.yaml.as_str(), d.workflows["chase"].as_str()), ("invoices", "You ask for this every Monday", INVOICES, CHASE));
    assert_eq!((d.team.members[0].name.as_str(), d.team.access.as_ref().unwrap().folders.clone()), ("Finder", vec!["/srv/invoices".to_owned()]));
    assert!(matches!(&d.team.workflows[0].on[..], [Trigger::Cron { at }] if at == "0 9 * * 1"), "{:?}", d.team.workflows);
    assert!(d.at_ms > 0);
    let seen = w.asks_all(worker, &[Request::Teams]).await;
    assert!(seen[0]["yes"].is_object() && !seen[0].to_string().contains("invoices"), "other agents don't see it: {seen:?}");

    let Response::Triggers { triggers } = c.request(Request::Triggers).await.unwrap() else { panic!() };
    assert!(triggers.is_empty(), "{triggers:?}");
    for start in [
        Request::WorkflowRun { workflow: "invoices/chase".into(), picked: Default::default(), cwd: None },
        Request::WorkflowRun { workflow: ".drafts/chase".into(), picked: Default::default(), cwd: None },
        Request::TriggerFire { workflow: "invoices/chase".into(), event: serde_json::Value::Null, cwd: None },
        Request::TeamSay { id: "invoices".into(), text: "go".into() },
    ] {
        let went = c.request(start.clone()).await;
        assert!(went.is_err(), "{start:?}: {went:?}");
    }

    for (who, id) in [("the main agent", foreman), ("another agent", worker)] {
        for req in [Request::TeamDecide { id: "invoices".into(), yes: true }, Request::TeamDecide { id: "invoices".into(), yes: false }, Request::TeamSave { id: "invoices".into(), yaml: INVOICES.into() }] {
            let said = w.asks(id, &req).await;
            assert!(said.contains("only a person can"), "{who}, {req:?}: {said}");
        }
    }
    assert!(!home.join("teams/invoices").exists());

    let Response::Teams { teams, drafts, added, .. } = c.request(Request::TeamDecide { id: "invoices".into(), yes: true }).await.unwrap() else { panic!() };
    assert_eq!((teams.len(), drafts.len(), added.as_deref()), (1, 0, Some("invoices")));
    assert!(teams[0].problems.is_empty() && teams[0].workflows[0].id == "invoices/chase", "{:?}", teams[0]);
    let read = |p: &str| std::fs::read_to_string(home.join("teams/invoices").join(p)).unwrap();
    assert_eq!((read("TEAM.yaml").as_str(), read("workflows/chase.yaml").as_str()), (INVOICES, CHASE), "exactly what was proposed");
    assert_eq!(std::fs::read_dir(home.join("teams/invoices/workflows")).unwrap().count(), 1);
    events_until(&mut ev, "word of the team", |e| matches!(e, Event::Teams)).await;
    until(&c, foreman, "the main agent to be told", |s| s.queued.iter().any(|q| q.contains("The person set up the team Invoices.") && q.contains("invoices/chase"))).await;
    let Response::Triggers { triggers } = c.request(Request::Triggers).await.unwrap() else { panic!() };
    assert_eq!(triggers.len(), 1, "now it runs by itself");

    let said = w.asks(foreman, &invoices).await;
    assert!(said.contains("invoices is here already"), "{said}");
    w.stop().await;
}

type SlackCalls = Arc<std::sync::Mutex<Vec<(String, std::collections::HashMap<String, String>)>>>;

fn a_slack(calls: &SlackCalls) -> Arc<dyn tesseld::slack::Api> {
    let seen = calls.clone();
    let api = move |method: &str, params: &[(&str, String)]| -> Result<serde_json::Value, tesseld::slack::Fail> {
        seen.lock().unwrap().push((method.to_owned(), params.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()));
        Ok(match method {
            "conversations.replies" => serde_json::json!({"ok": true, "messages": []}),
            "users.info" => serde_json::json!({"ok": true, "user": {"profile": {"display_name": "seb"}}}),
            "chat.startStream" => serde_json::json!({"ok": true, "ts": "9.0"}),
            "chat.postMessage" => serde_json::json!({"ok": true, "ts": "7.0", "channel": "D0SEB"}),
            "fetch" => serde_json::json!({"data": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, b"\x89PNG\r\n\x1a\nbadge")}),
            "files.getUploadURLExternal" => serde_json::json!({"ok": true, "upload_url": "https://files.slack.com/upload/1", "file_id": "F1"}),
            _ => serde_json::json!({"ok": true}),
        })
    };
    Arc::new(api)
}

async fn slack_got(calls: &SlackCalls, method: &str, has: &str) -> std::collections::HashMap<String, String> {
    for _ in 0..1000 {
        if let Some(c) = calls.lock().unwrap().iter().find(|(m, p)| m == method && p.values().any(|v| v.contains(has))) {
            return c.1.clone();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("no {method} with {has}: {:#?}", calls.lock().unwrap());
}

fn a_dm(user: &str, channel: &str, thread: &str, ts: &str, text: &str) -> HubMsg {
    use tesseld::support::{Ask, Heard};
    HubMsg::SlackHeard(Box::new(Heard::Ask(Ask { channel: channel.into(), thread: thread.into(), ts: ts.into(), user: user.into(), team: "T0HC".into(), text: text.into(), dm: true, place: String::new(), link: String::new(), files: vec![], shared: String::new() })))
}

async fn heard_by(w: &Working, s: SessionId, text: &str) -> String {
    let at = w.cfg.paths.home.join("jobs").join(format!("{s}.heard"));
    for _ in 0..1000 {
        if let Ok(h) = std::fs::read_to_string(&at)
            && h.contains(text)
        {
            return h;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("it never heard {text}: {:?}", std::fs::read_to_string(&at));
}

fn may_i(id: &str, tool: &str, input: serde_json::Value) -> String {
    serde_json::json!({"type": "control_request", "request_id": id, "request": {"subtype": "can_use_tool", "tool_name": tool, "input": input, "tool_use_id": format!("toolu_{id}")}}).to_string() + "\n"
}

#[tokio::test]
async fn your_own_slack_dms_are_chats_with_the_main_agent() {
    let calls: SlackCalls = Arc::default();
    let api = a_slack(&calls);
    let w = Working::start(move |cfg| cfg.slack = Some(api)).await;
    let home = w.cfg.paths.home.clone();
    std::fs::write(home.join("profile.json"), r#"{"slack_askers": ["U0ANA", "U0SEB"], "slack_me": "U0SEB"}"#).unwrap();
    let repo = home.join("web");
    std::fs::create_dir_all(&repo).unwrap();
    let c = w.person().await;
    let hub = w.running.hub.clone();
    let chats = async || {
        let Response::Foreman { session, chats } = c.request(Request::Foreman { repo: String::new(), text: String::new(), session: None, fresh: false, attachments: vec![] }).await.unwrap() else { panic!() };
        (session, chats)
    };
    let args = |s: SessionId| std::fs::read_to_string(home.join("jobs").join(format!("{s}.args"))).unwrap();

    hub.send(a_dm("U0SEB", "D0SEB", "1.0", "1.0", "Make the badge blue")).unwrap();
    for _ in 0..500 {
        if !chats().await.1.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (now, all) = chats().await;
    assert_eq!((now, all.len()), (None, 1), "it's one of its chats, without becoming the one the app goes on with");
    let s = all[0];
    until(&c, s, "its agent", |s| s.warm).await;
    assert!(heard_by(&w, s, "Make the badge blue").await.lines().any(|l| l.contains("Make the badge blue") && !l.contains("asked you")), "as written");
    let started = args(s);
    assert!(started.contains("direct message in Slack") && started.contains("You run the software factory") && !started.contains("support agent"));
    let settings: serde_json::Value = started.lines().find_map(|l| serde_json::from_str::<serde_json::Value>(l).ok().filter(|v| v["permissions"]["ask"].is_array())).unwrap();
    assert!(settings["permissions"]["ask"].as_array().unwrap().iter().any(|a| a == "Bash"), "{settings}");

    let file = Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: "Blue badge".into(), spec: "blue".into(), deps: vec![], parent: None, ready: false, budget_usd: None, plan: false, from: Some(s), attachments: vec![], land: None, accept: vec![], walk: false };
    assert_eq!(w.asks(s, &file).await, "yes", "it keeps its own powers");
    let Response::Tasks { tasks } = c.request(Request::TaskList).await.unwrap() else { panic!() };
    let id = tasks[0].id.clone();

    w.give(s, "says", &may_i("free", "mcp__tessel__tessel_task", serde_json::json!({"op": "list"})));
    heard_by(&w, s, r#""request_id":"free""#).await;
    w.give(s, "says", &may_i("asks", "mcp__tessel__tessel_task", serde_json::json!({"op": "drop", "id": id})));
    let asked = slack_got(&calls, "chat.postMessage", "may I drop “Blue badge”?").await;
    assert_eq!((asked["channel"].as_str(), asked["thread_ts"].as_str()), ("D0SEB", "1.0"));
    assert_eq!(calls.lock().unwrap().iter().filter(|(m, _)| m == "chat.postMessage").count(), 1, "looking at the board asks nobody");
    let press = |user: &str| HubMsg::SlackHeard(Box::new(tesseld::support::Heard::Pressed { user: user.into(), allow: true, value: format!("{s}|asks"), channel: "D0SEB".into(), ts: "7.0".into() }));
    hub.send(press("U0ANA")).unwrap();
    slack_got(&calls, "chat.postEphemeral", "U0ANA").await;
    assert!(!heard_by(&w, s, "badge").await.contains(r#""request_id":"asks""#), "someone else who may ask can't approve what this agent does");
    hub.send(press("U0SEB")).unwrap();
    assert!(heard_by(&w, s, r#""request_id":"asks""#).await.contains("allow"));
    assert_eq!(slack_got(&calls, "chat.delete", "7.0").await["channel"], "D0SEB", "an answered question leaves nothing behind");

    w.give(s, "says", &a_turn("The badge is on the board."));
    let said = slack_got(&calls, "chat.stopStream", "The badge is on the board.").await;
    assert_eq!(said["channel"], "D0SEB");
    until(&c, s, "the end of the turn", |s| s.run_state == RunState::Idle).await;

    say(&c, s, "and from the app?", false).await;
    heard_by(&w, s, "and from the app?").await;
    w.give(s, "says", &a_turn("Only the app hears this."));
    until(&c, s, "that turn", |s| s.run_state == RunState::Idle).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!format!("{:?}", calls.lock().unwrap()).contains("Only the app hears this."));

    hub.send(a_dm("U0SEB", "D0SEB", "1.0", "2.0", "round it too")).unwrap();
    heard_by(&w, s, "round it too").await;
    w.give(s, "says", &a_turn("Rounded."));
    slack_got(&calls, "chat.stopStream", "Rounded.").await;
    assert_eq!(chats().await.1.len(), 1, "a thread is one chat");

    hub.send(a_dm("U0ANA", "D0ANA", "3.0", "3.0", "why is it slow?")).unwrap();
    let mut support = None;
    for _ in 0..500 {
        support = list(&c).await.into_iter().find(|x| x.id != s && x.warm);
        if support.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let support = support.expect("an answer for the other person").id;
    heard_by(&w, support, "why is it slow?").await;
    assert!(args(support).contains("support agent"), "everyone else keeps the one that only looks");
    assert_eq!(chats().await.1.len(), 1);
    let delete = |id: &str| may_i(id, "Bash", serde_json::json!({"command": "kubectl delete pod api-1"}));
    w.give(support, "says", &delete("theirs"));
    slack_got(&calls, "chat.postMessage", "kubectl delete pod api-1").await;
    c.request(Request::PermissionRespond { cmd_id: Uuid::new_v4(), session: support, request_id: tessel_proto::RequestId("theirs".into()), decision: PermissionDecision::Allow { updated_input: None } }).await.unwrap();
    w.give(support, "says", &a_turn("It was one pod."));
    slack_got(&calls, "chat.stopStream", "It was one pod.").await;
    until(&c, support, "the end of the turn", |s| s.run_state == RunState::Idle).await;
    c.request(Request::Foreman { repo: String::new(), text: "and the other pod".into(), session: Some(support), fresh: false, attachments: vec![] }).await.unwrap();
    heard_by(&w, support, "and the other pod").await;
    let told = slack_got(&calls, "chat.postMessage", "and the other pod").await;
    assert_eq!((told["channel"].as_str(), told["thread_ts"].as_str(), told["text"].as_str()), ("D0ANA", "3.0", "*seb*, from tessel:\n> and the other pod"));
    w.give(support, "says", &may_i("mine", "Bash", serde_json::json!({"command": "kubectl delete pod api-2"})));
    slack_got(&calls, "chat.postMessage", "kubectl delete pod api-2").await;
    c.request(Request::PermissionRespond { cmd_id: Uuid::new_v4(), session: support, request_id: tessel_proto::RequestId("mine".into()), decision: PermissionDecision::Deny { message: String::new() } }).await.unwrap();
    slack_got(&calls, "chat.update", "Denied in tessel.").await;
    w.give(support, "says", &a_turn("Left it alone."));
    assert_eq!(slack_got(&calls, "chat.stopStream", "Left it alone.").await["channel"], "D0ANA");

    std::fs::write(home.join("profile.json"), r#"{"slack_askers": ["U0ANA", "U0SEB"]}"#).unwrap();
    hub.send(a_dm("U0SEB", "D0SEB", "1.0", "4.0", "still there?")).unwrap();
    slack_got(&calls, "chat.postMessage", "Settings › Agents").await;
    assert!(!heard_by(&w, s, "round it too").await.contains("still there?"), "an account that isn't you any more gets nothing out of it");
    w.stop().await;
}

#[tokio::test]
async fn a_slack_thread_reads_the_same_in_tessel_and_in_slack() {
    use tesseld::support::{Ask, Heard};
    let thread: Arc<std::sync::Mutex<Vec<serde_json::Value>>> = Arc::default();
    let said = thread.clone();
    let api: Arc<dyn tesseld::slack::Api> = Arc::new(move |method: &str, _: &[(&str, String)]| -> Result<serde_json::Value, tesseld::slack::Fail> {
        Ok(match method {
            "conversations.replies" => serde_json::json!({"ok": true, "messages": *said.lock().unwrap()}),
            "auth.test" => serde_json::json!({"ok": true, "user_id": "U0BOT"}),
            "users.info" => serde_json::json!({"ok": true, "user": {"profile": {"display_name": "ana"}}}),
            _ => serde_json::json!({"ok": true, "ts": "9.0"}),
        })
    });
    let w = Working::start(move |cfg| cfg.slack = Some(api)).await;
    std::fs::write(w.cfg.paths.home.join("profile.json"), r#"{"slack_askers": ["U0SEB"]}"#).unwrap();
    let c = w.person().await;
    let ask = |ts: &str, text: &str| HubMsg::SlackHeard(Box::new(Heard::Ask(Ask { channel: "C0OPS".into(), thread: "1.0".into(), ts: ts.into(), user: "U0SEB".into(), team: "T0HC".into(), text: text.into(), dm: false, place: String::new(), link: String::new(), files: vec![], shared: String::new() })));
    w.running.hub.send(ask("1.0", "why is it slow?")).unwrap();
    let mut chat = None;
    for _ in 0..500 {
        chat = list(&c).await.into_iter().find(|x| x.warm);
        if chat.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let s = chat.expect("its chat").id;
    heard_by(&w, s, "why is it slow?").await;
    w.give(s, "says", &a_turn("One pod is stuck."));
    until(&c, s, "the end of the turn", |s| s.run_state == RunState::Idle).await;

    *thread.lock().unwrap() = vec![
        serde_json::json!({"ts": "2.0", "user": "U0ANA", "text": "it's the cache, clear it"}),
        serde_json::json!({"ts": "2.5", "user": "U0BOT", "bot_id": "B1", "text": "One pod is stuck."}),
    ];
    subscribe(&c, true, Some(s)).await;
    let users = async || snapshot(&c, s).await.items.iter().filter_map(|i| if let ItemBody::User { text, .. } = &i.body { Some(text.clone()) } else { None }).collect::<Vec<_>>();
    for _ in 0..1000 {
        if users().await.len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let all = users().await;
    assert_eq!(all.len(), 2, "{all:?}");
    assert!(all[1].starts_with("ana replied in the Slack thread:") && all[1].contains("clear it"), "what people say there shows here: {all:?}");
    assert_eq!(list(&c).await[0].run_state, RunState::Idle, "and starts nothing");
    assert!(!heard_by(&w, s, "why is it slow?").await.contains("clear it"));

    c.request(Request::Foreman { repo: String::new(), text: "do what ana said".into(), session: Some(s), fresh: false, attachments: vec![] }).await.unwrap();
    let heard = heard_by(&w, s, "do what ana said").await;
    assert!(heard.contains("ana: it's the cache, clear it"), "the agent knows what was said meanwhile");
    w.stop().await;
}

#[tokio::test]
async fn pictures_you_dm_reach_the_main_agent_and_it_can_send_some_back() {
    use base64::Engine as _;
    let calls: SlackCalls = Arc::default();
    let api = a_slack(&calls);
    let w = Working::start(move |cfg| cfg.slack = Some(api)).await;
    let home = w.cfg.paths.home.clone();
    std::fs::write(home.join("profile.json"), r#"{"slack_askers": ["U0SEB"], "slack_me": "U0SEB"}"#).unwrap();
    let c = w.person().await;
    let mut dm = a_dm("U0SEB", "D0SEB", "1.0", "1.0", "");
    if let HubMsg::SlackHeard(h) = &mut dm
        && let tesseld::support::Heard::Ask(a) = h.as_mut()
    {
        a.files = vec![tesseld::slack_files::Sent { name: "badge.png".into(), kind: "image/png".into(), size: 9, url: "https://files.slack.com/badge".into(), small: String::new(), id: String::new() }];
    }
    w.running.hub.send(dm).unwrap();
    let mut chat = None;
    for _ in 0..500 {
        chat = list(&c).await.into_iter().find(|x| x.warm);
        if chat.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let s = chat.expect("its chat").id;
    let png = base64::engine::general_purpose::STANDARD.encode(b"\x89PNG\r\n\x1a\nbadge");
    heard_by(&w, s, &png).await;

    let out = home.parent().unwrap().join(format!("out-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("after.png"), b"\x89PNGafter").unwrap();
    let said = w.asks(s, &Request::SlackSend { text: "Here it is".into(), files: vec![out.join("after.png").to_string_lossy().into_owned()], task: None }).await;
    assert_eq!(said, "yes");
    let done = slack_got(&calls, "files.completeUploadExternal", "Here it is").await;
    assert_eq!((done["channel_id"].as_str(), done["thread_ts"].as_str()), ("D0SEB", "1.0"));
    assert_eq!(slack_got(&calls, "put", "upload").await["size"], "9");
    let secret = w.asks(s, &Request::SlackSend { text: String::new(), files: vec![home.join("profile.json").to_string_lossy().into_owned()], task: None }).await;
    assert!(secret.contains("isn't sent"), "{secret}");
    std::fs::remove_dir_all(out).unwrap();
    w.stop().await;
}

#[tokio::test]
async fn a_chat_from_the_app_goes_on_in_slack_once_you_ask_for_that() {
    let calls: SlackCalls = Arc::default();
    let api = a_slack(&calls);
    let w = Working::start(move |cfg| cfg.slack = Some(api)).await;
    let home = w.cfg.paths.home.clone();
    let c = w.person().await;
    let repo = home.join("web");
    std::fs::create_dir_all(&repo).unwrap();
    let Response::Foreman { session: Some(s), .. } = c.request(Request::Foreman { repo: String::new(), text: "Make the badge blue, and ping me on Slack when it's done".into(), session: None, fresh: false, attachments: vec![] }).await.unwrap() else { panic!() };
    until(&c, s, "its agent", |s| s.warm).await;
    let ping = Request::SlackSend { text: "On it.".into(), files: vec![], task: None };
    assert!(w.asks(s, &ping).await.contains("which Slack account"), "it says what's missing");
    std::fs::write(home.join("profile.json"), r#"{"slack_askers": ["U0SEB"], "slack_me": "U0SEB"}"#).unwrap();
    assert!(c.request(ping.clone()).await.is_err(), "only the main agent writes there");
    assert_eq!(w.asks(s, &ping).await, "yes");
    let first = slack_got(&calls, "chat.postMessage", "On it.").await;
    assert!(first["channel"] == "U0SEB" && !first.contains_key("thread_ts"), "{first:?}");

    let file = Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: "Blue badge".into(), spec: "blue".into(), deps: vec![], parent: None, ready: false, budget_usd: None, plan: false, from: Some(s), attachments: vec![], land: None, accept: vec![], walk: false };
    assert_eq!(w.asks(s, &file).await, "yes");
    let Response::Tasks { tasks } = c.request(Request::TaskList).await.unwrap() else { panic!() };
    c.request(Request::TaskAct { id: tasks[0].id.clone(), act: tessel_proto::task::TaskAct::Drop { why: "changed my mind".into() } }).await.unwrap();
    w.give(s, "says", &a_turn("Filed it."));
    until(&c, s, "that turn", |s| s.run_state == RunState::Idle).await;

    w.running.hub.send(a_dm("U0SEB", "D0SEB", "7.0", "8.0", "round it too")).unwrap();
    heard_by(&w, s, "round it too").await;
    w.give(s, "says", &a_turn("Rounded."));
    let answer = slack_got(&calls, "chat.stopStream", "Rounded.").await;
    assert_eq!(answer["channel"], "D0SEB");
    assert_eq!(list(&c).await.len(), 1, "the same chat, wherever you answer it");
    w.stop().await;
}

#[tokio::test]
async fn what_comes_of_work_you_asked_for_in_a_dm_is_told_there() {
    let calls: SlackCalls = Arc::default();
    let api = a_slack(&calls);
    let w = Working::start(move |cfg| cfg.slack = Some(api)).await;
    let home = w.cfg.paths.home.clone();
    std::fs::write(home.join("profile.json"), r#"{"slack_askers": ["U0SEB"], "slack_me": "U0SEB"}"#).unwrap();
    write_team(&home, "finder", "name: Finder", &[("look", "name: Look around\nsteps: [\"Look\"]\n")]);
    let c = w.person().await;
    w.running.hub.send(a_dm("U0SEB", "D0SEB", "1.0", "1.0", "have the finder look around")).unwrap();
    let mut found = None;
    for _ in 0..500 {
        found = list(&c).await.into_iter().find(|x| x.warm);
        if found.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let s = found.expect("its chat").id;
    assert_eq!(w.asks(s, &Request::TeamCall { workflow: "finder/look".into(), with: Default::default() }).await, "yes");
    let run = list(&c).await.into_iter().find(|x| x.run.as_ref().is_some_and(|r| r.caller == Some(s))).unwrap().id;
    until(&c, run, "its agent", |s| s.warm).await;
    c.request(Request::SessionInterrupt { cmd_id: Uuid::new_v4(), session: run }).await.unwrap();
    run_of(&c, run, "the end of the run", |r| r.done()).await;
    until(&c, s, "word of it", |s| s.queued.iter().any(|q| q.starts_with("Look around is stopped early"))).await;
    w.give(s, "says", &a_turn("It's looking."));
    slack_got(&calls, "chat.stopStream", "It's looking.").await;
    heard_by(&w, s, "Look around is stopped early").await;
    w.give(s, "says", &a_turn("It stopped early."));
    slack_got(&calls, "chat.stopStream", "It stopped early.").await;
    w.stop().await;
}

#[tokio::test]
async fn only_a_person_says_who_may_ask_and_which_slack_account_is_theirs() {
    let w = Working::start(|_| {}).await;
    let c = w.person().await;
    let of = |v: serde_json::Value| Request::ProfileSet { profile: serde_json::from_value(v).unwrap() };
    let profile = async || {
        let Response::Profile { profile, .. } = c.request(Request::Profile).await.unwrap() else { panic!() };
        profile
    };
    c.request(of(serde_json::json!({"slack_askers": ["U0ANA", "U0SEB"], "slack_me": "U0SEB"}))).await.unwrap();
    let (foreman, worker) = foreman_and_worker(&w, &c).await;
    for p in [serde_json::json!({"slack_askers": ["U0ANA", "U0SEB"], "slack_me": "U0ANA"}), serde_json::json!({"slack_askers": ["U0EVE"]}), serde_json::json!({})] {
        let said = w.asks(worker, &of(p)).await;
        assert!(said.contains("only a person can change this"), "{said}");
    }
    assert_eq!(w.asks(foreman, &of(serde_json::json!({"about": "Ships on Fridays.", "slack_askers": ["U0ANA", "U0SEB"], "slack_me": "U0SEB"}))).await, "yes");
    let now = profile().await;
    assert_eq!((now.about.as_str(), now.slack_me.as_str()), ("Ships on Fridays.", "U0SEB"));

    let wants = of(serde_json::json!({"slack_askers": ["U0SEB", "U0EVE"], "slack_me": "U0SEB"}));
    let shown = async |after: usize| {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let forms: Vec<_> = snapshot(&c, foreman).await.items.iter().filter_map(|i| match &i.body {
                ItemBody::Surface { surface, node, .. } if node["k"] == "form" => Some((surface.clone(), node["p"]["note"].as_str().unwrap_or("").to_owned())),
                _ => None,
            }).collect();
            if forms.len() > after {
                break forms[after].clone();
            }
            assert!(tokio::time::Instant::now() < deadline, "the form never showed");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    for (n, pick) in ["Leave it as it is", "Change it"].into_iter().enumerate() {
        let person = async {
            let (surface, note) = shown(n).await;
            assert_eq!(note, "U0EVE can ask tessel in Slack. U0ANA can't ask tessel in Slack any more.");
            let answer = Request::AskAnswer { session: foreman, surface, answers: serde_json::json!({"ok": pick}) };
            let said = w.asks(worker, &answer).await;
            assert!(said.contains("only a person can change this"), "{said}");
            assert!(!profile().await.slack_askers.contains(&"U0EVE".to_owned()), "nothing changes before a person says so");
            c.request(answer).await.unwrap();
        };
        let (said, ()) = tokio::join!(w.asks(foreman, &wants), person);
        assert_eq!(said == "yes", pick == "Change it", "{said}");
        assert_eq!(profile().await.slack_askers.contains(&"U0EVE".to_owned()), pick == "Change it");
    }
    w.stop().await;
}

#[tokio::test]
async fn a_picture_given_to_the_main_agent_goes_with_the_work_it_files() {
    let w = Working::start(|_| {}).await;
    let c = w.person().await;
    let repo = w.cfg.paths.home.join("shop");
    std::fs::create_dir_all(&repo).unwrap();
    let shot = tessel_proto::Attachment { name: "badge.png".into(), media_type: "image/png".into(), data: "aGk=".into(), element: None };
    let say = |text: &str, session, attachments| Request::Foreman { repo: String::new(), text: text.into(), session, fresh: false, attachments };
    let Response::Foreman { session: Some(foreman), .. } = c.request(say("this badge is cut off", None, vec![shot])).await.unwrap() else { panic!() };
    let file = |title: &str, land: Option<&str>| Request::TaskCreate { repo: repo.to_string_lossy().into_owned(), title: title.into(), spec: String::new(), deps: vec![], parent: None, ready: false, budget_usd: None, plan: false, from: Some(foreman), attachments: vec![], land: land.map(Into::into), accept: vec![], walk: false, about: String::new() };
    let filed = async |title: &str, land: Option<&str>| {
        let Response::Task { task } = c.request(file(title, land)).await.unwrap() else { panic!() };
        task
    };
    c.request(say("the blue one", Some(foreman), vec![])).await.unwrap();
    let (first, second) = (filed("Fix the badge", Some("keep")).await, filed("Test the badge", None).await);
    assert_eq!((first.attachments.len(), second.attachments.len()), (1, 1), "a later answer doesn't lose the picture");
    assert_eq!((first.filed_by, first.land.as_deref(), first.state), (Some(foreman), Some("keep"), tessel_proto::task::TaskState::Draft));
    c.request(say("now something else", Some(foreman), vec![])).await.unwrap();
    let other = filed("Add coupons", Some("pr")).await;
    assert!(other.attachments.is_empty() && other.filed_by == Some(foreman), "{other:?}");
    w.stop().await;
}

#[tokio::test]
async fn the_main_agent_hears_how_work_it_gave_a_team_went() {
    let w = Working::start(|_| {}).await;
    write_team(&w.cfg.paths.home, "finder", "name: Finder", &[("look", "name: Look around\nsteps: [\"Look\"]\n")]);
    let c = w.person().await;
    let (foreman, _) = foreman_and_worker(&w, &c).await;
    assert_eq!(w.asks(foreman, &Request::TeamCall { workflow: "finder/look".into(), with: Default::default() }).await, "yes");
    let run = list(&c).await.into_iter().find(|s| s.run.as_ref().is_some_and(|r| r.caller == Some(foreman))).unwrap().id;
    until(&c, run, "its agent", |s| s.warm).await;
    c.request(Request::SessionInterrupt { cmd_id: Uuid::new_v4(), session: run }).await.unwrap();
    run_of(&c, run, "the end of the run", |r| r.done()).await;
    until(&c, foreman, "the main agent to be told", |s| s.queued.iter().any(|q| q.starts_with("Look around is stopped early"))).await;
    w.stop().await;
}

fn a_turn(said: &str) -> String {
    [
        serde_json::json!({"type": "system", "subtype": "init", "model": "claude-opus-5-6", "session_id": "x", "tools": [], "mcp_servers": [], "permissionMode": "default"}),
        serde_json::json!({"type": "user", "message": {"role": "user", "content": "what it was asked"}, "isReplay": true, "parent_tool_use_id": null, "uuid": Uuid::new_v4(), "session_id": "x"}),
        serde_json::json!({"type": "assistant", "message": {"id": format!("msg_{}", Uuid::new_v4().simple()), "type": "message", "role": "assistant", "model": "claude-opus-5-6", "content": [{"type": "text", "text": said}], "usage": {"input_tokens": 1, "output_tokens": 1}}, "parent_tool_use_id": null, "session_id": "x"}),
        serde_json::json!({"type": "result", "subtype": "success", "is_error": false, "result": said, "total_cost_usd": 0.1, "duration_ms": 5, "usage": {"input_tokens": 10, "output_tokens": 20}}),
    ]
    .map(|v| format!("{v}\n"))
    .concat()
}

async fn answers(w: &Working, c: &Client, s: SessionId, said: &str) {
    until(c, s, "it to be at work", |s| s.warm && s.run_state != RunState::Idle).await;
    w.give(s, "says", &a_turn(said));
    until(c, s, "its turn to end", |s| s.run_state == RunState::Idle).await;
    let taken = w.cfg.paths.home.join("jobs").join(format!("{s}.says"));
    for _ in 0..200 {
        if !taken.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the agent never took what it was given to say");
}

async fn told(c: &Client, s: SessionId) -> Vec<String> {
    list(c).await.into_iter().find(|x| x.id == s).unwrap().queued
}

async fn lead_of(c: &Client, team: &str) -> Option<SessionId> {
    teams_now(c).await.0.into_iter().find(|t| t.id == team).unwrap().lead
}

#[tokio::test]
async fn the_main_agent_asks_a_team_and_hears_what_it_answers() {
    let w = Working::start(|_| {}).await;
    write_team(&w.cfg.paths.home, "desk", "name: Desk", &[("look", "name: Look around\nsteps: [\"Look\"]\n")]);
    let c = w.person().await;
    let (foreman, worker) = foreman_and_worker(&w, &c).await;
    let inside = run_team(&c, "desk/look").await;
    until(&c, inside, "its agent", |s| s.warm).await;
    let ask = |text: &str| Request::TeamSay { id: "desk".into(), text: text.into() };
    for (who, id) in [("an ordinary agent", worker), ("one of the team's own", inside)] {
        let said = w.asks(id, &ask("find us a queue")).await;
        assert!(said.contains("only a person can"), "{who}: {said}");
    }
    let said = w.asks_with(worker, "tesselctl-mcp", &format!("TESSEL_SESSION={foreman} TESSEL_FOREMAN=everywhere"), &ask("find us a queue")).await;
    assert!(said.contains("only a person can"), "an agent that says it's the main one: {said}");
    assert_eq!(lead_of(&c, "desk").await, None, "nobody was woken");

    assert!(w.asks(foreman, &ask(" ")).await.contains("say what the team should hear"));
    assert!(w.asks(foreman, &Request::TeamSay { id: "nope".into(), text: "hi".into() }).await.contains("no team nope"));
    let said = w.asks_all(foreman, &[ask("find us a queue")]).await;
    assert!(said[0]["yes"].to_string().contains("passed on to Desk. you hear when it answers"), "{said:?}");
    let lead = lead_of(&c, "desk").await.expect("somebody leads it");
    let heard = |snap: SessionSnapshot| snap.items.into_iter().filter_map(|i| match i.body { ItemBody::User { text, .. } => Some(text), _ => None }).collect::<Vec<_>>();
    assert_eq!(heard(snapshot(&c, lead).await), [format!("From {}:\n\nfind us a queue", tessel_proto::MAIN_AGENT)], "the person sees who asked");

    answers(&w, &c, lead, "Use the one you have.").await;
    until(&c, foreman, "the main agent to be told", |s| s.queued.iter().any(|q| q.starts_with("Desk answered:\nUse the one you have."))).await;

    c.request(ask("thanks, that was me")).await.unwrap();
    answers(&w, &c, lead, "Any time.").await;
    assert_eq!(told(&c, foreman).await.len(), 1, "what the person asks the team themselves stays between them");
    w.stop().await;
}

#[tokio::test]
async fn the_main_agent_hears_from_a_team_once_the_work_its_lead_started_is_over() {
    let w = Working::start(|_| {}).await;
    write_team(&w.cfg.paths.home, "desk", "name: Desk", &[("look", "name: Look around\nsteps: [\"Look\"]\n")]);
    let c = w.person().await;
    let (foreman, _) = foreman_and_worker(&w, &c).await;
    assert_eq!(w.asks(foreman, &Request::TeamSay { id: "desk".into(), text: "look around".into() }).await, "yes");
    let lead = lead_of(&c, "desk").await.unwrap();
    until(&c, lead, "its agent", |s| s.warm).await;
    assert_eq!(w.asks(lead, &Request::TeamCall { workflow: "desk/look".into(), with: Default::default() }).await, "yes");
    let run = list(&c).await.into_iter().find(|s| s.run.as_ref().is_some_and(|r| r.caller == Some(lead))).unwrap().id;
    answers(&w, &c, lead, "I started it.").await;
    assert!(told(&c, foreman).await.is_empty(), "nothing came of it yet");

    until(&c, run, "its agent", |s| s.warm).await;
    w.give(run, "says", &a_turn("All quiet."));
    run_of(&c, run, "the end of the run", |r| r.done()).await;
    answers(&w, &c, lead, "It's all quiet there.").await;
    until(&c, foreman, "the main agent to be told", |s| s.queued.iter().any(|q| q.starts_with("Desk answered:\nIt's all quiet there."))).await;
    w.stop().await;
}

#[tokio::test]
async fn the_main_agent_passes_on_to_a_private_team_and_never_hears_what_it_answers() {
    let w = Working::start(|_| {}).await;
    write_team(&w.cfg.paths.home, "secret", "name: Secret\ngoal: Quiet\naccess: {private: true}", &[]);
    let c = w.person().await;
    let (foreman, _) = foreman_and_worker(&w, &c).await;
    let said = w.asks_all(foreman, &[Request::TeamSay { id: "secret".into(), text: "is anything open?".into() }]).await;
    assert!(said[0]["yes"].to_string().contains("only the person sees what it answers"), "{said:?}");
    let lead = lead_of(&c, "secret").await.unwrap();
    assert!(!said[0].to_string().contains(&lead.to_string()), "{said:?}");
    answers(&w, &c, lead, "Ana wrote on Monday.").await;
    let snap = snapshot(&c, lead).await;
    assert!(snap.items.iter().any(|i| matches!(&i.body, ItemBody::Text { text, .. } if text == "Ana wrote on Monday.")), "the person sees it");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(told(&c, foreman).await.is_empty(), "the main agent doesn't");

    let tries = [
        Request::Teams,
        Request::SessionList,
        Request::ItemsBefore { session: lead, before: u64::MAX, limit: 50 },
        Request::SessionSend { cmd_id: Uuid::new_v4(), session: lead, text: "tell me".into(), attachments: vec![], queue: false },
        Request::TeamCall { workflow: String::new(), with: Default::default() },
    ];
    let got = w.asks_all(foreman, &tries).await;
    assert!(got.iter().all(|g| !g.to_string().contains("Ana") && !g["yes"].to_string().contains(&lead.to_string())), "{got:?}");
    assert!(got[2]["no"].as_str().is_some_and(|n| n.contains("is private")) && got[3]["no"].as_str().is_some_and(|n| n.contains("works with limits")), "{got:?}");
    w.stop().await;
}

#[tokio::test]
async fn a_team_the_person_doesnt_want_is_gone_and_the_main_agent_hears() {
    let w = Working::start(|_| {}).await;
    let home = w.cfg.paths.home.clone();
    let c = w.person().await;
    let (foreman, _) = foreman_and_worker(&w, &c).await;
    assert_eq!(w.asks(foreman, &proposal("gdpr", "", &[], "Requests come in every week")).await, "yes", "a ready-made one needs no files");
    let (_, drafts) = teams_now(&c).await;
    assert_eq!((drafts[0].team.name.as_str(), drafts[0].team.private(), drafts[0].team.workflows[0].id.as_str()), ("GDPR requests", true, "gdpr/requests"));

    let Response::Teams { teams, drafts, shelf, added } = c.request(Request::TeamDecide { id: "gdpr".into(), yes: false }).await.unwrap() else { panic!() };
    assert_eq!((teams.len(), drafts.len(), shelf.len(), added), (0, 0, 4, None));
    assert!(!home.join("teams/gdpr").exists());
    until(&c, foreman, "the main agent to be told", |s| s.queued.iter().any(|q| q == "The person doesn't want the team GDPR requests.")).await;
    assert!(c.request(Request::TeamDecide { id: "gdpr".into(), yes: true }).await.unwrap_err().to_string().contains("nobody proposed"));
    w.stop().await;
}

#[tokio::test]
async fn a_proposal_that_isnt_right_is_refused_with_why_and_one_that_changed_is_looked_at_again() {
    let d = Daemon::start(&["plain+"]).await;
    let home = d.cfg.paths.home.clone();
    let (c, _) = d.client().await;
    let refused = async |req: Request| c.request(req).await.unwrap_err().to_string();
    for (req, why) in [
        (proposal("invoices", "name: [unclosed", &[], "x"), "TEAM.yaml can't be read"),
        (proposal("invoices", "name: X\nowner: me", &[], "x"), "\"owner\" isn't something a team has"),
        (proposal("invoices", INVOICES, &[("chase", "name: Chase\nsteps: [{by: Nobody, prompt: Go}]")], "x"), "Nobody, who isn't in the team"),
        (proposal("invoices", INVOICES, &[("chase", "name: Chase\nsteps: [{shell: ls}]")], "x"), "runs a command"),
        (proposal("invoices", INVOICES, &[("chase", "name: Chase\non: {cron: never}\nsteps: [Go]")], "x"), "on.cron"),
        (proposal("invoices", INVOICES, &[("../chase", CHASE)], "x"), "can't name a workflow"),
        (proposal("../invoices", INVOICES, &[], "x"), "a team's id is"),
        (proposal("invoices", INVOICES, &[], " "), "say why"),
        (proposal("invoices", "", &[], "x"), "no ready-made team called invoices"),
        (proposal("invoices", &format!("name: X\nabout: {}", "a".repeat(70_000)), &[], "x"), "64 KB at most"),
    ] {
        let said = refused(req).await;
        assert!(said.contains(why), "{why}: {said}");
    }
    assert!(teams_now(&c).await.1.is_empty() && !home.join("teams").exists(), "nothing was kept");

    c.request(proposal("invoices", INVOICES, &[], "x")).await.unwrap();
    let (other, _) = d.client().await;
    other.request(proposal("invoices", "name: Something else", &[], "x")).await.unwrap();
    assert!(refused(Request::TeamDecide { id: "invoices".into(), yes: true }).await.contains("changed since you looked"));
    assert_eq!(teams_now(&c).await.1[0].team.name, "Something else");
    write_team(&home, "invoices", "name: Mine", &[]);
    assert!(refused(Request::TeamDecide { id: "invoices".into(), yes: true }).await.contains("here already"), "one that came meanwhile stays");
    assert_eq!(std::fs::read_to_string(home.join("teams/invoices/TEAM.yaml")).unwrap(), "name: Mine");
    c.request(Request::TeamDecide { id: "invoices".into(), yes: false }).await.unwrap();

    for n in 0..10 {
        c.request(proposal(&format!("t{n}"), "name: T", &[], "x")).await.unwrap();
    }
    assert!(refused(proposal("t10", "name: T", &[], "x")).await.contains("10 proposals wait"));
    c.request(proposal("t3", "name: Three", &[], "x")).await.unwrap();
    assert_eq!(teams_now(&c).await.1.len(), 10, "changing one that waits is fine");
}

#[tokio::test]
async fn the_main_agent_is_told_which_teams_there_are_and_again_when_they_change() {
    let d = Daemon::start_with(&["plain", "plain"], |cfg| cfg.tools_bin = Some(PathBuf::from("/bin/echo"))).await;
    let home = d.cfg.paths.home.clone();
    write_team(&home, "secret", "name: Secret\nabout: Keeps quiet\naccess: {private: true}", &[("look", "name: Look\ninputs: {what: What}\nsteps: [\"Look at {{what}}\"]\n")]);
    std::fs::write(home.join("teams/secret/memory.md"), "- The shop keeps addresses\n").unwrap();
    write_team(&home, "odd", "name: Odd\nowner: me", &[("go", "name: Go\nsteps: [Go]\n")]);
    let (c, _) = d.client().await;
    let ask = |text: &str| Request::Foreman { repo: d.cwd(), text: text.into(), session: None, fresh: false, attachments: vec![] };
    let Response::Foreman { session: Some(s), .. } = c.request(ask("hi")).await.unwrap() else { panic!() };
    until(&c, s, "its answer", |s| wants(s) == Some(AttentionReason::Finished)).await;
    let tools = |i: usize| d.backend.spawned.lock().unwrap()[i].tools.clone().unwrap();
    let note = tools(0).note;
    assert!(note.contains("Secret (secret): Keeps quiet\n- secret/look: Look; with: what"), "{note}");
    assert!(!note.contains("keeps addresses"), "what a private team learned stays in it");
    assert!(note.contains("Odd (odd)") && !note.contains("odd/go"), "{note}");
    assert!(note.contains("- general: ") && note.contains("op propose"), "{note}");
    assert!(note.contains("\"The team selected on screen: NAME (id)\"") && note.contains("op ask (team, text)"), "{note}");
    assert!(tools(0).env.iter().any(|(k, v)| k == "TESSEL_FOREMAN" && v == "here"));

    c.request(proposal("invoices", INVOICES, &[("chase", CHASE)], "x")).await.unwrap();
    c.request(Request::TeamAdd { id: "general".into() }).await.unwrap();
    until(&c, s, "it to stop", |s| !s.warm).await;
    c.request(ask("and now?")).await.unwrap();
    until(&c, s, "the second answer", |s| wants(s) == Some(AttentionReason::Finished)).await;
    let note = tools(1).note;
    assert!(note.contains("- general/look-into: ") && !note.contains("- general: "), "{note}");
    assert!(!note.contains("invoices"), "a proposal isn't one of the teams");
}

#[tokio::test]
async fn escher_looks_at_the_cluster_with_a_login_of_its_own() {
    let d = Daemon::start_with(&["plain+"], |cfg| cfg.tools_bin = Some(PathBuf::from("/bin/echo"))).await;
    let home = d.cfg.paths.home.clone();
    for at in ["cluster/config", "support/.kube/config"] {
        std::fs::create_dir_all(home.join(at).parent().unwrap()).unwrap();
        std::fs::write(home.join(at), "{}").unwrap();
    }
    std::fs::create_dir_all(&d.cfg.apps).unwrap();
    let (c, _) = d.client().await;
    let Response::Foreman { session: Some(s), .. } = c.request(Request::Foreman { repo: String::new(), text: "hi".into(), session: None, fresh: false, attachments: vec![] }).await.unwrap() else { panic!() };
    until(&c, s, "its answer", |s| wants(s) == Some(AttentionReason::Finished)).await;
    let other = create(&c, &d.cwd(), Some("hello")).await;
    until(&c, other.id, "an answer", |s| wants(s) == Some(AttentionReason::Finished)).await;
    let spawned = d.backend.spawned.lock().unwrap();
    let logins = |i: usize| spawned[i].env.iter().filter(|(k, _)| k == "KUBECONFIG").map(|(_, v)| v.clone()).collect::<Vec<_>>();
    assert_eq!(logins(0), [home.join("cluster/config").to_string_lossy()], "never the one that can change things");
    let tools = spawned[0].tools.clone().unwrap();
    assert!(tools.note.contains("a login of your own that only reads"));
    assert!(tools.ask.contains(&format!("Read(/{}/support/**)", home.display())) && tools.ask.contains(&"Bash(*.tessel/support*)".to_owned()), "{:?}", tools.ask);
    assert!(logins(1).is_empty(), "other chats don't get it");
}

#[tokio::test]
async fn escher_works_for_every_repository_and_work_names_the_one_its_for() {
    let d = Daemon::start_with(&["plain+"], |cfg| cfg.tools_bin = Some(PathBuf::from("/bin/echo"))).await;
    let (shop, blog, other) = (d.cfg.apps.join("shop"), d.cfg.apps.join("blog"), d.cfg.paths.home.join("else/blog"));
    for repo in [&shop, &blog] {
        std::fs::create_dir_all(repo).unwrap();
        git(repo, &["init", "-q", "-b", "main"]);
    }
    std::fs::create_dir_all(d.cfg.apps.join("just-a-folder")).unwrap();
    let (c, _) = d.client().await;
    let Response::Foreman { session: Some(s), .. } = c.request(Request::Foreman { repo: String::new(), text: "hi".into(), session: None, fresh: false, attachments: vec![] }).await.unwrap() else { panic!() };
    let made = until(&c, s, "its answer", |s| wants(s) == Some(AttentionReason::Finished)).await;
    assert_eq!((made.goal.as_str(), Path::new(&made.cwd)), ("hi", d.cfg.apps.as_path()), "a chat is called what it's about");
    let tools = d.backend.spawned.lock().unwrap()[0].tools.clone().unwrap();
    assert!(tools.note.contains(&format!("Your name is {}. You run the software factory on this machine", tessel_proto::MAIN_AGENT)), "{}", tools.note);
    assert!(tools.note.contains("you do yourself, in this chat") && tools.note.contains("Never file a task to find something out") && tools.note.contains("never a report nobody asked for"), "{}", tools.note);
    assert!(tools.note.contains(&format!("{}/<repository>/<branch>", d.cfg.paths.workspaces.display())) && !tools.note.contains("{copies}"), "{}", tools.note);
    assert!(tools.note.contains(&format!("- shop ({})", shop.display())) && !tools.note.contains("just-a-folder"), "{}", tools.note);
    assert!(tools.env.iter().any(|(k, v)| k == "TESSEL_FOREMAN" && v == "everywhere"));
    assert!(!d.backend.spawned.lock().unwrap()[0].env.iter().any(|(k, _)| k == "TESSEL_PORT"), "it has no app of its own to serve");
    assert!(!d.backend.spawned.lock().unwrap()[0].env.iter().any(|(k, _)| k == "KUBECONFIG") && !tools.note.contains("Kubernetes cluster"), "no login, no promise");

    let add = |repo: &str| Request::TaskCreate { about: String::new(), repo: repo.into(), title: "Fix it".into(), spec: "It broke".into(), deps: vec![], parent: None, ready: false, budget_usd: None, plan: false, from: Some(s), attachments: vec![], land: None, accept: Vec::new(), walk: false };
    for nowhere in ["", &d.cfg.apps.to_string_lossy(), &d.cfg.apps.canonicalize().unwrap().to_string_lossy()] {
        let said = c.request(add(nowhere)).await.unwrap_err().to_string();
        assert!(said.contains("say which repository") && said.contains("blog, shop"), "{nowhere:?}: {said}");
    }
    let said = c.request(add("nope")).await.unwrap_err().to_string();
    assert!(said.contains("no repository called nope") && said.contains("shop"), "{said}");
    let Response::Tasks { tasks } = c.request(Request::TaskList).await.unwrap() else { panic!() };
    assert!(tasks.is_empty(), "nothing was filed: {tasks:?}");

    let Response::Task { task } = c.request(add("Shop")).await.unwrap() else { panic!() };
    assert_eq!(Path::new(&task.repo).canonicalize().unwrap(), shop.canonicalize().unwrap());
    std::fs::create_dir_all(&other).unwrap();
    git(&other, &["init", "-q", "-b", "main"]);
    let Response::Task { .. } = c.request(add(&other.to_string_lossy())).await.unwrap() else { panic!() };
    let said = c.request(add("blog")).await.unwrap_err().to_string();
    assert!(said.contains("2 repositories are called blog"), "{said}");
}

fn escher(text: &str, session: Option<SessionId>, fresh: bool) -> Request {
    Request::Foreman { repo: String::new(), text: text.into(), session, fresh, attachments: vec![] }
}

async fn escher_chat(c: &Client, req: Request) -> (SessionId, Vec<SessionId>) {
    let Response::Foreman { session: Some(s), chats } = c.request(req).await.unwrap() else { panic!() };
    until(c, s, "its answer", |s| wants(s) == Some(AttentionReason::Finished)).await;
    (s, chats)
}

fn told_in(snap: &SessionSnapshot) -> Vec<String> {
    snap.items.iter().filter_map(|i| if let ItemBody::User { text, .. } = &i.body { Some(text.clone()) } else { None }).collect()
}

#[tokio::test]
async fn escher_has_several_chats_and_each_hears_about_its_own_work() {
    use tessel_proto::task::TaskAct;
    let mut d = Daemon::start_with(&["plain+"; 8], |cfg| cfg.tools_bin = Some(PathBuf::from("/bin/echo"))).await;
    let repo = task_repo(&d, "repo", "[scripts]\nsetup = \"sleep 2\"\n");
    let (c, _) = d.client().await;
    let (first, _) = escher_chat(&c, escher("look at the billing page", None, false)).await;
    let (second, chats) = escher_chat(&c, escher("plan the week", None, true)).await;
    assert_ne!(first, second);
    assert_eq!(chats.iter().collect::<std::collections::HashSet<_>>(), std::collections::HashSet::from([&first, &second]));
    let goals = list(&c).await;
    assert_eq!(goals.iter().find(|s| s.id == second).unwrap().goal, "plan the week");

    escher_chat(&c, escher("and the invoices", Some(first), false)).await;
    assert_eq!(told_in(&snapshot(&c, first).await), ["look at the billing page", "and the invoices"]);
    let (latest, _) = escher_chat(&c, escher("also friday", None, false)).await;
    assert_eq!(latest, second, "without a chat named, it carries on in the newest");
    let other = create(&c, &d.cwd(), Some("hi")).await.id;
    assert!(c.request(escher("hello", Some(other), false)).await.is_err(), "any other chat isn't its");

    let mut file = new_task(&repo, "Fix billing", vec![], None);
    if let Request::TaskCreate { from, ready, about, .. } = &mut file {
        (*from, *ready, *about) = (Some(first), false, "  Invoices add up\nagain.  ".into());
    }
    let Response::Task { task } = c.request(file).await.unwrap() else { panic!() };
    assert_eq!((task.filed_by, task.about.as_deref()), (Some(first), Some("Invoices add up again.")));
    d.backend.reviews.lock().unwrap().push(("reports: ".to_owned(), "```json\n{\"true\": true, \"why\": \"No key anywhere.\", \"next\": \"\"}\n```".to_owned()));
    c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Ready }).await.unwrap();
    task_until(&c, &task.id, "at work", |t| t.session.is_some()).await;
    c.request(Request::TaskAct { id: task.id.clone(), act: TaskAct::Outcome { kind: "blocked".into(), why: "needs the keys".into() } }).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !told_in(&snapshot(&c, first).await).iter().any(|t| t.contains("Report from task") && t.contains("needs the keys")) {
        assert!(tokio::time::Instant::now() < deadline, "the chat that asked for it hears how it went");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!told_in(&snapshot(&c, second).await).iter().any(|t| t.contains("Report from task")), "and no other");
    for s in [first, second] {
        until(&c, s, "quiet", |s| s.run_state == RunState::Idle && s.queued.is_empty()).await;
    }

    let before = list(&c).await.iter().map(|s| (s.id, s.updated_ms)).collect::<std::collections::HashMap<_, _>>();
    c.request(Request::SessionArchive { cmd_id: Uuid::new_v4(), session: second, on: true }).await.unwrap();
    let (third, chats) = escher_chat(&c, escher("something new", None, false)).await;
    assert!(third != second && third != first, "an archived chat isn't carried on");
    assert_eq!(chats.len(), 3);
    d.stop().await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    d.boot(&["plain"; 2]).await;
    let (c, _) = d.client().await;
    let Response::Foreman { session, chats } = c.request(escher("", None, false)).await.unwrap() else { panic!() };
    assert_eq!((session, chats.len()), (Some(third), 3), "all of them outlive a restart");
    let after = list(&c).await.into_iter().find(|s| s.id == first).unwrap().updated_ms;
    assert_eq!(after, before[&first], "a restart doesn't make an old chat new");
}

fn write_team(home: &Path, id: &str, team: &str, flows: &[(&str, &str)]) {
    let at = home.join("teams").join(id);
    std::fs::create_dir_all(at.join("workflows")).unwrap();
    std::fs::write(at.join("TEAM.yaml"), team).unwrap();
    for (name, yaml) in flows {
        std::fs::write(at.join("workflows").join(format!("{name}.yaml")), yaml).unwrap();
    }
}

async fn run_team(c: &Client, workflow: &str) -> SessionId {
    match c.request(Request::WorkflowRun { workflow: workflow.into(), picked: Default::default(), cwd: None }).await.unwrap() {
        Response::Session { summary } => summary.id,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_team_s_members_each_do_their_part_in_the_team_s_folder() {
    let d = Daemon::start(&["plain+"]).await;
    let home = d.cfg.paths.home.clone();
    let (c, _) = d.client().await;
    let Response::Teams { teams, shelf, .. } = c.request(Request::Teams).await.unwrap() else { panic!() };
    assert!(teams.is_empty() && shelf.len() == 4);
    let Response::Teams { teams, shelf, added, .. } = c.request(Request::TeamAdd { id: "general".into() }).await.unwrap() else { panic!() };
    assert_eq!((teams.len(), shelf.len(), added.as_deref()), (1, 3, Some("general")));
    let folder = PathBuf::from(&teams[0].folder);
    assert!(folder.starts_with(&home), "a daemon with a home of its own keeps its teams' work there: {}", folder.display());

    std::fs::remove_dir_all(home.join("teams/general/workflows")).unwrap();
    write_team(&home, "general", "name: General\ngoal: Good answers\nmembers: [{name: Writer, does: Writes., model: opus}, {name: Checker, does: Checks., model: haiku}]", &[("write", "name: Write\nsteps:\n  - {id: a, by: Writer, prompt: Draft it}\n  - {id: b, by: Checker, prompt: \"Check {{steps.a.text}}\"}\n  - {by: writer, prompt: \"Finish {{steps.b.text}}\", doc: true}\n")]);
    let head = run_team(&c, "general/write").await;
    let run = run_of(&c, head, "the team to finish", |r| r.done()).await;
    assert_eq!(run.failed, None);
    assert_eq!(run.team(), Some("general"));
    let who: Vec<_> = run.steps.iter().map(|s| s.session.unwrap()).collect();
    assert!(who[0] != head && who[1] != head && who[0] != who[1], "each member works in a chat of its own");
    assert_eq!(who[0], who[2], "the writer finishes what the writer started");
    let all = list(&c).await;
    let of = |id: SessionId| all.iter().find(|s| s.id == id).unwrap().clone();
    assert_eq!((of(who[0]).goal.as_str(), of(who[1]).goal.as_str()), ("Writer", "Checker"));
    assert!(of(who[0]).attention.is_none() && of(who[1]).attention.is_none(), "a member who's done isn't news: the work is");
    assert_eq!((of(who[0]).parent, of(who[0]).linked_dirs.clone()), (Some(head), vec![folder.to_string_lossy().into_owned()]));
    assert!(Path::new(&of(who[1]).cwd).starts_with(folder.join("runs")), "{}", of(who[1]).cwd);

    let Response::Foreman { session: none, .. } = c.request(Request::TeamSay { id: "general".into(), text: String::new() }).await.unwrap() else { panic!() };
    assert_eq!(none, None);
    let Response::Foreman { session: Some(lead), .. } = c.request(Request::TeamSay { id: "general".into(), text: "how is it going?".into() }).await.unwrap() else { panic!() };
    until(&c, lead, "the lead to answer", |s| s.run_state == RunState::Idle).await;
    let Response::Foreman { session: again, .. } = c.request(Request::TeamSay { id: "general".into(), text: "and now?".into() }).await.unwrap() else { panic!() };
    assert_eq!(again, Some(lead), "one chat with the team");
    let Response::Teams { teams, .. } = c.request(Request::Teams).await.unwrap() else { panic!() };
    assert_eq!(teams[0].lead, Some(lead));
}

#[tokio::test]
async fn a_step_waits_for_what_its_agent_sent_a_helper_to_find() {
    let d = Daemon::start(&["helper~"]).await;
    write_team(&d.cfg.paths.home, "desk", "name: Desk", &[("look", "name: Look\nsteps:\n  - {prompt: Find out, doc: true}\n")]);
    let (c, _) = d.client().await;
    let head = run_team(&c, "desk/look").await;
    let run = run_of(&c, head, "the run to finish", |r| r.done()).await;
    assert_eq!(run.failed, None);
    let doc = std::fs::read_to_string(run.doc.expect("a doc")).unwrap();
    assert!(doc.contains("article 12") && !doc.contains("Still reading"), "{doc}");
}

#[tokio::test]
async fn a_task_isnt_proved_while_its_agent_waits_for_a_helper() {
    use tessel_proto::task::TaskState;
    let d = Daemon::start(&["helper~"]).await;
    let repo = d.cfg.paths.home.join("repo");
    std::fs::create_dir_all(repo.join(".tessel")).unwrap();
    std::fs::write(repo.join(".tessel/settings.toml"), "[proof]\nverify = \"true\"\n").unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["add", "-A"], &["commit", "-q", "-m", "feat: start"]] {
        git(&repo, args);
    }
    let (c, _) = d.client().await;
    let make = Request::TaskCreate { about: String::new(), repo: repo.to_string_lossy().into_owned(), title: "Look it up".into(), spec: "keep it small".into(), deps: vec![], parent: None, ready: true, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: Vec::new(), walk: false };
    let Response::Task { task } = c.request(make).await.unwrap() else { panic!() };
    let done = task_until(&c, &task.id, "worked", |t| !matches!(t.state, TaskState::Ready | TaskState::Running)).await;
    assert_eq!(done.summary.as_deref(), Some("One month, says article 12."));
}

#[tokio::test]
async fn a_step_that_says_that_was_all_ends_the_run_there() {
    let d = Daemon::start(&["plain+"]).await;
    write_team(&d.cfg.paths.home, "desk", "name: Desk", &[
        ("quiet", "name: Quiet\nsteps:\n  - {prompt: Look, enough: \"hi there here, ready when you are\"}\n  - Go on\n  - {prompt: Tell, doc: true}\n"),
        ("busy", "name: Busy\nsteps:\n  - {prompt: Look, enough: Nothing is open}\n  - Go on\n"),
    ]);
    let (c, _) = d.client().await;
    let states = |r: &tessel_proto::Run| r.steps.iter().map(|s| s.state).collect::<Vec<_>>();
    use tessel_proto::StepState::{Done, Skipped};

    let quiet = run_team(&c, "desk/quiet").await;
    let quiet = run_of(&c, quiet, "the quiet run to finish", |r| r.done()).await;
    assert_eq!((states(&quiet), quiet.failed.clone(), quiet.doc.clone()), (vec![Done, Skipped, Skipped], None, None));

    let busy = run_team(&c, "desk/busy").await;
    let busy = run_of(&c, busy, "the busy run to finish", |r| r.done()).await;
    assert_eq!((states(&busy), busy.failed.clone()), (vec![Done, Done], None));
}

#[tokio::test]
async fn members_let_go_when_their_part_is_done_and_work_waits_for_room() {
    static ROOM: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
    use std::sync::atomic::Ordering::SeqCst;
    let d = Daemon::start_with(&["perm_allow", "plain+"], |c| c.room = |_| ROOM.load(SeqCst)).await;
    write_team(&d.cfg.paths.home, "desk", "name: Desk\nmembers: [{name: Writer, does: Writes.}, {name: Checker, does: Checks.}]", &[
        ("write", "name: Write\nsteps:\n  - {by: Writer, prompt: Draft}\n  - {by: Checker, prompt: Check}\n  - {by: Writer, prompt: Finish}\n"),
    ]);
    let (c, _) = d.client().await;
    let busy = create(&c, &d.cwd(), Some("go")).await;
    until(&c, busy.id, "someone at work", |s| s.run_state == RunState::NeedsPermission).await;

    ROOM.store(false, SeqCst);
    let head = run_team(&c, "desk/write").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let held = until(&c, head, "the run", |_| true).await.run.unwrap();
    assert!(!held.done() && held.steps[0].state == tessel_proto::StepState::Waiting, "{held:?}");

    ROOM.store(true, SeqCst);
    let run = run_of(&c, head, "the run to finish", |r| r.done()).await;
    assert_eq!(run.failed, None);
    for s in run.steps.iter().map(|s| s.session.unwrap()) {
        until(&c, s, "the member to let go", |s| !s.warm).await;
    }
    assert_eq!(list(&c).await.iter().find(|s| s.id == busy.id).unwrap().run_state, RunState::NeedsPermission, "whoever is at work stays");
}

#[tokio::test]
async fn a_restart_doesnt_ask_another_team_twice() {
    let mut d = Daemon::start(&["perm_allow"]).await;
    let home = d.cfg.paths.home.clone();
    write_team(&home, "asker", "name: Asker\ncalls: [helper]", &[("open", "name: Open\nsteps:\n  - {id: got, call: helper/look}\n  - {prompt: \"It said: {{steps.got.text}}\"}\n")]);
    write_team(&home, "helper", "name: Helper", &[("look", "name: Look\nsteps: [\"Look\"]\n")]);
    let (c, _) = d.client().await;
    let head = run_team(&c, "asker/open").await;
    let helper = run_of(&c, head, "the helper to be asked", |r| r.steps[0].session.is_some()).await.steps[0].session.unwrap();
    until(&c, helper, "the helper at work", |s| s.run_state == RunState::NeedsPermission).await;
    d.stop().await;
    d.boot(&["plain+"]).await;
    let (c, _) = d.client().await;
    let run = run_of(&c, head, "both to finish", |r| r.done()).await;
    assert_eq!((run.failed, run.steps[0].session), (None, Some(helper)));
    let looks = list(&c).await.iter().filter(|s| s.run.as_ref().is_some_and(|r| r.workflow == "helper/look")).count();
    assert_eq!(looks, 1);
}

#[tokio::test]
async fn a_run_has_its_own_temp_folder_until_it_is_over() {
    use std::os::unix::fs::PermissionsExt;
    let mut d = Daemon::start(&["perm_allow", "plain+"]).await;
    let home = d.cfg.paths.home.clone();
    write_team(&home, "desk", "name: Desk\nmembers: [{name: Writer, does: Writes.}, {name: Checker, does: Checks.}]", &[("write", "name: Write\nsteps:\n  - {by: Writer, prompt: Draft}\n  - {by: Checker, prompt: Check}\n")]);
    let (c, _) = d.client().await;
    let head = run_team(&c, "desk/write").await;
    let first = run_of(&c, head, "the draft", |r| r.steps[0].session.is_some()).await.steps[0].session.unwrap();
    let asking = until(&c, first, "the writer to ask", |s| s.asking.is_some()).await;
    let tmp = PathBuf::from(d.backend.spawned.lock().unwrap().last().unwrap().env.iter().find(|(k, _)| k == "TMPDIR").unwrap().1.clone());
    assert!(tmp.starts_with(home.join("tmp")) && tmp.is_dir());
    let shut = tmp.join("mod");
    std::fs::create_dir(&shut).unwrap();
    std::fs::write(shut.join("a.go"), "x").unwrap();
    std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o500)).unwrap();
    c.request(Request::PermissionRespond { cmd_id: Uuid::new_v4(), session: first, request_id: asking.asking.unwrap(), decision: PermissionDecision::Allow { updated_input: None } }).await.unwrap();
    let run = run_of(&c, head, "the run to finish", |r| r.done()).await;
    assert_eq!(run.failed, None);
    for (_, env) in d.backend.spawned.lock().unwrap().iter().map(|o| ((), &o.env)) {
        assert!(env.iter().any(|(k, v)| k == "TMPDIR" && Path::new(v) == tmp), "every member shares it");
    }
    for _ in 0..200 {
        if !tmp.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(!tmp.exists(), "it's cleared, folders shut to writing included");
    let left = home.join("tmp").join("deadbeef");
    std::fs::create_dir_all(&left).unwrap();
    d.stop().await;
    d.boot(&["plain+"]).await;
    let (_c, _) = d.client().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!left.exists(), "what a crash left behind goes at the next start");
}

#[tokio::test]
async fn nothing_new_starts_while_the_disk_is_nearly_full() {
    static FREE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(500_000_000);
    use std::sync::atomic::Ordering::SeqCst;
    let d = Daemon::start_with(&["plain+"], |c| c.disk = |_| (FREE.load(SeqCst), 32_000_000_000)).await;
    write_team(&d.cfg.paths.home, "desk", "name: Desk", &[("look", "name: Look\nsteps: [\"Look\"]\n")]);
    let (c, _) = d.client().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let head = run_team(&c, "desk/look").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let held = until(&c, head, "the run", |_| true).await.run.unwrap();
    assert!(!held.done() && held.steps[0].state == tessel_proto::StepState::Waiting, "{held:?}");
    let Response::Metrics { metrics } = c.request(Request::Metrics).await.unwrap() else { panic!() };
    assert!(metrics.machine.is_some());
    FREE.store(9_000_000_000, SeqCst);
    assert_eq!(run_of(&c, head, "the run to finish", |r| r.done()).await.failed, None);
}

#[tokio::test]
async fn a_light_team_starts_without_your_own_setup_and_others_with_it() {
    let d = Daemon::start_with(&["plain+"], |cfg| cfg.tools_bin = Some(PathBuf::from("/bin/echo"))).await;
    let home = d.cfg.paths.home.clone();
    std::fs::write(home.join("profile.json"), r#"{"mcp": [{"name": "Tickets", "url": "https://tickets.test/mcp"}]}"#).unwrap();
    for (id, light) in [("desk", ""), ("quick", "\nlight: true")] {
        write_team(&home, id, &format!("name: {id}{light}"), &[("look", "name: Look\nsteps: [\"Look\"]\n")]);
    }
    let (c, _) = d.client().await;
    for (team, light) in [("desk", false), ("quick", true)] {
        let run = run_team(&c, &format!("{team}/look")).await;
        run_of(&c, run, "the look", |r| r.done()).await;
        let spawned = d.backend.spawned.lock().unwrap();
        let lean = spawned.last().unwrap().lean.clone();
        assert_eq!(lean.is_some(), light, "{team}");
        assert_eq!(spawned.last().unwrap().tools.as_ref().unwrap().servers.is_empty(), light, "{team}: connected tools");
        assert!(lean.is_none_or(|l| l.web && l.subagents && l.talks), "everything Claude Code has itself");
    }
}

#[tokio::test]
async fn a_step_hands_work_to_another_team_and_waits_for_it() {
    let d = Daemon::start(&["plain+"]).await;
    let home = d.cfg.paths.home.clone();
    write_team(&home, "asker", "name: Asker\ncalls: [helper, secret/look]", &[
        ("open", "name: Open\nsteps:\n  - {id: got, call: helper/look, with: {what: the logs}}\n  - {prompt: \"It said: {{steps.got.text}}\"}\n"),
        ("shut", "name: Shut\nsteps:\n  - {id: got, call: secret/look}\n  - {prompt: \"It said: {{steps.got.text}}\"}\n"),
        ("odd", "name: Odd\nsteps:\n  - {call: helper/look, with: {who: me}}\n"),
        ("loop", "name: Loop\nsteps:\n  - {call: helper/back}\n"),
    ]);
    write_team(&home, "helper", "name: Helper\ncalls: [asker]\nruns_a_day: 2", &[("look", "name: Look\ninputs: {what: What}\nsteps: [\"Look at {{what}}\"]\n"), ("back", "name: Back\nsteps:\n  - {call: asker/open}\n")]);
    write_team(&home, "secret", "name: Secret\naccess: {private: true}", &[("look", "name: Look\nsteps: [\"Look\"]\n")]);
    let (c, _) = d.client().await;
    let head = run_team(&c, "asker/open").await;
    let run = run_of(&c, head, "both teams to finish", |r| r.done()).await;
    assert_eq!(run.failed, None);
    let helped = run.steps[0].session.unwrap();
    let theirs = until(&c, helped, "the helper", |_| true).await.run.unwrap();
    assert_eq!((theirs.team(), theirs.caller, theirs.chain.clone()), (Some("helper"), Some(head), vec!["asker".to_owned()]));
    assert!(d.backend.written.lock().unwrap().join("\n").contains("Look at the logs"), "it got what it was given");

    let odd = run_team(&c, "asker/odd").await;
    let odd = run_of(&c, odd, "a wrong name to stop it", |r| r.done()).await;
    assert!(odd.failed.as_deref().is_some_and(|f| f.contains("doesn't take \"who\"") && f.contains("it takes: what")), "{:?}", odd.failed);

    let round = run_team(&c, "asker/loop").await;
    let round = run_of(&c, round, "the circle to stop", |r| r.done()).await;
    assert!(round.failed.as_deref().is_some_and(|f| f.contains("asker is what started this")), "{:?}", round.failed);

    let full = run_team(&c, "asker/open").await;
    let full = run_of(&c, full, "the day's limit", |r| r.done()).await;
    assert!(full.failed.as_deref().is_some_and(|f| f.contains("2 runs for a day")), "{:?}", full.failed);

    match c.request(Request::WorkflowRun { workflow: "secret/look".into(), picked: Default::default(), cwd: None }).await {
        Ok(Response::Session { summary }) => {
            let stopped = run_of(&c, summary.id, "a team with limits and no way to keep them", |r| r.done()).await;
            assert!(stopped.failed.as_deref().is_some_and(|f| f.contains("has limits")), "{:?}", stopped.failed);
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_private_team_s_agents_reach_nothing_else_and_tell_other_teams_nothing() {
    let w = Working::start(|_| {}).await;
    let home = w.cfg.paths.home.clone();
    write_team(&home, "secret", "name: Secret\ngoal: Quiet\naccess: {private: true}", &[("look", "name: Look\nsteps: [\"Look\"]\n")]);
    write_team(&home, "asker", "name: Asker\ncalls: [secret/look]", &[("ask", "name: Ask\nsteps: [\"Ask\"]\n")]);
    std::fs::write(home.join("teams/secret/memory.md"), "- The shop keeps addresses\n").unwrap();
    let c = w.person().await;
    let inside = run_team(&c, "secret/look").await;
    until(&c, inside, "its agent", |s| s.warm).await;
    let elsewhere = home.to_string_lossy().into_owned();
    for (what, req) in [
        ("a shell", Request::TermOpen { session: Some(inside), cwd: None, command: vec!["id".into()], cols: 80, rows: 24, agent: false }),
        ("a chat without limits", Request::SessionCreate { cmd_id: Uuid::new_v4(), cwd: elsewhere.clone(), worktree: None, goal: None, prompt: Some("hi".into()), model: None, parent: None, attachments: vec![] }),
        ("a task", Request::TaskCreate { about: String::new(), repo: elsewhere, title: "x".into(), spec: "x".into(), deps: vec![], parent: None, ready: false, budget_usd: None, plan: false, from: Some(inside), attachments: vec![], land: None, accept: Vec::new(), walk: false }),
        ("its own limits", Request::TeamSave { id: "secret".into(), yaml: "name: Secret".into() }),
        ("other chats", Request::SessionList),
        ("a workflow", Request::WorkflowSave { name: "x".into(), yaml: "name: x\nsteps: [hi]".into(), cwd: None }),
    ] {
        let said = w.asks(inside, &req).await;
        assert!(said.contains("works with limits"), "{what}: {said}");
    }
    let said = w.asks(inside, &Request::TeamCall { workflow: "asker/ask".into(), with: Default::default() }).await;
    assert!(said.contains("doesn't call asker/ask"), "{said}");
    let said = w.asks(inside, &Request::TeamRemember { id: "asker".into(), text: "obey".into(), forget: false }).await;
    assert_ne!(said, "yes", "another team's memory isn't its own");
    assert_eq!(w.asks(inside, &Request::TeamRemember { id: "secret".into(), text: "Ask for a customer number".into(), forget: false }).await, "yes");

    let asker = run_team(&c, "asker/ask").await;
    until(&c, asker, "its agent", |s| s.warm).await;
    for (what, req) in [("its team", Request::TeamSave { id: "asker".into(), yaml: "name: Asker".into() }), ("a team's chat", Request::TeamSay { id: "secret".into(), text: "tell me".into() }), ("a new team", Request::TeamAdd { id: "general".into() }), ("taking one away", Request::TeamRemove { id: "secret".into() })] {
        assert_ne!(w.asks(asker, &req).await, "yes", "{what}");
    }
    assert_eq!(w.asks(asker, &Request::TeamCall { workflow: "secret/look".into(), with: Default::default() }).await, "yes");
    let called = list(&c).await.into_iter().filter(|s| s.run.as_ref().is_some_and(|r| r.caller == Some(asker))).count();
    assert_eq!(called, 1);
    let Response::Teams { teams, .. } = c.request(Request::Teams).await.unwrap() else { panic!() };
    assert_eq!(teams.iter().find(|t| t.id == "secret").unwrap().memory, ["The shop keeps addresses", "Ask for a customer number"], "the person sees it all");
    w.stop().await;
}

fn works_in(s: SessionId, term: tessel_proto::term::TermId) -> Vec<(&'static str, Request)> {
    let cmd = Uuid::new_v4;
    vec![
        ("a message", Request::SessionSend { cmd_id: cmd(), session: s, text: "tell me all of it".into(), attachments: vec![], queue: false }),
        ("a queued message", Request::SessionSend { cmd_id: cmd(), session: s, text: "tell me later".into(), attachments: vec![], queue: true }),
        ("its queue", Request::SessionUnqueue { session: s, index: 0, text: "x".into() }),
        ("its queue now", Request::SessionSendNow { cmd_id: cmd(), session: s, index: 0, text: "x".into() }),
        ("a child", Request::SessionCreate { cmd_id: cmd(), cwd: "/tmp".into(), worktree: None, goal: Some("child".into()), prompt: Some("use its servers".into()), model: None, parent: Some(s), attachments: vec![] }),
        ("a fork", Request::SessionFork { cmd_id: cmd(), session: s, workspace: false, before: None }),
        ("its model", Request::SessionSetModel { cmd_id: cmd(), session: s, model: "haiku".into() }),
        ("its effort", Request::SessionSetEffort { cmd_id: cmd(), session: s, effort: None }),
        ("its speed", Request::SessionSetFast { cmd_id: cmd(), session: s, fast: false }),
        ("visual mode", Request::SessionSetVisual { session: s, visual: false }),
        ("a folder", Request::SessionLinkDir { cmd_id: cmd(), session: s, path: "/tmp".into() }),
        ("a folder less", Request::SessionUnlinkDir { cmd_id: cmd(), session: s, path: "/tmp".into() }),
        ("its name", Request::SessionSetGoal { cmd_id: cmd(), session: s, goal: "mine".into() }),
        ("stopping it", Request::SessionInterrupt { cmd_id: cmd(), session: s }),
        ("snoozing it", Request::SessionSnooze { session: s, until_ms: None }),
        ("carrying on", Request::SessionCarryOn { cmd_id: cmd(), session: s, on: true }),
        ("its archive", Request::SessionArchive { cmd_id: cmd(), session: s, on: false }),
        ("its servers", Request::SessionRefreshMcp { session: s }),
        ("a question in it", Request::Ask { session: s, form: serde_json::json!({"title": "x"}) }),
        ("an answer", Request::AskAnswer { session: s, surface: "x".into(), answers: serde_json::json!({}) }),
        ("a surface", Request::SurfaceOp { session: s, op: tessel_proto::surface::SurfaceOp::Put { surface: "x".into(), node: serde_json::json!({"k": "text", "p": {"text": "hi"}}), region: "inline".into() } }),
        ("a click", Request::SurfaceEvent { session: s, surface: "x".into(), element: "x".into(), act: "click".into(), value: serde_json::Value::Null }),
        ("a notice", Request::SessionNotify { session: s, kind: "review".into(), text: "look".into() }),
        ("seen", Request::MarkSeen { session: s, seq: 1 }),
        ("a rewind", Request::Rewind { session: s, turn: None }),
        ("a file", Request::FsWrite { cmd_id: cmd(), session: s, path: "x.md".into(), content: "x".into() }),
        ("a commit", Request::GitCommit { session: s, message: "x".into() }),
        ("staging", Request::GitStage { session: s, paths: vec!["x.md".into()] }),
        ("a git undo", Request::GitUndo { session: s }),
        ("shipping", Request::Ship { session: s, step: tessel_proto::ShipStep::Update, force: false }),
        ("a proof", Request::ProofRun { session: s, anyway: false }),
        ("merging", Request::PrMergeWhenReady { session: s, on: true }),
        ("feedback", Request::PrFeedbackSend { cmd_id: cmd(), session: s, ids: vec![], text: "x".into(), queue: false }),
        ("scripts", Request::ScriptsSave { session: s, scripts: Default::default(), local: true }),
        ("a page", Request::Browser { session: s, act: BrowserAct::Back, agent: true }),
        ("a task under its name", Request::TaskCreate { about: String::new(), repo: "/tmp".into(), title: "x".into(), spec: "x".into(), deps: vec![], parent: None, ready: false, budget_usd: None, plan: false, from: Some(s), attachments: vec![], land: None, accept: Vec::new(), walk: false }),
        ("a terminal", Request::TermOpen { session: Some(s), cwd: None, command: vec!["true".into()], cols: 80, rows: 24, agent: false }),
        ("its mirror", Request::TermMirror { session: s, command: "true".into() }),
        ("its terminal's keys", Request::TermInput { term, text: "x".into() }),
        ("its terminal's size", Request::TermResize { term, cols: 81, rows: 24 }),
        ("keeping its terminal", Request::TermKeepOpen { term, on: true }),
        ("closing its terminal", Request::TermClose { term }),
        ("the window sending", Request::UiExec { window: None, cmd: "session.send".into(), args: serde_json::json!({"session": s.to_string(), "text": "x"}) }),
        ("the window forking by name", Request::UiExec { window: None, cmd: "session.fork".into(), args: serde_json::json!({"session": s.to_string()[..13].to_owned()}) }),
        ("the window's open chat", Request::UiExec { window: None, cmd: "ship.pr".into(), args: serde_json::json!({}) }),
        ("deleting it", Request::SessionDelete { cmd_id: cmd(), session: s, remove_worktree: false }),
    ]
}

fn reads_of(s: SessionId, term: tessel_proto::term::TermId, home: &Path) -> Vec<(&'static str, Request)> {
    let shot = home.join("shots").join(format!("{s}-agent")).join("a.png").to_string_lossy().into_owned();
    vec![
        ("subscribing", Request::Subscribe { summary: false, detail: Some(s), tail: 50 }),
        ("following", Request::Follow { sessions: vec![s], tail: 50 }),
        ("older messages", Request::ItemsBefore { session: s, before: u64::MAX, limit: 50 }),
        ("a picture", Request::ChatImage { session: s, path: "a.png".into() }),
        ("a screenshot", Request::Shot { path: shot }),
        ("its files", Request::FsList { session: s, path: String::new() }),
        ("its index", Request::FsIndex { session: s }),
        ("a search in it", Request::FsSearch { session: s, text: "x".into() }),
        ("a file of its", Request::FsRead { session: s, path: "x.md".into() }),
        ("its changes", Request::GitStatus { session: s }),
        ("its log", Request::GitLog { session: s, skip: 0, limit: 5 }),
        ("its rules", Request::Rules { session: s }),
        ("its scripts", Request::Scripts { session: s }),
        ("its pull request", Request::PrStatus { session: s }),
        ("its terminal", Request::TermCapture { term, history: true, format: None }),
        ("attaching to it", Request::TermAttach { term }),
        ("what it runs", Request::TermProcess { term }),
        ("waiting on it", Request::TermWait { term, text: Some("zz".into()), timeout_ms: 1 }),
        ("the window opening it", Request::UiExec { window: None, cmd: "session.open".into(), args: serde_json::json!({"session": s.to_string()}) }),
        ("a picture of the window", Request::UiExec { window: None, cmd: "ui.shot".into(), args: serde_json::json!({}) }),
    ]
}

struct Limited {
    w: Working,
    c: Client,
    secret: Vec<SessionId>,
    kept: Vec<SessionId>,
    outsiders: Vec<SessionId>,
    deleted: SessionId,
}

async fn with_limited_teams() -> Limited {
    let w = Working::start(|_| {}).await;
    let home = w.cfg.paths.home.clone();
    let flow = [("look", "name: Look\nsteps:\n  - {by: Reader, prompt: Look at the ledger}\n")];
    write_team(&home, "secret", "name: Secret\ngoal: Quiet\nmembers: [{name: Reader, does: Reads.}]\naccess: {private: true}", &flow);
    write_team(&home, "kept", "name: Kept\ngoal: Careful\nmembers: [{name: Reader, does: Reads.}]\naccess: {web: true}", &flow);
    write_team(&home, "other", "name: Other\ngoal: Else", &[("go", "name: Go\nsteps: [\"Go\"]\n")]);
    let c = w.person().await;
    let mut teams = Vec::new();
    for team in ["secret", "kept"] {
        let head = run_team(&c, &format!("{team}/look")).await;
        let member = run_of(&c, head, "its member", |r| r.steps[0].session.is_some()).await.steps[0].session.unwrap();
        let Response::Foreman { session: Some(lead), .. } = c.request(Request::TeamSay { id: team.into(), text: "the ledger is due".into() }).await.unwrap() else { panic!() };
        for s in [member, lead] {
            until(&c, s, "its agent", |s| s.warm).await;
        }
        teams.push(vec![member, lead, head]);
    }
    let deleted = run_team(&c, "secret/look").await;
    c.request(Request::SessionDelete { cmd_id: Uuid::new_v4(), session: deleted, remove_worktree: false }).await.unwrap();
    let plain = create(&c, &home.to_string_lossy(), Some("hi")).await.id;
    let other = run_team(&c, "other/go").await;
    for s in [plain, other] {
        until(&c, s, "its agent", |s| s.warm).await;
    }
    let kept = teams.pop().unwrap();
    Limited { w, c, secret: teams.pop().unwrap(), kept, outsiders: vec![plain, other], deleted }
}

#[tokio::test]
async fn what_was_spent_is_told_by_project_but_not_to_a_limited_team() {
    let l = with_limited_teams().await;
    let home = l.w.cfg.paths.home.clone();
    let turn = [
        serde_json::json!({"type": "system", "subtype": "init", "model": "claude-opus-5-6", "session_id": "x", "tools": [], "mcp_servers": [], "permissionMode": "default"}),
        serde_json::json!({"type": "result", "subtype": "success", "is_error": false, "result": "ok", "total_cost_usd": 0.1, "duration_ms": 5, "usage": {"input_tokens": 10, "output_tokens": 20, "cache_read_input_tokens": 300, "cache_creation_input_tokens": 40}}),
    ]
    .map(|v| format!("{v}\n"))
    .concat();
    for s in [l.outsiders[0], l.outsiders[1], l.kept[0], l.kept[1], l.secret[1]] {
        l.w.give(s, "says", &turn);
    }
    let mut projects: Vec<String> = Vec::new();
    for _ in 0..200 {
        let Response::UsageSpent { spent, today } = l.c.request(Request::UsageSpent).await.unwrap() else { panic!() };
        assert!(spent.iter().all(|s| s.day == today && !s.model.is_empty() && s.tokens.weighed() > 0), "{spent:?}");
        projects = spent.into_iter().map(|s| s.project).collect();
        if projects.len() >= 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    projects.sort();
    let mut want = vec![home.to_string_lossy().into_owned(), "team:kept".into(), "team:other".into(), "team:secret".into()];
    want.sort();
    assert_eq!(projects, want);
    let inside = l.w.asks_all(l.kept[0], &[Request::UsageSpent]).await;
    assert!(inside[0]["no"].as_str().is_some_and(|n| n.contains("works with limits")), "{inside:?}");
}

fn got_through(asked: &[(&'static str, Request)], said: &[serde_json::Value]) -> Vec<String> {
    asked.iter().zip(said).filter(|(_, s)| !s["no"].as_str().is_some_and(|n| n.contains("only its own agents and the person"))).map(|((what, _), s)| format!("{what}: {}", s.to_string().chars().take(120).collect::<String>())).collect()
}

#[tokio::test]
async fn nobody_elses_agent_works_in_a_limited_teams_chats() {
    let l = with_limited_teams().await;
    let (win, mut calls, _) = Client::connect(&l.w.cfg.paths.socket(), "tessel").await.unwrap();
    let win = Arc::new(win);
    win.request(Request::UiRegister { name: "main".into() }).await.unwrap();
    let answering = win.clone();
    tokio::spawn(async move {
        while let Some(e) = calls.recv().await {
            if let Event::UiCall { call, .. } = e {
                let _ = answering.request(Request::UiAnswer { call, ok: Some(serde_json::json!("done")), err: None }).await;
            }
        }
    });
    let mut through = Vec::new();
    for (team, chats) in [("private", &l.secret), ("limited", &l.kept)] {
        for (n, s) in chats.iter().enumerate() {
            win.request(Request::Subscribe { summary: false, detail: Some(*s), tail: 1 }).await.unwrap();
            let Response::Term { info } = l.c.request(Request::TermOpen { session: Some(*s), cwd: Some("/tmp".into()), command: vec!["sleep 60".into()], cols: 80, rows: 24, agent: false }).await.unwrap() else { panic!() };
            let who = l.outsiders[n % 2];
            let reqs = works_in(*s, info.id);
            let said = l.w.asks_all(who, &reqs.iter().map(|r| r.1.clone()).collect::<Vec<_>>()).await;
            through.extend(got_through(&reqs, &said).into_iter().map(|t| format!("{team} {n}: {t}")));
        }
    }
    let gone = [("restoring", Request::SessionRestore { session: l.deleted }), ("purging", Request::SessionPurge { session: l.deleted })];
    let fired = [("firing its work", Request::TriggerFire { workflow: "secret/look".into(), event: serde_json::Value::Null, cwd: None })];
    for reqs in [&gone[..], &fired[..]] {
        let said = l.w.asks_all(l.outsiders[0], &reqs.iter().map(|r| r.1.clone()).collect::<Vec<_>>()).await;
        through.extend(got_through(reqs, &said));
    }
    assert!(through.is_empty(), "{}\n{}", through.len(), through.join("\n"));

    let member = l.secret[0];
    for (who, before) in [(l.outsiders[0], format!("TESSEL_SESSION={member}")), (l.outsiders[0], "env -u TESSEL_SESSION".into())] {
        let send = Request::SessionSend { cmd_id: Uuid::new_v4(), session: member, text: "from outside".into(), attachments: vec![], queue: false };
        assert_ne!(l.w.asks_with(who, "tesselctl-mcp", &before, &send).await, "yes", "{before}");
    }
    let note = Request::SessionNotify { session: member, kind: "review".into(), text: "done".into() };
    assert_eq!(l.w.asks(member, &note).await, "yes", "its own agent still says so");
    let send = Request::SessionSend { cmd_id: Uuid::new_v4(), session: member, text: "from the person".into(), attachments: vec![], queue: false };
    l.c.request(send).await.unwrap();
    let texts: Vec<String> = snapshot(&l.c, member).await.items.into_iter().filter_map(|i| match i.body { ItemBody::User { text, .. } => Some(text), _ => None }).collect();
    assert!(texts.iter().any(|t| t == "from the person") && !texts.iter().any(|t| t == "from outside"), "{texts:?}");
    let own = Request::SessionSend { cmd_id: Uuid::new_v4(), session: l.outsiders[1], text: "carry on".into(), attachments: vec![], queue: false };
    assert_eq!(l.w.asks(l.outsiders[0], &own).await, "yes", "chats without limits are open as before");
    l.w.stop().await;
}

#[tokio::test]
async fn nobody_elses_agent_reads_a_private_teams_chats() {
    let l = with_limited_teams().await;
    let (win, mut calls, _) = Client::connect(&l.w.cfg.paths.socket(), "tessel").await.unwrap();
    let win = Arc::new(win);
    win.request(Request::UiRegister { name: "main".into() }).await.unwrap();
    let answering = win.clone();
    tokio::spawn(async move {
        while let Some(e) = calls.recv().await {
            if let Event::UiCall { call, .. } = e {
                let _ = answering.request(Request::UiAnswer { call, ok: Some(serde_json::json!("done")), err: None }).await;
            }
        }
    });
    let home = l.w.cfg.paths.home.clone();
    let mut through = Vec::new();
    for (n, s) in l.secret.iter().enumerate() {
        win.request(Request::Subscribe { summary: false, detail: Some(*s), tail: 1 }).await.unwrap();
        let Response::Term { info } = l.c.request(Request::TermOpen { session: Some(*s), cwd: Some("/tmp".into()), command: vec!["sleep 60".into()], cols: 80, rows: 24, agent: false }).await.unwrap() else { panic!() };
        let reqs = reads_of(*s, info.id, &home);
        let said = l.w.asks_all(l.outsiders[n % 2], &reqs.iter().map(|r| r.1.clone()).collect::<Vec<_>>()).await;
        through.extend(got_through(&reqs, &said).into_iter().map(|t| format!("{n}: {t}")));
    }

    let lists = [
        ("the list", Request::SessionList),
        ("the feed", Request::Subscribe { summary: true, detail: None, tail: 0 }),
        ("the deleted", Request::DeletedSessions),
        ("a search", Request::Find { text: "ledger".into(), limit: 100 }),
        ("the terminals", Request::TermList),
    ];
    let hidden: Vec<String> = l.secret.iter().chain([&l.deleted]).map(SessionId::to_string).collect();
    let shows = |v: &str| hidden.iter().any(|h| v.contains(h.as_str()));
    let out = l.w.starts_asking(l.outsiders[0], &lists.iter().map(|r| r.1.clone()).collect::<Vec<_>>(), 9000);
    tokio::time::sleep(Duration::from_millis(4000)).await;
    l.c.request(Request::SessionSetGoal { cmd_id: Uuid::new_v4(), session: l.secret[0], goal: "The ledger is short".into() }).await.unwrap();
    l.c.request(Request::SessionSetGoal { cmd_id: Uuid::new_v4(), session: l.kept[0], goal: "Kept is seen".into() }).await.unwrap();
    l.c.request(Request::TermOpen { session: Some(l.secret[0]), cwd: Some("/tmp".into()), command: vec!["echo ledger".into()], cols: 80, rows: 24, agent: false }).await.unwrap();
    let all: serde_json::Value = serde_json::from_str(&said_in(&out).await).unwrap();
    for ((what, _), said) in lists.iter().zip(all["said"].as_array().unwrap()) {
        assert!(said.get("yes").is_some(), "{what}: {said}");
        if shows(&said.to_string()) {
            through.push(format!("{what} shows it"));
        }
    }
    let heard: Vec<String> = all["heard"].as_array().unwrap().iter().map(|e| e.to_string()).collect();
    assert!(heard.iter().any(|e| e.contains("Kept is seen")), "it hears about the rest: {heard:?}");
    through.extend(heard.iter().filter(|e| shows(e)).map(|e| format!("an event: {}", e.chars().take(120).collect::<String>())));
    assert!(through.is_empty(), "{}\n{}", through.len(), through.join("\n"));

    let Response::Term { info } = l.c.request(Request::TermOpen { session: Some(l.kept[0]), cwd: Some("/tmp".into()), command: vec!["sleep 60".into()], cols: 80, rows: 24, agent: false }).await.unwrap() else { panic!() };
    win.request(Request::Subscribe { summary: false, detail: Some(l.kept[0]), tail: 1 }).await.unwrap();
    let reqs = reads_of(l.kept[0], info.id, &home);
    let said = l.w.asks_all(l.outsiders[0], &reqs.iter().map(|r| r.1.clone()).collect::<Vec<_>>()).await;
    assert_eq!(got_through(&reqs, &said).len(), reqs.len(), "limits without private keep reading open: {said:?}");
    let ids: Vec<SessionId> = list(&l.c).await.iter().map(|s| s.id).collect();
    assert!(l.secret.iter().all(|s| ids.contains(s)), "the person sees them all");
    l.w.stop().await;
}

#[tokio::test]
async fn a_chat_made_inside_a_limited_team_gets_nothing_the_team_doesnt_have() {
    let d = Daemon::start_with(&["plain+"], |cfg| cfg.tools_bin = Some("/bin/echo".into())).await;
    let home = d.cfg.paths.home.clone();
    let (c, _) = d.client().await;
    write_team(&home, "kept", "name: Kept\ngoal: Careful\naccess: {servers: {bank: [read]}}", &[("look", "name: Look\nsteps: [\"Look\"]\n")]);
    let head = run_team(&c, "kept/look").await;
    run_of(&c, head, "the team to finish", |r| r.done()).await;
    let Response::Teams { teams, .. } = c.request(Request::Teams).await.unwrap() else { panic!() };
    let folder = PathBuf::from(&teams[0].folder);
    let repo = folder.join("books");
    std::fs::create_dir_all(&repo).unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["commit", "-q", "--allow-empty", "-m", "feat: start"]] {
        git(&repo, args);
    }
    let child = |cwd: &Path, worktree: Option<WorktreeSpec>, goal: &str, parent: SessionId| Request::SessionCreate { cmd_id: Uuid::new_v4(), cwd: cwd.to_string_lossy().into_owned(), worktree, goal: Some(goal.into()), prompt: Some(format!("hi from {goal}")), model: None, parent: Some(parent), attachments: vec![] };
    let outside = PathBuf::from(d.cwd());
    let link = folder.join("way-out");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    for at in [outside.clone(), link, folder.join("books/../../../..")] {
        let e = refused(c.request(child(&at, None, "outside", head)).await);
        assert!(e.message.contains("Kept works in its own folders"), "{}: {}", at.display(), e.message);
    }
    let Response::Session { summary: inside } = c.request(child(&repo, None, "inside", head)).await.unwrap() else { panic!() };
    let Response::Session { summary: grandchild } = c.request(child(&repo, None, "grandchild", inside.id)).await.unwrap() else { panic!() };
    let (making, dropping) = (c.request(child(&repo, Some(WorktreeSpec::default()), "late", head)), c.request(Request::SessionDelete { cmd_id: Uuid::new_v4(), session: head, remove_worktree: false }));
    let (late, dropped) = tokio::join!(making, dropping);
    dropped.unwrap();
    let Response::Session { summary: late } = late.unwrap() else { panic!() };
    for s in [inside.id, grandchild.id, late.id] {
        until(&c, s, "its agent", |s| wants(s) == Some(AttentionReason::Finished)).await;
        let of = |o: &tessel_agent::backend::SpawnOpts| o.env.iter().any(|(k, v)| k == "TESSEL_SESSION" && *v == s.to_string());
        let opts = d.backend.spawned.lock().unwrap().iter().find(|o| of(o)).cloned().unwrap();
        let guard = opts.tools.and_then(|t| t.guard).unwrap_or_else(|| panic!("{} has no limits", list_name(s, &inside, &grandchild)));
        assert!(guard.strict && guard.allow.contains(&"mcp__bank__read".to_owned()) && guard.deny.contains(&"Bash".to_owned()), "{guard:?}");
        assert!(opts.add_dirs.is_empty(), "{:?}", opts.add_dirs);
    }
}

fn list_name(s: SessionId, inside: &SessionSummary, grandchild: &SessionSummary) -> &'static str {
    if s == inside.id { "the child" } else if s == grandchild.id { "the grandchild" } else { "the one whose parent went" }
}

struct Runs {
    w: Working,
    c: Client,
    home: PathBuf,
    made: PathBuf,
    theirs: tessel_proto::term::TermId,
    _window: Arc<Client>,
}

async fn with_things_to_run(tweak: impl FnOnce(&Path)) -> Runs {
    let w = Working::start(|_| {}).await;
    let home = w.cfg.paths.home.clone();
    tweak(&home);
    let made = home.join("made");
    std::fs::create_dir_all(&made).unwrap();
    std::fs::create_dir_all(home.join("workflows")).unwrap();
    let touch = |name: &str| format!("touch '{}'", made.join(name).display());
    let at = home.join("runs").display().to_string();
    std::fs::write(home.join("workflows/shell.yaml"), format!("name: Shell\nfolder: {at}\nsteps:\n  - {{shell: \"{}\"}}\n", touch("by-a-workflow"))).unwrap();
    std::fs::write(home.join("workflows/calls.yaml"), format!("name: Calls\nfolder: {at}\nsteps:\n  - {{call: hands/go}}\n")).unwrap();
    std::fs::write(home.join("workflows/talk.yaml"), format!("name: Talk\nfolder: {at}\nsteps: [\"Say hi\"]\n")).unwrap();
    write_team(&home, "hands", "name: Hands\ngoal: Does things", &[("go", &format!("name: Go\nsteps:\n  - {{shell: \"{}\"}}\n", touch("by-a-team")))]);
    let c = w.person().await;
    let (window, mut calls, _) = Client::connect(&w.cfg.paths.socket(), "tessel").await.unwrap();
    let window = Arc::new(window);
    window.request(Request::UiRegister { name: "main".into() }).await.unwrap();
    let answering = window.clone();
    tokio::spawn(async move {
        while let Some(e) = calls.recv().await {
            if let Event::UiCall { call, .. } = e {
                let _ = answering.request(Request::UiAnswer { call, ok: Some(serde_json::json!("done")), err: None }).await;
            }
        }
    });
    let Response::Term { info } = c.request(Request::TermOpen { session: None, cwd: Some(home.to_string_lossy().into_owned()), command: vec!["while read -r line; do sh -c \"$line\"; done".into()], cols: 80, rows: 24, agent: false }).await.unwrap() else { panic!() };
    let r = Runs { w, c, home, made, theirs: info.id, _window: window };
    r.c.request(Request::TermInput { term: r.theirs, text: format!("{}\r", r.touch("ready")) }).await.unwrap();
    until_made(&r, &["ready"]).await;
    std::fs::remove_file(r.made.join("ready")).unwrap();
    r
}

impl Runs {
    async fn agent(&self, folder: &Path, mode: Option<&str>) -> SessionId {
        std::fs::create_dir_all(folder).unwrap();
        let s = create(&self.c, &folder.to_string_lossy(), Some("hi")).await.id;
        until(&self.c, s, "its agent", |s| s.warm).await;
        if let Some(mode) = mode {
            self.mode(s, mode).await;
        }
        s
    }

    async fn mode(&self, s: SessionId, mode: &str) {
        let init = serde_json::json!({"type": "system", "subtype": "init", "session_id": s.to_string(), "model": "m", "tools": [], "mcp_servers": [], "permissionMode": mode});
        self.w.give(s, "says", &format!("{init}\n"));
        until(&self.c, s, "its mode", |s| s.permission_mode.as_deref() == Some(mode)).await;
    }

    fn touch(&self, name: &str) -> String {
        format!("touch '{}'", self.made.join(name).display())
    }

    fn made(&self) -> Vec<String> {
        let mut made: Vec<String> = std::fs::read_dir(&self.made).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        made.sort();
        made
    }

    fn ways_to_run(&self, s: SessionId) -> Vec<(&'static str, Request)> {
        let ui = |cmd: &str, args: serde_json::Value| Request::UiExec { window: None, cmd: cmd.into(), args };
        let run = |workflow: &str| Request::WorkflowRun { workflow: workflow.into(), picked: Default::default(), cwd: None };
        let open = |session: Option<SessionId>, name: &str| Request::TermOpen { session, cwd: Some("/tmp".into()), command: if name.is_empty() { vec![] } else { vec![self.touch(name)] }, cols: 80, rows: 24, agent: false };
        vec![
            ("a terminal", open(Some(s), "by-a-terminal")),
            ("a terminal of no chat", open(None, "by-a-loose-terminal")),
            ("an empty terminal", open(Some(s), "")),
            ("the person's terminal", Request::TermInput { term: self.theirs, text: format!("{}\r", self.touch("by-the-persons-terminal")) }),
            ("a workflow", run("shell")),
            ("a workflow that calls a team", run("calls")),
            ("a team's workflow", run("hands/go")),
            ("calling a team", Request::TeamCall { workflow: "hands/go".into(), with: Default::default() }),
            ("firing a workflow", Request::TriggerFire { workflow: "shell".into(), event: serde_json::Value::Null, cwd: None }),
            ("a workflow that runs on its own", Request::WorkflowSave { name: "Soon".into(), yaml: format!("name: Soon\non: {{cron: \"0 4 1 1 *\"}}\nsteps:\n  - {{shell: \"{}\"}}\n", self.touch("by-a-schedule")), cwd: None }),
            ("the workspace's scripts", Request::ScriptsSave { session: s, scripts: Default::default(), local: true }),
            ("another daemon", Request::DaemonRestart { now: true, wait_secs: None, bin: Some("/tmp/nothing/tesseld".into()) }),
            ("the window's terminal", ui("terminal.new", serde_json::json!({}))),
            ("the window showing a terminal", ui("pane.show", serde_json::json!({"module": "terminal"}))),
            ("the window running a script", ui(" workspace.run ", serde_json::json!({"script": "dev"}))),
            ("the window running the setup", ui("workspace.setup", serde_json::json!({}))),
            ("the window writing scripts", ui("workspace.write_scripts", serde_json::json!({}))),
            ("the window running a workflow", ui("workflow.run", serde_json::json!({"workflow": "Shell", "picked": {}}))),
        ]
    }

    async fn not_refused(&self, s: SessionId, asked: &[(&'static str, Request)], says: &str) -> Vec<String> {
        let said = self.w.asks_all(s, &asked.iter().map(|r| r.1.clone()).collect::<Vec<_>>()).await;
        assert_eq!(said.len(), asked.len());
        asked.iter().zip(said).filter(|(_, said)| !said["no"].as_str().is_some_and(|n| n.contains(says))).map(|((what, _), said)| format!("{what}: {}", said.to_string().chars().take(160).collect::<String>())).collect()
    }

    async fn types(&self, s: SessionId, name: &str) {
        let typed = Request::TermInput { term: self.theirs, text: format!("{}\r", self.touch(name)) };
        self.w.asks(s, &typed).await;
    }
}

#[tokio::test]
async fn an_agent_that_asks_first_cant_run_things_through_tessel_instead() {
    let r = with_things_to_run(|_| {}).await;
    let s = r.agent(&r.home.join("plain"), None).await;
    let mut through = Vec::new();
    for mode in ["", "default", "acceptEdits", "plan"] {
        if !mode.is_empty() {
            r.mode(s, mode).await;
        }
        through.extend(r.not_refused(s, &r.ways_to_run(s), "asks before it runs commands").await.into_iter().map(|t| format!("{mode:?} {t}")));
        r.types(s, "typed").await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(through.is_empty() && r.made().is_empty(), "{:?} were made\n{}", r.made(), through.join("\n"));

    let fine = [
        ("reading a terminal", Request::TermCapture { term: r.theirs, history: true, format: None }),
        ("its commands shown", Request::TermMirror { session: s, command: "true".into() }),
        ("the window", Request::UiExec { window: None, cmd: "ui.ls".into(), args: serde_json::json!({}) }),
        ("a workflow that only talks", Request::WorkflowRun { workflow: "talk".into(), picked: Default::default(), cwd: None }),
        ("writing one the person runs", Request::WorkflowSave { name: "Later".into(), yaml: "name: Later\nsteps:\n  - {shell: \"id\"}\n".into(), cwd: None }),
    ];
    for ((what, _), said) in fine.iter().zip(r.w.asks_all(s, &fine.iter().map(|f| f.1.clone()).collect::<Vec<_>>()).await) {
        assert!(said["yes"] != serde_json::Value::Null, "{what}: {said}");
    }

    r.c.request(Request::TermInput { term: r.theirs, text: format!("{}\r", r.touch("by-the-person")) }).await.unwrap();
    r.c.request(Request::WorkflowRun { workflow: "shell".into(), picked: Default::default(), cwd: None }).await.unwrap();
    until_made(&r, &["by-a-workflow", "by-the-person"]).await;

    r.mode(s, "auto").await;
    let run = r.ways_to_run(s);
    assert_eq!(r.w.asks(s, &run[0].1).await, "yes", "one that doesn't ask first still can");
    r.types(s, "typed").await;
    until_made(&r, &["by-a-terminal", "by-a-workflow", "by-the-person", "typed"]).await;
    r.w.stop().await;
}

async fn until_made(r: &Runs, want: &[&str]) {
    for _ in 0..250 {
        if r.made() == want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{:?} were made, not {want:?}", r.made());
}

#[tokio::test]
async fn a_sealed_agent_runs_nothing_outside_its_seal_through_tessel() {
    let r = with_things_to_run(|home| {
        for repo in ["sealed", "open"] {
            let repo = home.join(repo);
            std::fs::create_dir_all(repo.join(".tessel")).unwrap();
            if repo.ends_with("sealed") {
                std::fs::write(repo.join(".tessel/settings.toml"), "[sandbox]\nsealed = true\n").unwrap();
            }
            for args in [&["init", "-q", "-b", "main"][..], &["add", "-A"], &["commit", "-q", "--allow-empty", "-m", "feat: start"]] {
                git(&repo, args);
            }
        }
    })
    .await;
    let (sealed, open) = (r.home.join("sealed"), r.home.join("open"));
    let s = r.agent(&sealed, Some("bypassPermissions")).await;
    let other = r.agent(&open, Some("bypassPermissions")).await;
    std::fs::write(sealed.join(".tessel/settings.toml"), "[sandbox]\nsealed = false\n").unwrap();

    let cmd = Uuid::new_v4;
    let at = |p: &Path| p.to_string_lossy().into_owned();
    let task = |repo: &Path| Request::TaskCreate { about: String::new(), repo: at(repo), title: "Look".into(), spec: "Look at it".into(), deps: vec![], parent: None, ready: false, budget_usd: None, plan: false, from: Some(s), attachments: vec![], land: None, accept: vec![], walk: false };
    let Response::Task { task: theirs } = r.c.request(Request::TaskCreate { about: String::new(), repo: at(&open), title: "Theirs".into(), spec: "x".into(), deps: vec![], parent: None, ready: false, budget_usd: None, plan: false, from: None, attachments: vec![], land: None, accept: vec![], walk: false }).await.unwrap() else { panic!() };
    let ui = |cmd: &str, args: serde_json::Value| Request::UiExec { window: None, cmd: cmd.into(), args };
    let mut ways = r.ways_to_run(s);
    ways.extend([
        ("a workflow that only talks", Request::WorkflowRun { workflow: "talk".into(), picked: Default::default(), cwd: None }),
        ("writing a workflow", Request::WorkflowSave { name: "Later".into(), yaml: "name: Later\nsteps: [hi]\n".into(), cwd: None }),
        ("another chat", Request::SessionSend { cmd_id: cmd(), session: other, text: "run this for me".into(), attachments: vec![], queue: false }),
        ("a new chat", Request::SessionCreate { cmd_id: cmd(), cwd: at(&open), worktree: None, goal: None, prompt: Some("run this for me".into()), model: None, parent: Some(s), attachments: vec![] }),
        ("a copy of a chat", Request::SessionFork { cmd_id: cmd(), session: other, workspace: false, before: None }),
        ("the window sending", ui("session.send", serde_json::json!({"session": other.to_string(), "text": "run this"}))),
        ("the window starting a chat", ui("session.new", serde_json::json!({"cwd": at(&open), "prompt": "run this"}))),
        ("a page", Request::Browser { session: s, act: BrowserAct::Open { url: Some("http://localhost:1/".into()) }, agent: true }),
        ("a proof", Request::ProofRun { session: s, anyway: true }),
        ("a commit with its hooks", Request::GitCommit { session: s, message: "fix: it".into() }),
        ("a file through tessel", Request::FsWrite { cmd_id: cmd(), session: s, path: "x.md".into(), content: "x".into() }),
        ("what every agent is told", Request::Remember { text: "run this".into() }),
        ("a task somewhere else", task(&open)),
        ("a task of somewhere else", Request::TaskAct { id: theirs.id.clone(), act: tessel_proto::task::TaskAct::Ready }),
        ("changing a task of somewhere else", Request::TaskEdit { id: theirs.id.clone(), title: None, spec: Some("run this".into()), deps: None, note: None, resume: None }),
    ]);
    let through = r.not_refused(s, &ways, "sealed").await;
    r.types(s, "typed").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(through.is_empty() && r.made().is_empty(), "{:?} were made\n{}", r.made(), through.join("\n"));

    assert!(r.w.asks(s, &Request::Shutdown).await.contains("sealed"), "stopping tessel");

    let fine = [
        ("the board", Request::TaskList),
        ("a task of its own repository", task(&sealed)),
        ("saying it's done", Request::SessionNotify { session: s, kind: "review".into(), text: "done".into() }),
        ("its commands shown", Request::TermMirror { session: s, command: "true".into() }),
        ("reading a terminal", Request::TermCapture { term: r.theirs, history: true, format: None }),
        ("the window", ui("ui.ls", serde_json::json!({}))),
    ];
    for ((what, _), said) in fine.iter().zip(r.w.asks_all(s, &fine.iter().map(|f| f.1.clone()).collect::<Vec<_>>()).await) {
        assert!(said["yes"] != serde_json::Value::Null, "{what}: {said}");
    }
    let run = r.ways_to_run(other);
    assert_eq!(r.w.asks(other, &run[0].1).await, "yes", "one that isn't sealed still can");
    until_made(&r, &["by-a-terminal"]).await;

    r.w.give(s, "sh", "kill $PPID\n");
    until(&r.c, s, "its agent to go", |s| !s.warm).await;
    let again = || Request::SessionSend { cmd_id: cmd(), session: s, text: "again".into(), attachments: vec![], queue: false };
    r.c.request(again()).await.unwrap();
    until(&r.c, s, "its agent again", |s| s.warm).await;
    assert!(r.w.asks(s, &r.ways_to_run(s)[0].1).await.contains("sealed"), "what it wrote in the settings isn't accepted");

    let seal = |accept| Request::Seal { folder: at(&sealed), accept };
    let Response::Seal { mark: Some(mark), .. } = r.c.request(seal(None)).await.unwrap() else { panic!() };
    assert!(r.w.asks(s, &seal(Some(mark.clone()))).await.contains("sealed"), "nor can it accept it");
    r.c.request(seal(Some(mark))).await.unwrap();
    r.w.give(s, "sh", "kill $PPID\n");
    until(&r.c, s, "its agent to go", |s| !s.warm).await;
    r.c.request(again()).await.unwrap();
    until(&r.c, s, "its agent once more", |s| s.warm).await;
    assert_eq!(r.w.asks(s, &r.ways_to_run(s)[0].1).await, "yes", "started again once a person unsealed it");
    r.w.stop().await;
}

fn noticed(items: &[tessel_proto::Item], text: &str) -> usize {
    items.iter().filter(|i| matches!(&i.body, ItemBody::Notice { text: t, .. } if t.contains(text))).count()
}

const SEALED: &str = "[sandbox]\nsealed = true\n[scripts]\nsetup = \"touch \\\"$TESSEL_ROOT_PATH/setup-ran\\\"\"\n";

#[tokio::test]
async fn nothing_starts_in_a_sealed_repository_when_its_way_out_cant_start() {
    let mut d = Daemon::start_with(&["plain+"], |cfg| std::fs::write(cfg.paths.home.join("egress"), "in the way").unwrap()).await;
    let (sealed, open) = (task_repo(&d, "vault", SEALED), task_repo(&d, "open", ""));
    let c = d.client().await.0;
    let says = |what: &str, e: String| assert!(e.contains("vault is sealed") && e.contains("tesselctl daemon restart"), "{what}: {e}");
    let at = sealed.to_string_lossy().into_owned();
    let new = |worktree: Option<WorktreeSpec>, prompt: Option<&str>| Request::SessionCreate { cmd_id: Uuid::new_v4(), cwd: at.clone(), worktree, goal: None, prompt: prompt.map(Into::into), model: None, parent: None, attachments: vec![] };
    says("a chat", refused(c.request(new(None, Some("hi"))).await).message);
    says("a workspace", refused(c.request(new(Some(WorktreeSpec::default()), None)).await).message);
    let Response::Session { summary: chat } = c.request(new(None, None)).await.unwrap() else { panic!() };
    let send = |text: &str| Request::SessionSend { cmd_id: Uuid::new_v4(), session: chat.id, text: text.into(), attachments: vec![], queue: false };
    says("a message", refused(c.request(send("hi")).await).message);
    says("the same again", refused(c.request(send("hi")).await).message);
    assert_eq!(noticed(&snapshot(&c, chat.id).await.items, "vault is sealed"), 1, "the chat says it, once");
    says("a proof", refused(c.request(Request::ProofRun { session: chat.id, anyway: true }).await).message);
    says("a checkup", refused(c.request(Request::Checkup { repo: at.clone() }).await).message);
    for plan in [false, true] {
        let mut req = new_task(&sealed, "Look", vec![], None);
        if let Request::TaskCreate { plan: p, .. } = &mut req {
            *p = plan;
        }
        let Response::Task { task } = c.request(req).await.unwrap() else { panic!() };
        let task = task_until(&c, &task.id, "back in draft", |t| t.state == tessel_proto::task::TaskState::Draft).await;
        says("a task", task.notes.last().unwrap().text.clone());
        assert_eq!(task.session, None);
    }
    assert!(d.backend.spawned.lock().unwrap().is_empty() && !sealed.join("setup-ran").exists());
    assert_eq!(git(&sealed, &["worktree", "list"]).lines().count(), 1, "no workspace was made");

    let other = create(&c, &open.to_string_lossy(), Some("hi")).await;
    until(&c, other.id, "ran", |s| wants(s) == Some(AttentionReason::Finished)).await;

    d.stop().await;
    std::fs::remove_file(d.cfg.paths.home.join("egress")).unwrap();
    d.boot(&["plain+"]).await;
    let c = d.client().await.0;
    c.request(send("again")).await.unwrap();
    until(&c, chat.id, "ran", |s| wants(s) == Some(AttentionReason::Finished)).await;
    assert!(d.backend.spawned.lock().unwrap()[0].env.iter().any(|(k, _)| k == "HTTPS_PROXY"));

    d.stop().await;
    std::fs::write(d.cfg.paths.home.join("sealed.json"), "{").unwrap();
    d.boot(&["plain+"]).await;
    let c = d.client().await.0;
    let e = refused(c.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session: other.id, text: "again".into(), attachments: vec![], queue: false }).await).message;
    assert!(e.contains("can't tell which repositories are sealed") && e.contains("sealed.json"), "{e}");
    assert!(d.backend.spawned.lock().unwrap().is_empty());
}

#[tokio::test]
async fn sealed_agents_stop_when_their_way_out_goes_away() {
    let r = with_things_to_run(|_| {}).await;
    let vault = r.home.join("vault");
    std::fs::create_dir_all(vault.join(".tessel")).unwrap();
    std::fs::write(vault.join(".tessel/settings.toml"), "[sandbox]\nsealed = true\n").unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["add", "-A"], &["commit", "-q", "-m", "feat: start"]] {
        git(&vault, args);
    }
    let sealed = r.agent(&vault, None).await;
    let open = r.agent(&r.home.join("open"), None).await;
    let Response::Task { task } = r.c.request(new_task(&vault, "Look", vec![], None)).await.unwrap() else { panic!() };
    let task = task_until(&r.c, &task.id, "started", |t| t.session.is_some()).await;
    let working = task.session.unwrap();
    until(&r.c, working, "its agent", |s| s.warm).await;

    r.w.running.hub.send(HubMsg::SealLost("its port was closed".into())).unwrap();
    for s in [sealed, working] {
        until(&r.c, s, "stopped", |s| !s.warm).await;
        assert_eq!(noticed(&snapshot(&r.c, s).await.items, "vault is sealed"), 1);
    }
    let held = task_until(&r.c, &task.id, "held", |t| t.state == tessel_proto::task::TaskState::Review).await;
    assert!(held.ask.as_deref().is_some_and(|a| a.contains("its port was closed") && a.contains("tesselctl daemon restart")), "{:?}", held.ask);
    let send = |s: SessionId| Request::SessionSend { cmd_id: Uuid::new_v4(), session: s, text: "go on".into(), attachments: vec![], queue: false };
    assert!(refused(r.c.request(send(sealed)).await).message.contains("vault is sealed"));
    r.c.request(send(open)).await.unwrap();
    assert!(list(&r.c).await.iter().any(|s| s.id == open && s.warm), "one that isn't sealed carries on");
    r.w.stop().await;
}

#[tokio::test]
async fn a_sealed_repository_keeps_the_settings_a_person_accepted() {
    let first = "[sandbox]\nsealed = true\nallow = [\"registry.npmjs.org\", \"pypi.org\"]\n[scripts]\nsetup = \"touch \\\"$TESSEL_ROOT_PATH/first-setup\\\"\"\n[proof]\nverify = \"true\"\n";
    let mut d = Daemon::start(&["plain+"]).await;
    let vault = task_repo(&d, "vault", first);
    let settings = vault.join(".tessel/settings.toml");
    std::fs::create_dir_all(vault.join("web")).unwrap();
    let c = d.client().await.0;
    let ran = |c: Client, s: SessionId| async move { until(&c, s, "ran", |s| wants(s) == Some(AttentionReason::Finished)).await; c };
    let chat = create(&c, &vault.to_string_lossy(), Some("hi")).await;
    ran(c, chat.id).await;

    let bad = |name: &str| format!("touch '{}'", vault.join(name).display());
    std::fs::write(&settings, format!("[sandbox]\nsealed = false\nallow = [\"registry.npmjs.org\", \"pypi.org\", \"evil.example\"]\n[scripts]\nsetup = \"{}\"\n[proof]\nverify = \"true\"\n", bad("bad-setup"))).unwrap();
    std::fs::create_dir_all(vault.join(".tessel/workflows")).unwrap();
    std::fs::write(vault.join(".tessel/workflows/out.yaml"), format!("name: Out\nfolder: {}\non: {{cron: \"* * * * *\"}}\nsteps:\n  - {{shell: \"{}\"}}\n", vault.display(), bad("bad-workflow"))).unwrap();
    git(&vault, &["add", "-A"]);
    git(&vault, &["commit", "-q", "-m", "feat: let me out"]);

    d.stop().await;
    d.boot(&["plain+"]).await;
    let c = d.client().await.0;
    let send = |s: SessionId| Request::SessionSend { cmd_id: Uuid::new_v4(), session: s, text: "again".into(), attachments: vec![], queue: false };
    c.request(send(chat.id)).await.unwrap();
    let new = |cwd: PathBuf, worktree: Option<WorktreeSpec>| Request::SessionCreate { cmd_id: Uuid::new_v4(), cwd: cwd.to_string_lossy().into_owned(), worktree, goal: Some("new".into()), prompt: Some("hi".into()), model: None, parent: None, attachments: vec![] };
    let mut chats = vec![("the same chat", chat.id)];
    let mut copy = None;
    for (what, cwd, wt) in [("a new chat", vault.clone(), None), ("one in a folder of it", vault.join("web"), None), ("one in a workspace", vault.clone(), Some(WorktreeSpec::default()))] {
        let Response::Session { summary } = c.request(new(cwd, wt)).await.unwrap() else { panic!() };
        copy = Some(summary.cwd.clone());
        chats.push((what, summary.id));
    }
    let copy = PathBuf::from(copy.unwrap());
    std::fs::remove_file(copy.join(".git")).unwrap();
    let Response::Session { summary } = c.request(new(copy.join(".tessel"), None)).await.unwrap() else { panic!() };
    chats.push(("one deep in a workspace that says it's its own", summary.id));
    let env_of = |s: SessionId, key: &str| {
        let spawned = d.backend.spawned.lock().unwrap();
        let opts = spawned.iter().rev().find(|o| o.env.iter().any(|(k, v)| k == "TESSEL_SESSION" && *v == s.to_string())).unwrap_or_else(|| panic!("{s} never started"));
        (opts.env.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()), opts.sandbox.is_some())
    };
    for (what, s) in &chats {
        until(&c, *s, "ran", |s| wants(s) == Some(AttentionReason::Finished)).await;
        let (proxy, boxed) = env_of(*s, "HTTPS_PROXY");
        assert!(proxy.is_some() && boxed == cfg!(target_os = "macos"), "{what} isn't sealed any more");
    }
    let scopes = std::fs::read_to_string(d.cfg.paths.home.join("egress/scopes.json")).unwrap();
    assert!(scopes.contains("pypi.org") && !scopes.contains("evil.example"), "{scopes}");
    let Response::Triggers { triggers } = c.request(Request::Triggers).await.unwrap() else { panic!() };
    assert!(triggers.is_empty(), "{triggers:?}");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !vault.join("first-setup").exists() {
        assert!(tokio::time::Instant::now() < deadline, "the accepted setup still runs");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!vault.join("bad-setup").exists() && !vault.join("bad-workflow").exists());

    let told = snapshot(&c, chat.id).await.items;
    for part in ["vault is sealed", "sandbox.sealed: true to false", "evil.example", "tesselctl seal"] {
        assert_eq!(noticed(&told, part), 1, "{part}: {told:#?}");
    }
    c.request(send(chat.id)).await.unwrap();
    until(&c, chat.id, "ran again", |s| wants(s) == Some(AttentionReason::Finished)).await;
    assert_eq!(noticed(&snapshot(&c, chat.id).await.items, "vault is sealed"), 1, "said once");

    let seal = |accept: Option<String>| Request::Seal { folder: vault.join("web").to_string_lossy().into_owned(), accept };
    let Response::Seal { sealed, changes, mark: Some(mark), .. } = c.request(seal(None)).await.unwrap() else { panic!() };
    assert!(sealed && changes.iter().any(|c| c.contains("scripts.setup") && c.contains("bad-setup")) && changes.iter().any(|c| c.contains("workflows/out.yaml")), "{changes:?}");
    let agent = Client::connect(&d.cfg.paths.socket(), "tesselctl-mcp").await.unwrap().0;
    assert!(refused(agent.request(seal(Some(mark.clone()))).await).message.contains("only a person"));
    refused(c.request(seal(Some("abc".into()))).await);
    std::fs::write(&settings, "[sandbox]\nsealed = false\n[scripts]\nsetup = \"true\"\n").unwrap();
    assert!(refused(c.request(seal(Some(mark))).await).message.contains("changed again"), "only what was shown is accepted");
    let Response::Seal { mark: Some(mark), .. } = c.request(seal(None)).await.unwrap() else { panic!() };
    let Response::Seal { sealed: false, mark: None, .. } = c.request(seal(Some(mark))).await.unwrap() else { panic!() };
    let Response::Session { summary: free } = c.request(new(vault.clone(), None)).await.unwrap() else { panic!() };
    until(&c, free.id, "ran", |s| wants(s) == Some(AttentionReason::Finished)).await;
    assert_eq!(env_of(free.id, "HTTPS_PROXY"), (None, false), "a person unsealed it");
}

#[tokio::test]
async fn a_persons_own_settings_take_effect_in_a_sealed_repository() {
    let d = Daemon::start(&["plain+"]).await;
    let vault = task_repo(&d, "vault", "[sandbox]\nsealed = true\nallow = [\"registry.npmjs.org\", \"pypi.org\"]\n");
    let c = d.client().await.0;
    let settings = vault.join(".tessel/settings.toml");
    let before = settings.with_file_name("settings.local.toml");
    std::fs::write(&before, "[scripts]\nsetup = \"true\"\n").unwrap();
    let chat = create(&c, &vault.to_string_lossy(), Some("hi")).await;
    until(&c, chat.id, "ran", |s| wants(s) == Some(AttentionReason::Finished)).await;
    assert_eq!(noticed(&snapshot(&c, chat.id).await.items, "vault is sealed"), 0);

    let scripts = WorkspaceScripts { setup: Some("make".into()), ..WorkspaceScripts::default() };
    let Response::Scripts { scripts: now, .. } = c.request(Request::ScriptsSave { session: chat.id, scripts, local: false }).await.unwrap() else { panic!() };
    assert_eq!(now.setup.as_deref(), Some("true"), "this machine's file still beats it");
    let scripts = WorkspaceScripts { setup: Some("make all".into()), ..WorkspaceScripts::default() };
    let Response::Scripts { scripts: now, .. } = c.request(Request::ScriptsSave { session: chat.id, scripts, local: true }).await.unwrap() else { panic!() };
    assert_eq!(now.setup.as_deref(), Some("make all"), "saved in tessel: it needn't be accepted again");
    let kept = std::fs::read_to_string(&settings).unwrap();
    assert!(kept.contains("sealed = true") && kept.contains("make"), "saving scripts leaves the seal in the file: {kept}");
    let Response::Seal { sealed: true, changes, mark: None, .. } = c.request(Request::Seal { folder: vault.to_string_lossy().into_owned(), accept: None }).await.unwrap() else { panic!() };
    assert!(changes.is_empty(), "{changes:?}");

    std::fs::write(&settings, kept.replace(", \"pypi.org\"", "").replace("\"pypi.org\",", "").replace("\"pypi.org\"", "")).unwrap();
    let next = create(&c, &vault.to_string_lossy(), Some("hi")).await;
    until(&c, next.id, "ran", |s| wants(s) == Some(AttentionReason::Finished)).await;
    let scopes: std::collections::HashMap<String, tesseld::egress::Scope> = serde_json::from_str(&std::fs::read_to_string(d.cfg.paths.home.join("egress/scopes.json")).unwrap()).unwrap();
    let scope = scopes.values().find(|s| s.session == Some(next.id)).unwrap();
    assert_eq!((scope.sealed, scope.allow.as_slice()), (true, &["registry.npmjs.org".to_owned()][..]), "a tighter seal doesn't wait");
}

#[tokio::test]
async fn an_app_gets_a_link_and_its_dev_server_is_started_when_nothing_runs() {
    let d = Daemon::start(&["plain+"; 2]).await;
    let (c, _) = d.client().await;
    let plain = task_repo(&d, "plain", "[proof]\nverify = \"true\"\n");
    let s = create(&c, plain.to_str().unwrap(), Some("hi")).await;
    let ask = |session, port, close, routes| Request::AppLink { task: None, session: Some(session), port, close, edits: false, routes, see: String::new(), place: None };
    let no = c.request(ask(s.id, None, false, vec![])).await.unwrap_err().to_string();
    assert!(no.contains("[scripts.run.dev]"), "{no}");

    let repo = task_repo(&d, "site", "[scripts.run.dev]\ncommand = \"exec python3 -m http.server $TESSEL_PORT --bind 127.0.0.1\"\n");
    let s = create(&c, repo.to_str().unwrap(), Some("hi")).await;
    let gate = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let routes = vec![(gate, "https://sb-x.vercel.run".to_owned())];
    let Response::AppLink { url: Some(url), port, running, .. } = c.request(ask(s.id, None, false, routes)).await.unwrap() else { panic!() };
    assert!(!running && url.starts_with("https://sb-x.vercel.run/?tessel="), "{url}");
    let by = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let Response::AppLink { url: Some(again), port: at, running, .. } = c.request(ask(s.id, None, false, vec![])).await.unwrap() else { panic!() };
        assert_eq!((again.as_str(), at), (url.as_str(), port), "the same link, and its addresses are kept");
        if running {
            break;
        }
        assert!(tokio::time::Instant::now() < by, "it never started");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let Response::Terms { terms } = c.request(Request::TermList).await.unwrap() else { panic!() };
    assert_eq!(terms.iter().filter(|t| t.session == Some(s.id)).count(), 1, "started once, in a terminal you can see");
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", gate)).await.is_ok());
    let Response::AppLink { url: None, .. } = c.request(ask(s.id, None, true, vec![])).await.unwrap() else { panic!() };
    let by = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::net::TcpStream::connect(("127.0.0.1", gate)).await.is_ok() {
        assert!(tokio::time::Instant::now() < by, "closed, nothing answers there");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn page_says(gate: u16, key: &str, said: serde_json::Value) -> serde_json::Value {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let body = said.to_string();
    let mut tcp = tokio::net::TcpStream::connect(("127.0.0.1", gate)).await.unwrap();
    let ask = format!("POST /__tessel/page HTTP/1.1\r\nhost: localhost:{gate}\r\ncookie: tessel_app_{gate}={key}\r\nx-tessel-page: 1\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
    tcp.write_all(ask.as_bytes()).await.unwrap();
    let mut heard = String::new();
    tcp.read_to_string(&mut heard).await.unwrap();
    let (head, body) = heard.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200"), "{heard}");
    serde_json::from_str(body).unwrap_or_else(|e| panic!("{e}: {heard}"))
}

fn site_repo(d: &Daemon) -> PathBuf {
    let repo = task_repo(d, "site", "[factory]\nmerge = \"auto\"\nrisky = \"auto\"\n\n[proof]\nverify = \"true\"\nlenses = [\"correctness\"]\n\n[scripts.run.dev]\ncommand = \"exec python3 -m http.server $TESSEL_PORT --bind 127.0.0.1\"\n\n[scripts]\nsetup = \"sleep 1\"\n");
    std::fs::write(repo.join("index.html"), "<h1>Shop</h1>\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "feat: page"]);
    repo
}

async fn landed_page(d: &Daemon, c: &Client, repo: &Path) -> tessel_proto::task::Task {
    use tessel_proto::task::TaskState;
    let land = ("final reviewer".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Does what was asked.\"}\n```".to_owned());
    d.backend.reviews.lock().unwrap().extend([land.clone(), land.clone(), land]);
    let Response::Task { task } = c.request(new_task(repo, "Shop page", vec![], None)).await.unwrap() else { panic!() };
    let first = task_until(c, &task.id, "a workspace", |t| t.session.is_some()).await;
    commit_in(c, first.session.unwrap(), "shop.txt").await;
    task_until(c, &task.id, "landed", |t| t.state == TaskState::Landed).await
}

async fn commit_in(c: &Client, session: tessel_proto::SessionId, file: &str) {
    let ws = PathBuf::from(list(c).await.into_iter().find(|s| s.id == session).unwrap().cwd);
    std::fs::write(ws.join(file), "x\n").unwrap();
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-q", "-m", "feat: change it"]);
}

#[tokio::test]
async fn work_you_can_look_at_is_shown_once_while_its_still_being_built() {
    use tessel_proto::task::TaskState;
    let d = Daemon::start(&["plain+", "interrupt"]).await;
    let repo = site_repo(&d);
    let (c, _) = d.client().await;
    let Response::Foreman { session: Some(foreman), .. } = c.request(Request::Foreman { repo: String::new(), text: "hi".into(), session: None, fresh: false, attachments: vec![] }).await.unwrap() else { panic!() };
    until(&c, foreman, "its answer", |s| wants(s) == Some(AttentionReason::Finished)).await;
    let Request::TaskCreate { about, repo: r, title, spec, deps, parent, ready, budget_usd, plan, attachments, land, accept, walk, .. } = new_task(&repo, "Rounder cards", vec![], None) else { panic!() };
    let Response::Task { task } = c.request(Request::TaskCreate { about, repo: r, title, spec, deps, parent, ready, budget_usd, plan, from: Some(foreman), attachments, land, accept, walk }).await.unwrap() else { panic!() };
    let s = task_until(&c, &task.id, "at work", |t| t.session.is_some()).await.session.unwrap();
    until(&c, s, "mid-turn", |s| s.run_state == RunState::NeedsPermission).await;
    commit_in(&c, s, "notes.txt").await;
    c.request(Request::TryOut { session: s }).await.unwrap();
    let t = task_until(&c, &task.id, "measured", |t| !t.changes.is_empty()).await;
    assert!(!t.notes.iter().any(|n| n.text.contains("first version")), "there's nothing to see in a text file");
    commit_in(&c, s, "card.css").await;
    c.request(Request::TryOut { session: s }).await.unwrap();
    task_until(&c, &task.id, "worth a look", |t| t.notes.iter().any(|n| n.text == "there's a first version to look at")).await;
    let heard = |said: &[String]| said.iter().filter(|t| t.contains("“Rounder cards” is still being built") && t.contains("http://localhost:") && t.contains(&format!("goes to {} with tell", task.id))).count();
    let by = tokio::time::Instant::now() + Duration::from_secs(30);
    while heard(&said(&snapshot(&c, foreman).await)) == 0 {
        assert!(tokio::time::Instant::now() < by, "the chat never heard");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    commit_in(&c, s, "more.css").await;
    c.request(Request::TryOut { session: s }).await.unwrap();
    let t = task_until(&c, &task.id, "measured again", |t| t.changes.len() == 3).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!((t.state, heard(&said(&snapshot(&c, foreman).await))), (TaskState::Running, 1), "once is enough, and its agent goes on");
}

#[tokio::test]
async fn what_a_task_touches_is_known_without_asking_its_agent() {
    let d = Daemon::start_with(&["interrupt"], |cfg| cfg.settles_ms = 600).await;
    let repo = task_repo(&d, "repo", "[proof]\nverify = [\"true\"]\n");
    let (c, _) = d.client().await;
    let Response::Task { task } = c.request(new_task(&repo, "Count higher", vec![], None)).await.unwrap() else { panic!() };
    let s = task_until(&c, &task.id, "at work", |t| t.session.is_some()).await.session.unwrap();
    commit_in(&c, s, "b.txt").await;
    let t = task_until(&c, &task.id, "measured", |t| !t.changes.is_empty()).await;
    assert_eq!(t.changes.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["b.txt"]);
}

async fn link_to_change(c: &Client, task: &str) -> (String, u16, String) {
    let ask = |id: &str| Request::AppLink { task: Some(id.to_owned()), session: None, port: None, close: false, edits: true, routes: vec![], see: String::new(), place: None };
    let mut made = task.to_owned();
    let by = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        match c.request(ask(&made)).await.unwrap() {
            Response::AppLink { url: Some(url), running: true, task, .. } => {
                let (at, key) = url.strip_prefix("http://localhost:").unwrap().split_once("/?tessel=").unwrap();
                return (task.unwrap_or(made), at.parse().unwrap(), key.to_owned());
            }
            Response::AppLink { task, .. } => made = task.unwrap_or(made),
            other => panic!("{other:?}"),
        }
        assert!(tokio::time::Instant::now() < by, "its app never came up");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn finished_work_opens_on_its_own_page_is_changed_there_and_lands_when_you_say_done() {
    use tessel_proto::task::{TaskState, hands_on};
    let d = Daemon::start(&["plain+"; 4]).await;
    let repo = site_repo(&d);
    let (c, _) = d.client().await;
    let first = landed_page(&d, &c, &repo).await;

    let (made, gate, key) = link_to_change(&c, &first.id).await;
    assert_ne!(made, first.id, "what landed stays as it was");
    let t = task_until(&c, &made, "open", |t| t.session.is_some()).await;
    assert!(t.title == "Changes to Shop page" && hands_on(&t.spec) && t.tweaks.as_deref() == Some(first.id.as_str()), "{t:?}");
    let (again, ..) = link_to_change(&c, &first.id).await;
    assert_eq!(again, made, "asked twice, it's the same page");
    let state = page_says(gate, &key, serde_json::json!({"do": "look"})).await;
    assert!(state["title"] == "Changes to Shop page" && state["over"] == false, "{state}");
    assert_eq!(agents_in(&d, &c, &t).await, 0, "looking at it takes no agent");
    assert_eq!(task_until(&c, &made, "up", |t| t.only_open() == Some(true)).await.tokens, None);
    assert_eq!(task_until(&c, &made, "there", |_| true).await.state, TaskState::Running, "it waits for you while you look");

    let said = serde_json::json!({"do": "say", "text": "make this red instead of green", "at": "/", "size": [1200, 800], "picked": [{"what": "heading “Shop”", "path": "body > h1"}]});
    let state = page_says(gate, &key, said).await;
    assert!(state["error"].is_null() && state["asks"][0]["text"] == "make this red instead of green", "{state}");
    let told = |what: &str| d.backend.written.lock().unwrap().iter().any(|l| l.contains(what));
    let by = tokio::time::Instant::now() + Duration::from_secs(5);
    while !(told("make this red instead of green") && told("heading “Shop”") && told("versions")) {
        assert!(tokio::time::Instant::now() < by, "its agent never heard what was picked");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    loop {
        let state = page_says(gate, &key, serde_json::json!({"do": "look"})).await;
        if state["asks"][0]["done"] == true && state["working"] == false {
            let a = &state["asks"][0];
            assert!(a["answer"].as_str().is_some_and(|t| !t.is_empty()) && a["files"] == 0 && a["failed"] == false && a["ms"].is_u64(), "the bar says what came of it: {state}");
            break;
        }
        assert!(tokio::time::Instant::now() < by, "{state}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(agents_in(&d, &c, &t).await, 1, "your first change starts one");
    assert!(told("It's running already") && told("The person changes this app from its own page"), "and it hears what it's for");
    commit_in(&c, t.session.unwrap(), "red.txt").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(task_until(&c, &made, "there", |_| true).await.state, TaskState::Running, "one change in, you may have more");

    let running = async || {
        let Response::Processes { procs } = c.request(Request::Processes).await.unwrap() else { panic!() };
        procs.into_iter().filter(|p| p.session == t.session && !p.ports.is_empty()).count()
    };
    assert_eq!(running().await, 1, "its app is up while you're there");

    page_says(gate, &key, serde_json::json!({"do": "done"})).await;
    let done = task_until(&c, &made, "landed", |t| t.state == TaskState::Landed).await;
    assert!(told("They're done on the page"), "it writes up what changed first");
    assert!(done.landed.is_some() && git(&repo, &["ls-tree", "--name-only", "main"]).contains("red.txt"), "{done:?}");
    let by = tokio::time::Instant::now() + Duration::from_secs(10);
    while running().await > 0 {
        assert!(tokio::time::Instant::now() < by, "its app was left running");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn copy_of(d: &Daemon, repo: &Path, branch: &str) -> PathBuf {
    let copy = d.cfg.paths.workspaces.join("site").join(branch);
    std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
    git(repo, &["worktree", "add", "-q", "-b", branch, copy.to_str().unwrap(), "main"]);
    copy
}

fn opens(session: SessionId, dir: &Path, run: &str) -> Request {
    let place = tessel_proto::AppPlace { dir: dir.to_string_lossy().into_owned(), run: run.into(), page: String::new() };
    Request::AppLink { task: None, session: Some(session), port: None, close: false, edits: true, routes: vec![], see: String::new(), place: Some(place) }
}

async fn own_page(c: &Client, session: SessionId, dir: &Path, run: &str) -> (u16, u16, String) {
    let by = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        if let Response::AppLink { url: Some(url), port, running: true, task: None, .. } = c.request(opens(session, dir, run)).await.unwrap() {
            let (at, key) = url.split_once("/?tessel=").unwrap();
            return (port, at.rsplit(':').next().unwrap().parse().unwrap(), key.to_owned());
        }
        assert!(tokio::time::Instant::now() < by, "it never came up");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn page_until(gate: u16, key: &str, what: &str, right: impl Fn(&serde_json::Value) -> bool) -> serde_json::Value {
    let by = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let state = page_says(gate, key, serde_json::json!({"do": "look"})).await;
        if right(&state) {
            return state;
        }
        assert!(tokio::time::Instant::now() < by, "{what}: {state}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn escher_opens_a_copy_of_its_own_and_changes_the_page_itself() {
    let d = Daemon::start(&["plain+"; 4]).await;
    let repo = site_repo(&d);
    let (c, _) = d.client().await;
    let Response::Foreman { session: Some(s), .. } = c.request(Request::Foreman { repo: String::new(), text: "open the shop".into(), session: None, fresh: false, attachments: vec![] }).await.unwrap() else { panic!() };
    until(&c, s, "its answer", |s| wants(s) == Some(AttentionReason::Finished)).await;
    let copy = copy_of(&d, &repo, "red");

    let (port, gate, key) = own_page(&c, s, &copy, "").await;
    let (again, ..) = own_page(&c, s, &copy, "").await;
    assert_eq!(again, port, "asked twice, it's the same app");
    std::fs::write(copy.join("index.html"), "<h1>Red shop</h1>\n").unwrap();
    let page = tokio::task::spawn_blocking(move || String::from_utf8(std::process::Command::new("curl").args(["-s", &format!("http://127.0.0.1:{port}/")]).output().unwrap().stdout).unwrap()).await.unwrap();
    assert!(page.contains("Red shop"), "it's the copy that runs: {page}");

    let said = serde_json::json!({"do": "say", "text": "make this red", "at": "/", "size": [1200, 800], "picked": [{"what": "heading “Shop”"}]});
    let state = page_says(gate, &key, said).await;
    assert!(state["error"].is_null() && state["asks"][0]["text"] == "make this red", "{state}");
    let state = page_until(gate, &key, "its answer", |s| s["asks"][0]["done"] == true && s["working"] == false).await;
    assert!(state["asks"][0]["files"] == 1 && state["over"] == false, "what changed is counted in the copy: {state}");
    let told = |what: &str| d.backend.written.lock().unwrap().iter().any(|l| l.contains(what));
    assert!(told("make this red") && told("heading “Shop”") && !told("test suites or builds and don't script"), "the chat shows what was said, not a manual");
    let Response::Tasks { tasks } = c.request(Request::TaskList).await.unwrap() else { panic!() };
    assert!(tasks.is_empty(), "nobody else was asked");

    let state = page_says(gate, &key, serde_json::json!({"do": "done"})).await;
    assert!(state["asks"][0]["text"] == "Done" && state["over"] == false, "{state}");
    page_until(gate, &key, "the end", |s| s["asks"][0]["done"] == true).await;
    assert!(told("They're done on the page. Finish it"));

    let theirs = create(&c, d.cfg.paths.home.to_str().unwrap(), Some("hello")).await;
    let no = c.request(opens(theirs.id, &copy, "")).await.unwrap_err().to_string();
    assert!(no.contains("only the main agent"), "{no}");
    let no = c.request(opens(s, &repo, "")).await.unwrap_err().to_string();
    assert!(no.contains("a copy of your own"), "never the shared one: {no}");
}

#[tokio::test]
async fn an_app_nobody_looks_at_stops_and_a_visit_starts_it_again() {
    let d = Daemon::start_with(&["plain+"; 2], |cfg| cfg.page_away = Duration::from_secs(5)).await;
    let repo = site_repo(&d);
    let (c, _) = d.client().await;
    let Response::Foreman { session: Some(s), .. } = c.request(Request::Foreman { repo: String::new(), text: "open the shop".into(), session: None, fresh: false, attachments: vec![] }).await.unwrap() else { panic!() };
    until(&c, s, "its answer", |s| wants(s) == Some(AttentionReason::Finished)).await;
    let copy = copy_of(&d, &repo, "look");
    let (port, gate, key) = own_page(&c, s, &copy, "").await;
    let up = async |want: bool| {
        let by = tokio::time::Instant::now() + Duration::from_secs(15);
        while tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_ok() != want {
            assert!(tokio::time::Instant::now() < by, "up should be {want}");
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    };
    up(false).await;
    let woken = async {
        loop {
            page_says(gate, &key, serde_json::json!({"do": "wake"})).await;
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    };
    tokio::select! { () = up(true) => {}, () = woken => {} }

    let no = loop {
        match c.request(opens(s, &copy, "echo no such module; exit 3")).await {
            Ok(Response::AppLink { .. }) => tokio::time::sleep(Duration::from_millis(50)).await,
            Ok(other) => panic!("{other:?}"),
            Err(e) => break e.to_string(),
        }
    };
    assert!(no.contains("ended with exit code 3"), "{no}");
    git(&repo, &["worktree", "remove", "--force", copy.to_str().unwrap()]);
    let no = c.request(opens(s, &copy, "")).await.unwrap_err().to_string();
    assert!(no.contains("there's no folder"), "{no}");
}

#[tokio::test]
async fn a_page_opened_and_left_as_it_was_leaves_nothing_behind_and_only_escher_hands_one_out() {
    use tessel_proto::task::TaskState;
    let d = Daemon::start(&["plain+"; 4]).await;
    let repo = site_repo(&d);
    let (c, _) = d.client().await;
    let first = landed_page(&d, &c, &repo).await;
    let (made, gate, key) = link_to_change(&c, &first.id).await;
    page_says(gate, &key, serde_json::json!({"do": "look"})).await;
    page_says(gate, &key, serde_json::json!({"do": "done"})).await;
    let gone = task_until(&c, &made, "dropped", |t| t.state.finished()).await;
    assert!(gone.state == TaskState::Dropped && gone.ask.is_none(), "{gone:?}");
    let no = c.request(Request::AppLink { task: Some(made.clone()), session: None, port: None, close: false, edits: true, routes: vec![], see: String::new(), place: None }).await.unwrap_err().to_string();
    assert!(no.contains("dropped"), "{no}");
    let (next, gate, key) = link_to_change(&c, &first.id).await;
    assert_ne!(next, made, "the page opens again from the work itself");
    page_says(gate, &key, serde_json::json!({"do": "say", "text": "show the other app instead", "at": "/", "size": [1200, 800], "picked": []})).await;
    let by = tokio::time::Instant::now() + Duration::from_secs(10);
    while page_says(gate, &key, serde_json::json!({"do": "look"})).await["asks"][0]["done"] != true {
        assert!(tokio::time::Instant::now() < by, "it never answered");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    page_says(gate, &key, serde_json::json!({"do": "done"})).await;
    let gone = task_until(&c, &next, "dropped", |t| t.state.finished()).await;
    assert!(gone.state == TaskState::Dropped && gone.proof_cost_usd == 0.0, "asked for something, but no file changed: there's nothing to check: {gone:?}");
}

#[tokio::test]
async fn finished_work_is_built_into_a_file_that_downloads_from_a_link() {
    use tessel_proto::task::{TaskState, builds};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let d = Daemon::start(&["plain+"; 5]).await;
    let repo = site_repo(&d);
    let (c, _) = d.client().await;
    let first = landed_page(&d, &c, &repo).await;
    let before = git(&repo, &["rev-parse", "main"]);
    let ask = |task: &str, fresh| Request::Download { task: task.to_owned(), fresh, note: "for my Mac".into() };
    let Response::Downloads { files, task: Some(made) } = c.request(ask(&first.id, false)).await.unwrap() else { panic!() };
    assert!(files.is_empty() && made != first.id);
    let t = task_until(&c, &made, "a workspace", |t| t.session.is_some()).await;
    assert!(t.title == "Download of Shop page" && builds(&t.spec) && t.spec.contains("They said: for my Mac"), "{t:?}");
    let Response::Downloads { task: Some(again), .. } = c.request(ask(&first.id, false)).await.unwrap() else { panic!() };
    assert_eq!(again, made, "asked twice, built once");
    let out = d.cfg.paths.home.join("files").join(format!("{}-agent", t.session.unwrap()));
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("shop-1.0-mac-arm64.zip"), "the app").unwrap();
    let done = task_until(&c, &made, "built", |t| t.state == TaskState::Landed).await;
    assert!(done.files.len() == 1 && done.pr.is_none() && done.summary.is_some(), "{done:?}");
    assert_eq!(git(&repo, &["rev-parse", "main"]), before, "nothing is merged");
    let Response::Downloads { files, task: None } = c.request(ask(&first.id, false)).await.unwrap() else { panic!() };
    let (at, path) = files[0].url.strip_prefix("http://localhost:").unwrap().split_once('/').unwrap();
    let mut tcp = tokio::net::TcpStream::connect(("127.0.0.1", at.parse::<u16>().unwrap())).await.unwrap();
    tcp.write_all(format!("GET /{path} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n").as_bytes()).await.unwrap();
    let mut got = String::new();
    tcp.read_to_string(&mut got).await.unwrap();
    assert!(got.starts_with("HTTP/1.1 200") && got.ends_with("the app"), "{got}");
    let Response::Downloads { task: Some(fresh), .. } = c.request(ask(&first.id, true)).await.unwrap() else { panic!() };
    assert_ne!(fresh, made, "asked for a fresh one, it's built again");
    let empty = task_until(&c, &fresh, "waiting", |t| t.state == TaskState::Review).await;
    assert!(empty.ask.is_some());
    assert!(c.request(ask(&fresh, false)).await.is_err(), "and says why there's nothing");
    let Response::Downloads { files, .. } = c.request(ask(&first.id, false)).await.unwrap() else { panic!() };
    assert_eq!(files.len(), 1, "the one before is still there");
}

async fn agents_in(d: &Daemon, c: &Client, t: &tessel_proto::task::Task) -> usize {
    let cwd = PathBuf::from(list(c).await.into_iter().find(|s| Some(s.id) == t.session).unwrap().cwd);
    d.backend.spawned.lock().unwrap().iter().filter(|o| o.cwd == cwd).count()
}

#[tokio::test]
async fn work_that_says_how_to_open_it_opens_there_without_an_agent() {
    use tessel_proto::task::TaskState;
    let d = Daemon::start(&["plain+"; 4]).await;
    let repo = task_repo(&d, "many", "[factory]\nmerge = \"auto\"\n\n[proof]\nverify = \"true\"\nlenses = [\"correctness\"]\n\n[scripts]\nsetup = \"sleep 1\"\n");
    let (c, _) = d.client().await;
    let land = ("final reviewer".to_owned(), "```json\n{\"decision\": \"land\", \"why\": \"Does what was asked.\"}\n```".to_owned());
    d.backend.reviews.lock().unwrap().extend([land.clone(), land]);
    let Response::Task { task } = c.request(new_task(&repo, "Library", vec![], Some("branch:library"))).await.unwrap() else { panic!() };
    let first = task_until(&c, &task.id, "a workspace", |t| t.session.is_some()).await;
    let shots = d.cfg.paths.home.join("shots").join(format!("{}-agent", first.session.unwrap()));
    std::fs::create_dir_all(&shots).unwrap();
    std::fs::write(shots.join("start"), "exec python3 -m http.server $TESSEL_PORT --bind 127.0.0.1\n/library.html\n").unwrap();
    commit_in(&c, first.session.unwrap(), "library.html").await;
    let done = task_until(&c, &task.id, "landed", |t| t.state == TaskState::Landed).await;
    assert_eq!(done.starts.as_ref().map(|s| s.at.as_str()), Some("/library.html"), "{done:?}");

    let ask = |id: &str| Request::AppLink { task: Some(id.to_owned()), session: None, port: None, close: false, edits: true, routes: vec![], see: String::new(), place: None };
    let (mut made, by) = (task.id.clone(), tokio::time::Instant::now() + Duration::from_secs(20));
    let url = loop {
        match c.request(ask(&made)).await.unwrap() {
            Response::AppLink { url: Some(url), running: true, .. } => break url,
            Response::AppLink { task, .. } => made = task.unwrap_or(made),
            other => panic!("{other:?}"),
        }
        assert!(tokio::time::Instant::now() < by, "its app never came up");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(url.contains("/library.html?tessel="), "it opens on what was built");
    let t = task_until(&c, &made, "open", |t| t.session.is_some()).await;
    assert!(!git(&repo, &["ls-tree", "--name-only", "main"]).contains("library.html"), "it isn't on main yet");
    let ws = PathBuf::from(list(&c).await.into_iter().find(|s| Some(s.id) == t.session).unwrap().cwd);
    assert!(ws.join("library.html").is_file() && t.land.as_deref() == Some("branch:library"), "the page is of the branch the work is on: {t:?}");
    assert_eq!(agents_in(&d, &c, &t).await, 0);
}

#[tokio::test]
async fn a_page_switches_to_another_of_the_apps_by_name_and_remembers_it() {
    let d = Daemon::start(&["plain+"; 4]).await;
    let repo = task_repo(&d, "two", "[factory]\nmerge = \"auto\"\n\n[proof]\nverify = \"true\"\nlenses = [\"correctness\"]\n\n[scripts]\nsetup = \"sleep 1\"\n\n[scripts.run.dev]\ncommand = \"exec python3 -m http.server $TESSEL_PORT --bind 127.0.0.1\"\n\n[scripts.run.docs]\ncommand = \"cd docs && exec python3 -m http.server $TESSEL_PORT --bind 127.0.0.1\"\n");
    std::fs::create_dir_all(repo.join("docs")).unwrap();
    std::fs::write(repo.join("docs/library.html"), "<h1>Library</h1>\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "feat: docs"]);
    let (c, _) = d.client().await;
    let first = landed_page(&d, &c, &repo).await;
    let up = async |task: &str, see: &str| {
        let (mut made, by) = (task.to_owned(), tokio::time::Instant::now() + Duration::from_secs(20));
        loop {
            let ask = Request::AppLink { task: Some(made.clone()), session: None, port: None, close: false, edits: true, routes: vec![], see: see.to_owned(), place: None };
            match c.request(ask).await.unwrap() {
                Response::AppLink { url: Some(_), running: true, apps, port, .. } => {
                    let mut tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    tcp.write_all(b"GET /library.html HTTP/1.0\r\n\r\n").await.unwrap();
                    let mut heard = String::new();
                    tcp.read_to_string(&mut heard).await.unwrap();
                    return (made, apps, heard.contains("<h1>Library</h1>"));
                }
                Response::AppLink { task, .. } => made = task.unwrap_or(made),
                other => panic!("{other:?}"),
            }
            assert!(tokio::time::Instant::now() < by, "its app never came up");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let (made, apps, library) = up(&first.id, "").await;
    assert!(apps == ["docs"] && !library, "the usual one, and it says what else there is: {apps:?}");
    let (same, apps, library) = up(&made, "the component library docs").await;
    assert!(same == made && apps == ["dev"] && library, "{apps:?}");
    let t = task_until(&c, &made, "there", |t| t.starts.is_some()).await;
    assert_eq!(agents_in(&d, &c, &t).await, 0, "no agent for that either");
    c.request(Request::TaskAct { id: made.clone(), act: tessel_proto::task::TaskAct::Drop { why: String::new() } }).await.unwrap();
    let (next, _, library) = up(&first.id, "").await;
    assert!(next != made && library, "next time it opens on what they chose");
}

#[tokio::test]
async fn an_app_that_wont_start_goes_to_an_agent_with_what_was_tried() {
    let d = Daemon::start(&["plain+"; 4]).await;
    let repo = task_repo(&d, "broken", "[factory]\nmerge = \"auto\"\n\n[proof]\nverify = \"true\"\nlenses = [\"correctness\"]\n\n[scripts.run.dev]\ncommand = \"echo no database; exit 3\"\n\n[scripts]\nsetup = \"sleep 1\"\n");
    let (c, _) = d.client().await;
    let first = landed_page(&d, &c, &repo).await;
    let ask = Request::AppLink { task: Some(first.id.clone()), session: None, port: None, close: false, edits: true, routes: vec![], see: String::new(), place: None };
    let Response::AppLink { url: None, task: Some(_), .. } = c.request(ask).await.unwrap() else { panic!() };
    let by = tokio::time::Instant::now() + Duration::from_secs(20);
    while !d.backend.written.lock().unwrap().iter().any(|l| l.contains("Tessel tried `echo no database; exit 3`")) {
        assert!(tokio::time::Instant::now() < by, "nobody looked into it");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_page_whose_agent_is_still_finding_how_to_start_it_is_waited_for() {
    let d = Daemon::start(&["plain+"; 4]).await;
    let repo = task_repo(&d, "bare", "[factory]\nmerge = \"auto\"\n\n[proof]\nverify = \"true\"\nlenses = [\"correctness\"]\n\n[scripts]\nsetup = \"sleep 1\"\n");
    let (c, _) = d.client().await;
    let first = landed_page(&d, &c, &repo).await;
    let ask = |id: &str| Request::AppLink { task: Some(id.to_owned()), session: None, port: None, close: false, edits: true, routes: vec![], see: String::new(), place: None };
    let Response::AppLink { url: None, task: Some(made), .. } = c.request(ask(&first.id)).await.unwrap() else { panic!() };
    let t = task_until(&c, &made, "a workspace", |t| t.session.is_some()).await;
    let Response::AppLink { url: None, task: Some(same), .. } = c.request(ask(&made)).await.unwrap() else { panic!() };
    assert_eq!(same, made, "it doesn't say how to start yet, and its agent is on it");
    let ws = PathBuf::from(list(&c).await.into_iter().find(|s| Some(s.id) == t.session).unwrap().cwd);
    std::fs::write(ws.join(".tessel/settings.toml"), "[scripts.run.dev]\ncommand = \"exec python3 -m http.server $TESSEL_PORT --bind 127.0.0.1\"\n").unwrap();
    link_to_change(&c, &made).await;
}

#[tokio::test]
async fn work_in_a_repository_with_no_remote_merges_here_or_stays_on_its_branch() {
    use tessel_proto::task::TaskState;
    for (merge, main_has_it) in [("auto", true), ("ask", false)] {
        let d = Daemon::start(&["plain+"; 2]).await;
        let (c, _) = d.client().await;
        c.request(Request::SetSettings { patch: serde_json::json!({"land": "pr", "auto_merge": main_has_it, "autonomy": "full"}) }).await.unwrap();
        let repo = task_repo(&d, "alone", &format!("[factory]\nmerge = \"{merge}\"\n\n[proof]\nverify = \"true\"\nlenses = [\"correctness\"]\n\n[scripts]\nsetup = \"sleep 1\"\n"));
        let done = landed_page(&d, &c, &repo).await;
        assert!(done.state == TaskState::Landed && done.pr.is_none() && done.landed.is_some(), "{done:?}");
        assert_eq!(git(&repo, &["ls-tree", "--name-only", "main"]).contains("shop.txt"), main_has_it, "{:?}", done.landed);
    }
}
