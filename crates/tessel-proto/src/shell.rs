use std::path::{Path, PathBuf};

pub struct Read {
    pub pieces: Vec<Vec<String>>,
    pub whole: bool,
}

fn take(chars: &[char], from: usize, deep: bool) -> (String, usize) {
    let (mut i, mut depth) = (from, 1);
    while i < chars.len() {
        match chars[i] {
            '(' if deep => depth += 1,
            ')' if deep => depth -= 1,
            '`' if !deep => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            break;
        }
        i += 1;
    }
    (chars[from..i.min(chars.len())].iter().collect(), i)
}

pub fn read_shell(command: &str) -> Read {
    let chars: Vec<char> = command.chars().collect();
    let (mut pieces, mut words, mut word, mut open) = (Vec::new(), Vec::new(), String::new(), false);
    let mut quote = None;
    let mut inner: Vec<String> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some('"'), '\\') => {
                i += 1;
                word.extend(chars.get(i));
            }
            (Some('"'), '$') if chars.get(i + 1) == Some(&'(') => {
                let (said, end) = take(&chars, i + 2, true);
                inner.push(said);
                word.push('$');
                i = end;
            }
            (Some('"'), '`') => {
                let (said, end) = take(&chars, i + 1, false);
                inner.push(said);
                word.push('$');
                i = end;
            }
            (Some(_), _) => word.push(c),
            (None, '\'' | '"') => (quote, open) = (Some(c), true),
            (None, '\\') => {
                i += 1;
                match chars.get(i) {
                    Some('\n') | None => {}
                    Some(c) => word.push(*c),
                }
            }
            (None, '#') if word.is_empty() && !open => {
                while chars.get(i + 1).is_some_and(|c| *c != '\n') {
                    i += 1;
                }
            }
            (None, _) if c.is_whitespace() && c != '\n' => {
                if open || !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
                open = false;
            }
            (None, ';' | '|' | '&' | '\n' | '(' | ')' | '{' | '}' | '`') => {
                if open || !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
                open = false;
                if !words.is_empty() {
                    pieces.push(std::mem::take(&mut words));
                }
            }
            (None, _) => word.push(c),
        }
        i += 1;
    }
    if open || !word.is_empty() {
        words.push(word);
    }
    if !words.is_empty() {
        pieces.push(words);
    }
    let mut whole = quote.is_none();
    for said in inner {
        let more = read_shell(&said);
        whole &= more.whole;
        pieces.extend(more.pieces);
    }
    Read { pieces, whole }
}

pub const WAIT: &str = "Nothing happens while a sleep holds your turn. Run what you're waiting for with run_in_background and carry on: you're told when it ends. To wait for a server, poll it with short sleeps (until curl -sf URL; do sleep 1; done).";

pub const SUITE: &str = "This runs the project's whole browser suite, which takes many minutes and which tessel runs itself. Commit and call tessel_prove for that. Here, run only what you're working on: name a spec file or two after the command, or add -g with a test's name.";

pub const MANY: &str = "That many spec files take this computer a long time, and tessel runs all of them faster on several others: commit and call tessel_prove, then carry on. What they find comes to you as a message. Here, run only the one or two files you're working on.";
pub const FEW: usize = 6;

pub const PICTURES: &str = "This takes pictures of the whole app, screen by screen. Take only the ones your change shows: open the page with tessel_browser and screenshot it, or name the screens after the command if it takes names.";

const LONG_SLEEP: f64 = 30.0;
const LONG_POLL: f64 = 5.0;
const MANAGERS: [&str; 5] = ["pnpm", "npm", "yarn", "bun", "make"];
const RUNNERS: [&str; 6] = ["npx", "bunx", "just", "task", "corepack", "pnpx"];
const WRAPPERS: [&str; 9] = ["nohup", "time", "env", "exec", "command", "nice", "stdbuf", "do", "then"];
const TAKES_NEXT: [&str; 23] = [
    "-f", "--filter", "-c", "--dir", "--prefix", "-w", "--config", "--project", "--workers", "-j", "--reporter", "--shard", "--retries", "--timeout", "--browser", "--repeat-each", "--output", "--trace", "--max-failures", "--cwd", "--tsconfig",
    "--update-snapshots-mode", "--global-timeout",
];
const NARROWS: [&str; 12] = ["-g", "--grep", "--last-failed", "--only-changed", "--list", "--help", "-h", "--spec", "-t", "--version", "--test-list", "--testnamepattern"];
const WHOLE_FOLDERS: [&str; 7] = ["", ".", "tests", "test", "e2e", "spec", "specs"];

