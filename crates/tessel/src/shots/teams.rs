use super::{chat, now, sid};
use serde_json::{Value, json};
use tessel_proto::item::{Item, ItemBody, ToolStatus};
use tessel_proto::team::{Team, TeamDraft};
use tessel_proto::{ItemId, Response, RunState, SessionSnapshot, SessionSummary};

const MIN: u64 = 60_000;
const HOUR: u64 = 60 * MIN;

pub fn scene(name: &str) -> bool {
    name.starts_with("teams") || name.ends_with("-proposed") || name.starts_with("room-") || name.starts_with("map-teams")
}

pub fn room(name: &str) -> Option<&'static str> {
    Some(match name {
        "room-working" => "engineering",
        "room-needs" | "room-private" => "gdpr",
        "room-idle" => "deadlines",
        "room-chat" => "general",
        "room-broken" => "partners",
        "room-long" => "renewals",
        "room-menu" => "engineering",
        "teams-edit" => "gdpr",
        _ => return None,
    })
}

fn flow(id: &str, name: &str, icon: &str, about: &str, steps: Value, on: Value) -> Value {
    json!({"id": id, "path": format!("/Users/you/.tessel/teams/{}.yaml", id.replace('/', "/workflows/")), "name": name, "icon": icon, "description": about, "steps": steps, "on": on})
}

fn step(name: &str, by: &str) -> Value {
    json!({"id": name.to_lowercase(), "name": name, "by": by, "does": {"kind": "prompt", "text": "…"}})
}

fn all() -> Value {
    let what = json!([{"id": "what", "label": "What it should do", "kind": "long", "placeholder": "Export the table as CSV"}, {"id": "repo", "label": "Repository", "kind": "text", "placeholder": "~/code/app"}]);
    let mut feature = flow("engineering/feature", "Build a feature", "hammer", "A spec first, then the change, tested and reviewed", json!([step("Write the spec", "Planner"), {"id": "file", "name": "File the work", "does": {"kind": "task", "text": "{{what}}"}}]), json!([]));
    feature["inputs"] = what;
    json!([
        {"id": "engineering", "name": "Engineering", "kind": "Code", "icon": "hammer", "about": "Plans, builds, tests and reviews changes to your code, and opens the pull requests.", "goal": "Every change works when someone uses it, not only when its tests pass.",
            "members": [
                {"name": "Planner", "role": "plan", "does": "Turns what you asked for into a spec that says what changes and for whom."},
                {"name": "Builder", "role": "build", "does": "Writes the change in a workspace of its own, in the style of the code around it."},
                {"name": "Tester", "role": "test", "does": "Runs the app and uses the change the way a person would."},
                {"name": "Designer", "role": "look", "does": "Looks at every screen the change touches and sends back what looks wrong."},
                {"name": "Reviewer", "role": "review", "does": "Reads the whole change without having seen it before."}
            ],
            "projects": ["shop", "lantern"], "calls": ["general"], "lead": sid(90),
            "workflows": [feature, flow("engineering/fix", "Fix a bug", "bug", "Reproduces it, finds the cause, then fixes that", json!([step("Find the cause", "Planner")]), json!([])), flow("engineering/checkup", "Check a repository", "activity", "Runs what it has, and files whatever is broken", json!([step("Check", "Tester")]), json!([]))],
            "memory": ["Migrations on the shop database need a lock timeout", "The shop's end-to-end tests want the payment stub running first, or each of them waits for a minute", "Sam reviews anything that touches refunds"]},
        {"id": "general", "name": "General", "kind": "Everyday", "icon": "compass", "about": "Looks things up, writes things down, and checks both before you see them.", "goal": "An answer you can act on, with where it came from.",
            "members": [{"name": "Researcher", "does": "Goes to the primary source and keeps the link beside every claim."}, {"name": "Writer", "does": "Writes in plain words, with the point first."}, {"name": "Checker", "does": "Opens the sources and tries to prove each claim wrong."}],
            "lead": sid(91),
            "workflows": [flow("general/look-into", "Look into something", "search", "An answer with its sources, checked by someone who didn't write it", json!([step("Research", "Researcher"), step("Check", "Checker"), step("Answer", "Writer")]), json!([])), flow("general/write", "Write something", "pencil", "A draft, read by someone who wasn't there, then the final version", json!([step("Draft", "Writer"), step("Read it cold", "Checker"), step("Finish it", "Writer")]), json!([]))]},
        {"id": "gdpr", "name": "GDPR requests", "kind": "Compliance", "icon": "shield", "about": "Reads people's data requests, finds what you hold on them, and drafts the reply for you to send.", "goal": "Every request answered within a month, with nothing sent before you've read it.",
            "members": [{"name": "Reader", "does": "Works out who is asking, which right they're using, and when an answer is due."}, {"name": "Finder", "does": "Looks for the person in every place it can reach. Never guesses a match."}, {"name": "Drafter", "does": "Writes the reply in plain words, answering exactly what was asked."}, {"name": "Checker", "does": "Compares the reply with the request, and looks for other people's data in it."}],
            "access": {"private": true, "folders": ["/Users/you/legal/data-map"], "servers": {"mail": ["search", "read_thread"]}}, "runs_a_day": 5,
            "workflows": [flow("gdpr/requests", "Answer requests", "shield", "From what's in the inbox folder to a reply that waits for you", json!([step("Read what came in", "Reader"), step("Find their data", "Finder"), step("Draft the replies", "Drafter"), step("Check them", "Checker")]), json!([]))],
            "memory": ["Customers from before 2024 are still in the old shop's export"]},
        {"id": "deadlines", "name": "Deadlines", "kind": "Everyday", "icon": "calendar", "about": "Keeps the list of what's due, starts the team that does the work early enough, and tells you what needs you today.", "goal": "Nothing is late, and you hear about it once.",
            "members": [{"name": "Keeper", "does": "Knows every date on the list, what has to happen before each one, and which team does it."}],
            "calls": ["gdpr/requests", "general"], "access": {}, "runs_a_day": 4,
            "workflows": [flow("deadlines/morning", "Go through the list", "calendar", "What's due, what was started, what needs you", json!([step("Go through the list", "Keeper")]), json!([{"kind": "cron", "at": "0 8 * * 1-5"}]))]}
    ])
}

