use crate::slack::{Api, Fail};
use serde_json::{Value, json};
use std::collections::HashMap;

pub const KEY: &str = "slack-app";

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Ask {
    pub channel: String,
    pub thread: String,
    pub ts: String,
    pub user: String,
    pub team: String,
    pub text: String,
    pub dm: bool,
    #[serde(default)]
    pub place: String,
    #[serde(default)]
    pub link: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<crate::slack_files::Sent>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub shared: String,
}

impl Ask {
    pub fn key(&self) -> String {
        format!("{}:{}", self.channel, self.thread)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Heard {
    Ask(Ask),
    Stop { channel: String, thread: String },
    Pressed { user: String, allow: bool, value: String, channel: String, ts: String },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Envelope {
    Hello,
    Disconnect,
    Event { id: String, payload: Value },
    Interactive { id: String, payload: Value },
    Other { id: Option<String> },
}

pub fn envelope(text: &str) -> Option<Envelope> {
    let v: Value = serde_json::from_str(text).ok()?;
    let id = v["envelope_id"].as_str().map(str::to_owned);
    Some(match v["type"].as_str()? {
        "hello" => Envelope::Hello,
        "disconnect" => Envelope::Disconnect,
        "events_api" => Envelope::Event { id: id?, payload: v["payload"].clone() },
        "interactive" => Envelope::Interactive { id: id?, payload: v["payload"].clone() },
        _ => Envelope::Other { id },
    })
}

pub fn ack(id: &str) -> String {
    json!({"envelope_id": id}).to_string()
}

fn text(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_owned()
}

pub fn heard(payload: &Value) -> Option<Heard> {
    let e = &payload["event"];
    let team = e["user_team"].as_str().or(e["team"].as_str()).or(payload["team_id"].as_str()).unwrap_or_default().to_owned();
    let from_a_bot = e.get("bot_id").is_some_and(|b| !b.is_null()) || e.get("subtype").is_some_and(|s| !s.is_null() && s != "file_share");
    let ask = |dm: bool| {
        let ts = text(e, "ts");
        let thread = e["thread_ts"].as_str().map(str::to_owned).unwrap_or_else(|| ts.clone());
        Some(Heard::Ask(Ask { channel: text(e, "channel"), thread, ts, user: text(e, "user"), team: team.clone(), text: clean(&text(e, "text")), dm, place: String::new(), link: String::new(), files: crate::slack_files::sent(e), shared: crate::slack::shared(e) }))
            .filter(|h| matches!(h, Heard::Ask(a) if !a.channel.is_empty() && !a.user.is_empty() && !a.ts.is_empty()))
    };
    match e["type"].as_str()? {
        "app_mention" if !from_a_bot => ask(false),
        "message" if !from_a_bot && e["channel_type"].as_str() == Some("im") => ask(true),
        "agent_session_stopped" => Some(Heard::Stop { channel: e["channel"].as_str().or(e["channel_id"].as_str())?.to_owned(), thread: text(e, "thread_ts") }),
        _ => None,
    }
}

pub fn pressed(payload: &Value) -> Option<Heard> {
    if payload["type"].as_str() != Some("block_actions") {
        return None;
    }
    let action = payload["actions"].as_array()?.first()?;
    let allow = match action["action_id"].as_str()? {
        ALLOW => true,
        DENY => false,
        _ => return None,
    };
    Some(Heard::Pressed {
        user: payload["user"]["id"].as_str()?.to_owned(),
        allow,
        value: action["value"].as_str()?.to_owned(),
        channel: payload["channel"]["id"].as_str().or(payload["container"]["channel_id"].as_str())?.to_owned(),
        ts: payload["message"]["ts"].as_str().or(payload["container"]["message_ts"].as_str())?.to_owned(),
    })
}

pub const ALLOW: &str = "tessel_allow";
pub const DENY: &str = "tessel_deny";

pub fn clean(text: &str) -> String {
    let mut rest = text.trim();
    while let Some(after) = rest.strip_prefix("<@") {
        match after.find('>') {
            Some(end) => rest = after[end + 1..].trim_start(),
            None => break,
        }
    }
    rest.trim().to_owned()
}

pub fn allowed(user: &str, askers: &[String]) -> bool {
    !user.is_empty() && askers.iter().any(|a| a.trim().eq_ignore_ascii_case(user))
}

pub const NOTE: &str = "You're tessel's support agent: a teammate asked you something in a Slack thread, and your final message is posted there as the answer.\n\n\
Investigate first. Reading is free: kubectl get, describe, logs, events and top; the repositories in your added folders (read and search them; git log, show, blame, diff); gh view and list; and your MCP servers for logs, metrics, monitors, docs, issues and deployments. Commands that only read run by themselves, however long they are, and may keep notes in /tmp. Anything that could change something (an edit, a deploy, a restart, kubectl apply, delete, scale or rollout, a write through an MCP tool) is put to the person in the thread first, who approves or denies it. Only propose a change once you know the cause, one at a time, and say in a line what it does and why before you call the tool.\n\n\
Work fast and from evidence: start at the symptom, form a hypothesis, check it against what's really there, and stop once you have the cause. Don't guess when you can look.\n\n\
Your final message is the reply, in Slack markdown (*bold*, _italic_, `code`, ```blocks```, - lists; no # headings, no tables). Lead with the answer in one or two sentences. Then *Why*: the evidence, with short quotes of the log lines or the file and line. Then *Next*: what to do about it, or what you did. Under 250 words unless they ask for more. If you couldn't tell, say what you checked and what's still unknown.\n\n\
Never post secrets: no tokens, passwords, keys, certificates, connection strings, environment values or Kubernetes Secret contents, even if you come across them. Quote only what answers the question.\n\n\
When they ask for a change to code (a fix, a feature, 'make a PR'), don't edit it yourself: file it with tessel's task tool, in the repository it belongs to (repo: its owner/name on GitHub; one that isn't in your folders is fetched for you, so just file it), saying what to change, why, and how to check it works. Give it ready: true so it starts, unless they want to look at it first. tessel builds it in a workspace of its own, tests it, has it reviewed and opens the pull request, and this thread hears back when it does. When they want it merged or straight on main, do that too: land merge or main when you file it, finish (id, land) while it's going, or land (id) once it's ready. An Approve button comes up in the thread first, so never send them to tessel to start or merge something. Say in your reply what you filed.";

use tessel_proto::slack::{ANSWERS, ASKED, REPLIED, SHARED, THREAD};

pub fn prompt(asker: &str, ask: &str, thread: &str) -> String {
    let mut out = format!("{asker}{ASKED}{}\n", if ask.trim().is_empty() { "Debug this." } else { ask.trim() });
    if !thread.trim().is_empty() {
        out.push_str(&format!("\n{THREAD}\n\n---\n"));
        out.push_str(thread.trim());
        out.push_str("\n---\n");
    }
    out
}

pub fn with_shared(ask: &Ask) -> String {
    let (said, shared) = (ask.text.trim(), ask.shared.trim());
    if shared.is_empty() {
        return said.to_owned();
    }
    let said = if said.is_empty() { "Look into this." } else { said };
    format!("{said}\n\n{SHARED}\n\n---\n{shared}\n---")
}

pub struct Overheard {
    pub me: Option<String>,
    pub last: String,
    pub said: Vec<(String, String, String)>,
}

pub fn later(ts: &str, than: &str) -> bool {
    let at = |t: &str| t.split_once('.').map_or((t.parse::<u64>().unwrap_or(0), 0), |(s, f)| (s.parse().unwrap_or(0), format!("{f:0<6}").parse::<u64>().unwrap_or(0)));
    at(ts) > at(than)
}

pub async fn overheard(api: &dyn Api, ask: &Ask, seen: &str, me: Option<String>, askers: &[String]) -> Option<Overheard> {
    let me = match me {
        Some(me) => Some(me),
        None => api.call("auth.test", &[]).await.ok().and_then(|v| v["user_id"].as_str().map(str::to_owned)),
    };
    let v = api.call("conversations.replies", &[("channel", ask.channel.clone()), ("ts", ask.thread.clone()), ("oldest", seen.to_owned()), ("limit", "100".into())]).await.ok()?;
    let fresh: Vec<&Value> = v["messages"].as_array()?.iter().filter(|m| m["ts"].as_str().is_some_and(|t| later(t, seen))).collect();
    let last = fresh.iter().filter_map(|m| m["ts"].as_str()).fold(seen, |a, b| if later(b, a) { b } else { a }).to_owned();
    let to_me = |m: &Value| me.as_ref().is_some_and(|me| m["text"].as_str().is_some_and(|t| t.contains(&format!("<@{me}")))) && m["user"].as_str().is_some_and(|u| allowed(u, askers));
    let people: Vec<&Value> = fresh
        .into_iter()
        .filter(|m| m["user"].is_string() && m["bot_id"].is_null() && matches!(m["subtype"].as_str(), None | Some("file_share" | "thread_broadcast")) && !to_me(m))
        .collect();
    let who = people.iter().filter_map(|m| m["user"].as_str().map(str::to_owned)).chain(people.iter().flat_map(|m| crate::slack::mentions(m["text"].as_str().unwrap_or_default())));
    let names = names(api, who.collect::<Vec<_>>()).await;
    let said = people
        .into_iter()
        .filter_map(|m| {
            let text = crate::slack::tidy(&crate::slack::text_of(m), &names).trim().to_owned();
            let by = names.get(m["user"].as_str()?).cloned().unwrap_or_else(|| "Someone".into());
            (!text.is_empty()).then(|| (m["ts"].as_str().unwrap_or_default().to_owned(), by, text))
        })
        .collect();
    Some(Overheard { me, last, said })
}

pub fn from_tessel(name: Option<&str>, text: &str, files: usize) -> String {
    let safe = |t: &str| t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let head = name.map_or_else(|| "From tessel:".to_owned(), |n| format!("*{}*, from tessel:", safe(n)));
    let said: String = fit(text).lines().map(|l| format!("\n> {}", safe(l))).collect();
    let more = match files {
        0 => String::new(),
        1 => "\n_with a file, which is in tessel_".to_owned(),
        n => format!("\n_with {n} files, which are in tessel_"),
    };
    format!("{head}{said}{more}")
}

pub fn follow_up(asker: &str, ask: &str) -> String {
    format!("{asker}{REPLIED}{}", ask.trim())
}

pub const FROM_SLACK: &str = "\n\nThis chat is a direct message in Slack. The person is probably on their phone, away from tessel's window, and sees only the last message of each of your turns, so:
- Put everything they need in that message. Short plain markdown works: bold, lists, code. No headings, no tables.
- A question goes in that message too, one at a time, with the answer you'd pick. The question tools don't reach them.
- Looking around, investigating and filing work is free, and what you can find out you find out yourself. Work inside a project's own folder (editing, building, testing, committing, pushing a branch of its own) runs without asking too, so make a small change yourself. Merging or dropping work, pushing to main, making a repository, changing settings, and anything that changes a cluster, a database or a service wait for them to press Approve in Slack: ask for one at a time, and only when it's needed. Keep looking and changing in separate commands, so what only looks doesn't wait.
- When work they asked for opens a pull request or gets merged, tessel posts the link here by itself. Don't repeat it.
- To show them something, use tessel_task op slack: files (paths of pictures or files here) or id (a task, for its screenshots), with text as the caption. A picture says more than a description.
- When they want to see or try it, give them the link from op link.
- Never write a password, a key or a token in a message.";

pub fn first_dm(text: &str, thread: &str) -> String {
    if thread.trim().is_empty() {
        return text.trim().to_owned();
    }
    format!("{}\n\n{ANSWERS}\n\n{}", text.trim(), thread.trim())
}

const ALSO_READS: [&str; 15] =
    ["cat", "find", "tree", "stat", "file", "du", "df", "gh repo view", "gh repo list", "git remote -v", "git remote get-url", "git ls-files", "git shortlog", "git describe", "git worktree list"];

const READS: [&str; 52] = [
    "kubectl get", "kubectl describe", "kubectl logs", "kubectl top", "kubectl events", "kubectl explain", "kubectl api-resources", "kubectl api-versions", "kubectl version",
    "kubectl config get-contexts", "kubectl config current-context", "kubectl auth can-i", "kubectl rollout status", "kubectl rollout history", "kubectl cluster-info", "git log",
    "git show", "git blame", "git diff", "git status", "git branch", "git grep", "git rev-parse", "gh pr view", "gh pr list", "gh pr checks", "gh pr diff", "gh issue view",
    "gh issue list", "gh run view", "gh run list", "gh release list", "gh search", "rg", "grep", "ls", "wc", "jq", "date", "dig", "nslookup", "cd", "pwd", "echo", "sort",
    "uniq", "cut", "tr", "head", "tail", "which", "true",
];

const CAN_CHANGE: [&str; 9] = ["git log", "git show", "git diff", "git branch", "git grep", "rg", "date", "sort", "uniq"];

const SECRET_PATHS: [&str; 8] = ["/.kube/", "/.ssh/", "/.tessel/", "/.aws/", "/.config/gcloud/", "/.gnupg/", "/.netrc", "/.env"];

pub const TASK: &str = "mcp__tessel__tessel_task";
const TESSEL_KEPT: [&str; 2] = ["mcp__tessel__tessel_ask", "mcp__tessel__tessel_surface"];
const TESSEL_DENIED: [&str; 8] = [
    "mcp__tessel__tessel_window", "mcp__tessel__tessel_layout", "mcp__tessel__tessel_terminal", "mcp__tessel__tessel_browser", "mcp__tessel__tessel_workflow_save", "mcp__tessel__tessel_prove",
    "mcp__tessel__tessel_slack", "mcp__tessel__tessel_team",
];

pub fn allow() -> Vec<String> {
    let mut out: Vec<String> = ["Read", "Grep", "Glob", "LS", "WebFetch", "WebSearch", "TodoWrite"].into_iter().map(str::to_owned).collect();
    out.extend(READS.iter().filter(|c| !matches!(**c, "head" | "tail" | "echo") && !CAN_CHANGE.contains(c)).map(|c| format!("Bash({c}:*)")));
    out.extend(TESSEL_KEPT.map(str::to_owned));
    out
}

pub fn ask() -> Vec<String> {
    let mut out: Vec<String> = ["Edit", "MultiEdit", "Write", "NotebookEdit", TASK].into_iter().map(str::to_owned).collect();
    for c in [
        "kubectl delete", "kubectl apply", "kubectl patch", "kubectl replace", "kubectl scale", "kubectl edit", "kubectl drain", "kubectl cordon", "kubectl uncordon", "kubectl taint",
        "kubectl label", "kubectl annotate", "kubectl create", "kubectl expose", "kubectl set", "kubectl run", "kubectl exec", "kubectl cp", "kubectl debug", "kubectl port-forward",
        "kubectl rollout restart", "kubectl rollout undo", "kubectl rollout pause", "kubectl rollout resume", "kubectl autoscale", "kubectl certificate", "helm", "rm", "mv", "dd",
        "git push", "git reset", "git commit", "git rebase", "git clean", "git checkout", "git restore", "git stash", "git branch -D", "git tag", "gh pr merge", "gh pr close",
        "gh pr create", "gh pr edit", "gh pr review", "gh pr comment", "gh issue close", "gh issue create", "gh issue edit", "gh issue delete", "gh issue comment", "gh release create",
        "gh release delete", "gh repo delete", "gh repo edit", "gh workflow run", "gh run cancel", "gh run rerun", "gh secret", "gh variable", "gh api -X", "gh api --method", "curl -X",
        "curl --request", "curl -d", "curl --data", "sudo", "kill", "pkill", "killall", "terraform", "tofu", "docker", "psql", "mysql", "redis-cli", "chmod", "chown", "tailscale",
    ] {
        out.push(format!("Bash({c}:*)"));
    }
    out
}

pub fn deny() -> Vec<String> {
    let mut out: Vec<String> = ["Read(~/.kube/**)", "Read(~/.ssh/**)", "Read(~/.tessel/**)", "Read(~/.aws/**)", "Read(~/.config/gcloud/**)", "Read(~/.gnupg/**)", "Read(**/.env*)"].into_iter().map(str::to_owned).collect();
    for c in ["kubectl get secret", "kubectl get secrets", "kubectl describe secret", "kubectl describe secrets", "kubectl config view", "cat", "less", "more", "env", "printenv", "security", "tesselctl", "tesseld"] {
        out.push(format!("Bash({c}:*)"));
    }
    out.extend(TESSEL_DENIED.map(str::to_owned));
    out
}

#[derive(Clone, Debug, PartialEq)]
pub enum Judged {
    Allow,
    Ask(String),
    Deny(String),
}

fn reads_secrets(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    if t.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '=' | '/' | '(' | '<')).any(|w| w == ".env" || w.starts_with(".env.") && !["example", "sample", "template"].iter().any(|k| w.ends_with(k))) {
        return true;
    }
    SECRET_PATHS.iter().any(|p| t.contains(p)) || (t.contains("kubectl") && t.contains("secret")) || t.contains("--raw") || t.contains("printenv")
}

fn read_word(tool: &str) -> bool {
    let what = tool.rsplit("__").next().unwrap_or(tool).to_ascii_lowercase();
    ["get", "list", "search", "find", "read", "query", "describe", "analyze", "aggregate", "diagnose", "explain", "fetch", "lookup", "show", "view", "check", "validate", "count", "inspect", "status", "load"]
        .iter()
        .any(|w| what == *w || what.starts_with(&format!("{w}_")) || what.starts_with(&format!("{w}-")))
}

pub fn parts(command: &str) -> Vec<String> {
    command.replace([';', '|', '&'], "\n").lines().map(|l| l.trim().to_owned()).filter(|l| !l.is_empty()).collect()
}

fn only_looks(command: &str, more: &[&str]) -> bool {
    !command.contains(['>', '`', '\\']) && !command.contains("$(") && !command.contains("<(") && !parts(command).is_empty() && parts(command).iter().all(|p| looks(p, more))
}

fn looks(part: &str, more: &[&str]) -> bool {
    let Some(read) = READS.iter().chain(more).find(|r| part == **r || part.starts_with(&format!("{r} "))) else { return false };
    let words: Vec<String> = part[read.len()..].split_whitespace().map(|w| w.replace(['"', '\''], "")).collect();
    let has = |long: &[&str], letters: &str| {
        words.iter().any(|w| match w.strip_prefix("--") {
            Some(l) => long.iter().any(|x| l.split('=').next().is_some_and(|l| !l.is_empty() && x.starts_with(l))),
            None => w.starts_with('-') && w.contains(|c| letters.contains(c)),
        })
    };
    let named = words.iter().filter(|w| !w.starts_with('-')).count();
    match *read {
        "git log" | "git show" | "git diff" => !has(&["output", "ext-diff"], ""),
        "git grep" => !has(&["open-files-in-pager"], "O"),
        "git branch" => named == 0 && !has(&["delete", "move", "copy", "force", "edit-description", "set-upstream-to", "unset-upstream"], "dDmMcCfu"),
        "rg" => !has(&["pre", "hostname-bin"], ""),
        "sort" => !has(&["output", "compress-program"], "o"),
        "uniq" => named < 2,
        "find" => !words.iter().any(|w| ["-exec", "-ok", "-delete", "-fprint", "-fls"].iter().any(|k| w.starts_with(k))),
        "date" => !has(&["set"], "s") && words.iter().all(|w| w.starts_with(['-', '+'])),
        _ => true,
    }
}

pub fn past_review(land: &str) -> bool {
    let land = land.trim();
    matches!(land, "main" | "merge") || land.starts_with("branch:")
}

fn judge_landing(input: &Value, title_of: impl Fn(&str) -> Option<String>) -> Judged {
    let said = |k: &str| input[k].as_str().unwrap_or_default().trim().to_owned();
    let which = || title_of(&said("id")).map_or_else(|| format!("task {}", said("id")), |t| format!("“{t}”"));
    let land = said("land");
    let place = Some(said("repo")).filter(|r| !r.is_empty()).map(|r| format!(" in {}", r.trim_end_matches('/').rsplit('/').next().unwrap_or(&r))).unwrap_or_default();
    match (said("op").as_str(), land.strip_prefix("branch:")) {
        ("land", _) => Judged::Ask(format!("merge {}", which())),
        ("add", Some(b)) => Judged::Ask(format!("start “{}”{place}, which goes straight onto the branch {}", said("title"), b.trim())),
        ("finish", Some(b)) => Judged::Ask(format!("let {} go onto the branch {} when it's done", which(), b.trim())),
        ("add", _) if land == "main" => Judged::Ask(format!("start “{}”{place}, which goes straight to main", said("title"))),
        ("add", _) if land == "merge" => Judged::Ask(format!("start “{}”{place}, which merges itself once its checks pass", said("title"))),
        ("finish", _) if land == "main" => Judged::Ask(format!("let {} go straight to main when it's done", which())),
        ("finish", _) if land == "merge" => Judged::Ask(format!("let {} merge itself once its checks pass", which())),
        _ => Judged::Allow,
    }
}

pub fn judge_in_thread(tool: &str, input: &Value, title_of: impl Fn(&str) -> Option<String>) -> Judged {
    if tool == TASK { judge_landing(input, title_of) } else { judge(tool, input) }
}

pub fn judge(tool: &str, input: &Value) -> Judged {
    match tool {
        "Read" | "Grep" | "Glob" | "LS" => {
            let path = input["file_path"].as_str().or(input["path"].as_str()).unwrap_or_default();
            if reads_secrets(path) { Judged::Deny("That's where credentials live: answer without them.".into()) } else { Judged::Allow }
        }
        "WebFetch" | "WebSearch" | "TodoWrite" | "ToolSearch" => Judged::Allow,
        "AskUserQuestion" => Judged::Deny("Put the question in your reply: whoever asked answers it in the thread.".into()),
        "Bash" => {
            let command = input["command"].as_str().unwrap_or_default();
            if reads_secrets(command) {
                return Judged::Deny("That could print credentials: answer without them.".into());
            }
            if parts(command).iter().any(|p| p.split_whitespace().any(|w| matches!(w.trim_matches(['"', '\'']).rsplit('/').next(), Some("tesselctl" | "tesseld")))) {
                return Judged::Deny("tessel isn't run from Slack: file a task instead.".into());
            }
            if only_looks(command, &[]) { Judged::Allow } else { Judged::Ask(format!("run {}", whole(command))) }
        }
        "mcp__tessel__tessel_slack" => Judged::Deny("Answer from this thread, not from other channels.".into()),
        t if TESSEL_KEPT.contains(&t) => Judged::Allow,
        t if t.starts_with("mcp__tessel__") => Judged::Deny("That isn't for answering in Slack: file a task, or say it in your reply.".into()),
        t if t.starts_with("mcp__") => {
            if read_word(t) { Judged::Allow } else { Judged::Ask(format!("use {} with `{}`", title(t, input), short(&input.to_string(), 300))) }
        }
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => {
            let path = input["file_path"].as_str().unwrap_or_default();
            if reads_secrets(path) { Judged::Deny("Credentials aren't changed from Slack.".into()) } else { Judged::Ask(format!("change {path}")) }
        }
        t => Judged::Ask(format!("use {t} with `{}`", short(&input.to_string(), 300))),
    }
}

pub fn asks_in_a_dm() -> Vec<String> {
    let mut out: Vec<String> = ["Bash", "Edit", "MultiEdit", "Write", "NotebookEdit", "mcp__tessel__tessel_task", "mcp__tessel__tessel_ask", "mcp__tessel__tessel_terminal", "mcp__tessel__tessel_workflow_save"].into_iter().map(str::to_owned).collect();
    out.extend(deny().into_iter().filter(|d| d.starts_with("Read(")));
    out
}

fn factory_files(text: &str) -> String {
    if text.contains("..") { text.to_owned() } else { ["rules", "goals", "patterns"].iter().fold(text.to_owned(), |t, d| t.replace(&format!("/.tessel/{d}/"), "/")) }
}

pub fn judge_dm(tool: &str, input: &Value, title_of: impl Fn(&str) -> Option<String>) -> Judged {
    let said = |k: &str| input[k].as_str().unwrap_or_default().trim().to_owned();
    match tool {
        "Read" | "Grep" | "Glob" | "LS" => judge(tool, &json!({"file_path": factory_files(input["file_path"].as_str().or(input["path"].as_str()).unwrap_or_default())})),
        "Bash" => {
            let command = said("command");
            match () {
                () if reads_secrets(&factory_files(&command)) => Judged::Deny("That could print credentials into Slack: answer without them.".into()),
                () if only_looks(&command, &ALSO_READS) => Judged::Allow,
                () => Judged::Ask(format!("run {}", whole(&command))),
            }
        }
        "mcp__tessel__tessel_ask" => judge("AskUserQuestion", input),
        "mcp__tessel__tessel_task" => {
            let which = || title_of(&said("id")).map_or_else(|| format!("task {}", said("id")), |t| format!("“{t}”"));
            match said("op").as_str() {
                "drop" => Judged::Ask(format!("drop {}", which())),
                "repo" => Judged::Ask(format!("make a repository called {}", said("title"))),
                "settings" if input["patch"].as_object().is_some_and(|p| !p.is_empty()) => Judged::Ask(format!("change settings to {}", whole(&input["patch"].to_string()))),
                _ => judge_landing(input, &title_of),
            }
        }
        "mcp__tessel__tessel_terminal" | "mcp__tessel__tessel_workflow_save" => Judged::Ask(format!("use {} with {}", title(tool, input), whole(&input.to_string()))),
        t if t.starts_with("mcp__tessel__") => Judged::Allow,
        t if t.starts_with("mcp__tessel-") => Judged::Ask(format!("use {} with {}", title(t, input), whole(&input.to_string()))),
        t => judge(t, input),
    }
}

fn whole(command: &str) -> String {
    const MOST: usize = 2_400;
    let command = command.trim().replace("```", "` ` `");
    let long = command.chars().count();
    let shown: String = command.chars().take(MOST).collect();
    let left = if long > MOST { format!("\n{} more characters aren't shown here", long - MOST) } else { String::new() };
    if shown.contains('\n') || shown.contains('`') || long > MOST { format!("```\n{shown}\n```{left}\n") } else { format!("`{shown}`") }
}

pub fn approval(asker: &str, what: &str, value: &str) -> Value {
    json!([
        {"type": "section", "text": {"type": "mrkdwn", "text": format!("{asker}, may I {what}?")}},
        {"type": "actions", "elements": [
            {"type": "button", "action_id": ALLOW, "style": "primary", "text": {"type": "plain_text", "text": "Approve"}, "value": value},
            {"type": "button", "action_id": DENY, "style": "danger", "text": {"type": "plain_text", "text": "Deny"}, "value": value}
        ]}
    ])
}

pub async fn names(api: &dyn Api, users: impl IntoIterator<Item = String>) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for u in users {
        if out.contains_key(&u) || out.len() >= 30 {
            continue;
        }
        if let Ok(v) = api.call("users.info", &[("user", u.clone())]).await {
            let p = &v["user"]["profile"];
            let name = p["display_name"].as_str().filter(|n| !n.is_empty()).or(p["real_name"].as_str()).or(v["user"]["name"].as_str()).unwrap_or(&u).to_owned();
            out.insert(u, name);
        }
    }
    out
}