fn without_documents(command: &str) -> String {
    let mut out = String::new();
    let mut ends: std::collections::VecDeque<String> = Default::default();
    for line in command.lines() {
        if let Some(end) = ends.front() {
            if line.trim() == end {
                ends.pop_front();
            }
            continue;
        }
        let mut rest = line;
        while let Some(at) = rest.find("<<") {
            let after = rest[at + 2..].trim_start_matches('-').trim_start();
            let word: String = after.trim_start_matches(['"', '\'', '\\']).chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
            if !after.starts_with('<') && word.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
                ends.push_back(word);
            }
            rest = &rest[(at + 2).min(rest.len())..];
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn unsent(words: &[String]) -> Vec<&String> {
    let mut out = Vec::new();
    let mut skip = false;
    for w in words {
        let sent = w.trim_start_matches(|c: char| c.is_ascii_digit()).starts_with(['>', '<']);
        if !sent && !skip {
            out.push(w);
        }
        skip = sent && w.ends_with(['>', '<']);
    }
    out
}

fn plain(word: &str) -> String {
    word.rsplit('/').next().unwrap_or(word).to_ascii_lowercase()
}

fn assigns(word: &str) -> bool {
    word.split_once('=').is_some_and(|(k, _)| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
}

fn bare(mut words: &[String]) -> &[String] {
    while let Some(first) = words.first() {
        let name = plain(first);
        if assigns(first) || WRAPPERS.contains(&name.as_str()) || (first.starts_with('-') && words.len() > 1) {
            words = &words[1..];
        } else if name == "timeout" {
            let at = words[1..].iter().position(|w| w.starts_with(|c: char| c.is_ascii_digit())).map_or(words.len(), |i| i + 2);
            words = &words[at.min(words.len())..];
        } else {
            break;
        }
    }
    words
}

fn positionals(words: &[String]) -> Vec<&String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let w = words[i].to_ascii_lowercase();
        let sent = w.trim_start_matches(|c: char| c.is_ascii_digit()).starts_with(['>', '<']);
        if TAKES_NEXT.contains(&w.as_str()) || (sent && w.ends_with(['>', '<'])) {
            i += 1;
        } else if !sent && !w.starts_with('-') && !assigns(&words[i]) {
            out.push(&words[i]);
        }
        i += 1;
    }
    out
}

fn browser_script(name: &str) -> bool {
    name.split([':', '-', '_', '.']).any(|t| matches!(t.to_ascii_lowercase().as_str(), "e2e" | "playwright" | "cypress" | "look" | "visual"))
}

fn suite_args(words: &[String]) -> Option<&[String]> {
    let words = bare(words);
    let first = plain(words.first()?);
    let after = |from: usize, name: &String| words[from..].iter().position(|w| std::ptr::eq(w, name)).map(|i| &words[from + i + 1..]);
    match first.as_str() {
        "playwright" => (words.get(1)? == "test").then(|| &words[2..]),
        "cypress" => (words.get(1)? == "run").then(|| &words[2..]),
        m if MANAGERS.contains(&m) || RUNNERS.contains(&m) => {
            let mut said = positionals(&words[1..]).into_iter();
            let mut name = said.next()?;
            if matches!(name.as_str(), "run" | "run-script") {
                name = said.next()?;
            } else if matches!(name.as_str(), "exec" | "dlx") || matches!(plain(name.split('@').next()?).as_str(), "playwright" | "cypress") {
                let rest = if matches!(name.as_str(), "exec" | "dlx") { after(1, name)? } else { &words[words.iter().position(|w| std::ptr::eq(w, name))?..] };
                let mut own = rest.to_vec();
                if let Some(w) = own.first_mut() {
                    *w = w.split('@').next().unwrap_or(w).to_owned();
                }
                return suite_args(&own).map(|args| &rest[rest.len() - args.len()..]);
            } else if matches!(name.as_str(), "add" | "install" | "i" | "remove" | "why" | "view" | "info" | "update" | "create" | "publish" | "pack") {
                return None;
            }
            browser_script(name).then(|| after(1, name))?
        }
        _ => None,
    }
}

pub fn browser_suite(command: &str) -> bool {
    read_shell(command).pieces.iter().any(|p| suite_args(p).is_some_and(|args| !narrowed(args)))
}

fn narrowed(args: &[String]) -> bool {
    args.iter().any(|a| NARROWS.contains(&a.split('=').next().unwrap_or(a).to_ascii_lowercase().as_str()))
        || positionals(args).iter().any(|a| !WHOLE_FOLDERS.contains(&a.trim_start_matches("./").trim_end_matches('/')) && !a.starts_with('$'))
}

pub fn only(command: &str, specs: &[String]) -> Option<String> {
    let last = read_shell(command).pieces.pop()?;
    let args = suite_args(&last).filter(|args| !narrowed(args))?;
    let tail = args.last().or(last.last())?;
    if specs.is_empty() || !command.trim_end().ends_with(tail.as_str()) {
        return None;
    }
    let quoted: Vec<String> = specs.iter().map(|s| format!("'{}'", s.replace('\'', "'\\''"))).collect();
    Some(format!("{} {}", command.trim_end(), quoted.join(" ")))
}

struct Script {
    name: String,
    package: Option<String>,
    folder: Option<String>,
    asked: Vec<String>,
}

fn scripts_in(command: &str) -> Vec<Script> {
    let mut folder = None;
    let mut out = Vec::new();
    for p in read_shell(&without_documents(command)).pieces {
        if p[0] == "cd" {
            folder = p.get(1).cloned();
        } else {
            out.extend(script_in(&p, folder.clone()));
        }
    }
    out
}

fn script_in(piece: &[String], folder: Option<String>) -> Option<Script> {
    let words = bare(piece).to_vec();
    if !MANAGERS[..4].contains(&plain(words.first()?).as_str()) {
        return None;
    }
    let after = |flags: &[&str]| words.iter().position(|w| flags.contains(&w.as_str())).and_then(|i| words.get(i + 1)).cloned();
    let mut said = positionals(&words[1..]).into_iter();
    let mut name = said.next()?;
    if matches!(name.as_str(), "run" | "run-script" | "workspace") {
        name = said.next()?;
    }
    let package = after(&["--filter", "-F", "--workspace", "-w"]).or_else(|| words.iter().find_map(|w| w.strip_prefix("--filter=")).map(str::to_owned));
    let asked = words.iter().position(|w| w == name).map(|i| words[i + 1..].to_vec()).unwrap_or_default();
    Some(Script { name: name.clone(), asked, package, folder: after(&["-C", "--dir", "--prefix", "--cwd"]).or(folder) })
}

fn packages(dir: &Path, deep: usize, out: &mut Vec<PathBuf>) {
    if dir.join("package.json").is_file() {
        out.push(dir.to_owned());
    }
    if deep == 0 {
        return;
    }
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.starts_with('.') && name != "node_modules" && name != "target" && e.file_type().is_ok_and(|t| t.is_dir()) {
            packages(&e.path(), deep - 1, out);
        }
    }
}

