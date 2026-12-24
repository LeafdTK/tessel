use crate::bridge::{Cmd, UiEvent};
use serde_json::{Value, json};
use tessel_proto::item::{Item, ItemBody};
use tessel_proto::{ItemId, ModelInfo, PermissionRequest, Request, RequestId, Response, SessionId, SessionSnapshot, SessionSummary, term::TermInfo};

fn now() -> u64 {
    super::now()
}

fn made<T: serde::de::DeserializeOwned>(what: &str, v: Value) -> Option<T> {
    serde_json::from_value(v).map_err(|e| eprintln!("the demo {what} doesn't fit its type: {e}")).ok()
}

const CODE: &str = "use crate::money::Money;\n\npub struct Coupon {\n    pub code: String,\n    pub kind: Kind,\n    pub expires_ms: Option<u64>,\n}\n\nimpl Coupon {\n    pub fn apply(&self, line: &Line) -> Money {\n        let base = line.sale.unwrap_or(line.price);\n        if self.expired(now()) {\n            return Money::ZERO;\n        }\n        match self.kind {\n            Kind::Percent(p) => base * p / 100,\n            Kind::Fixed(f) => f.min(base),\n        }\n    }\n}\n";

fn changes() -> Value {
    json!([
        {"path": "src/cart/coupon.rs", "status": "modified", "added": 5, "removed": 2},
        {"path": "src/cart/view.rs", "status": "modified", "added": 3, "removed": 0},
        {"path": "tests/coupon_stacks_with_sale_and_never_goes_below_zero.rs", "status": "added", "added": 6, "removed": 0},
        {"path": "assets/coupon.png", "status": "untracked", "added": 0, "removed": 0, "binary": true}
    ])
}