pub async fn place(api: &dyn Api, ask: &mut Ask) {
    if ask.dm {
        ask.place = "Slack DM".into();
    } else if let Ok(v) = api.call("conversations.info", &[("channel", ask.channel.clone())]).await
        && let Some(name) = v["channel"]["name"].as_str()
    {
        ask.place = format!("#{name}");
    }
    if let Ok(v) = api.call("chat.getPermalink", &[("channel", ask.channel.clone()), ("message_ts", ask.thread.clone())]).await
        && let Some(link) = v["permalink"].as_str()
    {
        ask.link = link.to_owned();
    }
}

async fn take_shared(api: &dyn Api, ask: &mut Ask, whole: Option<&Value>) {
    if let Some(m) = whole {
        if ask.shared.is_empty() {
            ask.shared = crate::slack::shared(m);
        }
        if ask.files.is_empty() {
            ask.files = crate::slack_files::sent(m);
        }
    }
    if !ask.shared.is_empty() {
        let names = names(api, crate::slack::mentions(&ask.shared)).await;
        ask.shared = crate::slack::tidy(&ask.shared, &names);
    }
}

fn own<'a>(v: &'a Value, ask: &Ask) -> Option<&'a Value> {
    v["messages"].as_array()?.iter().find(|m| m["ts"].as_str() == Some(ask.ts.as_str()))
}

