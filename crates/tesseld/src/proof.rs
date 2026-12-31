use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tessel_agent::Backend;
use tessel_proto::proof::{Check, Finding, Knowledge, Proof, Reviewer, Rule, Rulebook, Scenario, Severity, Tried, Verdict, Verified, Within};

use crate::ship::git;

const DIFF_CAP: usize = 160 * 1024;
const LEAN_DIFF_CAP: usize = 64 * 1024;
const OUTPUT_CAP: usize = 6 * 1024;
const PER_RULE: usize = 5;

#[derive(Clone, Debug, Default)]
pub struct Change {
    pub base: String,
    pub head: String,
    pub diff: String,
    pub added: Vec<(String, u32, String)>,
    pub changed: usize,
    pub paths: Vec<String>,
    pub subjects: Vec<String>,
    pub history: Vec<String>,
}

impl Change {
    pub fn absorb(&mut self, other: Change, folder: &str) {
        for line in other.diff.lines() {
            let line = if let Some(rest) = line.strip_prefix("diff --git a/") {
                match rest.split_once(" b/") {
                    Some((a, b)) => format!("diff --git a/{folder}/{a} b/{folder}/{b}"),
                    None => line.to_owned(),
                }
            } else if let Some(rest) = line.strip_prefix("--- a/") {
                format!("--- a/{folder}/{rest}")
            } else if let Some(rest) = line.strip_prefix("+++ b/") {
                format!("+++ b/{folder}/{rest}")
            } else {
                line.to_owned()
            };
            self.diff.push('\n');
            self.diff.push_str(&line);
        }
        self.added.extend(other.added.into_iter().map(|(f, n, t)| (format!("{folder}/{f}"), n, t)));
        self.paths.extend(other.paths.into_iter().map(|p| format!("{folder}/{p}")));
        self.changed += other.changed;
        self.subjects.extend(other.subjects);
    }

    pub fn fingerprint(&self) -> String {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.head.hash(&mut h);
        self.diff.hash(&mut h);
        format!("{:016x}", h.finish())
    }
}

#[derive(Clone, Debug, Default)]
pub struct Ask {
    pub goal: String,
    pub task: Option<String>,
    pub said: Vec<String>,
}

impl Ask {
    fn whole(&self) -> &str {
        self.task.as_deref().unwrap_or(&self.goal)
    }
}

pub async fn base_of(ws: &Path, main: &str) -> Option<String> {
    let mut candidates = Vec::new();
    if let Ok(branch) = git(ws, &["rev-parse", "--abbrev-ref", "HEAD"]).await {
        candidates.push(crate::worktree::base_ref(&branch));
        if let Ok(up) = git(ws, &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{upstream}"]).await
            && up.trim().split_once('/').is_some_and(|(_, b)| b != branch.trim())
        {
            candidates.push(up.trim().to_owned());
        }
    }
    candidates.push(crate::ship::home(ws).await.upstream);
    candidates.push(main.to_owned());
    let mut best: Option<(u64, String)> = None;
    for c in candidates {
        let Ok(mb) = git(ws, &["merge-base", "HEAD", &c]).await else { continue };
        let Ok(n) = git(ws, &["rev-list", "--count", &format!("{mb}..HEAD")]).await else { continue };
        let n: u64 = n.trim().parse().unwrap_or(u64::MAX);
        if best.as_ref().is_none_or(|(b, _)| n < *b) {
            best = Some((n, mb));
        }
    }
    best.map(|(_, mb)| mb)
}

pub async fn change(ws: &Path) -> Result<Change, String> {
    let main = crate::ship::main_branch(ws).await;
    let head = git(ws, &["rev-parse", "HEAD"]).await?;
    let base = base_of(ws, &main).await.unwrap_or_else(|| head.clone());
    let local = format!(":(exclude){}", crate::setup::LOCAL);
    let mut diff = git(ws, &["diff", "--no-color", "--no-ext-diff", "-U3", &base, "--", ".", &local]).await?;
    let mut paths: Vec<String> = git(ws, &["diff", "--name-only", &base, "--", ".", &local]).await?.lines().map(str::to_owned).collect();
    let untracked = git(ws, &["ls-files", "--others", "--exclude-standard"]).await.unwrap_or_default();
    for f in untracked.lines().filter(|f| !f.is_empty() && *f != crate::setup::LOCAL) {
        let Ok(text) = std::fs::read_to_string(ws.join(f)) else { continue };
        if text.len() > 256 * 1024 {
            continue;
        }
        diff.push_str(&format!("\ndiff --git a/{f} b/{f}\nnew file\n--- /dev/null\n+++ b/{f}\n@@ -0,0 +1,{} @@\n", text.lines().count()));
        for l in text.lines() {
            diff.push('+');
            diff.push_str(l);
            diff.push('\n');
        }
        paths.push(f.to_owned());
    }
    let subjects = if base == head { Vec::new() } else { git(ws, &["log", "--format=%s", &format!("{base}..HEAD")]).await.unwrap_or_default().lines().map(str::to_owned).collect() };
    let history = git(ws, &["log", "--format=%s", "-n", "60", &main]).await.unwrap_or_default().lines().map(str::to_owned).collect();
    let added = added_lines(&diff);
    let changed = changed_lines(&diff);
    Ok(Change { base, head, diff, added, changed, paths, subjects, history })
}

pub fn file_stats(diff: &str) -> Vec<tessel_proto::task::FileStat> {
    let mut out: Vec<tessel_proto::task::FileStat> = Vec::new();
    for l in diff.lines() {
        if let Some(f) = l.strip_prefix("+++ ") {
            let path = f.strip_prefix("b/").unwrap_or(f).to_owned();
            if path != "/dev/null" {
                out.push(tessel_proto::task::FileStat { path, added: 0, removed: 0 });
            }
        } else if l.starts_with("--- ") || l.starts_with("diff --git") {
            continue;
        } else if let Some(last) = out.last_mut() {
            if l.starts_with('+') {
                last.added += 1;
            } else if l.starts_with('-') {
                last.removed += 1;
            }
        }
    }
    out
}

pub fn behaves(paths: &[String]) -> bool {
    const AROUND: [&str; 4] = [".tessel", ".github", "scripts", "docs"];
    paths.iter().any(|p| !is_test(p) && !is_doc(p) && !p.split('/').next().is_some_and(|top| AROUND.contains(&top)))
}

pub const SLOW_MS: u64 = 2 * 60 * 1000;
pub const PATIENCE_MS: u64 = 45 * 1000;

pub fn slow_ones(last: &Proof, slow_ms: u64) -> Vec<Verified> {
    let slow = |v: &&Verified| v.ok && v.rule.is_none() && v.ms >= slow_ms;
    last.verify.iter().filter(slow).chain(last.later.iter()).map(|v| Verified { output: String::new(), ..v.clone() }).collect()
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Settled {
    pub own: std::collections::BTreeMap<String, String>,
    pub files: Vec<String>,
}

pub fn own_lines(diff: &str) -> std::collections::BTreeMap<String, String> {
    let mut out: std::collections::BTreeMap<String, String> = Default::default();
    let (mut file, mut inside) = (String::new(), false);
    for l in diff.lines() {
        if let Some(rest) = l.strip_prefix("diff --git ") {
            file = rest.rsplit_once(" b/").map_or(rest, |(_, b)| b).to_owned();
            out.entry(file.clone()).or_default();
            inside = false;
        } else if l.starts_with("@@") {
            inside = true;
        } else if (inside && l.starts_with(['+', '-'])) || (!inside && !l.starts_with("index ") && !l.starts_with("--- ") && !l.starts_with("+++ ")) {
            let own = out.entry(file.clone()).or_default();
            own.push_str(l);
            own.push('\n');
        }
    }
    out
}

pub fn settled_at(home: &Path, task: &str) -> PathBuf {
    home.join("tasks").join(task).join("settled.json")
}

pub fn settle(at: &Path, c: &Change, files: &[String]) {
    let s = Settled { own: own_lines(&c.diff), files: files.to_vec() };
    if let (Some(dir), Ok(b)) = (at.parent(), serde_json::to_vec(&s)) {
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(at, b);
    }
}

impl Settled {
    pub fn only_resolved(&self, diff: &str) -> bool {
        let now = own_lines(diff);
        !self.own.is_empty() && self.own.keys().chain(now.keys()).filter(|f| !self.files.contains(f)).all(|f| self.own.get(f) == now.get(f))
    }
}

pub fn since_approved(settled: &Path, diff: &str) -> Option<Vec<String>> {
    let s: Settled = serde_json::from_slice(&std::fs::read(settled).ok()?).ok()?;
    if s.own.is_empty() {
        return None;
    }
    let now = own_lines(diff);
    let files: std::collections::BTreeSet<&String> = s.own.keys().chain(now.keys()).filter(|f| s.own.get(*f) != now.get(*f)).collect();
    (!files.is_empty()).then(|| files.into_iter().cloned().collect())
}

pub fn only_files(diff: &str, files: &[String]) -> String {
    let mut out = String::new();
    let mut keep = false;
    for l in diff.lines() {
        if let Some(rest) = l.strip_prefix("diff --git ") {
            let file = rest.rsplit_once(" b/").map_or(rest, |(_, b)| b);
            keep = files.iter().any(|f| f == file);
        }
        if keep {
            out.push_str(l);
            out.push('\n');
        }
    }
    out
}

pub fn changed_lines(diff: &str) -> usize {
    diff.lines().filter(|l| (l.starts_with('+') && !l.starts_with("+++")) || (l.starts_with('-') && !l.starts_with("---"))).count()
}

pub fn added_lines(diff: &str) -> Vec<(String, u32, String)> {
    let mut out = Vec::new();
    let mut file = String::new();
    let mut line = 0u32;
    for l in diff.lines() {
        if let Some(f) = l.strip_prefix("+++ ") {
            file = f.strip_prefix("b/").unwrap_or(f).to_owned();
        } else if l.starts_with("@@") {
            line = l.split('+').nth(1).and_then(|r| r.split([',', ' ']).next()).and_then(|n| n.parse().ok()).unwrap_or(1);
        } else if l.starts_with("diff --git") || l.starts_with("--- ") {
            continue;
        } else if let Some(t) = l.strip_prefix('+') {
            out.push((file.clone(), line, t.to_owned()));
            line += 1;
        } else if !l.starts_with('-') && !l.starts_with('\\') {
            line += 1;
        }
    }
    out
}

pub fn removed_tests(c: &Change) -> Vec<Finding> {
    let decl = regex::Regex::new(r"^\s*(it|test|describe)(\.(each|concurrent))?\(|^\s*#\[(tokio::)?test|^\s*func Test|^\s*def test_|^\s*@Test").expect("test pattern");
    let named = regex::Regex::new(r#"^\s*(?:pub\s+)?(?:async\s+)?fn\s+(\w+)|^\s*func\s+(Test\w+)|^\s*def\s+(test_\w+)|^\s*(?:it|test|describe)(?:\.\w+)?\(\s*['"`]([^'"`]+)"#).expect("test name pattern");
    let mut removed: Vec<(String, Option<String>)> = Vec::new();
    let mut added: Vec<(String, Option<String>)> = Vec::new();
    let (mut file, mut waiting_gone, mut waiting_new) = (String::new(), None::<usize>, None::<usize>);
    let name_of = |text: &str| named.captures(text).and_then(|c| (1..=4).find_map(|i| c.get(i)).map(|m| m.as_str().to_owned()));
    for line in c.diff.lines() {
        if let Some(rest) = line.strip_prefix("diff --git a/") {
            file = rest.split(" b/").next().unwrap_or(rest).to_owned();
            (waiting_gone, waiting_new) = (None, None);
        } else if line.starts_with("---") || line.starts_with("+++") {
        } else if let Some(text) = line.strip_prefix('-') {
            if decl.is_match(text) {
                removed.push((file.clone(), name_of(text)));
                waiting_gone = removed.last().filter(|(_, n)| n.is_none()).map(|_| removed.len() - 1);
            } else if let (Some(i), Some(n)) = (waiting_gone, name_of(text)) {
                removed[i].1 = Some(n);
                waiting_gone = None;
            }
        } else if let Some(text) = line.strip_prefix('+') {
            if decl.is_match(text) {
                added.push((file.clone(), name_of(text)));
                waiting_new = added.last().filter(|(_, n)| n.is_none()).map(|_| added.len() - 1);
            } else if let (Some(i), Some(n)) = (waiting_new, name_of(text)) {
                added[i].1 = Some(n);
                waiting_new = None;
            }
        }
    }
    let mut moved: Vec<String> = added.iter().filter_map(|(_, n)| n.clone()).collect();
    let mut per: std::collections::BTreeMap<String, (i32, i32)> = std::collections::BTreeMap::new();
    for (f, n) in &removed {
        if let Some(i) = n.as_ref().and_then(|n| moved.iter().position(|m| m == n)) {
            moved.remove(i);
            continue;
        }
        per.entry(f.clone()).or_default().0 += 1;
    }
    let renamed: std::collections::HashSet<&String> = removed.iter().filter_map(|(_, n)| n.as_ref()).collect();
    for (f, n) in &added {
        if n.as_ref().is_none_or(|n| !renamed.contains(n)) {
            per.entry(f.clone()).or_default().1 += 1;
        }
    }
    per.into_iter()
        .filter(|(_, (gone, added))| gone > added)
        .map(|(file, (gone, added))| Finding {
            lens: "rules".into(),
            rule: Some("no-deleted-tests".into()),
            file: Some(file),
            line: None,
            severity: Severity::Block,
            title: "Tests removed".into(),
            why: format!("{} test{} removed and {added} added: a test is fixed, not deleted, unless the task asks for it", gone, if gone == 1 { "" } else { "s" }),
            confirmed: Some(true),
        })
        .collect()
}

fn without_tidying(line: &str) -> std::borrow::Cow<'_, str> {
    static TIDY: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r#"(^|[;{&('"]|\bdo\b|\bthen\b)\s*(kill|wait|umount|rmdir|docker (rm|stop))\b[^;|]*\|\|\s*(true|:)"#).expect("a fixed pattern"));
    TIDY.replace_all(line, "$1")
}

pub fn matched(rules: &[Rule], c: &Change) -> Vec<Finding> {
    let mut out = Vec::new();
    for r in rules {
        let Check::Match { pattern, within, must } = &r.check else { continue };
        let Ok(re) = regex::Regex::new(pattern) else { continue };
        let finding = |file: Option<String>, line: Option<u32>, why: String| Finding {
            lens: "rules".into(),
            rule: Some(r.id.clone()),
            file,
            line,
            severity: r.severity.clone(),
            title: r.title.clone(),
            why,
            confirmed: Some(true),
        };
        let mut found = Vec::new();
        match within {
            Within::Added => {
                for (file, line, text) in &c.added {
                    if r.id == "no-comments" && crate::rules::generated(file) {
                        continue;
                    }
                    let read = if r.id == "no-hidden-failures" { without_tidying(text) } else { text.into() };
                    if !*must && crate::rules::applies(&r.paths, std::slice::from_ref(file)) && re.is_match(&read) {
                        found.push(finding(Some(file.clone()), Some(*line), text.trim().chars().take(160).collect()));
                    }
                }
            }
            Within::Subjects => {
                for s in &c.subjects {
                    if re.is_match(s) != *must {
                        found.push(finding(None, None, format!("commit \"{s}\"")));
                    }
                }
            }
            Within::Paths => {
                for p in &c.paths {
                    if !*must && crate::rules::applies(&r.paths, std::slice::from_ref(p)) && re.is_match(p) {
                        found.push(finding(Some(p.clone()), None, String::new()));
                    }
                }
            }
        }
        out.extend(found.into_iter().take(PER_RULE));
    }
    out
}

const LINE_CAP: usize = 240;
const NAMED_CAP: usize = 25;
const COMPARE_WITHIN: usize = 40;
const MOST_COMPARED: usize = 16;

fn quiet(line: &str) -> bool {
    let l = line.trim_start();
    l.starts_with(['✓', '✔', '√']) || l.starts_with("ok ") || l.starts_with("PASS ") || l.starts_with("--- PASS") || l.ends_with(" ... ok") || l.contains("ExperimentalWarning") || l.contains("--trace-warnings")
}

fn told_loudly(line: &str) -> bool {
    let l = line.to_ascii_lowercase();
    let numbered = l.trim_start().split_once(") ").is_some_and(|(n, rest)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && rest.contains(" › "));
    numbered || l.trim_start().starts_with(['✘', '×', '✗']) || ["error", "failed", "panicked", "fail:", "assert"].iter().any(|w| l.contains(w))
}

fn compares(line: &str) -> bool {
    let l = line.trim_start().to_ascii_lowercase();
    l.starts_with(['+', '-']) || ["expected", "received", "actual", "left:", "right:", "locator", "got:", "want:"].iter().any(|w| l.starts_with(w))
}

fn compared(lines: &[String], at: usize) -> Vec<usize> {
    let after = (at + 1..lines.len()).take(COMPARE_WITHIN).take_while(|i| !told_loudly(&lines[*i]));
    after.filter(|i| compares(&lines[*i])).take(MOST_COMPARED).collect()
}

pub fn named_failures(output: &str) -> Vec<String> {
    let Some((head, rest)) = output.split_once('\n') else { return Vec::new() };
    if !head.starts_with("Failed, ") {
        return Vec::new();
    }
    rest.lines().map_while(|l| l.strip_prefix("- ")).filter(|l| !(l.starts_with("and ") && l.ends_with(" more"))).map(str::to_owned).collect()
}

pub fn trimmed(output: &str) -> String {
    let failed = crate::surely::failing(output);
    let mut seen = std::collections::HashSet::new();
    let lines: Vec<String> = output
        .lines()
        .map(crate::surely::plain)
        .filter(|l| !quiet(l))
        .map(|l| if l.chars().count() > LINE_CAP { format!("{}…", l.chars().take(LINE_CAP).collect::<String>()) } else { l })
        .collect();
    let mut keep: Vec<usize> = lines.iter().enumerate().filter(|(_, l)| told_loudly(l) && seen.insert(l.trim().to_owned())).map(|(i, _)| i).take(40).collect();
    let compare: Vec<usize> = keep.iter().flat_map(|i| compared(&lines, *i)).take(80).collect();
    keep.extend(compare);
    keep.extend(lines.len().saturating_sub(20)..lines.len());
    keep.sort_unstable();
    keep.dedup();
    let mut out = String::new();
    let mut last = None;
    for i in keep {
        if last.is_some_and(|l| l + 1 != i) {
            out.push_str("…\n");
        }
        out.push_str(&lines[i]);
        out.push('\n');
        last = Some(i);
    }
    let mut head = String::new();
    if !failed.is_empty() {
        head = format!("Failed, {}:\n", if failed.len() == 1 { "one test".to_owned() } else { format!("{} tests", failed.len()) });
        head.extend(failed.iter().take(NAMED_CAP).map(|t| format!("- {t}\n")));
        if failed.len() > NAMED_CAP {
            head.push_str(&format!("- and {} more\n", failed.len() - NAMED_CAP));
        }
        head.push('\n');
    }
    let room = OUTPUT_CAP.saturating_sub(head.len());
    if out.len() > room {
        let cut = out.len() - room;
        let cut = (cut..out.len()).find(|&i| out.is_char_boundary(i)).unwrap_or(out.len());
        out = format!("…{}", &out[cut..]);
    }
    format!("{head}{}", out.trim_end()).trim_end().to_owned()
}

pub fn pages_said(text: &str) -> Vec<String> {
    text.lines()
        .rev()
        .find_map(|l| l.trim().trim_start_matches(['*', '-', ' ']).strip_prefix("Pages:").map(str::to_owned))
        .map(|l| l.split([',', ' ']).map(|p| p.trim().trim_matches('`')).filter(|p| p.starts_with('/') && !p.contains(['\'', '"', '$', ';', '&', '|'])).map(str::to_owned).collect())
        .unwrap_or_default()
}

pub fn is_test(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    let name = p.rsplit('/').next().unwrap_or(&p);
    let stem = name.split('.').next().unwrap_or(name);
    p.split('/').any(|c| matches!(c, "test" | "tests" | "__tests__" | "spec" | "specs" | "e2e"))
        || name.contains(".test.")
        || name.contains(".spec.")
        || stem.ends_with("_test")
        || stem.ends_with("_spec")
        || stem.starts_with("test_")
        || (stem.ends_with("test") && path.rsplit('/').next().is_some_and(|n| n.contains("Test.")))
}

pub fn is_doc(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.ends_with(".md") || p.ends_with(".mdx") || p.ends_with(".txt") || p.starts_with("docs/") || p.contains("/docs/")
}

pub fn adds_inline_tests(diff: &str) -> bool {
    diff.lines().any(|l| l.starts_with('+') && ["#[test]", "#[tokio::test]", "#[gpui::test]"].iter().any(|t| l.contains(t)))
}

fn to_fail(ws: &Path, verify: &[String], tests: &[String]) -> Option<Vec<String>> {
    const PICTURES: [&str; 5] = [".png", ".jpg", ".jpeg", ".webp", ".snap"];
    let tests: Vec<String> = tests.iter().filter(|t| !PICTURES.iter().any(|e| t.ends_with(e))).cloned().collect();
    if tests.is_empty() {
        return None;
    }
    let (now, suites) = for_the_change(ws, verify, &tests);
    let browser = |t: &String| t.contains(".spec.") || t.contains(".e2e.");
    let narrowed = now.iter().any(|c| !verify.contains(c));
    let told = if tests.iter().any(browser) { narrowed } else { tests.iter().any(|t| t.contains(".test.") || t.contains("_test.")) };
    Some(if suites.is_empty() || !told { verify.to_vec() } else { now })
}

pub async fn fail_before(ws: &Path, base: &str, tests: &[String], commands: &[String]) -> Option<Verified> {
    let start = Instant::now();
    let dir = std::env::temp_dir().join(format!("tessel-before-{}", uuid::Uuid::new_v4().simple()));
    let dir_s = dir.to_string_lossy().into_owned();
    if git(ws, &["worktree", "add", "-q", "--detach", &dir_s, base]).await.is_err() {
        return None;
    }
    for t in tests {
        let (from, to) = (ws.join(t), dir.join(t));
        if from.is_file() {
            if let Some(parent) = to.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::copy(&from, &to);
        }
    }
    let mut passed = true;
    for c in commands {
        if !run_check(&dir, c, None).await.ok {
            passed = false;
            break;
        }
    }
    let _ = git(ws, &["worktree", "remove", "--force", &dir_s]).await;
    let _ = std::fs::remove_dir_all(&dir);
    Some(Verified {
        command: format!("the new tests fail without the change ({})", tests.join(", ")),
        ok: !passed,
        output: if passed { "they pass on the commit this started from too, so they don't test this change: make them fail without the fix, pass with it".into() } else { String::new() },
        ms: start.elapsed().as_millis() as u64,
        rule: None,
    })
}

const MOST_SPECS: usize = 8;

fn by_size(c: &Change) -> Vec<String> {
    let lines = own_lines(&c.diff);
    let mut paths = c.paths.clone();
    paths.sort_by_key(|p| std::cmp::Reverse(lines.get(p).map_or(0, |l| l.lines().filter(|l| l.starts_with(['+', '-'])).count())));
    paths
}

pub fn for_the_change(ws: &Path, verify: &[String], paths: &[String]) -> (Vec<String>, Vec<String>) {
    let (suites, mut now): (Vec<String>, Vec<String>) = verify.iter().cloned().partition(|c| tessel_proto::shell::browser_suite(c) || tessel_proto::shell::browser_script_here(c, ws));
    let specs: Vec<&String> = paths.iter().filter(|p| is_test(p) && [".ts", ".tsx", ".js", ".mjs", ".jsx"].iter().any(|e| p.ends_with(e)) && !p.ends_with(".test.ts") && !p.contains(".config.")).collect();
    for suite in &suites {
        let package = package_of(suite);
        let theirs: Vec<String> = specs
            .iter()
            .filter(|p| match &package {
                Some(name) => p.split('/').any(|f| f == name),
                None => suites.len() == 1,
            })
            .filter_map(|p| p.rsplit('/').next())
            .filter(|name| name.contains(".spec.") || name.contains(".e2e."))
            .map(str::to_owned)
            .fold(Vec::new(), |mut all, name| {
                if all.len() < MOST_SPECS && !all.contains(&name) {
                    all.push(name);
                }
                all
            });
        now.extend(tessel_proto::shell::only_these(suite, ws, &theirs));
    }
    (now, suites)
}

fn package_of(command: &str) -> Option<String> {
    let words: Vec<&str> = command.split_whitespace().collect();
    let after = |flags: &[&str]| words.iter().position(|w| flags.contains(w)).and_then(|i| words.get(i + 1)).copied();
    let named = after(&["--filter", "-F", "-C", "--dir", "--prefix", "--workspace", "-w", "cd"]).or_else(|| words.iter().find_map(|w| w.strip_prefix("--filter=")))?;
    named.trim_matches(['"', '\'']).trim_end_matches(['/', ';', '.']).rsplit('/').next().filter(|n| !n.is_empty()).map(str::to_owned)
}

const NOT_THERE: &str = "No tests found";

pub const QUICK: std::time::Duration = std::time::Duration::from_secs(5 * 60);
pub const CUT: &str = "didn't fit in a quick check";

pub async fn so_far(ws: &Path, root: &Path, no_comments: bool, started_ms: u64, within: std::time::Duration, suites_too: bool) -> Proof {
    let mut p = Proof { started_ms, ..Default::default() };
    let change = match change(ws).await {
        Ok(c) => c,
        Err(e) => {
            p.files = 1;
            p.verify.push(Verified { command: "reading the change".into(), ok: false, output: e, ms: 0, rule: None });
            return p;
        }
    };
    p.files = if change.diff.trim().is_empty() { 0 } else { change.paths.len() as u32 };
    if p.files == 0 {
        return p;
    }
    let mut rules: Vec<Rule> = crate::rules::load_with(ws, root, None).rules;
    if no_comments {
        rules.extend(crate::rules::no_comments());
    }
    rules.retain(|r| crate::rules::applies(&r.paths, &change.paths));
    p.findings = matched(&rules, &change);
    p.findings.extend(removed_tests(&change));
    let mut known = crate::passed::here(ws).await;
    let verify = crate::rules::at_landing(root, ws).verify;
    let (now, suites) = for_the_change(ws, &verify, &if suites_too { by_size(&change) } else { Vec::new() });
    let due = known.as_ref().map_or_else(|| now.clone(), |k| k.due(&now));
    p.verify.extend(known.iter().flat_map(|k| now.iter().filter(|c| !due.contains(c)).map(|c| k.already(c))));
    let until = Instant::now() + within;
    let mut cut = Vec::new();
    for command in due {
        let left = until.saturating_duration_since(Instant::now());
        let ran = if left.is_zero() { None } else { tokio::time::timeout(left, run_check(ws, &command, None)).await.ok() };
        match ran {
            Some(v) if v.ok || !v.output.contains(NOT_THERE) => {
                if let Some(k) = known.as_mut().filter(|_| v.ok) {
                    k.remember(&v);
                }
                p.verify.push(v);
            }
            Some(_) => {}
            None => cut.push(Verified { command, ok: true, output: CUT.into(), ms: 0, rule: None }),
        }
    }
    if suites_too {
        p.later = suites.into_iter().map(|command| Verified { command, ok: true, output: String::new(), ms: 0, rule: None }).collect();
    }
    p.later.extend(cut);
    p
}

pub async fn run_check(ws: &Path, command: &str, rule: Option<String>) -> Verified {
    run_with(ws, command, rule, &[]).await
}

pub async fn run_with(ws: &Path, command: &str, rule: Option<String>, env: &[(&str, &str)]) -> Verified {
    Verified { rule, ..run_whole(ws, command, env).await.0 }
}

struct Group(Option<i32>);

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            unsafe { libc::killpg(pid, libc::SIGKILL) };
        }
    }
}