fn answer(req: &Request) -> Option<Response> {
    if let Request::Shot { path } = req {
        use base64::Engine as _;
        let png = base64::engine::general_purpose::STANDARD.encode(std::fs::read(path).ok()?);
        return Some(Response::Shot { path: path.clone(), png });
    }
    if let Some(r) = super::goal::answer(req) {
        return Some(r);
    }
    let t = now();
    let v = match req {
        Request::GitLog { .. } => {
            let c = |sha: &str, parents: &[&str], refs: &[&str], author: &str, ago_min: u64, subject: &str| json!({"sha": format!("{sha}0000000000000000000000000000000000"), "parents": parents.iter().map(|p| format!("{p}0000000000000000000000000000000000")).collect::<Vec<_>>(), "refs": refs, "author": author, "time_ms": t - ago_min * 60_000, "subject": subject});
            json!({"kind": "git_log", "log": {"more": false, "commits": [
                c("a1b2c3", &["d4e5f6"], &["HEAD -> coupons"], "Sam", 4, "feat: a coupon field in the cart"),
                c("d4e5f6", &["778899", "abcdef"], &[], "Sam", 32, "Merge branch 'stock'"),
                c("abcdef", &["112233"], &["stock"], "Ana", 58, "feat: show stock left on the product page"),
                c("778899", &["112233"], &["origin/main", "main"], "Ana", 300, "fix: totals round half up"),
                c("112233", &["445566"], &["v1.4.0"], "Sam", 1500, "chore: release 1.4.0"),
                c("445566", &[], &[], "Sam", 4000, "feat: start")
            ]}})
        }
        Request::GitWorkTree { .. } => json!({"kind": "work_tree", "tree": {"is_repo": true, "staged": [{"path": "src/cart/view.rs", "status": "modified", "added": 1, "removed": 0}], "unstaged": [{"path": "src/cart/coupon.rs", "status": "modified", "added": 2, "removed": 1}]}}),
        Request::Processes => json!({"kind": "processes", "procs": [
            {"pid": 4021, "ppid": 1, "session": super::sid(2), "name": "vite", "command": "node node_modules/.bin/vite --port 5173", "kind": "command", "age_secs": 5400, "rss_bytes": 183_000_000u64, "cpu": 1.4, "ports": [5173], "children": 2, "left_behind": true},
            {"pid": 4090, "ppid": 800, "session": super::sid(2), "name": "cargo", "command": "cargo test -q product::stock --workspace --all-features", "kind": "command", "age_secs": 42, "rss_bytes": 912_000_000u64, "cpu": 312.0, "children": 9},
            {"pid": 4100, "ppid": 800, "session": super::sid(3), "name": "Chromium", "command": "chromium --headless", "kind": "browser", "age_secs": 600, "rss_bytes": 402_000_000u64, "cpu": 0.2, "children": 6}
        ]}),
        Request::FolderInfo { path } => json!({"kind": "folder_info", "git_root": path}),
        Request::Folders { path } => json!({"kind": "folders", "path": if path.is_empty() { "/Users/you/code" } else { path.as_str() }, "folders": ["billing", "docs", "infrastructure-and-deployment-configs", "shop", "website"], "repo": false}),
        Request::FsIndex { .. } => json!({"kind": "paths", "paths": ["src/cart/coupon.rs", "src/cart/view.rs", "src/money.rs", "README.md"], "more": false}),
        Request::FsSearch { text, .. } => found(text),
        Request::FsRead { path, .. } => json!({"kind": "file", "file": {"path": path, "text": CODE, "binary": false, "truncated": false, "size": CODE.len()}}),
        Request::GitDiff { path, .. } => json!({"kind": "diff", "diff": {"path": path, "unified": super::demo_diff(path)}}),
        Request::Scripts { .. } | Request::ScriptsSave { .. } => json!({"kind": "scripts", "port": 5170, "scripts": {"setup": "npm ci", "actions": [{"id": "dev", "command": "npm run dev -- --port $TESSEL_PORT", "icon": "globe", "default": true}, {"id": "test", "command": "cargo test --workspace", "icon": "flask-conical"}]}}),
        Request::DeletedSessions => json!({"kind": "deleted", "sessions": [
            {"id": super::sid(41), "goal": "Try a two-column checkout", "cwd": "/Users/you/tessel/workspaces/shop/two-column", "created_ms": t - 90_000_000, "deleted_ms": t - 7_200_000, "workspace_removed": true, "kept_work": true}
        ]}),
        Request::Workflows { .. } => json!({"kind": "workflows", "workflows": [workflow()]}),
        Request::IssueList { .. } => json!({"kind": "issue_list", "issues": [
            {"number": 57, "title": "Search field clips its placeholder", "url": "https://github.com/you/shop/issues/57", "labels": ["bug"]},
            {"number": 61, "title": "Cart badge doesn't update after removing the last item while the drawer is still open", "url": "https://github.com/you/shop/issues/61", "labels": ["bug", "cart"]},
            {"number": 64, "title": "Add Apple Pay at checkout", "url": "https://github.com/you/shop/issues/64", "labels": ["enhancement"]}
        ]}),
        Request::Rules { .. } | Request::RulesFor { .. } => json!({"kind": "rules", "rulebook": {
            "rules": [
                {"id": "money", "title": "Money is never a float", "path": ".tessel/rules/money.md", "paths": ["src/**/*.rs"], "check": {"kind": "match", "pattern": "f64", "within": "added", "must": false}, "severity": "block", "body": "Use Money, in cents."},
                {"id": "copy", "title": "Buttons say what they do", "path": ".tessel/rules/copy.md", "paths": [], "check": {"kind": "look"}, "severity": "warn", "body": "Save changes, not Submit."},
                {"id": "scope", "title": "Only what was asked", "path": "", "paths": [], "check": {"kind": "judge"}, "severity": "block", "body": "Nothing else changes.", "builtin": true}
            ],
            "knowledge": [{"id": "stock", "title": "How stock counts are cached", "path": ".tessel/knowledge/stock.md", "paths": [], "body": "The cache is refreshed every minute."}],
            "scenarios": [
                {"id": "coupon", "title": "Checking out with a coupon", "path": ".tessel/scenarios/coupon.md", "paths": [], "body": "Add a shoe, use SPRING10, pay."},
                {"id": "refund", "title": "Refunding half an order", "path": ".tessel/scenarios/refund.md", "paths": [], "body": "Refund one of two.", "holdout": true}
            ],
            "guidance": ["CLAUDE.md"], "verify": ["cargo test -q", "cargo clippy -q -- -D warnings"], "problems": []
        }}),
        Request::Learned { .. } | Request::LearnedRemove { .. } => json!({"kind": "learned", "learned": [
            {"id": "l1", "at_ms": t - 86_400_000, "goal": "Refunds", "repo": "/Users/you/code/shop", "when": "changing a page that shows a list", "lesson": "Try it with no rows, one row and a name of 60 letters before calling it done", "steps": ["t1"], "words": ["list"], "seen": 3},
            {"id": "l2", "at_ms": t - 172_800_000, "goal": "Refunds", "repo": "/Users/you/code/shop", "when": "running the checkout tests", "lesson": "Start the payment stub first, or every test waits for a minute", "steps": ["t2"], "words": ["checkout"], "here": true, "seen": 1}
        ]}),
        Request::SlackPeople { ids } => json!({"kind": "slack_people", "names": ids.iter().map(|id| (id.clone(), json!("Sam Ortiz"))).collect::<serde_json::Map<_, _>>()}),
        Request::TaskEvents { .. } => json!({"kind": "task_events", "events": []}),
        Request::BrowserEngine => json!({"kind": "browser_engine", "engine": {"name": "Chrome", "path": "/Applications/Google Chrome.app"}}),
        Request::SlackChannels => json!({"kind": "slack_channels", "channels": []}),
        Request::Keys => return Some(super::keys()),
        Request::Profile => return Some(Response::Profile { profile: super::profile(), found: super::found() }),
        Request::Metrics => return Some(Response::Metrics { metrics: super::metrics() }),
        _ => return None,
    };
    made(&format!("{:?}", v["kind"]), v)
}

