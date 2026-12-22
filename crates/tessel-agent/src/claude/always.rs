use serde_json::{Value, json};
use tessel_proto::AllowRule;

const RUNS_OTHERS: &[&str] = &[
    "sudo", "doas", "su", "env", "xargs", "nohup", "time", "timeout", "nice", "ssh", "sh", "bash", "zsh", "fish", "dash", "eval", "exec", "command", "watch", "caffeinate", "setsid", "parallel", "npx", "bunx", "uvx",
];
const RUNS_ANYTHING: &[&str] = &["exec", "dlx", "x", "eval", "api"];
const RUN_ANYTHING: &[&str] = &["uv", "poetry", "pipenv", "docker", "podman", "nix", "rustup", "pixi", "hatch"];

pub fn offered(tool: &str, input: &Value, suggestions: &[Value]) -> Vec<AllowRule> {
    let Some(command) = input.get("command").and_then(Value::as_str).filter(|_| tool == "Bash") else { return Vec::new() };
    if suggestions.is_empty() || input.get("dangerouslyDisableSandbox").and_then(Value::as_bool).unwrap_or(false) {
        return Vec::new();
    }
    let mut rules: Vec<AllowRule> = Vec::new();
    for s in suggestions {
        if s["type"] != "addRules" || s["behavior"] != "allow" {
            return Vec::new();
        }
        let Some(listed) = s["rules"].as_array().filter(|r| !r.is_empty()) else { return Vec::new() };
        for r in listed {
            let Some(content) = r["ruleContent"].as_str().filter(|c| r["toolName"] == "Bash" && narrow(c, command)) else { return Vec::new() };
            let rule = AllowRule { tool: "Bash".into(), rule: content.to_owned() };
            if !rules.contains(&rule) {
                rules.push(rule);
            }
        }
    }
    rules
}

fn narrow(rule: &str, command: &str) -> bool {
    if rule.trim().is_empty() || rule.contains(['\n', '\r']) {
        return false;
    }
    let Some(prefix) = rule.strip_suffix(" *").or_else(|| rule.strip_suffix(":*")) else {
        return !rule.contains('*') && starts_a_word(rule.trim(), command);
    };
    let words: Vec<&str> = prefix.split_whitespace().collect();
    let [first, second, ..] = words[..] else { return false };
    let first = first.rsplit('/').next().unwrap_or(first);
    !prefix.contains('*')
        && !words.iter().any(|w| w.starts_with('-') || w.contains('='))
        && !RUNS_OTHERS.contains(&first)
        && !RUNS_ANYTHING.contains(&second)
        && !(second == "run" && RUN_ANYTHING.contains(&first))
        && starts_a_word(prefix, command)
}

fn starts_a_word(prefix: &str, command: &str) -> bool {
    command.match_indices(prefix).any(|(at, _)| {
        let before = command[..at].chars().next_back();
        let after = command[at + prefix.len()..].chars().next();
        before.is_none_or(|c| c.is_whitespace() || "(;&|".contains(c)) && after.is_none_or(|c| c.is_whitespace() || ";&|)".contains(c))
    })
}

pub fn settings(rules: &[AllowRule]) -> Value {
    let allow: Vec<String> = rules.iter().map(|r| format!("{}({})", r.tool, r.rule.replace('\\', "\\\\").replace('(', "\\(").replace(')', "\\)"))).collect();
    json!({"permissions": {"allow": allow}})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add(rules: &[&str]) -> Value {
        let rules: Vec<Value> = rules.iter().map(|r| json!({"toolName": "Bash", "ruleContent": r})).collect();
        json!({"type": "addRules", "rules": rules, "behavior": "allow", "destination": "localSettings"})
    }

    fn offers(command: &str, suggestions: &[Value]) -> Vec<String> {
        offered("Bash", &json!({"command": command}), suggestions).into_iter().map(|r| r.rule).collect()
    }

    #[test]
    fn what_claude_suggests_for_the_command_is_offered_as_it_is() {
        assert_eq!(offers("cargo test -p foo", &[add(&["cargo test *"])]), ["cargo test *"]);
        assert_eq!(offers("curl -s https://example.com", &[add(&["curl -s https://example.com"])]), ["curl -s https://example.com"]);
        assert_eq!(offers("npm test && git push origin main", &[add(&["npm test *", "git push *"])]), ["npm test *", "git push *"]);
    }

    #[test]
    fn nothing_is_offered_that_reaches_past_the_command() {
        let none: Vec<String> = Vec::new();
        assert_eq!(offers("rm -rf build", &[add(&["rm -rf build"]), json!({"type": "addDirectories", "directories": ["/tmp"], "destination": "session"})]), none);
        assert_eq!(offers("touch a", &[json!({"type": "setMode", "mode": "acceptEdits", "destination": "session"})]), none);
        for (command, rule) in [
            ("npm test", "*"),
            ("npm test", "npm *"),
            ("npm test", "npm:*"),
            ("npm test", "git push *"),
            ("npm testing", "npm test *"),
            ("cat a*", "cat a*"),
            ("sudo rm a", "sudo rm *"),
            ("/usr/bin/sudo rm a", "/usr/bin/sudo rm *"),
            ("node -e 1", "node -e *"),
            ("npm exec foo", "npm exec *"),
            ("docker run alpine", "docker run *"),
            ("A=1 npm test", "A=1 npm *"),
            ("echo a\necho b", "echo a\necho b"),
            ("ls", ""),
        ] {
            assert_eq!(offers(command, &[add(&[rule])]), none, "{rule} for {command}");
        }
        assert_eq!(offers("npm test && ls", &[add(&["npm test *", "*"])]), none, "one rule too broad and none are offered");
        assert_eq!(offered("Bash", &json!({"command": "npm test", "dangerouslyDisableSandbox": true}), &[add(&["npm test *"])]), []);
        assert_eq!(offered("Edit", &json!({"command": "npm test"}), &[add(&["npm test *"])]), []);
        let everything = json!({"type": "addRules", "rules": [{"toolName": "Bash"}], "behavior": "allow"});
        assert_eq!(offers("npm test", &[everything]), none);
    }

    #[test]
    fn a_rule_is_written_the_way_claude_reads_it() {
        let rule = |r: &str| AllowRule { tool: "Bash".into(), rule: r.into() };
        assert_eq!(settings(&[rule("cargo test *"), rule(r"echo \(a)")]), json!({"permissions": {"allow": ["Bash(cargo test *)", r"Bash(echo \\\(a\))"]}}));
        assert_eq!(settings(&[]), json!({"permissions": {"allow": []}}));
    }
}
