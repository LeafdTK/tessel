//! the "currently doing" line: one short human sentence for a tool call.
//!
//! here rather than in the daemon so every client words a tool call the same way.

use serde_json::Value;

const MAX: usize = 80;
pub const COMMAND_IN_A_ROW: usize = 90;

/// a short description of a tool call, from whatever fields it has.
/// works on field names, not a fixed tool list, so a tool we've never seen
/// still gets something better than nothing.
pub fn close_partial_json(partial: &str) -> Option<Value> {
    let mut out = String::with_capacity(partial.len() + 16);
    let mut stack: Vec<char> = Vec::new();
    let (mut in_str, mut esc, mut expect_key, mut str_is_key, mut after_key) = (false, false, false, false, false);
    for c in partial.chars() {
        out.push(c);
        if in_str {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
                after_key = str_is_key;
            }
            continue;
        }
        match c {
            '"' => {
                in_str = true;
                str_is_key = stack.last() == Some(&'{') && expect_key;
                after_key = false;
            }
            '{' => {
                stack.push('{');
                expect_key = true;
            }
            '[' => {
                stack.push('[');
                expect_key = false;
            }
            '}' | ']' => {
                stack.pop();
                expect_key = false;
                after_key = false;
            }
            ':' => {
                expect_key = false;
                after_key = false;
            }
            ',' => expect_key = stack.last() == Some(&'{'),
            _ => {}
        }
    }
    if in_str {
        if esc {
            out.pop();
        }
        if let Some(at) = out.rfind("\\u").filter(|at| out.len() - at < 6) {
            out.truncate(at);
        }
        out.push('"');
        if str_is_key {
            out.push_str(":null");
        }
    } else {
        let trimmed = out.trim_end().len();
        out.truncate(trimmed);
        while out.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '+') {
            out.pop();
        }
        let trimmed = out.trim_end().len();
        out.truncate(trimmed);
        if out.ends_with(',') {
            out.pop();
        }
        if out.ends_with(':') || (after_key && out.ends_with('"')) {
            if !out.ends_with(':') {
                out.push(':');
            }
            out.push_str("null");
        }
    }
    for open in stack.iter().rev() {
        out.push(if *open == '{' { '}' } else { ']' });
    }
    serde_json::from_str(&out).ok()
}

pub fn wants(tool: &str, input: &Value) -> String {
    match input.get("command").and_then(Value::as_str).map(str::trim) {
        Some(cmd) if !tool.starts_with("mcp__") && !cmd.is_empty() && !cmd.contains('\n') && cmd.chars().count() <= COMMAND_IN_A_ROW => format!("running {cmd}"),
        _ => summarize_tool(tool, input),
    }
}

pub fn outside_tool(tool: &str) -> Option<(String, String)> {
    let (server, name) = tool.strip_prefix("mcp__")?.split_once("__")?;
    if server == "tessel" {
        return None;
    }
    let server = server.trim_start_matches("claude_ai_").trim_start_matches("plugin_").trim_start_matches("tessel-");
    let name = name.strip_prefix(&format!("{}_", server.to_lowercase())).unwrap_or(name);
    Some((name.replace(['_', '-'], " "), server.replace('_', " ")))
}

pub fn summarize_tool(tool: &str, input: &Value) -> String {
    let s = |k: &str| input.get(k).and_then(Value::as_str).filter(|v| !v.trim().is_empty());
    let line = if let Some((name, server)) = outside_tool(tool) {
        let of = ["subject", "title", "name", "query"].into_iter().find_map(s).map(|t| format!(": {}", first_line(t))).unwrap_or_default();
        format!("{name} in {server}{of}")
    } else if let Some(path) = s("file_path").or_else(|| s("notebook_path")) {
        let verb = match tool {
            "Read" => "reading",
            "Write" => "writing",
            _ => "editing",
        };
        format!("{verb} {}", basename(path))
    } else if let Some(cmd) = s("command") {
        // agents usually describe their own commands better than the command does.
        match s("description") {
            Some(d) => lower_first(d),
            None if cmd.trim().lines().nth(1).is_some() => format!("running {} …", first_line(cmd)),
            None => format!("running {}", first_line(cmd)),
        }
    } else if let Some(pattern) = s("pattern") {
        format!("searching for {pattern}")
    } else if let Some(url) = s("url") {
        format!("fetching {url}")
    } else if tool == "ToolSearch" {
        // the agent fetching one of its own tools, not looking something up for you.
        "loading a tool".to_owned()
    } else if let Some(q) = s("query") {
        format!("searching the web for {q}")
    } else if let Some(d) = s("description") {
        match tool {
            "Agent" | "Task" => format!("subagent: {}", lower_first(d)),
            _ => lower_first(d),
        }
    } else {
        format!("using {tool}")
    };
    truncate(&line)
}