pub fn workflow() -> Value {
    json!({"id": "release", "path": "/Users/you/code/shop/.tessel/workflows/release.toml", "name": "Release notes", "icon": "scroll-text", "description": "Write what changed since the last release", "say": [], "folder": null,
        "inputs": [
            {"id": "since", "label": "Since", "kind": "select", "options": {"from": "list", "choices": [{"value": "v1.4.0", "label": "v1.4.0"}, {"value": "v1.3.0", "label": "v1.3.0"}]}},
            {"id": "tone", "label": "Tone", "kind": "text", "placeholder": "Plain and short", "optional": true},
            {"id": "breaking", "label": "Include breaking changes", "kind": "toggle", "default": true}
        ],
        "steps": [
            {"id": "read", "name": "Read the changes", "does": {"kind": "shell", "text": "git log --oneline v1.4.0..HEAD"}},
            {"id": "write", "name": "Write the notes", "does": {"kind": "prompt", "text": "Write release notes from these commits."}, "doc": true}
        ], "on": [], "problems": []})
}

pub fn reply(cmd: &Cmd) -> Vec<UiEvent> {
    let one = |e: Option<UiEvent>| e.into_iter().collect::<Vec<_>>();
    match cmd {
        Cmd::Ask { tag, req } => one(answer(req).map(|r| UiEvent::Answer { tag, result: Ok(r) })),
        Cmd::Git(session) => one(made("git", json!({"is_repo": true, "branch": super::branch(session.0.as_u128()), "base": "origin/main", "ahead": 3, "files": changes(), "added": 14, "removed": 2})).map(|summary| UiEvent::Git { session: *session, summary })),
        Cmd::Diff { session, path } => one(made("diff", json!({"path": path, "unified": super::demo_diff(path), "old": "", "new": CODE})).map(|diff| UiEvent::Diff { session: *session, diff })),
        Cmd::List { session, path } => {
            let entries = if path.is_empty() || path == "." {
                json!([{"name": "assets", "is_dir": true}, {"name": "src", "is_dir": true}, {"name": "tests", "is_dir": true}, {"name": "Cargo.toml", "is_dir": false, "size": 812}, {"name": "README.md", "is_dir": false, "size": 2048}])
            } else if path == "src" {
                json!([{"name": "cart", "is_dir": true}, {"name": "main.rs", "is_dir": false, "size": 420}])
            } else {
                json!([{"name": "coupon.rs", "is_dir": false, "size": 900}, {"name": "view.rs", "is_dir": false, "size": 700}, {"name": "a_file_with_a_very_long_name_that_has_to_be_cut_somewhere.rs", "is_dir": false, "size": 900}])
            };
            one(made("folder", entries).map(|entries| UiEvent::Dir { session: *session, path: path.clone(), entries }))
        }
        Cmd::Read { session, path } => one(made("file", json!({"path": path, "text": CODE, "binary": false, "truncated": false, "size": CODE.len()})).map(|file| UiEvent::File { session: *session, file })),
        Cmd::Pr(session) => one(pull_request(*session, &["lint"])),
        Cmd::WorkflowOptions { workflow, input, .. } => {
            let choice = |v: &str| tessel_proto::Choice { value: v.into(), label: v.into(), note: None };
            vec![UiEvent::Choices { workflow: workflow.clone(), input: input.clone(), result: Ok(vec![choice("v1.4.0"), choice("v1.3.0")]) }]
        }
        Cmd::Models => vec![UiEvent::Models(models(), Vec::new())],
        Cmd::TermOpen { pane, session, .. } => {
            let Some(info) = made::<TermInfo>("terminal", json!({"id": 77, "title": "zsh", "cwd": "/Users/you/code/shop-1", "cols": 80, "rows": 24, "session": session, "command": []})) else { return Vec::new() };
            let id = info.id;
            vec![UiEvent::TermOpened { pane: pane.clone(), session: *session, info }, UiEvent::TermOutput(id, b"\x1b[32m~/code/shop-1\x1b[0m coupons $ cargo test -q coupon\r\n\r\nrunning 6 tests\r\n......\r\ntest result: \x1b[32mok\x1b[0m. 6 passed; 0 failed\r\n\r\n\x1b[32m~/code/shop-1\x1b[0m coupons $ ".to_vec())]
        }
        _ => Vec::new(),
    }
}

