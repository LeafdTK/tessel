use serde::{Deserialize, Serialize};

use crate::{Millis, SessionId};

pub type TokenUse = crate::TurnUsage;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    #[default]
    Draft,
    Ready,
    Running,
    Proving,
    Review,
    Landing,
    Landed,
    Dropped,
    Planned,
    Checking,
    #[serde(other)]
    Unknown,
}

impl TaskState {
    pub fn active(self) -> bool {
        matches!(self, TaskState::Running | TaskState::Proving | TaskState::Landing)
    }

    pub fn finished(self) -> bool {
        matches!(self, TaskState::Landed | TaskState::Dropped)
    }

    pub fn word(self) -> &'static str {
        match self {
            TaskState::Draft => "draft",
            TaskState::Ready => "ready",
            TaskState::Running => "running",
            TaskState::Proving => "proving",
            TaskState::Review => "review",
            TaskState::Landing => "landing",
            TaskState::Landed => "landed",
            TaskState::Dropped => "dropped",
            TaskState::Planned => "planned",
            TaskState::Checking => "checking",
            TaskState::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    Low,
    Medium,
    High,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaskNote {
    pub at_ms: Millis,
    pub by: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snoozed {
    pub until_ms: Millis,
    #[serde(default)]
    pub on: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stands {
    pub at: String,
    pub task: String,
    pub title: String,
    #[serde(default)]
    pub free: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub spec: String,
    pub repo: String,
    #[serde(default)]
    pub state: TaskState,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deps: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<TaskNote>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plan: bool,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub troubles: Vec<String>,
    #[serde(default)]
    pub proof_cost_usd: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk: Option<Risk>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landed: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub land: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub onto: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tweaks: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starts: Option<Start>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<FileStat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cleared: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shots: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<TaskFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<TaskOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub building: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filed_by: Option<crate::SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<FailureClass>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<TokenUse>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub week_share: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<Also>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Outcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snoozed: Option<Snoozed>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub early: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live: Option<Live>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stands: Option<Stands>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accept: Vec<Accept>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub walk: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tried: Vec<crate::proof::Tried>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub found: Vec<crate::proof::Finding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_ms: Option<Millis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<String>,
    pub created_ms: Millis,
    pub updated_ms: Millis,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Accept {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub steps: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub expect: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    pub kind: String,
    pub why: String,
    #[serde(default)]
    pub confirmed: bool,
}

pub const OUTCOMES: [(&str, &str); 5] = [("cant_reproduce", "CAN'T REPRODUCE"), ("already_done", "ALREADY DONE"), ("blocked", "MANUALLY BLOCKED"), ("partial", "PARTIAL"), ("no_root_cause", "NO ROOT CAUSE")];

pub fn outcome_word(kind: &str) -> &'static str {
    OUTCOMES.iter().find(|(k, _)| *k == kind).map_or("OUTCOME", |(_, w)| *w)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Also {
    pub repo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ws: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureClass {
    ProviderTransient,
    Infra,
    EnvBlocked,
    NoDiff,
    VerifyFailed,
    JudgeVeto,
    Timeout,
    Cancelled,
    LandConflict,
    #[serde(other)]
    Unknown,
}

impl FailureClass {
    pub fn retryable(self) -> bool {
        matches!(self, FailureClass::ProviderTransient | FailureClass::Infra)
    }

    pub fn word(self) -> &'static str {
        match self {
            FailureClass::ProviderTransient => "provider_transient",
            FailureClass::Infra => "infra",
            FailureClass::EnvBlocked => "env_blocked",
            FailureClass::NoDiff => "no_diff",
            FailureClass::VerifyFailed => "verify_failed",
            FailureClass::JudgeVeto => "judge_veto",
            FailureClass::Timeout => "timeout",
            FailureClass::Cancelled => "cancelled",
            FailureClass::LandConflict => "land_conflict",
            FailureClass::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskEventKind {
    Created,
    Filed,
    Edited,
    Ready,
    Draft,
    Plan,
    Unblocked,
    Dispatched,
    Started,
    TurnEnded,
    Proof,
    SentBack,
    Reviewing,
    Review,
    Approved,
    Asked,
    Options,
    Chose,
    Changed,
    Split,
    Landing,
    Landed,
    OpenedPr,
    Ci,
    Merging,
    Merged,
    Held,
    Escalated,
    SetAside,
    Dropped,
    Cleared,
    Restored,
    Retried,
    Paused,
    Resumed,
    Watchdog,
    Recovered,
    Illegal,
    #[serde(other)]
    Unknown,
}

impl TaskEventKind {
    pub fn word(self) -> &'static str {
        match self {
            TaskEventKind::Created => "created",
            TaskEventKind::Filed => "filed",
            TaskEventKind::Edited => "edited",
            TaskEventKind::Ready => "ready",
            TaskEventKind::Draft => "draft",
            TaskEventKind::Plan => "plan",
            TaskEventKind::Unblocked => "unblocked",
            TaskEventKind::Dispatched => "dispatched",
            TaskEventKind::Started => "started",
            TaskEventKind::TurnEnded => "turn_ended",
            TaskEventKind::Proof => "proof",
            TaskEventKind::SentBack => "sent_back",
            TaskEventKind::Reviewing => "reviewing",
            TaskEventKind::Review => "review",
            TaskEventKind::Approved => "approved",
            TaskEventKind::Asked => "asked",
            TaskEventKind::Options => "options",
            TaskEventKind::Chose => "chose",
            TaskEventKind::Changed => "changed",
            TaskEventKind::Split => "split",
            TaskEventKind::Landing => "landing",
            TaskEventKind::Landed => "landed",
            TaskEventKind::OpenedPr => "opened_pr",
            TaskEventKind::Ci => "ci",
            TaskEventKind::Merging => "merging",
            TaskEventKind::Merged => "merged",
            TaskEventKind::Held => "held",
            TaskEventKind::Escalated => "escalated",
            TaskEventKind::SetAside => "set_aside",
            TaskEventKind::Dropped => "dropped",
            TaskEventKind::Cleared => "cleared",
            TaskEventKind::Restored => "restored",
            TaskEventKind::Retried => "retried",
            TaskEventKind::Paused => "paused",
            TaskEventKind::Resumed => "resumed",
            TaskEventKind::Watchdog => "watchdog",
            TaskEventKind::Recovered => "recovered",
            TaskEventKind::Illegal => "illegal",
            TaskEventKind::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaskEvent {
    pub id: i64,
    pub task_id: String,
    pub seq: i64,
    pub at_ms: Millis,
    pub kind: TaskEventKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<TaskState>,
    pub to: TaskState,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<FailureClass>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "act", rename_all = "snake_case")]
pub enum TaskAct {
    Ready,
    Draft,
    Land,
    Change { text: String },
    Plan,
    Drop {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        why: String,
    },
    Clear,
    Restore,
    Choose { index: usize },
    Decide,
    Pr { url: String },
    Outcome { kind: String, why: String },
    Mark { kind: String, why: String },
    Snooze { until_ms: Option<Millis> },
    Due { due_ms: Option<Millis> },
    Lands { land: String },
    Walk,
    Stand { on: Stands },
    #[serde(other)]
    Unknown,
}

pub const FINISH_PR: &str = "Finish what's still open in this pull request";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Live {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub says: String,
    #[serde(default)]
    pub at_ms: Millis,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<LiveCheck>,
}

impl Live {
    pub fn done(&self) -> usize {
        self.checks.iter().filter(|c| matches!(c.state, CheckState::Passed | CheckState::Failed)).count()
    }

    pub fn running(&self) -> Option<&LiveCheck> {
        self.checks.iter().find(|c| c.state == CheckState::Running)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckState {
    Passed,
    Failed,
    Running,
    #[default]
    #[serde(other)]
    Next,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LiveCheck {
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    #[serde(default)]
    pub state: CheckState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<Millis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub took_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Words {
    pub at_ms: Millis,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskLook {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub input: serde_json::Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<Millis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<LookStep>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub said: Vec<Words>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<FileStat>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LookStep {
    pub tool: String,
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub input: serde_json::Value,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub running: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub failed: bool,
    pub at_ms: Millis,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Lesson {
    pub at_ms: Millis,
    pub task: String,
    pub title: String,
    #[serde(default)]
    pub dropped: bool,
    pub why: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Learned {
    pub id: String,
    pub at_ms: Millis,
    pub goal: String,
    pub repo: String,
    pub when: String,
    pub lesson: String,
    pub steps: Vec<String>,
    pub words: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub here: bool,
    #[serde(default)]
    pub seen: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub what: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shots: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IssueInfo {
    pub number: u64,
    pub title: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlackChannel {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub private: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FileStat {
    pub path: String,
    pub added: u32,
    pub removed: u32,
}

pub fn land_word(land: &str) -> String {
    match land {
        "main" | "" => "Push to main".into(),
        "pr" => "Open a pull request".into(),
        "open" => "Leave a PR open".into(),
        "merge" => "Merge once it passes".into(),
        "keep" => "Keep it on a branch".into(),
        other => match other.strip_prefix("branch:") {
            Some(b) => format!("Add to {b}"),
            None => other.to_owned(),
        },
    }
}

pub fn land_asked(land: &str) -> Result<Option<String>, String> {
    match land.trim() {
        "" | "default" => Ok(None),
        l @ ("main" | "pr" | "open" | "merge" | "keep") => Ok(Some(l.to_owned())),
        l => match l.strip_prefix("branch:").map(str::trim) {
            Some(b) if branch_name(b) => Ok(Some(format!("branch:{b}"))),
            Some(b) => Err(format!("{b:?} can't be a branch's name")),
            None => Err(format!("{l} isn't main, pr, open, merge, branch:<name> or keep")),
        },
    }
}

fn branch_name(b: &str) -> bool {
    let plain = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '+' | '#');
    !b.is_empty() && b.len() <= 200 && b.chars().all(plain) && !b.starts_with(['-', '/', '.']) && !b.ends_with(['/', '.']) && !b.contains("..") && !b.contains("//") && !b.contains("/.") && !b.ends_with(".lock")
}

pub fn parts(spec: &str) -> Vec<String> {
    let mut lines = spec.lines().map(str::trim);
    let Some(rest) = lines.by_ref().find_map(|l| {
        let (head, rest) = l.trim_start_matches(['-', '*', '#', ' ']).split_once(':')?;
        head.trim_matches(['*', ' ']).eq_ignore_ascii_case("parts").then(|| rest.trim_matches(['*', ' ']))
    }) else {
        return Vec::new();
    };
    if rest.is_empty() {
        let item = |l: &str| l.strip_prefix(['-', '*', '•']).or_else(|| l.split_once(['.', ')']).filter(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).map(|(_, r)| r)).map(|r| r.trim().to_owned());
        return lines.skip_while(|l| l.is_empty()).map_while(item).collect();
    }
    let (mut out, mut one, mut deep, mut quoted) = (Vec::new(), String::new(), 0usize, false);
    for c in rest.chars() {
        match c {
            '`' => quoted = !quoted,
            '(' if !quoted => deep += 1,
            ')' if !quoted => deep = deep.saturating_sub(1),
            ',' | ';' if !quoted && deep == 0 => {
                out.push(std::mem::take(&mut one));
                continue;
            }
            _ => {}
        }
        one.push(c);
    }
    out.push(one);
    out.into_iter().map(|p| p.trim().trim_end_matches('.').trim_start_matches("and ").to_owned()).filter(|p| !p.is_empty()).collect()
}

pub fn owns(spec: &str) -> Vec<String> {
    spec.lines()
        .filter_map(|l| {
            let l = l.trim().trim_start_matches(['-', '*', ' ']);
            let (head, rest) = l.split_once(':')?;
            head.trim().eq_ignore_ascii_case("owns").then_some(rest)
        })
        .flat_map(|rest| {
            let mut out: Vec<String> = Vec::new();
            for (part, said) in parted(rest) {
                let paths = named(&part);
                if said == Said::Owned {
                    out.extend(paths);
                    continue;
                }
                let folder = out.iter().rfind(|p| !p.starts_with('!') && (p.ends_with('/') || p.contains('*'))).map(|p| reach(p).0.to_owned()).filter(|f| !f.is_empty());
                for (i, p) in paths.into_iter().enumerate() {
                    out.push(match &folder {
                        Some(f) if overlaps(f, &p) => format!("!{p}"),
                        Some(_) if said == Said::LeftOut && i > 0 && p.contains('/') => p,
                        Some(f) => format!("!{f}/{}", p.trim_start_matches("./")),
                        None => format!("!{p}"),
                    });
                }
            }
            out
        })
        .collect()
}

fn named(part: &str) -> Vec<String> {
    listed(part)
        .into_iter()
        .map(|p| p.trim().trim_matches(['"', '\'', '.', ' ']).to_owned())
        .filter(|p| !p.is_empty() && !p.contains(' ') && (p.contains('/') || p.contains('.')))
        .flat_map(|p| each_of(&p))
        .collect()
}

const LEFT_OUT: [&str; 7] = ["except", "excluding", "but not", "without", "apart from", "other than", "not"];

#[derive(Clone, Copy, PartialEq)]
enum Said {
    Owned,
    Aside,
    LeftOut,
}

fn parted(rest: &str) -> Vec<(String, Said)> {
    let (mut out, mut one, mut aside, mut quoted) = (Vec::new(), String::new(), 0usize, false);
    for c in rest.chars() {
        match c {
            '`' => quoted = !quoted,
            '(' if !quoted => {
                if aside == 0 {
                    out.push((std::mem::take(&mut one), false));
                }
                aside += 1;
                continue;
            }
            ')' if !quoted && aside > 0 => {
                aside -= 1;
                if aside == 0 {
                    out.push((std::mem::take(&mut one), true));
                }
                continue;
            }
            _ => {}
        }
        one.push(c);
    }
    out.push((one, aside > 0));
    out.into_iter().flat_map(|(part, aside)| if aside { said_aside(&part) } else { said_plainly(&part) }).collect()
}

fn starts_with_word(text: &str, word: &str) -> bool {
    text.get(..word.len()).is_some_and(|s| s.eq_ignore_ascii_case(word)) && !text[word.len()..].starts_with(|c: char| c.is_alphanumeric())
}

fn said_aside(part: &str) -> Vec<(String, Said)> {
    LEFT_OUT.iter().filter_map(|w| find_word(part, w)).min().map(|(_, after)| vec![(part[after..].to_owned(), Said::Aside)]).unwrap_or_default()
}

fn said_plainly(part: &str) -> Vec<(String, Said)> {
    let mut out = Vec::new();
    for (i, sentence) in part.split(';').enumerate() {
        let sentence = if i > 0 { format!(";{sentence}") } else { sentence.to_owned() };
        match LEFT_OUT.iter().filter(|w| **w != "not").filter_map(|w| find_word(&sentence, w)).min() {
            Some((at, after)) => out.extend([(sentence[..at].to_owned(), Said::Owned), (sentence[after..].to_owned(), Said::LeftOut)]),
            None => out.push((sentence, Said::Owned)),
        }
    }
    out
}

fn find_word(text: &str, word: &str) -> Option<(usize, usize)> {
    let mut quoted = false;
    let mut before = ' ';
    for (i, c) in text.char_indices() {
        if c == '`' {
            quoted = !quoted;
        } else if !quoted && !before.is_alphanumeric() && !matches!(before, '/' | '.' | '-' | '_') && starts_with_word(&text[i..], word) && !text[i + word.len()..].starts_with(['/', '.', '-', '_']) {
            return Some((i, i + word.len()));
        }
        before = c;
    }
    None
}

const FROM_ITS_PAGE: &str = "The person changes this app from its own page:";

pub const HANDS_ON: &str = "The person changes this app from its own page: they open it in their browser, pick things on it, and say what to change or set it by hand. Each message from there is one change: make exactly that, commit it, and stop. Small ones need no tests and no screenshots.";

pub fn hands_on(spec: &str) -> bool {
    spec.starts_with(FROM_ITS_PAGE)
}

const TO_SEE: &str = "They want to see: ";

pub fn other_apps(apps: &[String]) -> String {
    if apps.is_empty() { String::new() } else { format!("\nThis repository also opens: {}. When one of those is what they mean, ask for the link again with its name as text, before you give them this one.", apps.join(", ")) }
}

pub fn to_see(see: &str) -> String {
    let see = see.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(400).collect::<String>();
    if see.is_empty() { see } else { format!("\n\n{TO_SEE}{see}") }
}

pub fn wants_to_see(spec: &str) -> Option<&str> {
    hands_on(spec).then(|| spec.split("\n\n").skip(1).take(2).find_map(|p| p.strip_prefix(TO_SEE)))?
}

const STARTS_WITH: &str = "Start it with: ";
const LOOK_AT: &str = "Look at: ";
const LONGEST_START: usize = 600;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Start {
    pub run: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub at: String,
}

impl Start {
    pub fn new(run: &str, at: &str) -> Option<Start> {
        let run = run.trim().trim_matches('`').trim();
        if run.is_empty() || run.contains(['\n', '\r', '\0']) || run.len() > LONGEST_START {
            return None;
        }
        let at = at.trim().trim_matches('`');
        let page = at.starts_with('/') && !at.starts_with("//") && at.len() <= 200 && !at.contains(|c: char| c.is_whitespace() || c.is_control() || matches!(c, '\\' | '#' | '"' | '<' | '>'));
        Some(Start { run: run.into(), at: if page && at != "/" { at.into() } else { String::new() } })
    }

    pub fn read(file: &str) -> Option<Start> {
        let mut lines = file.lines().map(str::trim).filter(|l| !l.is_empty());
        Start::new(lines.next()?, lines.next().unwrap_or_default())
    }

    pub fn told(&self) -> String {
        let at = if self.at.is_empty() { String::new() } else { format!("\n{LOOK_AT}{}", self.at) };
        format!("{STARTS_WITH}{}{at}", self.run)
    }

    pub fn in_page(spec: &str) -> Option<Start> {
        let part = hands_on(spec).then(|| spec.split("\n\n").nth(1))??;
        let rest = part.strip_prefix(STARTS_WITH)?;
        let (run, at) = rest.split_once(&format!("\n{LOOK_AT}")).unwrap_or((rest, ""));
        Start::new(run, at)
    }
}

pub const BUILDS: &str = "The person wants to download what this repository makes and open it on their own computer. Build it for release and put what they open in the folder $TESSEL_FILES (make it first): one file for each thing, a folder as a .zip or .tar.gz, each named after the app with its version and the system it's for. Nothing else goes in there, and never a file with secrets in it.\nThey use a Mac with Apple silicon unless this says otherwise, and you're on Linux: Go, Zig, plain Rust and Electron build for a Mac from here, and what runs there needs at least an ad hoc signature (rcodesign can add one). A website is its built files in a .zip. What needs Xcode or Apple's own frameworks (AppKit, SwiftUI) can't be built here: then build for Linux if that runs, or nothing. Never use GitHub Actions for it.\nStart what you built once when this computer can run it. Change nothing in the repository and commit nothing. End with two or three plain lines: what each file is, how to open it, and what you couldn't build and why.";

pub fn versions_told(knobs: &str) -> String {
    format!(
        "When they want versions to compare, or sliders and dropdowns to try values with, build all of it into the page at once and describe it in {knobs}, as JSON:\n\
{{\"versions\": [{{\"id\": \"a\", \"name\": \"Compact\"}}], \"controls\": [{{\"id\": \"gap\", \"name\": \"Row gap\", \"kind\": \"slider\", \"min\": 0, \"max\": 40, \"step\": 1, \"unit\": \"px\", \"value\": 12, \"in\": [\"a\"]}}, {{\"id\": \"tone\", \"name\": \"Tone\", \"kind\": \"select\", \"options\": [\"calm\", \"loud\"], \"value\": \"calm\"}}, {{\"id\": \"accent\", \"name\": \"Accent\", \"kind\": \"color\", \"value\": \"#3b6fd8\"}}, {{\"id\": \"dense\", \"name\": \"Dense\", \"kind\": \"toggle\", \"value\": false}}]}}\n\
\"in\" keeps a control to those versions. Their page has a bar that shows these and puts what's chosen on <html>: data-tessel-version=\"a\", data-tessel-tone=\"calm\", and CSS variables like --tessel-gap: 12px. It also sends `tessel:change` on window with detail {{version, values}}, and window.tessel holds the same. Read them with a fallback, like var(--tessel-gap, 12px), so the page is right without the bar. They tell you which to keep."
    )
}

pub fn builds(spec: &str) -> bool {
    spec.starts_with(BUILDS)
}

pub const PAGE_UP: &str = "its app is up";

impl Task {
    pub fn only_open(&self) -> Option<bool> {
        let open = self.state == TaskState::Running && hands_on(&self.spec) && !self.notes.iter().any(|n| n.by == "you");
        open.then(|| self.notes.iter().any(|n| n.text == PAGE_UP))
    }

    pub fn merges(&self) -> bool {
        !self.walk && !builds(&self.spec)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TaskFile {
    pub name: String,
    pub path: String,
    pub size: u64,
    #[serde(default)]
    pub at_ms: u64,
}

pub fn tough(spec: &str) -> bool {
    spec.lines().any(|l| l.trim().trim_start_matches(['-', '*', ' ']).split_once(':').is_some_and(|(head, why)| head.trim_matches(['*', ' ']).eq_ignore_ascii_case("tough") && !why.trim_matches(['*', ' ']).is_empty()))
}

fn listed(rest: &str) -> Vec<String> {
    let (mut out, mut one, mut deep) = (Vec::new(), String::new(), 0usize);
    for c in rest.chars() {
        match c {
            '`' | ';' => {
                out.push(std::mem::take(&mut one));
                deep = 0;
                continue;
            }
            ',' if deep == 0 => {
                out.push(std::mem::take(&mut one));
                continue;
            }
            '{' => deep += 1,
            '}' => deep = deep.saturating_sub(1),
            _ => {}
        }
        one.push(c);
    }
    out.push(one);
    out
}

const MOST_SPELLED: usize = 64;

fn each_of(pattern: &str) -> Vec<String> {
    let mut out = vec![pattern.to_owned()];
    while let Some(i) = out.iter().position(|p| p.find('{').is_some_and(|a| p[a..].contains('}'))) {
        let p = out.remove(i);
        let a = p.find('{').unwrap_or(0);
        let b = a + p[a..].find('}').unwrap_or(0);
        for word in p[a + 1..b].split(',') {
            out.push(format!("{}{}{}", &p[..a], word.trim(), &p[b + 1..]));
        }
        if out.len() > MOST_SPELLED {
            return vec![pattern[..pattern.find('{').unwrap_or(0)].to_owned() + "**"];
        }
    }
    out
}

fn reach(pattern: &str) -> (&str, Option<&str>) {
    let Some(cut) = pattern.find(['*', '?']) else { return (pattern.trim_end_matches('/'), None) };
    let (dir, last) = pattern[..cut].rfind('/').map_or(("", pattern), |i| (&pattern[..i], &pattern[i + 1..]));
    (dir, (!last.contains('/') && !last.contains("**")).then_some(last))
}

fn names(glob: &str, name: &str) -> bool {
    let (start, end) = (glob.find(['*', '?']).unwrap_or(0), glob.rfind(['*', '?']).map_or(0, |i| i + 1));
    name.starts_with(&glob[..start]) && name.ends_with(&glob[end..])
}

pub fn overlaps(a: &str, b: &str) -> bool {
    let under = |x: &str, y: &str| y.is_empty() || x == y || x.strip_prefix(y).is_some_and(|r| r.starts_with('/'));
    let inside = |(dir, glob): (&str, &str), path: &str| {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        under(dir, path) || (folder == dir && names(glob, name))
    };
    match (reach(a), reach(b)) {
        ((a, None), (b, None)) => under(a, b) || under(b, a),
        ((a, Some(g)), (b, None)) | ((b, None), (a, Some(g))) => inside((a, g), b),
        ((a, Some(_)), (b, Some(_))) => a == b,
    }
}

fn within(path: &str, folder: &str) -> bool {
    let ((dir, glob), (outer, all)) = (reach(path), reach(folder));
    let under = outer.is_empty() || dir == outer || dir.strip_prefix(outer).is_some_and(|r| r.starts_with('/'));
    match all {
        None => under,
        Some(g) => glob.is_none() && dir.rsplit_once('/').unwrap_or(("", dir)) == (outer, dir.rsplit('/').next().unwrap_or(dir)) && names(g, dir.rsplit('/').next().unwrap_or(dir)),
    }
}

pub fn clash<'a>(mine: &[String], theirs: &'a [String]) -> Option<&'a str> {
    let left_out = |list: &[String], path: &str| list.iter().filter_map(|p| p.strip_prefix('!')).any(|p| within(path, p));
    let real = |p: &&String| !p.starts_with('!');
    theirs.iter().filter(real).find(|t| mine.iter().filter(real).any(|m| overlaps(m, t) && !left_out(mine, t) && !left_out(theirs, m))).map(String::as_str)
}

pub const LINES_SHARED: u32 = 800;
pub const LINES_IN_ONE: u32 = 100;
pub const FILES_SHARED: usize = 40;
pub const MOST_PARTS: usize = 6;

fn merges_easily(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.ends_with(".md") || name.ends_with(".lock") || matches!(name, "package.json" | "package-lock.json" | "pnpm-lock.yaml" | "go.sum")
}

pub fn in_the_way(mine: &[String], other: &Task) -> Option<String> {
    let hard = |list: &[String]| list.iter().filter(|p| !merges_easily(p)).cloned().collect::<Vec<_>>();
    let mine = &hard(mine)[..];
    if other.changes.is_empty() {
        return clash(mine, &hard(&owns(&other.spec))).map(str::to_owned);
    }
    let shared: Vec<&FileStat> = other.changes.iter().filter(|f| !merges_easily(&f.path) && clash(mine, std::slice::from_ref(&f.path)).is_some()).collect();
    if let Some(named) = shared.iter().find(|f| mine.contains(&f.path) && f.added + f.removed > LINES_IN_ONE) {
        return Some(named.path.clone());
    }
    let lines: u32 = shared.iter().map(|f| f.added + f.removed).sum();
    let worst = shared.iter().max_by_key(|f| f.added + f.removed)?;
    (lines > LINES_SHARED || shared.len() > FILES_SHARED).then(|| worst.path.clone())
}

#[cfg(test)]
mod owns_tests {
    use super::{HANDS_ON, Start, clash, hands_on, overlaps, owns};

    #[test]
    fn a_claim_holds_others_back_until_its_known_what_is_really_touched() {
        let mut other: super::Task = serde_json::from_value(serde_json::json!({"id": "t1", "title": "Round", "repo": "/r", "spec": "Owns: `ui/`", "created_ms": 1, "updated_ms": 1})).unwrap();
        let mine = vec!["ui/motion/".to_owned()];
        assert_eq!(super::in_the_way(&mine, &other).as_deref(), Some("ui/"));
        let file = |p: &str, added: u32| super::FileStat { path: p.into(), added, removed: 0 };
        other.changes = (0..40).map(|i| file(&format!("ui/cards/{i}.css"), 90)).chain((0..8).map(|i| file(&format!("ui/motion/{i}.ts"), 7))).collect();
        assert_eq!(super::in_the_way(&mine, &other), None, "a few small edits are merged, not waited for");
        other.changes.push(file("ui/motion/big.ts", 600));
        assert_eq!(super::in_the_way(&mine, &other), None, "a merge takes minutes, waiting takes the whole task");
        assert_eq!(super::in_the_way(&["ui/motion/big.ts".to_owned()], &other).as_deref(), Some("ui/motion/big.ts"), "two that rewrite one file take turns");
        other.changes.pop();
        other.changes.push(file("ui/motion/big.ts", 900));
        assert_eq!(super::in_the_way(&mine, &other).as_deref(), Some("ui/motion/big.ts"));
        assert_eq!(super::in_the_way(&["ui/cards/3.css".to_owned()], &other), None);
        assert_eq!(super::in_the_way(&[], &other), None);
    }

    #[test]
    fn docs_and_lock_files_everyone_touches_never_hold_a_task_back() {
        let mut other: super::Task = serde_json::from_value(serde_json::json!({"id": "t1", "title": "Charts", "repo": "/r", "spec": "Owns: `ui/data/`, `ui/DESIGN.md`, `package.json`, `pnpm-lock.yaml`", "created_ms": 1, "updated_ms": 1})).unwrap();
        let fonts = owns("Owns: `ui/fonts/`, `ui/DESIGN.md`, `package.json`, `pnpm-lock.yaml`");
        assert_eq!(super::in_the_way(&fonts, &other), None);
        assert_eq!(super::in_the_way(&owns("Owns: `ui/`, `ui/DESIGN.md`"), &other).as_deref(), Some("ui/data/"));
        let file = |p: &str, added: u32| super::FileStat { path: p.into(), added, removed: 0 };
        other.changes = vec![file("pnpm-lock.yaml", 4000), file("ui/DESIGN.md", 600), file("ui/data/a.ts", 20)];
        assert_eq!(super::in_the_way(&owns("Owns: `ui/`, `pnpm-lock.yaml`"), &other), None);
    }

    #[test]
    fn a_spec_says_which_parts_its_task_builds() {
        assert_eq!(super::parts("Do it.\n\nOwns: `src/a/`\nParts: dialogs and sheets, menus (rows, labels), the `a,b` helper; and toasts."), ["dialogs and sheets", "menus (rows, labels)", "the `a,b` helper", "toasts"]);
        assert_eq!(super::parts("**Parts:**\n- the dialog\n- the sheet\n\nOwns: `src/`"), ["the dialog", "the sheet"]);
        assert_eq!(super::parts("Parts:\n1. one\n2) two\nDone."), ["one", "two"]);
        assert!(super::parts("Build all parts of it.\nOwns: `src/`").is_empty());
    }

    #[test]
    fn a_spec_says_which_files_its_task_changes() {
        let spec = "Build the inspector.\n\nOwns: `crates/app/src/inspector/`, `crates/app/src/yaml.rs`\nDone when it shows YAML.";
        assert_eq!(owns(spec), ["crates/app/src/inspector/", "crates/app/src/yaml.rs"]);
        assert_eq!(owns("- owns: src/a.rs, docs/b.md."), ["src/a.rs", "docs/b.md"]);
        assert!(owns("Nothing about files here: just words").is_empty());
        assert_eq!(owns("Owns: `src/routes/[org=org]/{jobs,databases}/`, `src/{a,b}.ts`"), ["src/routes/[org=org]/jobs/", "src/routes/[org=org]/databases/", "src/a.ts", "src/b.ts"]);
    }

    #[test]
    fn screens_in_folders_of_their_own_are_built_at_the_same_time() {
        let shell = owns("Owns: `src/routes/[org=org]/+page.svelte`, `src/lib/components/patterns/`, `src/lib/components/*.svelte`");
        let jobs = owns("Owns: `src/routes/[org=org]/{databases,jobs}/`, `src/lib/components/{database,jobs}/`");
        let deployments = owns("Owns: `src/routes/[org=org]/{deployments,stacks}/`, `src/lib/components/deployment/`");
        for (a, b) in [(&shell, &jobs), (&shell, &deployments), (&jobs, &deployments)] {
            assert_eq!(clash(a, b), None);
            assert_eq!(clash(b, a), None);
        }
        assert!(overlaps("src/lib/components/*.svelte", "src/lib/components/Toast.svelte"));
        assert!(overlaps("src/lib/components/Toast.svelte", "src/lib/components/*.svelte"));
        assert!(!overlaps("src/lib/components/*.svelte", "src/lib/components/index.ts"));
        assert!(overlaps("src/lib/components/*.svelte", "src/lib/"), "a folder holds what's in the folders under it");
        assert!(overlaps("src/*/a.ts", "src/x/a.ts") && overlaps("src/a*.ts", "src/*.ts"));
        assert!(overlaps("**", "src/a.ts") && overlaps("*.md", "README.md") && !overlaps("*.md", "docs/a.md"));
    }

    #[test]
    fn what_a_step_leaves_out_belongs_to_whoever_names_it() {
        let tokens = owns("Owns: `packages/ui/src/tokens/` (except `springs.ts`, `springs.css`, `materials.css`, `index.css`), `packages/ui/docs/tokens.md`");
        assert_eq!(tokens, ["packages/ui/src/tokens/", "!packages/ui/src/tokens/springs.ts", "!packages/ui/src/tokens/springs.css", "!packages/ui/src/tokens/materials.css", "!packages/ui/src/tokens/index.css", "packages/ui/docs/tokens.md"]);
        let springs = owns("Owns: `packages/ui/src/motion/`, `packages/ui/src/tokens/springs.ts`, `packages/ui/src/tokens/springs.css`");
        let materials = owns("Owns: `packages/ui/src/tokens/materials.css`, `packages/ui/docs/materials.md`");
        let colours = owns("Owns: `packages/ui/src/tokens/color.css`");
        for (a, b) in [(&tokens, &springs), (&tokens, &materials), (&springs, &materials)] {
            assert_eq!((clash(a, b), clash(b, a)), (None, None));
        }
        assert_eq!(clash(&tokens, &colours), Some("packages/ui/src/tokens/color.css"), "the rest of the folder is still theirs");
        assert_eq!(clash(&colours, &tokens), Some("packages/ui/src/tokens/"));
        let whole = owns("Owns: `packages/ui/src/tokens/`");
        assert_eq!((clash(&tokens, &whole), clash(&whole, &tokens)), (Some("packages/ui/src/tokens/"), Some("packages/ui/src/tokens/")));
    }

    #[test]
    fn leaving_out_is_said_in_many_ways_and_an_aside_owns_nothing() {
        assert_eq!(owns("Owns: `apps/frontend/tests/look/` (the switch only, not `baseline/`), `scripts/look/`"), ["apps/frontend/tests/look/", "!apps/frontend/tests/look/baseline/", "scripts/look/"]);
        assert_eq!(owns("Owns: `src/lib/` but not `src/lib/api/`; `docs/a.md`"), ["src/lib/", "!src/lib/api/", "docs/a.md"]);
        assert_eq!(owns("Owns: src/ excluding src/gen/, src/x.ts"), ["src/", "!src/gen/", "!src/x.ts"]);
        assert_eq!(owns("Owns: `src/` except `gen.ts`, `more.ts`, `docs/a.md`"), ["src/", "!src/gen.ts", "!src/more.ts", "docs/a.md"]);
        assert_eq!(owns("Owns: `src/a.ts` (new, see `docs/plan.md`), `src/b.ts`"), ["src/a.ts", "src/b.ts"]);
        assert_eq!(owns("Owns: `src/routes/(app)/jobs/`, `src/not/without.ts`, src/not/x.ts"), ["src/routes/(app)/jobs/", "src/not/without.ts", "src/not/x.ts"]);
        assert_eq!(owns("Owns: `src/*.css` except `base.css`"), ["src/*.css", "!src/base.css"]);
        let (a, b) = (owns("Owns: `src/lib/` (except `api/`)"), owns("Owns: `src/lib/api/`"));
        assert_eq!((clash(&a, &b), clash(&b, &a)), (None, None));
        assert_eq!(clash(&a, &owns("Owns: `src/lib/api/v1/x.ts`")), None);
    }

    #[test]
    fn two_tasks_clash_when_one_writes_inside_what_the_other_does() {
        assert!(overlaps("crates/app/src/inspector/", "crates/app/src/inspector/view.rs"));
        assert!(overlaps("crates/core/**", "crates/core/src/lib.rs"));
        assert!(!overlaps("crates/app/src/table.rs", "crates/app/src/table_view.rs"), "a shared prefix isn't a shared file");
        assert!(!overlaps("crates/app/", "crates/core/"));
        assert_eq!(clash(&["src/a.rs".into()], &["src/b.rs".into(), "src/".into()]), Some("src/"));
        assert_eq!(clash(&[], &["src/".into()]), None, "a task that names nothing holds nothing");
    }

    #[test]
    fn how_an_app_starts_goes_with_its_page_and_nothing_else_counts_as_it() {
        let start = Start::read("pnpm i && pnpm --filter ui-docs dev --port $TESSEL_PORT\n/components\n").unwrap();
        let spec = format!("{HANDS_ON}\n\n{}\n\nWhat's on it is “Library”.", start.told());
        assert_eq!(Start::in_page(&spec), Some(start));
        assert_eq!(Start::in_page(&format!("{HANDS_ON}\n\nWhat's on it is “Library”. Start it with: rm")), None);
        assert_eq!(Start::in_page("Start it with: pnpm dev"), None, "only on a page");
        assert_eq!(Start::read("pnpm dev\n//evil.example").unwrap().at, "");
        assert_eq!(Start::read("\n \n"), None);
        let asked = format!("{HANDS_ON}\n\nStart it with: x{}\n\nWhat's on it", super::to_see("the  library's\ndocs"));
        assert_eq!(super::wants_to_see(&asked), Some("the library's docs"));
        assert!(hands_on("The person changes this app from its own page: they open it in their browser. Get it running now."), "pages opened before still count");
    }
}
