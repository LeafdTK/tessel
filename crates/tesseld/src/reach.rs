use crate::passed::Passed;
use std::path::Path;
use tessel_proto::proof::{NOT_REACHED, Verified};

const SHOWN: [&str; 17] = ["src", "content", "pages", "routes", "posts", "public", "static", "assets", "mock", "mocks", "fixtures", "test", "tests", "e2e", "docs", "registry", "templates"];
const CODE: [&str; 6] = [".ts", ".tsx", ".js", ".mjs", ".jsx", ".cjs"];
const MOST: usize = 12;
const LOOKED_AT: usize = 5;

#[derive(Debug, PartialEq)]
enum Kind {
    Unread,
    Spec(String),
}

async fn nobody_says(ws: &Path, args: &[&str], but: &[String]) -> bool {
    let all: Vec<&str> = ["grep", "-l", "-I"].into_iter().chain(args.iter().copied()).chain(["--", "."]).chain(but.iter().map(String::as_str)).collect();
    let out = tokio::process::Command::new("git").arg("-C").arg(ws).args(all).stdin(std::process::Stdio::null()).kill_on_drop(true).output().await;
    out.is_ok_and(|o| o.status.code() == Some(1))
}

fn literal(s: &str) -> String {
    s.chars().flat_map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/') { vec![c] } else { vec!['\\', c] }).collect()
}

async fn kind(ws: &Path, path: &str) -> Option<Kind> {
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    if let Some(stem) = name.strip_suffix(".md") {
        if folder.split('/').any(|f| SHOWN.contains(&f.to_ascii_lowercase().as_str())) {
            return None;
        }
        let near: Vec<&str> = folder.rsplit('/').take(2).filter(|f| !f.is_empty()).collect();
        let near = near.into_iter().rev().collect::<Vec<_>>().join("/");
        let mut words = vec!["-F".to_owned(), "-e".into(), name.to_owned()];
        for w in [(!near.is_empty()).then(|| near.clone()), near.rsplit('/').next().filter(|n| !n.is_empty()).map(|n| format!("{n}/{stem}"))].into_iter().flatten() {
            words.extend(["-e".into(), w]);
        }
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        return nobody_says(ws, &words, &[":(exclude)*.md".into()]).await.then_some(Kind::Unread);
    }
    let (stem, of) = CODE.iter().find_map(|e| name.strip_suffix(e)).and_then(|s| s.rsplit_once('.'))?;
    if !matches!(of, "spec" | "e2e") {
        return None;
    }
    let brought = format!("(from|import|require).*{}\\.{of}", literal(stem));
    nobody_says(ws, &["-E", "-e", &brought], &[format!(":(exclude){path}")]).await.then(|| Kind::Spec(name.to_owned()))
}

async fn specs_only(ws: &Path, paths: &[String]) -> Option<Vec<String>> {
    if paths.is_empty() || paths.len() > MOST {
        return None;
    }
    let mut specs = Vec::new();
    for path in paths {
        match kind(ws, path).await? {
            Kind::Spec(name) if !specs.contains(&name) => specs.push(name),
            _ => {}
        }
    }
    Some(specs)
}

async fn since(ws: &Path, from: &str) -> Option<Vec<String>> {
    let changed = crate::ship::git(ws, &["diff", "--name-only", "--no-renames", from, "HEAD"]).await.ok()?;
    let paths: Vec<String> = changed.lines().map(str::to_owned).collect();
    specs_only(ws, &paths).await
}

fn runs(names: Option<&[String]>, spec: &str) -> bool {
    let file = |n: &String| [".spec", ".e2e"].iter().any(|k| n.contains(k));
    names.is_none_or(|n| n.is_empty() || !n.iter().all(file) || n.iter().any(|n| spec.starts_with(n.rsplit('/').next().unwrap_or(n))))
}