pub(super) const FAILED: [&str; 2] = ["unit tests (ubuntu-latest, stable)", "lint"];

pub(super) fn pull_request(session: SessionId, failed: &[&str]) -> Option<UiEvent> {
    let state = |name: &str| if failed.contains(&name) { "failing" } else { "passing" };
    let checks: Vec<Value> = FAILED.iter().map(|n| json!({"name": n, "state": state(n), "url": "https://github.com/acme/shop/actions/runs/1"})).chain([json!({"name": "preview", "state": "pending"})]).collect();
    made("pull request", json!({"pr": {"number": 42, "title": "Coupons at checkout", "url": "https://github.com/acme/shop/pull/42", "state": "OPEN", "base": "main", "head": "coupons", "checks": checks}})).map(|status| UiEvent::Pr { session, status })
}

fn models() -> Vec<ModelInfo> {
    let m = |value: &str, id: &str, name: &str, description: &str| ModelInfo { value: value.into(), id: id.into(), name: name.into(), description: description.into(), efforts: ["low", "medium", "high"].map(str::to_owned).to_vec(), fast: value == "opus" };
    vec![m("opus", "claude-opus-5-6", "Opus 5.6", "Most capable for everyday work"), m("sonnet", "claude-sonnet-5-6", "Sonnet 5.6", "Fast and capable"), m("haiku", "claude-haiku-5-5", "Haiku 5.5", "Fastest"), m("claude-fable-5-2", "claude-fable-5-2", "Fable 5.2", "For the hardest work")]
}

const PLAN: &str = "1. A `Coupon` type with percent and fixed kinds\n2. Check codes on the server\n3. A field in the cart, with the error under it\n\n**Not included:** stacking several coupons.";

const REPLY: &str = "Hi Ana,\n\nThanks for writing. We've found everything we hold under this address: your account, 14 orders, and two support conversations.\n\nWe've deleted the account and both conversations today. The orders stay for seven years, because tax law asks us to keep invoices, and nothing else is done with them. After that they're deleted too.\n\nIf you ever used another address with us, send it over and we'll look there as well.\n\nYou can also complain to your data protection authority if you think we got this wrong.\n\nSam";

