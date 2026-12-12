use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    #[serde(default)]
    pub about: String,
    #[serde(default)]
    pub links: Vec<Link>,
    #[serde(default)]
    pub mcp: Vec<McpServer>,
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
        };
        let note = p.note();
        assert!(note.contains("I run Orchard") && note.contains("- Orchard docs <https://orchard.hackclub.com/docs>: how users deploy"));
        assert_eq!(p.mcp[0].config()["type"], "http");
        assert_eq!(p.mcp[1].config()["args"][0], "--read-only");
        assert_eq!(p.mcp[1].slug(), "kube-read");
        assert!(Profile::default().note().is_empty());
    }
}