pub async fn run_whole(ws: &Path, command: &str, env: &[(&str, &str)]) -> (Verified, String) {
    let start = Instant::now();
    let shared = crate::worktree::shared_build(ws, &crate::board::repo_root(ws));
    let mut cmd = tokio::process::Command::new("sh");
    cmd.args(["-c", command]).current_dir(ws).env("PYTHONDONTWRITEBYTECODE", "1").envs(shared).envs(env.iter().copied()).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).process_group(0).kill_on_drop(true);
    let ran = async {
        let child = cmd.spawn()?;
        let mut whole = Group(child.id().map(|p| p as i32));
        let out = child.wait_with_output().await;
        whole.0 = None;
        out
    };
    let (ok, all) = match tokio::time::timeout(std::time::Duration::from_secs(20 * 60), ran).await {
        Ok(Ok(o)) => {
            let mut all = String::from_utf8_lossy(&o.stdout).into_owned();
            all.push_str(&String::from_utf8_lossy(&o.stderr));
            (o.status.success(), all)
        }
        Ok(Err(e)) => (false, format!("couldn't run it: {e}")),
        Err(_) => (false, "it ran for 20 minutes and was stopped".into()),
    };
    (Verified { command: command.to_owned(), ok, output: trimmed(&all), ms: start.elapsed().as_millis() as u64, rule: None }, all)
}

fn lens_brief(lens: &str) -> &'static str {
    match lens {
        "correctness" => "Does the change do what was asked, and does it actually work? Look for logic errors, wrong conditions, off-by-one, broken error handling, races, leaks and misused APIs. Open the surrounding code to confirm before you report.",
        "edge-cases" => "Find inputs and states that break it: empty, huge, malformed, unicode, concurrent, failing dependencies, retries, timeouts. Report missing tests only where a real risk is untested.",
        "security" => "Look for missing authorization, injection, path traversal, secrets in code or logs, unsafe deserialization, SSRF, cross-tenant access, private data shown, logged or sent to someone who shouldn't have it, and untrusted input (including text an agent will read) reaching something powerful.",
        "rules" => "Check the change against each house rule below. Every finding must name the rule's id. Report only real violations by the changed code.",
        "scope" => "Compare the change with what was asked. Report unrelated edits, refactors nobody asked for, weakened or disabled tests, new dependencies without a reason, leftover debugging, and unfinished work (TODOs, stubs). A change to authentication, roles, permissions or tenancy the task doesn't name is blocking unless it sits in its own commit whose subject says so. Client retries or timeouts added for a server-side failure, without a measurement of the server under that load, are blocking.",
        _ => "Review the change for real problems.",
    }
}

pub fn review_context(ask: &Ask, change: &Change, knowledge: &[&Knowledge], guidance: &[String], cap: usize) -> String {
    let mut p = String::from("You are about to review a change to this repository. Somebody else made it and you haven't seen it before: go by the code, not by what anyone says it does.\n");
    p.push_str("\nYou can read any file in this repository (Read, Grep, Glob). You can't change anything. Read only what you need.\n");
    p.push_str(&format!("\n## What was asked\n{}\n", ask.goal));
    for s in ask.said.iter().take(4) {
        p.push_str(&format!("\n> {}\n", s.chars().take(1500).collect::<String>().replace('\n', "\n> ")));
    }
    if !guidance.is_empty() {
        p.push_str(&format!("\n## The repository's own notes for agents\nRead these if they bear on the change: {}\n", guidance.join(", ")));
    }
    if !knowledge.is_empty() {
        p.push_str("\n## How this system works\n");
        for k in knowledge {
            p.push_str(&format!("\n### {} ({})\n{}\n", k.title, k.path, k.body.chars().take(6000).collect::<String>()));
        }
    }
    let diff = cut_diff(&change.diff, cap);
    p.push_str(&format!("\n## The change ({} files)\n```diff\n{diff}\n```\n", change.paths.len()));
    p
}

const HEAR_IT_FIRST: &str = "\nWhat to look for comes next. Read no files yet, and reply with only: ok\n";