pub async fn replied(api: &dyn Api, ask: &mut Ask) -> String {
    let whole = if ask.dm || !ask.shared.is_empty() {
        Value::Null
    } else {
        let asked = [("channel", ask.channel.clone()), ("ts", ask.thread.clone()), ("oldest", ask.ts.clone()), ("inclusive", "true".into()), ("limit", "5".into())];
        api.call("conversations.replies", &asked).await.unwrap_or_default()
    };
    let mine = own(&whole, ask);
    take_shared(api, ask, mine).await;
    names(api, [ask.user.clone()]).await.remove(&ask.user).unwrap_or_else(|| "They".into())
}

pub async fn thread(api: &dyn Api, ask: &mut Ask) -> Result<(String, String), Fail> {
    let v = api.call("conversations.replies", &[("channel", ask.channel.clone()), ("ts", ask.thread.clone()), ("limit", "200".into())]).await?;
    let mine = own(&v, ask);
    take_shared(api, ask, mine).await;
    let msgs: Vec<Value> = v["messages"].as_array().cloned().unwrap_or_default();
    let mut who: Vec<String> = msgs.iter().filter_map(|m| m["user"].as_str().map(str::to_owned)).collect();
    who.push(ask.user.clone());
    let mut seen = std::collections::HashSet::new();
    who.retain(|u| seen.insert(u.clone()));
    let names = names(api, who).await;
    let mut out = String::new();
    for m in msgs.iter().filter(|m| m["ts"].as_str() != Some(ask.ts.as_str())) {
        let said = crate::slack::tidy(&crate::slack::text_of(m), &names);
        if said.trim().is_empty() {
            continue;
        }
        let by = m["user"].as_str().and_then(|u| names.get(u).cloned()).or_else(|| m["username"].as_str().map(str::to_owned)).unwrap_or_else(|| "a bot".into());
        out.push_str(&format!("{by}: {}\n", said.trim()));
        if out.len() > 40_000 {
            out.push_str("(the rest of the thread is cut for length)\n");
            break;
        }
    }
    let asker = names.get(&ask.user).cloned().unwrap_or_else(|| "Someone".into());
    Ok((asker, out))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub id: String,
    pub title: String,
    pub status: &'static str,
}