fn broken() -> Value {
    json!({"id": "partners", "name": "Partner onboarding and renewals", "icon": "handshake", "goal": "Partners hear back within a day.", "members": [{"name": "Greeter", "does": "Answers first."}],
        "workflows": [flow("partners/welcome", "Welcome a partner", "handshake", "First mail, contract, first call", json!([step("Write to them", "Closer")]), json!([]))],
        "problems": ["Welcome a partner: step \"Write to them\" is for Closer, who isn't in the team", "Welcome a partner: it calls general/write, which isn't in the team's calls"]})
}

fn long() -> Value {
    let who = ["Intake", "Contract reader", "Price checker", "History keeper", "Letter writer", "Second reader", "Translator", "Calendar keeper", "Follow-up caller"];
    json!({"id": "renewals", "name": "Supplier contract renewals and price negotiations, Europe and North America", "icon": "handshake", "goal": "Every supplier contract is renewed, renegotiated or ended on purpose at least sixty days before its notice period runs out.",
        "members": who.map(|n| json!({"name": n, "does": "Does one part of the renewal and hands it on with what it found."})), "workflows": [flow("renewals/check", "Check which contracts end this quarter", "calendar", "Which ones, and what to do", json!([step("Read the contracts", "Contract reader")]), json!([{"kind": "cron", "at": "0 7 1 * *"}]))]})
}

fn read(v: Value) -> Vec<Team> {
    let mut all: Vec<Team> = serde_json::from_value(v).unwrap_or_else(|e| panic!("the demo teams don't fit their type: {e}"));
    all.iter_mut().for_each(|t| t.folder = format!("/Users/you/tessel/teams/{}", t.id));
    all
}

fn plenty() -> Vec<Team> {
    let more = [
        ("releases", "Releases", "Code", "rocket", "Collects what changed, writes the notes, and ships once you say so.", &["Collector", "Writer", "Shipper"][..]),
        ("support", "Customer support", "Customers", "life-buoy", "Sorts what comes in, answers what it can from your docs, and hands you the rest with what it found.", &["Sorter", "Answerer", "Checker"]),
        ("inbox", "Inbox", "Everyday", "inbox", "Reads your mail in the morning and says which three need you.", &["Reader"]),
        ("dependencies", "Dependency updates", "Code", "package", "Updates one library at a time, reads its changelog, and proves the app still works.", &["Reader", "Builder", "Tester"]),
        ("invoices", "Invoices", "Money", "receipt", "Matches what you're billed with what you ordered, and asks about what doesn't add up.", &["Matcher", "Checker"]),
        ("incidents", "Incidents", "Code", "siren", "Looks at the logs when an alert fires and writes down what broke and why.", &["Watcher", "Investigator", "Writer"]),
    ];
    read(Value::Array(more.into_iter().map(|(id, name, kind, icon, about, who)| json!({"id": id, "name": name, "kind": kind, "icon": icon, "about": about, "goal": about, "members": who.iter().map(|w| json!({"name": w})).collect::<Vec<_>>()})).collect()))
}

