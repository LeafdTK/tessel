use crate::bridge::{Bridge, UiEvent};
use crate::shell::{Launch, Shell};
use crate::layout;
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{AppContext as _, VisualTestAppContext, WindowHandle, point, px, size};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tessel_proto::proof::{Finding, Proof, Reviewer, Severity, Tried, Verdict, Verified};
use tessel_proto::task::{Risk, Task, TaskNote, TaskState};
use tessel_proto::views::{Graded, Metrics};
use tessel_proto::*;
use tokio::sync::mpsc;

pub mod clicks;
pub(crate) mod demo;
mod connections;
mod spent;
pub(crate) mod goal;
pub(crate) mod teams;

thread_local! {
    static SCENE_AT: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

fn now() -> u64 {
    SCENE_AT.get().unwrap_or_else(crate::shell::now_ms)
}

pub(crate) fn sid(n: u128) -> SessionId {
    SessionId(uuid::Uuid::from_u128(n))
}

fn chat(n: u128, goal: &str, state: RunState, cost: f64, proof: Option<Proof>) -> SessionSummary {
    SessionSummary {
        id: sid(n),
        goal: goal.into(),
        cwd: format!("/Users/you/code/shop-{n}"),
        worktree: Some(WorktreeInfo { repo: "/Users/you/code/shop".into(), branch: branch(n) }),
        parent: None,
        activity: (state == RunState::Working).then(|| "running cargo test".into()),
        activity_since_ms: Some(now() - 40_000),
        attention: (state == RunState::Idle).then(|| Attention { reason: AttentionReason::Finished, since_ms: now() - 60_000, seq: 1, note: None }),
        run_state: state,
        warm: true,
        background_tasks: 0,
        model: Some("sonnet".into()),
        permission_mode: None,
        effort: None,
        fast: false,
        context_used: Some(42_000),
        context_window: Some(200_000),
        tasks: vec![],
        mcp: vec![],
        linked_dirs: vec![],
        visual: false,
        cost_usd: cost,
        trace: vec![],
        asking: None,
        run: None,
        origin: None,
        queued: Vec::new(), snoozed_until: None, archived_ms: None, pr: None, waiting: None, carry_on_off: false,
        proof,
        last_seq: 6,
        created_ms: now() - n as u64 * 600_000,
        updated_ms: now() - n as u64 * 60_000,
    }
}

fn proof(shot: Option<&Path>) -> Proof {
    let finding = |lens: &str, file: &str, line: Option<u32>, severity: Severity, rule: Option<&str>, title: &str, why: &str| Finding {
        lens: lens.into(),
        rule: rule.map(str::to_owned),
        file: Some(file.into()),
        line,
        severity,
        title: title.into(),
        why: why.into(),
        confirmed: Some(true),
    };
    Proof {
        started_ms: now() - 150_000,
        finished_ms: Some(now() - 12_000),
        head: "4f2c9e1".into(),
        verdict: Verdict::Concerns,
        verify: vec![
            Verified { command: "cargo test -q".into(), ok: true, output: String::new(), ms: 41_000, rule: None },
            Verified { command: "cargo clippy -q -- -D warnings".into(), ok: true, output: String::new(), ms: 22_000, rule: None },
            Verified { command: "pnpm --filter web test:motion".into(), ok: true, output: format!("{}nothing in this change reaches it", tessel_proto::proof::NOT_REACHED), ms: 0, rule: None },
        ],
        tried: vec![
            Tried { id: "checkout".into(), title: "Checking out with a coupon".into(), ok: true, said: String::new(), plain: String::new(), ms: 61_000, cost_usd: 0.03, holdout: false, broken: false, how: None },
            Tried { id: "refund".into(), title: "Refunding half an order".into(), ok: true, said: String::new(), plain: String::new(), ms: 48_000, cost_usd: 0.02, holdout: true, broken: false, how: None },
        ],
        findings: vec![
            finding("look", "cart.png", None, Severity::Warn, Some("roomy-controls"), "The Apply button touches the coupon field", "Bottom right of the cart: no gap between the field and the button."),
            finding("correctness", "src/cart/coupon.rs", Some(12), Severity::Warn, None, "An expired coupon still applies until midnight UTC", "expires_at is compared to the local date, not the instant."),
            finding("scope", "src/cart/view.rs", Some(12), Severity::Note, None, "Renames a helper the change doesn't need", "cart_total became total_for."),
        ],
        reviewers: vec![
            Reviewer { lens: "look".into(), error: None, cost_usd: 0.02, ms: 19_000 },
            Reviewer { lens: "correctness · scope".into(), error: None, cost_usd: 0.01, ms: 33_000 },
        ],
        rules: vec!["roomy-controls".into(), "commit-style".into()],
        files: 4,
        cost_usd: 0.08,
        shots: shot.map(|p| vec![p.to_string_lossy().into_owned()]).unwrap_or_default(),
        ..Default::default()
    }
}

fn task(id: &str, title: &str, state: TaskState, session: Option<u128>, note: Option<&str>, risk: Option<Risk>, landed: Option<&str>, pr: Option<&str>) -> Task {
    Task { about: None, tweaks: None, starts: None,
        id: id.into(),
        title: title.into(),
        spec: String::new(),
        repo: "/Users/you/code/shop".into(),
        state,
        deps: vec![],
        parent: None,
        session: session.map(sid),
        notes: note.map(|n| vec![TaskNote { at_ms: now() - 30_000, by: "tessel".into(), text: n.into() }]).unwrap_or_default(),
        plan: false,
        attempts: 0, troubles: vec![],
        proof_cost_usd: 0.03,
        budget_usd: None,
        risk,
        landed: landed.map(str::to_owned),
        pr: pr.map(str::to_owned),
        issue: [("t7a8b", 61), ("t9c0d", 57)].iter().find(|(t, _)| *t == id).map(|(_, n)| format!("https://github.com/you/shop/issues/{n}")),
        attachments: vec![],
        land: None,
        ask: (state == TaskState::Review).then(|| "It changes how coupons stack with sales, which the task didn't say. Should a coupon apply on top of a sale price?".to_owned()),
        summary: did(id).0.map(str::to_owned),
        changes: did(id).1.iter().map(|path| changed(path)).collect(),
        review: did(id).2.map(str::to_owned),
        cleared: false,
        shots: vec![],
        files: Vec::new(),
        options: vec![],
        building: None,
        source: None,
        filed_by: None,
        link: None,
        failure: None,
        tokens: (!matches!(state, TaskState::Draft | TaskState::Ready)).then(|| spent(id, if state == TaskState::Running && session.is_none() { 4_000 } else { 900_000 })),
        week_share: None,
        also: Vec::new(),
            outcome: None, snoozed: None, branch: None, resume: None, early: None, live: None, stands: None, accept: Vec::new(), walk: false, tried: Vec::new(), found: Vec::new(), due_ms: None, onto: None, finish: None, worker: None,
        created_ms: now() - 3_600_000,
        updated_ms: now() - 60_000,
    }
}

pub(crate) fn spent(id: &str, most: u64) -> tessel_proto::task::TokenUse {
    let n = id.bytes().fold(17u64, |h, b| (h * 131 + u64::from(b)) % 1_000_003);
    let all = most / 5 + n * 7_919 % (most * 4 / 5);
    tessel_proto::task::TokenUse { input: all * 3 / 4, output: all / 4, ..Default::default() }
}

fn did(id: &str) -> (Option<&'static str>, &'static [&'static str], Option<&'static str>) {
    match id.get(..5).unwrap_or(id) {
        "t1a2b" => (Some("Added a coupon field to the cart. Codes are checked on the server; percent and fixed discounts apply before tax, and expired codes are refused with a message under the field."), &["src/cart/coupon.rs", "src/cart/view.rs", "tests/coupon.rs"], None),
        "t3c4d" => (None, &["src/product/stock.rs"], None),
        "t5e6f" => (Some("A webhook that fails is sent again after 30 seconds, then twice as long each time, up to 5 minutes. It gives up after a day and says so in the log."), &["src/hooks/retry.rs"], None),
        "tab12" => (Some("Added a sitemap at /sitemap.xml. It lists every public page and product with the day it last changed, and robots.txt points to it."), &["src/sitemap.rs"], Some("Every public page is in it. Drafts, the cart and account pages are left out.")),
        "tc8a5" => (Some("Followed the header from the proxy to the gateway. Production runs the same build that passes here, so only the reporter's own domain can show what's different."), &[], None),
        "gb05" => (None, &["src/search/pods.rs"], None),
        "gb06" => (None, &["src/export/csv.rs"], None),
        "ts03" => (Some("Fixed 14 links in the docs that led nowhere."), &[], Some("Every link in the docs opens.")),
        "ts04" => (Some("Wrote the release notes for 2.4 from its 31 merged pull requests."), &[], Some("Each note names what changed for the reader.")),
        _ => (None, &[], None),
    }
}

fn real_tasks() -> Option<Vec<Task>> {
    let path = std::env::var_os("TESSEL_SHOTS_TASKS")?;
    let text = std::fs::read(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
    Some(serde_json::from_slice(&text).unwrap_or_else(|e| panic!("{} isn't a list of tasks: {e}", path.display())))
}

fn designs(adding: bool) -> Response {
    let text = std::env::var_os("TESSEL_SHOTS_DESIGNS").map_or_else(|| include_str!("shots/designs.json").to_owned(), |path| std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display())));
    let mut all: serde_json::Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("those designs can't be read: {e}"));
    if adding {
        all["used"] = serde_json::json!([]);
    }
    let read = |v: serde_json::Value| serde_json::from_value(v).unwrap_or_default();
    Response::Designs { designs: serde_json::from_value(all["designs"].take()).unwrap_or_default(), default: read(all["default"].take()), used: serde_json::from_value(all["used"].take()).unwrap_or_default(), added: None }
}

pub(crate) fn tasks(swatches: bool) -> Vec<Task> {
    let mut coupons = task("t1a2b", "Coupons at checkout", TaskState::Review, Some(1), Some("passed its checks, with concerns"), Some(Risk::Medium), None, None);
    coupons.ask = Some("Should a coupon apply on top of a sale price?".into());
    coupons.spec = "A code field in the cart, percent or fixed amount, with an expiry. Expired codes say so under the field, and the total updates without a reload.".into();
    let told = |mins: u64, by: &str, text: &str| TaskNote { at_ms: now() - mins * 60_000, by: by.into(), text: text.into() };
    coupons.notes.splice(0..0, [told(52, "decided", "Codes aren't case sensitive: the spec didn't say, and people type them from paper."), told(34, "tessel", "failed, 1 blocking: sent back to fix (1 of 3): Two coupons can be added to one order"), told(12, "you", "Keep the field open after an error.")]);
    if swatches && let Ok(dir) = std::env::var("TESSEL_DEMO_SHOTS") {
        let at = |n: u32| vec![std::path::Path::new(&dir).join(format!("option-{n}.png")).to_string_lossy().into_owned()];
        coupons.options = vec![
            tessel_proto::task::TaskOption { label: "Stack with the sale".into(), what: "Coupons come off the sale price".into(), sha: Some("a1".into()), shots: at(1) },
            tessel_proto::task::TaskOption { label: "Sale price only".into(), what: "Coupons don't apply to sale items".into(), sha: Some("a2".into()), shots: at(2) },
        ];
    }
    let mut all = vec![
        coupons,
        task("t3c4d", "Show stock left on the product page", TaskState::Running, Some(2), None, None, None, None),
        {
            let mut t = task("t5e6f", "Retry failed webhooks with backoff", TaskState::Checking, Some(3), Some("Opened a pull request into main. Waiting for its checks."), Some(Risk::Low), None, Some("https://github.com/you/shop/pull/47"));
            t.notes.push(TaskNote { at_ms: now() - 40 * 60_000, by: "decided".into(), text: "Retries back off from 30s, doubling, capped at `5m`, for a day: the spec didn't say, and the provider keeps an event for 24 hours.".into() });
            t
        },
        task("t7a8b", "Fix the cart badge count after removing an item", TaskState::Ready, None, None, None, None, None),
        {
            let mut t = task("t9c0d", "Fix how it looks: the search field clips its placeholder", TaskState::Draft, None, None, None, None, None);
            t.spec = "At 1100 wide the placeholder ends mid-word. Give the field room, or shorten the words, and check it at both sizes.".into();
            t.summary = None;
            t
        },
        task("tab12", "Add a sitemap", TaskState::Landed, Some(4), Some("Merged into main."), Some(Risk::Low), Some("8d1f0a2"), None),
        blocked(),
        filed(),
        failing(),
        limited(),
    ];
    if let Some(dir) = std::env::var_os("TESSEL_DEMO_PICTURES") {
        let mut found: Vec<String> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|f| f.path().to_string_lossy().into_owned()).filter(|f| f.ends_with(".png")).collect();
        found.sort();
        all.iter_mut().filter(|t| matches!(t.id.as_str(), "t1a2b" | "t3c4d" | "tab12")).for_each(|t| t.shots = found.clone());
    }
    for t in all.iter_mut().filter(|t| t.state == TaskState::Review) {
        t.notes.extend(t.ask.clone().map(|text| TaskNote { at_ms: now() - 25_000, by: "tessel".into(), text }));
    }
    all
}

fn limited() -> Task {
    let mut t = task("tl1m1", "Add order history to the account page", TaskState::Running, None, None, None, None, None);
    t.tokens = Some(spent("tl1m1", 900_000));
    t.notes.push(TaskNote { at_ms: now() - 5 * 60_000, by: "tessel".into(), text: "Waiting for the usage limit to reset: it picks up again in 2 h 14 min".into() });
    t
}

fn many() -> Vec<Task> {
    let base = tasks(false);
    let mut out = Vec::new();
    for n in 0..40 {
        for t in &base {
            let mut t = t.clone();
            t.id = format!("{}{n:02}", t.id);
            t.updated_ms = t.updated_ms.saturating_sub(n as u64 * 600_000);
            t.ask = t.ask.map(|a| a.replace("an Orchard", ["an Orchard", "a Vercel", "a Fly", "a Render"][n % 4]));
            for note in &mut t.notes {
                note.at_ms = note.at_ms.saturating_sub(n as u64 * 600_000);
                note.text = note.text.replace("from 30s", &format!("from {}s", 30 + n * 5)).replace("an Orchard", ["an Orchard", "a Vercel", "a Fly", "a Render"][n % 4]);
            }
            out.push(t);
        }
    }
    out.push(task("tplan1", "Build the New Year countdown page", TaskState::Planned, None, None, None, None, None));
    for (i, (title, state)) in [("Set up checks and write the goal spec", TaskState::Landed), ("Pure countdown logic", TaskState::Landed), ("Page markup", TaskState::Running), ("Base styling", TaskState::Ready), ("Live ticking and the New Year switch", TaskState::Ready), ("Check the page against the spec", TaskState::Ready)].into_iter().enumerate() {
        let mut c = task(&format!("tstep{i}"), title, state, None, None, None, if state == TaskState::Landed { Some("1a2b3c4") } else { None }, None);
        c.parent = Some("tplan1".into());
        out.push(c);
    }
    out
}