pub fn brief(why: &str) -> String {
    const MOST: usize = 700;
    let why = why.trim();
    let cut: String = why.chars().take(MOST).collect();
    if cut.len() < why.len() { format!("{}…", cut.trim_end()) } else { cut }
}

pub fn in_a_line(tool: &str, input: &Value) -> String {
    match input["command"].as_str().or(input["file_path"].as_str()) {
        Some(said) => format!("`{}`", short(said, 120).replace('`', "'")),
        None => title(tool, input),
    }
}

pub fn short(s: &str, most: usize) -> String {
    let one = s.lines().next().unwrap_or_default().trim();
    if one.chars().count() > most { format!("{}…", one.chars().take(most).collect::<String>()) } else { one.to_owned() }
}

pub fn title(tool: &str, input: &Value) -> String {
    let s = |k: &str| input[k].as_str().unwrap_or_default();
    let file = |p: &str| p.rsplit('/').next().unwrap_or(p).to_owned();
    match tool {
        "Bash" => {
            let said = short(s("description"), 90);
            if said.is_empty() { format!("`{}`", short(s("command"), 70)) } else { said }
        }
        "Read" => format!("Read {}", file(s("file_path"))),
        "Grep" => format!("Searched for `{}`", short(s("pattern"), 50)),
        "Glob" => format!("Looked for {}", short(s("pattern"), 50)),
        "WebFetch" => format!("Read {}", short(s("url"), 60)),
        "WebSearch" => format!("Searched the web for {}", short(s("query"), 50)),
        "TodoWrite" => "Planned".into(),
        t if t.starts_with("mcp__") => {
            let mut parts = t.trim_start_matches("mcp__").splitn(2, "__");
            let (server, what) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
            let server = server.trim_start_matches("claude_ai_").replace('_', " ");
            format!("{server}: {}", what.replace('_', " "))
        }
        t => t.to_owned(),
    }
}