pub fn truncate(s: &str) -> String {
    let s = first_line(s);
    if s.chars().count() <= MAX {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(MAX - 1).collect();
    out.push('…');
    out
}

fn first_line(s: &str) -> &str {
    s.trim().lines().next().unwrap_or("").trim()
}

fn basename(path: &str) -> &str {
    path.rsplit('/').find(|p| !p.is_empty()).unwrap_or(path)
}

fn lower_first(s: &str) -> String {
    let s = first_line(s);
    let mut chars = s.chars();
    match chars.next() {
        // keep acronyms and proper nouns: only lower "Run tests", not "URL check".
        Some(c) if c.is_uppercase() && chars.clone().next().is_some_and(|n| n.is_lowercase()) => {
            c.to_lowercase().collect::<String>() + chars.as_str()
        }
        _ => s.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn files() {
        assert_eq!(summarize_tool("Edit", &json!({"file_path": "/a/b/src/main.rs"})), "editing main.rs");
        assert_eq!(summarize_tool("Read", &json!({"file_path": "/a/b/Cargo.toml"})), "reading Cargo.toml");
        assert_eq!(summarize_tool("Write", &json!({"file_path": "notes.md", "content": "x"})), "writing notes.md");
    }

    #[test]
    fn commands_prefer_their_description() {
        assert_eq!(summarize_tool("Bash", &json!({"command": "cargo test -q", "description": "Run the tests"})), "run the tests");
        assert_eq!(summarize_tool("Bash", &json!({"command": "cargo test -q\necho done"})), "running cargo test -q …", "says there is more of it");
    }

    #[test]
    fn asking_leave_shows_the_command_itself_when_all_of_it_fits() {
        assert_eq!(wants("Bash", &json!({"command": "rm -rf build", "description": "Tidy up"})), "running rm -rf build");
        assert_eq!(wants("Bash", &json!({"command": "cd a\nrm -rf build", "description": "Tidy up"})), "tidy up");
        assert_eq!(wants("Bash", &json!({"command": "x".repeat(COMMAND_IN_A_ROW + 1), "description": "Tidy up"})), "tidy up");
        assert_eq!(wants("Read", &json!({"file_path": "/a/.env"})), "reading .env");
    }

    #[test]
    fn a_connected_tool_reads_as_words() {
        assert_eq!(summarize_tool("mcp__mail__send_reply", &json!({"subject": "Re: Delete my account", "body": "Hi"})), "send reply in mail: Re: Delete my account");
        assert_eq!(summarize_tool("mcp__claude_ai_Slack__slack_send_message", &json!({"text": "hi"})), "send message in Slack");
        assert_eq!(summarize_tool("mcp__github__create-issue", &json!({"title": "Broken", "command": "x"})), "create issue in github: Broken");
        assert_eq!(outside_tool("mcp__tessel-linear__list_issues"), Some(("list issues".into(), "linear".into())), "a connection is called what it's called, not tessel");
        assert_eq!(summarize_tool("mcp__tessel__tessel_prove", &json!({})), "using mcp__tessel__tessel_prove");
    }

    #[test]
    fn search_fetch_subagent_and_unknown() {
        assert_eq!(summarize_tool("Grep", &json!({"pattern": "fn main"})), "searching for fn main");
        assert_eq!(summarize_tool("WebFetch", &json!({"url": "https://example.com"})), "fetching https://example.com");
        assert_eq!(summarize_tool("Agent", &json!({"description": "Audit the parser", "prompt": "..."})), "subagent: audit the parser");
        assert_eq!(summarize_tool("ToolSearch", &json!({"query": "select:ExitPlanMode", "max_results": 1})), "loading a tool", "not a web search");
        assert_eq!(summarize_tool("Mystery", &json!({})), "using Mystery");
        assert_eq!(summarize_tool("Mystery", &Value::Null), "using Mystery");
    }

    #[test]
    fn long_lines_are_cut_on_a_char_boundary() {
        let long = "é".repeat(300);
        let out = summarize_tool("Bash", &json!({"command": long}));
        assert_eq!(out.chars().count(), MAX);
        assert!(out.ends_with('…'));
    }

    #[test]
    fn acronyms_keep_their_case() {
        assert_eq!(summarize_tool("Bash", &json!({"command": "x", "description": "URL check"})), "URL check");
    }

    #[test]
    fn tool_input_still_being_written_reads_as_far_as_it_got() {
        let close = |s: &str| close_partial_json(s).unwrap_or(Value::Null);
        assert_eq!(close(r#"{"file_path": "src/a.rs", "content": "fn main() {\n    println!(\"hi"#), serde_json::json!({"file_path": "src/a.rs", "content": "fn main() {\n    println!(\"hi"}));
        assert_eq!(close(r#"{"command": "cargo te"#), serde_json::json!({"command": "cargo te"}));
        assert_eq!(close(r#"{"file_path": "a", "con"#), serde_json::json!({"file_path": "a", "con": null}));
        assert_eq!(close(r#"{"file_path": "a","#), serde_json::json!({"file_path": "a"}));
        assert_eq!(close(r#"{"file_path": "a", "limit": 12"#), serde_json::json!({"file_path": "a", "limit": null}), "a number that may still be growing isn't guessed at");
        assert_eq!(close(r#"{"todos": [{"content": "x", "status": "pend"#), serde_json::json!({"todos": [{"content": "x", "status": "pend"}]}));
        assert_eq!(close(r#"{"content": "a\"#), serde_json::json!({"content": "a"}), "a half escape is dropped");
        assert_eq!(close(r#"{"content": "caf\u00"#), serde_json::json!({"content": "caf"}));
        assert_eq!(close(""), Value::Null);
        assert_eq!(close(r#"{"a": 1}"#), serde_json::json!({"a": 1}));
    }
}