fn top(dir: &Path) -> PathBuf {
    dir.ancestors().find(|d| d.join(".git").exists()).unwrap_or(dir).to_owned()
}

fn browser_command(command: &str, dir: &Path) -> Option<(Script, String)> {
    scripts_in(command).into_iter().find_map(|s| browser_body(s, dir))
}

fn package_at(script: &Script, dir: &Path) -> Option<PathBuf> {
    match (&script.package, &script.folder) {
        (Some(p), _) => {
            let mut all = Vec::new();
            packages(&top(dir), 3, &mut all);
            let p = p.trim_start_matches("./").trim_end_matches('/');
            let named = |at: &Path| std::fs::read(at.join("package.json")).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()).is_some_and(|v| v["name"] == *p);
            all.into_iter().find(|at| named(at) || at.ends_with(p))
        }
        (None, Some(f)) => Some(dir.join(f)),
        (None, None) => Some(dir.to_owned()),
    }
}

pub fn deps_only_order(command: &str, dir: &Path) -> bool {
    if command.contains("--no-deps") {
        return false;
    }
    let Some(at) = scripts_in(command).last().and_then(|s| package_at(s, dir)).or_else(|| Some(dir.to_owned())) else { return false };
    let text = ["ts", "js", "mjs", "cjs", "mts"].iter().find_map(|e| std::fs::read_to_string(at.join(format!("playwright.config.{e}"))).ok()).unwrap_or_default();
    let lower = text.to_ascii_lowercase();
    lower.contains("dependencies:") && !["setup", "teardown", "storagestate", "login", "auth"].iter().any(|w| lower.contains(w))
}

