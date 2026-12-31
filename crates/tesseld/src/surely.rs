use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use tessel_proto::proof::{FLAKY, Verified};

const RERUN_MS: u64 = 5 * 60_000;
const COMPARE_MS: u64 = 2 * 60_000;
const SETUP: std::time::Duration = std::time::Duration::from_secs(10 * 60);
const NAMED: usize = 8;
const SPOTS: usize = 20;
const SHORT: usize = 40;
pub const NONE_FOUND: &str = "No tests found";
const INSTALLS: [&str; 9] = ["pnpm install", "pnpm i ", "npm ci", "npm install", "yarn install", "bun install", "bundle install", "pip install", "uv sync"];

pub struct Against<'a> {
    pub root: &'a Path,
    pub base: &'a str,
    pub verify: &'a [String],
}

pub fn plain(line: &str) -> String {
    let start = line.len() - line.trim_start().len();
    format!("{}{}", &line[..start], bare(line))
}

fn bare(line: &str) -> String {
    let mut out = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        if chars.next_if_eq(&'[').is_some() {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        }
    }
    out.trim_end_matches(['─', ' ', '\r']).trim_start().to_owned()
}

fn count(line: &str, word: &str) -> Option<usize> {
    let (n, rest) = line.split_once(' ')?;
    let rest = rest.strip_prefix(word)?;
    (rest.is_empty() || rest.starts_with([' ', ','])).then(|| n.parse().ok()).flatten()
}

fn in_a_browser(line: &str) -> Option<String> {
    let mut steps = line.split(" › ");
    let at = steps.by_ref().map(|s| s.split_whitespace().last().unwrap_or(s)).find(|s| s.contains('.') && s.split(':').count() == 3)?;
    let file = at.split(':').next()?;
    let name = steps.collect::<Vec<_>>().join(" › ");
    Some(if name.is_empty() { file.to_owned() } else { format!("{file} › {name}") })
}

fn one(line: &str) -> Option<String> {
    let before = |s: &str, cut: &str| s.split(cut).next().unwrap_or(s).trim().to_owned();
    if let Some(name) = line.strip_prefix("test ").and_then(|r| r.strip_suffix(" ... FAILED")) {
        return Some(before(name, " - should panic"));
    }
    if let Some(name) = line.strip_prefix("--- FAIL: ") {
        return Some(before(name, " ("));
    }
    if let Some(name) = line.strip_prefix("not ok ") {
        return name.split_once(" - ").map(|(_, n)| before(n, " # "));
    }
    if let Some(name) = line.strip_prefix("FAILED ").filter(|r| r.contains("::")) {
        return Some(before(name, " - ").replacen("::", " › ", 1));
    }
    let rest = line.strip_prefix("FAIL ")?.trim();
    if rest.starts_with('[') {
        return rest.split_once(']').map(|(_, n)| n.trim().to_owned());
    }
    let mut steps = rest.split(" > ");
    let file = steps.next()?.split_whitespace().find(|w| w.contains('.') && !w.starts_with('['))?.to_owned();
    let name = steps.collect::<Vec<_>>().join(" › ");
    Some(if name.is_empty() { file } else { format!("{file} › {name}") })
}

pub fn failing(output: &str) -> BTreeSet<String> {
    let lines: Vec<String> = output.lines().map(bare).collect();
    let mut out = BTreeSet::new();
    let mut listed = false;
    for l in &lines {
        if count(l, "failed").is_some() {
            listed = true;
        } else if ["flaky", "passed", "skipped", "interrupted", "did not run"].iter().any(|w| count(l, w).is_some()) {
            listed = false;
        } else if listed {
            out.extend(in_a_browser(l));
        }
    }
    if out.is_empty() {
        out.extend(lines.iter().filter(|l| l.split_once(") ").is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))).filter_map(|l| in_a_browser(l)));
    }
    out.extend(lines.iter().filter_map(|l| one(l)).filter(|n| !n.is_empty()));
    out
}

pub fn installs(command: &str) -> bool {
    INSTALLS.iter().any(|i| format!("{command} ").contains(i))
}

pub fn tells(output: &str) -> bool {
    !failing(output).is_empty() && some_passed(output)
}