fn pending(kind: &str) -> Vec<PermissionRequest> {
    let base = |tool: &str, input: Value| PermissionRequest { request_id: RequestId::from("r1"), tool_item: None, tool: tool.into(), input, description: None, is_question: false, plan: None, suggestions: vec![], always: vec![] };
    match kind {
        "permission" => vec![PermissionRequest { always: ["kubectl rollout restart *", "kubectl rollout status *"].map(|r| tessel_proto::AllowRule { tool: "Bash".into(), rule: r.into() }).into(), ..base("Bash", json!({"command": "kubectl rollout restart deploy/shop-api -n production && kubectl rollout status deploy/shop-api -n production --timeout=120s", "description": "Restart the shop's API"})) }],
        "reply" => vec![PermissionRequest { always: vec![tessel_proto::AllowRule { tool: "mcp__mail__send_reply".into(), rule: String::new() }], ..base("mcp__mail__send_reply", json!({"to": "ana@example.com", "subject": "Re: Delete my account please", "body": REPLY})) }],
        "question" => vec![PermissionRequest {
            is_question: true,
            ..base("AskUserQuestion", json!({"questions": [
                {"header": "Sale items", "question": "Should a coupon apply on top of a sale price?", "options": [{"label": "Apply to the sale price", "description": "Customers get both discounts"}, {"label": "Apply to the full price", "description": "Whichever is lower wins"}, {"label": "Not on sale items", "description": "The coupon skips them"}]},
                {"header": "Limits", "question": "Which limits should a coupon have?", "multiSelect": true, "options": [{"label": "One per order"}, {"label": "One per customer"}, {"label": "An expiry date"}]}
            ]}))
        }],
        "plan" => vec![PermissionRequest { plan: Some(PLAN.into()), ..base("ExitPlanMode", json!({"plan": PLAN})) }],
        _ => Vec::new(),
    }
}

pub fn busy(mut summary: SessionSummary, kind: &str) -> UiEvent {
    use tessel_proto::item::{NoticeLevel, ToolStatus};
    use tessel_proto::{Attention, AttentionReason, RunState};
    let session: SessionId = summary.id;
    let item = |n: u64, body: ItemBody| Item { id: ItemId::from(format!("i{n}").as_str()), parent: None, seq: n, order: n, created_ms: now() - 200_000 + n * 1000, body };
    let tool = |name: &str, input: Value, status: ToolStatus, output: Option<&str>| ItemBody::Tool { tool: name.into(), input, status, output: output.map(str::to_owned), started_ms: Some(now() - 60_000), finished_ms: (status == ToolStatus::Ok || status == ToolStatus::Failed).then(|| now() - 40_000) };
    let mut items = vec![
        item(1, ItemBody::User { text: "Coupons at checkout: a code field in the cart, percent or fixed amount, with an expiry.".into(), attachments: vec!["cart.png".into()] }),
        item(2, ItemBody::Thinking { text: "The sale price and the coupon both change the total, so the order matters.".into(), streaming: false }),
        item(3, tool("Read", json!({"file_path": "src/cart/coupon.rs"}), ToolStatus::Ok, Some(CODE))),
        item(4, tool("Edit", json!({"file_path": "src/cart/coupon.rs", "old_string": "let base = line.price;", "new_string": "let base = line.sale.unwrap_or(line.price);"}), ToolStatus::Ok, None)),
        item(5, tool("Bash", json!({"command": "cargo test -q coupon", "description": "Run the coupon tests"}), ToolStatus::Failed, Some("test coupon_stacks_with_sale ... FAILED\nassertion failed: left == right"))),
        item(6, ItemBody::Text { text: "One test failed: a fixed coupon goes below zero on a cheap item. Fixing that next.\n\n| Kind | Before | After |\n|---|---|---|\n| Percent | 10% of price | 10% of sale price |\n| Fixed | full amount | never below zero |\n\n```rust\nKind::Fixed(f) => f.min(base),\n```".into(), streaming: false }),
    ];
    let attention = |reason| Some(Attention { reason, since_ms: now() - 240_000, seq: 6, note: None });
    match kind {
        "permission" | "reply" => {
            summary.run_state = RunState::NeedsPermission;
            summary.attention = attention(AttentionReason::NeedsPermission);
        }
        "question" => {
            summary.run_state = RunState::NeedsInput;
            summary.attention = attention(AttentionReason::NeedsInput);
        }
        "plan" => {
            summary.run_state = RunState::NeedsPermission;
            summary.attention = attention(AttentionReason::NeedsPermission);
            summary.permission_mode = Some("plan".into());
            summary.activity = Some("has a plan for you to review".into());
            items.push(item(7, tool("ExitPlanMode", json!({"plan": PLAN}), ToolStatus::AwaitingPermission, None)));
        }
        "failed" => {
            summary.run_state = RunState::Errored;
            summary.attention = attention(AttentionReason::Errored);
            let error = r#"API Error: 529 {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#;
            items.push(item(7, ItemBody::Text { text: error.into(), streaming: false }));
            items.push(item(8, ItemBody::Notice { level: NoticeLevel::Error, text: error.into() }));
        }
        "stalled" => {
            summary.run_state = RunState::Stalled;
            summary.attention = None;
            summary.activity = Some("running cargo test".into());
            summary.activity_since_ms = Some(now() - 900_000);
            items.push(item(7, tool("Bash", json!({"command": "cargo test --workspace"}), ToolStatus::Running, None)));
        }
        _ => {
            summary.run_state = RunState::Working;
            summary.attention = None;
            summary.activity = Some("running cargo test".into());
            summary.activity_since_ms = Some(now() - 12_000);
            items.push(item(7, tool("Bash", json!({"command": "cargo test --workspace"}), ToolStatus::Running, None)));
        }
    }
    if kind == "surfaces" {
        items.push(item(8, ItemBody::Surface { surface: "progress".into(), region: "pane".into(), node: json!({"k": "card", "p": {"title": "Migration", "status": "Running", "tone": "info"}, "c": [{"k": "progress", "p": {"value": 0.62, "label": "Tables"}}, {"k": "kv", "p": {"rows": [["Moved", "31 of 50"], ["Failed", "0"]]}}, {"k": "bars", "p": {"items": [{"label": "orders", "value": 120}, {"label": "customers", "value": 48}], "unit": "k rows"}}]}) }));
    }
    let _ = session;
    UiEvent::Snapshot(Box::new(SessionSnapshot { summary, items, has_more: false, pending: pending(kind) }))
}