pub fn review_prompt(lenses: &[String], rules: &[&Rule]) -> String {
    let mut p = match lenses {
        [one] => format!("\n## What to look for\nReview the change above for one thing only: {one}.\n{}\n", lens_brief(one)),
        many => {
            let mut p = format!("\n## What to look for\nReview the change above for these things: {}.\n", many.join(", "));
            for l in many {
                p.push_str(&format!("\n- {l}: {}", lens_brief(l)));
            }
            p.push('\n');
            p
        }
    };
    let judged: Vec<&&Rule> = rules.iter().filter(|r| r.check == Check::Judge).collect();
    if !judged.is_empty() {
        p.push_str("\n## House rules\nThey apply to the lines this change adds or edits (the + lines). Code that was already there isn't this change's problem, even in a file it touches.\n");
        for r in judged {
            let sev = match r.severity {
                Severity::Block => "block",
                Severity::Warn => "warn",
                Severity::Note => "note",
            };
            p.push_str(&format!("\n### `{}` ({sev}): {}\n{}\n", r.id, r.title, r.body.chars().take(4000).collect::<String>()));
        }
    }
    p.push_str(
        "\n## Answer\nEnd with a JSON array in a ```json block, and nothing after it. One object per problem:\n\
{\"lens\": \"which of the things above\", \"file\": \"path as in the diff\", \"line\": 42, \"severity\": \"block\" | \"warn\" | \"note\", \"rule\": \"rule id or null\", \"title\": \"under 80 characters\", \"why\": \"the evidence: what goes wrong, and when\"}\n\
`block`: it's wrong or unsafe and must not land. `warn`: it should change. `note`: worth knowing.\n\
Every problem cites a file and a line in the new code. No style preferences unless a house rule asks for them. If you find nothing real, answer `[]`.\n",
    );
    p
}

pub fn recheck_prompt(findings: &[Finding]) -> String {
    let mut p = String::from(
        "\n## What to look for\nOther reviewers reported the problems below in the change above. Check each one against the code (Read, Grep, Glob; you can't change anything). \
For each, decide whether the claim is true: does the code really behave the way they say? Refute it only when the code shows the claim is wrong (it misreads the code, the case can't happen, or something else already handles it). Don't refute something because it seems small: lower its severity instead. Refute anything about code this change didn't add or edit.\n\n## Reported\n",
    );
    for (n, f) in findings.iter().enumerate() {
        p.push_str(&format!(
            "\n{n}. [{}] {}:{} {}\n   {}\n",
            f.lens,
            f.file.as_deref().unwrap_or("?"),
            f.line.map(|l| l.to_string()).unwrap_or_default(),
            f.title,
            f.why
        ));
    }
    p.push_str("\n## Answer\nEnd with a JSON array in a ```json block: one {\"n\": 0, \"real\": true, \"severity\": \"block\" | \"warn\" | \"note\", \"note\": \"why\"} per reported problem.\n");
    p
}

#[derive(Clone)]
struct Briefed {
    backend: Arc<dyn Backend>,
    ws: PathBuf,
    model: String,
    lean: Option<tessel_proto::LeanSetup>,
    context: String,
    heard: Option<tessel_agent::backend::Heard>,
}

const GONE_WITHIN: std::time::Duration = std::time::Duration::from_secs(20);

impl Briefed {
    fn job(&self, prompt: String) -> tessel_agent::backend::Job {
        tessel_agent::backend::Job { lean: self.lean.clone(), ..tessel_agent::backend::Job::review(prompt, self.ws.clone(), &self.model) }
    }

    async fn hear(&mut self, out: &mut Part) {
        if !self.backend.carries_on() {
            return;
        }
        match self.backend.job(self.job(format!("{}{HEAR_IT_FIRST}", self.context))).await {
            Ok(r) => {
                out.cost += r.cost_usd;
                out.tokens.add(&r.usage);
                self.heard = (!r.session.is_empty()).then_some(tessel_agent::backend::Heard { session: r.session, cost_usd: r.cost_usd });
            }
            Err(e) => eprintln!("tesseld: every reviewer reads the change for itself: {e:#}"),
        }
    }

    async fn ask(&self, what: String) -> anyhow::Result<tessel_agent::backend::Reviewed> {
        if self.heard.is_some() {
            let start = Instant::now();
            match self.backend.job(tessel_agent::backend::Job { after: self.heard.clone(), ..self.job(what.clone()) }).await {
                Err(e) if start.elapsed() < GONE_WITHIN => eprintln!("tesseld: a reviewer starts over with the whole change: {e:#}"),
                got => return got,
            }
        }
        self.backend.job(self.job(format!("{}{what}", self.context))).await
    }
}

pub fn json_tail(text: &str) -> Option<serde_json::Value> {
    if let Some(start) = text.rfind("```json") {
        let rest = &text[start + 7..];
        let end = rest.find("```").unwrap_or(rest.len());
        if let Ok(v) = serde_json::from_str(rest[..end].trim()) {
            return Some(v);
        }
    }
    let start = text.rfind("\n[").map(|i| i + 1).or_else(|| text.trim_start().starts_with('[').then(|| text.len() - text.trim_start().len()))?;
    serde_json::from_str(text[start..].trim()).ok()
}

