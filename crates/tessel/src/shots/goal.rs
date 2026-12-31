use super::{now, sid, spent, task};
use tessel_proto::Request;
use tessel_proto::proof::{How, Tried};
use tessel_proto::task::{Accept, Lesson, Task, TaskEvent, TaskEventKind as Kind, TaskLook, TaskState};
use tessel_proto::Response;

const MIN: u64 = 60_000;

pub const GOALS: [&str; 4] = ["busy", "done", "needs", "new"];

pub fn id(scene: &str) -> String {
    format!("goal-{scene}")
}

const LIST: [(&str, &str, &str); 8] = [
    ("sign-in", "Sign in with an existing kubeconfig", "the clusters it names are listed, with the current one picked"),
    ("follow", "Follow a pod's logs live", "new lines appear within a second and the view stays at the bottom"),
    ("search", "Search across every pod of a deployment", "matches from all of its pods come back in time order, in under two seconds"),
    ("export", "Export what's on screen, including an empty table", "a file opens in Numbers with the same rows and headers"),
    ("wrap", "Long lines wrap without losing their colors", "a 10,000 character line wraps, and its ANSI colors carry on"),
    ("offline", "Come back after the network drops", "the gap is marked and the stream picks up where it left off"),
    ("keys", "Every action has a keyboard shortcut", "the whole flow works without a mouse"),
    ("signed", "A signed app that opens on a clean Mac", "Gatekeeper opens it with no warning"),
];

struct Step {
    id: &'static str,
    title: &'static str,
    state: TaskState,
    items: &'static [&'static str],
    after: &'static [&'static str],
}

const fn step(id: &'static str, title: &'static str, state: TaskState, items: &'static [&'static str], after: &'static [&'static str]) -> Step {
    Step { id, title, state, items, after }
}

const BUSY: [Step; 11] = [
    step("gb01", "Project skeleton, checks and a window that opens", TaskState::Landed, &[], &[]),
    step("gb02", "Read kubeconfig and list its clusters", TaskState::Landed, &["sign-in"], &[]),
    step("gb03", "Stream one pod's logs into a list that keeps up", TaskState::Landed, &["follow"], &[]),
    step("gb04", "ANSI colors and wrapping for very long lines", TaskState::Landed, &["wrap"], &[]),
    step("gb05", "Search across every pod of a deployment", TaskState::Running, &["search"], &[]),
    step("gb06", "Export the rows on screen to CSV", TaskState::Running, &["export"], &[]),
    step("gb07", "Mark the gap when the network drops, then resume", TaskState::Proving, &["offline"], &[]),
    step("gb08", "Choose how far back a search looks", TaskState::Review, &[], &[]),
    step("gb09", "Keyboard shortcuts for every action", TaskState::Ready, &["keys"], &["gb05", "gb06"]),
    step("gb10", "Sign and notarize the app", TaskState::Ready, &["signed"], &["gb09"]),
    step("gb11", "A settings window for fonts", TaskState::Dropped, &[], &[]),
];

const DONE: [Step; 8] = [
    step("gd01", "Project skeleton, checks and a window that opens", TaskState::Landed, &[], &[]),
    step("gd02", "Read kubeconfig and list its clusters", TaskState::Landed, &["sign-in"], &[]),
    step("gd03", "Stream one pod's logs into a list that keeps up", TaskState::Landed, &["follow", "wrap", "offline"], &[]),
    step("gd04", "Search across every pod of a deployment", TaskState::Landed, &["search"], &[]),
    step("gd05", "Export the rows on screen to CSV", TaskState::Landed, &["export"], &[]),
    step("gd06", "Keyboard shortcuts for every action", TaskState::Landed, &["keys"], &[]),
    step("gd07", "Sign and notarize the app", TaskState::Landed, &["signed"], &[]),
    step("gd08", "Try the finished app", TaskState::Landed, &[], &[]),
];