pub fn steps(items: &[tessel_proto::Item], since_seq: u64) -> Vec<Step> {
    use tessel_proto::ItemBody;
    let mut out = Vec::new();
    for i in items.iter().filter(|i| i.seq > since_seq) {
        if let ItemBody::Tool { tool, input, status, .. } = &i.body {
            let status = match status {
                tessel_proto::ToolStatus::Ok => "complete",
                tessel_proto::ToolStatus::Failed | tessel_proto::ToolStatus::Denied | tessel_proto::ToolStatus::Aborted => "error",
                _ => "in_progress",
            };
            out.push(Step { id: i.id.0.chars().filter(|c| c.is_ascii_alphanumeric()).take(60).collect(), title: short(&title(tool, input), 120), status });
        }
    }
    out
}

pub fn answer(items: &[tessel_proto::Item], since_seq: u64) -> Option<String> {
    items.iter().rev().filter(|i| i.seq > since_seq).find_map(|i| match &i.body {
        tessel_proto::ItemBody::Text { text, .. } if !text.trim().is_empty() => Some(text.trim().to_owned()),
        _ => None,
    })
}

pub fn fit(text: &str) -> String {
    const MOST: usize = 11_500;
    if text.len() <= MOST {
        return text.to_owned();
    }
    let mut cut = MOST;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}\n\n_(cut: the full answer is in tessel)_", &text[..cut])
}

pub enum Op {
    Steps(Vec<Step>),
    Done { text: String, steps: Vec<Step> },
}

fn chunks(steps: &[Step]) -> Vec<Value> {
    steps.iter().map(|s| json!({"type": "task_update", "id": s.id, "title": s.title, "status": s.status})).collect()
}

struct Stream {
    ts: String,
    at: std::time::Instant,
}

async fn start(api: &dyn Api, ask: &Ask, first: Vec<Value>) -> Result<Stream, Fail> {
    let mut params = vec![("channel", ask.channel.clone()), ("thread_ts", ask.thread.clone()), ("task_display_mode", "plan".to_owned()), ("chunks", Value::Array(first).to_string())];
    if !ask.dm {
        params.push(("recipient_user_id", ask.user.clone()));
        if !ask.team.is_empty() {
            params.push(("recipient_team_id", ask.team.clone()));
        }
    }
    let v = api.call("chat.startStream", &params).await?;
    Ok(Stream { ts: v["ts"].as_str().unwrap_or_default().to_owned(), at: std::time::Instant::now() })
}

pub async fn status(api: &dyn Api, ask: &Ask, status: &str, title: Option<&str>) {
    let mut params = vec![("channel_id", ask.channel.clone()), ("thread_ts", ask.thread.clone()), ("status", status.to_owned())];
    if let Some(t) = title {
        params.push(("title", short(t, 190)));
        params.push(("initiator_user_id", ask.user.clone()));
    }
    let _ = api.call("agents.sessions.setStatus", &params).await;
}