pub(super) fn found(text: &str) -> serde_json::Value {
    json!({"kind": "in_files", "text": text, "more": false, "files": [
            {"path": "src/cart/coupon.rs", "lines": [{"line": 3, "text": "pub struct Coupon {"}, {"line": 9, "text": "impl Coupon {"}]},
            {"path": "tests/coupon_stacks_with_sale_and_never_goes_below_zero.rs", "lines": [{"line": 8, "text": "let coupon = Coupon::percent(20).expires(yesterday());"}]},
            {"path": "src/cart/view.rs", "lines": [{"line": 77, "text": "field(\"Coupon code\", &mut self.coupon)"}]},
            {"path": "README.md", "lines": [{"line": 19, "text": "Coupons apply after the sale price."}]}
        ]})
}

pub(super) fn starts() -> tessel_proto::Starts {
    let ago = |minutes: u64| now() - minutes * 60_000;
    let branch = |name: &str, minutes: u64, author: &str, subject: &str| tessel_proto::BranchInfo { name: name.into(), local: true, updated_ms: ago(minutes), author: author.into(), subject: subject.into(), ..Default::default() };
    let pull = |number: u64, title: &str, branch: &str, author: &str, minutes: u64| tessel_proto::PullInfo { number, title: title.into(), branch: branch.into(), base: "main".into(), author: author.into(), updated_ms: ago(minutes), ..Default::default() };
    let issue = |number: u64, title: &str, labels: &[&str]| tessel_proto::task::IssueInfo { number, title: title.into(), url: format!("https://github.com/acme/shop/issues/{number}"), labels: labels.iter().map(|l| (*l).to_owned()).collect() };
    tessel_proto::Starts {
        repo: "/Users/you/code/shop".into(),
        branches: vec![
            tessel_proto::BranchInfo { default: true, checked_out: Some("/Users/you/code/shop".into()), ..branch("main", 12, "Ada Park", "Round totals down to the cent") },
            branch("checkout/express-pay-with-saved-cards-and-gift-balance", 95, "Sam Ortiz", "Keep the gift balance when a saved card is declined at checkout"),
            tessel_proto::BranchInfo { checked_out: Some("/Users/you/code/shop-1".into()), ..branch("coupons", 180, "Ada Park", "Refuse expired codes") },
            branch("footer-links", 1700, "Kim Lee", "List every product in the footer"),
            branch("deps/december", 4300, "renovate", "Update the payment client to 14.2"),
            branch("stock-left", 9000, "Sam Ortiz", "Show how many are left on the product page"),
        ],
        prs: vec![
            pull(214, "Express pay with saved cards and gift balance, for returning customers", "checkout/express-pay-with-saved-cards-and-gift-balance", "samortiz", 95),
            tessel_proto::PullInfo { checked_out: Some("/Users/you/code/shop-1".into()), ..pull(42, "Coupons at checkout", "coupons", "samortiz", 180) },
            tessel_proto::PullInfo { draft: true, ..pull(211, "List every product in the footer", "footer-links", "kimlee", 1700) },
            tessel_proto::PullInfo { fork: Some("helpful-stranger".into()), edits_off: true, ..pull(208, "Fix a typo in the refund email", "patch-1", "helpful-stranger", 2900) },
        ],
        issues: vec![issue(219, "Refunding half an order sends the customer two emails", &["bug", "payments"]), issue(216, "Let people save more than one delivery address", &["feature"]), issue(190, "Dark mode for order emails", &[])],
        github: Some("acme/shop".into()),
        ..Default::default()
    }
}