fn tried(id: &str, ok: bool, how: How, said: &str) -> Tried {
    let title = LIST.iter().find(|l| l.0 == id).map_or(id, |l| l.1);
    Tried { id: id.into(), title: title.into(), ok, said: said.into(), plain: String::new(), ms: 40_000, cost_usd: 0.0, holdout: false, broken: false, how: Some(how) }
}

fn goal(scene: &str, title: &str, state: TaskState) -> Task {
    let mut g = task(&id(scene), title, state, Some(4), None, None, None, None);
    g.plan = true;
    (g.ask, g.summary, g.review) = (None, None, None);
    g.changes.clear();
    g.accept = LIST.iter().map(|(id, title, expect)| Accept { id: (*id).into(), title: (*title).into(), steps: String::new(), expect: (*expect).into(), ..Default::default() }).collect();
    g.spec = "A Mac app for reading Kubernetes logs, fast enough to leave open all day. It should open on the cluster I already use, follow a pod live, and search a whole deployment at once. I want to hand a colleague a file they can open in Numbers when something breaks.\n\nNo telemetry. It has to work with our self-hosted clusters, which sit behind a proxy and use exec credentials.".into();
    g.tokens = Some(spent(scene, 400_000));
    g
}

fn began(scene: &str) -> u64 {
    match scene {
        "busy" => 300,
        "done" => 900,
        "needs" => 4 * 24 * 60,
        _ => 1,
    }
}

fn moved(task: &str) -> Option<u64> {
    events(task).iter().rev().find(|e| e.from != Some(e.to)).map(|e| e.at_ms)
}

fn steps(scene: &str, from: &[Step]) -> Vec<Task> {
    from.iter()
        .enumerate()
        .map(|(i, s)| {
            let mut t = task(s.id, s.title, s.state, None, None, None, (s.state == TaskState::Landed).then_some("1a2b3c4"), None);
            t.parent = Some(id(scene));
            t.deps = s.after.iter().map(|d| (*d).to_owned()).collect();
            t.accept = LIST.iter().filter(|l| s.items.contains(&l.0)).map(|l| Accept { id: l.0.into(), title: l.1.into(), expect: l.2.into(), ..Default::default() }).collect();
            if s.state == TaskState::Landed {
                t.tried = s.items.iter().map(|i| tried(i, true, if *i == "wrap" { How::StandIn } else { How::Real }, if *i == "wrap" { "Only checked against a saved log file, not a pod that writes lines this long." } else { "Five new lines showed up within a second." })).collect();
            }
            t.tokens = matches!(s.state, TaskState::Landed | TaskState::Running | TaskState::Proving | TaskState::Review).then(|| spent(s.id, 900_000));
            t.worker = matches!(s.state, TaskState::Running | TaskState::Proving).then(|| format!("w-{}", s.id));
            t.live = live(s.id).filter(|_| matches!(s.state, TaskState::Running | TaskState::Proving));
            if s.id == "gb06" {
                t.about = Some("You'll be able to save the rows you see as a file that opens in a spreadsheet.".into());
                t.spec = "Add an export of the rows on screen.\n\n- Keep the columns in the order they're shown, and leave out the hidden ones.\n- Write the header even when there are no rows.\n- Quote cells that hold a comma, a quote or a new line.\n\nThe button sits beside search, and the file is named after the pod.".into();
                t.notes.push(tessel_proto::task::TaskNote { at_ms: now() - 95_000, by: "you".into(), text: "Name the file after the deployment, not the pod".into() });
            }
            t.created_ms = now() - (began(scene) - 10 - i as u64) * MIN;
            t
        })
        .collect()
}

pub fn family(scene: &str) -> Vec<Task> {
    let mut all = told(scene);
    for t in &mut all {
        if matches!(scene, "busy" | "done") {
            t.repo = "/Users/you/code/lantern".into();
        }
        if t.parent.is_none() {
            t.created_ms = now() - began(scene) * MIN;
        }
        t.updated_ms = moved(&t.id).unwrap_or(t.created_ms);
    }
    all
}