pub fn parse_findings(lenses: &[String], text: &str, changed: &[String], rule_ids: &[String]) -> Result<Vec<Finding>, String> {
    let first = lenses.first().cloned().unwrap_or_default();
    let Some(serde_json::Value::Array(items)) = json_tail(text) else { return Err("the reviewer didn't answer with a list".into()) };
    let mut out = Vec::new();
    for v in items {
        let s = |k: &str| v.get(k).and_then(serde_json::Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let Some(title) = s("title") else { continue };
        let Some(file) = s("file").map(|f| f.trim_start_matches("./").trim_start_matches("b/").to_owned()) else { continue };
        if file.contains('*') || (!changed.contains(&file) && !Path::new(&file).is_relative()) {
            continue;
        }
        let severity = match s("severity").as_deref() {
            Some("block") => Severity::Block,
            Some("warn") => Severity::Warn,
            _ => Severity::Note,
        };
        let rule = s("rule").filter(|r| r != "null" && rule_ids.contains(r));
        let line = v.get("line").and_then(serde_json::Value::as_u64).map(|l| l as u32);
        let lens = s("lens").filter(|l| lenses.contains(l)).unwrap_or_else(|| first.clone());
        out.push(Finding { lens, rule, file: Some(file), line, severity, title: title.chars().take(120).collect(), why: s("why").unwrap_or_default(), confirmed: None });
    }
    Ok(out)
}

pub fn merged(found: Vec<Finding>) -> Vec<Finding> {
    let rank = |s: &Severity| match s {
        Severity::Block => 0,
        Severity::Warn => 1,
        Severity::Note => 2,
    };
    let mut out: Vec<Finding> = Vec::new();
    for f in found {
        let same = out.iter_mut().find(|o| {
            o.file == f.file
                && o.rule == f.rule
                && match (o.line, f.line) {
                    (Some(a), Some(b)) => a.abs_diff(b) <= 1,
                    (a, b) => a == b,
                }
        });
        match same {
            Some(o) => {
                if rank(&f.severity) < rank(&o.severity) {
                    o.severity = f.severity.clone();
                }
                if !o.lens.split(" · ").any(|l| l == f.lens) {
                    o.lens = format!("{} · {}", o.lens, f.lens);
                }
            }
            None => out.push(f),
        }
    }
    out
}

pub fn apply_recheck(findings: &mut [Finding], text: &str) {
    let Some(serde_json::Value::Array(items)) = json_tail(text) else { return };
    for v in items {
        let (Some(n), Some(real)) = (v.get("n").and_then(serde_json::Value::as_u64), v.get("real").and_then(serde_json::Value::as_bool)) else { continue };
        if let Some(f) = findings.get_mut(n as usize) {
            f.confirmed = Some(real);
            let lower = match v.get("severity").and_then(serde_json::Value::as_str) {
                Some("warn") if f.severity == Severity::Block => Some(Severity::Warn),
                Some("note") if f.severity != Severity::Note => Some(Severity::Note),
                _ => None,
            };
            if let Some(s) = lower.filter(|_| real) {
                f.severity = s;
            }
        }
    }
}

pub fn verdict_word(p: &Proof) -> String {
    match p.verdict {
        Verdict::Proving => "proving".into(),
        Verdict::Proven => "passed its checks".into(),
        Verdict::Concerns => "passed its checks, with concerns".into(),
        Verdict::Failed => format!("failed, {} blocking", p.blocking()),
        Verdict::Broken => "couldn't be proved".into(),
    }
}

pub fn verdict(p: &Proof) -> Verdict {
    if p.verify.iter().any(|v| !v.ok) || p.tried.iter().any(|t| !t.ok && !t.broken) || p.standing().any(|f| f.severity == Severity::Block) {
        Verdict::Failed
    } else if p.skipped || p.reviewers.iter().all(|r| r.error.is_some()) {
        Verdict::Broken
    } else if p.standing().any(|f| f.severity == Severity::Warn) || p.tried.iter().any(|t| t.broken) {
        Verdict::Concerns
    } else {
        Verdict::Proven
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Room {
    pub used: f64,
    pub anyway: bool,
}

pub fn room(windows: &[tessel_proto::UsageWindow], now_secs: i64, anyway: bool) -> Room {
    let used = windows.iter().filter(|w| w.resets_at.is_none_or(|r| r > now_secs)).map(|w| w.used).fold(0.0, f64::max);
    Room { used, anyway }
}

pub fn model_for(cfg: &str, room: Room) -> &'static str {
    match cfg {
        "haiku" => "haiku",
        "opus" | tessel_proto::CODING if room.used < 0.8 || room.anyway => tessel_proto::CODING,
        _ => tessel_proto::MEDIUM,
    }
}


#[derive(Clone, Default)]
pub struct Places {
    pub holdouts: Option<PathBuf>,
    pub shots: Option<PathBuf>,
    pub home: PathBuf,
    pub tessel_home: PathBuf,
    pub no_comments: bool,
    pub check_model: String,
    pub look_model: String,
    pub test_model: String,
    pub check_lean: Option<tessel_proto::LeanSetup>,
    pub look_lean: Option<tessel_proto::LeanSetup>,
    pub test_lean: Option<tessel_proto::LeanSetup>,
    pub focus: Option<Vec<String>>,
    pub also: Vec<(String, PathBuf, PathBuf)>,
    pub port: u16,
    pub pages: Vec<String>,
    pub accept: Vec<tessel_proto::task::Accept>,
    pub strict: bool,
    pub screen: bool,
    pub taste: Option<String>,
    pub later: Vec<Verified>,
    pub suites_last: bool,
    pub settled: Option<PathBuf>,
    pub patience_ms: u64,
    pub helpers: Option<crate::split::Helpers>,
    pub trying: Option<std::sync::Arc<crate::split::Trying>>,
}

impl Places {
    pub fn diff_cap(&self) -> usize {
        if self.check_lean.is_some() { LEAN_DIFF_CAP } else { DIFF_CAP }
    }
}

fn cut_diff(diff: &str, cap: usize) -> String {
    if diff.len() <= cap {
        return diff.to_owned();
    }
    let end = (0..=cap).rev().find(|&i| diff.is_char_boundary(i)).unwrap_or(0);
    format!("{}\n… (the rest is cut; read the files for it)", &diff[..end])
}

pub fn big(c: &Change) -> bool {
    c.changed > 60 || c.paths.len() > 4
}

pub fn pick_scenarios(cfg: &crate::rules::Config, all: &[Scenario], c: &Change, risky: bool) -> Vec<Scenario> {
    use crate::rules::Scenarios;
    all.iter()
        .filter(|s| match cfg.scenarios {
            Scenarios::Never => false,
            Scenarios::Always => true,
            Scenarios::Matching if s.paths.is_empty() => s.run.is_some() || big(c) || risky,
            Scenarios::Matching => crate::rules::applies(&s.paths, &c.paths),
        })
        .cloned()
        .collect()
}

pub fn looks(cfg: &crate::rules::Config, c: &Change) -> bool {
    !cfg.look.is_empty() && (cfg.look_paths.is_empty() || crate::rules::applies(&cfg.look_paths, &c.paths))
}

async fn take_shots(lab: Option<&crate::lab::Lab>, ws: &Path, look: &[String], dir: &Path, port: u16, pages: &[String]) -> (Vec<PathBuf>, Vec<Verified>) {
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::create_dir_all(dir);
    let mut failed = Vec::new();
    let pages = pages.join(" ");
    let port = if port == 0 { String::new() } else { port.to_string() };
    for command in look {
        let mut env: Vec<(&str, &str)> = vec![("TESSEL_PAGES", &pages)];
        if !port.is_empty() {
            env.push(("TESSEL_PORT", &port));
        }
        let v = match lab {
            Some(l) => {
                let shots = l.shots_dir();
                env.push(("TESSEL_SHOTS", &shots));
                l.run(&format!("mkdir -p {} && {command}", crate::lab::SHOTS), &env).await
            }
            None => {
                let shots = dir.to_string_lossy();
                env.push(("TESSEL_SHOTS", &shots));
                run_with(ws, command, None, &env).await
            }
        };
        if !v.ok {
            failed.push(v);
        }
    }
    if let Some(l) = lab {
        l.fetch_shots(dir).await;
    }
    let shots = collect_shots(dir);
    if shots.is_empty() && failed.is_empty() {
        failed.push(Verified { command: look.join(" && "), ok: false, output: format!("it saved no PNG screenshots into $TESSEL_SHOTS ({})", dir.display()), ms: 0, rule: None });
    }
    (shots, failed)
}

pub async fn shoot(tessel_home: &Path, ws: &Path, root: &Path, dir: &Path) -> Result<Vec<PathBuf>, String> {
    let cfg = crate::rules::config(root);
    if cfg.look.is_empty() {
        return Err("this project takes no screenshots".into());
    }
    let lab = match &cfg.lab {
        Some(name) => Some(crate::lab::Lab::open(tessel_home, name, ws, &cfg.lab_setup).await.map_err(|e| format!("the lab {name} couldn't take it: {e}"))?),
        None => None,
    };
    let (shots, failed) = take_shots(lab.as_ref(), ws, &cfg.look, dir, 0, &[]).await;
    if let Some(l) = &lab {
        l.close().await;
    }
    match (shots.is_empty(), failed.first()) {
        (true, Some(v)) => Err(format!("`{}` failed: {}", v.command, v.output.lines().last().unwrap_or_default())),
        (true, None) => Err("it saved no screenshots".into()),
        _ => Ok(shots),
    }
}

pub fn collect_shots(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png"))).collect();
    out.sort_by_cached_key(|p| (std::fs::metadata(p).and_then(|m| m.modified()).ok(), p.clone()));
    out.truncate(crate::tryout::MOST_SCREENS * 2);
    out
}

fn sev_word(s: &Severity) -> &'static str {
    match s {
        Severity::Block => "block",
        Severity::Warn => "warn",
        Severity::Note => "note",
    }
}

const LOOKS_AT_ONCE: usize = 4;

fn png_size(p: &Path) -> Option<(u32, u32)> {
    use std::io::Read;
    let mut head = [0u8; 24];
    std::fs::File::open(p).ok()?.read_exact(&mut head).ok()?;
    let of = |at: usize| u32::from_be_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
    head.starts_with(b"\x89PNG").then(|| (of(16), of(20)))
}

pub fn look_prompt(ask: &Ask, change: &Change, shots: &[PathBuf], others: &[String], rules: &[&Rule], taste: Option<&str>) -> String {
    let mut p = String::from("You are looking at screenshots of a product after a change, to judge how it looks. Open each picture below with Read: it shows you the image. You can't change anything.\n");
    p.push_str(&format!("\n## What was asked\n{}\n", ask.whole()));
    if !change.paths.is_empty() {
        p.push_str(&format!("\n## What changed\n{}\n", change.paths.iter().take(30).cloned().collect::<Vec<_>>().join("\n")));
    }
    p.push_str("\n## The screens\n");
    for s in shots {
        let size = png_size(s).map(|(w, h)| format!(", {w}x{h}")).unwrap_or_default();
        p.push_str(&format!("- {}{size}: {}\n", s.file_name().map(|n| n.to_string_lossy()).unwrap_or_default(), s.display()));
    }
    if !others.is_empty() {
        p.push_str(&format!("\nThis is one of {} screens. Someone else looks at the others: {}. Something the task asked for that isn't on this screen is not a problem with this screen: it may be on another, or only show after a click. Judge what is here.\n", others.len() + 1, others.join(", ")));
    }
    p.push_str(
        "\n## Look for\n\
- whether what this screen shows of the change looks finished\n\
- text cut off, overlapping, or running out of its box\n\
- controls cramped against each other or against their container's edge. Everything needs room to breathe; padding that is too tight is a real problem, not a preference\n\
- things that should line up and don't, uneven spacing between things of the same kind\n\
- empty, broken or placeholder states, and text too faint to read\n\
- names cut so that two of them read the same; buttons of one group with different heights or wrapped labels\n\
- the same thing said twice, text that explains what's obvious, a wall of text where a person needs one number or one button\n\
- things that disagree with each other: a count that doesn't match its list, a status that contradicts another\n\
- shortcuts and words of another system than the one it runs on\n\
- whether a person could find what they came for on this screen without being told. If the main thing to do here isn't obvious, that's a problem\n\
When there are two sizes of the screen, compare them: nothing may be lost, squeezed or cut at the smaller one. The pictures were taken for you: how many there are, their sizes and their names aren't part of the change.\n\
Judge only what this task was asked for. A part another task builds may be missing or do nothing yet: that's a `note` at most. Made-up data or a pretend success is still a `block`.\n",
    );
    if let Some(t) = taste {
        p.push_str(&format!("\n## How the person it's for wants things to look\nThey have said this before and shouldn't have to again. Breaking one of these is at least a `warn`:\n{t}\n"));
    }
    if !rules.is_empty() {
        p.push_str("\n## House rules for how it looks\n");
        for r in rules {
            p.push_str(&format!("\n### `{}` ({}): {}\n{}\n", r.id, sev_word(&r.severity), r.title, r.body.chars().take(3000).collect::<String>()));
        }
    }
    p.push_str(
        "\n## Answer\nEnd with a JSON array in a ```json block, and nothing after it. One object per problem:\n\
{\"lens\": \"look\", \"file\": \"the screen's file name\", \"severity\": \"block\" | \"warn\" | \"note\", \"rule\": \"rule id or null\", \"title\": \"under 80 characters\", \"why\": \"where on the screen, and what's wrong\"}\n\
`block`: broken or unusable. `warn`: it should change before it lands. `note`: worth knowing. Only what you can see in the pictures. If it all looks right, answer `[]`.\n",
    );
    p
}

pub fn tester_prompt(sc: &Scenario, ask: &Ask, change: &Change) -> String {
    format!(
        "Check that this still works, the way someone using it would, on the code in this folder as it is now.\n\n\
## The scenario: {}\n{}\n\n\
## The change being checked\n{}\nA part another task builds may be missing yet: that isn't this change failing.\nFiles: {}\n\n\
## How\n\
Build and run what you need with Bash, and do what the scenario says. Don't edit, commit or delete the project's files: put anything you make in $TMPDIR. \
Stop servers you start. {} If something can't be run here (a missing tool, no network to a service), say so: that isn't the change failing.\n\n\
## Answer\nEnd with one ```json block and nothing after it: {{\"passed\": true | false | null, \"said\": \"what you did and saw, with the evidence: commands, output, what was on the page\"}}. \
null means you couldn't tell.\n",
        sc.title,
        sc.body.chars().take(6000).collect::<String>(),
        ask.whole(),
        change.paths.iter().take(30).cloned().collect::<Vec<_>>().join(", "),
        crate::tryout::NOT_YOURS
    )
}

pub fn parse_tried(sc: &Scenario, text: &str, cost_usd: f64, ms: u64) -> Tried {
    let v = json_tail(text);
    let passed = v.as_ref().and_then(|v| v.get("passed")).and_then(serde_json::Value::as_bool);
    let said = v.as_ref().and_then(|v| v.get("said")).and_then(serde_json::Value::as_str).map(str::to_owned).unwrap_or_else(|| text.chars().rev().take(600).collect::<Vec<_>>().into_iter().rev().collect());
    Tried { id: sc.id.clone(), title: sc.title.clone(), ok: passed == Some(true), said: said.chars().take(2000).collect(), plain: String::new(), ms, cost_usd, holdout: sc.holdout, broken: passed.is_none(), how: None }
}

struct Before {
    stash: String,
    untracked: Vec<String>,
    status: String,
}

async fn remember(ws: &Path) -> Before {
    Before {
        stash: git(ws, &["stash", "create"]).await.unwrap_or_default(),
        untracked: git(ws, &["ls-files", "--others", "--exclude-standard"]).await.unwrap_or_default().lines().map(str::to_owned).collect(),
        status: format!("{}\n{}", git(ws, &["status", "--porcelain"]).await.unwrap_or_default(), git(ws, &["diff", "HEAD"]).await.unwrap_or_default()),
    }
}

async fn put_back(ws: &Path, before: &Before) {
    let now = format!("{}\n{}", git(ws, &["status", "--porcelain"]).await.unwrap_or_default(), git(ws, &["diff", "HEAD"]).await.unwrap_or_default());
    if now == before.status {
        return;
    }
    let _ = git(ws, &["reset", "-q", "--hard"]).await;
    if !before.stash.is_empty() {
        let _ = git(ws, &["stash", "apply", "-q", &before.stash]).await;
    }
    for f in git(ws, &["ls-files", "--others", "--exclude-standard"]).await.unwrap_or_default().lines() {
        if !before.untracked.iter().any(|u| u == f) {
            let _ = std::fs::remove_file(ws.join(f));
        }
    }
}

pub async fn try_scenario(backend: &Arc<dyn Backend>, ws: &Path, root: &Path, places: &Places, sc: &Scenario, ask: &Ask, change: &Change, model: &str) -> (Tried, tessel_proto::TurnUsage) {
    let start = Instant::now();
    let before = remember(ws).await;
    let sandbox = cfg!(target_os = "macos").then(|| crate::sandbox::tester(ws, root, &places.home, &places.tessel_home));
    let job = tessel_agent::backend::Job {
        prompt: tester_prompt(sc, ask, change),
        cwd: ws.to_path_buf(),
        model: model.to_owned(),
        tools: "Bash,Read,Grep,Glob".into(),
        system: "You test software the way the person using it would, and report exactly what you saw. You never change the project's files.".into(),
        dirs: Vec::new(),
        sandbox,
        act: true,
        minutes: 15,
        env: crate::worktree::shared_build(ws, root),
        lean: places.test_lean.clone(),
        after: None,
    };
    let got = backend.job(job).await;
    put_back(ws, &before).await;
    let ms = start.elapsed().as_millis() as u64;
    match got {
        Ok(r) => (parse_tried(sc, &r.text, r.cost_usd, ms), r.usage),
        Err(e) => (Tried { id: sc.id.clone(), title: sc.title.clone(), ok: false, said: format!("the tester couldn't finish: {e:#}"), plain: String::new(), ms, cost_usd: 0.0, holdout: sc.holdout, broken: true, how: None }, tessel_proto::TurnUsage::default()),
    }
}

pub fn scripted(sc: &Scenario, v: Verified) -> Tried {
    Tried { id: sc.id.clone(), title: sc.title.clone(), ok: v.ok, said: if v.ok { String::new() } else { format!("{}\n{}", v.command, v.output) }, plain: String::new(), ms: v.ms, cost_usd: 0.0, holdout: sc.holdout, broken: false, how: None }
}

pub async fn prove(backend: Arc<dyn Backend>, ws: PathBuf, root: PathBuf, mut places: Places, ask: Ask, room: Room, now: impl Fn() -> u64 + Send + Sync + 'static, tell: impl Fn(&Proof) + Send + Sync + 'static) -> Proof {
    let mut p = Proof { started_ms: now(), stage: "Reading the change".into(), ..Default::default() };
    tell(&p);
    let change = match change(&ws).await {
        Ok(mut c) => {
            for (folder, aws, _) in &places.also {
                if let Ok(other) = change(aws).await {
                    c.absorb(other, folder);
                }
            }
            c
        }
        Err(e) => {
            p.verdict = Verdict::Broken;
            p.problem = Some(format!("couldn't read the change: {e}"));
            p.finished_ms = Some(now());
            p.stage.clear();
            tell(&p);
            return p;
        }
    };
    p.head = change.head.clone();
    p.base = change.base.clone();
    p.fingerprint = change.fingerprint();
    p.files = change.paths.len() as u32;
    p.changes = file_stats(&change.diff);
    if change.diff.trim().is_empty() {
        p.verdict = Verdict::Proven;
        p.problem = Some("nothing has changed yet".into());
        p.finished_ms = Some(now());
        p.stage.clear();
        tell(&p);
        return p;
    }
    let settled: Option<Settled> = places.settled.as_ref().and_then(|f| std::fs::read(f).ok()).and_then(|b| serde_json::from_slice(&b).ok());
    let resolved = settled.is_some_and(|s| s.only_resolved(&change.diff));
    if resolved || !behaves(&change.paths) {
        places.accept.clear();
        places.screen = false;
    }
    if resolved {
        places.focus = Some(vec!["correctness".into()]);
    }
    let unread: Option<Change> = places.settled.as_ref().and_then(|f| since_approved(f, &change.diff)).map(|files| Change {
        diff: format!("(All of this work was read and approved before. Only the files that changed since then are below: judge what changed in them, not what was approved.)\n{}", only_files(&change.diff, &files)),
        paths: change.paths.iter().filter(|p| files.contains(p)).cloned().collect(),
        ..change.clone()
    });
    let book: Rulebook = crate::rules::load_with(&ws, &root, places.holdouts.as_deref());
    let cfg = crate::rules::config(&root);
    p.risky = !cfg.risk.is_empty() && crate::rules::applies(&cfg.risk, &change.paths);
    let mut rules: Vec<Rule> = book.rules.into_iter().filter(|r| r.check != Check::Unknown).collect();
    if places.no_comments {
        rules.extend(crate::rules::no_comments());
    }
    if cfg.starter
        && let Some(r) = crate::rules::commit_style(&change.history)
        && !rules.iter().any(|x| x.id == r.id)
    {
        rules.push(r);
    }
    let applying: Vec<Rule> = rules.into_iter().filter(|r| matches!(r.check, Check::Match { within: Within::Subjects, .. }) || crate::rules::applies(&r.paths, &change.paths)).collect();
    let knowledge: Vec<Knowledge> = book.knowledge.into_iter().filter(|k| crate::rules::applies(&k.paths, &change.paths)).collect();
    p.rules = applying.iter().map(|r| r.id.clone()).collect();
    p.knowledge = knowledge.iter().map(|k| k.id.clone()).collect();
    p.findings = matched(&applying, &change);
    if cfg.starter {
        p.findings.extend(removed_tests(&change));
    }
    let finish = |mut p: Proof, why: Option<&str>| {
        if let Some(why) = why {
            p.problem = Some(why.to_owned());
        }
        p.verdict = verdict(&p);
        p.stage.clear();
        p.going.clear();
        p.next.clear();
        p.finished_ms = Some(now());
        tell(&p);
        p
    };
    if p.findings.iter().any(|f| f.severity == Severity::Block) {
        return finish(p, Some("a house rule is broken: fix that first, and the reviewers look after"));
    }

    let picked = pick_scenarios(&cfg, &book.scenarios, &change, p.risky);
    let look_now = looks(&cfg, &change) && places.shots.is_some() && !resolved;
    let verify = crate::rules::at_landing(&root, &ws).verify;
    let mut commands: Vec<(String, Option<String>)> = verify.iter().map(|c| (c.clone(), None)).collect();
    commands.extend(applying.iter().filter_map(|r| match &r.check {
        Check::Run { command } => Some((command.clone(), Some(r.id.clone()))),
        _ => None,
    }));
    let lab = match &cfg.lab {
        Some(name) if !commands.is_empty() || look_now || picked.iter().any(|s| s.run.is_some()) => {
            p.stage = format!("Sending it to {name}");
            tell(&p);
            match crate::lab::Lab::open(&places.tessel_home, name, &ws, &cfg.lab_setup).await {
                Ok(l) => {
                    p.lab = Some(l.name.clone());
                    Some(l)
                }
                Err(e) => return finish(p, Some(&format!("the lab {name} couldn't take it: {e}"))),
            }
        }
        _ => None,
    };
    let trying = places.trying.take();
    let testing: Vec<Scenario> = picked.iter().filter(|s| s.run.is_none() && !resolved).take(cfg.testers).cloned().collect();
    let work = Work { backend: &backend, ws: &ws, root: &root, places: &places, ask: &ask, change: &change, cfg: &cfg, room };
    let enough = room.used < 0.95 || room.anyway;
    let (fine, passed) = tokio::sync::watch::channel(None::<bool>);
    let checking = async {
        if let Some(t) = trying
            && crate::passed::tree(&ws).await.as_deref() == Some(t.tree.as_str())
        {
            p.stage = "Waiting for the browser tests that are running already".into();
            tell(&p);
            let mut done = t.done.clone();
            let _ = tokio::time::timeout(std::time::Duration::from_secs(20 * 60), done.wait_for(|d| *d)).await;
        }
        let mut known = if lab.is_none() { crate::passed::here(&ws).await } else { None };
        if let Some(k) = known.as_mut() {
            crate::reach::settle(&ws, &verify, &change.base, k).await;
            let mine: Vec<String> = commands.iter().filter(|(_, rule)| rule.is_none()).map(|(c, _)| c.clone()).collect();
            let due = k.due(&mine);
            p.verify.extend(mine.iter().filter(|c| !due.contains(c)).map(|c| k.already(c)));
            commands.retain(|(c, rule)| rule.is_some() || due.contains(c));
        }
        let mut away = None;
        if let Some(h) = places.helpers.as_ref().filter(|_| lab.is_none()) {
            let mine: Vec<String> = commands.iter().filter(|(_, rule)| rule.is_none()).map(|(c, _)| c.clone()).collect();
            p.stage = "Finding computers for the browser tests".into();
            tell(&p);
            away = h.start(&ws, &root, &crate::land::with_installs(&cfg.verify, &mine)).await;
            if let Some(a) = away.as_mut()
                && !a.lent().await
            {
                away = None;
            }
        }
        if lab.is_none() && away.is_none() {
            p.later = places.later.iter().filter(|v| commands.iter().any(|(c, rule)| rule.is_none() && *c == v.command)).cloned().collect();
        }
        if lab.is_none() && away.is_none() && places.suites_last {
            let mine: Vec<String> = commands.iter().filter(|(_, rule)| rule.is_none()).map(|(c, _)| c.clone()).collect();
            let (now, suites) = for_the_change(&ws, &mine, &by_size(&change));
            if suites.len() < mine.len() || !p.verify.is_empty() {
                commands.extend(now.into_iter().filter(|c| !mine.contains(c)).map(|c| (c, None)));
                let known: Vec<String> = p.later.iter().map(|v| v.command.clone()).collect();
                p.later.extend(suites.into_iter().filter(|c| !known.contains(c)).map(|command| Verified { command, ok: true, output: String::new(), ms: 0, rule: None }));
            }
        }
        commands.retain(|(command, rule)| rule.is_some() || !p.later.iter().any(|v| v.command == *command));
        if away.is_none()
            && let Some(h) = places.helpers.as_ref().filter(|_| lab.is_none())
        {
            let mine: Vec<String> = commands.iter().filter(|(_, rule)| rule.is_none()).map(|(c, _)| c.clone()).collect();
            away = h.start(&ws, &root, &mine).await;
        }
        while !commands.is_empty() {
            let away_has = |c: &str| away.as_ref().is_some_and(|a| a.has(c));
            p.going = commands.iter().filter(|(c, _)| away_has(c)).map(|(c, _)| c.clone()).collect();
            p.next = commands.iter().filter(|(c, _)| !away_has(c)).map(|(c, _)| c.clone()).collect();
            let here = commands.iter().position(|(c, rule)| rule.is_some() || away.as_ref().is_none_or(|a| !a.has(c)));
            let (at, first) = match (here, away.as_mut()) {
                (None, Some(a)) => {
                    p.stage = "Waiting for the browser tests".into();
                    tell(&p);
                    let left: Vec<String> = commands.iter().map(|(c, _)| c.clone()).collect();
                    let (c, first) = a.next(&left).await.unwrap_or_else(|| (left[0].clone(), None));
                    (left.iter().position(|x| *x == c).unwrap_or(0), first)
                }
                (at, _) => (at.unwrap_or(0), None),
            };
            let (command, rule) = commands.remove(at);
            p.stage = format!("Running {command}");
            p.next.retain(|c| *c != command);
            if !p.going.contains(&command) {
                p.going.push(command.clone());
            }
            tell(&p);
            let against = crate::surely::Against { root: &root, base: &change.base, verify: &cfg.verify };
            let (whole, parts) = away.as_ref().filter(|_| first.is_some()).map_or_else(|| (command.clone(), vec![command.clone()]), |a| a.cut_from(&command));
            let mut v = match &lab {
                Some(l) => l.run(&command, &[]).await,
                None if first.is_some() => crate::surely::after(&ws, &command, first.expect("it ran"), true, Some(&against), &change.paths).await,
                None if rule.is_none() => crate::surely::run(&ws, &command, Some(&against), &change.paths).await,
                None => run_check(&ws, &command, None).await,
            };
            v.rule = rule;
            if !v.ok && v.rule.is_none() && v.output.contains(NOT_THERE) && !verify.contains(&command) {
                continue;
            }
            fine.send_if_modified(|f| !v.ok && f.replace(false).is_none());
            commands.retain(|(c, rule)| rule.is_some() || !parts.contains(c));
            p.going.retain(|c| *c != command && !parts.contains(c));
            if v.ok && v.rule.is_none() {
                for command in parts {
                    let v = Verified { command, ..v.clone() };
                    if let Some(k) = known.as_mut() {
                        k.remember(&v);
                    }
                    p.verify.push(v);
                }
            } else {
                p.verify.push(if parts.len() > 1 { Verified { command: whole, ..v } } else { v });
            }
            tell(&p);
        }
        p.going.clear();
        if cfg.fail_before && lab.is_none() && !cfg.verify.is_empty() && p.verify.iter().all(|v| v.ok) {
            let tests: Vec<String> = change.paths.iter().filter(|x| is_test(x) && ws.join(x).is_file()).cloned().collect();
            let code = change.paths.iter().any(|x| !is_test(x) && !is_doc(x));
            if !tests.is_empty() && code {
                p.stage = "Running the new tests without the change".into();
                tell(&p);
                if let Some(due) = to_fail(&ws, &cfg.verify, &tests)
                    && let Some(v) = fail_before(&ws, &change.base, &tests, &due).await
                {
                    p.verify.push(v);
                    tell(&p);
                }
            } else if tests.is_empty() && code && !adds_inline_tests(&change.diff) {
                p.findings.push(Finding {
                    lens: "tests".into(),
                    rule: None,
                    file: None,
                    line: None,
                    severity: Severity::Warn,
                    title: "No test in this change".into(),
                    why: "Nothing shows it works or keeps it working: add a test that fails without the change and passes with it.".into(),
                    confirmed: None,
                });
            }
        }
        for (folder, aws, aroot) in &places.also {
            for command in crate::rules::at_landing(aroot, aws).verify {
                p.stage = format!("Running {command} in {folder}");
                tell(&p);
                let mut v = run_check(aws, &command, None).await;
                v.command = format!("{folder}: {command}");
                p.verify.push(v);
                tell(&p);
            }
        }
        for sc in picked.iter().filter(|s| s.run.is_some()) {
            let command = sc.run.clone().unwrap_or_default();
            p.stage = format!("Trying {}", sc.title);
            tell(&p);
            let v = match &lab {
                Some(l) => l.run(&command, &[]).await,
                None => run_check(&ws, &command, None).await,
            };
            p.tried.push(scripted(sc, v));
            tell(&p);
        }
        if look_now && !p.verify.iter().any(|v| !v.ok) {
            let dir = places.shots.clone().unwrap_or_default();
            p.stage = "Taking screenshots".into();
            tell(&p);
            let (shots, failed) = take_shots(lab.as_ref(), &ws, &cfg.look, &dir, places.port, &places.pages).await;
            p.verify.extend(failed);
            p.shots = shots.iter().map(|s| s.to_string_lossy().into_owned()).collect();
            tell(&p);
        }
        if let Some(l) = &lab {
            l.close().await;
        }
        let ok = !p.verify.iter().any(|v| !v.ok) && !p.tried.iter().any(|t| !t.ok);
        fine.send_replace(Some(ok));
        if !ok || !enough {
            return (ok, Part::default());
        }
        p.stage = "Using it and reviewing it".into();
        tell(&p);
        (ok, use_it(&work, &applying, &testing, p.shots.iter().map(PathBuf::from).collect()).await)
    };
    let reading = async {
        if !enough {
            return None;
        }
        let mut passed = passed;
        let known = tokio::time::timeout(std::time::Duration::from_millis(places.patience_ms), passed.wait_for(Option::is_some)).await.ok().and_then(|r| r.ok().and_then(|v| *v));
        if known == Some(false) {
            return None;
        }
        Some(read_it(&Work { change: unread.as_ref().unwrap_or(&change), ..work }, &applying, &knowledge, &book.guidance).await)
    };
    let ((ok, used), read) = tokio::join!(checking, reading);
    if !enough && ok {
        p.skipped = true;
        return finish(p, Some(&format!("reviewers skipped: your usage limit is at {:.0}%", room.used * 100.0)));
    }
    let why = match (ok, &read) {
        (true, _) => None,
        (false, Some(_)) => Some("a check failed. What the reviewers found is here too: fix both in one go"),
        (false, None) => Some("a check failed: fix that first, and the reviewers look after"),
    };
    let read = read.unwrap_or_default();
    for part in [used, read] {
        p.cost_usd += part.cost;
        p.tokens.add(&part.tokens);
        p.tried.extend(part.tried);
        p.findings.extend(part.found);
        p.reviewers.extend(part.reviewers);
        if !part.shots.is_empty() {
            p.shots = part.shots.iter().map(|s| s.to_string_lossy().into_owned()).collect();
        }
    }
    if let Some(e) = p.reviewers.iter().find(|r| r.lens == "look").and_then(|r| r.error.clone()) {
        p.findings.push(Finding { lens: "look".into(), rule: None, file: None, line: None, severity: Severity::Warn, title: "Not every screen was judged".into(), why: e, confirmed: None });
    }
    if resolved && p.shots.is_empty() {
        p.shots = places.shots.as_deref().map(collect_shots).unwrap_or_default().iter().map(|s| s.to_string_lossy().into_owned()).collect();
    }
    if ok && p.shots.is_empty() && !resolved && !places.shots.as_deref().is_some_and(own_pictures) && crate::tryout::visible(&ws, &change.paths) {
        p.findings.push(unseen(places.strict, &p.tried));
    }
    p.findings.sort_by_key(|f| (f.confirmed == Some(false), f.severity != Severity::Block, f.severity != Severity::Warn));
    finish(p, why)
}

struct Work<'a> {
    backend: &'a Arc<dyn Backend>,
    ws: &'a Path,
    root: &'a Path,
    places: &'a Places,
    ask: &'a Ask,
    change: &'a Change,
    cfg: &'a crate::rules::Config,
    room: Room,
}

