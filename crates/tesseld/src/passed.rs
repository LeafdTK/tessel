use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use tessel_proto::proof::{FLAKY, NOT_REACHED, Verified};

const KEPT: usize = 40;

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
struct Known {
    at_ms: u64,
    #[serde(default)]
    commands: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    flaky: BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
pub struct Passed {
    file: PathBuf,
    pub tree: String,
    commands: BTreeMap<String, u64>,
    flaky: BTreeMap<String, String>,
}

static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn read(file: &Path) -> BTreeMap<String, Known> {
    std::fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub async fn tree(ws: &Path) -> Option<String> {
    if !crate::ship::git(ws, &["status", "--porcelain"]).await.ok()?.is_empty() {
        return None;
    }
    crate::ship::git(ws, &["rev-parse", "HEAD^{tree}"]).await.ok().filter(|t| !t.is_empty())
}

pub async fn here(ws: &Path) -> Option<Passed> {
    let tree = tree(ws).await?;
    let file = PathBuf::from(crate::ship::git(ws, &["rev-parse", "--path-format=absolute", "--git-common-dir"]).await.ok()?).join("tessel-passed.json");
    let known = read(&file).remove(&tree).unwrap_or_default();
    Some(Passed { file, tree, commands: known.commands, flaky: known.flaky })
}

pub struct Before {
    pub tree: String,
    commands: BTreeMap<String, u64>,
    flaky: BTreeMap<String, String>,
}

impl Before {
    pub fn passed(&self, command: &str) -> bool {
        self.commands.contains_key(command)
    }

    pub fn unneeded(&self, command: &str) -> Option<&str> {
        self.flaky.get(command)?.strip_prefix(NOT_REACHED)
    }
}

impl Passed {
    pub fn before(&self) -> Vec<Before> {
        let mut all: Vec<(String, Known)> = read(&self.file).into_iter().filter(|(t, _)| *t != self.tree).collect();
        all.sort_by_key(|(_, k)| std::cmp::Reverse(k.at_ms));
        all.into_iter().map(|(tree, k)| Before { tree, commands: k.commands, flaky: k.flaky }).collect()
    }

    pub fn took(&self, command: &str) -> Option<u64> {
        self.commands.get(command).copied().filter(|_| !crate::surely::installs(command))
    }

    pub fn due(&self, commands: &[String]) -> Vec<String> {
        let left: Vec<String> = commands.iter().filter(|c| self.took(c).is_none()).cloned().collect();
        if left.iter().all(|c| crate::surely::installs(c)) && left.len() < commands.len() { Vec::new() } else { left }
    }

    pub fn already(&self, command: &str) -> Verified {
        Verified { command: command.to_owned(), ok: true, output: self.flaky.get(command).cloned().unwrap_or_default(), ms: self.took(command).unwrap_or(0), rule: None }
    }

    pub fn remember(&mut self, v: &Verified) {
        let (command, ms) = (v.command.as_str(), v.ms);
        let flaky = [FLAKY, NOT_REACHED].iter().any(|s| v.output.starts_with(s)).then(|| v.output.clone());
        self.commands.insert(command.to_owned(), ms);
        self.flaky.extend(flaky.clone().map(|f| (command.to_owned(), f)));
        let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
        let mut all = read(&self.file);
        let known = all.entry(self.tree.clone()).or_default();
        known.at_ms = crate::hub::now_ms();
        known.commands.insert(command.to_owned(), ms);
        known.flaky.extend(flaky.map(|f| (command.to_owned(), f)));
        while all.len() > KEPT {
            let Some(oldest) = all.iter().min_by_key(|(_, k)| k.at_ms).map(|(t, _)| t.clone()) else { break };
            all.remove(&oldest);
        }
        let next = self.file.with_extension("next");
        if let Ok(b) = serde_json::to_vec(&all)
            && std::fs::write(&next, b).is_ok()
        {
            let _ = std::fs::rename(&next, &self.file);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn what_passed_on_this_exact_code_is_known_and_nothing_else_is() {
        let d = tempfile::tempdir().unwrap();
        let ws = d.path();
        let git = |args: &[&str]| crate::board::git(ws, args).unwrap_or_else(|| panic!("{args:?}"));
        for a in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["config", "commit.gpgsign", "false"]] {
            git(a);
        }
        let commit = |text: &str| {
            std::fs::write(ws.join("a"), text).unwrap();
            git(&["add", "-A"]);
            git(&["commit", "-qm", "feat: x"]);
        };
        commit("one");
        let all: Vec<String> = ["pnpm install", "lint", "e2e"].map(str::to_owned).to_vec();
        let ran = |command: &str, ms: u64, output: &str| Verified { command: command.into(), ok: true, output: output.into(), ms, rule: None };
        let mut p = here(ws).await.unwrap();
        assert_eq!(p.due(&all), all);
        p.remember(&ran("lint", 5, "all good"));
        assert_eq!(p.due(&all), ["pnpm install", "e2e"], "what's left still needs its packages");
        let wobbled = format!("{FLAKY}a.spec.ts › opens: failed once, then passed twice with nothing changed");
        p.remember(&ran("e2e", 9, &wobbled));
        p.remember(&ran("pnpm install", 1, ""));
        assert_eq!(p.due(&all), Vec::<String>::new());
        assert_eq!(p.due(&all[..1]), all[..1], "an install alone is never skipped");
        commit("two");
        assert_eq!(here(ws).await.unwrap().due(&all), all, "other code has passed nothing");
        commit("one");
        let p = here(ws).await.unwrap();
        assert_eq!(p.took("e2e"), Some(9), "the same code again, whatever its commit is called");
        assert_eq!((p.already("e2e").output, p.already("lint").output), (wobbled, String::new()), "a test that wobbled is still said");
        std::fs::write(ws.join("b"), "loose").unwrap();
        assert!(here(ws).await.is_none(), "what isn't committed was never checked");
    }
}