fn told(scene: &str) -> Vec<Task> {
    match scene {
        "busy" => {
            let mut g = goal(scene, "A Mac app for reading Kubernetes logs, with search that keeps up across a whole deployment", TaskState::Planned);
            g.due_ms = Some(now() + 3 * 24 * 60 * MIN);
            let mut all = steps(scene, &BUSY);
            if let Some(t) = all.iter_mut().find(|t| t.id == "gb08") {
                t.ask = Some("How far back should a search look by default? An hour is quick on every cluster I tried. A day takes up to 40 seconds on the largest one.".into());
            }
            all.insert(0, g);
            all
        }
        "done" => {
            let mut g = goal(scene, "A Mac app for reading Kubernetes logs, with search that keeps up across a whole deployment", TaskState::Landed);
            g.landed = Some("7 tasks".into());
            g.tried = LIST.iter().map(|l| match l.0 {
                "signed" => tried(l.0, true, How::StandIn, "Opened on a fresh user account of the same Mac: there was no second Mac to try."),
                "offline" => tried(l.0, true, How::Real, "Turned the network off for 90 seconds; the gap was marked and the stream carried on."),
                _ => tried(l.0, true, How::Real, "Did it by hand in the finished app against a live cluster, and it held up."),
            }).collect();
            let mut all = steps(scene, &DONE);
            if let Some(t) = all.last_mut() {
                t.walk = true;
                t.tried = g.tried.clone();
            }
            all.insert(0, g);
            all
        }
        "needs" => {
            let mut g = goal(scene, "Move billing webhooks to the queue without losing an event", TaskState::Review);
            g.due_ms = Some(now().saturating_sub(2 * 24 * 60 * MIN));
            g.ask = Some("Needed: a Stripe test key in .env, so the webhook tests can run against the real API.\n\nWhat I tried first:\n- A recorded stand-in server. It passes, but it can't show that retries keep their order.\n- The key in the deploy secrets. It's a live key, so I left it alone.".into());
            g.spec = "Billing webhooks time out when the database is slow, and Stripe gives up after three days. Put them on the queue first, answer Stripe at once, and handle each one in order.".into();
            g.accept.truncate(3);
            for (a, title) in g.accept.iter_mut().zip(["Every webhook is stored before it's answered", "A failed event is retried in order", "Nothing is charged twice"]) {
                a.title = title.into();
            }
            let mut all = steps(scene, &[step("gn01", "Store each webhook before answering it", TaskState::Landed, &["sign-in"], &[]), step("gn02", "Retry failed events in the order they came", TaskState::Ready, &["follow"], &["gn01"])]);
            all.insert(0, g);
            all
        }
        _ => {
            let mut g = goal(scene, "Show stock left on every product page", TaskState::Running);
            g.accept.clear();
            g.tokens = None;
            g.session = Some(sid(2));
            g.spec = "Shoppers should see how many are left before they add to the cart.".into();
            vec![g]
        }
    }
}

