use super::now;
use tessel_proto::Response;
use tessel_proto::connection::{Connection, Does, Happening, Mode, SignIn, Status, Tool, Use};

fn tools(reads: &[&str], writes: &[&str], deletes: &[&str]) -> Vec<Tool> {
    [(reads, Does::Read), (writes, Does::Write), (deletes, Does::Destroy)].into_iter().flat_map(|(all, does)| all.iter().map(move |name| Tool { name: (*name).into(), does, ..Default::default() })).collect()
}

fn one(id: &str, name: &str, about: &str, sign_in: SignIn, status: Status) -> Connection {
    Connection { id: id.into(), name: name.into(), about: about.into(), sign_in, status, ..Default::default() }
}

pub fn answer(screen: &str) -> Response {
    let ago = |minutes: u64| now() - minutes * 60_000;
    let linear = Connection {
        tools: tools(
            &["list_issues", "get_issue", "list_projects", "get_project", "list_teams", "list_users", "list_comments", "list_documents", "get_document", "list_cycles", "list_issue_labels", "search_documentation"],
            &["create_issue", "update_issue", "create_comment", "create_project"],
            &["delete_comment", "delete_attachment"],
        ),
        events: vec![
            Happening { id: "assigned".into(), name: "An issue is assigned to you".into(), starts: vec!["gdpr/requests".into()], ..Default::default() },
            Happening { id: "urgent".into(), name: "An issue becomes urgent".into(), ..Default::default() },
        ],
        teams: vec!["engineering".into(), "deadlines".into()],
        used_ms: Some(ago(4)),
        ..one("linear", "Linear", "Issues and projects", SignIn::Browser, Status::On)
    };
    let sentry = Connection { mode: Mode::Read, tools: tools(&["search_issues"], &["update_issue"], &[]), used_ms: Some(ago(190)), ..one("sentry", "Sentry", "Errors in your apps, and where they started", SignIn::Browser, Status::On) };
    let stripe = Connection { key_from: Some("https://dashboard.stripe.com/apikeys".into()), ..one("stripe", "Stripe", "Payments, customers and invoices", SignIn::Key, Status::SignIn) };
    let notes = one("house-notes", "House notes", "", SignIn::None, Status::Failed { why: "Nothing answers at http://localhost:4711/mcp".into() });
    let notion = one("notion", "Notion", "Pages and databases", SignIn::Browser, Status::SignIn);
    let mine = Connection {
        server: "npx -y @house/calendar-server --calendar family".into(),
        path: "/Users/ana/.tessel/connections/family-calendar.yaml".into(),
        problems: vec!["its file changed: look it over, and turn it on again".into()],
        ..one("family-calendar", "Family calendar", "", SignIn::None, Status::Off)
    };
    let shelf = vec![one("github", "GitHub", "Issues, pull requests and code search", SignIn::Key, Status::Off), one("granola", "Granola", "Notes from your meetings", SignIn::Browser, Status::Off), one("supabase", "Supabase", "Databases, logs and functions", SignIn::Browser, Status::Off)];
    let used = |minutes, tool: &str, does, by: &str, failed: Option<&str>| Use { at_ms: ago(minutes), connection: "linear".into(), tool: tool.into(), does, session: None, by: by.into(), failed: failed.map(Into::into) };
    if screen == "connections-first" {
        let shelf = [linear, notion, sentry, stripe].into_iter().map(|c| Connection { status: Status::Off, used_ms: None, teams: vec![], ..c }).chain(shelf).collect();
        return Response::Connections { connections: vec![], shelf, uses: vec![], added: None };
    }
    if screen == "now-connection" {
        return Response::Connections { connections: vec![Connection { status: Status::SignIn, ..linear }, stripe], shelf, uses: vec![], added: None };
    }
    let uses = vec![
        used(4, "update_issue", Does::Write, "Engineer in Engineering", None),
        used(5, "get_issue", Does::Read, "Engineer in Engineering", None),
        used(26, "create_comment", Does::Write, "Reviewer in Engineering", Some("The issue was deleted")),
        used(190, "list_issues", Does::Read, "Keeper in Deadlines", None),
    ];
    Response::Connections { connections: vec![linear, notion, sentry, stripe, notes, mine], shelf, uses, added: None }
}
