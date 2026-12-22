//! what a client can ask about a session's working directory: what changed,
//! what is in it, and where its pull request stands.
//!
//! the client never touches the filesystem or runs git itself. every path
//! here is relative to the session's working directory, and the daemon
//! refuses anything that would leave it.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeStatus {
    Added,
    Modified,
    Deleted,
    /// new and not yet known to git.
    Untracked,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    pub path: String,
    pub status: ChangeStatus,
    pub added: u32,
    pub removed: u32,
    #[serde(default)]
    pub binary: bool,
}

/// everything that differs from where this work started.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitSummary {
    /// false when the working directory is not in a git repository.
    pub is_repo: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// what the changes are measured against (for example `origin/main`).
    /// `None` means the last commit: only uncommitted work is listed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// commits on this branch that the base does not have.
    #[serde(default)]
    pub ahead: u32,
    #[serde(default)]
    pub files: Vec<FileChange>,
    #[serde(default)]
    pub added: u32,
    #[serde(default)]
    pub removed: u32,
}

/// one file, before and after.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiff {
    pub path: String,
    /// the file as it was at the base. `None` if it did not exist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old: Option<String>,
    /// the file as it is now. `None` if it has been deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new: Option<String>,
    /// the same change as a unified diff.
    #[serde(default)]
    pub unified: String,
    #[serde(default)]
    pub binary: bool,
    /// the file was too large to send whole.
    #[serde(default)]
    pub truncated: bool,
}

/// one commit in the history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    pub sha: String,
    /// its parents' shas: none for the first commit, two or more for a merge.
    #[serde(default)]
    pub parents: Vec<String>,
    /// branches and tags pointing at it, as git decorates them (`HEAD -> main`, `origin/main`, `tag: v1`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<String>,
    pub author: String,
    /// when it was made, in ms since the epoch.
    pub time_ms: u64,
    pub subject: String,
}

/// a page of history, newest first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitLog {
    pub commits: Vec<Commit>,
    /// there are older commits past this page.
    #[serde(default)]
    pub more: bool,
}

/// what is staged for the next commit, and what isn't yet.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkTree {
    pub is_repo: bool,
    #[serde(default)]
    pub staged: Vec<FileChange>,
    /// changed since staged, and files git doesn't know yet.
    #[serde(default)]
    pub unstaged: Vec<FileChange>,
    /// something tessel did here that `GitUndo` would take back, said plainly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
    #[serde(default)]
    pub size: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileContent {
    pub path: String,
    /// `None` for a binary file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default)]
    pub binary: bool,
    #[serde(default)]
    pub truncated: bool,
    pub size: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckState {
    Pending,
    Passing,
    Failing,
    Skipped,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub name: String,
    pub state: CheckState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrSummary {
    pub number: u64,
    pub title: String,
    pub url: String,
    /// open, closed or merged, as the host reports it.
    pub state: String,
    #[serde(default)]
    pub draft: bool,
    pub base: String,
    pub head: String,
    #[serde(default)]
    pub checks: Vec<Check>,
}

/// where the pull request for this branch stands, or why there is nothing to show.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrStatus {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<PrSummary>,
    /// why `pr` is empty, in words for a person: no pull request yet, or the
    /// github cli is not installed, or it is not signed in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// a step towards getting a workspace's work into the main branch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum ShipStep {
    /// push the branch to `origin`.
    Push,
    /// push, then open a pull request into the main branch.
    PullRequest {
        title: String,
        #[serde(default)]
        body: String,
        #[serde(default)]
        draft: bool,
    },
    /// merge the open pull request: squashed into one commit, or rebased.
    MergePullRequest { squash: bool },
    /// replay the branch on the main branch as it is on `origin` now. on a
    /// conflict nothing is changed, and the answer names the files.
    Update,
    /// no pull request: put the branch on the main branch here (rebased, and
    /// squashed into one commit with `message` if `squash`), moving the main
    /// checkout forward to it; `push` sends the main branch to `origin` too.
    MergeIntoMain {
        squash: bool,
        #[serde(default)]
        message: String,
        #[serde(default)]
        push: bool,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchInfo {
    pub name: String,
    #[serde(default)]
    pub local: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub default: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_out: Option<String>,
    #[serde(default)]
    pub updated_ms: u64,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub subject: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullInfo {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub branch: String,
    #[serde(default)]
    pub base: String,
    #[serde(default)]
    pub author: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub draft: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub edits_off: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_out: Option<String>,
    #[serde(default)]
    pub updated_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Starts {
    pub repo: String,
    #[serde(default)]
    pub branches: Vec<BranchInfo>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
    #[serde(default)]
    pub prs: Vec<PullInfo>,
    #[serde(default)]
    pub issues: Vec<crate::task::IssueInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedCheck {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub log: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrComment {
    pub id: String,
    pub author: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrStanding {
    #[default]
    Open,
    Running,
    Passed,
    Failed,
    Conflicts,
    Merged,
    Closed,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrWatch {
    pub url: String,
    pub number: u64,
    #[serde(default)]
    pub standing: PrStanding,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub merge: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrFeedback {
    pub number: u64,
    #[serde(default)]
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub base: String,
    #[serde(default)]
    pub head: String,
    #[serde(default)]
    pub conflicts: bool,
    #[serde(default)]
    pub checks: Vec<FailedCheck>,
    #[serde(default)]
    pub running: u32,
    #[serde(default)]
    pub comments: Vec<PrComment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

pub const CONFLICT: &str = "conflict";

impl PrFeedback {
    pub fn ids(&self) -> Vec<String> {
        let conflict = self.conflicts.then(|| CONFLICT.to_owned());
        self.comments.iter().map(|c| c.id.clone()).chain(conflict).chain(self.checks.iter().map(|c| c.id.clone())).collect()
    }

    pub fn only(&self, keep: impl Fn(&str) -> bool) -> PrFeedback {
        let mut out = self.clone();
        out.comments.retain(|c| keep(&c.id));
        out.checks.retain(|c| keep(&c.id));
        out.conflicts &= keep(CONFLICT);
        out
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundFile {
    pub path: String,
    #[serde(default)]
    pub lines: Vec<FoundLine>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundLine {
    pub line: u32,
    pub text: String,
}