fn alone(command: String, dir: &Path) -> String {
    if deps_only_order(&command, dir) { format!("{command} --no-deps") } else { command }
}

pub fn only_these(command: &str, dir: &Path, specs: &[String]) -> Option<String> {
    only(command, specs).map(|c| alone(c, dir))
}

fn browser_body(script: Script, dir: &Path) -> Option<(Script, String)> {
    let read = |at: &Path| std::fs::read(at.join("package.json")).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
    let found = match (&script.package, &script.folder) {
        (Some(p), _) => {
            let mut all = Vec::new();
            packages(&top(dir), 3, &mut all);
            let p = p.trim_start_matches("./").trim_end_matches('/');
            all.into_iter().find_map(|at| read(&at).filter(|v| v["name"] == *p || at.ends_with(p)))
        }
        (None, Some(f)) => read(&dir.join(f)),
        (None, None) => read(dir),
    }?;
    let body = found["scripts"][&script.name].as_str()?.to_owned();
    read_shell(&body).pieces.iter().any(|p| suite_args(p).is_some()).then_some((script, body))
}

pub fn browser_script_here(command: &str, dir: &Path) -> bool {
    browser_command(command, dir).is_some_and(|(s, _)| !narrowed(&s.asked))
}

fn runs_playwright(command: &str, dir: &Path) -> Option<Vec<String>> {
    let last = read_shell(command).pieces.pop()?;
    if let Some(args) = suite_args(&last) {
        let first = plain(bare(&last).first()?);
        let cypress = last.iter().any(|w| plain(w).starts_with("cypress"));
        return (!cypress && !matches!(first.as_str(), "make" | "npm" | "just" | "task")).then(|| args.to_vec());
    }
    let (script, body) = browser_command(command, dir)?;
    let whole = read_shell(&body).pieces;
    let same = plain(bare(&last).first()?);
    (whole.len() == 1 && plain(bare(&whole[0]).first()?) == "playwright" && matches!(same.as_str(), "pnpm" | "yarn" | "bun")).then(|| suite_args(&whole[0]).unwrap_or_default().iter().chain(&script.asked).cloned().collect())
}

pub fn splits(command: &str, dir: &Path) -> bool {
    let last = read_shell(command).pieces.pop().unwrap_or_default();
    let ends = last.last().is_some_and(|w| command.trim_end().trim_end_matches(['\'', '"']).ends_with(w.as_str())) && unsent(&last).len() == last.len();
    ends && !command.contains("--shard") && runs_playwright(command, dir).is_some_and(|args| !args.iter().any(|a| a.starts_with("--shard")))
}

pub fn specs_of(command: &str, dir: &Path) -> Option<Vec<String>> {
    let args = runs_playwright(command, dir)?;
    Some(positionals(&args).into_iter().filter(|a| !WHOLE_FOLDERS.contains(&a.trim_start_matches("./").trim_end_matches('/'))).cloned().collect())
}

pub fn specs_named(command: &str, dir: &Path) -> usize {
    runs_playwright(command, dir).map_or(0, |args| positionals(&args).iter().filter(|a| a.contains(".spec.") || a.contains(".e2e.") || a.contains(".test.")).count())
}