fn proposed() -> TeamDraft {
    let team = read(json!([{"id": "invoices", "name": "Late invoices", "icon": "inbox", "about": "Finds invoices that are late and drafts the reminders.",
        "members": [
            {"name": "Handler", "does": "Reads the invoices folder and the mail, works out which are late, and drafts a short reminder for each."},
            {"name": "Checker", "does": "Checks every name, amount and date against the invoice before you see the draft."}
        ],
        "access": {"private": true, "folders": ["/Users/you/invoices"], "servers": {"mail": ["search", "create_draft"]}}, "runs_a_day": 2,
        "workflows": [flow("invoices/morning", "Chase late invoices", "file-text", "", json!([step("Find and draft", "Handler"), step("Check", "Checker")]), json!([{"kind": "cron", "at": "0 9 * * 1"}]))]}]))
    .remove(0);
    TeamDraft { team, why: "You've asked me to chase invoices three Mondays in a row. This team can have the reminders waiting as drafts when you start.".into(), at_ms: now() - 4 * MIN, ..Default::default() }
}

pub fn answer(name: &str) -> Response {
    let all = read(all());
    let (mut teams, mut shelf) = match name {
        "teams-empty" => (Vec::new(), all),
        "teams-many" => (all[..1].to_vec(), all[1..].iter().cloned().chain(plenty()).collect()),
        "teams-few" => (all[..2].to_vec(), all[2..].to_vec()),
        _ => (all, Vec::new()),
    };
    if matches!(name, "room-broken" | "teams-broken") {
        teams.extend(read(Value::Array(vec![broken()])));
    }
    if name.ends_with("-long") {
        teams.extend(read(Value::Array(vec![long()])));
    }
    shelf.iter_mut().for_each(|t| t.lead = None);
    Response::Teams { teams, shelf, added: None, drafts: if name.ends_with("-proposed") { vec![proposed()] } else { vec![] } }
}

fn run(n: u128, workflow: &str, name: &str, goal: &str, steps: &[(&str, &str)], ago: u64) -> SessionSummary {
    let at = steps.iter().position(|s| s.1 != "done").unwrap_or(steps.len());
    let over = at == steps.len();
    let failed = steps.iter().any(|s| s.1 == "failed");
    let mut s = chat(n, goal, if over || failed { RunState::Idle } else { RunState::Working }, 0.2, None);
    s.worktree = None;
    s.attention = None;
    s.cwd = format!("/Users/you/tessel/teams/{}", workflow.split('/').next().unwrap_or(workflow));
    s.updated_ms = now() - ago;
    s.run = serde_json::from_value(json!({"workflow": workflow, "name": name, "at": at, "started_ms": now() - ago - 20 * MIN, "finished_ms": (over || failed).then(|| now() - ago), "failed": failed.then_some("It couldn't open the export: the file is gone"),
        "head": sid(n), "steps": steps.iter().map(|(name, state)| json!({"name": name, "state": state})).collect::<Vec<_>>()}))
    .ok();
    s
}

fn mornings() -> [u64; 2] {
    use chrono::{Datelike, Duration, Local, TimeZone};
    let today = Local::now().date_naive();
    let mut last = (0..9)
        .map(|back| today - Duration::days(back))
        .filter(|d| d.weekday().num_days_from_monday() < 5)
        .filter_map(|d| Local.from_local_datetime(&d.and_hms_opt(8, 0, 0)?).earliest())
        .filter_map(|at| now().checked_sub(at.timestamp_millis() as u64 + 20 * MIN));
    [last.next().unwrap_or_default(), last.next().unwrap_or_default()]
}

