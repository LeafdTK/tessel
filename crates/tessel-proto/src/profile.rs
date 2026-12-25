use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    #[serde(default)]
    pub about: String,
    #[serde(default)]
    pub links: Vec<Link>,
    #[serde(default)]
    pub mcp: Vec<McpServer>,
    #[serde(default = "yes")]
    pub claude_servers: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub github_askers: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slack_askers: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub slack_me: String,
    #[serde(default = "yes")]
    pub answer_slack: bool,
    #[serde(default = "yes")]
    pub decide_when_away: bool,
}

impl Default for Profile {
    fn default() -> Self {
        Self { about: String::new(), links: Vec::new(), mcp: Vec::new(), claude_servers: true, github_askers: Vec::new(), slack_askers: Vec::new(), slack_me: String::new(), answer_slack: true, decide_when_away: true }
    }
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FoundServer {
    pub name: String,
    #[serde(default)]
    pub transport: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub status: String,
}

impl FoundServer {
    pub fn usable(&self) -> bool {
        matches!(self.status.as_str(), "connected" | "pending")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub name: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct McpServer {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

impl McpServer {
    pub fn config(&self) -> serde_json::Value {
        if self.command.trim().is_empty() {
            serde_json::json!({"type": "http", "url": self.url, "headers": self.headers})
        } else {
            serde_json::json!({"type": "stdio", "command": self.command, "args": self.args, "env": self.env})
        }
    }

    pub fn slug(&self) -> String {
        let s: String = self.name.trim().to_ascii_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        s.trim_matches('-').to_owned()
    }
}

impl Profile {
    pub fn is_me(&self, slack: &str) -> bool {
        !slack.is_empty() && self.slack_me.trim().eq_ignore_ascii_case(slack) && self.slack_askers.iter().any(|a| a.trim().eq_ignore_ascii_case(slack))
    }

    pub fn my_slack(&self) -> Option<&str> {
        Some(self.slack_me.trim()).filter(|m| self.is_me(m)).or_else(|| self.slack_askers.first().map(|a| a.trim())).filter(|u| !u.is_empty())
    }

    pub fn answers_the_same_people(&self, other: &Self) -> bool {
        (&self.github_askers, &self.slack_askers, &self.slack_me, self.answer_slack) == (&other.github_askers, &other.slack_askers, &other.slack_me, other.answer_slack)
    }

    pub fn note(&self) -> String {
        let mut out = String::new();
        if !self.about.trim().is_empty() {
            out.push_str(&format!("\n\nAbout the person you work for, in their words:\n{}", self.about.trim()));
        }
        if !self.links.is_empty() {
            out.push_str("\n\nTheir docs and references (read the ones that bear on the work before guessing):");
            for l in &self.links {
                let note = if l.note.trim().is_empty() { String::new() } else { format!(": {}", l.note.trim()) };
                out.push_str(&format!("\n- {} <{}>{note}", l.name.trim(), l.url.trim()));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_becomes_a_note_and_servers_become_configs() {
        let p = Profile {
            about: "I run Orchard, a PaaS on Kubernetes.".into(),
            links: vec![Link { name: "Orchard docs".into(), url: "https://orchard.hackclub.com/docs".into(), note: "how users deploy".into() }],
            mcp: vec![
                McpServer { name: "Linear".into(), url: "https://mcp.linear.app/mcp".into(), ..Default::default() },
                McpServer { name: "kube read".into(), command: "kubectl-mcp".into(), args: vec!["--read-only".into()], ..Default::default() },
            ],
            ..Default::default()
        };
        let note = p.note();
        assert!(note.contains("I run Orchard") && note.contains("- Orchard docs <https://orchard.hackclub.com/docs>: how users deploy"));
        assert_eq!(p.mcp[0].config()["type"], "http");
        assert_eq!(p.mcp[1].config()["args"][0], "--read-only");
        assert_eq!(p.mcp[1].slug(), "kube-read");
        assert!(Profile::default().note().is_empty());
    }

    #[test]
    fn only_the_account_you_picked_is_you_and_only_while_it_may_ask() {
        let two = Profile { slack_askers: vec!["U0ANA".into(), "U0SEB".into()], ..Default::default() };
        assert!(!two.is_me("U0ANA") && !two.is_me(""), "nobody is, until it's picked");
        assert_eq!(two.my_slack(), Some("U0ANA"));
        let me = Profile { slack_me: "U0SEB".into(), ..two.clone() };
        assert!(me.is_me("U0SEB") && !me.is_me("U0ANA"));
        assert_eq!(me.my_slack(), Some("U0SEB"));
        assert!(!me.answers_the_same_people(&two) && me.answers_the_same_people(&Profile { about: "x".into(), ..me.clone() }));
        let gone = Profile { slack_askers: vec!["U0ANA".into()], ..me };
        assert!(!gone.is_me("U0SEB"));
        assert_eq!(gone.my_slack(), Some("U0ANA"));
    }

    #[test]
    fn claude_s_own_servers_are_on_unless_turned_off() {
        let old: Profile = serde_json::from_str(r#"{"about": "x"}"#).unwrap();
        assert!(old.claude_servers, "a profile saved before the switch keeps them");
        assert!(Profile::default().claude_servers);
        let off: Profile = serde_json::from_str(r#"{"claude_servers": false}"#).unwrap();
        assert!(!off.claude_servers);
    }
}