pub fn only_here(command: &str, dir: &Path, specs: &[String]) -> Option<String> {
    if specs.is_empty() {
        return None;
    }
    if let Some(c) = only(command, specs) {
        return Some(alone(c, dir));
    }
    let (script, body) = browser_command(command, dir)?;
    let words = read_shell(&body).pieces.pop()?;
    let args = suite_args(&words)?;
    if plain(bare(&words).first()?) != "playwright" {
        return None;
    }
    let files = positionals(args);
    let flags: Vec<&String> = args.iter().filter(|a| !files.iter().any(|f| std::ptr::eq(*f, *a))).collect();
    let (before, _) = command.rsplit_once(&format!(" {}", script.name))?;
    let before = before.trim_end().strip_suffix(" run").unwrap_or(before.trim_end());
    let quoted = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    if !plain(before.rsplit([' ', '\n']).find(|w| MANAGERS[..4].contains(&plain(w).as_str()))?).eq("pnpm") {
        return None;
    }
    let mut out = format!("{before} exec playwright test");
    for f in flags {
        out.push_str(&format!(" {}", quoted(f)));
    }
    for s in specs {
        out.push_str(&format!(" {}", quoted(s)));
    }
    Some(alone(out, dir))
}

fn seconds(words: &[String]) -> f64 {
    words
        .iter()
        .map(|w| {
            let (n, by) = match w.chars().last() {
                Some('m') => (&w[..w.len() - 1], 60.0),
                Some('h') => (&w[..w.len() - 1], 3600.0),
                Some('s') => (&w[..w.len() - 1], 1.0),
                _ => (w.as_str(), 1.0),
            };
            n.parse::<f64>().unwrap_or(0.0) * by
        })
        .sum()
}

pub fn too_much(command: &str, background: bool, pictures: &[String], suite_is_mine: bool) -> Option<&'static str> {
    let read = read_shell(&without_documents(command));
    let loops = read.pieces.iter().any(|p| matches!(p[0].as_str(), "for" | "while" | "until"));
    let shots: Vec<Vec<String>> = pictures.iter().filter_map(|p| read_shell(p).pieces.pop()).map(|p| bare(&p).to_vec()).filter(|p| !p.is_empty()).collect();
    for piece in &read.pieces {
        let words = bare(piece);
        if words.first().is_some_and(|w| plain(w) == "sleep") && !background && seconds(&words[1..]) >= if loops { LONG_POLL } else { LONG_SLEEP } {
            return Some(WAIT);
        }
        let paged = piece.iter().take(piece.len() - words.len()).any(|w| w.starts_with("TESSEL_PAGES="));
        if !suite_is_mine && !paged && shots.iter().any(|s| unsent(words).into_iter().eq(s)) {
            return Some(PICTURES);
        }
        if !suite_is_mine && suite_args(piece).is_some_and(|args| !narrowed(args)) {
            return Some(SUITE);
        }
    }
    None
}