#[derive(Default)]
struct Part {
    tried: Vec<Tried>,
    found: Vec<Finding>,
    reviewers: Vec<Reviewer>,
    shots: Vec<PathBuf>,
    cost: f64,
    tokens: tessel_proto::TurnUsage,
}

fn unseen(strict: bool, tried: &[Tried]) -> Finding {
    let missing = tried.iter().find(|t| t.broken && !t.said.is_empty()).map(|t| format!(" The tester said: {}", t.said)).unwrap_or_default();
    Finding {
        lens: "look".into(),
        rule: None,
        file: None,
        line: None,
        severity: if strict { Severity::Block } else { Severity::Note },
        title: "Nobody could look at this change".into(),
        why: format!("It changes something people see, but there's no screenshot of it running. Make it start with one command, say which in the README, and set `look` under [proof] in .tessel/settings.toml to a command that saves screenshots into $TESSEL_SHOTS.{missing}"),
        confirmed: None,
    }
}

fn judge(role: &str, cfg: &crate::rules::Config, otherwise: &str) -> String {
    match cfg.model.as_str() {
        "auto" | "haiku" if !role.is_empty() => role.to_owned(),
        "auto" | "haiku" => otherwise.to_owned(),
        other => other.to_owned(),
    }
}

async fn use_it(w: &Work<'_>, applying: &[Rule], testing: &[Scenario], mut shots: Vec<PathBuf>) -> Part {
    let mut out = Part::default();
    let places = w.places;
    let mut items = places.accept.clone();
    if places.strict && places.screen && shots.is_empty() && !items.iter().any(|a| a.needs.iter().any(|n| n == "screen")) && crate::tryout::visible(w.ws, &w.change.paths) {
        items.push(crate::tryout::eyes());
    }
    let model = judge(&places.test_model, w.cfg, tessel_proto::MEDIUM);
    if !items.is_empty() {
        let dir = places.shots.clone().unwrap_or_else(|| w.ws.join(".tessel/shots"));
        if shots.is_empty() {
            let _ = std::fs::remove_dir_all(&dir);
        }
        let _ = std::fs::create_dir_all(&dir);
        let (tried, rough, tokens, cost) = try_items(w, &items, &dir, &model).await;
        out.tried.extend(tried);
        out.found.extend(rough);
        out.tokens.add(&tokens);
        out.cost += cost;
        shots = collect_shots(&dir);
    }
    for sc in testing {
        let (t, tokens) = try_scenario(w.backend, w.ws, w.root, places, sc, w.ask, w.change, &model).await;
        out.cost += t.cost_usd;
        out.tokens.add(&tokens);
        out.tried.push(t);
    }
    let rules: Vec<&Rule> = applying.iter().filter(|r| r.check == Check::Look).collect();
    look_at(w, &shots, &rules, &mut out).await;
    out.shots = shots;
    out
}

pub async fn sort_out(backend: &Arc<dyn Backend>, ws: &Path, root: &Path, places: &Places, goal: &str, found: Vec<Finding>) -> (Vec<Finding>, f64, tessel_proto::TurnUsage) {
    let found: Vec<Finding> = found.into_iter().filter(|f| f.severity != Severity::Note).collect();
    if found.len() < 2 {
        return (found, 0.0, Default::default());
    }
    let mut job = tessel_agent::backend::Job::review(crate::tryout::sort_prompt(goal, &found), ws.to_path_buf(), &judge(&places.look_model, &crate::rules::config(root), tessel_proto::CODING));
    job.tools = String::new();
    job.system = "You turn many people's notes about an app into one short list. Be precise and brief.".into();
    job.lean = places.look_lean.clone();
    match backend.job(job).await {
        Ok(r) => (crate::tryout::sorted(&found, &r.text), r.cost_usd, r.usage),
        Err(_) => (crate::tryout::sorted(&found, ""), 0.0, Default::default()),
    }
}

pub async fn look_over(backend: &Arc<dyn Backend>, ws: &Path, root: &Path, places: &Places, goal: String, shots: &[PathBuf]) -> (Vec<Finding>, f64, tessel_proto::TurnUsage) {
    let cfg = crate::rules::config(root);
    let book = crate::rules::load_with(ws, root, None);
    let rules: Vec<&Rule> = book.rules.iter().filter(|r| r.check == Check::Look).collect();
    let (ask, change) = (Ask { goal, ..Default::default() }, Change::default());
    let work = Work { backend, ws, root, places, ask: &ask, change: &change, cfg: &cfg, room: Room::default() };
    let mut out = Part::default();
    look_at(&work, shots, &rules, &mut out).await;
    (out.found, out.cost, out.tokens)
}

async fn look_at(w: &Work<'_>, shots: &[PathBuf], rules: &[&Rule], out: &mut Part) {
    let model = judge(&w.places.look_model, w.cfg, tessel_proto::CODING);
    let ids: Vec<String> = rules.iter().map(|r| r.id.clone()).collect();
    let screens = crate::tryout::screens(shots);
    for few in screens.chunks(LOOKS_AT_ONCE) {
        let mut looking = tokio::task::JoinSet::new();
        for (name, sizes) in few {
            let others: Vec<String> = screens.iter().map(|(n, _)| n).filter(|n| *n != name).cloned().collect();
            let mut job = tessel_agent::backend::Job::review(look_prompt(w.ask, w.change, sizes, &others, rules, w.places.taste.as_deref()), w.ws.to_path_buf(), &model);
            job.tools = "Read".into();
            job.system = "You judge how software looks from screenshots, like a careful designer. Be precise and brief.".into();
            job.dirs = w.places.shots.iter().cloned().collect();
            job.lean = w.places.look_lean.clone();
            let names: Vec<String> = sizes.iter().filter_map(|s| s.file_name().map(|n| n.to_string_lossy().into_owned())).collect();
            let (backend, ids) = (w.backend.clone(), ids.clone());
            looking.spawn(async move {
                let start = Instant::now();
                let got = backend.job(job).await;
                (got, names, ids, start.elapsed().as_millis() as u64)
            });
        }
        while let Some(done) = looking.join_next().await {
            let Ok((got, names, ids, ms)) = done else { continue };
            let (cost_usd, found) = match got {
                Ok(r) => {
                    out.tokens.add(&r.usage);
                    (r.cost_usd, parse_findings(&["look".into()], &r.text, &names, &ids))
                }
                Err(e) => (0.0, Err(format!("{e:#}"))),
            };
            out.cost += cost_usd;
            let error = found.as_ref().err().cloned();
            out.found.extend(found.unwrap_or_default().into_iter().map(|f| Finding { confirmed: Some(true), ..f }));
            match out.reviewers.iter_mut().find(|r| r.lens == "look") {
                Some(r) => {
                    r.cost_usd += cost_usd;
                    r.ms = r.ms.max(ms);
                    r.error = r.error.take().or(error);
                }
                None => out.reviewers.push(Reviewer { lens: "look".into(), error, cost_usd, ms }),
            }
        }
    }
    out.found.sort_by(|a, b| (a.lens != "look", &a.file, &a.title).cmp(&(b.lens != "look", &b.file, &b.title)));
}

fn beside(shots: &Path) -> Option<PathBuf> {
    Some(shots.with_file_name(format!("{}-agent", shots.file_name()?.to_string_lossy())))
}

fn own_pictures(shots: &Path) -> bool {
    beside(shots).is_some_and(|dir| !collect_shots(&dir).is_empty())
}

fn started(shots: &Path) -> Option<tessel_proto::task::Start> {
    let own = beside(shots)?.join("start");
    tessel_proto::task::Start::read(&std::fs::read_to_string(own).ok()?)
}

async fn try_items(w: &Work<'_>, items: &[tessel_proto::task::Accept], shots: &Path, model: &str) -> (Vec<Tried>, Vec<Finding>, tessel_proto::TurnUsage, f64) {
    let start = Instant::now();
    let before = remember(w.ws).await;
    let mut env = crate::worktree::shared_build(w.ws, w.root);
    env.push(("TESSEL_SHOTS".into(), shots.to_string_lossy().into_owned()));
    let job = tessel_agent::backend::Job {
        prompt: crate::tryout::prompt(items, w.places.screen, &shots.to_string_lossy(), w.ask.task.as_deref(), started(shots).as_ref()),
        cwd: w.ws.to_path_buf(),
        model: model.to_owned(),
        tools: "Bash,Read,Grep,Glob".into(),
        system: "You test software the way the person using it would, and report exactly what you saw. You never change the project's files.".into(),
        dirs: vec![shots.to_path_buf()],
        sandbox: cfg!(target_os = "macos").then(|| crate::sandbox::tester(w.ws, w.root, &w.places.home, &w.places.tessel_home)),
        act: true,
        minutes: 25,
        env,
        lean: w.places.test_lean.clone(),
        after: None,
    };
    let got = w.backend.job(job).await;
    put_back(w.ws, &before).await;
    let ms = start.elapsed().as_millis() as u64;
    match got {
        Ok(r) => {
            let (mut tried, rough) = crate::tryout::parse(items, &r.text);
            if let Some(first) = tried.first_mut() {
                (first.ms, first.cost_usd) = (ms, r.cost_usd);
            }
            (tried, rough, r.usage, r.cost_usd)
        }
        Err(e) => (items.iter().map(|a| crate::tryout::untold(a, &format!("the tester couldn't finish: {e:#}"))).collect(), Vec::new(), tessel_proto::TurnUsage::default(), 0.0),
    }
}

