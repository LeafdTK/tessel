use crate::{SessionId, Workflow};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Team {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub about: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub goal: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<Member>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<Access>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runs_a_day: Option<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub light: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workflows: Vec<Workflow>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub memory: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub folder: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TeamDraft {
    pub team: Team,
    #[serde(default)]
    pub yaml: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub workflows: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why: String,
    #[serde(default)]
    pub at_ms: crate::Millis,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub does: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Access {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub servers: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub web: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub private: bool,
}

pub fn split(workflow: &str) -> Option<(&str, &str)> {
    workflow.split_once('/').filter(|(team, name)| !team.is_empty() && !name.is_empty() && !name.contains('/'))
}

impl Team {
    pub fn member(&self, name: &str) -> Option<&Member> {
        self.members.iter().find(|m| m.name.eq_ignore_ascii_case(name.trim()))
    }

    pub fn may_call(&self, workflow: &str) -> bool {
        self.calls.iter().any(|c| c == workflow || split(workflow).is_some_and(|(team, _)| c == team))
    }

    pub fn calls_teams(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for c in &self.calls {
            let team = c.split('/').next().unwrap_or(c);
            if !team.is_empty() && !out.contains(&team) {
                out.push(team);
            }
        }
        out
    }

    pub fn private(&self) -> bool {
        self.access.as_ref().is_some_and(|a| a.private)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_team_calls_only_what_it_lists() {
        let t = Team { calls: vec!["gdpr/requests".into(), "general".into()], ..Default::default() };
        assert!(t.may_call("gdpr/requests"));
        assert!(!t.may_call("gdpr/erase"));
        assert!(t.may_call("general/look-into"), "a whole team can be listed");
        assert!(!t.may_call("generally/x"));
        assert_eq!(t.calls_teams(), ["gdpr", "general"]);
        assert_eq!(split("study-guide"), None);
        assert_eq!(split("a/b/c"), None);
    }
}
