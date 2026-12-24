use crate::team::{good_id, list, one_line, plain_file, text};
use crate::web::{Place, place};
use serde_json::Value;
use serde_yaml_ng::Value as Yaml;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use tessel_proto::connection::{Does, SignIn, Tool};

const TOP: [&str; 9] = ["name", "about", "kind", "icon", "server", "sign_in", "key", "tools", "events"];
const KEY_KEYS: [&str; 5] = ["from", "header", "format", "env", "hosts"];
const EVENT_KEYS: [&str; 10] = ["name", "every", "tool", "get", "with", "rows", "id", "title", "url", "body"];
const REMOVED: &str = ".removed";
const NAME_MAX: usize = 60;
const ID_MAX: usize = 200;
const TITLE_MAX: usize = 300;
const BODY_MAX: usize = 8000;
const MOST_ROWS: usize = 200;
const SERVER_MAX: usize = 2000;
const MOST_IDS: usize = 200;
const OWN: &str = "tessel";
const DELETES: [&str; 5] = ["delete", "destroy", "purge", "erase", "wipe"];
const MAY_DELETE: [&str; 5] = ["remove", "drop", "trash", "reset", "revoke"];
pub const SOONEST_MS: u64 = 60_000;
const USUALLY_MS: u64 = 5 * 60_000;