async fn read_it(w: &Work<'_>, applying: &[Rule], knowledge: &[Knowledge], guidance: &[String]) -> Part {
    let mut out = Part::default();
    let (places, cfg, change) = (w.places, w.cfg, w.change);
    let judged = applying.iter().any(|r| r.check == Check::Judge);
    let calls = match places.focus.as_ref().filter(|f| !f.is_empty()) {
        Some(f) => vec![f.clone()],
        None => panel(cfg, change, judged),
    };
    let chosen = if cfg.model == "auto" && !places.check_model.is_empty() { places.check_model.clone() } else { cfg.model.clone() };
    let model = match chosen.as_str() {
        "haiku" | "sonnet" | "opus" | "auto" | tessel_proto::MEDIUM | tessel_proto::CODING => model_for(&chosen, w.room).to_owned(),
        custom => custom.to_owned(),
    };
    let order: Vec<String> = calls.iter().flatten().cloned().collect();
    let rule_ids: Vec<String> = applying.iter().map(|r| r.id.clone()).collect();
    let know_refs: Vec<&Knowledge> = knowledge.iter().collect();
    let context = review_context(w.ask, change, &know_refs, guidance, places.diff_cap());
    let mut panel = Briefed { backend: w.backend.clone(), ws: w.ws.to_path_buf(), model, lean: places.check_lean.clone(), context, heard: None };
    if calls.len() > 1 {
        panel.hear(&mut out).await;
    }
    let mut reviewers = tokio::task::JoinSet::new();
    for lenses in calls {
        let rule_refs: Vec<&Rule> = applying
            .iter()
            .filter(|r| lenses.iter().any(|l| l == "rules") || (r.check == Check::Judge && r.severity == Severity::Block && lenses.iter().any(|l| l == "security")))
            .collect();
        let what = review_prompt(&lenses, &rule_refs);
        let (panel, changed, ids) = (panel.clone(), change.paths.clone(), rule_ids.clone());
        reviewers.spawn(async move {
            let start = Instant::now();
            let got = panel.ask(what).await;
            let ms = start.elapsed().as_millis() as u64;
            let lens = lenses.join(" · ");
            match got {
                Ok(r) => match parse_findings(&lenses, &r.text, &changed, &ids) {
                    Ok(f) => (Reviewer { lens, error: None, cost_usd: r.cost_usd, ms }, f, r.usage),
                    Err(e) => (Reviewer { lens, error: Some(e), cost_usd: r.cost_usd, ms }, Vec::new(), r.usage),
                },
                Err(e) => (Reviewer { lens, error: Some(format!("{e:#}")), cost_usd: 0.0, ms }, Vec::new(), tessel_proto::TurnUsage::default()),
            }
        });
    }
    let mut found = Vec::new();
    while let Some(done) = reviewers.join_next().await {
        if let Ok((r, f, used)) = done {
            out.cost += r.cost_usd;
            out.tokens.add(&used);
            out.reviewers.push(r);
            found.extend(f);
        }
    }
    let at = |lens: &str| order.iter().position(|l| lens.starts_with(l.as_str()));
    out.reviewers.sort_by_key(|r| at(&r.lens));
    found.sort_by_key(|f| (at(&f.lens), f.file.clone(), f.line));
    let mut found = merged(found);
    let weighty: Vec<usize> = found.iter().enumerate().filter(|(_, f)| f.severity != Severity::Note).map(|(i, _)| i).collect();
    if !weighty.is_empty() {
        let start = Instant::now();
        let mut checking: Vec<Finding> = weighty.iter().map(|&i| found[i].clone()).collect();
        match panel.ask(recheck_prompt(&checking)).await {
            Ok(r) => {
                out.tokens.add(&r.usage);
                apply_recheck(&mut checking, &r.text);
                for (k, &i) in weighty.iter().enumerate() {
                    found[i].confirmed = checking[k].confirmed;
                }
                out.cost += r.cost_usd;
                out.reviewers.push(Reviewer { lens: "recheck".into(), error: None, cost_usd: r.cost_usd, ms: start.elapsed().as_millis() as u64 });
            }
            Err(e) => out.reviewers.push(Reviewer { lens: "recheck".into(), error: Some(format!("{e:#}")), cost_usd: 0.0, ms: start.elapsed().as_millis() as u64 }),
        }
    }
    out.found = found;
    out
}

pub fn focus_after(last: &tessel_proto::proof::Proof) -> Option<Vec<String>> {
    if last.verdict != tessel_proto::proof::Verdict::Failed || last.reviewers.is_empty() {
        return None;
    }
    let mut lenses: Vec<String> = last.standing().filter(|f| f.severity == Severity::Block).map(|f| f.lens.clone()).filter(|l| crate::rules::LENSES.contains(&l.as_str())).collect();
    if !lenses.iter().any(|l| l == "correctness") {
        lenses.push("correctness".into());
    }
    lenses.sort();
    lenses.dedup();
    Some(lenses)
}

pub fn panel(cfg: &crate::rules::Config, c: &Change, judged: bool) -> Vec<Vec<String>> {
    let own = |l: &[&str]| l.iter().map(|s| (*s).to_owned()).collect::<Vec<String>>();
    if let Some(lenses) = &cfg.lenses {
        return lenses.iter().map(|l| vec![l.clone()]).collect();
    }
    let risky = crate::rules::applies(&cfg.risk, &c.paths) && !cfg.risk.is_empty();
    if risky || c.changed > 400 {
        return crate::rules::LENSES.iter().map(|l| vec![(*l).to_owned()]).collect();
    }
    let with_rules = |mut l: Vec<String>| {
        if judged {
            l.push("rules".into());
        }
        l
    };
    if c.changed > 60 || c.paths.len() > 4 {
        return vec![with_rules(own(&["correctness", "edge-cases", "security", "scope"]))];
    }
    vec![with_rules(own(&["correctness", "security", "scope"]))]
}

#[cfg(test)]
mod tests {

    use super::*;

    const DIFF: &str = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -10,3 +10,4 @@ fn x()\n context\n-old\n+let key = \"AKIAABCDEFGHIJKLMNOP\";\n+    it.only(\"x\")\n context\n";

    #[test]
    fn a_step_is_checked_by_the_quick_checks_and_its_own_specs_and_the_suites_wait() {
        let ws = Path::new("/nowhere");
        let verify = ["pnpm lint", "pnpm --filter ui test", "PORT=${P:-1} pnpm --filter ui-docs test:e2e", "LOOK=off pnpm --filter frontend test:look"].map(str::to_owned);
        let paths = |p: &[&str]| p.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>();
        let (now, later) = for_the_change(ws, &verify, &paths(&["apps/ui-docs/tests/motion.spec.ts", "apps/ui-docs/src/a.svelte", "packages/ui/test/motion.test.ts"]));
        assert_eq!(now, ["pnpm lint", "pnpm --filter ui test", "PORT=${P:-1} pnpm --filter ui-docs test:e2e 'motion.spec.ts'"]);
        assert_eq!(later, verify[2..]);
        assert_eq!(for_the_change(ws, &verify, &paths(&["src/a.rs"])).0, verify[..2]);
        assert_eq!(for_the_change(ws, &verify[..2], &[]), (verify[..2].to_vec(), vec![]));
        let one = ["cd web && npx playwright test".to_owned()];
        assert_eq!(for_the_change(ws, &one, &paths(&["web/tests/a.spec.ts", "other/b.spec.ts"])).0, ["cd web && npx playwright test 'a.spec.ts'"]);
    }

    #[test]
    fn a_change_that_touches_every_spec_doesnt_run_the_whole_suite_early() {
        let file = |name: &str, lines: usize| format!("diff --git a/{name} b/{name}\n@@ -1 +1 @@\n{}", "+x\n".repeat(lines));
        let names: Vec<String> = (0..12).map(|i| format!("web/tests/s{i}.spec.ts")).chain(["web/e2e/s11.spec.ts".to_owned()]).collect();
        let c = Change { diff: names.iter().enumerate().map(|(i, n)| file(n, i + 1)).collect(), paths: names, ..Default::default() };
        let (now, later) = for_the_change(Path::new("/nowhere"), &["cd web && npx playwright test".to_owned()], &by_size(&c));
        assert_eq!(now, ["cd web && npx playwright test 's11.spec.ts' 's10.spec.ts' 's9.spec.ts' 's8.spec.ts' 's7.spec.ts' 's6.spec.ts' 's5.spec.ts' 's4.spec.ts'"], "what changed most, each once");
        assert_eq!(later.len(), 1, "all of it still runs before it lands");
    }