pub fn sessions(name: &str) -> Vec<SessionSummary> {
    let look = |n, goal: &str, at: usize, ago| run(n, "general/look-into", "Look into something", goal, &[("Research", if at > 0 { "done" } else { "working" }), ("Check", if at > 1 { "done" } else if at == 1 { "working" } else { "waiting" }), ("Answer", if at > 2 { "done" } else { "waiting" })], ago);
    let gdpr = |n, goal: &str, at: usize, ago| {
        let state = |i: usize| if i < at { "done" } else if i == at { "working" } else { "waiting" };
        run(n, "gdpr/requests", "Answer requests", goal, &[("Read what came in", state(0)), ("Find their data", state(1)), ("Draft the replies", state(2)), ("Check them", state(3))], ago)
    };
    let [latest, before] = mornings();
    let mut out = vec![
        look(70, "Which of three queue libraries keeps up with a million jobs a day and still restarts cleanly", 1, 4 * MIN),
        look(71, "What changed in the App Store review rules this month", 3, 5 * HOUR),
        look(72, "Hotels near the venue that take groups of twelve", 3, 26 * HOUR),
        run(73, "general/write", "Write something", "The announcement for customers on the old plan", &[("Draft", "done"), ("Read it cold", "done"), ("Finish it", "done")], 50 * HOUR),
        gdpr(74, "Data requests, week 51", 4, 90 * HOUR),
        run(75, "deadlines/morning", "Go through the list", "Go through the list", &[("Go through the list", "done")], latest),
        run(76, "deadlines/morning", "Go through the list", "Go through the list", &[("Go through the list", "done")], before),
    ];
    if name == "room-private" {
        out.push(run(77, "gdpr/requests", "Answer requests", "Data requests, week 50", &[("Read what came in", "done"), ("Find their data", "failed"), ("Draft the replies", "waiting"), ("Check them", "waiting")], 200 * HOUR));
    } else {
        let mut asks = gdpr(78, "Data requests, week 52", 3, 2 * MIN);
        asks.asking = Some(tessel_proto::RequestId::from("p1"));
        asks.run_state = RunState::NeedsPermission;
        asks.activity = Some("wants to: send reply in mail: Re: Delete my account please".into());
        out.push(asks);
    }
    if name == "map-teams"
        && let Some(run) = out.iter_mut().find(|s| s.id == sid(78)).and_then(|s| s.run.as_mut())
    {
        run.caller = Some(sid(75));
    }
    let mut lead = chat(91, "General", RunState::Idle, 0.1, None);
    lead.worktree = None;
    lead.attention = None;
    lead.cwd = "/Users/you/tessel/teams/general".into();
    lead.updated_ms = now() - 30 * HOUR;
    out.push(lead);
    if let Response::Teams { teams, .. } = answer(name) {
        out.retain(|s| teams.iter().any(|t| t.folder == s.cwd));
    }
    out
}

pub fn lead() -> SessionSnapshot {
    let item = |k: u64, body: ItemBody| Item { id: ItemId::from(format!("c{k}").as_str()), parent: None, seq: k, order: k, created_ms: now() - 90_000 + k * 1000, body };
    let said = |text: &str| ItemBody::Text { text: text.into(), streaming: false };
    let asked = |text: &str| ItemBody::User { text: text.into(), attachments: vec![] };
    let items = vec![
        item(1, asked("Find us a queue library. We run about a million jobs a day and it can't lose any when a machine restarts.")),
        item(2, ItemBody::Tool { tool: "mcp__tessel__tessel_team".into(), input: json!({"op": "call", "workflow": "general/look-into"}), status: ToolStatus::Ok, output: None, started_ms: None, finished_ms: None }),
        item(3, said("I started **Look into something** on it. The Researcher compares three that people run at that size; the Checker then opens every source. You get one recommendation with what it rests on.")),
        item(4, asked("Prefer something that works with Postgres, we don't want to run Redis.")),
        item(5, said("Passed that on. It rules out one of the three, so the comparison is now between the two that keep their jobs in Postgres.")),
    ];
    let summary = sessions("").into_iter().find(|s| s.id == sid(91)).expect("the demo has a lead");
    SessionSnapshot { summary, items, has_more: false, pending: vec![] }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_morning_list_ran_on_weekdays_at_eight() {
        use chrono::{Datelike, Local, TimeZone, Timelike};
        for ago in super::mornings() {
            let began = Local.timestamp_millis_opt((super::now() - ago - 20 * super::MIN) as i64 + 5_000).unwrap();
            assert!(began.hour() == 8 && began.weekday().num_days_from_monday() < 5, "{began}");
        }
    }

    #[test]
    fn every_team_scene_has_its_teams() {
        for name in ["teams", "teams-empty", "teams-many", "teams-few", "teams-broken", "room-working", "room-needs", "room-private", "room-idle", "room-chat", "room-broken", "room-long", "room-menu", "teams-edit", "teams-new", "teams-new-filled", "teams-new-error", "teams-long", "map-teams", "map-teams-over", "map-teams-long"] {
            assert!(super::scene(name));
            let tessel_proto::Response::Teams { teams, .. } = super::answer(name) else { panic!("teams") };
            assert!(super::room(name).is_none_or(|r| teams.iter().any(|t| t.id == r)), "{name}");
            assert!(super::sessions(name).iter().filter(|s| s.goal != "General").all(|s| s.run.is_some()));
        }
    }
}