fn spots(output: &str, failed: &BTreeSet<String>) -> Option<Vec<String>> {
    let mut at: std::collections::BTreeMap<String, BTreeSet<String>> = Default::default();
    for l in output.lines().map(bare) {
        let Some(test) = in_a_browser(&l).filter(|t| failed.contains(t)) else { continue };
        let Some(spot) = l.split(" › ").map(|s| s.split_whitespace().last().unwrap_or(s)).find(|s| s.contains('.') && s.split(':').count() == 3) else { continue };
        let mut parts = spot.split(':');
        if let (Some(file), Some(line)) = (parts.next(), parts.next()) {
            at.entry(test).or_default().insert(format!("{}:{line}", file.rsplit('/').next().unwrap_or(file)));
        }
    }
    let all: BTreeSet<String> = at.values().flatten().cloned().collect();
    (at.len() == failed.len() && all.len() <= SPOTS).then(|| all.into_iter().collect())
}

fn by_name(command: &str, failed: &BTreeSet<String>) -> Option<String> {
    if failed.len() > SPOTS || !command.contains("playwright test") {
        return None;
    }
    let titles = failed
        .iter()
        .map(|t| {
            let (_, title) = t.split_once(" › ")?;
            let mut words: Vec<&str> = title.split(' ').collect();
            while words.last().is_some_and(|w| w.starts_with('@')) {
                words.pop();
            }
            let title = words.join(" ").replace(" › ", " ");
            (!title.trim().is_empty()).then(|| title.chars().flat_map(|c| if "\\^$.*+?()[]{}|/".contains(c) { vec!['\\', c] } else { vec![c] }).collect::<String>())
        })
        .collect::<Option<Vec<String>>>()?;
    Some(format!("{command} -g '({})'", titles.join("|").replace('\'', "'\\''")))
}

fn some_passed(output: &str) -> bool {
    output.lines().map(bare).any(|l| {
        l.ends_with(" ... ok")
            || l.starts_with("--- PASS")
            || l.starts_with("PASS ")
            || l.split([',', ';', '|', '=', ':', '.']).any(|p| {
                let p = p.trim().trim_start_matches("Tests").trim();
                count(p, "passed").is_some_and(|n| n > 0)
            })
    })
}

fn file_of(test: &str) -> Option<&str> {
    test.split(" › ").next().filter(|f| f.contains('.') && !f.contains(' ') && !f.contains("::"))
}

fn files(tests: &BTreeSet<String>) -> Vec<String> {
    let mut out: Vec<String> = tests.iter().filter_map(|t| file_of(t)).map(|f| f.rsplit('/').next().unwrap_or(f).to_owned()).collect();
    out.sort();
    out.dedup();
    out
}

fn mine(ws: &Path, changed: &[String], test: &str) -> bool {
    if let Some(file) = file_of(test) {
        let file = file.trim_start_matches("./");
        return changed.iter().any(|c| c == file || c.ends_with(&format!("/{file}")) || file.ends_with(&format!("/{c}")));
    }
    let name = test.split('/').next().unwrap_or(test);
    let name = name.rsplit("::").next().unwrap_or(name).trim();
    changed.iter().filter_map(|c| std::fs::read_to_string(ws.join(c)).ok()).any(|text| text.contains(name))
}

fn listed(tests: &BTreeSet<String>) -> String {
    let mut out: Vec<&str> = tests.iter().take(NAMED).map(String::as_str).collect();
    let more = format!("{} more", tests.len().saturating_sub(NAMED));
    if tests.len() > NAMED {
        out.push(&more);
    }
    out.join("; ")
}

pub async fn run(ws: &Path, command: &str, against: Option<&Against<'_>>, changed: &[String]) -> Verified {
    let first = crate::proof::run_whole(ws, command, &[]).await;
    after(ws, command, first, false, against, changed).await
}

