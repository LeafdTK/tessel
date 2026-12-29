use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const KEPT: usize = 40;

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
struct Known {
    at_ms: u64,
    #[serde(default)]
    commands: BTreeMap<String, u64>,
}

#[derive(Clone, Debug)]
pub struct Passed {
    file: PathBuf,
    pub tree: String,
    commands: BTreeMap<String, u64>,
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
    let commands = read(&file).remove(&tree).unwrap_or_default().commands;
    Some(Passed { file, tree, commands })
}

impl Passed {
    pub fn took(&self, command: &str) -> Option<u64> {
        self.commands.get(command).copied().filter(|_| !crate::surely::installs(command))
    }

    pub fn due(&self, commands: &[String]) -> Vec<String> {
        let left: Vec<String> = commands.iter().filter(|c| self.took(c).is_none()).cloned().collect();
        if left.iter().all(|c| crate::surely::installs(c)) && left.len() < commands.len() { Vec::new() } else { left }
    }

    pub fn remember(&mut self, command: &str, ms: u64) {
        self.commands.insert(command.to_owned(), ms);
        let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
        let mut all = read(&self.file);
        let known = all.entry(self.tree.clone()).or_default();
        known.at_ms = crate::hub::now_ms();
        known.commands.insert(command.to_owned(), ms);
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
        let mut p = here(ws).await.unwrap();
        assert_eq!(p.due(&all), all);
        p.remember("lint", 5);
        assert_eq!(p.due(&all), ["pnpm install", "e2e"], "what's left still needs its packages");
        p.remember("e2e", 9);
        p.remember("pnpm install", 1);
        assert_eq!(p.due(&all), Vec::<String>::new());
        assert_eq!(p.due(&all[..1]), all[..1], "an install alone is never skipped");
        commit("two");
        assert_eq!(here(ws).await.unwrap().due(&all), all, "other code has passed nothing");
        commit("one");
        assert_eq!(here(ws).await.unwrap().took("e2e"), Some(9), "the same code again, whatever its commit is called");
        std::fs::write(ws.join("b"), "loose").unwrap();
        assert!(here(ws).await.is_none(), "what isn't committed was never checked");
    }
}
