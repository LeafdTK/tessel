use super::teams::joined;

const PLAIN: [(&str, &str); 6] = [("get", "read"), ("fetch", "read"), ("retrieve", "read"), ("view", "read"), ("query", "search"), ("upsert", "update")];
const VERBS: [&str; 47] = [
    "add", "approve", "archive", "assign", "browse", "cancel", "check", "close", "comment", "copy", "create", "delete", "download", "draft", "edit", "export", "find", "import", "invite", "label", "list", "make", "mark", "merge", "move", "open", "pin", "post", "publish", "read", "remove",
    "rename", "reply", "restore", "run", "save", "schedule", "search", "send", "set", "share", "start", "stop", "update", "upload", "watch", "write",
];
const BETWEEN: [&str; 5] = ["to", "from", "in", "on", "for"];
const AS_IT_IS: [&str; 6] = ["and", "or", "by", "with", "as", "of"];
const ONE_AND_MANY: [&str; 15] = ["documentation", "all", "mail", "email", "data", "metadata", "history", "info", "information", "content", "feedback", "me", "usage", "text", "media"];

pub(crate) fn able(server: &str, tools: &[String]) -> String {
    let home = words(server.rsplit("__").next().unwrap_or(server));
    let mut does: Vec<(String, Vec<String>)> = Vec::new();
    for t in tools {
        if t == "*" {
            does.clear();
            break;
        }
        let (verb, what) = act(t, &home);
        match does.iter_mut().find(|(w, _)| *w == what) {
            Some((_, verbs)) if !verbs.contains(&verb) => verbs.push(verb),
            Some(_) => {}
            None => does.push((what, vec![verb])),
        }
    }
    let mut acts: Vec<(Vec<String>, Vec<String>)> = Vec::new();
    for (what, verbs) in does {
        match acts.iter_mut().find(|(v, to)| *v == verbs && !what.is_empty() && !to[0].is_empty()) {
            Some((_, to)) => to.push(what),
            None => acts.push((verbs, vec![what])),
        }
    }
    let nested = acts.len() > 1 && acts.iter().any(|(verbs, to)| verbs.len() + to.len() > 2);
    let said: Vec<String> = acts.iter().map(|(verbs, to)| format!("{} {}", joined(verbs), joined(to)).trim_end().to_owned()).collect();
    let said = match said.as_slice() {
        [] => "everything".to_owned(),
        [most @ .., last] if nested => format!("{}, and {last}", most.join(", ")),
        all => joined(all),
    };
    let mut said = if home.is_empty() { said } else { format!("{said} in {}", home.join(" ")) };
    if let Some(first) = said.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    said
}

pub(crate) fn plain(tool: &str, server: &str) -> String {
    let (verb, what) = parts(tool, &words(server));
    format!("{verb} {}", what.join(" ")).trim_end().to_owned()
}

pub(crate) fn object(tool: &str, server: &str) -> String {
    let (verb, what) = act(tool, &words(server));
    if what.is_empty() { verb } else { what }
}

fn words(name: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut low = false;
    for c in name.chars() {
        if !c.is_alphanumeric() || (low && c.is_uppercase()) {
            out.push(String::new());
        }
        if c.is_alphanumeric() {
            out.last_mut().unwrap().extend(c.to_lowercase());
        }
        low = c.is_lowercase() || c.is_ascii_digit();
    }
    out.retain(|w| !w.is_empty());
    out
}

fn act(tool: &str, home: &[String]) -> (String, String) {
    let (verb, what) = parts(tool, home);
    let said = if verb == "use" { what.join(" ") } else { many(&what) };
    (verb, said)
}

fn parts(tool: &str, home: &[String]) -> (String, Vec<String>) {
    let all = words(tool.rsplit("__").next().unwrap_or(tool));
    let mut said = all.strip_prefix(home).filter(|rest| !rest.is_empty()).unwrap_or(&all).to_vec();
    let verb = |w: &String| PLAIN.iter().find(|(raw, _)| raw == w).map(|(_, plain)| *plain).or_else(|| VERBS.iter().find(|v| *v == w).copied());
    if let Some(v) = said.first().and_then(verb) {
        said.remove(0);
        return (v.to_owned(), said);
    }
    if let Some(v) = said.last().and_then(verb) {
        said.pop();
        return (v.to_owned(), said);
    }
    ("use".into(), said)
}

fn many(what: &[String]) -> String {
    if what.iter().any(|w| AS_IT_IS.contains(&w.as_str())) {
        return what.join(" ");
    }
    let ends = |i: usize| what.get(i + 1).is_none_or(|next| BETWEEN.contains(&next.as_str()));
    what.iter().enumerate().map(|(i, w)| if ends(i) && !BETWEEN.contains(&w.as_str()) { plural(w) } else { w.clone() }).collect::<Vec<_>>().join(" ")
}

fn plural(w: &str) -> String {
    if w.ends_with('s') || !w.is_ascii() || ONE_AND_MANY.contains(&w) {
        return w.to_owned();
    }
    match w.strip_suffix('y') {
        Some(stem) if !stem.ends_with(['a', 'e', 'i', 'o', 'u']) => format!("{stem}ies"),
        _ if w.ends_with("ch") || w.ends_with("sh") || w.ends_with('x') => format!("{w}es"),
        _ => format!("{w}s"),
    }
}

#[cfg(test)]
mod tests {
    use super::{able, object, plain};

    #[test]
    fn one_tool_reads_like_one_thing_done() {
        assert_eq!(plain("update_issue", "linear"), "update issue");
        assert_eq!(plain("linear_list_issues", "linear"), "list issues");
        assert_eq!(object("get_document", "linear"), "documents");
        assert_eq!(object("search_documentation", "linear"), "documentation");
        assert_eq!(object("search", "linear"), "search");
    }

    #[test]
    fn what_a_server_lets_it_do_reads_like_a_sentence() {
        let said = |server: &str, tools: &[&str]| able(server, &tools.iter().map(|t| (*t).to_owned()).collect::<Vec<_>>());
        assert_eq!(said("mail", &["search", "read_thread"]), "Search and read threads in mail");
        assert_eq!(said("docs", &[]), "Everything in docs");
        assert_eq!(said("docs", &["*"]), "Everything in docs");
        assert_eq!(said("slack", &["slack_read_thread", "slack_send_message"]), "Read threads and send messages in slack");
        assert_eq!(said("linear", &["list_issues", "get_issue", "create_issue", "searchProjects"]), "List, read and create issues, and search projects in linear");
        assert_eq!(said("github", &["issue_read", "pull_request_read", "add_comment_to_issue"]), "Read issues and pull requests, and add comments to issues in github");
        assert_eq!(said("google-drive", &["files.list", "copy-file", "get_file_history"]), "List and copy files, and read file history in google drive");
        assert_eq!(said("legal_db", &["query", "whoami", "find_entry_by_name"]), "Search, use whoami and find entry by name in legal db");
        assert_eq!(said("", &["é"]), "Use é");
    }
}