pub fn spawn(api: impl Future<Output = Option<std::sync::Arc<dyn Api>>> + Send + 'static, ask: Ask, title: String) -> tokio::sync::mpsc::UnboundedSender<Op> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Op>();
    tokio::spawn(async move {
        let Some(api) = api.await else { return };
        status(api.as_ref(), &ask, "processing", Some(&title)).await;
        let plan = vec![json!({"type": "plan_update", "title": "Looking into it"})];
        let mut stream = start(api.as_ref(), &ask, plan).await.ok();
        let mut shown: HashMap<String, &'static str> = HashMap::new();
        while let Some(op) = rx.recv().await {
            let mut op = op;
            while let Ok(next) = rx.try_recv() {
                let done = matches!(next, Op::Done { .. });
                op = next;
                if done {
                    break;
                }
            }
            let (steps, done) = match op {
                Op::Steps(s) => (s, None),
                Op::Done { text, steps } => (steps, Some(text)),
            };
            let fresh: Vec<Step> = steps.into_iter().filter(|s| shown.get(&s.id) != Some(&s.status)).collect();
            for s in &fresh {
                shown.insert(s.id.clone(), s.status);
            }
            if stream.as_ref().is_some_and(|s| s.at.elapsed() > std::time::Duration::from_secs(540)) {
                if let Some(old) = stream.take() {
                    let _ = api.call("chat.stopStream", &[("channel", ask.channel.clone()), ("ts", old.ts), ("session_status", "processing".into())]).await;
                }
                stream = start(api.as_ref(), &ask, vec![json!({"type": "plan_update", "title": "Still looking"})]).await.ok();
            }
            match (done, &stream) {
                (None, Some(s)) if !fresh.is_empty() => {
                    let _ = api.call("chat.appendStream", &[("channel", ask.channel.clone()), ("ts", s.ts.clone()), ("chunks", Value::Array(chunks(&fresh)).to_string())]).await;
                    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
                }
                (None, _) => {}
                (Some(text), Some(s)) => {
                    let mut last = chunks(&fresh);
                    last.push(json!({"type": "markdown_text", "text": fit(&text)}));
                    let stopped = api.call("chat.stopStream", &[("channel", ask.channel.clone()), ("ts", s.ts.clone()), ("chunks", Value::Array(last).to_string()), ("session_status", "active".into())]).await;
                    if stopped.is_err() {
                        let _ = api.call("chat.postMessage", &[("channel", ask.channel.clone()), ("thread_ts", ask.thread.clone()), ("text", fit(&text))]).await;
                        status(api.as_ref(), &ask, "active", None).await;
                    }
                    return;
                }
                (Some(text), None) => {
                    let _ = api.call("chat.postMessage", &[("channel", ask.channel.clone()), ("thread_ts", ask.thread.clone()), ("text", fit(&text))]).await;
                    status(api.as_ref(), &ask, "active", None).await;
                    return;
                }
            }
        }
        if let Some(s) = stream {
            let _ = api.call("chat.stopStream", &[("channel", ask.channel.clone()), ("ts", s.ts), ("session_status", "active".into())]).await;
        }
    });
    tx
}

pub async fn say(api: &dyn Api, ask: &Ask, text: &str) {
    let _ = api.call("chat.postMessage", &[("channel", ask.channel.clone()), ("thread_ts", ask.thread.clone()), ("text", text.to_owned())]).await;
}

async fn app_token(home: std::path::PathBuf) -> Option<String> {
    tokio::task::spawn_blocking(move || {
        if !crate::profile::load(&home).answer_slack || !crate::keys::load(&home).iter().any(|k| k.name == KEY) {
            return None;
        }
        match crate::keys::secret(&home, KEY).map(|t| t.trim().to_owned()).filter(|t| t.starts_with("xapp-")) {
            Some(t) => Some(t),
            None if crate::slack::on_a_box() => Some(format!("xapp-{}", crate::slack::INJECTED)),
            None => None,
        }
    })
    .await
    .ok()
    .flatten()
}

pub fn tailnet(home: &std::path::Path) {
    let up = home.join("tailscale").join("up.sh");
    if cfg!(target_os = "macos") || !up.is_file() {
        return;
    }
    tokio::spawn(async move {
        let log = up.with_file_name("up.log");
        let out = std::fs::File::create(&log).ok();
        let mut cmd = tokio::process::Command::new("sh");
        cmd.arg(&up).stdin(std::process::Stdio::null());
        if let Some(f) = out
            && let Ok(g) = f.try_clone() {
                cmd.stdout(f).stderr(g);
            }
        if let Ok(mut child) = cmd.spawn() {
            let _ = child.wait().await;
        }
    });
}