pub async fn settle(ws: &Path, commands: &[String], base: &str, known: &mut Passed) {
    let due: Vec<String> = known.due(commands);
    let suites: Vec<String> = crate::split::heavy(ws, &due).into_iter().map(|h| h.command).collect();
    if suites.is_empty() {
        return;
    }
    let own = since(ws, base).await;
    let mut before = Vec::new();
    for b in known.before().into_iter().filter(|b| suites.iter().any(|s| b.passed(s))).take(LOOKED_AT) {
        if let Some(specs) = since(ws, &b.tree).await {
            before.push((b, specs));
        }
    }
    let mut ran: Vec<(String, Option<u64>)> = Vec::new();
    for suite in suites {
        let names = tessel_proto::shell::specs_of(&suite, ws);
        let mine = |specs: &[String]| specs.iter().filter(|s| runs(names.as_deref(), s)).cloned().collect::<Vec<String>>();
        let all = own.iter().map(|specs| (None, mine(specs))).chain(before.iter().filter(|(b, _)| b.passed(&suite)).map(|(b, specs)| (Some(b), mine(specs))));
        let Some((from, theirs)) = all.min_by_key(|(_, theirs)| theirs.len()) else { continue };
        let (why, ms) = if theirs.is_empty() {
            let why = from.map_or("nothing in this change reaches it", |b| b.unneeded(&suite).unwrap_or("it passed already, and nothing since then reaches it"));
            (why.to_owned(), 0)
        } else {
            let Some(narrow) = tessel_proto::shell::only_these(&suite, ws, &theirs).or_else(|| tessel_proto::shell::only_here(&suite, ws, &theirs)) else { continue };
            let before = ran.iter().find(|(c, _)| *c == narrow).map(|(_, ms)| *ms);
            let took = match before.or_else(|| known.took(&narrow).map(Some)) {
                Some(took) => took,
                None => {
                    let (v, said) = crate::proof::run_whole(ws, &narrow, &[]).await;
                    let took = (v.ok || said.contains(crate::surely::NONE_FOUND)).then_some(v.ms);
                    ran.push((narrow, took));
                    took
                }
            };
            let Some(ms) = took else { continue };
            let since = if from.is_some() { " since it last passed" } else { "" };
            (format!("only {} changed{since}, so only that ran", theirs.join(", ")), ms)
        };
        if crate::passed::tree(ws).await.as_deref() != Some(known.tree.as_str()) {
            return;
        }
        known.remember(&Verified { command: suite, ok: true, output: format!("{NOT_REACHED}{why}"), ms, rule: None });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(files: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| crate::board::git(d.path(), args).unwrap_or_else(|| panic!("{args:?}"));
        for a in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["config", "commit.gpgsign", "false"]] {
            git(a);
        }
        for (path, text) in files {
            let at = d.path().join(path);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, text).unwrap();
        }
        git(&["add", "-A"]);
        git(&["commit", "-qm", "feat: x"]);
        d
    }

    #[tokio::test]
    async fn only_what_no_test_can_notice_is_left_alone() {
        let d = repo(&[
            ("packages/ui/research/systems.md", "# Notes"),
            ("packages/ui/read/told.md", "x"),
            ("apps/web/src/news/a.md", "x"),
            ("docs/start.md", "x"),
            ("README.md", "see packages/ui/research/systems.md"),
            ("apps/web/load.ts", "readFile('packages/ui/read/told.md')"),
            ("apps/web/tests/menu.spec.ts", "import { open } from './shared.spec';"),
            ("apps/web/tests/shared.spec.ts", "export const open = 1;"),
            ("apps/web/tests/helpers.ts", "export {}"),
        ]);
        let of = |p: &str| {
            let (ws, p) = (d.path().to_owned(), p.to_owned());
            async move { kind(&ws, &p).await }
        };
        assert_eq!(of("packages/ui/research/systems.md").await, Some(Kind::Unread), "other notes may point at it");
        for shown in ["packages/ui/read/told.md", "apps/web/src/news/a.md", "docs/start.md", "apps/web/load.ts", "apps/web/tests/helpers.ts"] {
            assert_eq!(of(shown).await, None, "{shown}");
        }
        assert_eq!(of("apps/web/tests/menu.spec.ts").await, Some(Kind::Spec("menu.spec.ts".into())));
        assert_eq!(of("apps/web/tests/shared.spec.ts").await, None, "another test uses it");
        let paths = |p: &[&str]| p.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>();
        assert_eq!(specs_only(d.path(), &paths(&["packages/ui/research/systems.md", "apps/web/tests/menu.spec.ts"])).await, Some(vec!["menu.spec.ts".into()]));
        assert_eq!(specs_only(d.path(), &paths(&["packages/ui/research/systems.md", "apps/web/load.ts"])).await, None, "one file that matters is enough");
        assert_eq!(specs_only(d.path(), &[]).await, None);
    }

    #[tokio::test]
    async fn a_pass_is_kept_while_only_other_tests_and_notes_change() {
        let d = repo(&[("playwright", "#!/bin/sh\necho \"$@\" >> \"$(git rev-parse --git-dir)/ran\"\n"), ("app.ts", "1"), ("tests/menu.spec.ts", "x"), ("tests/tabs.spec.ts", "x")]);
        std::fs::set_permissions(d.path().join("playwright"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let edit = |path: &str, text: &str| {
            std::fs::write(d.path().join(path), text).unwrap();
            crate::board::git(d.path(), &["add", "-A"]);
            crate::board::git(d.path(), &["commit", "-qm", "feat: x"]);
        };
        let suite = "./playwright test".to_owned();
        let all = [suite.clone(), "./playwright test tabs.spec.ts a.spec.ts b.spec.ts c.spec.ts".to_owned()];
        let ran = || std::fs::read_to_string(d.path().join(".git/ran")).unwrap_or_default();
        edit("app.ts", "2");
        let mut known = crate::passed::here(d.path()).await.unwrap();
        settle(d.path(), &all, "HEAD~1", &mut known).await;
        assert_eq!(known.due(&all).len(), 2, "code changed and nothing has passed yet");
        for command in all.clone() {
            known.remember(&Verified { command, ok: true, output: String::new(), ms: 9, rule: None });
        }
        edit("tests/menu.spec.ts", "y");
        edit("found.md", "what others learned");
        let mut known = crate::passed::here(d.path()).await.unwrap();
        settle(d.path(), &all, "HEAD~3", &mut known).await;
        assert!(known.due(&all).is_empty() && ran() == "test menu.spec.ts\n", "{}", ran());
        assert!(known.already(&all[0]).output.contains("since it last passed") && known.already(&all[1]).output.contains("it passed already"));
        edit("app.ts", "3");
        let mut known = crate::passed::here(d.path()).await.unwrap();
        settle(d.path(), &all, "HEAD~4", &mut known).await;
        assert_eq!(known.due(&all).len(), 2, "code changed: all of it runs again");
    }

    #[tokio::test]
    async fn an_edited_test_runs_alone_and_only_in_the_suites_it_is_part_of() {
        let d = repo(&[
            ("playwright", "#!/bin/sh\necho \"$@\" >> \"$(git rev-parse --git-dir)/ran\"\ncase \"$*\" in *broken*) exit 1;; esac\n"),
            ("tests/menu.spec.ts", "x"),
            ("tests/broken.spec.ts", "x"),
        ]);
        std::fs::set_permissions(d.path().join("playwright"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        crate::board::git(d.path(), &["commit", "-qam", "chore: run it"]);
        let edit = |path: &str| {
            std::fs::write(d.path().join(path), "y").unwrap();
            crate::board::git(d.path(), &["commit", "-qam", "fix: a test"]);
        };
        let all = ["pnpm lint", "./playwright test", "./playwright test --project=dark"].map(str::to_owned);
        let ran = || std::fs::read_to_string(d.path().join(".git/ran")).unwrap_or_default();
        edit("tests/broken.spec.ts");
        let mut known = crate::passed::here(d.path()).await.unwrap();
        settle(d.path(), &all, "HEAD~1", &mut known).await;
        assert_eq!(known.due(&all).len(), 3, "a test that fails alone still gets the whole run");
        edit("tests/menu.spec.ts");
        let mut known = crate::passed::here(d.path()).await.unwrap();
        settle(d.path(), &all, "HEAD~1", &mut known).await;
        assert_eq!(known.due(&all), ["pnpm lint"]);
        assert!(ran().lines().any(|l| l.contains("--project=dark") && l.contains("menu.spec.ts")), "it keeps the settings of each suite: {}", ran());
        assert!(known.already("./playwright test").output.contains("only menu.spec.ts changed") && ran().lines().filter(|l| *l == "test menu.spec.ts").count() == 1, "{}", ran());
        let names = |n: &[&str]| n.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        assert!(!runs(Some(&names(&["tests/replay.spec.ts"])), "menu.spec.ts") && runs(Some(&names(&["tests/menu.spec"])), "menu.spec.ts"));
        assert!(runs(Some(&names(&["tests/look"])), "menu.spec.ts") && runs(None, "menu.spec.ts"), "when it can't be told, it counts as part of it");
    }
}