pub fn events(task: &str) -> Vec<TaskEvent> {
    if let Some(path) = std::env::var_os("TESSEL_SHOTS_EVENTS") {
        let all: Vec<TaskEvent> = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_else(|| panic!("{} isn't a list of events", path.display()));
        return all.into_iter().filter(|e| e.task_id == task).collect();
    }
    let all: &[(u64, &str, Kind, &str)] = match task.get(..2).filter(|p| *p != "go").unwrap_or(task) {
        "goal-busy" => &[(300, "", Kind::Created, "filed"), (299, "", Kind::Dispatched, "dispatched to its planner"), (290, "", Kind::Split, "split into 10 tasks: up to 4 at once, longest chain 3")],
        "gb" => &[
            (288, "gb01", Kind::Dispatched, "dispatched: making a 4-CPU worker from base"),
            (262, "gb01", Kind::Landed, "Merged into main (1a2b3c4)"),
            (260, "gb02", Kind::Dispatched, "dispatched"),
            (259, "gb03", Kind::Dispatched, "dispatched"),
            (231, "gb02", Kind::Landed, "Merged into main (1a2b3c4)"),
            (205, "gb03", Kind::Proof, "proved: failed, 1 blocking: The list drops lines above 4,000 a second in src/stream/buffer.rs"),
            (204, "gb03", Kind::SentBack, "failed, 1 blocking: sent back to fix (1 of 3)"),
            (170, "gb03", Kind::Landed, "Merged into main (1a2b3c4)"),
            (168, "gb04", Kind::Dispatched, "dispatched"),
            (150, "gb11", Kind::Dropped, "dropped by you"),
            (121, "gb04", Kind::Landed, "Merged into main (1a2b3c4)"),
            (118, "gb05", Kind::Dispatched, "dispatched"),
            (117, "gb06", Kind::Dispatched, "dispatched"),
            (96, "gb07", Kind::Dispatched, "dispatched"),
            (64, "gb05", Kind::Recovered, "started again in a fresh sandbox: its sandbox ran out of disk"),
            (41, "gb08", Kind::Dispatched, "dispatched"),
            (33, "gb06", Kind::SentBack, "sent back by the reviewer: the export breaks on empty rows, and its header row is missing when a filter hides every column"),
            (12, "gb08", Kind::Asked, "How far back should a search look by default? An hour is quick on every cluster I tried."),
            (6, "gb07", Kind::Proof, "in its sandbox: proving"),
        ],
        "goal-done" => &[(900, "", Kind::Created, "filed"), (899, "", Kind::Dispatched, "dispatched to its planner"), (890, "", Kind::Split, "split into 7 tasks: up to 4 at once, longest chain 3"), (74, "", Kind::Proof, "all its steps landed: someone tries the finished app now (gd08)"), (30, "", Kind::Landed, "7 of 8 things on its list work for real, and one was tried with a stand-in")],
        "gd" => &[
            (888, "gd01", Kind::Dispatched, "dispatched"),
            (840, "gd01", Kind::Landed, "Merged into main (1a2b3c4)"),
            (838, "gd02", Kind::Dispatched, "dispatched"),
            (837, "gd03", Kind::Dispatched, "dispatched"),
            (790, "gd02", Kind::Landed, "Merged into main (1a2b3c4)"),
            (610, "gd03", Kind::Landed, "Merged into main (1a2b3c4)"),
            (420, "gd04", Kind::Changed, "you asked for a change: show the pod's name beside each match"),
            (400, "gd04", Kind::Landed, "Merged into main (1a2b3c4)"),
            (300, "gd05", Kind::SentBack, "sent back by the reviewer: the export breaks on empty rows"),
            (240, "gd05", Kind::Landed, "Merged into main (1a2b3c4)"),
            (180, "gd06", Kind::Landed, "Merged into main (1a2b3c4)"),
            (76, "gd07", Kind::Landed, "Merged into main (1a2b3c4)"),
            (74, "gd08", Kind::Dispatched, "dispatched"),
            (31, "gd08", Kind::Landed, "in its sandbox: landed"),
        ],
        "goal-needs" => &[(5760, "", Kind::Created, "filed"), (5759, "", Kind::Dispatched, "dispatched to its planner"), (5750, "", Kind::Split, "split into 2 tasks: up to 1 at once, longest chain 2"), (9, "", Kind::Held, "Needed: a Stripe test key in .env, so the webhook tests can run against the real API.")],
        "gn" => &[(5748, "gn01", Kind::Dispatched, "dispatched"), (5630, "gn01", Kind::Landed, "Merged into main (1a2b3c4)")],
        "goal-new" => &[(1, "", Kind::Created, "filed"), (1, "", Kind::Dispatched, "dispatched to its planner")],
        _ => &[],
    };
    let base = task.bytes().fold(7i64, |h, b| h * 31 % 1_000_003 + i64::from(b)) * 100;
    all.iter()
        .enumerate()
        .filter(|(_, e)| e.1.is_empty() || e.1 == task)
        .map(|(i, (ago, _, kind, detail))| {
            let to = match kind {
                Kind::Landed => TaskState::Landed,
                Kind::Dropped => TaskState::Dropped,
                Kind::Proof => TaskState::Proving,
                Kind::Asked | Kind::Held => TaskState::Review,
                Kind::Split => TaskState::Planned,
                Kind::Created => TaskState::Ready,
                _ => TaskState::Running,
            };
            TaskEvent { id: base + i as i64, task_id: task.into(), seq: i as i64, at_ms: now() - ago * MIN, kind: *kind, from: Some(TaskState::Ready), to, detail: (*detail).into(), cost_usd: None, failure: None }
        })
        .collect()
}