pub async fn after(ws: &Path, command: &str, first: (Verified, String), elsewhere: bool, against: Option<&Against<'_>>, changed: &[String]) -> Verified {
    let (v, all) = first;
    if v.ok {
        return v;
    }
    let failed = failing(&all);
    let own = failed.iter().any(|t| mine(ws, changed, t));
    if failed.is_empty() || (own && !elsewhere) {
        return v;
    }
    let named = failed.iter().all(|t| file_of(t).is_some());
    let narrow = named.then(|| tessel_proto::shell::only_here(command, ws, &spots(&all, &failed).unwrap_or_else(|| files(&failed)))).flatten();
    if narrow.is_none() && v.ms > RERUN_MS && !elsewhere {
        return v;
    }
    let named = narrow.as_deref().and_then(|n| by_name(n, &failed));
    let mut again = named.clone().or_else(|| narrow.clone()).unwrap_or_else(|| command.to_owned());
    let fine = |how: String, ms: u64| Verified { ok: true, output: format!("{FLAKY}{}: {how}", listed(&failed)), ms: v.ms + ms, ..v.clone() };
    let (mut second, mut said) = crate::proof::run_whole(ws, &again, &[]).await;
    if let Some(n) = narrow.as_ref().filter(|_| named.is_some() && said.contains(NONE_FOUND)) {
        again = n.clone();
        (second, said) = crate::proof::run_whole(ws, &again, &[]).await;
    }
    if second.ok {
        if !some_passed(&said) && narrow.is_some() {
            return v;
        }
        let (third, _) = crate::proof::run_whole(ws, &again, &[]).await;
        let how = if elsewhere { "failed on another computer, then passed twice here" } else { "failed once, then passed twice with nothing changed" };
        return if third.ok { fine(how.into(), second.ms + third.ms) } else { v };
    }
    if own {
        return Verified { command: v.command, ..second };
    }
    let still = failing(&said);
    let Some(a) = against.filter(|_| !still.is_empty() && still.is_subset(&failed) && second.ms <= COMPARE_MS) else { return v };
    match without(ws, a, &again).await {
        Some(theirs) if still.is_subset(&failing(&theirs)) && failing(&theirs).is_subset(&failed) && some_passed(&theirs) => fine("fails the same way without this change".into(), second.ms),
        _ => v,
    }
}

async fn without(ws: &Path, a: &Against<'_>, command: &str) -> Option<String> {
    let dir = std::env::temp_dir().join(format!("tessel-without-{}", uuid::Uuid::new_v4().simple()));
    let made = Made { ws: ws.to_owned(), dir: dir.clone() };
    crate::board::git(ws, &["worktree", "add", "-q", "--detach", &dir.to_string_lossy(), a.base])?;
    let scripts = crate::setup::load(&dir, a.root);
    crate::setup::copy_files(a.root, &dir, &scripts.copy).await;
    if let Some(setup) = scripts.setup.as_deref().filter(|s| !s.trim().is_empty()) {
        let env = crate::setup::env(&dir.to_string_lossy(), &a.root.to_string_lossy(), 0);
        let mut cmd = tokio::process::Command::new("sh");
        cmd.args(["-c", setup]).current_dir(&dir).envs(env).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).kill_on_drop(true);
        tokio::time::timeout(SETUP, cmd.status()).await.ok()?.ok()?;
    }
    for c in a.verify.iter().filter(|c| installs(c)) {
        crate::proof::run_whole(&dir, c, &[]).await;
    }
    let (_, said) = crate::proof::run_whole(&dir, command, &[]).await;
    drop(made);
    Some(said)
}

struct Made {
    ws: PathBuf,
    dir: PathBuf,
}

impl Drop for Made {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
        let _ = crate::board::git(&self.ws, &["worktree", "prune"]);
    }
}

pub fn short(at: &str) -> String {
    let at = if at.chars().count() > SHORT { at.rsplit(['/', ' ']).next().unwrap_or(at).rsplit("::").next().unwrap_or(at) } else { at };
    at.chars().take(SHORT).collect()
}