fn teams() -> Vec<Task> {
    let mut all = tasks(false);
    let moved = |repo: &str, list: Vec<Task>| {
        list.into_iter().map(|mut t| {
            t.repo = format!("/Users/you/code/{repo}");
            t
        }).collect::<Vec<_>>()
    };
    all.extend(moved("lantern", goal::family("busy")));
    let site = [
        ("ts01", "Move the blog to the new page layout", TaskState::Running),
        ("ts02", "Compress the hero images", TaskState::Proving),
        ("ts03", "Fix the broken links in the docs", TaskState::Landed),
        ("ts04", "Write the release notes for 2.4", TaskState::Landed),
    ];
    all.extend(moved("site", site.into_iter().map(|(id, title, state)| task(id, title, state, None, None, None, None, None)).collect()));
    all
}

fn failing() -> Task {
    let mut t = task("td4e7", "Test bypass headers through handleProxyRequest and /auth/protect/check", TaskState::Review, Some(9), None, None, None, None);
    t.summary = Some("Added a test for each way in: a proxied request, an upgrade and the check route. Each one fails when its header stripping is turned off.".into());
    t.changes = vec![tessel_proto::task::FileStat { path: "apps/server/test/engine-guard.test.ts".into(), added: 212, removed: 0 }];
    t.failure = Some(tessel_proto::task::FailureClass::VerifyFailed);
    t.ask = Some("It still fails its checks after 2 tries: `the new tests fail without the change (apps/server/test/engine-guard.test.ts)` fails. The tests are done and committed as accce0011, the only commit on d8c097b2b, with a clean tree. All 132 cases pass. Each sabotage fails 18 of them: header stripping off in `proxyToUpstream`, header stripping off in `handleUpgrade`, and no bypass headers passed in `ProtectionController.check`. The one failing check requires the new tests to fail on the base commit, which can't hold for a test-only task.".into());
    t
}

fn filed() -> Task {
    let mut t = task("tf1d2", "Release msw-data when a resize finishes", TaskState::Running, None, None, None, None, None);
    t.source = Some(INFRA.into());
    t.filed_by = Some(sid(6));
    t
}

fn blocked() -> Task {
    let mut t = task("tc8a5", "Find why X-Access-Token bypass fails in production", TaskState::Review, Some(5), Some("checked: access is blocked by hand in the dashboard"), None, None, None);
    let why = "Local checks pass and production runs the fix, but I can't reach anything that would test the reporter's case.\n\nWhat I couldn't do:\n- No Orchard credentials, so I can't create a protected test domain.\n- kubectl only points at 127.0.0.1:6443, which refuses connections.\n- On Cilium, basic mode is enforced by an Envoy filter that has no header bypass.\n\nNeeded: an Orchard API token or a kubeconfig for the cluster, and the reporter's domain.";
    t.ask = Some(why.into());
    t.outcome = Some(tessel_proto::task::Outcome { kind: "blocked".into(), why: why.into(), confirmed: true });
    t
}

fn shown_tasks(name: &str) -> Vec<Task> {
    if let Some(real) = real_tasks() {
        real
    } else if name == "chat-pr-ready" {
        tasks(false).into_iter().filter(|t| t.session != Some(sid(1))).collect()
    } else if name.ends_with("-empty") && !name.starts_with("settings") {
        Vec::new()
    } else if let Some(scene) = goal_scene(name) {
        tasks(false).into_iter().chain(goal::family(scene)).collect()
    } else if matches!(name, "board-map" | "board-team" | "board-zoom") || teams::scene(name) {
        teams()
    } else if name.starts_with("board-many") {
        many()
    } else if name.ends_with("-disk") {
        tasks(false).into_iter().map(|t| if t.id == "tf1d2" { Task { state: TaskState::Ready, tokens: None, ..t } } else { t }).collect()
    } else if name == "board-decided" {
        tasks(false).into_iter().filter(|t| t.state != TaskState::Review).collect()
    } else {
        tasks(name == "board-swatches")
    }
}

fn metrics_for(name: &str, tasks: &[Task]) -> Metrics {
    let mut m = Metrics { tokens_today: today(tasks), ..metrics() };
    if name.ends_with("-disk") {
        m.machine = m.machine.map(|x| tessel_proto::views::Machine { disk_free: 400_000_000, ..x });
    }
    m
}

fn today(tasks: &[Task]) -> tessel_proto::TurnUsage {
    let used = || tasks.iter().filter(|t| t.updated_ms + 12 * 3_600_000 > now()).filter_map(|t| t.tokens.as_ref());
    tessel_proto::TurnUsage { input: used().map(|u| u.input).sum(), output: used().map(|u| u.output).sum(), ..Default::default() }
}

fn metrics() -> Metrics {
    let g = |lens: &str, found: u32, refuted: u32, fixed: u32, ignored: u32| Graded { lens: lens.into(), found, refuted, fixed, ignored };
    Metrics {
        landed: 14,
        review: 1,
        working: 2,
        ready: 1,
        dropped: 1,
        cost_per_landed: 0.41,
        tokens_today: today(&tasks(false)),
        week_today: Some(0.06),
        machine: Some(tessel_proto::views::Machine { cpus: 10, load: 3.2, disk_free: 41_000_000_000, disk_total: 494_000_000_000, agents: 2 }),
        waste: 0.22,
        escaped: 0,
        lenses: vec![g("correctness", 23, 4, 15, 2), g("scope", 17, 6, 8, 3), g("look", 9, 1, 7, 1), g("edge-cases", 8, 2, 5, 0), g("security", 3, 1, 2, 0)],
        spend: (0..6u64).map(|d| (now() - d * 86_400_000 - 3_600_000, [1.49, 2.1, 0.8, 3.4, 0.0, 1.2][d as usize])).collect(),
    }
}

pub(crate) fn sessions(shot: Option<&Path>) -> Vec<SessionSummary> {
    vec![
        chat(1, "Coupons at checkout", RunState::Idle, 0.62, Some(proof(shot))),
        SessionSummary {
            mcp: [("linear", "connected"), ("docs", "failed")].map(|(name, status)| tessel_proto::McpServer { name: name.into(), status: status.into(), scope: None }).to_vec(),
            ..chat(2, "Show stock left on the product page", RunState::Working, 0.31, None)
        },
        chat(3, "Retry failed webhooks with backoff", RunState::Idle, 0.44, None),
        chat(4, "Add a sitemap", RunState::Idle, 0.12, None),
        slack_answer(),
        blocked_chat(),
    ]
}

fn failing_chat() -> SessionSummary {
    let ran = |command: &str, ok: bool, output: &str| Verified { command: command.into(), ok, output: output.into(), ms: 38_000, rule: None };
    let checks = Proof {
        verdict: Verdict::Failed,
        verify: vec![
            ran("bun run typecheck", true, ""),
            ran("bun run lint", true, ""),
            ran("the new tests fail without the change (apps/server/test/engine-guard.test.ts)", false, "they pass on the commit this started from too, so they don't test this change: make them fail without the fix, pass with it"),
            ran("bun test apps/server", true, ""),
        ],
        tried: Vec::new(),
        findings: Vec::new(),
        ..proof(None)
    };
    chat(9, "Test bypass headers through handleProxyRequest and /auth/protect/check", RunState::Idle, 0.74, Some(checks))
}

fn with_archived(scene: &str, mut all: Vec<SessionSummary>) -> Vec<SessionSummary> {
    if scene == "board-task-failing" {
        all.push(failing_chat());
    }
    if !scene.starts_with("archived") {
        return all;
    }
    let put_by = |mut s: SessionSummary, ago: u64| {
        s.attention = None;
        s.warm = false;
        s.archived_ms = Some(now() - ago);
        s
    };
    if scene == "archived-chat" {
        let first = all.remove(0);
        all.push(put_by(first, 7_200_000));
    }
    all.push(put_by(chat(21, "Work out why the nightly export of every order since 2019 times out before it reaches the second page", RunState::Idle, 1.84, None), 3 * 86_400_000));
    all.push(put_by(chat(22, "Dark mode for the receipt email", RunState::Idle, 0.27, None), 40_000));
    all.push(put_by(chat(23, "Coupons that stack: what other shops do, and what it would take here", RunState::Idle, 0.93, None), 26 * 3_600_000));
    all
}

fn blocked_chat() -> SessionSummary {
    let mut s = chat(7, "Move billing webhooks to the queue", RunState::Idle, 0.18, None);
    s.attention = Some(Attention { reason: AttentionReason::Blocked, since_ms: now() - 8 * 60_000, seq: 1, note: Some("Blocked: the webhook tests need a Stripe test key in `.env`, and there isn't one.".into()) });
    s
}