fn lessons(goal: &str) -> Vec<Lesson> {
    let l = |ago: u64, task: &str, title: &str, dropped: bool, why: &str| Lesson { at_ms: now() - ago * MIN, task: task.into(), title: title.into(), dropped, why: why.into() };
    match goal {
        "goal-busy" => vec![l(150, "gb11", "A settings window for fonts", true, "use the system font, don't add a setting for it"), l(210, "gb03", "Stream one pod's logs into a list that keeps up", false, "never animate new lines in, it makes the list impossible to read when a pod is busy")],
        "goal-done" => vec![l(420, "gd04", "Search across every pod of a deployment", false, "show the pod's name beside each match")],
        _ => Vec::new(),
    }
}

fn frame() -> Option<String> {
    use base64::Engine as _;
    let mut img = image::RgbaImage::from_pixel(1440, 900, image::Rgba([250, 250, 252, 255]));
    let mut fill = |x: u32, y: u32, w: u32, h: u32, c: [u8; 3]| {
        for (px, py) in (x..(x + w).min(1440)).flat_map(|px| (y..(y + h).min(900)).map(move |py| (px, py))) {
            img.put_pixel(px, py, image::Rgba([c[0], c[1], c[2], 255]));
        }
    };
    fill(0, 0, 300, 900, [236, 237, 242]);
    fill(300, 0, 1140, 64, [244, 244, 248]);
    fill(330, 18, 460, 30, [255, 255, 255]);
    for i in 0..9 {
        fill(24, 90 + i * 48, 120 + (i * 37) % 110, 14, if i == 2 { [60, 110, 230] } else { [150, 152, 164] });
    }
    for i in 0..26 {
        fill(330, 90 + i * 31, 90, 12, [176, 178, 188]);
        fill(440, 90 + i * 31, 280 + (i * 149) % 620, 12, if i % 7 == 3 { [214, 96, 70] } else { [86, 90, 104] });
    }
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(base64::engine::general_purpose::STANDARD.encode(out.into_inner()))
}

fn last_steps() -> Vec<tessel_proto::task::LookStep> {
    [
        ("Bash", serde_json::json!({"command": "cargo test -q -p logs-export", "description": "Run the export tests"}), 0, false),
        ("Edit", serde_json::json!({"file_path": "/w/lantern/src/export.rs"}), 40, false),
        ("Read", serde_json::json!({"file_path": "/w/lantern/src/columns.rs"}), 70, false),
        ("Bash", serde_json::json!({"command": "cargo clippy", "description": "Check for warnings"}), 130, true),
        ("Grep", serde_json::json!({"pattern": "fn header_row"}), 170, false),
        ("Read", serde_json::json!({"file_path": "/w/lantern/tests/empty_rows.rs"}), 200, false),
        ("Read", serde_json::json!({"file_path": "/w/lantern/AGENTS.md"}), 260, false),
    ]
    .into_iter()
    .map(|(tool, input, ago, failed)| tessel_proto::task::LookStep { tool: tool.into(), input, running: ago == 0, failed, at_ms: now() - ago * 1000 })
    .collect()
}

fn changed() -> Vec<tessel_proto::task::FileStat> {
    [("src/export.rs", 84, 12), ("src/export/columns.rs", 31, 4), ("tests/empty_rows.rs", 46, 0), ("docs/export.md", 9, 2)].into_iter().map(|(path, added, removed)| tessel_proto::task::FileStat { path: path.into(), added, removed }).collect()
}