pub fn named(note: &str) -> Vec<(String, Vec<String>)> {
    let Some((tests, _)) = note.strip_prefix(FLAKY).and_then(|r| r.rsplit_once(": ")) else { return Vec::new() };
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    for t in tests.split("; ").filter(|t| !t.ends_with(" more")) {
        let at = file_of(t).unwrap_or(t).to_owned();
        match out.iter_mut().find(|(f, _)| *f == at) {
            Some((_, all)) => all.push(t.to_owned()),
            None => out.push((at, vec![t.to_owned()])),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(of: &[&str]) -> BTreeSet<String> {
        of.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn it_knows_which_tests_failed_in_what_each_runner_prints() {
        let browser = "  ✓  1 [chromium] › tests/nav.spec.ts:3:1 › opens (1.2s)\n  1) [chromium] › tests/menu.spec.ts:12:3 › Menu › closes ─────\n\n    Error: expected 2\n\n  1 failed\n    [chromium] › tests/menu.spec.ts:12:3 › Menu › closes ─────\n  1 flaky\n    [chromium] › tests/tabs.spec.ts:4:1 › slides ────\n  40 passed (2.1m)\n";
        assert_eq!(failing(browser), set(&["tests/menu.spec.ts › Menu › closes"]), "what passed on its own retry isn't a failure");
        assert_eq!(spots(browser, &failing(browser)), Some(vec!["menu.spec.ts:12".to_owned()]), "only that test runs again, not its whole file");
        assert_eq!(spots("nothing here", &failing(browser)), None);
        let one = set(&["tests/look.spec.ts › Look › every page's fit, 1 of 32 (R-1) @both-themes"]);
        assert_eq!(by_name("pnpm exec playwright test look.spec.ts:9", &one).unwrap(), r"pnpm exec playwright test look.spec.ts:9 -g '(Look every page'\''s fit, 1 of 32 \(R-1\))'", "one line can make a hundred tests");
        assert_eq!(by_name("npx cypress run", &one), None);
        assert_eq!(by_name("npx playwright test a.spec.ts", &set(&["tests/a.spec.ts"])), None);
        assert_eq!(failing("\u{1b}[31m FAIL \u{1b}[39m src/a.test.ts > menu > closes\n Tests  1 failed | 3 passed (4)"), set(&["src/a.test.ts › menu › closes"]));
        assert_eq!(failing("test board::tests::it_works ... FAILED\ntest other ... ok"), set(&["board::tests::it_works"]));
        assert_eq!(failing("--- FAIL: TestPush/slow (0.02s)\nFAIL\nFAIL\tgithub.com/a/b\t0.1s"), set(&["TestPush/slow"]));
        assert_eq!(failing("FAILED tests/x.py::test_a - assert 1 == 2"), set(&["tests/x.py › test_a"]));
        assert!(failing("error[E0308]: mismatched types\nsrc/a.ts(3,4): error TS2322").is_empty(), "a compile error is nobody's flake");
        assert!(some_passed(browser) && some_passed("Tests  1 failed | 3 passed (4)") && some_passed("test result: ok. 3 passed; 0 failed") && !some_passed("1 failed\n0 passed"));
    }

    fn repo(test: &str) -> (tempfile::TempDir, String) {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("check.sh"), test).unwrap();
        std::fs::write(d.path().join("app"), "one\n").unwrap();
        for a in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["config", "commit.gpgsign", "false"], &["add", "-A"], &["commit", "-qm", "feat: start"]] {
            crate::board::git(d.path(), a).unwrap();
        }
        let base = crate::board::git(d.path(), &["rev-parse", "HEAD"]).unwrap().trim().to_owned();
        std::fs::write(d.path().join("app"), "two\n").unwrap();
        crate::board::git(d.path(), &["commit", "-qam", "feat: two"]).unwrap();
        (d, base)
    }

    async fn checked(test: &str, changed: &[&str]) -> (Verified, usize) {
        let (d, base) = repo(test);
        let changed: Vec<String> = changed.iter().map(|s| (*s).to_owned()).collect();
        let v = run(d.path(), "sh check.sh", Some(&Against { root: d.path(), base: &base, verify: &[] }), &changed).await;
        let left = crate::board::git(d.path(), &["worktree", "list"]).unwrap().lines().count();
        (v, left)
    }

    const ONCE: &str = "echo 'test nav ... ok'\nif [ ! -f .ran ]; then touch .ran; echo 'test menu_closes ... FAILED'; exit 1; fi\n";

    #[tokio::test]
    async fn a_test_that_fails_now_and_then_isnt_blamed_on_the_change() {
        let (v, _) = checked(ONCE, &["app"]).await;
        assert!(v.ok && v.output == format!("{FLAKY}menu_closes: failed once, then passed twice with nothing changed"), "{v:?}");
        let (v, _) = checked(ONCE, &["check.sh"]).await;
        assert!(!v.ok, "a test the change brings has to hold every time");
        let (v, _) = checked("n=$(cat .n 2>/dev/null || echo 0); echo $((n+1)) > .n\necho 'test nav ... ok'\n[ $((n % 2)) = 1 ] || { echo 'test menu_closes ... FAILED'; exit 1; }\n", &["app"]).await;
        assert!(!v.ok, "twice out of three is too often to wave through");
    }

    #[tokio::test]
    async fn what_failed_on_a_helper_is_only_believed_once_it_fails_here() {
        let there = |text: &str| (Verified { command: "sh check.sh".into(), ok: false, output: text.into(), ms: 900_000, rule: None }, text.to_owned());
        let changed = vec!["check.sh".to_owned()];
        let (d, base) = repo("echo 'test nav ... ok'\n");
        let against = Against { root: d.path(), base: &base, verify: &[] };
        let v = after(d.path(), "sh check.sh", there("test nav ... ok\ntest menu_closes ... FAILED"), true, Some(&against), &changed).await;
        assert!(v.ok && v.output.ends_with("menu_closes: failed on another computer, then passed twice here"), "even a test the change brings: {v:?}");
        let (d, base) = repo("echo 'test nav ... ok'; echo 'test menu_closes ... FAILED here'; echo 'test menu_closes ... FAILED'; exit 1\n");
        let against = Against { root: d.path(), base: &base, verify: &[] };
        let v = after(d.path(), "sh check.sh", there("test nav ... ok\ntest menu_closes ... FAILED"), true, Some(&against), &changed).await;
        assert!(!v.ok && v.output.contains("FAILED here"), "and what it says is what happened here: {v:?}");
    }

    #[tokio::test]
    async fn only_the_failing_test_runs_again_even_when_one_line_makes_many() {
        let script = "#!/bin/sh\necho \"$@\" >> \"$(git rev-parse --git-dir)/ran\"\ncase \"$*\" in *odd*) echo 'Error: No tests found'; exit 1;; esac\necho '  1 passed (1s)'\n";
        let (d, base) = repo("true\n");
        std::fs::write(d.path().join("playwright"), script).unwrap();
        std::fs::set_permissions(d.path().join("playwright"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let against = Against { root: d.path(), base: &base, verify: &[] };
        let there = |title: &str| {
            let text = format!("  1 failed\n    [wide] › tests/fit.spec.ts:9:3 › {title} ────\n  40 passed (2.1m)\n");
            (Verified { command: "./playwright test".into(), ok: false, output: text.clone(), ms: 1, rule: None }, text)
        };
        let ran = || std::fs::read_to_string(d.path().join(".git/ran")).unwrap();
        let v = after(d.path(), "./playwright test", there("fits › card"), true, Some(&against), &[]).await;
        assert!(v.ok && ran() == "test fit.spec.ts:9 -g (fits card)\n".repeat(2), "{v:?} {}", ran());
        std::fs::remove_file(d.path().join(".git/ran")).unwrap();
        let v = after(d.path(), "./playwright test", there("odd"), true, Some(&against), &[]).await;
        assert!(v.ok && ran().lines().skip(1).all(|l| l == "test fit.spec.ts:9"), "a name it can't find falls back to the line: {v:?} {}", ran());
    }

    #[tokio::test]
    async fn a_test_thats_broken_without_the_change_too_isnt_blamed_on_it_either() {
        let (v, left) = checked("echo 'test nav ... ok'; echo 'test menu_closes ... FAILED'; exit 1\n", &["app"]).await;
        assert!(v.ok && v.output.ends_with("menu_closes: fails the same way without this change") && left == 1, "{v:?}");
        let (v, left) = checked("echo 'test nav ... ok'; grep -q one app || { echo 'test menu_closes ... FAILED'; exit 1; }\n", &["app"]).await;
        assert!(!v.ok && left == 1, "it passes without the change, so the change broke it: {v:?}");
        let (v, _) = checked("echo 'test menu_closes ... FAILED'; exit 1\n", &["app"]).await;
        assert!(!v.ok, "nothing at all passes there, so that run says nothing");
        let (v, _) = checked("echo 'error: it does not build'; exit 1\n", &["app"]).await;
        assert!(!v.ok && !v.output.contains(FLAKY));
    }

    #[test]
    fn each_file_becomes_one_thing_to_fix() {
        let note = format!("{FLAKY}tests/menu.spec.ts › Menu: closes; tests/menu.spec.ts › opens; push_works: failed once, then passed twice with nothing changed");
        assert_eq!(named(&note), [("tests/menu.spec.ts".to_owned(), vec!["tests/menu.spec.ts › Menu: closes".to_owned(), "tests/menu.spec.ts › opens".to_owned()]), ("push_works".to_owned(), vec!["push_works".to_owned()])]);
        assert!(named("approved: fine").is_empty());
        assert_eq!((short("tests/menu.spec.ts"), short("packages/ui/tests/e2e/components/overlays/menu.spec.ts")), ("tests/menu.spec.ts".to_owned(), "menu.spec.ts".to_owned()));
        assert!(!crate::titles::wants_title(&format!("Fix a flaky test: {}", short(&"x".repeat(90)))), "its title stays the one it's found by");
    }
}