pub fn suite_is_its_job(spec: &str) -> bool {
    crate::task::owns(spec).iter().filter(|p| !p.starts_with('!')).any(|p| {
        let p = p.trim_end_matches('/').to_ascii_lowercase();
        p.contains("playwright.config") || p.contains("cypress.config") || p.ends_with("/e2e") || p == "e2e"
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_that_runs_a_browser_is_known_by_what_it_does_not_by_its_name() {
        let dir = std::env::temp_dir().join(format!("tessel-scripts-{}", std::process::id()));
        let docs = dir.join("apps/ui-docs");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(dir.join("package.json"), r#"{"name": "all", "scripts": {"lint": "eslint .", "check": "playwright test"}}"#).unwrap();
        std::fs::write(docs.join("package.json"), r#"{"name": "@x/docs", "scripts": {"test:sweeps": "playwright test --no-deps tests/cards.spec.ts tests/layout.spec.ts", "test": "vitest run", "test:contrast": "playwright test contrast.spec.ts"}}"#).unwrap();
        let sweeps = "PORT=${P:-1} C=$(command -v chromium || true) pnpm --filter ui-docs test:sweeps";
        for yes in [sweeps, "pnpm --filter @x/docs run test:contrast --shard=1/2", "cd apps/ui-docs && pnpm test:sweeps", "pnpm check", "pnpm -C apps/ui-docs test:contrast 2>&1 | tail"] {
            assert!(browser_script_here(yes, &dir), "{yes}");
        }
        for no in ["pnpm lint", "pnpm --filter ui-docs test", "pnpm --filter gone test:sweeps", "cargo test", "pnpm install --frozen-lockfile", "LOOK=off pnpm --filter ui-docs test:contrast motion.spec.ts --repeat-each=20 2>&1 | tail -5", "pnpm --filter @x/docs run test:sweeps -g 'one card'"] {
            assert!(!browser_script_here(no, &dir), "{no}");
        }
        assert!(browser_script_here(sweeps, &docs), "from inside a package too");
        assert_eq!(only_here(sweeps, &dir, &["layout.spec.ts".into()]).unwrap(), "PORT=${P:-1} C=$(command -v chromium || true) pnpm --filter ui-docs exec playwright test '--no-deps' 'layout.spec.ts'");
        assert_eq!(only_here("pnpm --filter @x/docs run test:contrast --shard=1/2", &dir, &["contrast.spec.ts".into()]).unwrap(), "pnpm --filter @x/docs exec playwright test 'contrast.spec.ts'");
        assert!(splits(sweeps, &dir) && splits("pnpm --filter ui-docs exec playwright test 'a.spec.ts'", &dir));
        for not in ["pnpm --filter @x/docs run test:contrast --shard=1/2", "npm run e2e", "npx cypress run", "pnpm lint", "npx playwright test | tail", "npx playwright test > out.log", "npx playwright test &"] {
            assert!(!splits(not, &dir), "{not}");
        }
        assert_eq!((specs_named("P=1 pnpm --filter ui-docs exec playwright test 'a.spec.ts' 'b.spec.ts' -g x", &dir), specs_named("pnpm lint", &dir)), (2, 0));
        let whole = "P=1 pnpm --filter ui-docs exec playwright test";
        assert_eq!(only_these(whole, &dir, &["a.spec.ts".into()]).unwrap(), format!("{whole} 'a.spec.ts'"));
        std::fs::write(docs.join("playwright.config.ts"), "projects: [{ name: 'a' }, { name: 'sweeps', dependencies: ['a'] }]").unwrap();
        assert_eq!(only_these(whole, &dir, &["a.spec.ts".into()]).unwrap(), format!("{whole} 'a.spec.ts' --no-deps"), "one file doesn't bring the whole suite along");
        assert!(deps_only_order(whole, &dir) && !deps_only_order("pnpm --filter ui-docs exec playwright test --no-deps", &dir));
        std::fs::write(docs.join("playwright.config.ts"), "projects: [{ name: 'setup' }, { name: 'a', dependencies: ['setup'] }]").unwrap();
        assert_eq!(only_these(whole, &dir, &["a.spec.ts".into()]).unwrap(), format!("{whole} 'a.spec.ts'"), "signing in first is a real need");
        std::fs::remove_file(docs.join("playwright.config.ts")).unwrap();
        assert_eq!(only_here("pnpm lint", &dir, &["a.spec.ts".into()]), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_whole_browser_suite_is_too_much_and_the_specs_of_a_change_are_not() {
        for whole in [
            "pnpm --filter ui-docs test:e2e",
            "cd apps/ui-docs && npx playwright test",
            "UI_DOCS_PORT=${TESSEL_PORT:-5180} PW_CHROMIUM_PATH=${PW_CHROMIUM_PATH:-$(command -v chromium || true)} pnpm --filter ui-docs test:e2e 2>&1 | tail -40",
            "LOOK_DRIFT=off pnpm --filter frontend test:look",
            "pnpm --filter ui-docs exec playwright test --workers=8 --reporter=line",
            "timeout 600 pnpm -F ui-docs run test:e2e -- --workers 4",
            "npx -y playwright@1 test tests/",
            "node_modules/.bin/playwright test --project chromium > /tmp/out 2>&1",
            "yarn cypress run",
            "npm run e2e",
            "make e2e",
            "pnpm lint && pnpm test:e2e",
            "python3 - <<'EOF'\nx = 1\nEOF\nnpx playwright test",
        ] {
            assert_eq!(too_much(whole, false, &[], false), Some(SUITE), "{whole}");
            assert_eq!(too_much(whole, true, &[], false), Some(SUITE), "in the background it costs the same: {whole}");
            assert_eq!(too_much(whole, false, &[], true), None, "{whole}");
        }
        for fine in [
            "pnpm --filter ui-docs test:e2e tests/overlays.spec.ts",
            "pnpm --filter ui-docs exec playwright test overlays -g 'opens from its trigger'",
            "npx playwright test --last-failed",
            "npx playwright test --grep=menus",
            "npx playwright install chromium",
            "npx -y playwright@1 screenshot --viewport-size=390,844 http://127.0.0.1:4000/ $TESSEL_SHOTS/a.png",
            "npx playwright test --list | tail -3",
            "pnpm add -D @playwright/test",
            "pnpm --filter @orchardlabs/ui test",
            "pnpm check:types && pnpm lint",
            "cat apps/ui-docs/playwright.config.ts",
            "python3 - <<'EOF'\nrun = '''\nnpx playwright test\nsleep 60\n'''\nEOF\necho ok",
            "cat <<EOF > run.sh\npnpm test:e2e\nEOF",
            "git commit -m 'fix: pnpm test:e2e is quick again'",
            "grep -rn 'playwright test' package.json",
            "cargo test look",
            "node --test tests/look/units.test.mjs",
        ] {
            assert_eq!(too_much(fine, false, &[], false), None, "{fine}");
        }
    }

    #[test]
    fn waiting_in_a_sleep_is_stopped_and_a_short_poll_is_not() {
        for long in ["sleep 60", "sleep 2m && cat out", "while ! grep -q done log; do sleep 30; done", "for i in $(seq 1 54); do if ! pgrep -f 'x' >/dev/null; then break; fi; sleep 10; done; tail log", "timeout 900 sleep 600"] {
            assert_eq!(too_much(long, false, &[], false), Some(WAIT), "{long}");
            assert_eq!(too_much(long, true, &[], false), None, "{long}");
        }
        for short in ["sleep 2", "until curl -sf http://localhost:3000; do sleep 1; done", "echo sleep 60", "sleep 5; tail log"] {
            assert_eq!(too_much(short, false, &[], false), None, "{short}");
        }
    }

    #[test]
    fn the_whole_app_isn_t_photographed_for_one_part_of_it() {
        let look = ["node scripts/look/index.mjs".to_owned()];
        for whole in ["node scripts/look/index.mjs", "export TESSEL_PORT=41000; node scripts/look/index.mjs > /tmp/look.log 2>&1", "TESSEL_SHOTS=/tmp/x node scripts/look/index.mjs | tail"] {
            assert_eq!(too_much(whole, true, &look, false), Some(PICTURES), "{whole}");
        }
        for some in ["TESSEL_PAGES=/menus node scripts/look/index.mjs", "node scripts/look/index.mjs overlays", "cat scripts/look/index.mjs"] {
            assert_eq!(too_much(some, false, &look, false), None, "{some}");
        }
    }

    #[test]
    fn a_suite_runs_only_the_specs_it_s_told() {
        let suite = "PORT=${TESSEL_PORT:-5180} pnpm --filter ui-docs test:e2e";
        assert!(browser_suite(suite) && !browser_suite("pnpm --filter ui test"));
        assert_eq!(only(suite, &["motion.spec.ts".into()]).as_deref(), Some("PORT=${TESSEL_PORT:-5180} pnpm --filter ui-docs test:e2e 'motion.spec.ts'"));
        assert_eq!(only(suite, &[]), None);
        assert_eq!(only("cargo test", &["a.spec.ts".into()]), None);
        assert_eq!(only("pnpm test:e2e && echo ok", &["a.spec.ts".into()]), None, "the names would go to the wrong command");
    }

    #[test]
    fn who_builds_the_suite_may_run_it() {
        assert!(suite_is_its_job("Do.\n\nOwns: `apps/ui-docs/playwright.config.ts`, `apps/ui-docs/tests/`"));
        assert!(suite_is_its_job("Owns: `tests/e2e/`"));
        assert!(!suite_is_its_job("Owns: `apps/ui-docs/tests/overlays.spec.ts`, `src/e2e.ts`"));
    }
}