fn live(id: &str) -> Option<tessel_proto::task::Live> {
    use tessel_proto::task::{CheckState, Live, LiveCheck};
    let check = |command: &str, state: CheckState, ms: u64| LiveCheck { command: command.into(), rule: None, state, since_ms: Some(now() - ms), took_ms: Some(ms) };
    let (says, ago, checks) = match id {
        "gb05" => ("Results from forty pods arrive out of order, so I'm merging them by time before they're drawn. The slowest pod no longer holds the rest back.", 140_000, vec![check("pnpm test:e2e", CheckState::Running, 260_000)]),
        "gb06" => ("Fixing the last places where a hidden column drops its header, then updating the tests.", 70_000, vec![]),
        "gb07" => (
            "When the network drops, the list now marks the gap and picks up where it left off.",
            420_000,
            vec![check("cargo fmt --check", CheckState::Passed, 900), check("cargo clippy --workspace", CheckState::Passed, 41_000), check("cargo test -p search", CheckState::Passed, 63_000), check("pnpm test:e2e", CheckState::Running, 260_000), check("cargo test -p saved", CheckState::Running, 21_000), check("pnpm build", CheckState::Next, 0), check("cargo audit", CheckState::Next, 0)],
        ),
        _ => return None,
    };
    Some(Live { says: says.into(), at_ms: now() - ago, checks })
}

fn said() -> Vec<tessel_proto::task::Words> {
    [(70, "Fixing the last places where a hidden column drops its header, then updating the tests."), (150, "Empty exports keep their header row. Next is what a filter hides."), (240, "Reading how the table picks its columns before I change the export.")].into_iter().map(|(ago, text)| tessel_proto::task::Words { at_ms: now() - ago * 1000, text: text.into() }).collect()
}

fn look(id: &str, framed: bool) -> TaskLook {
    let tool = |tool: &str, input: serde_json::Value, output: &[&str], running: bool| TaskLook { id: id.into(), tool: Some(tool.into()), input, output: output.iter().map(|l| (*l).to_owned()).collect(), running, since_ms: Some(now() - 40_000), ..Default::default() };
    match id {
        "gb05" => TaskLook { steps: last_steps(), frame: framed.then(frame).flatten(), ..tool("Bash", serde_json::json!({"command": "cargo run"}), &[], true) },
        "gb06" => TaskLook { said: said(), steps: last_steps(), changed: changed(), ..tool("Bash", serde_json::json!({"description": "Run the export tests", "command": "cargo test -q -p logs-export --test empty_rows -- --nocapture"}), &["running 14 tests", "test header_only_when_no_rows ... ok", "test hidden_columns_keep_their_header ... ok", "test quotes_and_newlines ... FAILED", "assertion `left == right` failed: line 3"], false) },
        "gb07" => TaskLook { steps: last_steps(), ..tool("Edit", serde_json::json!({"file_path": "/w/lantern/src/saved.rs", "old_string": "    pub fn save(&self, name: &str) -> Result<()> {\n        let query = self.query.clone();\n        self.store.put(name, &query)\n    }", "new_string": "    pub fn save(&self, name: &str) -> Result<()> {\n        let name = name.trim();\n        anyhow::ensure!(!name.is_empty(), \"give it a name\");\n        let query = self.query.clone();\n        self.store.put(name, &query)\n    }"}), &[], false) },
        "goal-new" => tool("Read", serde_json::json!({"file_path": "/w/shop/src/product/stock.rs"}), &[], true),
        _ => TaskLook { id: id.into(), ..Default::default() },
    }
}

pub fn answer(req: &Request) -> Option<Response> {
    match req {
        Request::TaskEvents { task: Some(id), .. } => Some(Response::TaskEvents { events: events(id) }),
        Request::TaskLook { id, frame } => Some(Response::TaskLook { look: look(id, *frame) }),
        Request::Lessons { task } => Some(Response::Lessons { lessons: lessons(task) }),
        _ => None,
    }
}