const READY: [(&str, &str); 9] = [
    ("github", include_str!("../connections/github.yaml")),
    ("linear", include_str!("../connections/linear.yaml")),
    ("notion", include_str!("../connections/notion.yaml")),
    ("granola", include_str!("../connections/granola.yaml")),
    ("sentry", include_str!("../connections/sentry.yaml")),
    ("grafana", include_str!("../connections/grafana.yaml")),
    ("posthog", include_str!("../connections/posthog.yaml")),
    ("supabase", include_str!("../connections/supabase.yaml")),
    ("stripe", include_str!("../connections/stripe.yaml")),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Server {
    Web(Place),
    Command(Vec<String>),
}

impl Server {
    pub fn whose(&self) -> String {
        match self {
            Server::Web(p) => p.origin(),
            Server::Command(words) => format!("command {}", words.join(" ")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    pub from: Option<String>,
    pub header: String,
    pub format: String,
    pub env: Option<String>,
    pub hosts: Vec<String>,
}

impl Default for Key {
    fn default() -> Self {
        Self { from: None, header: "Authorization".into(), format: "Bearer {key}".into(), env: None, hosts: Vec::new() }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Look {
    Tool { name: String, with: Value },
    Get(Place),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub id: String,
    pub name: String,
    pub every_ms: u64,
    pub look: Look,
    pub rows: Option<String>,
    pub key: String,
    pub title: String,
    pub url: Option<String>,
    pub body: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct File {
    pub id: String,
    pub name: String,
    pub about: String,
    pub kind: Option<String>,
    pub icon: Option<String>,
    pub said: String,
    pub server: Option<Server>,
    pub sign_in: Option<SignIn>,
    pub key: Key,
    pub tools: Vec<(Does, Vec<String>)>,
    pub events: Vec<Event>,
    pub problems: Vec<String>,
    pub path: String,
}

pub fn dir(home: &Path) -> PathBuf {
    home.join("connections")
}

pub fn words(line: &str) -> Result<Vec<String>, String> {
    let (mut out, mut word, mut open, mut some) = (Vec::new(), String::new(), None, false);
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (c, open) {
            (q @ ('"' | '\''), None) => (open, some) = (Some(q), true),
            (c, Some(q)) if c == q => open = None,
            ('\\', None | Some('"')) => word.extend(chars.next()),
            (c, None) if c.is_whitespace() => {
                if some || !word.is_empty() {
                    out.push(std::mem::take(&mut word));
                }
                some = false;
            }
            (c, _) => word.push(c),
        }
    }
    if open.is_some() {
        return Err("a quote in it is never closed".into());
    }
    if some || !word.is_empty() {
        out.push(word);
    }
    Ok(out)
}

fn is_address(said: &str) -> bool {
    said.split_once("://").is_some_and(|(scheme, _)| !scheme.contains(char::is_whitespace))
}

pub fn server(said: &str) -> Result<Server, String> {
    let said = said.trim();
    if said.is_empty() {
        return Err("give its address (https://…) or the command that starts it".into());
    }
    if said.len() > SERVER_MAX || said.contains(['\n', '\r', '\0']) {
        return Err("the server is one short line".into());
    }
    if is_address(said) {
        return place(said).map(Server::Web);
    }
    let words = words(said)?;
    if words.first().is_none_or(String::is_empty) { Err("the command is empty".into()) } else { Ok(Server::Command(words)) }
}

fn duration(said: &str) -> Option<u64> {
    let at = said.find(|c: char| !c.is_ascii_digit())?;
    let n: u64 = said[..at].parse().ok()?;
    let one = match said[at..].trim() {
        "s" => 1000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => return None,
    };
    n.checked_mul(one)
}

fn key(v: &Yaml, problems: &mut Vec<String>) -> Key {
    let mut out = Key::default();
    let Yaml::Mapping(map) = v else {
        problems.push(format!("key says how the key is sent: {}", KEY_KEYS.join(", ")));
        return out;
    };
    let some = |v: &Yaml| Some(text(v)).filter(|t| !t.is_empty());
    for (k, v) in map {
        match text(k).as_str() {
            "from" => out.from = some(v),
            "header" => out.header = text(v),
            "format" => out.format = text(v),
            "env" => out.env = some(v),
            "hosts" => out.hosts = list(v).into_iter().map(|h| h.to_ascii_lowercase()).collect(),
            other => problems.push(format!("key has no \"{other}\". it has: {}", KEY_KEYS.join(", "))),
        }
    }
    if out.header.is_empty() || !out.header.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        problems.push("key.header is the name of a header, like Authorization".into());
    }
    if !out.format.contains("{key}") {
        problems.push("key.format needs {key} where the key goes".into());
    }
    if let Some(env) = out.env.as_deref().filter(|e| !e.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_') || e.starts_with(|c: char| c.is_ascii_digit())) {
        problems.push(format!("key.env: {env} isn't an environment variable name"));
    }
    if let Some(from) = out.from.as_deref().filter(|f| place(f).is_err()) {
        problems.push(format!("key.from: {from} isn't an https address"));
    }
    if let Some(bad) = out.hosts.iter().find(|h| h.contains(['/', ':', '*', '@', ' '])) {
        problems.push(format!("key.hosts: \"{bad}\" isn't a host, like api.example.com"));
    }
    out
}

fn tools(v: &Yaml, problems: &mut Vec<String>) -> Vec<(Does, Vec<String>)> {
    let Yaml::Mapping(map) = v else {
        problems.push("tools says what a tool does when the server doesn't: read, write, destroy".into());
        return Vec::new();
    };
    let mut out = Vec::new();
    for (k, v) in map {
        let does = match text(k).as_str() {
            "read" => Does::Read,
            "write" => Does::Write,
            "destroy" => Does::Destroy,
            other => {
                problems.push(format!("tools has no \"{other}\". it has: read, write, destroy"));
                continue;
            }
        };
        out.push((does, list(v)));
    }
    out
}

fn may_look_at(p: &Place, server: Option<&Server>, key: &Key) -> bool {
    matches!(server, Some(Server::Web(s)) if s.origin() == p.origin()) || (p.tls && p.port == 443 && key.hosts.contains(&p.host))
}

fn event(id: &str, v: &Yaml, server: Option<&Server>, key: &Key) -> Result<Event, String> {
    let Yaml::Mapping(map) = v else { return Err(format!("it's a set of keys: {}", EVENT_KEYS.join(", "))) };
    if let Some(other) = map.keys().map(text).find(|k| !EVENT_KEYS.contains(&k.as_str())) {
        return Err(format!("there's no \"{other}\". it has: {}", EVENT_KEYS.join(", ")));
    }
    let said = |k: &str| map.get(k).map(text).filter(|t| !t.is_empty());
    let every_ms = match said("every") {
        None => USUALLY_MS,
        Some(e) => duration(&e).filter(|ms| *ms >= SOONEST_MS).ok_or_else(|| format!("every: {e} isn't a time like 5m or 1h, a minute at least"))?,
    };
    let look = match (said("tool"), said("get")) {
        (Some(name), None) => Look::Tool { name, with: map.get("with").map(|w| serde_json::to_value(w).map_err(|_| "with is a set of keys".to_owned())).transpose()?.unwrap_or(Value::Null) },
        (None, Some(url)) => {
            let p = place(&url)?;
            if !may_look_at(&p, server, key) {
                return Err(format!("{} isn't where this connection is, so it doesn't get the key: add it to key.hosts if it may", p.host));
            }
            Look::Get(p)
        }
        _ => return Err("say where to look: a tool, or an address to get".into()),
    };
    Ok(Event {
        id: id.to_owned(),
        name: said("name").unwrap_or_else(|| id.replace(['-', '_'], " ")),
        every_ms,
        look,
        rows: said("rows"),
        key: said("id").unwrap_or_else(|| "id".into()),
        title: said("title").unwrap_or_else(|| "title".into()),
        url: said("url"),
        body: said("body"),
    })
}

pub fn parse(id: &str, yaml: &str) -> Result<File, String> {
    let doc: Yaml = serde_yaml_ng::from_str(yaml).map_err(|e| e.to_string())?;
    let Yaml::Mapping(top) = doc else { return Err("a connection is a set of keys: name, server…".into()) };
    let mut f = File { id: id.to_owned(), ..Default::default() };
    let mut problems = Vec::new();
    let some = |v: &Yaml| Some(text(v)).filter(|t| !t.is_empty());
    for (k, v) in &top {
        match text(k).as_str() {
            "name" => f.name = one_line(&text(v), NAME_MAX),
            "about" => f.about = text(v),
            "kind" => f.kind = some(v),
            "icon" => f.icon = some(v),
            "server" => {
                f.said = text(v);
                match server(v.as_str().unwrap_or_default()) {
                    Ok(s) => f.server = Some(s),
                    Err(e) => problems.push(format!("server: {e}")),
                }
            }
            "sign_in" => match text(v).as_str() {
                "browser" => f.sign_in = Some(SignIn::Browser),
                "key" => f.sign_in = Some(SignIn::Key),
                "none" => f.sign_in = Some(SignIn::None),
                other => problems.push(format!("sign_in is browser, key or none, not \"{other}\"")),
            },
            "key" => f.key = key(v, &mut problems),
            "tools" => f.tools = tools(v, &mut problems),
            "events" => {}
            other => problems.push(format!("\"{other}\" isn't something a connection has. it has: {}", TOP.join(", "))),
        }
    }
    if f.name.is_empty() {
        f.name = id.replace('-', " ");
    }
    if !top.contains_key("server") {
        problems.push("it has no server: give its address, or the command that starts it".into());
    }
    if f.sign_in.is_none() && top.contains_key("key") {
        f.sign_in = Some(SignIn::Key);
    }
    if matches!(f.server, Some(Server::Command(_))) {
        match f.sign_in {
            None => f.sign_in = Some(SignIn::None),
            Some(SignIn::Browser) => problems.push("a command can't sign in with the browser: it's for an address".into()),
            Some(SignIn::Key) if f.key.env.is_none() => problems.push("key.env says which variable the command reads the key from".into()),
            _ => {}
        }
    }
    match top.get("events") {
        None => {}
        Some(Yaml::Mapping(events)) => {
            for (k, v) in events {
                let id = text(k);
                if !good_id(&id) {
                    problems.push(format!("events: \"{id}\" can't name one: use lowercase letters, digits and dashes"));
                    continue;
                }
                match event(&id, v, f.server.as_ref(), &f.key) {
                    Ok(e) => f.events.push(e),
                    Err(e) => problems.push(format!("events.{id}: {e}")),
                }
            }
        }
        Some(_) => problems.push("events are named: `events: { assigned: { tool: list_issues } }`".into()),
    }
    f.problems = problems;
    Ok(f)
}

fn unread(id: &str, why: &str) -> File {
    File { id: id.to_owned(), name: id.replace('-', " "), problems: vec![format!("it can't be read: {why}")], ..Default::default() }
}

fn ok_id(id: &str) -> bool {
    good_id(id) && id != OWN
}

pub fn load(home: &Path, id: &str) -> Option<File> {
    if !ok_id(id) {
        return None;
    }
    let at = dir(home).join(format!("{id}.yaml"));
    let yaml = plain_file(&at)?;
    let mut f = parse(id, &yaml).unwrap_or_else(|e| unread(id, &e));
    f.path = at.to_string_lossy().into_owned();
    Some(f)
}

pub fn all(home: &Path) -> Vec<File> {
    let mut ids: Vec<String> = std::fs::read_dir(dir(home)).into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.strip_suffix(".yaml").map(str::to_owned)).collect();
    ids.sort();
    ids.truncate(MOST_IDS);
    ids.iter().filter_map(|id| load(home, id)).collect()
}

pub fn shelf() -> Vec<File> {
    READY.iter().map(|(id, yaml)| parse(id, yaml).unwrap_or_else(|e| unread(id, &e))).collect()
}

fn put(home: &Path, id: &str, yaml: &str) -> Result<(), String> {
    use std::io::Write as _;
    let folder = dir(home);
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let at = folder.join(format!("{id}.yaml"));
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&at).map_err(|e| if e.kind() == std::io::ErrorKind::AlreadyExists { format!("there's a connection called {id} already") } else { format!("{}: {e}", at.display()) })?;
    f.write_all(yaml.as_bytes()).map_err(|e| format!("{}: {e}", at.display()))
}

pub fn add(home: &Path, id: &str) -> Result<String, String> {
    let (id, yaml) = READY.iter().find(|(r, _)| *r == id).ok_or_else(|| format!("tessel doesn't come with a connection called {id}: make one with its address"))?;
    put(home, id, yaml)?;
    Ok((*id).to_owned())
}

pub fn new(home: &Path, name: &str, said: &str) -> Result<String, String> {
    let name = one_line(name, NAME_MAX);
    if name.is_empty() {
        return Err("give it a name".into());
    }
    let made = server(said)?;
    if let Server::Web(p) = &made
        && p.path.contains('?')
        && ["key=", "token=", "secret=", "password="].iter().any(|s| p.path.to_ascii_lowercase().contains(s))
    {
        return Err("that address has a key in it, and the file isn't a place for one: leave it out, and give the key when it asks".into());
    }
    let id: String = crate::worktree::slug(&name).chars().take(40).collect();
    let id = id.trim_matches('-').to_owned();
    if !ok_id(&id) {
        return Err(format!("\"{name}\" can't name a connection: use some letters or digits"));
    }
    let yaml = serde_yaml_ng::to_string(&BTreeMap::from([("name", name.as_str()), ("server", said.trim())])).map_err(|e| e.to_string())?;
    put(home, &id, &yaml)?;
    Ok(id)
}

pub fn remove(home: &Path, id: &str) -> Result<(), String> {
    let at = dir(home).join(format!("{id}.yaml"));
    if !ok_id(id) || !at.is_file() {
        return Err(format!("there's no connection called {id}"));
    }
    let kept = dir(home).join(REMOVED);
    std::fs::create_dir_all(&kept).map_err(|e| format!("{}: {e}", kept.display()))?;
    std::fs::rename(&at, kept.join(format!("{id}-{}.yaml", uuid::Uuid::new_v4().simple()))).map_err(|e| format!("{}: {e}", at.display()))
}

fn says(name: &str, any: &[&str]) -> bool {
    let mut words = vec![String::new()];
    let mut low = false;
    for c in name.chars() {
        if !c.is_alphanumeric() || (c.is_uppercase() && low) {
            words.push(String::new());
        }
        if c.is_alphanumeric() {
            words.last_mut().unwrap().extend(c.to_lowercase());
        }
        low = c.is_lowercase();
    }
    words.iter().any(|w| any.contains(&w.as_str()))
}

fn matches(pattern: &str, name: &str) -> bool {
    globset::Glob::new(pattern).is_ok_and(|g| g.compile_matcher().is_match(name))
}

impl Event {
    pub fn happened(&self, connection: &str, answer: &Value) -> Result<Vec<(String, Value)>, String> {
        let rows = match &self.rows {
            None => crate::mcp::rows(answer),
            Some(at) => at.split('.').try_fold(answer, |v, k| v.get(k)).and_then(Value::as_array).cloned().ok_or_else(|| format!("its answer has no list called {at}"))?,
        };
        let part = |row: &Value, said: &str| if said.contains("{{") { crate::workflow::render_with(said, |n| crate::mcp::field(row, n)) } else { crate::mcp::field(row, said).unwrap_or_default() };
        let (all, mut seen) = (rows.len(), std::collections::HashSet::new());
        let mut out = Vec::new();
        for row in rows.iter().take(MOST_ROWS) {
            let id = part(row, &self.key);
            if id.trim().is_empty() {
                continue;
            }
            let id = if id.len() > ID_MAX { format!("{:x}", crate::triggers::fingerprint(&id)) } else { id };
            let title = one_line(&part(row, &self.title), TITLE_MAX);
            let url = self.url.as_deref().map(|u| part(row, u)).filter(|u| u.len() <= SERVER_MAX && !u.contains(char::is_whitespace) && (u.starts_with("https://") || u.starts_with("http://"))).unwrap_or_default();
            let body: String = self.body.as_deref().map(|b| part(row, b)).unwrap_or_default().chars().take(BODY_MAX).collect();
            if seen.insert(id.clone()) {
                out.push((id.clone(), serde_json::json!({"title": if title.is_empty() { &self.name } else { &title }, "url": url, "body": body, "id": id, "from": format!("{connection}/{}", self.id)})));
            }
        }
        if out.is_empty() && all > 0 { Err(format!("nothing in its answer has \"{}\", which tells one from another", self.key)) } else { Ok(out) }
    }
}

impl File {
    pub fn does(&self, tool: &Value) -> Does {
        let name = tool.get("name").and_then(Value::as_str).unwrap_or_default();
        let corrected = [Does::Destroy, Does::Write, Does::Read].into_iter().find(|d| self.tools.iter().any(|(does, names)| does == d && names.iter().any(|p| matches(p, name))));
        if let Some(does) = corrected {
            return does;
        }
        let hint = |k: &str| tool.get("annotations").and_then(|a| a.get(k)).and_then(Value::as_bool);
        match (says(name, &DELETES), hint("readOnlyHint"), hint("destructiveHint")) {
            (true, _, _) => Does::Destroy,
            (_, None | Some(false), None) if says(name, &MAY_DELETE) => Does::Destroy,
            (_, Some(true), Some(true)) => Does::Write,
            (_, Some(true), _) => Does::Read,
            (_, _, Some(true)) => Does::Destroy,
            _ => Does::Write,
        }
    }

    pub fn tool(&self, raw: &Value) -> Tool {
        let said = |at: &str| raw.pointer(at).and_then(Value::as_str).unwrap_or_default();
        let title = if said("/title").is_empty() { said("/annotations/title") } else { said("/title") };
        Tool { name: said("/name").to_owned(), title: one_line(title, 120), about: one_line(said("/description"), 240), does: self.does(raw) }
    }

    pub fn event(&self, id: &str) -> Option<&Event> {
        self.events.iter().find(|e| e.id == id)
    }

    pub fn rights(&self) -> String {
        let tools: Vec<_> = self.tools.iter().map(|(does, names)| serde_json::json!([does, names])).collect();
        serde_json::json!({"server": self.server.as_ref().map(Server::whose), "said": self.said, "key": [self.key.header, self.key.format, self.key.env, self.key.hosts], "tools": tools}).to_string()
    }

    pub fn trusted_with_key(&self) -> Vec<String> {
        self.server.iter().map(Server::whose).chain(self.key.hosts.iter().map(|h| format!("https://{h}"))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_name_and_a_server_are_enough() {
        let f = parse("notes", "name: Notes\nserver: https://notes.example.com/mcp\n").unwrap();
        assert!(f.problems.is_empty(), "{:?}", f.problems);
        assert_eq!((f.name.as_str(), f.sign_in, f.events.len()), ("Notes", None, 0));
        assert!(matches!(&f.server, Some(Server::Web(p)) if p.host == "notes.example.com"));
        let f = parse("notes", "server: npx -y \"@me/my notes\" --flag\n").unwrap();
        assert_eq!(f.server, Some(Server::Command(["npx", "-y", "@me/my notes", "--flag"].map(str::to_owned).to_vec())));
        assert_eq!((f.name.as_str(), f.sign_in, f.problems.len()), ("notes", Some(SignIn::None), 0));
    }

    #[test]
    fn everything_a_file_can_say_is_read() {
        let f = parse(
            "work",
            "name: Work\nabout: Issues\nkind: Projects\nicon: linear\nserver: https://mcp.work.example/mcp\nkey: { from: https://work.example/keys, header: X-Key, format: \"{key}\", hosts: [api.work.example] }\ntools: { read: [peek_*], destroy: [run_sql] }\nevents:\n  assigned:\n    name: An issue is yours\n    every: 10m\n    tool: list_issues\n    with: { assignee: me, limit: 20 }\n    rows: issues\n    title: \"{{key}}: {{title}}\"\n    url: url\n  mentioned:\n    get: https://api.work.example/mentions?all=1\n",
        )
        .unwrap();
        assert!(f.problems.is_empty(), "{:?}", f.problems);
        assert_eq!((f.sign_in, f.key.header.as_str(), f.key.from.as_deref()), (Some(SignIn::Key), "X-Key", Some("https://work.example/keys")));
        assert_eq!(f.events[0].look, Look::Tool { name: "list_issues".into(), with: json!({"assignee": "me", "limit": 20}) });
        assert_eq!((f.events[0].every_ms, f.events[1].every_ms, f.events[1].name.as_str(), f.events[1].key.as_str()), (600_000, 300_000, "mentioned", "id"));
        assert_eq!(f.trusted_with_key(), ["https://mcp.work.example", "https://api.work.example"]);
    }

    #[test]
    fn what_is_wrong_is_said_and_the_rest_still_reads() {
        let said = |yaml: &str| parse("x", yaml).unwrap().problems.join("; ");
        assert!(said("name: X").contains("no server"));
        assert!(said("server: http://example.com/mcp").contains("has to be https"));
        assert!(said("server: https://a.example\ncolour: red").contains("\"colour\" isn't something"));
        assert!(said("server: https://a.example\nsign_in: magic").contains("browser, key or none"));
        assert!(said("server: npx x\nsign_in: browser").contains("can't sign in with the browser"));
        assert!(said("server: npx x\nsign_in: key").contains("key.env"));
        assert!(said("server: \"npx 'x\"").contains("never closed"));
        assert!(said("server: https://a.example\nevents: { new: { tool: t, every: 10s } }").contains("a minute at least"));
        assert!(said("server: https://a.example\nevents: { new: { every: 5m } }").contains("say where to look"));
        assert!(said("server: https://a.example\nevents: { new: { get: \"https://b.example/x\" } }").contains("doesn't get the key"), "a key goes nowhere the file doesn't name");
        assert!(said("server: https://a.example\nkey: { hosts: [\"*.example\"] }").contains("isn't a host"));
        assert!(parse("x", "- a").is_err());
    }

    #[test]
    fn what_a_tool_does_is_what_the_server_says_unless_the_file_or_its_name_knows_better() {
        let f = parse("x", "server: https://a.example\ntools: { read: [api_read, delete_preview], write: [move_*], destroy: [sql] }").unwrap();
        let does = |name: &str, notes: Value| f.does(&json!({"name": name, "annotations": notes}));
        assert_eq!(does("list", json!({"readOnlyHint": true})), Does::Read);
        assert_eq!(does("save", json!({"readOnlyHint": false, "destructiveHint": false})), Does::Write);
        assert_eq!(does("save", json!({"destructiveHint": true})), Does::Destroy);
        assert_eq!(does("save", json!({"readOnlyHint": true, "destructiveHint": true})), Does::Write, "it says both, so it isn't believed about reading");
        assert_eq!(does("anything", Value::Null), Does::Write, "a server that says nothing isn't read only");
        for name in ["delete_issue", "notion-delete-page", "issueDelete", "purge", "delete.all"] {
            assert_eq!(does(name, json!({"readOnlyHint": true})), Does::Destroy, "{name}");
        }
        assert_eq!((does("remove_label", Value::Null), does("remove_label", json!({"destructiveHint": false}))), (Does::Destroy, Does::Write));
        assert_eq!(does("list_deleted", json!({"readOnlyHint": true})), Does::Read);
        assert_eq!((does("api_read", Value::Null), does("sql", json!({"readOnlyHint": true})), does("move_page", json!({"destructiveHint": true}))), (Does::Read, Does::Destroy, Does::Write));
        assert_eq!(does("delete_preview", Value::Null), Does::Read, "the file has the last word");
    }

    #[test]
    fn what_happened_is_read_from_any_shape_of_answer() {
        let f = parse("x", "server: https://a.example\nevents:\n  new: { tool: t, rows: data.issues, id: \"{{team.key}}-{{n}}\", title: \"{{team.key}}: {{name}}\", url: link, body: text }\n  plain: { tool: t }\n").unwrap();
        let answer = json!({"data": {"issues": [
            {"n": 1, "team": {"key": "A"}, "name": "Broken\nbutton", "link": "https://a.example/1", "text": "It is"},
            {"n": 1, "team": {"key": "A"}, "name": "Again"},
            {"n": 2, "team": {"key": "A"}, "link": "javascript:alert(1)"},
        ]}});
        let got = f.events[0].happened("x", &answer).unwrap();
        assert_eq!(got.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), ["A-1", "A-2"]);
        assert_eq!(got[0].1, json!({"title": "A: Broken button", "url": "https://a.example/1", "body": "It is", "id": "A-1", "from": "x/new"}));
        assert_eq!(got[1].1["url"], "");
        assert!(f.events[0].happened("x", &json!({"data": {}})).unwrap_err().contains("no list called data.issues"));
        assert!(f.events[0].happened("x", &json!({"data": {"issues": []}})).unwrap().is_empty());
        let plain = |v: Value| f.events[1].happened("x", &v);
        assert_eq!(plain(json!({"total": 1, "items": [{"id": 7, "title": "Hi"}]})).unwrap()[0].0, "7");
        assert_eq!(plain(json!([{"id": "a"}])).unwrap()[0].1["title"], "plain", "without a title it's called what the event is");
        assert!(plain(json!([])).unwrap().is_empty());
        assert!(plain(json!([{"key": 1}])).unwrap_err().contains("\"id\""));
        assert!(plain(json!("Nothing found")).is_err());
        let long = "x".repeat(9000);
        assert!(plain(json!([{"id": long}])).unwrap()[0].0.len() <= 16);
    }

    #[test]
    fn one_is_made_from_an_address_and_taken_away_again() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let id = new(home, "My Notes: \"all\"", "https://notes.example.com/mcp").unwrap();
        assert_eq!(id, "my-notes-all");
        let f = load(home, &id).unwrap();
        assert_eq!((f.name.as_str(), f.said.as_str(), f.problems.len()), ("My Notes: \"all\"", "https://notes.example.com/mcp", 0));
        assert!(new(home, "my notes all", "npx x").unwrap_err().contains("already"));
        assert!(new(home, "tessel", "npx x").is_err(), "that's what tessel's own tools are called");
        assert!(new(home, "x", "http://example.com").is_err() && new(home, "", "npx x").is_err() && new(home, "x", " ").is_err());
        assert!(new(home, "x", "https://example.com/mcp?api_key=abc").unwrap_err().contains("isn't a place for one"));
        assert_eq!(all(home).len(), 1);
        remove(home, &id).unwrap();
        assert!(all(home).is_empty() && remove(home, &id).is_err() && remove(home, "../x").is_err());
        std::fs::write(dir(home).join("tessel.yaml"), "server: npx x").unwrap();
        assert!(all(home).is_empty());
    }

    #[test]
    fn the_files_in_the_docs_work() {
        let docs = include_str!("../../../docs/connections.md");
        let files: Vec<&str> = docs.split("```yaml\n").skip(1).filter_map(|b| b.split("```").next()).collect();
        let (flows, files): (Vec<&str>, Vec<&str>) = files.into_iter().partition(|f| f.contains("steps:"));
        assert_eq!((files.len(), flows.len()), (2, 1));
        for f in files {
            let f = parse("work", f).unwrap();
            assert!(f.problems.is_empty(), "{:?}", f.problems);
        }
        let w = crate::workflow::parse("triage", "/triage.yaml", flows[0]).unwrap();
        assert!(w.problems.is_empty() && w.on.len() == 1, "{:?}", w.problems);
        for f in shelf() {
            assert!(docs.contains(&f.name), "{} isn't in the docs", f.name);
        }
    }

    #[test]
    fn the_ones_tessel_comes_with_are_whole() {
        for f in shelf() {
            assert!(f.problems.is_empty(), "{}: {:?}", f.id, f.problems);
            assert!(ok_id(&f.id) && !f.about.is_empty() && f.kind.is_some() && f.icon.is_some(), "{}", f.id);
            assert!(matches!(&f.server, Some(Server::Web(p)) if p.tls), "{}", f.id);
            assert!(f.sign_in.is_some() && (f.sign_in != Some(SignIn::Key) || f.key.from.is_some()), "{}", f.id);
        }
    }
}