const CHANGED_KEYS: &[(&str, &str)] = &[
    ("keys.set", r#"{"command": "session.new", "keys": "shift-cmd-n"}"#),
    ("keys.set", r#"{"command": "session.archive", "keys": "cmd-n"}"#),
    ("keys.set", r#"{"command": "app.workspace", "keys": "ctrl-alt-shift-cmd-w"}"#),
    ("keys.set", r#"{"command": "session.fork:workspace", "keys": "shift-cmd-b"}"#),
    ("app.settings", r#"{"section": "shortcuts"}"#),
];
const PALETTE_KEYS: &[(&str, &str)] = &[("keys.set", r#"{"command": "session.new", "keys": "shift-cmd-n"}"#), ("keys.set", r#"{"command": "browser.open", "keys": "shift-cmd-b"}"#), ("app.palette", "{}")];
const INFRA: &str = "https://hackclub.slack.com/archives/C0INFRA/p1765500000";

fn slack_answer() -> SessionSummary {
    let mut s = chat(6, "Debug: PVC alert on msw", RunState::Working, 0.21, None);
    s.origin = Some(tessel_proto::Origin { kind: "slack".into(), label: "#infra".into(), link: Some(INFRA.into()), thread: true });
    s.activity = Some("wants to: running kubectl rollout restart deploy/msw-api -n msw".into());
    s.asking = Some(tessel_proto::RequestId("r1".into()));
    s
}

fn work_snapshot(n: u128, steps: &[(&str, &str)]) -> UiEvent {
    let item = |k: u64, body: ItemBody| Item { id: ItemId::from(format!("w{n}-{k}").as_str()), parent: None, seq: k, order: k, created_ms: now() - 100_000 + k * 1000, body };
    let mut items = vec![item(0, ItemBody::User { text: "Do the task".into(), attachments: vec![] }), item(1, ItemBody::Text { text: "I'll find where stock is computed, then show what's left on the product page.".into(), streaming: false })];
    for (k, (tool, arg)) in steps.iter().enumerate() {
        let input = match *tool {
            "Bash" => serde_json::json!({"command": arg}),
            "Grep" => serde_json::json!({"pattern": arg}),
            _ => serde_json::json!({"file_path": arg}),
        };
        let last = k + 1 == steps.len();
        items.push(item(k as u64 + 2, ItemBody::Tool { tool: (*tool).into(), input, status: if last { tessel_proto::item::ToolStatus::Running } else { tessel_proto::item::ToolStatus::Ok }, output: None, started_ms: None, finished_ms: None }));
    }
    let mut summary = sessions(None).into_iter().find(|s| s.id == sid(n)).expect("a demo session");
    summary.run_state = RunState::Working;
    UiEvent::Snapshot(Box::new(SessionSnapshot { summary, items, has_more: false, pending: vec![] }))
}

fn question_snapshot() -> UiEvent {
    let item = |k: u64, body: ItemBody| Item { id: ItemId::from(format!("f{k}").as_str()), parent: None, seq: k, order: k, created_ms: now() - 90_000 + k * 1000, body };
    let read = |path: &str| ItemBody::Tool { tool: "Read".into(), input: serde_json::json!({"file_path": path}), status: tessel_proto::item::ToolStatus::Ok, output: None, started_ms: None, finished_ms: None };
    let node = serde_json::json!({"k": "form", "id": "form", "p": {"title": "orchard ui library", "note": "orchard is svelte 5 + tailwind 4, and packages/graft-ui already mirrors some frontend components for grafts.", "submit": "go", "fields": [
        {"id": "framework", "label": "what should the library ship for other projects?", "type": "select", "options": ["svelte components + framework-free css tokens (recommended)", "svelte + react components", "just tokens/css + a design guide, no components"]},
        {"id": "graft", "label": "what happens to graft-ui?", "type": "select", "options": ["new package, graft-ui becomes a thin re-export of it (recommended)", "grow graft-ui into the library", "leave graft-ui alone"]},
        {"id": "migrate", "label": "migrate orchard's screens onto it in this branch too?", "type": "select", "options": ["yes, the whole frontend (recommended)", "only the worst offenders", "no, just the library for now"]}
    ]}});
    let items = vec![
        item(1, ItemBody::User { text: "Hey so we have orchard, plz put all of this in a branch btw. The problem i have rn is that the ui looks like it was made by 4 different teams, so i want a ui library we build orchard from.".into(), attachments: vec![] }),
        item(2, read("/w/orchard/AGENTS.md")),
        item(3, read("/w/orchard/apps/frontend/package.json")),
        item(4, ItemBody::Surface { surface: "ask-1".into(), node, region: "inline".into() }),
    ];
    let mut summary = sessions(None).into_iter().find(|s| s.id == sid(4)).expect("a demo session");
    summary.goal = "UI component library from Orchard".into();
    summary.run_state = RunState::NeedsInput;
    summary.activity = Some("asked you a question".into());
    UiEvent::Snapshot(Box::new(SessionSnapshot { summary, items, has_more: false, pending: vec![] }))
}

fn talk_snapshot() -> UiEvent {
    let item = |k: u64, body: ItemBody| Item { id: ItemId::from(format!("f{k}").as_str()), parent: None, seq: k, order: k, created_ms: now() - 90_000 + k * 1000, body };
    let tool = |name: &str, input: serde_json::Value| ItemBody::Tool { tool: name.into(), input, status: tessel_proto::item::ToolStatus::Ok, output: None, started_ms: None, finished_ms: None };
    let items = vec![
        item(1, ItemBody::User { text: "What's stuck right now, and why?".into(), attachments: vec![] }),
        item(2, tool("Bash", serde_json::json!({"command": "tesselctl task ls --json"}))),
        item(3, ItemBody::Text { text: "Five things wait on you, the longest first:\n\n- **Move billing webhooks to the queue** needs a Stripe test key in `.env`.\n- **Coupons at checkout** asks if a coupon should apply on top of a sale price.\n- **Find why X-Access-Token bypass fails in production** needs an Orchard API token or a kubeconfig, and the reporter's domain.\n- **Test bypass headers** still fails its checks after 2 tries.\n- **Debug: PVC alert on msw** wants to restart `deploy/msw-api`.\n\nThe webhook retries aren't stuck: they wait for the checks of pull request #47.".into(), streaming: false }),
        item(4, ItemBody::User { text: "The product page should say how many are left, and failed webhooks should retry by themselves. Look at how the other pages do it first.\n\nThe project selected on screen: shop (/Users/you/code/shop)".into(), attachments: vec!["stock-badge.png".into()] }),
        item(5, tool("Read", serde_json::json!({"file_path": "/Users/you/code/shop/src/product/view.rs"}))),
        item(6, tool("Grep", serde_json::json!({"pattern": "stock_count"}))),
        item(7, tool("Read", serde_json::json!({"file_path": "/Users/you/code/shop/src/hooks/send.rs"}))),
        item(8, tool("mcp__tessel__tessel_task", serde_json::json!({"op": "list"}))),
        item(9, tool("mcp__tessel__tessel_task", serde_json::json!({"op": "add", "title": "Show stock left on the product page"}))),
        item(10, tool("mcp__tessel__tessel_task", serde_json::json!({"op": "add", "title": "Retry failed webhooks"}))),
        item(11, ItemBody::Text { text: "Two tasks, one engineer each. The badge uses the count the cart already keeps, so the page makes no new query.".into(), streaming: false }),
    ];
    let mut summary = sessions(None).into_iter().find(|s| s.id == sid(4)).expect("a demo session");
    summary.goal = "Stock badge and webhook retries".into();
    UiEvent::Snapshot(Box::new(SessionSnapshot { summary, items, has_more: false, pending: vec![] }))
}

fn long_talk(live: bool) -> UiEvent {
    use tessel_proto::item::ToolStatus::{Failed, Ok, Running};
    let since = now() - 214_000;
    let item = |k: u64, body: ItemBody| Item { id: ItemId::from(format!("g{k}").as_str()), parent: None, seq: k, order: k, created_ms: since + k * 9_000, body };
    let tool = |k: u64, name: &str, input: serde_json::Value, output: &str| ItemBody::Tool { tool: name.into(), input, status: Ok, output: Some(output.into()), started_ms: Some(since + k * 9_000), finished_ms: Some(since + k * 9_000 + 700 + (k % 4) * 1_900) };
    let run = |k: u64, about: &str, command: &str, output: &str| tool(k, "Bash", serde_json::json!({"command": command, "description": about}), output);
    let says = |text: &str| ItemBody::Text { text: text.into(), streaming: false };
    let mut items = vec![
        item(1, ItemBody::User { text: "hey so datadog blocks nothing on the edge rn right? can u check what we have on haproxy and if we can block by ip there, and what would it take".into(), attachments: vec![] }),
        item(2, ItemBody::Thinking { text: "The edge runs HAProxy, so I need its config, the version, and what the agent there reports.".into(), streaming: false }),
        item(3, says("I'll look at the edge's config first, then at what Datadog sees.")),
        item(4, run(4, "find the edge manifests", "cd /code/kubeops && git fetch -q origin && git grep -n -i haproxy origin/main -- clusters | head -40", "clusters/prod/edge/deployment.yaml:21:  image: haproxy:3.2.4-alpine\nclusters/prod/edge/haproxy.cfg:1:global\nclusters/prod/edge/haproxy.cfg:38:  stick-table type ipv6 size 200k expire 10m store http_req_rate(10s)")),
        item(5, tool(5, "Read", serde_json::json!({"file_path": "/code/kubeops/clusters/prod/edge/haproxy.cfg"}), &"frontend https\n".repeat(162))),
        item(6, tool(6, "Grep", serde_json::json!({"pattern": "spoe|coraza|appsec"}), "No matches found")),
        item(7, tool(7, "WebSearch", serde_json::json!({"query": "Datadog App and API Protection HAProxy SPOE blocking"}), "docs.datadoghq.com")),
        item(8, says("HAProxy already counts requests per address, but nothing acts on the count.")),
        item(9, tool(9, "mcp__claude_ai_Datadog__get_datadog_security_aap_denylist", serde_json::json!({}), "[]")),
        item(10, run(10, "check the running version and its filters", "kubectl -n edge exec deploy/edge -- haproxy -vv | sed -n 1,60p", "error: You must be logged in to the server (Unauthorized)")),
        item(11, tool(11, "Edit", serde_json::json!({"file_path": "/work/kubeops/edge-denylist/clusters/prod/edge/haproxy.cfg", "old_string": "  http-request track-sc0 src\n  default_backend orchard", "new_string": "  http-request track-sc0 src\n  acl denied src -f /etc/haproxy/denylist.txt\n  http-request deny deny_status 403 if denied\n  default_backend orchard"}), "ok")),
    ];
    if let ItemBody::Tool { status, .. } = &mut items[9].body {
        *status = Failed;
    }
    if let Some(path) = std::env::var_os("TESSEL_SHOTS_CHAT") {
        let text = std::fs::read(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
        items = serde_json::from_slice(&text).unwrap_or_else(|e| panic!("{} isn't a list of messages: {e}", path.display()));
    } else if live {
        let mut last = run(12, "check the config still parses", "haproxy -c -f clusters/prod/edge/haproxy.cfg", "");
        if let ItemBody::Tool { status, output, finished_ms, .. } = &mut last {
            *status = Running;
            *output = None;
            *finished_ms = None;
        }
        items.push(item(12, last));
    } else {
        items.push(item(12, says("Right: nothing is blocked at the edge today. Datadog only watches, and its denylist is empty.\n\n| Where | Can block by address | What it takes |\n| --- | --- | --- |\n| HAProxy, with a file | Yes, today | 3 lines and a config map |\n| Datadog, through its HAProxy module | Yes, from their UI | a second container on each edge pod |\n| Cloudflare | Only for proxied names | nothing for the apps on our own addresses |\n\nI'd start with the file. It holds on every app at once, and it's this:\n\n```haproxy\nacl denied src -f /etc/haproxy/denylist.txt\nhttp-request deny deny_status 403 if denied\n```\n\nThe change is on a branch and parses. I couldn't check the running version, the cluster didn't let me in. Say so if you want the pull request.")));
        items.push(item(13, ItemBody::Turn { started_ms: since, finished_ms: since + 134_000, duration_ms: Some(134_000), cost_usd: Some(0.61), model: Some("claude-opus-5-6".into()), fast: false, usage: None, files: vec![] }));
    }
    let mut summary = sessions(None).into_iter().find(|s| s.id == sid(4)).expect("a demo session");
    summary.goal = "Block addresses at the edge".into();
    if live {
        summary.run_state = RunState::Working;
        summary.activity = Some("checking the config still parses".into());
        summary.activity_since_ms = Some(now() - 6_000);
    }
    UiEvent::Snapshot(Box::new(SessionSnapshot { summary, items, has_more: false, pending: vec![] }))
}

fn slack_chats() -> Vec<SessionSummary> {
    let from = |n: u128, goal: &str, label: &str, state: RunState| {
        let mut s = chat(n, goal, state, 0.4, None);
        s.origin = Some(tessel_proto::Origin { kind: "slack".into(), label: label.into(), link: Some(INFRA.into()), thread: true });
        s
    };
    vec![
        from(61, "Registry hostname can be claimed by an app", "Slack DM", RunState::Idle),
        from(62, "Slack: can we fix this plz", "Slack DM", RunState::Working),
        from(63, "Expedition database has no instances left", "#orchard-logs", RunState::Idle),
        from(64, "Attend deploys fail while pushing the image", "Slack DM", RunState::Idle),
    ]
}

fn slack_snapshot() -> UiEvent {
    use tessel_proto::slack::{ASKED, REPLIED, SHARED, THREAD};
    let item = |k: u64, body: ItemBody| Item { id: ItemId::from(format!("k{k}").as_str()), parent: None, seq: k, order: k, created_ms: now() - 90_000 + k * 1000, body };
    let tool = |name: &str, input: serde_json::Value| ItemBody::Tool { tool: name.into(), input, status: tessel_proto::item::ToolStatus::Ok, output: None, started_ms: None, finished_ms: None };
    let user = |text: String| ItemBody::User { text, attachments: vec![] };
    let says = |text: &str| ItemBody::Text { text: text.into(), streaming: false };
    let items = vec![
        item(1, user(format!("lfd{ASKED}plz investigate\n\n{SHARED}\n\n---\nmiggy (Direct Message): anyone can add registry.orchard.dev as a custom domain of their app, and pushes start going to them. I wrote down how to do it, with the requests.\n---\n\n{THREAD}\n\n---\nana: two pushes failed today with a certificate error\nmiggy: that's probably me testing, sorry\nana: which app?\nmiggy: a throwaway one, I took the domain off again\nana: ok so this is real\nmiggy: yes. it needs no special rights either\nana: @lfd can someone look\n---\n\nThe file registry-hostname-takeover.md:\n\n````\nAdd the name to the reserved ones.\n````"))),
        item(2, tool("Grep", serde_json::json!({"pattern": "reserved"}))),
        item(3, tool("Read", serde_json::json!({"file_path": "/code/orchard/internal/domains/reserved.go"}))),
        item(4, tool("Bash", serde_json::json!({"command": "git log --oneline -5 -- internal/domains"}))),
        item(5, says("It's real: any project can claim the registry's own hostname.\n\n*Why*: `reserved.go` lists the dashboard and the API, and the registry's name is only added when `REGISTRY_HOST` is set, which production doesn't do.\n\n*Next*: I filed a task that always reserves it. See <https://github.com/hackclub/orchard/pull/88|pull request 88>.")),
        item(6, user(format!("ana{REPLIED}does it need a restart?"))),
        item(7, says("No. The list is read on each request, so it holds as soon as the new version is out.")),
        item(8, user("Write me one line I can post in #announcements".into())),
        item(9, says("The registry's hostname can no longer be claimed as a custom domain. Nobody but miggy did it.")),
    ];
    UiEvent::Snapshot(Box::new(SessionSnapshot { summary: slack_chats().remove(0), items, has_more: false, pending: vec![] }))
}

fn keys() -> Response {
    use tessel_proto::keys::{KeyInfo, KeyUse};
    let key = |name: &str, hosts: &[&str], env: Option<&str>, stored: bool, uses: u32| KeyInfo { name: name.into(), hosts: hosts.iter().map(|h| (*h).to_owned()).collect(), env: env.map(Into::into), stored, uses, ..Default::default() };
    let used = |method: &str, host: &str, path: &str, allowed: bool| KeyUse { at_ms: now(), session: None, key: None, host: host.into(), method: method.into(), path: path.into(), allowed };
    Response::Keys {
        keys: vec![key("github", &["api.github.com", "uploads.github.com"], Some("GH_TOKEN"), true, 214), key("github-git", &["github.com"], None, true, 38), key("stripe", &["api.stripe.com"], Some("STRIPE_KEY"), false, 0)],
        uses: vec![used("GET", "api.github.com", "/repos/acme/shop/pulls", true), used("POST", "api.github.com", "/repos/acme/shop/pulls", true), used("GET", "api.stripe.com", "/v1/charges", false)],
        certificate: String::new(),
    }
}

fn keys_with_calendar() -> Response {
    let mut all = keys();
    if let Response::Keys { keys, .. } = &mut all {
        keys.push(tessel_proto::keys::KeyInfo { name: "calendar".into(), hosts: vec!["calendar.example.com".into()], email: Some("sam@example.com".into()), stored: true, ..Default::default() });
    }
    all
}

fn calendar(broken: bool) -> tessel_proto::calendar::Calendar {
    use tessel_proto::calendar::{Calendar, CalendarEvent, Days};
    let day = chrono::Local::now().date_naive().to_string();
    let minutes = |title: &str, from: i64, to: i64| CalendarEvent { title: title.into(), start_ms: now().saturating_add_signed(from * 60_000), end_ms: now().saturating_add_signed(to * 60_000), ..Default::default() };
    Calendar {
        connected: true,
        events: if broken {
            Vec::new()
        } else {
            vec![
                CalendarEvent { title: "Ana is away".into(), days: Some(Days { first: day.clone(), last: day }), free: true, ..Default::default() },
                minutes("Design review", -20, 25),
                minutes("Quarterly planning with platform, support, billing and everyone who runs their own deployment of the shop", 60, 120),
                minutes("1:1 with Kim", 150, 180),
            ]
        },
        error: broken.then(|| "calendar.example.com doesn't know this link anymore: copy a new one from your calendar's settings".into()),
    }
}

fn found() -> Vec<tessel_proto::profile::FoundServer> {
    let f = |name: &str, transport: &str, scope: &str, status: &str| tessel_proto::profile::FoundServer { name: name.into(), transport: transport.into(), scope: scope.into(), status: status.into() };
    vec![
        f("claude.ai Slack", "claudeai-proxy", "claudeai", "connected"),
        f("claude.ai Datadog", "claudeai-proxy", "claudeai", "connected"),
        f("claude.ai Linear", "claudeai-proxy", "claudeai", "needs-auth"),
        f("claude.ai Google Drive", "claudeai-proxy", "claudeai", "connected"),
        f("posthog", "stdio", "user", "pending"),
        f("design-system", "stdio", "user", "connected"),
        f("clickhouse", "stdio", "user", "failed"),
        f("plugin:figma:figma", "http", "dynamic", "needs-auth"),
    ]
}

fn profile() -> tessel_proto::profile::Profile {
    serde_json::from_value(serde_json::json!({
        "about": "I run a small platform team. We ship a hosting product on Kubernetes, hosted and self-hosted. Real fixes over workarounds; check both deploy shapes.",
        "links": [{"name": "Platform docs", "url": "https://docs.example.com", "note": "the API and the CLI"}, {"name": "Runbooks", "url": "https://github.com/acme/runbooks"}],
        "github_askers": ["samortiz", "ana-dev"],
        "slack_askers": ["U07UBCSSQH3", "U0ANADEV1"],
        "slack_me": "U07UBCSSQH3",
        "mcp": [{"name": "linear", "url": "https://mcp.linear.app/mcp", "headers": {"Authorization": "Bearer x"}}, {"name": "docs", "command": "npx", "args": ["-y", "@acme/docs-mcp"]}]
    }))
    .unwrap_or_default()
}

fn snapshot(shot: Option<&Path>) -> UiEvent {
    let item = |n: u64, body: ItemBody| Item { id: ItemId::from(format!("i{n}").as_str()), parent: None, seq: n, order: n, created_ms: now() - 200_000 + n * 1000, body };
    UiEvent::Snapshot(Box::new(SessionSnapshot {
        summary: sessions(shot).remove(0),
        items: vec![
            item(1, ItemBody::User { text: "Coupons at checkout: a code field in the cart, percent or fixed amount, with an expiry.".into(), attachments: vec![] }),
            item(2, ItemBody::Text { text: "Added a coupon field to the cart. Codes are checked on the server; percent and fixed discounts both apply before tax, and expired codes are refused with a message under the field. Tests cover both kinds and expiry.".into(), streaming: false }),
        ],
        has_more: false,
        pending: vec![],
    }))
}

fn shot_size() -> gpui_kit::Size<gpui_kit::Pixels> {
    let (w, h) = std::env::var("TESSEL_SHOTS_SIZE").ok().and_then(|v| v.split_once('x').and_then(|(w, h)| Some((w.parse::<f32>().ok()?, h.parse::<f32>().ok()?)))).unwrap_or((1440., 900.));
    size(px(w), px(h))
}

struct Screen {
    name: &'static str,
    launch: fn() -> Launch,
    calls: &'static [(&'static str, &'static str)],
}

const SCREENS: &[Screen] = &[
    Screen { name: "goal-busy", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "goal-busy-screen", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "goal-busy-project", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "goal-busy-activity", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "goal-busy-terminal", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "goal-busy-open", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "goal-done", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "viewer", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "viewer-notes", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "viewer-zoomed", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "viewer-full", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "goal-needs", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "goal-new", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "new", launch: Launch::default, calls: &[] },
    Screen { name: "new-typed", launch: Launch::default, calls: &[] },
    Screen { name: "new-starting", launch: Launch::default, calls: &[] },
    Screen { name: "new-from-branch", launch: Launch::default, calls: &[] },
    Screen { name: "new-from-pr", launch: Launch::default, calls: &[] },
    Screen { name: "new-from-issue", launch: Launch::default, calls: &[] },
    Screen { name: "new-from-chosen", launch: Launch::default, calls: &[] },
    Screen {
        name: "chat-grip",
        launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), panel: Some("checks".into()), ..Default::default() },
        calls: &[],
    },
    Screen {
        name: "chat-to-fix",
        launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), panel: Some("checks".into()), ..Default::default() },
        calls: &[],
    },
    Screen {
        name: "chat-to-fix-open",
        launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), panel: Some("checks".into()), ..Default::default() },
        calls: &[],
    },
    Screen {
        name: "chat-checks",
        launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), panel: Some("checks".into()), ..Default::default() },
        calls: &[("app.factory", r#"{"on": true}"#)],
    },
    Screen { name: "chat-context", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[] },
    Screen { name: "chat-queued", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[] },
    Screen { name: "chat-queued-drag", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[] },
    Screen { name: "chat-limit", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[] },
    Screen { name: "chat-pr-failed", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[] },
    Screen { name: "chat-pr-ready", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[] },
    Screen { name: "board", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-swatches", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-all", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "teams", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("factory.show", r#"{"view": "teams"}"#)] },
    Screen { name: "teams-empty", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("factory.show", r#"{"view": "teams"}"#)] },
    Screen { name: "teams-proposed", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("factory.show", r#"{"view": "teams"}"#)] },
    Screen { name: "escher-proposed", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("factory.show", r#"{"view": "teams"}"#)] },
    Screen { name: "now-proposed", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("factory.show", r#"{"view": "now"}"#)] },
    Screen { name: "teams-many", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("factory.show", r#"{"view": "teams"}"#)] },
    Screen { name: "room-working", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("factory.show", r#"{"view": "teams"}"#)] },
    Screen { name: "room-needs", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("factory.show", r#"{"view": "teams"}"#)] },
    Screen { name: "room-private", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("factory.show", r#"{"view": "teams"}"#)] },
    Screen { name: "room-idle", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("factory.show", r#"{"view": "teams"}"#)] },
    Screen { name: "room-about", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("factory.show", r#"{"view": "teams"}"#)] },
    Screen { name: "room-unconnected", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("factory.show", r#"{"view": "teams"}"#)] },
    Screen { name: "room-broken", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("factory.show", r#"{"view": "teams"}"#)] },
    Screen { name: "room-long", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("factory.show", r#"{"view": "teams"}"#)] },
    Screen { name: "room-menu", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("factory.show", r#"{"view": "teams"}"#)] },
    Screen { name: "teams-edit", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("factory.show", r#"{"view": "teams"}"#)] },
    Screen { name: "teams-new", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("factory.show", r#"{"view": "teams"}"#)] },
    Screen { name: "teams-new-filled", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("factory.show", r#"{"view": "teams"}"#)] },
    Screen { name: "teams-new-error", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("factory.show", r#"{"view": "teams"}"#)] },
    Screen { name: "board-team", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-talk", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-long", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-put-away", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-long-open", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-long-live", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-question", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-fresh", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-many", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-many-all", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-decided", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-slack", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-approve", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-asked", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-open", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-blocked", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-task", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-task-busy", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-task-changes", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-task-activity", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-task-draft", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-task-failing", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-palette", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-paused", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-resting", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-disk", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-notice", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "chat-notice", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[] },
    Screen { name: "pane-notice", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[("pane.split", "{}"), ("pane.show", r#"{"module": "changes"}"#)] },
    Screen { name: "overview-notice", launch: Launch::default, calls: &[("app.overview", "{}")] },
    Screen { name: "settings-notice", launch: Launch::default, calls: &[("app.settings", r#"{"section": "appearance"}"#)] },
    Screen { name: "settings-you", launch: Launch::default, calls: &[("app.settings", r#"{"section": "you"}"#)] },
    Screen { name: "settings-you-empty", launch: Launch::default, calls: &[("app.settings", r#"{"section": "you"}"#)] },
    Screen { name: "settings-you-adding", launch: Launch::default, calls: &[("app.settings", r#"{"section": "you"}"#)] },
    Screen { name: "settings-usage", launch: Launch::default, calls: &[("app.settings", r#"{"section": "usage"}"#)] },
    Screen { name: "settings-usage-new", launch: Launch::default, calls: &[("app.settings", r#"{"section": "usage"}"#)] },
    Screen { name: "settings-keys", launch: Launch::default, calls: &[("app.settings", r#"{"section": "keys"}"#)] },
    Screen { name: "settings-keys-filling", launch: Launch::default, calls: &[("app.settings", r#"{"section": "keys"}"#)] },
    Screen { name: "settings-design", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.settings", r#"{"section": "design"}"#)] },
    Screen { name: "settings-design-added", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.settings", r#"{"section": "design"}"#)] },
    Screen { name: "settings-design-pattern", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.settings", r#"{"section": "design"}"#)] },
    Screen { name: "settings-design-projects", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.settings", r#"{"section": "design"}"#)] },
    Screen { name: "settings-design-adding", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.settings", r#"{"section": "design"}"#)] },
    Screen { name: "settings-you-calendar", launch: Launch::default, calls: &[("app.settings", r#"{"section": "you"}"#)] },
    Screen { name: "settings-you-calendar-error", launch: Launch::default, calls: &[("app.settings", r#"{"section": "you"}"#)] },
    Screen { name: "settings-you-calendar-adding", launch: Launch::default, calls: &[("app.settings", r#"{"section": "you"}"#)] },
    Screen { name: "board-calendar", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "settings-factory", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.settings", r#"{"section": "factory"}"#)] },
    Screen { name: "settings-factory-end", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.settings", r#"{"section": "factory"}"#)] },
    Screen { name: "board-snoozed", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "board-empty", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] },
    Screen { name: "settings-appearance", launch: Launch::default, calls: &[("app.settings", r#"{"section": "appearance"}"#)] },
    Screen { name: "settings-appearance-end", launch: Launch::default, calls: &[("theme.features", r#"{"features": ["ss01", "zero"]}"#), ("app.settings", r#"{"section": "appearance"}"#)] },
    Screen { name: "settings-conversation", launch: Launch::default, calls: &[("app.settings", r#"{"section": "conversation"}"#)] },
    Screen { name: "settings-notifications", launch: Launch::default, calls: &[("app.settings", r#"{"section": "notifications"}"#)] },
    Screen { name: "settings-notifications-quiet", launch: Launch::default, calls: &[("app.settings", r#"{"section": "notifications"}"#)] },
    Screen { name: "settings-notifications-time", launch: Launch::default, calls: &[("app.settings", r#"{"section": "notifications"}"#)] },
    Screen { name: "settings-notifications-none", launch: Launch::default, calls: &[("app.settings", r#"{"section": "notifications"}"#)] },
    Screen { name: "settings-shortcuts", launch: Launch::default, calls: &[("app.settings", r#"{"section": "shortcuts"}"#)] },
    Screen { name: "settings-shortcuts-changed", launch: Launch::default, calls: CHANGED_KEYS },
    Screen { name: "settings-shortcuts-clash", launch: Launch::default, calls: CHANGED_KEYS },
    Screen { name: "settings-shortcuts-search", launch: Launch::default, calls: CHANGED_KEYS },
    Screen { name: "settings-shortcuts-palette", launch: Launch::default, calls: PALETTE_KEYS },
    Screen { name: "settings-models", launch: Launch::default, calls: &[("app.settings", r#"{"section": "models"}"#)] },
    Screen { name: "settings-terminal", launch: Launch::default, calls: &[("app.settings", r#"{"section": "terminal"}"#)] },
    Screen { name: "settings-agents", launch: Launch::default, calls: &[("app.settings", r#"{"section": "agents"}"#)] },
    Screen { name: "now-connection", launch: Launch::default, calls: &[("app.factory", r#"{"on": true}"#), ("factory.show", r#"{"view": "now"}"#)] },
    Screen { name: "connections-first", launch: Launch::default, calls: &[("app.settings", r#"{"section": "connections"}"#)] },
    Screen { name: "connections-off", launch: Launch::default, calls: &[("app.settings", r#"{"section": "connections"}"#)] },
    Screen { name: "connections-open", launch: Launch::default, calls: &[("app.settings", r#"{"section": "connections"}"#)] },
    Screen { name: "connections-key", launch: Launch::default, calls: &[("app.settings", r#"{"section": "connections"}"#)] },
    Screen { name: "connections-adding", launch: Launch::default, calls: &[("app.settings", r#"{"section": "connections"}"#)] },
    Screen { name: "settings-agents-end", launch: Launch::default, calls: &[("app.settings", r#"{"section": "agents"}"#)] },
    Screen { name: "settings-scripts", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[("app.settings", r#"{"section": "scripts"}"#)] },
    Screen { name: "settings-hosts", launch: Launch::default, calls: &[("app.settings", r#"{"section": "hosts"}"#)] },
    Screen { name: "settings-hosts-many", launch: Launch::default, calls: &[("app.settings", r#"{"section": "hosts"}"#)] },
    Screen { name: "settings-customize", launch: Launch::default, calls: &[("app.settings", r#"{"section": "customize"}"#)] },
    Screen { name: "chat-working", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[] },
    Screen { name: "chat-reply", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[] },
    Screen { name: "chat-permission", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[] },
    Screen { name: "chat-question", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[] },
    Screen { name: "chat-plan", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[] },
    Screen { name: "chat-menu", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[] },
    Screen { name: "chat-menu-scripts", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[] },
    Screen { name: "chat-failed", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[] },
    Screen { name: "chat-stalled", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[] },
    Screen { name: "chat-surfaces", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[] },
    Screen { name: "panel-changes", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), panel: Some("changes".into()), ..Default::default() }, calls: &[] },
    Screen { name: "panel-remarks", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), panel: Some("changes".into()), ..Default::default() }, calls: &[] },
    Screen { name: "panel-files", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), panel: Some("files".into()), ..Default::default() }, calls: &[] },
    Screen { name: "panel-find", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), panel: Some("files".into()), ..Default::default() }, calls: &[] },
    Screen { name: "panel-artifacts", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), panel: Some("artifacts".into()), ..Default::default() }, calls: &[] },
    Screen { name: "panel-info", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), panel: Some("info".into()), ..Default::default() }, calls: &[] },
    Screen { name: "panel-editor", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), panel: Some("files".into()), file: Some("src/cart/coupon.rs".into()), ..Default::default() }, calls: &[] },
    Screen { name: "pane-terminal", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[("pane.split", "{}"), ("pane.show", r#"{"module": "terminal"}"#)] },
    Screen { name: "pane-git", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[("pane.split", "{}"), ("pane.show", r#"{"module": "git"}"#)] },
    Screen { name: "pane-browser", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[("pane.split", "{}"), ("pane.show", r#"{"module": "browser"}"#)] },
    Screen { name: "pane-processes", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[("pane.split", "{}"), ("pane.show", r#"{"module": "processes"}"#)] },
    Screen { name: "pane-surfaces", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[("pane.split", "{}"), ("pane.show", r#"{"module": "surfaces"}"#)] },
    Screen { name: "pane-doc", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[("pane.split", "{}"), ("pane.show", r#"{"module": "doc"}"#)] },
    Screen { name: "pane-sessions", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[("layout.use", r#"{"name": "rail"}"#)] },
    Screen { name: "pane-changes", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[("pane.split", "{}"), ("pane.show", r#"{"module": "changes"}"#)] },
    Screen { name: "pane-checks", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[("pane.split", "{}"), ("pane.show", r#"{"module": "checks"}"#)] },
    Screen { name: "pane-pick", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[("pane.split", "{}")] },
    Screen { name: "layout-focus", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[("layout.use", r#"{"name": "focus"}"#)] },
    Screen { name: "layout-tiles", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[("layout.use", r#"{"name": "tiles"}"#)] },
    Screen { name: "layout-rail-factory", launch: Launch::default, calls: &[("layout.use", r#"{"name": "rail"}"#), ("factory.show", r#"{"view": "now"}"#)] },
    Screen { name: "layout-rail", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[("layout.use", r#"{"name": "rail"}"#)] },
    Screen { name: "board-no-sidebar", launch: Launch::default, calls: &[("factory.show", r#"{"view": "now"}"#), ("app.sidebar", "{}")] },
    Screen { name: "overview", launch: Launch::default, calls: &[("app.overview", "{}")] },
    Screen { name: "palette", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[("app.palette", "{}")] },
    Screen { name: "palette-said", launch: || Launch { open: Some("00000000-0000-0000-0000-000000000001".into()), ..Default::default() }, calls: &[("app.palette", "{}")] },
    Screen { name: "board-issues", launch: Launch::default, calls: &[("factory.show", r#"{"view": "issues"}"#)] },
    Screen { name: "board-rules", launch: Launch::default, calls: &[("factory.show", r#"{"view": "rules"}"#)] },
    Screen { name: "board-rules-open", launch: Launch::default, calls: &[("factory.show", r#"{"view": "rules"}"#)] },
    Screen { name: "sheet-create", launch: Launch::default, calls: &[] },
    Screen { name: "sheet-clone", launch: Launch::default, calls: &[] },
    Screen { name: "sheet-folder", launch: Launch::default, calls: &[] },
    Screen { name: "host-new", launch: Launch::default, calls: &[("host.add", "{}")] },
    Screen { name: "host-vercel", launch: Launch::default, calls: &[("host.add", "{}")] },
    Screen { name: "host-vercel-token", launch: Launch::default, calls: &[("host.add", "{}")] },
    Screen { name: "host-bring", launch: Launch::default, calls: &[("host.add", "{}")] },
    Screen { name: "host-bring-skipped", launch: Launch::default, calls: &[("host.add", "{}")] },
    Screen { name: "host-bring-code", launch: Launch::default, calls: &[("host.add", "{}")] },
    Screen { name: "host-setup", launch: Launch::default, calls: &[("host.add", "{}")] },
    Screen { name: "host-ready", launch: Launch::default, calls: &[("host.add", "{}")] },
    Screen { name: "workflow-form", launch: Launch::default, calls: &[("workflow.run", r#"{"workflow": "release"}"#)] },
    Screen { name: "deleted", launch: Launch::default, calls: &[] },
    Screen { name: "archived", launch: Launch::default, calls: &[] },
    Screen { name: "archived-chat", launch: Launch::default, calls: &[] },
    Screen { name: "archived-menu", launch: Launch::default, calls: &[] },
    Screen { name: "archived-menu-busy", launch: Launch::default, calls: &[] },
    Screen { name: "archived-palette", launch: Launch::default, calls: &[] },
    Screen { name: "layout-broken", launch: Launch::default, calls: &[] },
];

fn goal_scene(name: &str) -> Option<&'static str> {
    let name = name.strip_prefix("goal-")?;
    goal::GOALS.into_iter().find(|g| name.starts_with(g))
}

fn drag_queued(cx: &mut VisualTestAppContext, window: &WindowHandle<Shell>) {
    use gpui_kit::{InputEvent as _, MouseButton, MouseDownEvent, MouseMoveEvent, point};
    let _ = cx.update_window((*window).into(), |_, window, cx| {
        let (Some(last), Some(first)) = (window.try_find(("queued", 2usize)), window.try_find(("queued", 0usize))) else { return };
        let (from, to) = (last.bounds().center(), first.bounds().origin + point(px(90.), px(1.)));
        window.dispatch_event(MouseDownEvent { button: MouseButton::Left, position: from, modifiers: Default::default(), click_count: 1, first_mouse: false }.to_platform_input(), cx);
        for position in [from - point(px(0.), px(8.)), to, to] {
            window.dispatch_event(MouseMoveEvent { position, pressed_button: Some(MouseButton::Left), modifiers: Default::default() }.to_platform_input(), cx);
            window.render_frame(cx);
        }
    });
}

fn settle(cx: &mut VisualTestAppContext, window: &WindowHandle<Shell>) {
    for _ in 0..30 {
        cx.run_until_parked();
        cx.advance_clock(Duration::from_millis(50));
        let _ = cx.update_window((*window).into(), |_, window, cx| window.render_frame(cx));
    }
    cx.run_until_parked();
}

fn fill(cx: &mut VisualTestAppContext, window: &WindowHandle<Shell>, cmds: &mut mpsc::UnboundedReceiver<crate::bridge::Cmd>, events: &mpsc::UnboundedSender<UiEvent>) {
    for _ in 0..4 {
        settle(cx, window);
        let mut answered = false;
        while let Ok(cmd) = cmds.try_recv() {
            for ev in demo::reply(&cmd) {
                answered = true;
                let _ = events.send(ev);
            }
        }
        if !answered {
            break;
        }
    }
}

fn parts_of(window: &gpui_kit::Window) -> Vec<layout::Part> {
    window
        .elements()
        .into_iter()
        .map(|e| {
            let b = e.bounds();
            let at = layout::Rect { x: b.origin.x.into(), y: b.origin.y.into(), w: b.size.width.into(), h: b.size.height.into() };
            layout::Part { path: e.path().iter().map(ToString::to_string).collect(), at }
        })
        .collect()
}

fn read(seen: &gpui_apple::seen::Seen, scale: f32) -> Vec<layout::Said> {
    let letters: Vec<(String, f32, layout::Rect)> = seen
        .letters
        .iter()
        .map(|l| {
            let m = &seen.glyphs[l.mark].at;
            (l.said.clone(), l.size, layout::Rect { x: m.x / scale, y: m.y / scale, w: m.w / scale, h: m.h / scale })
        })
        .collect();
    layout::read(&letters, &gpui_apple::seen::lines())
}

fn from_the_demo(text: &str) -> bool {
    let text = text.strip_prefix("After ").unwrap_or(text).trim_end_matches('…').trim_end();
    let text = text.char_indices().nth(1).map_or(text, |(i, _)| &text[i..]);
    let ours = [include_str!("shots.rs"), include_str!("shots/demo.rs"), include_str!("shots/goal.rs"), include_str!("shots/designs.json")];
    text.split(", ").all(|t| ours.iter().any(|f| f.contains(t)))
}

fn problems(seen: &gpui_apple::seen::Seen, parts: &[layout::Part], scale: f32) -> Vec<layout::Problem> {
    let rect = |r: &gpui_apple::seen::Rect| layout::Rect { x: r.x / scale, y: r.y / scale, w: r.w / scale, h: r.h / scale };
    let marks = |all: &[gpui_apple::seen::Mark]| all.iter().map(|m| layout::Mark { order: m.order, at: rect(&m.at), clip: rect(&m.clip), alpha: m.alpha }).collect::<Vec<_>>();
    let (glyphs, boxes) = (marks(&seen.glyphs), marks(&seen.boxes));
    let size = shot_size();
    let window = layout::Rect { x: 0.0, y: 0.0, w: size.width.into(), h: size.height.into() };
    let mut all = layout::cut(&glyphs, &boxes, parts, &window);
    all.extend(layout::overlaps(&glyphs, &boxes, parts, &window));
    all.extend(layout::uneven(parts, &boxes));
    all.extend(layout::wording(&read(seen, scale), parts, &from_the_demo));
    all
}

fn save(frame: image::RgbaImage, path: &Path) -> Result<(), String> {
    frame.save(path).map_err(|e| format!("saving {}: {e}", path.display()))
}

pub(crate) struct Scene {
    window: WindowHandle<Shell>,
    cmds: mpsc::UnboundedReceiver<crate::bridge::Cmd>,
    _events: mpsc::UnboundedSender<UiEvent>,
    scratch: PathBuf,
}

impl Scene {
    fn close(self, cx: &mut VisualTestAppContext) {
        let _ = self.window.update(cx, |_, window, cx| {
            cx.stop_active_drag(window);
            window.remove_window();
        });
        cx.run_until_parked();
        let _ = std::fs::remove_dir_all(&self.scratch);
    }
}

fn test_app() -> VisualTestAppContext {
    let platform = gpui_kit::platform::current_platform(false);
    let mut cx = VisualTestAppContext::with_asset_source(platform, Arc::new(crate::icons::Icons));
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::theme::add_fonts(cx);
        crate::bind_keys(cx);
    });
    cx
}

fn chosen(scene: &str) -> Notify {
    match scene {
        "settings-notifications-quiet" | "settings-notifications-time" => Notify { finished: false, sound: true, quiet: QuietHours { on: true, from_min: 22 * 60 + 30, to_min: 7 * 60 }, ..Default::default() },
        "settings-notifications-none" => Notify { permission: false, question: false, finished: false, error: false, blocked: false, sound: true, quiet: QuietHours { on: true, ..Default::default() }, ..Default::default() },
        _ => Notify::default(),
    }
}

fn open_scene(cx: &mut VisualTestAppContext, screen: &Screen, shot: Option<&Path>, dark: bool) -> Result<Scene, String> {
    SCENE_AT.set(Some(crate::shell::now_ms()));
    for told in [&crate::bridge::STARTS_FROM, &crate::bridge::MOVES_QUEUED] {
        told.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    let (cmd_tx, mut cmds) = mpsc::unbounded_channel();
    let (events, event_rx) = mpsc::unbounded_channel();
    let scratch = std::env::temp_dir().join(format!("tessel-shots-{}", uuid::Uuid::new_v4()));
    let _ = std::fs::create_dir_all(&scratch);
    if let Some(look) = std::env::var_os("TESSEL_SHOTS_LOOK") {
        std::fs::copy(&look, scratch.join("ui.json")).map_err(|e| format!("reading the look: {e}"))?;
    }
    let launch = Launch { dark: Some(dark), ui: Some(scratch.join("ui.json")), ..(screen.launch)() };
    let window = cx
        .open_offscreen_window(shot_size(), move |window, cx| cx.new(|cx| Shell::new(Bridge { cmds: cmd_tx }, event_rx, launch, window, cx)))
        .map_err(|e| format!("opening a window: {e:#}"))?;
    let _ = cx.update_window(window.into(), |_, window, cx| {
        use gpui_kit::InputEvent as _;
        window.dispatch_event(gpui_kit::MouseMoveEvent { position: gpui_kit::point(px(1.), px(1.)), pressed_button: None, modifiers: Default::default() }.to_platform_input(), cx)
    });
    let _ = window.update(cx, |s, _, _| s.hosts = crate::shell::hosts::HostsView::new(scratch.clone()));
    let settings = DaemonSettings { paused: screen.name.ends_with("-paused"), week_cap: screen.name.ends_with("-resting").then_some(60), notify: Some(chosen(screen.name)), groups: if screen.name.starts_with("settings-design") { ["/Users/you/code/shop", "/Users/you/code/api", "/Users/you/tessel/projects/inventory-sync-for-the-warehouse"].map(|r| tessel_proto::Group { name: r.rsplit('/').next().unwrap_or(r).to_owned(), repos: vec![r.to_owned()], links: Vec::new() }).to_vec() } else { Vec::new() }, ..DaemonSettings::default() };
    for ev in [UiEvent::Connected, UiEvent::On { host: None, via: "this Mac".into() }, UiEvent::DaemonSettings(settings), UiEvent::Sessions(if teams::scene(screen.name) && real_tasks().is_none() { sessions(shot).into_iter().chain(teams::sessions(screen.name)).filter(|_| screen.name != "teams-empty").collect() } else if screen.name == "board-empty" || real_tasks().is_some() { Vec::new() } else { with_archived(screen.name, sessions(shot)) }), snapshot(shot)] {
        let _ = events.send(ev);
    }
    fill(cx, &window, &mut cmds, &events);
    for (cmd, args) in screen.calls {
        let args: serde_json::Value = serde_json::from_str(args).unwrap_or_default();
        window.update(cx, |s, window, cx| s.exec(cmd, &args, window, cx)).map_err(|e| format!("{e:#}"))?.map_err(|e| format!("{} on {}: {e}", cmd, screen.name))?;
        fill(cx, &window, &mut cmds, &events);
    }
    let shown = shown_tasks(screen.name);
    for ev in [
        UiEvent::Answer {
            tag: "tasks",
            result: Ok(Response::Tasks { tasks: shown.clone() }),
        },
        UiEvent::Answer { tag: "metrics", result: Ok(Response::Metrics { metrics: metrics_for(screen.name, &shown) }) },
        UiEvent::Answer { tag: "profile", result: Ok(Response::Profile { profile: profile(), found: found() }) },
        UiEvent::Answer { tag: "keys", result: Ok(keys()) },
        UiEvent::Answer { tag: "usage.spent", result: Ok(spent::spent(screen.name == "settings-usage-new")) },
        UiEvent::Answer { tag: "designs", result: Ok(designs(screen.name == "settings-design-adding")) },
        UiEvent::Usage(vec![UsageWindow { name: "five_hour".into(), used: 0.42, resets_at: Some((now() / 1000) as i64 + 3 * 3600 + 600), status: "allowed".into() }, UsageWindow { name: "seven_day".into(), used: 0.76, resets_at: Some((now() / 1000) as i64 + 3 * 86400), status: "allowed_warning".into() }], Some(tessel_proto::Account { email: "you@example.com".into(), plan: "Max 20x".into(), org: String::new() })),
    ] {
        let _ = events.send(ev);
    }
    if screen.name == "settings-you-calendar-adding" {
        let _ = window.update(cx, |s, _, _| s.settings_adding = Some("calendar"));
    } else if screen.name.contains("-calendar") {
        let _ = events.send(UiEvent::Answer { tag: "keys", result: Ok(keys_with_calendar()) });
        let _ = events.send(UiEvent::Calendar(calendar(screen.name.ends_with("-error"))));
    }
    if screen.name == "settings-you-empty" {
        let _ = events.send(UiEvent::Answer { tag: "profile", result: Ok(Response::Profile { profile: Default::default(), found: found() }) });
    }
    if screen.name == "settings-usage" {
        settle(cx, &window);
        let _ = window.update(cx, |s, _, cx| {
            let mut set = s.daemon_settings.clone().unwrap_or_default();
            set.week_cap = Some(80);
            s.daemon_settings = Some(set);
            cx.notify();
        });
    }
    if screen.name == "settings-keys-filling" {
        settle(cx, &window);
        let _ = cx.update_window(window.into(), |_, window, cx| window.click("key-fill-stripe", cx));
    }
    if let Some(pick) = match screen.name {
        "settings-design-added" | "settings-design-projects" => Some("harbor"),
        "settings-design-pattern" => Some("slate"),
        _ => None,
    } {
        let pick = std::env::var("TESSEL_SHOTS_PICK").unwrap_or_else(|_| pick.into());
        let _ = window.update(cx, |s, _, _| {
            s.design_page.open = Some(pick);
            s.design_page.pattern = (screen.name == "settings-design-pattern").then(|| "list-page".into());
        });
        settle(cx, &window);
        let down = match screen.name {
            "settings-design-pattern" => 470.,
            "settings-design-projects" => 4000.,
            _ => 0.,
        };
        let _ = cx.update_window(window.into(), |_, window, cx| window.scroll("settings-body", gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-down))), cx));
    }
    if let Some(form) = match screen.name {
        "settings-design-adding" => Some("design"),
        "settings-you-adding" => Some("link"),
        "connections-adding" => Some("connection"),
        _ => None,
    } {
        let _ = window.update(cx, |s, _, _| s.settings_adding = Some(form));
    }
    if screen.name.ends_with("-proposed") || screen.name == "room-unconnected" {
        let _ = events.send(UiEvent::Answer { tag: "connections", result: Ok(connections::answer(screen.name)) });
    }
    if screen.name == "now-connection" || screen.name.starts_with("connections-") {
        let _ = events.send(UiEvent::Answer { tag: "teams", result: Ok(teams::answer("teams")) });
        let _ = events.send(UiEvent::Answer { tag: "connections", result: Ok(connections::answer(screen.name)) });
        settle(cx, &window);
        let _ = window.update(cx, |s, _, _| s.connection_page.open = match screen.name {
            "connections-open" => Some("linear".into()),
            "connections-off" => Some("family-calendar".into()),
            "connections-key" => Some("stripe".into()),
            _ => None,
        });
    }
    if screen.name.starts_with("settings-usage") {
        let _ = events.send(UiEvent::Answer { tag: "teams", result: Ok(teams::answer(screen.name)) });
    }
    if teams::scene(screen.name) {
        let _ = events.send(UiEvent::Answer { tag: "teams", result: Ok(teams::answer(screen.name)) });
        settle(cx, &window);
        if let Some(room) = teams::room(screen.name) {
            let family: Vec<String> = goal::family("busy").into_iter().map(|t| t.id).collect();
            let events_of = family.into_iter().filter_map(|id| goal::answer(&Request::TaskEvents { since: None, task: Some(id), limit: 300 })).flat_map(|r| if let Response::TaskEvents { events } = r { events } else { vec![] }).collect();
            let _ = events.send(UiEvent::Answer { tag: "task.events", result: Ok(Response::TaskEvents { events: events_of }) });
            let _ = events.send(UiEvent::Snapshot(Box::new(teams::lead())));
            let _ = window.update(cx, |s, _, cx| {
                s.open_room(room, cx);
                if screen.name == "room-about" {
                    s.teams_page.room = crate::shell::teams::Room::About;
                }
            });
        }
        if screen.name == "escher-proposed" {
            let _ = window.update(cx, |s, _, _| s.stage_pick = Some("talk".into()));
        }
        if screen.name == "teams-edit" || screen.name.starts_with("teams-new") {
            let _ = window.update(cx, |s, window, cx| {
                s.open_team_form(teams::room(screen.name), window, cx);
                if matches!(screen.name, "teams-new-filled" | "teams-new-error") {
                    s.fill_team_form("Late invoices", "No invoice is more than a week late without you knowing.", &[("Finder", "Reads the invoices folder and works out which ones are late, by how much, and who to write to."), ("Writer", "Drafts a short, friendly reminder for each one.")], window, cx);
                }
                if screen.name == "teams-new-error" {
                    s.team_saved(Some("couldn't write TEAM.yaml: no space left on this disk".into()), cx);
                }
            });
        }
        if screen.name == "room-menu" {
            settle(cx, &window);
            let _ = cx.update_window(window.into(), |_, window, cx| window.click("team-more", cx));
        }
    }
    if let Some(scene) = goal_scene(screen.name) {
        let open = screen.name.ends_with("-open");
        let _ = window.update(cx, |s, _, _| {
            s.stage_pick = Some(goal::id(scene));
            s.stage_part = match screen.name {
                "goal-busy-open" => crate::shell::task_page::Part::Brief,
                "goal-busy-activity" => crate::shell::task_page::Part::Activity,
                _ => Default::default(),
            };
            if open {
                s.stage_open.extend(["goal-item-root-owned-listener", "goal-item-search", "goal-item-wrap", "goal-asked-goal-busy"].map(str::to_owned));
            }
        });
        settle(cx, &window);
        fill(cx, &window, &mut cmds, &events);
        if let Some(id) = match screen.name {
            "goal-busy-screen" => Some("gb05"),
            "goal-busy-terminal" => Some("gb06"),
            "goal-busy-project" => Some("team:/Users/you/code/lantern"),
            _ => None,
        } {
            let _ = window.update(cx, |s, _, cx| {
                s.stage_pick_now(Some(id.into()));
                cx.notify();
            });
            settle(cx, &window);
            fill(cx, &window, &mut cmds, &events);
        }
    }
    if screen.name == "board-rules-open" {
        let _ = window.update(cx, |s, _, _| s.stage_open.extend(["rule-House rules-0", "rule-Lessons-0"].map(str::to_owned)));
    }
    if screen.name == "board-open" {
        let _ = window.update(cx, |s, _, _| s.stage_pick = Some("tab12".into()));
    }
    if real_tasks().is_some()
        && let Ok(id) = std::env::var("TESSEL_SHOTS_PICK")
    {
        let _ = window.update(cx, |s, _, _| s.stage_pick = Some(id));
    } else if matches!(screen.name, "board-task" | "board-task-changes" | "board-task-activity" | "board-swatches") {
        let _ = window.update(cx, |s, _, _| s.stage_pick = Some("t1a2b".into()));
    }
    if screen.name.starts_with("viewer") {
        settle(cx, &window);
        let _ = window.update(cx, |s, _, cx| {
            let id = std::env::var("TESSEL_SHOTS_PICK").unwrap_or_else(|_| "t1a2b".into());
            let mut shown = s.tasks.iter().find(|t| t.id == id).map(|t| t.shots.clone()).unwrap_or_default();
            if shown.is_empty() {
                shown = ["cart", "checkout", "expired-code"].iter().flat_map(|n| [1100, 1440].map(|w| format!("{n}@{w}.png"))).collect();
            }
            s.open_viewer(id, shown, 1, cx);
        });
        settle(cx, &window);
        fill(cx, &window, &mut cmds, &events);
        settle(cx, &window);
        let _ = window.update(cx, |s, _, cx| match screen.name {
            "viewer-zoomed" => (0..3).for_each(|_| s.zoom_step(true, None, cx)),
            "viewer-full" => s.fill_viewer(true, cx),
            _ => {}
        });
        if screen.name == "viewer-notes" {
            let _ = window.update(cx, |s, window, cx| {
                for (x, y, text) in [(0.93, 0.08, "Hide UDP looks disabled. Make it a toggle that shows whether it's on"), (0.86, 0.32, "Say which user can stop it, and keep a Stop button here that explains why it's off"), (0.3, 0.6, "Lots of empty room: use bigger rows")] {
                    s.mark_spot(x, y, window, cx);
                    s.viewer.input.update(cx, |i, cx| i.set_value(text.to_owned(), window, cx));
                }
            });
        }
    }
    let part = match screen.name {
        "board-task-changes" => Some(crate::shell::task_page::Part::Changes),
        "board-task-activity" => Some(crate::shell::task_page::Part::Activity),
        _ => None,
    };
    if let Some(part) = part {
        let _ = window.update(cx, |s, _, _| s.stage_part = part);
    }
    if let Some(id) = match screen.name {
        "board-task-draft" => Some("t9c0d"),
        "board-task-failing" => Some("td4e7"),
        _ => None,
    } {
        let _ = window.update(cx, |s, _, _| s.stage_pick = Some(id.into()));
    }
    if screen.name == "board-task-busy" {
        let _ = window.update(cx, |s, _, _| s.stage_pick = Some("t3c4d".into()));
    }
    if screen.name == "board-blocked" {
        let _ = window.update(cx, |s, _, _| s.stage_pick = Some("tc8a5".into()));
    }
    if screen.name.starts_with("chat-menu") {
        settle(cx, &window);
        let _ = cx.update_window(window.into(), |_, window, cx| window.click("pane-conversation-more", cx));
        settle(cx, &window);
        if screen.name.ends_with("-scripts") {
            let _ = cx.update_window(window.into(), |_, window, cx| window.click("pane-conversation-scripts", cx));
        }
    }
    if screen.name == "panel-remarks" {
        use crate::shell::remarks::About;
        use gpui_kit::component::diff::{DiffLineRange, DiffSide};
        let _ = window.update(cx, |s, window, cx| {
            let path = s.ws.selected.clone().unwrap_or_default();
            let mut on = |from: usize, to: usize, text: &str| {
                s.remark_on(About::Chat(sid(1)), &DiffLineRange::new(path.clone(), DiffSide::Modified, from, to), window, cx);
                s.remarks.input.update(cx, |i, cx| i.set_value(text.to_owned(), window, cx));
            };
            on(14, 16, "Expired codes should say when they expired, not just that they did. Support gets asked this every week.");
            on(19, 19, "Round down here");
        });
    }
    if screen.name.starts_with("new") {
        let _ = window.update(cx, |_, _, cx| cx.notify());
    }
    if let Some(what) = screen.name.strip_prefix("new-from-") {
        use crate::shell::starts::{Listed, Shelf};
        let _ = window.update(cx, |s, _, _| {
            if let Some(repo) = s.new_folder() {
                s.starts.lists.insert(repo, Listed::Here(demo::starts()));
            }
            s.starts.shelf = match what {
                "pr" | "chosen" => Shelf::Pulls,
                "issue" => Shelf::Issues,
                _ => Shelf::Branches,
            };
        });
        settle(cx, &window);
        let _ = cx.update_window(window.into(), |_, window, cx| window.click("start-from", cx));
        settle(cx, &window);
        if what == "chosen" {
            let _ = cx.update_window(window.into(), |_, window, cx| window.click("start-pr-214", cx));
        }
    }
    if screen.name.starts_with("chat-to-fix") {
        if let Some(ev) = demo::pull_request(sid(1), &demo::FAILED) {
            let _ = events.send(ev);
        }
        let _ = window.update(cx, |s, _, _| s.ask_to_fix(sid(1)));
        let _ = events.send(UiEvent::Answer { tag: "pr.feedback", result: Ok(Response::PrFeedback { feedback: demo::to_fix() }) });
        settle(cx, &window);
        if screen.name.ends_with("open") {
            for id in ["fix-check-unit", "fix-finding-0", "fix-tick-c2"] {
                let _ = cx.update_window(window.into(), |_, window, cx| window.click(id, cx));
                settle(cx, &window);
            }
        }
    }
    if screen.name == "chat-grip" {
        let _ = cx.update_window(window.into(), |_, window, cx| window.click("pane-conversation-header", cx));
    }
    if screen.name == "chat-context" {
        let _ = cx.update_window(window.into(), |_, window, cx| window.click("context", cx));
    }
    if matches!(screen.name, "new-typed" | "new-starting") {
        let _ = window.update(cx, |s, window, cx| s.new_prompt.update(cx, |i, cx| i.set_value("Let people pay with a saved card", window, cx)));
        settle(cx, &window);
        if screen.name == "new-starting" {
            let _ = cx.update_window(window.into(), |_, window, cx| window.click("create", cx));
        }
    }
    if screen.name == "palette-said" {
        let said = |n: u128, by_you: bool, part: &str| tessel_proto::Said { session: sid(n), item: tessel_proto::ItemId::from("said"), at_ms: now(), by_you, part: part.into() };
        let _ = window.update(cx, |s, window, cx| {
            s.palette_ui.input.update(cx, |i, cx| i.set_value("coupon", window, cx));
            s.palette_ui.said_for = "coupon".into();
        });
        let messages = vec![
            said(1, true, "…a coupon that expired yesterday still takes 20% off at checkout, and nobody noticed until support got three emails about it on the same morning"),
            said(3, false, "The coupon check runs before the cart total is final, so an empty cart passes it."),
        ];
        let _ = events.send(UiEvent::Answer { tag: "palette.said", result: Ok(Response::Found { messages }) });
    }
    if screen.name == "board-palette" {
        let _ = window.update(cx, |s, window, cx| {
            s.stage_pick = Some("t1a2b".into());
            s.open_palette(cx);
            s.palette_ui.input.update(cx, |i, cx| i.set_value("this task", window, cx));
        });
    }
    if screen.name == "board-snoozed" {
        let mut all = sessions(shot);
        for s in all.iter_mut().filter(|s| s.id == sid(7)) {
            s.snoozed_until = Some(now() + 3 * 3_600_000);
        }
        let _ = events.send(UiEvent::Sessions(all));
        let _ = window.update(cx, |s, _, _| {
            s.show_snoozed = true;
            s.snoozing = Some(crate::shell::later::Later::Session(sid(6)));
        });
    }
    if screen.name.starts_with("settings-agents") {
        let rule = |id: &str, repo: &str, rule: &str| tessel_proto::Allowed { id: id.into(), repo: repo.into(), rule: tessel_proto::AllowRule { tool: "Bash".into(), rule: rule.into() }, since_ms: now() };
        let allowed = vec![rule("a1", "/Users/you/code/shop", "cargo test *"), rule("a2", "/Users/you/code/shop", "kubectl get pods *"), rule("a3", "/Users/you/code/billing", "pnpm run lint")];
        let _ = events.send(UiEvent::Answer { tag: "standing", result: Ok(Response::Allowed { allowed }) });
        let names = [("U07UBCSSQH3".to_owned(), "seb".to_owned()), ("U0ANADEV1".to_owned(), "ana".to_owned())].into_iter().collect();
        let _ = events.send(UiEvent::Answer { tag: "slack.people", result: Ok(Response::SlackPeople { names }) });
    }
    let to_fix = screen.name.starts_with("chat-to-fix");
    if to_fix || matches!(screen.name, "chat-checks" | "chat-grip" | "pane-checks") {
        let failed: &[&str] = if to_fix { &demo::FAILED } else { &["lint"] };
        if let Some(ev) = demo::pull_request(sid(1), failed) {
            let _ = events.send(ev);
        }
        let mut all = sessions(shot);
        if let Some(s) = all.first_mut() {
            s.pr = Some(tessel_proto::PrWatch { url: "https://github.com/acme/shop/pull/42".into(), number: 42, standing: tessel_proto::PrStanding::Failed, failed: failed.iter().map(|n| (*n).to_owned()).collect(), merge: false });
        }
        let _ = events.send(UiEvent::Sessions(all));
        settle(cx, &window);
    }
    if screen.name.starts_with("chat-pr-") {
        let failed = screen.name == "chat-pr-failed";
        let mut all = sessions(shot);
        for s in all.iter_mut().filter(|s| s.goal == "Coupons at checkout") {
            s.run_state = tessel_proto::RunState::Idle;
            s.activity = None;
            s.pr = Some(tessel_proto::PrWatch {
                url: "https://github.com/acme/shop/pull/42".into(),
                number: 42,
                standing: if failed { tessel_proto::PrStanding::Failed } else { tessel_proto::PrStanding::Running },
                failed: if failed { demo::FAILED.map(str::to_owned).to_vec() } else { Vec::new() },
                merge: !failed,
            });
            if !failed {
                s.proof = None;
            }
            s.attention = failed.then(|| tessel_proto::Attention { reason: tessel_proto::AttentionReason::Blocked, since_ms: now() - 60_000, seq: 9, note: Some(format!("2 checks failed on #42: {}", demo::FAILED.join(", "))) });
        }
        let _ = events.send(UiEvent::Sessions(all));
        settle(cx, &window);
    }
    if screen.name == "chat-limit" {
        let mut all = sessions(shot);
        if let Some(s) = all.first_mut() {
            s.run_state = RunState::Idle;
            s.attention = None;
            s.waiting = Some(tessel_proto::LimitWait { until_ms: now() + 2 * 3_600_000, carries_on: true });
        }
        if let Some(s) = all.get_mut(1) {
            s.run_state = RunState::Idle;
            s.attention = None;
            s.waiting = Some(tessel_proto::LimitWait { until_ms: now() + 2 * 3_600_000, carries_on: true });
        }
        let window = |name: &str, used: f64, hours: i64, status: &str| UsageWindow { name: name.into(), used, resets_at: Some((now() / 1000) as i64 + hours * 3600), status: status.into() };
        let _ = events.send(UiEvent::Usage(vec![window("five_hour", 1.0, 2, "rejected"), window("seven_day", 0.76, 72, "allowed_warning")], Some(tessel_proto::Account { email: "you@example.com".into(), plan: "Max 20x".into(), org: String::new() })));
        let _ = events.send(UiEvent::Sessions(all));
    }
    if screen.name == "panel-find" {
        let _ = window.update(cx, |s, window, cx| {
            s.files_search.update(cx, |i, cx| i.set_value("coupon", window, cx));
            s.find_soon(cx);
        });
        settle(cx, &window);
        let Ok(found) = serde_json::from_value(demo::found("coupon")) else { panic!("the demo's search fits its type") };
        let _ = events.send(UiEvent::Answer { tag: "files.find", result: Ok(found) });
        settle(cx, &window);
    }
    if screen.name.starts_with("chat-queued") {
        let mut all = sessions(shot);
        if let Some(s) = all.first_mut() {
            s.run_state = RunState::Working;
            s.activity = Some("editing coupon.rs".into());
            s.activity_since_ms = Some(now() - 42_000);
            s.attention = None;
            s.queued = vec!["Also keep coupons off gift cards".into(), "Then run the checkout tests again and show me the diff".into(), "Write the release note".into()];
        }
        let _ = events.send(UiEvent::Sessions(all));
        settle(cx, &window);
        if screen.name == "chat-queued-drag" {
            drag_queued(cx, &window);
        }
    }
    if screen.name == "board-fresh" {
        let _ = window.update(cx, |s, _, cx| {
            s.talk.chats = [4, 5, 6].map(sid).to_vec();
            let about = s.board_projects().first().map(|r| format!("{}{r}", crate::shell::agents::TEAM));
            s.talk_new(about, cx);
            s.board_attachments = vec![tessel_proto::Attachment { name: "stock-badge.png".into(), media_type: "image/png".into(), data: String::new(), element: None }];
        });
    }
    if ["board-slack", "board-approve"].contains(&screen.name) {
        let _ = window.update(cx, |s, _, _| {
            s.talk.chats = [4, 5].map(sid).to_vec();
            s.foreman = Some(sid(61));
            s.stage_pick = Some("talk".into());
        });
        let _ = events.send(UiEvent::Sessions(sessions(shot).into_iter().chain(slack_chats()).collect()));
        settle(cx, &window);
        let _ = events.send(slack_snapshot());
        if screen.name == "board-approve" {
            let run = |id: &str, about: &str, command: &str| serde_json::from_value(serde_json::json!({"request_id": id, "tool": "Bash", "input": {"command": command, "description": about}, "is_question": false})).expect("a request");
            let list = format!("kubectl get deploy,sts,cronjob -A -l managed-by=orchard -o json | python3 -I -c '\nimport json, sys\nitems = json.load(sys.stdin)[\"items\"]\nfor i in items:\n{}'", "    print(i[\"kind\"], i[\"metadata\"][\"namespace\"], i[\"metadata\"][\"name\"])\n".repeat(16));
            let pending = vec![run("p1", "Scale the orphaned staging deployment to zero", "kubectl get deploy phantom -n ysws-phantom-staging -o wide && kubectl scale deployment/phantom -n ysws-phantom-staging --replicas=0 && sleep 8; kubectl get deploy,rs,pods,hpa -n ysws-phantom-staging"), run("p2", "Look for other orphans", &list)];
            let _ = events.send(UiEvent::Pending { session: sid(61), pending });
        }
        settle(cx, &window);
    }
    if ["board-talk", "board-asked", "board-question", "board-long", "board-put-away", "board-long-open", "board-long-live"].contains(&screen.name) {
        let question = screen.name == "board-question";
        let talk = screen.name != "board-asked";
        let _ = window.update(cx, |s, _, _| {
            s.foreman = Some(sid(4));
            if talk {
                s.stage_pick = Some("talk".into());
                s.talk.chats = [4, 5, 6, 1, 2, 3].map(sid).to_vec();
            }
        });
        settle(cx, &window);
        let _ = events.send(match screen.name {
            _ if question => question_snapshot(),
            "board-long" | "board-put-away" | "board-long-open" => long_talk(false),
            "board-long-live" => long_talk(true),
            _ => talk_snapshot(),
        });
        settle(cx, &window);
        if screen.name == "board-long-live" {
            let busy = |mut s: SessionSummary| {
                if s.id == sid(4) {
                    s.run_state = RunState::Working;
                    s.activity = Some("checking the config still parses".into());
                    s.activity_since_ms = Some(now() - 6_000);
                }
                s
            };
            let _ = events.send(UiEvent::Sessions(sessions(shot).into_iter().map(busy).collect()));
            settle(cx, &window);
        }
        let _ = window.update(cx, |s, _, cx| {
            if screen.name == "board-put-away" {
                s.can_undo(vec![crate::shell::project::Gone::Chat(sid(2))], None);
            }
            if screen.name.starts_with("board-long") {
                return;
            }
            let from = s.items_of(sid(4)).and_then(|i| i.iter().find(|i| i.seq == 8)).map_or(0, |i| i.created_ms);
            for t in s.tasks.iter_mut().filter(|t| t.id == "t3c4d" || t.title.contains("webhooks")) {
                t.filed_by = Some(sid(4));
                t.created_ms = from;
            }
            cx.notify();
        });
    }
    if screen.name == "board-long-open" {
        let _ = window.update(cx, |s, _, cx| {
            s.work_open.insert(ItemId::from("g2"));
            s.toggle_tool(sid(4), ItemId::from("g4"), 3, cx);
            s.toggle_tool(sid(4), ItemId::from("g11"), 10, cx);
            s.remeasure_rows(sid(4), 0..13, cx);
            cx.notify();
        });
        settle(cx, &window);
    }
    if screen.name == "board-team" {
        let _ = window.update(cx, |s, _, _| s.stage_pick = Some("team:/Users/you/code/shop".into()));
    }
    if screen.name == "board-many-all" {
        let _ = window.update(cx, |s, _, _| s.stage_pick = Some("all".into()));
    }
    if screen.name == "board-all" {
        let _ = window.update(cx, |s, _, _| s.stage_pick = Some("all".into()));
        settle(cx, &window);
        for (n, steps) in [(2u128, vec![("Read", "src/product/stock.rs"), ("Edit", "src/product/stock.rs"), ("Grep", "low_stock"), ("Edit", "src/product/view.rs"), ("Bash", "cargo test -q stock")]), (3u128, vec![("Read", "src/hooks/retry.rs"), ("Edit", "src/hooks/retry.rs"), ("Write", "tests/retry_test.rs"), ("Bash", "cargo test -q -p hooks")])] {
            let _ = events.send(work_snapshot(n, &steps));
        }
    }
    if let Some(kind) = screen.name.strip_prefix("chat-").filter(|k| ["working", "permission", "reply", "question", "plan", "failed", "stalled"].contains(k)).or_else(|| screen.name.ends_with("-surfaces").then_some("surfaces")) {
        let snap = demo::busy(sessions(shot).remove(0), kind);
        if let UiEvent::Snapshot(s) = &snap {
            let _ = events.send(UiEvent::Session(s.summary.clone()));
        }
        let _ = events.send(snap);
    }
    if let Some(which) = screen.name.strip_prefix("sheet-") {
        use crate::shell::projects::Sheet;
        let sheet = match which {
            "clone" => Sheet::Clone,
            "folder" => Sheet::Folder,
            _ => Sheet::Create,
        };
        let _ = window.update(cx, |s, window, cx| {
            s.open_sheet(sheet, cx);
            if which == "folder" {
                s.project_parent.update(cx, |i, cx| i.set_value("/Users/you/code", window, cx));
                s.browse_host("/Users/you/code".into());
            }
        });
    }
    if screen.name == "settings-hosts-many" {
        let _ = window.update(cx, |s, _, _| {
            let hosts = [
                serde_json::json!({"id": "devbox", "name": "devbox", "ssh": "sam@devbox.example.com", "transport": "quic", "address": "devbox.example.com:7731", "fingerprint": "SHA256:abc"}),
                serde_json::json!({"id": "review", "name": "review", "ssh": "", "transport": "vercel", "address": "https://review.vercel.run", "vercel": {"name": "review", "vcpus": 4}}),
                serde_json::json!({"id": "builder", "name": "builder", "ssh": "sam@builder.example.com"}),
            ];
            s.hosts.list.hosts = hosts.into_iter().filter_map(|h| serde_json::from_value(h).ok()).collect();
            s.hosts.run = Some(setup_run("builder".into(), false));
            s.hosts.net_open = true;
        });
    }
    if let Some(step) = screen.name.strip_prefix("host-").filter(|s| *s != "new") {
        let _ = window.update(cx, |s, _, _| set_up_box(s, step));
    }
    if screen.name == "settings-notifications-time" {
        settle(cx, &window);
        let _ = cx.update_window(window.into(), |_, window, cx| window.click("quiet-from-open", cx));
    }
    if screen.name == "settings-shortcuts-search" {
        let _ = window.update(cx, |s, window, cx| s.shortcut_search.update(cx, |i, cx| i.set_value("chat", window, cx)));
    }
    if screen.name == "settings-shortcuts-clash" {
        settle(cx, &window);
        let _ = cx.update_window(window.into(), |_, window, cx| window.click("shortcut-app.sidebar", cx));
        settle(cx, &window);
        let _ = cx.update_window(window.into(), |_, window, cx| window.press("shift-cmd-f", cx));
    }
    if screen.name == "deleted" {
        settle(cx, &window);
        let _ = cx.update_window(window.into(), |_, window, cx| window.click("nav-deleted", cx));
    }
    if screen.name == "archived-chat" {
        let _ = window.update(cx, |s, _, cx| s.open(sid(1), cx));
    }
    if screen.name == "archived" {
        settle(cx, &window);
        let _ = cx.update_window(window.into(), |_, window, cx| window.click("nav-archived", cx));
    }
    if screen.name.starts_with("archived-menu") {
        let chat = sid(if screen.name.ends_with("-busy") { 2 } else { 3 });
        settle(cx, &window);
        let _ = cx.update_window(window.into(), |_, window, cx| {
            window.hover(chat.0, cx);
            window.click(gpui_kit::SharedString::from(format!("session-{chat}-more")), cx);
        });
    }
    if screen.name == "archived-palette" {
        let _ = window.update(cx, |s, window, cx| {
            s.open_palette(cx);
            s.palette_ui.input.update(cx, |i, cx| i.set_value("coupons", window, cx));
        });
    }
    if screen.name == "layout-broken" {
        let _ = window.update(cx, |s, _, _| s.ui_error = crate::ui::parse(r#"{"root": {"type": "row", "children": [{"type": "pannes"}]}}"#).err());
    }
    if screen.name.ends_with("-notice") {
        settle(cx, &window);
        fill(cx, &window, &mut cmds, &events);
        let _ = window.update(cx, |s, _, _| {
            if screen.name.starts_with("board") {
                s.notice.task = Some("tab12".into());
                s.task_answer(Err("tab12 is landed: it's merged already: file a new task for more".into()));
            } else {
                s.failed_in(Some(sid(1)), "logo.svg can't be attached. pictures and PDFs can; for anything else, mention its path".into());
            }
        });
    }
    if screen.name.starts_with("settings-") && screen.name.ends_with("-end") {
        settle(cx, &window);
        let _ = cx.update_window(window.into(), |_, window, cx| window.scroll("settings-body", gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-2000.))), cx));
    }
    settle(cx, &window);
    fill(cx, &window, &mut cmds, &events);
    Ok(Scene { window, cmds, _events: events, scratch })
}

pub fn run(dir: &Path, dark: bool) -> Result<Vec<PathBuf>, String> {
    gpui_apple::seen::read();
    crate::shell::INDOORS.store(true, std::sync::atomic::Ordering::Relaxed);
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut cx = test_app();
    let mut saved: Vec<PathBuf> = Vec::new();
    let only = std::env::var("TESSEL_SHOTS_ONLY").ok();
    for screen in SCREENS {
        if only.as_deref().is_some_and(|o| !screen.name.starts_with(o)) {
            continue;
        }
        let scene = open_scene(&mut cx, screen, saved.first().map(PathBuf::as_path), dark)?;
        gpui_apple::seen::watch();
        let frame = cx.capture_screenshot(scene.window.into()).map_err(|e| format!("picturing {}: {e:#}", screen.name))?;
        let path = dir.join(format!("{}.png", screen.name));
        let scale = frame.width() as f32 / f32::from(shot_size().width);
        let parts = cx.update_window(scene.window.into(), |_, window, _| parts_of(window)).unwrap_or_default();
        for p in problems(&gpui_apple::seen::take(), &parts, scale) {
            println!("{}\t{}\t{}\t{}\t{:.0},{:.0}", screen.name, p.kind, p.near, p.said, p.at.x, p.at.y);
        }
        save(frame, &path)?;
        saved.push(path);
        scene.close(&mut cx);
    }
    Ok(saved)
}

pub(crate) fn set_up_box(s: &mut Shell, step: &str) {
    use crate::shell::setup_flow::{SignIn, Step};
    if step.starts_with("vercel") {
        if let Some(f) = s.hosts.form.as_mut() {
            f.set_vercel(true);
            f.set_changing_token(step.ends_with("-token"));
        }
        return;
    }
    let Ok(host) = serde_json::from_value(serde_json::json!({"id": "devbox", "name": "devbox", "ssh": "sam@devbox.example.com"})) else { return };
    let host = s.hosts.list.add(host);
    let Some(f) = s.hosts.flow.as_mut() else { return };
    f.inv = tessel_remote::carry::Inventory { claude_md: Some(6200), settings: true, skills: 14, commands: 3, agents: 0, mcp: 4, git: Some(("Sam".into(), "sam@example.com".into())), gh: true, claude: true };
    f.carry = tessel_remote::carry::Carry::suggested(&f.inv);
    if step.starts_with("bring") {
        f.step = Step::Bring;
        match step {
            "bring-skipped" => f.sign_in = SignIn::Later,
            "bring-code" => f.sign_in = SignIn::Waiting { url: Some("https://claude.ai/oauth/authorize".into()), wants_code: true },
            _ => {}
        }
        return;
    }
    f.step = Step::Setup;
    f.host = Some(host.clone());
    s.hosts.run = Some(setup_run(host, step == "ready"));
}

fn branch(n: u128) -> String {
    if n == 1 { "coupons".into() } else { format!("tessel/t{n}") }
}

fn setup_run(host: String, ready: bool) -> crate::shell::hosts::SetupRun {
    let step = |name: &str, notes: &[&str]| (name.to_owned(), notes.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>());
    let mut steps = vec![step(&format!("Reaching sam@{host}.example.com over ssh"), &[]), step(&format!("Copying tessel to {host} (linux x86_64)"), &["tesseld, 12.3 MB"])];
    if ready {
        steps[1].1.push("tesselctl, 4.1 MB".into());
        steps.extend([step("Letting this Mac in", &[]), step("Starting tessel's service", &[]), step("Installing Claude Code", &[]), step("Bringing your Claude", &["1.4 MB"]), step("Connecting over QUIC", &[])]);
    }
    crate::shell::hosts::SetupRun {
        host,
        steps,
        progress: (!ready).then_some((4_300_000, 12_900_000)),
        done: ready.then_some(Ok(())),
        switch_after: false,
        started: std::time::Instant::now() - Duration::from_secs(38),
        took: ready.then_some(Duration::from_secs(38)),
    }
}

fn changed(path: &str) -> tessel_proto::task::FileStat {
    let diff = demo_diff(path);
    let count = |sign: char| diff.lines().skip(3).filter(|l| l.starts_with(sign)).count() as u32;
    tessel_proto::task::FileStat { path: path.into(), added: count('+'), removed: count('-') }
}

fn demo_diff(path: &str) -> String {
    let body = match path {
        "src/cart/coupon.rs" => "@@ -10,7 +10,10 @@ impl Coupon {\n     pub fn apply(&self, line: &Line) -> Money {\n-        let base = line.price;\n+        let base = line.sale.unwrap_or(line.price);\n+        if self.expired(now()) {\n+            return Money::ZERO;\n+        }\n         match self.kind {\n             Kind::Percent(p) => base * p / 100,\n-            Kind::Fixed(f) => f,\n+            Kind::Fixed(f) => f.min(base),\n         }\n     }\n",
        "src/cart/view.rs" => "@@ -40,2 +40,5 @@ fn summary(cart: &Cart) -> Html {\n     rows.push(line(\"Subtotal\", cart.subtotal()));\n+    if let Some(c) = &cart.coupon {\n+        rows.push(line(&format!(\"Coupon {}\", c.code), -cart.discount()));\n+    }\n     rows.push(total(cart.total()));\n",
        "src/product/stock.rs" => "@@ -8,4 +8,9 @@ impl Product {\n     pub fn stock(&self) -> u32 {\n         self.stock\n     }\n+\n+    pub fn stock_left(&self, cache: &Counts) -> Option<u32> {\n+        let left = cache.get(self.id).unwrap_or(self.stock);\n+        (left <= LOW).then_some(left)\n+    }\n }\n",
        "src/hooks/retry.rs" => "@@ -21,5 +21,8 @@ impl Hook {\n     fn next_try(&self) -> Option<Duration> {\n-        None\n+        if self.age() > DAY {\n+            return None;\n+        }\n+        Some((FIRST * 2u32.pow(self.tries)).min(MOST))\n     }\n \n     fn send(&self) -> Result<Status> {\n",
        "src/sitemap.rs" => "@@ -0,0 +1,11 @@\n+pub fn sitemap(shop: &Shop) -> Xml {\n+    let mut out = Xml::new(\"urlset\");\n+    for page in shop.pages().filter(|p| p.public) {\n+        out.push(url(&page.path, page.changed));\n+    }\n+    for product in shop.products() {\n+        out.push(url(&product.path(), product.changed));\n+    }\n+    out\n+}\n+\n",
        "src/search/pods.rs" => "@@ -14,4 +14,7 @@ impl Search {\n     pub fn run(&self, pods: &[Pod]) -> Matches {\n-        self.one(&pods[0])\n+        let mut all: Vec<Match> = pods.iter().flat_map(|p| self.one(p)).collect();\n+        all.sort_by_key(|m| m.at);\n+        all.dedup_by_key(|m| (m.at, m.line));\n+        all.into()\n     }\n }\n",
        "src/export/csv.rs" => "@@ -0,0 +1,8 @@\n+pub fn rows(table: &Table) -> String {\n+    let mut out = header(&table.columns);\n+    for row in &table.rows {\n+        out.push_str(&line(row));\n+    }\n+    out\n+}\n+\n",
        _ => "@@ -0,0 +1,6 @@\n+#[test]\n+fn coupon_stacks_with_sale() {\n+    let cart = cart_with(sale(68, 54), coupon(\"SPRING10\"));\n+    assert_eq!(cart.total(), Money::cents(4860));\n+}\n+\n",
    };
    let old = if body.starts_with("@@ -0,0") { "/dev/null".to_owned() } else { format!("a/{path}") };
    format!("diff --git a/{path} b/{path}\n--- {old}\n+++ b/{path}\n{body}")
}

fn long_snapshot(open: SessionSummary, n: u64) -> UiEvent {
    let item = |k: u64, body: ItemBody| Item { id: ItemId::from(format!("b{k}").as_str()), parent: None, seq: k, order: k, created_ms: now() - 900_000 + k * 1000, body };
    let mut items = Vec::new();
    for k in 0..n {
        let body = match k % 4 {
            0 => ItemBody::User { text: format!("step {k}: make the cart handle coupons that stack with a sale price"), attachments: vec![] },
            1 => ItemBody::Tool { tool: "Bash".into(), input: serde_json::json!({"command": format!("cargo test -q coupon_{k}")}), status: ToolStatus::Ok, output: Some("test result: ok. 12 passed".into()), started_ms: None, finished_ms: None },
            2 => ItemBody::Tool { tool: "Edit".into(), input: serde_json::json!({"file_path": format!("src/cart/coupon_{k}.rs"), "old_string": "let base = line.price;", "new_string": "let base = line.sale.unwrap_or(line.price);"}), status: ToolStatus::Ok, output: None, started_ms: None, finished_ms: None },
            _ => ItemBody::Text { text: format!("Round {k}: **coupons** now apply after the sale price.\n\n- percent codes take a share of the sale price\n- fixed codes never go below zero\n\n```rust\nfn apply(&self, line: &Line) -> Money {{\n    let base = line.sale.unwrap_or(line.price);\n    base * self.percent / 100\n}}\n```\n\nThe tests in `src/cart/coupon_{k}.rs` cover both."), streaming: false },
        };
        items.push(item(k + 1, body));
    }
    items.push(item(n + 1, ItemBody::Text { text: "Streaming: ".into(), streaming: true }));
    UiEvent::Snapshot(Box::new(SessionSnapshot { summary: open, items, has_more: false, pending: vec![] }))
}

fn pct(mut v: Vec<f64>, p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    v[((v.len() - 1) as f64 * p).round() as usize]
}

pub fn bench_scroll() -> Result<String, String> {
    let platform = gpui_kit::platform::current_platform(false);
    let mut cx = VisualTestAppContext::with_asset_source(platform, Arc::new(crate::icons::Icons));
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::theme::add_fonts(cx);
        crate::bind_keys(cx);
    });
    let (cmd_tx, _cmds) = mpsc::unbounded_channel();
    let (events, event_rx) = mpsc::unbounded_channel();
    let scratch = std::env::temp_dir().join(format!("tessel-bench-{}", uuid::Uuid::new_v4()));
    let _ = std::fs::create_dir_all(&scratch);
    let launch = Launch { dark: Some(false), ui: Some(scratch.join("ui.json")), open: Some(sid(1).to_string()), ..Default::default() };
    let window = cx
        .open_offscreen_window(size(px(1440.), px(900.)), move |window, cx| cx.new(|cx| Shell::new(Bridge { cmds: cmd_tx }, event_rx, launch, window, cx)))
        .map_err(|e| format!("opening a window: {e:#}"))?;
    let all: Vec<SessionSummary> = (1..=30u128).map(|n| chat(n, &format!("Task number {n}"), if n <= 3 { RunState::Working } else { RunState::Idle }, 0.1 * n as f64, None)).collect();
    let open = all[0].clone();
    for ev in [UiEvent::Connected, UiEvent::On { host: None, via: "this Mac".into() }, UiEvent::DaemonSettings(DaemonSettings::default()), UiEvent::Sessions(all), long_snapshot(open, 400)] {
        let _ = events.send(ev);
    }
    settle(&mut cx, &window);
    let mut out = serde_json::Map::new();
    let mut run = |cx: &mut VisualTestAppContext, name: &str, x: f32| {
        for up in [true, false] {
            let (mut handled, mut drawn, mut whole) = (Vec::new(), Vec::new(), Vec::new());
            let parts = || crate::shell::part::RENDERS.load(std::sync::atomic::Ordering::Relaxed);
            let shells = |cx: &mut VisualTestAppContext| window.update(cx, |s, _, _| (s.renders, s.render_us)).unwrap_or_default();
            let (parts_before, shell_before) = (parts(), shells(cx));
            for _ in 0..90 {
                cx.advance_clock(Duration::from_millis(8));
                let start = std::time::Instant::now();
                let _ = cx.update_window(window.into(), |_, window, cx| {
                    let delta = gpui_kit::ScrollDelta::Pixels(point(px(0.), px(if up { 23. } else { -23. })));
                    window.dispatch_event(gpui_kit::PlatformInput::Scroll(gpui_kit::ScrollEvent { position: point(px(x), px(520.)), delta, modifiers: Default::default(), touch_phase: gpui_kit::TouchPhase::Moved, source: gpui_kit::ScrollSource::Pointer }), cx);
                });
                cx.run_until_parked();
                handled.push(start.elapsed().as_secs_f64() * 1000.);
                let draw = std::time::Instant::now();
                let _ = cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx));
                drawn.push(draw.elapsed().as_secs_f64() * 1000.);
                whole.push(start.elapsed().as_secs_f64() * 1000.);
            }
            let shell_after = shells(cx);
            let n = shell_after.0.saturating_sub(shell_before.0);
            out.insert(format!("{name} {}", if up { "up" } else { "down" }), serde_json::json!({
                "event_ms": pct(handled, 0.5),
                "draw_ms": pct(drawn, 0.5),
                "p50": pct(whole.clone(), 0.5),
                "p95": pct(whole.clone(), 0.95),
                "max": pct(whole, 1.0),
                "shell_renders": n,
                "shell_ms": (shell_after.1 - shell_before.1) as f64 / 1000. / n.max(1) as f64,
                "part_renders": parts() - parts_before,
            }));
        }
    };
    run(&mut cx, "chat", 800.);
    for (cmd, args) in [("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] {
        let args: serde_json::Value = serde_json::from_str(args).unwrap_or_default();
        let _ = window.update(&mut cx, |s, window, cx| s.exec(cmd, &args, window, cx));
        settle(&mut cx, &window);
    }
    let _ = events.send(UiEvent::Answer { tag: "tasks", result: Ok(Response::Tasks { tasks: real_tasks().unwrap_or_else(|| tasks(false)) }) });
    settle(&mut cx, &window);
    let pages = std::env::var("TESSEL_BENCH_PAGES").unwrap_or_else(|_| "now,all,map,issues,teams".into());
    for page in pages.split(',') {
        let _ = window.update(&mut cx, |s, _, cx| s.open_task(page.to_owned(), cx));
        settle(&mut cx, &window);
        run(&mut cx, page, 800.);
    }
    let _ = window.update(&mut cx, |_, window, _| window.remove_window());
    let _ = std::fs::remove_dir_all(&scratch);
    serde_json::to_string_pretty(&out).map_err(|e| e.to_string())
}

pub fn bench_render() -> Result<String, String> {
    let platform = gpui_kit::platform::current_platform(false);
    let mut cx = VisualTestAppContext::with_asset_source(platform, Arc::new(crate::icons::Icons));
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::theme::add_fonts(cx);
        crate::bind_keys(cx);
    });
    let (cmd_tx, _cmds) = mpsc::unbounded_channel();
    let (events, event_rx) = mpsc::unbounded_channel();
    let scratch = std::env::temp_dir().join(format!("tessel-bench-{}", uuid::Uuid::new_v4()));
    let _ = std::fs::create_dir_all(&scratch);
    let launch = Launch { dark: Some(false), ui: Some(scratch.join("ui.json")), open: Some(sid(1).to_string()), ..Default::default() };
    let window = cx
        .open_offscreen_window(size(px(1440.), px(900.)), move |window, cx| cx.new(|cx| Shell::new(Bridge { cmds: cmd_tx }, event_rx, launch, window, cx)))
        .map_err(|e| format!("opening a window: {e:#}"))?;
    let working = std::env::var("TESSEL_BENCH_WORKING").ok().and_then(|v| v.parse::<u128>().ok()).unwrap_or(25);
    let all: Vec<SessionSummary> = (1..=30u128).map(|n| chat(n, &format!("Task number {n}"), if n <= working { RunState::Working } else { RunState::Idle }, 0.1 * n as f64, None)).collect();
    let open = all[0].clone();
    for ev in [UiEvent::Connected, UiEvent::On { host: None, via: "this Mac".into() }, UiEvent::DaemonSettings(DaemonSettings::default()), UiEvent::Sessions(all), long_snapshot(open, 400)] {
        let _ = events.send(ev);
    }
    settle(&mut cx, &window);
    if std::env::var("TESSEL_BENCH_VIEW").is_ok_and(|v| v == "factory") {
        for (cmd, args) in [("app.factory", r#"{"on": true}"#), ("app.view", r#"{"view": "factory"}"#)] {
            let args: serde_json::Value = serde_json::from_str(args).unwrap_or_default();
            let _ = window.update(&mut cx, |s, window, cx| s.exec(cmd, &args, window, cx));
            settle(&mut cx, &window);
        }
        let many: Vec<Task> = (0..6)
            .flat_map(|n| {
                tasks(false).into_iter().map(move |mut t| {
                    t.id = format!("{}{n}", t.id);
                    t
                })
            })
            .collect();
        let _ = events.send(UiEvent::Answer { tag: "tasks", result: Ok(Response::Tasks { tasks: real_tasks().unwrap_or(many) }) });
        settle(&mut cx, &window);
    }
    let renders = |cx: &mut VisualTestAppContext| window.update(cx, |s, _, _| s.renders).unwrap_or(0);
    let frame = |cx: &mut VisualTestAppContext| {
        let start = std::time::Instant::now();
        cx.run_until_parked();
        let _ = cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx));
        start.elapsed().as_secs_f64() * 1000.0
    };
    let transcripts = || crate::shell::compose::TRANSCRIPT_RENDERS.load(std::sync::atomic::Ordering::Relaxed);
    let before = renders(&mut cx);
    let render_us_before = window.update(&mut cx, |s, _, _| s.render_us).unwrap_or(0);
    let rows_before = transcripts();
    let stages = || crate::shell::part::RENDERS.load(std::sync::atomic::Ordering::Relaxed);
    let stage_before = stages();
    let mut idle_frames = Vec::new();
    for _ in 0..120 {
        cx.advance_clock(Duration::from_millis(16));
        idle_frames.push(frame(&mut cx));
    }
    let idle = renders(&mut cx) - before;
    let shell_ms = (window.update(&mut cx, |s, _, _| s.render_us).unwrap_or(0) - render_us_before) as f64 / 1000.0 / idle.max(1) as f64;
    let idle_rows = transcripts() - rows_before;
    let idle_stage = stages() - stage_before;
    let mut forced = Vec::new();
    let forced_before = stages();
    for _ in 0..40 {
        let _ = window.update(&mut cx, |_, _, cx| cx.notify());
        forced.push(frame(&mut cx));
        cx.advance_clock(Duration::from_millis(16));
    }
    let forced_stage = stages() - forced_before;
    let mut streaming = Vec::new();
    let mut offset = "Streaming: ".len() as u64;
    for k in 0..80 {
        let text = format!("token{k} ");
        let _ = events.send(UiEvent::Delta { session: sid(1), item_id: ItemId::from("b401"), offset, text: text.clone() });
        offset += text.len() as u64;
        cx.advance_clock(Duration::from_millis(16));
        streaming.push(frame(&mut cx));
    }
    let mut selecting = Vec::new();
    let own = (0..100u64).rev().map(|k| gpui_kit::ElementId::from(gpui_kit::SharedString::from(format!("bubble-b{}", k * 4 + 1)))).find_map(|id| cx.update_window(window.into(), |_, window, _| window.try_find(id).map(|b| b.bounds())).ok().flatten());
    if let Some(b) = own {
        use gpui_kit::InputEvent as _;
        let send = |cx: &mut VisualTestAppContext, ev: gpui_kit::PlatformInput| {
            let _ = cx.update_window(window.into(), |_, window, cx| window.dispatch_event(ev, cx));
        };
        let at = |x: f32| gpui_kit::point(b.left() + px(15. + x), b.top() + px(18.));
        send(&mut cx, gpui_kit::MouseDownEvent { button: gpui_kit::MouseButton::Left, position: at(0.), modifiers: Default::default(), click_count: 1, first_mouse: false }.to_platform_input());
        for k in 0..60 {
            let start = std::time::Instant::now();
            send(&mut cx, gpui_kit::MouseMoveEvent { position: at(k as f32 * 4.), pressed_button: Some(gpui_kit::MouseButton::Left), modifiers: Default::default() }.to_platform_input());
            let moved = start.elapsed().as_secs_f64() * 1000.0;
            selecting.push(moved + frame(&mut cx));
        }
        send(&mut cx, gpui_kit::MouseUpEvent { button: gpui_kit::MouseButton::Left, position: at(240.), modifiers: Default::default(), click_count: 1 }.to_platform_input());
    }
    let ids: Vec<String> = window.update(&mut cx, |s, _, _| s.tasks.iter().map(|t| t.id.clone()).collect()).unwrap_or_default();
    let mut pages: Vec<(f64, String)> = Vec::new();
    for page in ["now", "all", "talk", "teams"].map(String::from).into_iter().chain(ids) {
        let _ = window.update(&mut cx, |s, _, cx| s.open_task(page.clone(), cx));
        pages.push((frame(&mut cx), page));
    }
    pages.sort_by(|a, b| b.0.total_cmp(&a.0));
    let slowest = pages.iter().take(5).map(|(ms, page)| format!("{page} {ms:.0}")).collect::<Vec<_>>().join(", ");
    let _ = window.update(&mut cx, |_, window, _| window.remove_window());
    let _ = std::fs::remove_dir_all(&scratch);
    Ok(format!(
        "{{\"selecting_moves\": {}, \"selecting_ms_p50\": {:.1}, \"selecting_ms_p95\": {:.1}, \"pages\": {}, \"page_ms_p50\": {:.1}, \"slowest_page_ms\": \"{slowest}\", \"idle_renders_per_s\": {:.1}, \"idle_part_renders_per_s\": {:.1}, \"part_renders_per_forced_frame\": {:.2}, \"idle_transcript_renders_per_s\": {:.1}, \"idle_frame_ms_p50\": {:.2}, \"idle_shell_render_ms\": {:.2}, \"frame_ms_p50\": {:.2}, \"frame_ms_p95\": {:.2}, \"streaming_frame_ms_p50\": {:.2}, \"streaming_frame_ms_p95\": {:.2}}}",
        selecting.len(),
        pct(selecting.clone(), 0.5),
        pct(selecting, 0.95),
        pages.len(),
        pct(pages.iter().map(|p| p.0).collect(), 0.5),
        idle as f64 / (120.0 * 0.016),
        idle_stage as f64 / (120.0 * 0.016),
        forced_stage as f64 / 40.0,
        idle_rows as f64 / (120.0 * 0.016),
        pct(idle_frames, 0.5),
        shell_ms,
        pct(forced.clone(), 0.5),
        pct(forced, 0.95),
        pct(streaming.clone(), 0.5),
        pct(streaming, 0.95)
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_demo_diffs_parse() {
        for path in ["src/cart/coupon.rs", "src/cart/view.rs", "tests/coupon.rs", "src/product/stock.rs", "src/hooks/retry.rs", "src/sitemap.rs", "src/search/pods.rs", "src/export/csv.rs"] {
            let files = gpui_kit::component::diff::DiffFile::parse(&super::demo_diff(path));
            assert!(files.as_ref().is_ok_and(|f| f.len() == 1), "{path}: {:?}", files.err());
        }
    }
}