    #[tokio::test]
    async fn a_quick_check_stops_at_its_limit_with_everything_it_started_and_says_what_it_left_out() {
        let d = tempfile::tempdir().unwrap();
        let ws = d.path();
        std::fs::create_dir_all(ws.join(".tessel")).unwrap();
        std::fs::write(ws.join(".tessel/settings.toml"), "[proof]\nverify = [\"true\", \"sh slow.sh\", \"echo never\"]\n").unwrap();
        std::fs::write(ws.join("slow.sh"), "(sleep 2; touch late) &\nsleep 30\n").unwrap();
        for a in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["config", "commit.gpgsign", "false"], &["add", "-A"], &["commit", "-qm", "feat: start"], &["checkout", "-qb", "work"]] {
            crate::board::git(ws, a).unwrap();
        }
        std::fs::write(ws.join("a.rs"), "x\n").unwrap();
        let began = Instant::now();
        let p = so_far(ws, ws, false, 0, std::time::Duration::from_millis(700), true).await;
        assert!(began.elapsed().as_secs() < 5);
        assert_eq!(p.verify.iter().map(|v| (v.command.as_str(), v.ok)).collect::<Vec<_>>(), [("true", true)]);
        assert_eq!(p.later.iter().map(|v| v.command.as_str()).collect::<Vec<_>>(), ["sh slow.sh", "echo never"]);
        assert!(p.so_far().contains("sh slow.sh (didn't fit in a quick check: tessel runs it after you stop)"), "{}", p.so_far());
        tokio::time::sleep(std::time::Duration::from_millis(2200)).await;
        assert!(!ws.join("late").exists(), "nothing it started goes on without it");
    }

    #[test]
    fn pictures_the_builder_took_mean_somebody_could_look() {
        let dir = tempfile::tempdir().unwrap();
        let shots = dir.path().join("s1");
        assert!(!own_pictures(&shots));
        std::fs::create_dir_all(dir.path().join("s1-agent")).unwrap();
        std::fs::write(dir.path().join("s1-agent/menu.png"), "x").unwrap();
        assert!(own_pictures(&shots));
    }

    #[test]
    fn the_eyes_are_told_the_task_and_each_pictures_real_size() {
        let shot = std::env::temp_dir().join(format!("tessel-size-{}@1440.png", uuid::Uuid::new_v4()));
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend(960u32.to_be_bytes());
        png.extend(700u32.to_be_bytes());
        std::fs::write(&shot, png).unwrap();
        let ask = Ask { goal: "Shell".into(), task: Some("Shell\n\nA calm window.\n- Command palette".into()), said: vec![] };
        let p = look_prompt(&ask, &Change::default(), std::slice::from_ref(&shot), &["detail-dark".into()], &[], None);
        assert!(p.contains("A calm window.") && p.contains("Command palette") && p.contains("@1440.png, 960x700: "), "{p}");
        assert!(p.contains("one of 2 screens") && p.contains("detail-dark") && p.contains("is not a problem with this screen"), "{p}");
        let _ = std::fs::remove_file(&shot);
    }

    #[test]
    fn added_lines_keep_their_line_in_the_new_file() {
        let a = added_lines(DIFF);
        assert_eq!(a[0], ("src/a.rs".into(), 11, "let key = \"AKIAABCDEFGHIJKLMNOP\";".into()));
        assert_eq!(a[1].1, 12);
    }

    #[test]
    fn match_rules_find_what_they_forbid_and_miss_what_they_require() {
        let c = Change { diff: DIFF.into(), added: added_lines(DIFF), paths: vec!["src/a.rs".into(), "Cargo.toml".into()], subjects: vec!["feat: fine".into(), "Fixed stuff".into()], ..Default::default() };
        let mut rules = crate::rules::starter();
        rules.push(crate::rules::commit_style(&["feat: a", "fix: b", "feat: c", "fix: d", "chore: e"].map(String::from)).unwrap());
        let f = matched(&rules, &c);
        let ids: Vec<(&str, Option<u32>)> = f.iter().map(|f| (f.rule.as_deref().unwrap(), f.line)).collect();
        assert!(ids.contains(&("no-secrets", Some(11))));
        assert!(ids.contains(&("no-skipped-tests", Some(12))));
        assert!(ids.contains(&("dependencies-changed", None)));
        assert!(f.iter().any(|f| f.rule.as_deref() == Some("commit-style") && f.why.contains("Fixed stuff")));
        assert!(!f.iter().any(|f| f.why.contains("feat: fine")));
    }

    #[test]
    fn stopping_what_may_be_gone_already_hides_nothing() {
        let c = |line: &str| Change { added: vec![("run.sh".into(), 1, line.into())], ..Default::default() };
        let caught = |line: &str| matched(&crate::rules::starter(), &c(line)).iter().any(|f| f.rule.as_deref() == Some("no-hidden-failures"));
        assert!(!caught(r#"for p in "${pids[@]:-}"; do kill "$p" 2>/dev/null || true; done"#));
        assert!(!caught(r#"wait "$app" 2>/dev/null || true"#));
        assert!(!caught(r#"[ -n "$w" ] || { echo "no window" >&2; kill "$app" 2>/dev/null || true; exit 1; }"#));
        assert!(caught("apt-get install -y mesa || true"));
        assert!(caught("kill $p || true; cargo build 2>/dev/null || true"));
    }

    #[test]
    fn a_reviewer_s_findings_need_a_file_and_a_known_rule() {
        let text = "I looked.\n```json\n[{\"file\":\"src/a.rs\",\"line\":11,\"severity\":\"block\",\"rule\":\"k8s\",\"title\":\"Direct update\",\"why\":\"calls Update\"},\n{\"title\":\"vague worry\",\"severity\":\"block\"},\n{\"file\":\"src/a.rs\",\"severity\":\"warn\",\"rule\":\"made-up\",\"title\":\"x\"}]\n```";
        let f = parse_findings(&["rules".into()], text, &["src/a.rs".into()], &["k8s".into()]).unwrap();
        assert_eq!(f.len(), 2, "no file, no finding");
        assert_eq!(f[0].rule.as_deref(), Some("k8s"));
        assert_eq!(f[1].rule, None, "a rule that doesn't exist isn't cited");
        assert!(parse_findings(&["x".into()], "all good!", &[], &[]).is_err());
        assert!(parse_findings(&["x".into()], "nothing\n[]", &[], &[]).unwrap().is_empty());
    }

    #[test]
    fn a_recheck_drops_what_it_refutes_and_the_verdict_follows() {
        let f = |sev: Severity| Finding { lens: "correctness".into(), rule: None, file: Some("a".into()), line: Some(1), severity: sev, title: "t".into(), why: String::new(), confirmed: None };
        let ran = vec![Reviewer { lens: "correctness".into(), error: None, cost_usd: 0.0, ms: 1 }];
        let mut p = Proof { findings: vec![f(Severity::Block), f(Severity::Warn)], reviewers: ran.clone(), ..Default::default() };
        assert_eq!(verdict(&p), Verdict::Failed);
        apply_recheck(&mut p.findings, "```json\n[{\"n\":0,\"real\":false},{\"n\":1,\"real\":true}]\n```");
        assert_eq!(verdict(&p), Verdict::Concerns, "the refuted block no longer counts");
        let mut q = Proof { findings: vec![f(Severity::Block)], reviewers: ran.clone(), ..Default::default() };
        apply_recheck(&mut q.findings, "```json\n[{\"n\":0,\"real\":true,\"severity\":\"warn\"}]\n```");
        assert_eq!((q.findings[0].severity.clone(), verdict(&q)), (Severity::Warn, Verdict::Concerns), "true but smaller is lowered, not dropped");
        apply_recheck(&mut q.findings, "```json\n[{\"n\":0,\"real\":true,\"severity\":\"block\"}]\n```");
        assert_eq!(q.findings[0].severity, Severity::Warn, "a recheck never raises one");
        p.findings[1].confirmed = Some(false);
        assert_eq!(verdict(&p), Verdict::Proven);
        p.verify.push(Verified { command: "cargo test".into(), ok: false, output: String::new(), ms: 1, rule: None });
        assert_eq!(verdict(&p), Verdict::Failed, "a failing check fails it");
        p.verify.clear();
        p.reviewers[0].error = Some("rate limited".into());
        assert_eq!(verdict(&p), Verdict::Broken, "nobody reviewed it, so it isn't proven");
        p.reviewers.clear();
        assert_eq!(verdict(&p), Verdict::Broken);
        let skipped = Proof { reviewers: ran, skipped: true, ..Default::default() };
        assert_eq!(verdict(&skipped), Verdict::Broken, "reviewers skipped for usage leave it unproven");
    }

    #[test]
    fn the_same_problem_seen_by_several_reviewers_is_one_finding() {
        let f = |lens: &str, line: u32, rule: Option<&str>, sev: Severity| Finding { lens: lens.into(), rule: rule.map(str::to_owned), file: Some("k8s/deploy.py".into()), line: Some(line), severity: sev, title: format!("{lens} says"), why: String::new(), confirmed: None };
        let m = merged(vec![
            f("rules", 10, Some("k8s"), Severity::Warn),
            f("security", 10, Some("k8s"), Severity::Block),
            f("correctness", 9, Some("k8s"), Severity::Block),
            f("correctness", 9, None, Severity::Warn),
            f("edge-cases", 9, None, Severity::Warn),
            f("scope", 30, None, Severity::Note),
        ]);
        assert_eq!(m.len(), 3);
        assert_eq!((m[0].lens.as_str(), m[0].severity.clone()), ("rules · security · correctness", Severity::Block), "the strongest word wins");
        assert_eq!(m[1].lens, "correctness · edge-cases");
    }

    #[test]
    fn the_panel_grows_with_the_change_and_its_risk() {
        let cfg = |lenses: Option<Vec<String>>| crate::rules::Config { verify: vec![], model: "auto".into(), lenses, risk: crate::rules::RISK.iter().map(|s| (*s).to_owned()).collect(), starter: true, gate: true, auto: false, look: vec![], look_paths: vec![], scenarios: crate::rules::Scenarios::Matching, testers: 3, lab: None, lab_setup: vec![], fail_before: true, regenerate: vec![], serve: None, pages: vec![] };
        let change = |changed: usize, paths: &[&str]| Change { changed, paths: paths.iter().map(|p| (*p).to_owned()).collect(), ..Default::default() };
        let small = change(12, &["src/list.rs"]);
        assert_eq!(panel(&cfg(None), &small, false), vec![vec!["correctness".to_owned(), "security".to_owned(), "scope".to_owned()]], "a small change is one reviewer, who looks at security too");
        let asked = format!("{}{}", review_context(&Ask::default(), &small, &[], &[], 1000), review_prompt(&panel(&cfg(None), &small, false)[0], &[]));
        for look in ["missing authorization", "injection", "secrets", "untrusted input", "private data", "you haven't seen it before"] {
            assert!(asked.contains(look), "{look}: {asked}");
        }
        assert_eq!(panel(&cfg(None), &small, true)[0].last().map(String::as_str), Some("rules"), "the house rules ride along when one applies");
        assert_eq!(panel(&cfg(None), &change(120, &["src/list.rs"]), false), vec![vec!["correctness".to_owned(), "edge-cases".to_owned(), "security".to_owned(), "scope".to_owned()]], "a medium change is still one reviewer, looking further");
        assert_eq!(panel(&cfg(None), &change(5, &["src/auth/session.rs"]), false).len(), 5, "anything near auth gets everyone");
        assert_eq!(panel(&cfg(None), &change(900, &["src/list.rs"]), false).len(), 5);
        assert_eq!(panel(&cfg(Some(vec!["security".into()])), &small, false), vec![vec!["security".to_owned()]], "a repository that names its lenses gets those");
        let both = vec!["correctness".to_owned(), "scope".to_owned()];
        let f = parse_findings(&both, "```json\n[{\"lens\":\"scope\",\"file\":\"a\",\"title\":\"x\"},{\"lens\":\"made-up\",\"file\":\"a\",\"title\":\"y\"}]\n```", &[], &[]).unwrap();
        assert_eq!((f[0].lens.as_str(), f[1].lens.as_str()), ("scope", "correctness"));
    }

    #[test]
    fn slow_checks_that_passed_wait_for_the_end_and_a_broken_one_never_does() {
        let ran = |c: &str, ok: bool, ms: u64| Verified { command: c.into(), ok, output: "long".into(), ms, rule: None };
        let first = Proof { verify: vec![ran("lint", true, 3_000), ran("e2e", true, 540_000), ran("docker", false, 400_000)], ..Default::default() };
        let later = slow_ones(&first, SLOW_MS);
        assert_eq!(later.iter().map(|v| (v.command.as_str(), v.output.as_str())).collect::<Vec<_>>(), [("e2e", "")]);
        let second = Proof { verify: vec![ran("lint", true, 3_000)], later, ..Default::default() };
        assert_eq!(slow_ones(&second, SLOW_MS).len(), 1, "it still waits in the round after that");
        assert!(second.report().contains("e2e (slow"), "and the reviewer is told");
    }

    #[test]
    fn a_reviewer_who_approved_it_reads_only_what_the_merge_touched() {
        let d = tempfile::tempdir().unwrap();
        let at = d.path().join("t/settled.json");
        let was = Change { diff: "diff --git a/a.rs b/a.rs\n@@ -1 +1 @@\n-x\n+y\ndiff --git a/b.rs b/b.rs\n@@ -1 +1 @@\n-x\n+y\n".into(), ..Default::default() };
        assert_eq!(since_approved(&at, &was.diff), None, "it was never approved");
        settle(&at, &was, &["b.rs".into()]);
        let merged = was.diff.replace("b.rs\n@@ -1 +1 @@\n-x\n+y", "b.rs\n@@ -1 +1 @@\n-z\n+yz");
        assert_eq!(since_approved(&at, &was.diff), None, "nothing changed since");
        assert_eq!(since_approved(&at, &merged), Some(vec!["b.rs".to_owned()]));
        assert_eq!(only_files(&merged, &["b.rs".into()]), "diff --git a/b.rs b/b.rs\n@@ -1 +1 @@\n-z\n+yz\n");
        assert_eq!(since_approved(&at, &merged.replace("a.rs\n@@ -1 +1 @@\n-x\n+y", "a.rs\n@@ -1 +1 @@\n-x\n+more")), Some(vec!["a.rs".to_owned(), "b.rs".to_owned()]), "whatever changed since is read again");
        assert_eq!(since_approved(&at, &format!("{}diff --git a/c.rs b/c.rs\n@@ -0,0 +1 @@\n+new\n", was.diff)), Some(vec!["c.rs".to_owned()]));
    }

    #[test]
    fn a_settled_conflict_is_told_from_new_work() {
        let diff = |readme: &str, code: &str| format!("diff --git a/README.md b/README.md\nindex 1..2\n--- a/README.md\n+++ b/README.md\n@@ -1 +1,2 @@\n old\n+{readme}\ndiff --git a/src/a.ts b/src/a.ts\nindex 3..4\n--- a/src/a.ts\n+++ b/src/a.ts\n@@ -9 +9,2 @@ fn\n near\n+{code}\n");
        let s = Settled { own: own_lines(&diff("mine", "let x = 1")), files: vec!["README.md".into()] };
        assert!(s.only_resolved(&diff("mine and theirs", "let x = 1").replace("@@ -9 +9,2 @@ fn\n near", "@@ -40 +40,2 @@ other\n moved")), "where it sits doesn't matter");
        assert!(!s.only_resolved(&diff("mine and theirs", "let x = 2")), "code changed too: it's read again in full");
        assert!(!s.only_resolved(&format!("{}diff --git a/new.ts b/new.ts\nnew file mode 100644\n--- /dev/null\n+++ b/new.ts\n@@ -0,0 +1 @@\n+x\n", diff("mine", "let x = 1"))));
        assert!(!Settled::default().only_resolved(&diff("a", "b")));
    }

    #[test]
    fn only_a_change_to_what_the_app_does_is_tried_by_hand() {
        let at = |p: &[&str]| behaves(&p.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>());
        assert!(!at(&["scripts/look/index.mjs", "scripts/look/screens/shell.json", "README.md", "src/a.test.ts"]));
        assert!(at(&["scripts/look/index.mjs", "src/routes/+page.svelte"]) && at(&["packages/ui/scripts/x.mjs"]));
    }

    #[tokio::test]
    async fn a_step_moved_onto_a_shared_branch_is_only_its_own_work() {
        let dir = std::env::temp_dir().join(format!("tessel-shared-{}", uuid::Uuid::new_v4()));
        let (origin, ws) = (dir.join("origin.git"), dir.join("ws"));
        std::fs::create_dir_all(&ws).unwrap();
        let run = |at: &Path, args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(at).args(args).output().unwrap().status.success(), "{args:?}");
        run(&dir, &["init", "-q", "--bare", "-b", "main", origin.to_str().unwrap()]);
        for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["remote", "add", "origin", origin.to_str().unwrap()]] {
            run(&ws, args);
        }
        let save = |name: &str| {
            std::fs::write(ws.join(name), "x\n").unwrap();
            run(&ws, &["add", "-A"]);
            run(&ws, &["commit", "-q", "-m", "feat: x"]);
        };
        save("start.txt");
        run(&ws, &["push", "-q", "-u", "origin", "main"]);
        run(&ws, &["push", "-q", "origin", "main:feat/ui"]);
        run(&ws, &["checkout", "-q", "-b", "tessel/t1", "--track", "origin/feat/ui"]);
        run(&ws, &["update-ref", "refs/tessel/base/tessel/t1", "HEAD"]);
        run(&ws, &["checkout", "-q", "-b", "other"]);
        save("theirs.txt");
        run(&ws, &["push", "-q", "origin", "other:feat/ui"]);
        run(&ws, &["checkout", "-q", "tessel/t1"]);
        save("mine.txt");
        run(&ws, &["fetch", "-q", "origin"]);
        run(&ws, &["rebase", "-q", "origin/feat/ui"]);
        assert_eq!(change(&ws).await.unwrap().paths, ["mine.txt"], "what others landed there isn't this step's");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_reviewer_s_model_follows_the_change_and_how_much_is_left() {
        let free = Room::default();
        assert_eq!(model_for("auto", free), tessel_proto::MEDIUM, "no change is small enough to be reviewed by the smallest model");
        assert_eq!(model_for("opus", free), tessel_proto::CODING, "a repository that asks for one gets it");
        assert_eq!(model_for("haiku", free), "haiku");
        let tight = Room { used: 0.85, anyway: false };
        assert_eq!(model_for("opus", tight), tessel_proto::MEDIUM, "near the limit it steps down, never below sonnet");
        assert_eq!(model_for("auto", tight), tessel_proto::MEDIUM);
        assert_eq!(model_for("opus", Room { anyway: true, ..tight }), tessel_proto::CODING);
        let w = |name: &str, used: f64, resets_at: Option<i64>| tessel_proto::UsageWindow { name: name.into(), used, resets_at, status: String::new() };
        assert_eq!(room(&[w("five_hour", 0.4, Some(100)), w("seven_day", 0.9, Some(50))], 60, false).used, 0.4, "a window that has started over doesn't count");
    }

    #[tokio::test]
    async fn a_change_is_only_what_was_done_since_its_workspace_started_even_when_the_local_main_is_stale() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir_all(&root).unwrap();
        let sh = |at: &Path, args: &[&str]| {
            let o = std::process::Command::new("git").arg("-C").arg(at).args(args).output().unwrap();
            assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
        };
        for a in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"]] {
            sh(&root, a);
        }
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        sh(&root, &["add", "-A"]);
        sh(&root, &["commit", "-q", "-m", "start"]);
        sh(&root, &["checkout", "-q", "-b", "feature"]);
        for n in 0..3 {
            std::fs::write(root.join(format!("old{n}.txt")), "AKIAABCDEFGHIJKLMNOP\n").unwrap();
            sh(&root, &["add", "-A"]);
            sh(&root, &["commit", "-q", "-m", &format!("Someone else's work {n}")]);
        }
        let spec = tessel_proto::WorktreeSpec { base: Some("feature".into()), name: Some("task".into()), ..Default::default() };
        let made = crate::worktree::create(root.to_str().unwrap(), &spec, &dir.path().join("wts"), "task").await.unwrap();
        let ws = PathBuf::from(&made.path);
        std::fs::write(ws.join("mine.txt"), "mine\n").unwrap();
        sh(&ws, &["add", "-A"]);
        sh(&ws, &["commit", "-q", "-m", "fix: mine"]);
        let c = change(&ws).await.unwrap();
        assert_eq!(c.paths, vec!["mine.txt".to_owned()], "not the 3 commits the stale main is missing");
        assert_eq!(c.subjects, vec!["fix: mine".to_owned()]);
    }

    #[tokio::test]
    async fn what_a_tester_changes_is_put_back_and_the_agent_s_own_work_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();
        let sh = |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(ws).args(args).status().unwrap().success());
        for a in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"]] {
            sh(a);
        }
        std::fs::write(ws.join("a.txt"), "one\n").unwrap();
        std::fs::write(ws.join("b.txt"), "b\n").unwrap();
        sh(&["add", "-A"]);
        sh(&["commit", "-q", "-m", "start"]);
        std::fs::write(ws.join("a.txt"), "agent's work\n").unwrap();
        std::fs::write(ws.join("new.txt"), "agent's new file\n").unwrap();
        let before = remember(ws).await;
        std::fs::write(ws.join("a.txt"), "tester scribbled\n").unwrap();
        std::fs::write(ws.join("b.txt"), "tester scribbled\n").unwrap();
        std::fs::write(ws.join("junk.log"), "tester's\n").unwrap();
        put_back(ws, &before).await;
        assert_eq!(std::fs::read_to_string(ws.join("a.txt")).unwrap(), "agent's work\n");
        assert_eq!(std::fs::read_to_string(ws.join("b.txt")).unwrap(), "b\n");
        assert_eq!(std::fs::read_to_string(ws.join("new.txt")).unwrap(), "agent's new file\n");
        assert!(!ws.join("junk.log").exists());
    }

    #[tokio::test]
    async fn a_worktree_of_a_rust_repository_builds_into_the_main_checkout_s_target_not_a_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let (root, ws) = (dir.path().join("root"), dir.path().join("ws"));
        std::fs::create_dir_all(&root).unwrap();
        let sh = |at: &Path, args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(at).args(args).status().unwrap().success());
        for a in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"]] {
            sh(&root, a);
        }
        std::fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
        sh(&root, &["add", "-A"]);
        sh(&root, &["commit", "-q", "-m", "start"]);
        sh(&root, &["worktree", "add", "-q", "-b", "t", ws.to_str().unwrap()]);
        let target = std::fs::canonicalize(&root).unwrap().join("target");
        let check = format!("test \"$CARGO_TARGET_DIR\" = '{}'", target.display());
        assert!(run_check(&ws, &check, None).await.ok, "a task's worktree shares it");
        assert!(run_check(&root, "test -z \"$CARGO_TARGET_DIR\"", None).await.ok, "the main checkout keeps its own as usual");
        std::fs::create_dir_all(ws.join(".tessel")).unwrap();
        std::fs::write(ws.join(".tessel/settings.toml"), "[factory]\nshare_build = false\n").unwrap();
        assert!(run_check(&ws, "test -z \"$CARGO_TARGET_DIR\"", None).await.ok, "a repository can say no");
    }

    #[test]
    fn free_scripts_always_run_and_testers_only_where_the_change_reaches() {
        let sc = |id: &str, paths: &[&str], run: Option<&str>| Scenario { id: id.into(), title: id.into(), path: String::new(), paths: paths.iter().map(|p| (*p).to_owned()).collect(), run: run.map(str::to_owned), body: "x".into(), holdout: false };
        let all = vec![sc("script", &[], Some("true")), sc("checkout", &["shop/**"], None), sc("anything", &[], None), sc("admin", &["admin/**"], None)];
        let mut cfg = crate::rules::config(Path::new("/nowhere"));
        let ids = |cfg: &crate::rules::Config, c: &Change, risky: bool| pick_scenarios(cfg, &all, c, risky).into_iter().map(|s| s.id).collect::<Vec<_>>();
        let small = Change { changed: 10, paths: vec!["shop/cart.rs".into()], ..Default::default() };
        assert_eq!(ids(&cfg, &small, false), vec!["script", "checkout"]);
        assert_eq!(ids(&cfg, &small, true), vec!["script", "checkout", "anything"], "near auth, the general ones too");
        assert_eq!(ids(&cfg, &Change { changed: 200, ..small.clone() }, false), vec!["script", "checkout", "anything"]);
        cfg.scenarios = crate::rules::Scenarios::Never;
        assert!(ids(&cfg, &small, true).is_empty());
        cfg.scenarios = crate::rules::Scenarios::Always;
        assert_eq!(ids(&cfg, &small, false).len(), 4);
        cfg.look = vec!["shots".into()];
        cfg.look_paths = vec!["ui/**".into()];
        assert!(!looks(&cfg, &small) && looks(&cfg, &Change { paths: vec!["ui/board.rs".into()], ..small }));
    }

    #[test]
    fn the_pages_an_agent_names_are_read_and_nothing_else() {
        assert_eq!(pages_said("Done.\nPages: /projects, `/settings/billing`\nRoot cause: x"), ["/projects", "/settings/billing"]);
        assert_eq!(pages_said("Pages: /a; rm -rf /, https://evil, /b"), ["/", "/b"], "only plain paths survive, never shell");
        assert!(pages_said("no pages").is_empty());
    }

    #[tokio::test]
    async fn a_dev_server_is_started_screenshotted_at_both_widths_and_stopped() {
        let ws = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let shots = tempfile::tempdir().unwrap();
        std::fs::write(ws.path().join("index.html"), "<h1>hi</h1>").unwrap();
        let npx = bin.path().join("npx");
        std::fs::write(&npx, "#!/bin/sh\nfor a; do last=$a; done\ncase \"$*\" in *screenshot*) curl -sf \"$(echo \"$@\" | awk '{print $(NF-1)}')\" > /dev/null && echo png > \"$last\";; esac\n").unwrap();
        std::process::Command::new("chmod").args(["+x", &npx.to_string_lossy()]).status().unwrap();
        let script = crate::rules::page_shots("python3 -m http.server $PORT --bind 127.0.0.1", "/", &["/".into(), "/index.html".into()]);
        let path = format!("{}:{}", bin.path().display(), std::env::var("PATH").unwrap_or_default());
        let port = (40000 + std::process::id() % 2000).to_string();
        let shots_dir = shots.path().to_string_lossy().into_owned();
        let v = run_with(ws.path(), &script, None, &[("PATH", &path), ("TESSEL_PORT", &port), ("TESSEL_SHOTS", &shots_dir), ("TESSEL_PAGES", "/index.html?x=1")]).await;
        assert!(v.ok, "{}", v.output);
        let mut names: Vec<String> = collect_shots(shots.path()).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names, ["home-desktop.png", "home-mobile.png", "index-html-desktop.png", "index-html-mobile.png", "index-html-x-1-desktop.png", "index-html-x-1-mobile.png"]);
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let up = std::process::Command::new("curl").args(["-sf", &format!("http://127.0.0.1:{port}/")]).output().unwrap();
        assert!(!up.status.success(), "the dev server was stopped after");
    }

    #[test]
    fn tests_and_docs_are_told_apart_from_code() {
        for t in ["src/cart_test.go", "web/cart.test.ts", "tests/daemon.rs", "app/__tests__/a.js", "test_cart.py", "spec/models/user_spec.rb", "src/CartTest.java"] {
            assert!(is_test(t), "{t}");
        }
        for c in ["src/cart.go", "src/attest.rs", "contest/main.py", "README.md"] {
            assert!(!is_test(c), "{c}");
        }
        assert!(is_doc("docs/operate.md") && is_doc("apps/docs/src/a.mdx") && !is_doc("src/doc.rs"));
        assert!(adds_inline_tests("+    #[tokio::test]\n+    async fn x() {}"));
    }

    #[test]
    fn only_the_new_tests_run_without_the_change() {
        let d = tempfile::tempdir().unwrap();
        let of = |v: &[&str], t: &[&str]| {
            let own = |l: &[&str]| l.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
            to_fail(d.path(), &own(v), &own(t))
        };
        let all = ["pnpm install", "pnpm test", "npx playwright test"];
        let narrow = of(&all, &["tests/menu.spec.ts", "tests/look/menu.png"]).unwrap();
        assert_eq!(narrow[..2], ["pnpm install", "pnpm test"]);
        assert!(narrow.len() == 3 && narrow[2].contains("menu.spec.ts"), "{narrow:?}");
        assert_eq!(of(&all, &["src/menu.test.ts"]).unwrap(), ["pnpm install", "pnpm test"]);
        assert_eq!(of(&all, &["tests/helpers.ts"]).unwrap(), all, "when it can't be told which tests these are, all of them run");
        assert_eq!(of(&["cargo test"], &["tests/daemon.rs"]).unwrap(), ["cargo test"]);
        assert_eq!(of(&all, &["tests/look/menu.png"]), None, "a new picture isn't a test");
    }

    #[tokio::test]
    async fn a_test_that_passes_without_the_change_doesn_t_count() {
        let repo = tempfile::tempdir().unwrap();
        let r = repo.path();
        let sh = |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(r).args(args).status().unwrap().success());
        for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"]] {
            sh(args);
        }
        std::fs::write(r.join("value"), "1\n").unwrap();
        sh(&["add", "-A"]);
        sh(&["commit", "-q", "-m", "feat: start"]);
        let base = String::from_utf8(std::process::Command::new("git").arg("-C").arg(r).args(["rev-parse", "HEAD"]).output().unwrap().stdout).unwrap().trim().to_owned();
        std::fs::create_dir_all(r.join("tests")).unwrap();
        std::fs::write(r.join("value"), "2\n").unwrap();
        std::fs::write(r.join("tests/real.sh"), "grep -q 2 value\n").unwrap();
        let real = fail_before(r, &base, &["tests/real.sh".into()], &["sh tests/real.sh".into()]).await.unwrap();
        assert!(real.ok, "it fails on the base, where value is still 1: {}", real.output);
        std::fs::write(r.join("tests/hollow.sh"), "true\n").unwrap();
        let hollow = fail_before(r, &base, &["tests/hollow.sh".into()], &["sh tests/hollow.sh".into()]).await.unwrap();
        assert!(!hollow.ok && hollow.output.contains("don't test this change"));
        let worktrees = String::from_utf8(std::process::Command::new("git").arg("-C").arg(r).args(["worktree", "list"]).output().unwrap().stdout).unwrap();
        assert_eq!(worktrees.lines().count(), 1, "the scratch checkout is gone: {worktrees}");
    }

    #[test]
    fn a_tester_s_answer_is_passed_failed_or_couldn_t_tell() {
        let sc = Scenario { id: "pay".into(), title: "Pay".into(), path: String::new(), paths: vec![], run: None, body: String::new(), holdout: true };
        let t = parse_tried(&sc, "did it\n```json\n{\"passed\": false, \"said\": \"500\"}\n```", 0.02, 9);
        assert!(!t.ok && !t.broken && t.said == "500" && t.holdout);
        assert!(parse_tried(&sc, "```json\n{\"passed\": true, \"said\": \"ok\"}\n```", 0.0, 1).ok);
        let unsure = parse_tried(&sc, "```json\n{\"passed\": null, \"said\": \"no network\"}\n```", 0.0, 1);
        assert!(!unsure.ok && unsure.broken);
        let p = Proof { tried: vec![unsure], reviewers: vec![Reviewer { lens: "correctness".into(), error: None, cost_usd: 0.0, ms: 1 }], ..Default::default() };
        assert_eq!(verdict(&p), Verdict::Concerns, "couldn't tell isn't a failure, but it isn't proven either");
        assert!(tester_prompt(&sc, &Ask { goal: "add coupons".into(), ..Default::default() }, &Change::default()).contains("Don't edit, commit or delete"));
        assert!(tester_prompt(&sc, &Ask { goal: "add coupons".into(), ..Default::default() }, &Change::default()).contains(crate::tryout::NOT_YOURS));
    }

    #[test]
    fn another_repository_s_change_joins_under_its_folder() {
        let mut c = Change { diff: DIFF.into(), added: added_lines(DIFF), paths: vec!["src/a.rs".into()], changed: 2, ..Default::default() };
        let other = Change { diff: DIFF.into(), added: added_lines(DIFF), paths: vec!["src/a.rs".into()], changed: 2, ..Default::default() };
        c.absorb(other, "kubeops");
        assert!(c.diff.contains("diff --git a/kubeops/src/a.rs b/kubeops/src/a.rs") && c.diff.contains("+++ b/kubeops/src/a.rs"));
        assert_eq!(c.paths, vec!["src/a.rs".to_owned(), "kubeops/src/a.rs".to_owned()]);
        assert_eq!(c.added.last().map(|a| a.0.as_str()), Some("kubeops/src/a.rs"));
        assert_eq!(c.changed, 4);
    }

    #[test]
    fn deleting_tests_is_caught_and_moving_them_is_not() {
        let gone = "diff --git a/test/a.test.ts b/test/a.test.ts\n--- a/test/a.test.ts\n+++ b/test/a.test.ts\n@@ -1,3 +1,1 @@\n-it('fails on main', () => {\n-  expect(x).toBe(1)\n-})\n";
        let c = Change { diff: gone.into(), ..Default::default() };
        let f = removed_tests(&c);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].severity, Severity::Block);
        let moved = "diff --git a/test/a.test.ts b/test/a.test.ts\n--- a/test/a.test.ts\n+++ b/test/a.test.ts\n@@ -1,1 +1,1 @@\n-it('old name', () => {})\n+it('new name', () => {})\n";
        assert!(removed_tests(&Change { diff: moved.into(), ..Default::default() }).is_empty(), "a renamed test isn't a deleted one");
        let across = "diff --git a/crates/app/src/sidebar.rs b/crates/app/src/sidebar.rs\n--- a/crates/app/src/sidebar.rs\n+++ b/crates/app/src/sidebar.rs\n@@ -1,9 +1,1 @@\n-    #[test]\n-    fn counts_follow_the_store() {}\n-    #[test]\n-    fn hidden_kinds_stay_hidden() {}\n+pub use ui_model::sidebar::*;\ndiff --git a/crates/ui-model/src/sidebar.rs b/crates/ui-model/src/sidebar.rs\n--- /dev/null\n+++ b/crates/ui-model/src/sidebar.rs\n@@ -0,0 +1,4 @@\n+    #[test]\n+    fn counts_follow_the_store() {}\n+    #[test]\n+    fn hidden_kinds_stay_hidden() {}\n";
        assert!(removed_tests(&Change { diff: across.into(), ..Default::default() }).is_empty(), "tests moved to another crate weren't removed");
        let swapped = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,2 +0,0 @@\n-    #[test]\n-    fn fails_on_main() {}\ndiff --git a/src/b.rs b/src/b.rs\n--- a/src/b.rs\n+++ b/src/b.rs\n@@ -0,0 +1,2 @@\n+    #[test]\n+    fn always_passes() {}\n";
        let f = removed_tests(&Change { diff: swapped.into(), ..Default::default() });
        assert_eq!(f.iter().map(|f| f.file.clone().unwrap_or_default()).collect::<Vec<_>>(), ["src/a.rs"], "deleting one test and adding another elsewhere is still a deletion");
    }

    #[test]
    fn generated_files_keep_the_comments_their_tools_write() {
        let diff = "diff --git a/prisma/migrations/2026_x/migration.sql b/prisma/migrations/2026_x/migration.sql\n--- a/prisma/migrations/2026_x/migration.sql\n+++ b/prisma/migrations/2026_x/migration.sql\n@@ -0,0 +1,2 @@\n+-- AlterTable\n+ALTER TABLE x ADD y int;\ndiff --git a/src/q.sql b/src/q.sql\n--- a/src/q.sql\n+++ b/src/q.sql\n@@ -0,0 +1 @@\n+-- mine\n";
        let c = Change { diff: diff.into(), added: added_lines(diff), paths: vec!["prisma/migrations/2026_x/migration.sql".into(), "src/q.sql".into()], ..Default::default() };
        let found: Vec<String> = matched(&crate::rules::no_comments(), &c).into_iter().map(|f| f.file.unwrap()).collect();
        assert_eq!(found, vec!["src/q.sql".to_owned()]);
    }

    #[test]
    fn with_comments_off_an_added_comment_is_caught_in_each_language_and_code_is_not() {
        let diff = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,1 +1,5 @@\n+// explains it\n+#[derive(Debug)]\n+let url = \"https://x\";\n+    /* block */\n+fn f() {}\n\
diff --git a/run.sh b/run.sh\n--- a/run.sh\n+++ b/run.sh\n@@ -1,1 +1,3 @@\n+#!/bin/sh\n+# start it\n+echo hi\n\
diff --git a/q.sql b/q.sql\n--- a/q.sql\n+++ b/q.sql\n@@ -1,1 +1,2 @@\n+-- the users\n+select 1;\n\
diff --git a/README.md b/README.md\n--- a/README.md\n+++ b/README.md\n@@ -1,1 +1,1 @@\n+# Title\n";
        let c = Change { diff: diff.into(), added: added_lines(diff), paths: vec!["src/a.rs".into(), "run.sh".into(), "q.sql".into(), "README.md".into()], ..Default::default() };
        let found: Vec<(String, u32)> = matched(&crate::rules::no_comments(), &c).into_iter().map(|f| (f.file.unwrap(), f.line.unwrap())).collect();
        assert_eq!(found, vec![("src/a.rs".into(), 1), ("src/a.rs".into(), 4), ("run.sh".into(), 2), ("q.sql".into(), 1)], "not attributes, urls, shebangs or markdown headings");
    }

    #[test]
    fn long_output_keeps_the_errors_and_the_end() {
        let mut out = String::new();
        for i in 0..500 {
            out.push_str(&format!("compiling crate {i}\n"));
        }
        out.push_str("error[E0308]: mismatched types\n");
        for i in 0..100 {
            out.push_str(&format!("note {i}\n"));
        }
        let t = trimmed(&out);
        assert!(t.contains("error[E0308]") && t.contains("note 99") && !t.contains("compiling crate 3\n"));
        let suite = format!("{}  1) [wide-dark] › tests/motion.spec.ts:12:3 › an app fades ───\n\n    Error: blank\n\n  1 failed\n    [wide-dark] › tests/motion.spec.ts:12:3 › an app fades ───\n  300 passed (9.1m)\n", "  \u{1b}[32m✓\u{1b}[39m  12 tests/look/auth.spec.ts:157:5 › org login error at 390 (2.0s)\n".repeat(300));
        let t = trimmed(&suite);
        assert!(t.starts_with("Failed, one test:\n- tests/motion.spec.ts › an app fades\n") && t.contains("Error: blank") && !t.contains("login error"), "{t}");
        let t = trimmed(&format!("{}a.ts:3 error: no\n", "      help: Supported methods are: warn, error.\n".repeat(60)));
        assert!(t.matches("Supported methods").count() < 25 && t.contains("a.ts:3"), "{t}");
        assert!(trimmed(&"error x".repeat(5000)).len() < 300);
    }

    #[test]
    fn a_failure_says_what_was_there_and_what_should_have_been() {
        let one = |n: u32, el: &str| format!("  {n}) [wide] › e2e/accept.spec.ts:161:3 › page {n} ───\n\n    Error: keyboard focus shows a ring\n\n    expect(received).toEqual(expected) // deep equality\n\n    - Expected  - 1\n    + Received  + 3\n\n    - Array []\n    + Array [\n    +   \"{el}\",\n    + ]\n\n      86 | code\n    > 88 |   expect.soft(found)\n        at close (accept.spec.ts:88:47)\n\n");
        let noise = "    some trace line\n".repeat(60);
        let t = trimmed(&format!("{}{}{noise}  2 failed\n    [wide] › e2e/accept.spec.ts:161:3 › page 1 ───\n    [wide] › e2e/accept.spec.ts:161:3 › page 2 ───\n", one(1, "button.close"), one(2, "a.toast")));
        assert!(t.contains("button.close") && t.contains("Received") && !t.contains("86 | code"), "{t}");
        assert_eq!(named_failures(&t), vec!["e2e/accept.spec.ts › page 1", "e2e/accept.spec.ts › page 2"]);
        let t = trimmed(&format!("thread 'a' panicked at src/a.rs:4:\nassertion `left == right` failed\n  left: 3\n right: 4\n{noise}"));
        assert!(t.contains("left: 3") && t.contains("right: 4"), "{t}");
        assert!(named_failures("error: no\n- a").is_empty());
    }
}