pub(super) fn to_fix() -> tessel_proto::PrFeedback {
    let comment = |id: &str, author: &str, text: &str, review: Option<&str>, at: Option<(&str, u32)>| tessel_proto::PrComment { id: id.into(), author: author.into(), text: text.into(), review: review.map(str::to_owned), path: at.map(|a| a.0.to_owned()), line: at.map(|a| a.1), url: Some("https://github.com/acme/shop/pull/42#discussion".into()) };
    tessel_proto::PrFeedback {
        number: 42,
        title: "Coupons at checkout".into(),
        url: "https://github.com/acme/shop/pull/42".into(),
        base: "main".into(),
        head: "coupons".into(),
        conflicts: true,
        checks: vec![tessel_proto::FailedCheck {
            id: "check-unit".into(),
            name: FAILED[0].into(),
            url: Some("https://github.com/acme/shop/actions/runs/1".into()),
            log: "running 214 tests\ntest cart::coupon::fixed_never_below_zero ... FAILED\n\nassertion `left == right` failed\n  left: Money(-250)\n right: Money(0)\n  at src/cart/coupon.rs:17:31\n\ntest result: FAILED. 213 passed; 1 failed".into(),
        }, tessel_proto::FailedCheck {
            id: "check-lint".into(),
            name: FAILED[1].into(),
            url: Some("https://github.com/acme/shop/actions/runs/1".into()),
            log: "error: this `if` has identical blocks\n  --> src/cart/coupon.rs:12:9".into(),
        }],
        comments: vec![
            comment("c1", "ana-dev", "This rounds up for half cents. Accounting wants it rounded down, the same way the refund code does it, or the two won't add up at the end of the month.", Some("changes requested"), Some(("src/cart/coupon.rs", 16))),
            comment("c2", "kimlee", "Can the field keep focus after a refused code?", None, Some(("src/cart/view.rs", 12))),
        ],
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::{Request, answer};

    #[test]
    fn every_demo_answer_fits_its_type() {
        let s = tessel_proto::SessionId(uuid::Uuid::nil());
        let missing: Vec<Request> = [
            Request::GitLog { session: s, skip: 0, limit: 10 },
            Request::GitWorkTree { session: s },
            Request::Processes,
            Request::FolderInfo { path: "/x".into() },
            Request::Folders { path: String::new() },
            Request::FsIndex { session: s },
            Request::FsSearch { session: s, text: "coupon".into() },
            Request::FsRead { session: s, path: "a.rs".into() },
            Request::GitDiff { session: s, path: "a.rs".into(), at: None, index: None },
            Request::Scripts { session: s },
            Request::DeletedSessions,
            Request::Workflows { cwd: None },
            Request::IssueList { repo: "/x".into() },
            Request::RulesFor { repo: "/x".into() },
            Request::TaskEvents { since: None, task: None, limit: 1 },
            Request::TaskLook { id: "gb05".into(), frame: true },
            Request::Lessons { task: "goal-busy".into() },
            Request::BrowserEngine,
            Request::SlackChannels,
        ]
        .into_iter()
        .filter(|req| answer(req).is_none())
        .collect();
        assert!(missing.is_empty(), "{missing:?}");
    }
}