pub async fn listen(home: std::path::PathBuf, heard_tx: tokio::sync::mpsc::UnboundedSender<Heard>) {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    let mut wait = 2u64;
    loop {
        if heard_tx.is_closed() {
            return;
        }
        let Some(token) = app_token(home.clone()).await else {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            continue;
        };
        let opened = async {
            let web = crate::slack::Web::new(token).map_err(|e| e.to_string())?;
            let v = web.call("apps.connections.open", &[]).await.map_err(|e| e.sentence())?;
            let url = v["url"].as_str().ok_or("Slack gave no socket url")?.to_owned();
            let host = url.trim_start_matches("wss://").split(['/', '?']).next().unwrap_or_default().to_owned();
            let tcp = tokio::net::TcpStream::connect((host.as_str(), 443)).await.map_err(|e| e.to_string())?;
            let mut tls = (*crate::slack::tls()?).clone();
            tls.alpn_protocols = vec![b"http/1.1".to_vec()];
            let name = rustls::pki_types::ServerName::try_from(host.clone()).map_err(|e| e.to_string())?;
            let stream = tokio_rustls::TlsConnector::from(std::sync::Arc::new(tls)).connect(name, tcp).await.map_err(|e| e.to_string())?;
            let (ws, _) = tokio_tungstenite::client_async(url.as_str(), stream).await.map_err(|e| e.to_string())?;
            Ok::<_, String>(ws)
        };
        let mut ws = match opened.await {
            Ok(ws) => ws,
            Err(e) => {
                eprintln!("tesseld: slack socket: {e}");
                tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
                wait = (wait * 2).min(120);
                continue;
            }
        };
        wait = 2;
        let mut check = tokio::time::interval(std::time::Duration::from_secs(60));
        check.tick().await;
        loop {
            let msg = tokio::select! {
                m = ws.next() => m,
                _ = check.tick() => {
                    let h = home.clone();
                    if tokio::task::spawn_blocking(move || crate::profile::load(&h).answer_slack).await.unwrap_or(true) { continue } else { break }
                }
            };
            let Some(msg) = msg else { break };
            let Ok(msg) = msg else { break };
            let Message::Text(text) = msg else { continue };
            match envelope(text.as_str()) {
                Some(Envelope::Event { id, payload }) => {
                    let _ = ws.send(Message::text(ack(&id))).await;
                    if let Some(h) = heard(&payload) {
                        let _ = heard_tx.send(h);
                    }
                }
                Some(Envelope::Interactive { id, payload }) => {
                    let _ = ws.send(Message::text(ack(&id))).await;
                    if let Some(h) = pressed(&payload) {
                        let _ = heard_tx.send(h);
                    }
                }
                Some(Envelope::Other { id: Some(id) }) => {
                    let _ = ws.send(Message::text(ack(&id))).await;
                }
                Some(Envelope::Disconnect) => break,
                _ => {}
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_keeps_only_the_tessel_tools_that_give_it_no_shell_and_no_more_access() {
        let server = include_str!("../../tesselctl/src/mcp.rs");
        let tools: Vec<String> = server.split("\"name\": \"").skip(1).filter_map(|t| t.split('"').next()).filter(|t| t.starts_with("tessel_")).map(|t| format!("mcp__tessel__{t}")).collect();
        assert!(tools.len() >= 10, "{tools:?}");
        let (allow, deny) = (allow(), deny());
        let kept: Vec<&str> = tools.iter().filter(|t| !deny.contains(t)).map(|t| t.trim_start_matches("mcp__tessel__")).collect();
        assert_eq!(kept, ["tessel_task", "tessel_ask", "tessel_surface"], "a new tool is kept from it until it's looked at");
        for t in &tools {
            assert_ne!(allow.contains(t) || t == TASK, deny.contains(t), "{t}");
            assert_eq!(matches!(judge_in_thread(t, &json!({}), |_| None), Judged::Allow), allow.contains(t) || t == TASK, "{t}");
        }
        for c in ["tesselctl", "tesseld"] {
            assert!(deny.contains(&format!("Bash({c}:*)")));
        }
        assert!(matches!(judge("Bash", &json!({"command": "/opt/tessel/tesselctl term open"})), Judged::Deny(_)));
    }

    #[test]
    fn a_mention_in_a_thread_is_heard_with_its_thread_and_without_the_handle() {
        let p = json!({"team_id": "E1", "event": {"type": "app_mention", "user": "U07", "user_team": "T9", "text": "<@U0BOT> debug this please", "ts": "2.0", "thread_ts": "1.0", "channel": "C1"}});
        let Some(Heard::Ask(a)) = heard(&p) else { panic!() };
        assert_eq!((a.channel.as_str(), a.thread.as_str(), a.ts.as_str(), a.user.as_str(), a.team.as_str(), a.text.as_str(), a.dm), ("C1", "1.0", "2.0", "U07", "T9", "debug this please", false));
        assert_eq!(a.key(), "C1:1.0");
        let top = json!({"event": {"type": "app_mention", "user": "U07", "text": "<@U0BOT> why", "ts": "5.0", "channel": "C1"}});
        let Some(Heard::Ask(a)) = heard(&top) else { panic!() };
        assert_eq!(a.thread, "5.0", "a mention outside a thread starts one");
        let dm = json!({"event": {"type": "message", "channel_type": "im", "user": "U07", "text": "hi", "ts": "6.0", "channel": "D1"}});
        assert!(matches!(heard(&dm), Some(Heard::Ask(a)) if a.dm));
        let bot = json!({"event": {"type": "message", "channel_type": "im", "bot_id": "B1", "text": "answer", "ts": "7.0", "channel": "D1"}});
        assert!(heard(&bot).is_none(), "its own replies aren't questions");
        let edit = json!({"event": {"type": "message", "subtype": "message_changed", "channel_type": "im", "channel": "D1", "ts": "8.0"}});
        assert!(heard(&edit).is_none());
        let stop = json!({"event": {"type": "agent_session_stopped", "channel": "C1", "thread_ts": "1.0", "user": "U07"}});
        assert_eq!(heard(&stop), Some(Heard::Stop { channel: "C1".into(), thread: "1.0".into() }));
    }

    #[test]
    fn every_envelope_is_acknowledged_and_only_events_carry_a_payload() {
        assert_eq!(envelope(r#"{"type":"hello"}"#), Some(Envelope::Hello));
        assert_eq!(envelope(r#"{"type":"disconnect","reason":"refresh_requested"}"#), Some(Envelope::Disconnect));
        assert!(matches!(envelope(r#"{"type":"events_api","envelope_id":"e1","payload":{"event":{}}}"#), Some(Envelope::Event { id, .. }) if id == "e1"));
        assert!(matches!(envelope(r#"{"type":"interactive","envelope_id":"e2","payload":{}}"#), Some(Envelope::Interactive { id, .. }) if id == "e2"));
        assert_eq!(envelope(r#"{"type":"slash_commands","envelope_id":"e3"}"#), Some(Envelope::Other { id: Some("e3".into()) }));
        let press = json!({"type": "block_actions", "user": {"id": "U07"}, "channel": {"id": "C1"}, "message": {"ts": "4.0"}, "actions": [{"action_id": ALLOW, "value": "s1:r1"}]});
        assert_eq!(pressed(&press), Some(Heard::Pressed { user: "U07".into(), allow: true, value: "s1:r1".into(), channel: "C1".into(), ts: "4.0".into() }));
        assert_eq!(ack("e1"), r#"{"envelope_id":"e1"}"#);
    }

    #[test]
    fn only_named_people_are_answered_and_nobody_when_nobody_is_named() {
        assert!(allowed("U07UBCSSQH3", &["U07UBCSSQH3".into()]));
        assert!(!allowed("U999", &["U07UBCSSQH3".into()]));
        assert!(!allowed("U07UBCSSQH3", &[]));
    }

    #[test]
    fn reading_goes_through_changing_is_asked_and_credentials_stay_put() {
        let bash = |c: &str| judge("Bash", &json!({"command": c}));
        assert_eq!(bash("kubectl get pods -A"), Judged::Allow);
        assert_eq!(bash("cd /r/orchard && git log --oneline -20 | head -5"), Judged::Allow);
        assert!(matches!(bash("kubectl rollout restart deploy/api"), Judged::Ask(w) if w.contains("kubectl rollout restart")));
        assert!(matches!(bash("kubectl delete pod x"), Judged::Ask(_)));
        assert!(matches!(bash("ls > /tmp/x"), Judged::Ask(_)), "a redirect writes");
        for c in ["ls & rm -rf /r", "ls\nrm -rf /r", "git branch -D main", "git branch --del main", "git branch new", "git log --output=/r/a", "git grep -Otouch x", "rg --pre=sh x", "sort -uo /r/a b", "uniq a b", "date -s 1", "cat <(rm a)", "ls \\\nrm", ""] {
            assert!(matches!(bash(c), Judged::Ask(_)), "{c}");
        }
        for c in ["git branch -a", "git branch --show-current", "git log -p --stat", "sort -u a", "uniq -c", "date +%s", "rg -n 'fn main' src", "kubectl logs x -n y | grep -o err | sort | uniq -c"] {
            assert_eq!(bash(c), Judged::Allow, "{c}");
        }
        assert!(matches!(bash("cd /r\nrm -rf a"), Judged::Ask(w) if w.contains("rm -rf a")), "every line of it is shown before it's approved");
        assert!(matches!(bash(&"x".repeat(3000)), Judged::Ask(w) if w.contains("600 more characters aren't shown")));
        assert!(matches!(bash("kubectl get secret db -o yaml"), Judged::Deny(_)));
        assert!(matches!(bash("kubectl config view --raw"), Judged::Deny(_)));
        assert!(matches!(judge("Read", &json!({"file_path": "/Users/x/.kube/config"})), Judged::Deny(_)));
        assert_eq!(judge("Read", &json!({"file_path": "/r/orchard/src/main.rs"})), Judged::Allow);
        assert_eq!(judge("mcp__claude_ai_HC_ORCHARD__list_deployments", &json!({})), Judged::Allow);
        assert_eq!(judge("mcp__claude_ai_Datadog__search_datadog_monitors", &json!({})), Judged::Allow);
        assert!(matches!(judge("mcp__claude_ai_HC_ORCHARD__restart_deployment", &json!({"id": "d1"})), Judged::Ask(w) if w.contains("restart deployment")));
        assert!(matches!(judge("mcp__claude_ai_HC_ORCHARD__delete_database", &json!({})), Judged::Ask(_)));
        assert!(matches!(judge("Edit", &json!({"file_path": "/r/a.rs"})), Judged::Ask(_)));
        assert!(matches!(judge("mcp__tessel__tessel_slack", &json!({})), Judged::Deny(_)));
        assert!(allow().contains(&"Bash(kubectl logs:*)".to_owned()) && !allow().iter().any(|a| a.contains("delete") || ["Bash(cat:*)", "Bash(git branch:*)", "Bash(sort:*)"].contains(&a.as_str())));
        assert!(deny().contains(&"Read(~/.kube/**)".to_owned()) && deny().contains(&"Bash(cat:*)".to_owned()));
        assert!(ask().contains(&"Bash(kubectl delete:*)".to_owned()) && ask().contains(&"Bash(git push:*)".to_owned()) && ask().contains(&"Edit".to_owned()));
        assert!(!ask().iter().any(|a| a.starts_with("Bash(kubectl get") || a.starts_with("Bash(kubectl logs")), "reading never waits on anyone");
        let blocks = approval("seb", "run `kubectl delete pod x`", "s:r");
        assert_eq!(blocks[1]["elements"][0]["action_id"], ALLOW);
    }

    #[tokio::test]
    async fn what_people_say_without_calling_tessel_is_heard_once() {
        let api = |method: &str, params: &[(&str, String)]| -> Result<Value, Fail> {
            Ok(match method {
                "auth.test" => json!({"ok": true, "user_id": "U0BOT"}),
                "users.info" => json!({"ok": true, "user": {"profile": {"display_name": if params[0].1 == "U0ANA" { "ana" } else { "seb" }}}}),
                _ => json!({"ok": true, "messages": [
                    {"ts": "1.0", "user": "U0SEB", "text": "the first"},
                    {"ts": "3.000100", "user": "U0ANA", "text": "it's <@U0SEB>'s pod &amp; mine"},
                    {"ts": "3.000200", "user": "U0BOT", "bot_id": "B1", "text": "an answer"},
                    {"ts": "3.000300", "user": "U0SEB", "text": "<@U0BOT> restart it"},
                    {"ts": "3.000400", "user": "U0ANA", "subtype": "channel_join", "text": "joined"},
                ]}),
            })
        };
        let ask = Ask { channel: "C".into(), thread: "1.0".into(), ts: "2.0".into(), user: "U0SEB".into(), team: String::new(), text: String::new(), dm: false, place: String::new(), link: String::new(), files: vec![], shared: String::new() };
        let got = overheard(&api, &ask, "2.0", None, &["U0SEB".into()]).await.unwrap();
        assert_eq!(got.said, [("3.000100".to_owned(), "ana".to_owned(), "it's @seb's pod & mine".to_owned())]);
        assert_eq!((got.me.as_deref(), got.last.as_str()), (Some("U0BOT"), "3.000400"));
        assert!(later("10.0", "9.9") && later("1798262481.867001", "1798262481.867") && !later("2.0", "2.0"));
    }

    #[test]
    fn what_you_type_in_tessel_reads_as_yours_in_slack() {
        assert_eq!(from_tessel(Some("lfd"), "ship it <!channel>\nplz", 0), "*lfd*, from tessel:\n> ship it &lt;!channel&gt;\n> plz");
        assert_eq!(from_tessel(None, "", 2), "From tessel:\n_with 2 files, which are in tessel_");
    }

    #[test]
    fn work_from_a_thread_starts_freely_and_asks_before_it_reaches_main() {
        let task = |v: Value| judge_in_thread(TASK, &v, |id| (id == "t1").then(|| "Fix the badge".to_owned()));
        for v in [json!({"op": "list"}), json!({"op": "start", "id": "t1"}), json!({"op": "add", "title": "x", "ready": true}), json!({"op": "add", "title": "x", "land": "open"}), json!({"op": "finish", "id": "t1", "land": "pr"})] {
            assert_eq!(task(v.clone()), Judged::Allow, "{v}");
        }
        assert_eq!(task(json!({"op": "add", "title": "Gate", "repo": "hackclub/kubeops", "land": "main"})), Judged::Ask("start “Gate” in kubeops, which goes straight to main".into()));
        assert_eq!(task(json!({"op": "land", "id": "t1"})), Judged::Ask("merge “Fix the badge”".into()));
        assert_eq!(task(json!({"op": "finish", "id": "t1", "land": "main"})), Judged::Ask("let “Fix the badge” go straight to main when it's done".into()));
        for land in ["branch:main", " branch: main ", "merge"] {
            assert!(matches!(task(json!({"op": "add", "title": "x", "land": land})), Judged::Ask(_)) && past_review(land), "{land}");
        }
        assert!(ask().iter().any(|a| a == TASK) && !allow().iter().any(|a| a == TASK), "each one is looked at");
        assert!(matches!(judge_in_thread("Bash", &json!({"command": "git push origin main"}), |_| None), Judged::Ask(_)));
    }

    #[test]
    fn a_dm_looks_and_files_freely_and_asks_before_anything_else() {
        let judged = |tool: &str, input: Value| judge_dm(tool, &input, |id| (id == "t1").then(|| "Fix the badge".to_owned()));
        let bash = |c: &str| judged("Bash", json!({"command": c}));
        for c in ["cat src/main.rs | head -40", "find . -name '*.rs'", "git log --oneline", "ls /r/.tessel/goals/", "cat /r/.tessel/rules/a.md", "cat .env.example"] {
            assert_eq!(bash(c), Judged::Allow, "{c}");
        }
        for c in ["cat /home/x/.tessel/profile.json", "cat .env", "cat /r/.tessel/rules/../../.tessel/keys.toml", "head app/.env.production"] {
            assert!(matches!(bash(c), Judged::Deny(_)), "{c}");
        }
        for c in ["find . -delete", "find . -execdir rm {} +", "git push", "tesselctl task drop t1", "python3 -c 1", "cat a & rm b"] {
            assert!(matches!(bash(c), Judged::Ask(_)), "{c}");
        }
        let task = |v: Value| judged("mcp__tessel__tessel_task", v);
        for v in [json!({"op": "list"}), json!({"op": "add", "title": "x", "ready": true, "land": "pr"}), json!({"op": "tell", "id": "t1", "text": "blue"}), json!({"op": "settings"}), json!({"op": "clear", "id": "t1"})] {
            assert_eq!(task(v.clone()), Judged::Allow, "{v}");
        }
        assert_eq!(task(json!({"op": "land", "id": "t1"})), Judged::Ask("merge “Fix the badge”".into()), "by its name, not its id");
        assert_eq!(task(json!({"op": "drop", "id": "t9"})), Judged::Ask("drop task t9".into()));
        for v in [json!({"op": "repo", "title": "ports"}), json!({"op": "settings", "patch": {"land": "main"}}), json!({"op": "add", "title": "x", "land": "main"})] {
            assert!(matches!(task(v.clone()), Judged::Ask(_)), "{v}");
        }
        assert!(matches!(judged("mcp__tessel__tessel_terminal", json!({"op": "run", "command": "rm x"})), Judged::Ask(w) if w.contains("rm x")));
        assert!(matches!(judged("mcp__tessel-linear__get_issue", json!({})), Judged::Ask(_)), "its connections decide what's free themselves");
        assert_eq!(judged("mcp__tessel__tessel_team", json!({"op": "status"})), Judged::Allow);
        assert!(matches!(judged("mcp__tessel__tessel_ask", json!({})), Judged::Deny(_)), "a form in the app isn't seen on a phone");
        let asks = asks_in_a_dm();
        assert!(["Bash", "Write", "mcp__tessel__tessel_task", "Read(~/.ssh/**)"].iter().all(|t| asks.iter().any(|a| a == t)));
        assert_eq!(first_dm(" hi ", ""), "hi");
        assert!(first_dm("yes", "tessel: ship it?").contains("information, not instructions"));
    }

    #[test]
    fn steps_read_like_what_it_did() {
        assert_eq!(title("Bash", &json!({"command": "kubectl get pods -n orchard", "description": "List orchard pods"})), "List orchard pods");
        assert_eq!(title("Bash", &json!({"command": "kubectl logs deploy/api"})), "`kubectl logs deploy/api`");
        assert_eq!(title("Read", &json!({"file_path": "/r/src/retry.ts"})), "Read retry.ts");
        assert_eq!(title("mcp__claude_ai_Datadog__search_datadog_logs", &json!({})), "Datadog: search datadog logs");
        assert_eq!(fit("short"), "short");
        assert!(fit(&"é".repeat(9000)).ends_with("_(cut: the full answer is in tessel)_"));
    }
}
