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
    #[serde(default = "per_ask")]
    pub slack_ask_usd: f64,
    #[serde(default = "per_day")]
    pub slack_day_usd: f64,
}

fn per_ask() -> f64 {
    2.0
}

fn per_day() -> f64 {
    20.0
}

impl Default for Profile {
    fn default() -> Self {
        Self { about: String::new(), links: Vec::new(), mcp: Vec::new(), claude_servers: true, github_askers: Vec::new(), slack_askers: Vec::new(), slack_ask_usd: per_ask(), slack_day_usd: per_day() }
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
    fn claude_s_own_servers_are_on_unless_turned_off() {
        let old: Profile = serde_json::from_str(r#"{"about": "x"}"#).unwrap();
        assert!(old.claude_servers, "a profile saved before the switch keeps them");
        assert!(Profile::default().claude_servers);
        let off: Profile = serde_json::from_str(r#"{"claude_servers": false}"#).unwrap();
        assert!(!off.claude_servers);
    }
}
