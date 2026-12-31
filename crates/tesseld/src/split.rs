use crate::hub::HubMsg;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tessel_proto::checks::{CheckRan, ChecksAsk, Heavy};
use tessel_proto::proof::Verified;
use tokio::sync::mpsc;

const TAKEN_IN: Duration = Duration::from_secs(60);
const DONE_IN: Duration = Duration::from_secs(45 * 60);
const FEW_SPECS: usize = 3;
pub const MOST_BOXES: usize = 12;
const MOST_PIECES: usize = 6;
const PIECE_MS: u64 = 4 * 60_000;
const UNKNOWN_MS: u64 = 6 * 60_000;
const SPEC_MS: u64 = 75_000;
const START_MS: u64 = 60_000;
const NO_FASTER: f64 = 1.7;
const LOOK_AGAIN: Duration = Duration::from_secs(2);

pub enum Answer {
    Taken,
    Ran(CheckRan),
}

#[derive(Clone)]
pub struct Helpers {
    hub: mpsc::UnboundedSender<HubMsg>,
}

pub struct Away {
    id: String,
    ws: PathBuf,
    at: String,
    hub: mpsc::UnboundedSender<HubMsg>,
    answers: mpsc::UnboundedReceiver<Answer>,
    taken: bool,
    began: tokio::time::Instant,
    ran: HashMap<String, CheckRan>,
    heavy: Vec<String>,
    halves: HashMap<String, Vec<String>>,
}

fn half(command: &str) -> Option<(String, usize, usize)> {
    let (whole, shard) = command.trim_end().rsplit_once(" --shard=")?;
    let (i, n) = shard.split_once('/')?;
    Some((whole.to_owned(), i.parse().ok()?, n.parse().ok()?))
}

fn made_whole(commands: &[String]) -> HashMap<String, Vec<String>> {
    let mut all: HashMap<String, Vec<(usize, usize, String)>> = HashMap::new();
    for c in commands {
        if let Some((whole, i, n)) = half(c) {
            all.entry(whole).or_default().push((i, n, c.clone()));
        }
    }
    all.retain(|whole, parts| {
        parts.sort();
        let n = parts.len();
        !commands.contains(whole) && n > 1 && parts.iter().enumerate().all(|(at, (i, of, _))| *i == at + 1 && *of == n)
    });
    all.into_iter().map(|(whole, parts)| (whole, parts.into_iter().map(|(_, _, c)| c).collect())).collect()
}

async fn git(ws: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.env("GIT_OPTIONAL_LOCKS", "0").arg("-C").arg(ws).args(args).stdin(std::process::Stdio::null()).kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(90), cmd.output()).await.ok()?.ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

pub fn heavy(ws: &Path, commands: &[String]) -> Vec<Heavy> {
    commands
        .iter()
        .filter_map(|c| {
            let whole = tessel_proto::shell::browser_suite(c) || tessel_proto::shell::browser_script_here(c, ws);
            let specs = if whole { 0 } else { tessel_proto::shell::specs_named(c, ws) };
            (whole || specs > FEW_SPECS).then(|| Heavy { command: c.clone(), splits: tessel_proto::shell::splits(c, ws), loose: tessel_proto::shell::deps_only_order(c, ws), specs })
        })
        .collect()
}

impl Helpers {
    pub fn new(hub: mpsc::UnboundedSender<HubMsg>) -> Self {
        Self { hub }
    }

    pub async fn start(&self, ws: &Path, root: &Path, commands: &[String]) -> Option<Away> {
        let halves = made_whole(commands);
        let mut asked: Vec<String> = commands.iter().filter(|c| !halves.values().flatten().any(|h| h == *c)).cloned().collect();
        asked.extend(halves.keys().cloned());
        let heavy = heavy(ws, &asked);
        let halves: HashMap<String, Vec<String>> = halves.into_iter().filter(|(whole, _)| heavy.iter().any(|h| h.command == *whole)).collect();
        if heavy.is_empty() || !git(ws, &["status", "--porcelain"]).await?.is_empty() {
            return None;
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        let at = format!("refs/tessel/check/{id}");
        let sha = git(ws, &["rev-parse", "HEAD"]).await?;
        git(ws, &["push", "-q", "origin", &format!("HEAD:{at}")]).await?;
        let (tx, answers) = mpsc::unbounded_channel();
        let ask = ChecksAsk {
            id: id.clone(),
            repo: root.to_string_lossy().into_owned(),
            at: at.clone(),
            sha,
            setup: crate::setup::load(ws, root).setup.unwrap_or_default(),
            first: commands.iter().filter(|c| crate::surely::installs(c)).cloned().collect(),
            heavy: heavy.clone(),
        };
        let away = Away { id, ws: ws.to_owned(), at, hub: self.hub.clone(), answers, taken: false, began: tokio::time::Instant::now(), ran: HashMap::new(), heavy: heavy.into_iter().flat_map(|h| halves.get(&h.command).cloned().unwrap_or_else(|| vec![h.command])).collect(), halves };
        self.hub.send(HubMsg::ChecksAsk { ask, answers: tx }).ok()?;
        Some(away)
    }
}

impl Away {
    pub fn has(&self, command: &str) -> bool {
        self.heavy.iter().any(|c| c == command)
    }

    pub fn cut_from(&self, command: &str) -> (String, Vec<String>) {
        let whole = self.halves.iter().find(|(_, parts)| parts.iter().any(|p| p == command));
        whole.map_or_else(|| (command.to_owned(), vec![command.to_owned()]), |(whole, parts)| (whole.clone(), parts.clone()))
    }

    pub fn sent(&self) -> Vec<String> {
        self.heavy.clone()
    }

    async fn hear(&mut self) -> bool {
        let until = self.began + if self.taken { DONE_IN } else { TAKEN_IN };
        match tokio::time::timeout_at(until, self.answers.recv()).await {
            Ok(Some(Answer::Taken)) => self.taken = true,
            Ok(Some(Answer::Ran(r))) => {
                for command in self.halves.get(&r.command).cloned().unwrap_or_else(|| vec![r.command.clone()]) {
                    self.ran.insert(command.clone(), CheckRan { command, ..r.clone() });
                }
            }
            Ok(None) | Err(_) => return false,
        }
        true
    }

    pub async fn lent(&mut self) -> bool {
        while !self.taken {
            if !self.hear().await {
                return false;
            }
        }
        true
    }

    pub async fn next(&mut self, left: &[String]) -> Option<(String, Option<(Verified, String)>)> {
        let mine: Vec<&String> = left.iter().filter(|c| self.has(c)).collect();
        let first = (*mine.first()?).clone();
        loop {
            let good = |r: &CheckRan| r.ran && (r.ok || crate::surely::tells(&r.output));
            let there = mine.iter().filter(|c| self.ran.get(**c).is_some_and(good)).min_by_key(|c| self.ran[**c].ok).map(|c| (*c).clone());
            if let Some(r) = there.and_then(|c| self.ran.remove(&c)) {
                let v = Verified { command: r.command.clone(), ok: r.ok, output: crate::proof::trimmed(&r.output), ms: r.ms, rule: None };
                return Some((r.command, Some((v, r.output))));
            }
            if mine.iter().all(|c| self.ran.contains_key(*c)) {
                return Some((first, None));
            }
            if !self.hear().await {
                return Some((first, None));
            }
        }
    }
}

impl Drop for Away {
    fn drop(&mut self) {
        let _ = self.hub.send(HubMsg::ChecksOver { id: self.id.clone() });
        let (ws, at) = (self.ws.clone(), self.at.clone());
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move { git(&ws, &["push", "-q", "origin", &format!(":{at}")]).await });
        }
    }
}

pub struct Trying {
    pub tree: String,
    pub commands: Vec<String>,
    pub done: tokio::sync::watch::Receiver<bool>,
    pub stop: tokio::task::AbortHandle,
}

impl Drop for Trying {
    fn drop(&mut self) {
        self.stop.abort();
    }
}

pub struct Suites {
    pub ws: PathBuf,
    pub root: PathBuf,
    pub verify: Vec<String>,
    pub base: String,
    pub changed: Vec<String>,
    pub sha: String,
    pub known: crate::passed::Passed,
}

struct Doubted {
    parts: Vec<String>,
    first: (Verified, String),
}

struct Heard<'a, F: Fn(String)> {
    sha: &'a str,
    known: crate::passed::Passed,
    proof: tessel_proto::proof::Proof,
    tell: F,
}

impl<F: Fn(String)> Heard<'_, F> {
    fn settle(&mut self, v: Verified, parts: &[String]) {
        if v.ok {
            for command in parts {
                self.known.remember(&Verified { command: command.clone(), ..v.clone() });
            }
        } else {
            (self.tell)(failed(self.sha, &v));
        }
        self.proof.verify.push(v);
    }

    fn outdated(&mut self, d: Doubted) {
        let v = Verified { output: format!("(not run again here: you've changed things since)\n{}", d.first.0.output), ..d.first.0 };
        self.settle(v, &d.parts);
    }

    async fn same(&self, ws: &Path) -> bool {
        crate::passed::tree(ws).await.as_deref() == Some(self.known.tree.as_str())
    }
}

impl Suites {
    pub async fn run(self, mut away: Away, tell: impl Fn(String)) -> (String, Option<usize>) {
        let Suites { ws, root, verify, base, changed, sha, known } = self;
        let (ws, changed) = (&ws, &changed);
        let against = &crate::surely::Against { root: &root, base: &base, verify: &verify };
        let mut heard = Heard { sha: &sha, known, proof: Default::default(), tell };
        let mut left = away.sent();
        let mut all = true;
        let mut doubted: std::collections::VecDeque<Doubted> = Default::default();
        let mut again: Option<(Vec<String>, std::pin::Pin<Box<dyn Future<Output = Verified> + Send + '_>>)> = None;
        loop {
            if !doubted.is_empty() && !heard.same(ws).await {
                doubted.drain(..).for_each(|d| heard.outdated(d));
            }
            if again.is_none()
                && let Some(d) = doubted.pop_front()
            {
                again = Some((d.parts, Box::pin(async move { crate::surely::after(ws, &d.first.0.command.clone(), d.first, true, Some(against), changed).await })));
            }
            if left.is_empty() && again.is_none() {
                break;
            }
            tokio::select! {
                next = away.next(&left), if !left.is_empty() => {
                    let Some((command, first)) = next else {
                        (all, left) = (false, Vec::new());
                        continue;
                    };
                    let (whole, parts) = away.cut_from(&command);
                    left.retain(|c| !parts.contains(c));
                    match first {
                        Some((v, said)) => {
                            let v = Verified { command: whole, ..v };
                            if v.ok { heard.settle(v, &parts) } else { doubted.push_back(Doubted { parts, first: (v, said) }) }
                        }
                        None => all = false,
                    }
                }
                v = async { again.as_mut().expect("one is running").1.as_mut().await }, if again.is_some() => {
                    let parts = again.take().map(|(parts, _)| parts).unwrap_or_default();
                    heard.settle(v, &parts);
                }
                _ = tokio::time::sleep(LOOK_AGAIN), if !doubted.is_empty() => {}
            }
        }
        let problems = all.then(|| crate::board::kinds_left(&heard.proof));
        (said(&sha, &heard.proof.verify), problems)
    }
}

fn failed(sha: &str, v: &Verified) -> String {
    let at: String = sha.chars().take(9).collect();
    format!("One of the browser suites failed on your commit {at}, on another computer:\n\n✗ {}\n{}\n\nFix what's real as you go on. The other suites are still running.", v.command, v.output)
}

fn said(sha: &str, ran: &[Verified]) -> String {
    let at: String = sha.chars().take(9).collect();
    let bad: Vec<&Verified> = ran.iter().filter(|v| !v.ok).collect();
    if ran.is_empty() {
        return format!("The browser suites couldn't run on other computers for your commit {at}. They run when you stop.");
    }
    if bad.is_empty() {
        return format!("All {} browser suites passed on your commit {at}. They only run again if the code changes.", ran.len());
    }
    let names: Vec<String> = bad.iter().map(|v| format!("✗ {}", v.command)).collect();
    format!("All the browser suites have run on your commit {at}. {} of {} failed, as you heard:\n{}\n\nOnce those are fixed, commit and call tessel_prove again for another full run.", bad.len(), ran.len(), names.join("\n"))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Took {
    pub ms: u64,
    #[serde(default)]
    pub whole: bool,
    #[serde(default)]
    pub cut: usize,
}

type Times = BTreeMap<String, BTreeMap<String, Took>>;

pub fn times(home: &Path) -> Times {
    std::fs::read(home.join("check-times.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn keep_times(home: &Path, repo: &str, learned: BTreeMap<String, Took>) {
    let mut all = times(home);
    all.entry(repo.to_owned()).or_default().extend(learned);
    if let Ok(b) = serde_json::to_vec_pretty(&all) {
        let _ = std::fs::write(home.join("check-times.json"), b);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub command: String,
    pub run: String,
    pub ms: u64,
}

pub fn plan(heavy: &[Heavy], took: &BTreeMap<String, Took>, most: usize) -> Vec<Vec<Piece>> {
    let mut pieces: Vec<Piece> = Vec::new();
    for h in heavy {
        let known = took.get(&h.command);
        let ms = known.map_or(if h.specs > 0 { START_MS + SPEC_MS * h.specs as u64 } else { UNKNOWN_MS }, |t| t.ms);
        let may = h.splits && (known.is_some_and(|t| !t.whole) || (known.is_none() && h.specs > 0));
        let n = if may { (ms.div_ceil(PIECE_MS) as usize).max(known.map_or(0, |t| t.cut)).clamp(1, MOST_PIECES) } else { 1 };
        for i in 1..=n {
            let run = if n == 1 { h.command.clone() } else { format!("{}{} --shard={i}/{n}", h.command.trim_end(), if h.loose { " --no-deps" } else { "" }) };
            pieces.push(Piece { command: h.command.clone(), run, ms: if n == 1 { ms } else { START_MS + ms.saturating_sub(START_MS) / n as u64 } });
        }
    }
    let total: u64 = pieces.iter().map(|p| p.ms).sum();
    let longest = pieces.iter().map(|p| p.ms).max().unwrap_or(0).max(PIECE_MS);
    let boxes = (total.div_ceil(longest) as usize).clamp(1, most.max(1)).min(pieces.len().max(1));
    pieces.sort_by_key(|p| std::cmp::Reverse(p.ms));
    let mut out: Vec<Vec<Piece>> = vec![Vec::new(); boxes];
    for p in pieces {
        let least = out.iter_mut().min_by_key(|b| b.iter().map(|p| p.ms).sum::<u64>()).expect("at least one box");
        least.push(p);
    }
    out.retain(|b| !b.is_empty());
    out
}

#[derive(Default)]
pub struct Gathered {
    due: HashMap<String, usize>,
    parts: HashMap<String, Vec<CheckRan>>,
}

impl Gathered {
    pub fn new(plan: &[Vec<Piece>]) -> Self {
        let mut due: HashMap<String, usize> = HashMap::new();
        for p in plan.iter().flatten() {
            *due.entry(p.command.clone()).or_default() += 1;
        }
        Self { due, parts: HashMap::new() }
    }

    pub fn add(&mut self, part: CheckRan) -> Option<(CheckRan, u64)> {
        let command = part.command.clone();
        let due = *self.due.get(&command)?;
        let parts = self.parts.entry(command.clone()).or_default();
        parts.push(part);
        let failed = parts.iter().any(|p| p.ran && !p.ok);
        if parts.len() < due && !failed {
            return None;
        }
        self.due.remove(&command);
        let parts = self.parts.remove(&command)?;
        let whole = CheckRan {
            command,
            ran: failed || parts.iter().all(|p| p.ran),
            ok: parts.iter().all(|p| p.ran && p.ok),
            ms: parts.iter().map(|p| p.ms).max().unwrap_or(0),
            output: parts.iter().filter(|p| !failed || !p.ok).map(|p| p.output.as_str()).collect::<Vec<_>>().join("\n"),
        };
        Some((whole, parts.iter().map(|p| p.ms).sum()))
    }
}

pub fn queue(plan: &[Vec<Piece>]) -> std::collections::VecDeque<Piece> {
    let mut all: Vec<Piece> = plan.iter().flatten().cloned().collect();
    all.sort_by_key(|p| std::cmp::Reverse(p.ms));
    all.into()
}

pub fn learn(took: &mut BTreeMap<String, Took>, command: &str, pieces: usize, sum_ms: u64, longest_ms: u64) {
    let work = sum_ms.saturating_sub(START_MS * pieces.saturating_sub(1) as u64);
    let was = took.get(command).copied();
    let no_faster = pieces > 1 && was.is_some_and(|w| work as f64 > w.ms as f64 * NO_FASTER);
    let cut = if pieces > 1 && longest_ms > PIECE_MS * 3 / 2 { pieces + 1 } else { was.map_or(0, |w| w.cut) };
    let next = match was {
        Some(w) if no_faster => Took { ms: w.ms, whole: true, cut: 0 },
        Some(w) => Took { ms: work, whole: w.whole, cut },
        None => Took { ms: work, whole: false, cut },
    };
    took.insert(command.to_owned(), next);
}

pub const RUN: &str = r#"umask 077
d="$HOME/.cache/tessel-checks"
rm -rf "$d"
mkdir -p "$d"
gone() { echo "$1" > "$d/failed"; exit 1; }
(
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
cd "$REPO" || gone "the image has no copy of the project"
git -c credential.helper= -c "credential.helper=!f() { echo username=x-access-token; echo password=$GHT; }; f" fetch -q origin "$AT" || gone "couldn't fetch the work"
unset GHT GH_TOKEN GITHUB_TOKEN
git checkout -q --detach --force "$SHA" || gone "couldn't check out the work"
if [ -n "$SETUP" ]; then printf %s "$SETUP" | base64 -d > "$d/setup"; TESSEL_ROOT_PATH="$REPO" TESSEL_WORKSPACE_PATH="$REPO" sh "$d/setup" < /dev/null || gone "its setup failed"; fi
for c in $FIRST; do printf %s "$c" | base64 -d > "$d/first"; sh "$d/first" < /dev/null || gone "an install failed"; done
n=0
for c in $ITEMS; do
  printf %s "$c" | base64 -d > "$d/$n.sh"
  s=$(date +%s)
  timeout 1500 sh "$d/$n.sh" > "$d/$n.out" 2>&1 < /dev/null
  r=$?
  echo "$r $(( $(date +%s) - s ))" > "$d/$n.tmp" && mv "$d/$n.tmp" "$d/$n.rc"
  n=$((n + 1))
done
) > "$d/log" 2>&1
"#;

pub const MORE: &str = r#"umask 077
d="$HOME/.cache/tessel-checks"
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
cd "$REPO" || exit 1
printf %s "$ITEM" | base64 -d > "$d/$N.sh"
s=$(date +%s)
timeout 1500 sh "$d/$N.sh" > "$d/$N.out" 2>&1 < /dev/null
r=$?
echo "$r $(( $(date +%s) - s ))" > "$d/$N.tmp" && mv "$d/$N.tmp" "$d/$N.rc"
"#;

pub const LOOK: &str = r#"d="$HOME/.cache/tessel-checks"
[ -f "$d/failed" ] && { echo "failed $(head -c 200 "$d/failed") $(tail -n 2 "$d/log" | head -c 400 | tr '\n' ' ')"; exit 0; }
[ -f "$d/$N.rc" ] || { echo waiting; exit 0; }
echo "done $(cat "$d/$N.rc")"
tail -c 120000 "$d/$N.out"
"#;

#[derive(Debug, PartialEq)]
pub enum Seen {
    Waiting,
    Failed(String),
    Done { ok: bool, ms: u64, output: String },
}

pub fn seen(text: &str) -> Seen {
    let (head, rest) = text.split_once('\n').unwrap_or((text, ""));
    if let Some(why) = head.strip_prefix("failed ") {
        return Seen::Failed(why.trim().to_owned());
    }
    let mut said = head.strip_prefix("done ").unwrap_or_default().split_whitespace();
    match (said.next().and_then(|r| r.parse::<i64>().ok()), said.next().and_then(|s| s.parse::<u64>().ok())) {
        (Some(rc), Some(secs)) => Seen::Done { ok: rc == 0, ms: secs * 1000, output: rest.to_owned() },
        _ => Seen::Waiting,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(command: &str, splits: bool) -> Heavy {
        Heavy { command: command.into(), splits, specs: 0, loose: false }
    }

    #[tokio::test]
    async fn a_failure_is_heard_first_and_what_no_helper_ran_comes_last() {
        let (hub, _kept) = mpsc::unbounded_channel();
        let (tx, answers) = mpsc::unbounded_channel();
        let all: Vec<String> = ["a", "b", "c", "light"].map(str::to_owned).to_vec();
        let mut away = Away { id: "x".into(), ws: "/nowhere".into(), at: "refs/x".into(), hub, answers, taken: false, began: tokio::time::Instant::now(), ran: HashMap::new(), heavy: all[..3].to_vec(), halves: HashMap::new() };
        let ran = |command: &str, ran: bool, ok: bool, output: &str| Answer::Ran(CheckRan { command: command.into(), ran, ok, ms: 1, output: output.into() });
        for a in [Answer::Taken, ran("a", false, false, ""), ran("c", true, false, "test one ... ok\ntest two ... FAILED")] {
            tx.send(a).ok().unwrap();
        }
        let (command, first) = away.next(&all).await.unwrap();
        assert!(command == "c" && !first.unwrap().0.ok);
        tx.send(ran("b", true, true, "")).ok().unwrap();
        let left = ["a", "b", "light"].map(str::to_owned);
        assert!(matches!(away.next(&left).await, Some((c, Some((v, _)))) if c == "b" && v.ok));
        assert!(matches!(away.next(&left[..1]).await, Some((c, None)) if c == "a"), "it runs here");
        assert!(away.next(&left[2..]).await.is_none(), "nothing left was sent away");
        let (hub, _kept) = mpsc::unbounded_channel();
        let (tx, answers) = mpsc::unbounded_channel();
        let mut broken = Away { id: "y".into(), ws: "/nowhere".into(), at: "refs/y".into(), hub, answers, taken: true, began: tokio::time::Instant::now(), ran: HashMap::new(), heavy: vec!["a".into()], halves: HashMap::new() };
        tx.send(ran("a", true, false, "chromium: not found")).ok().unwrap();
        assert!(matches!(broken.next(&all).await, Some((_, None))), "a helper that can't run tests at all blames nobody");
    }

    #[tokio::test]
    async fn a_check_cut_by_hand_is_sent_as_one_and_answers_for_each_half() {
        let c = |s: &[&str]| s.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let whole = made_whole(&c(&["pnpm lint", "x test --shard=2/2", "x test --shard=1/2", "y --shard=1/3", "y --shard=3/3", "z --shard=1/1"]));
        assert_eq!(whole, HashMap::from([("x test".to_owned(), c(&["x test --shard=1/2", "x test --shard=2/2"]))]), "only when every part is there");
        let (hub, _kept) = mpsc::unbounded_channel();
        let (tx, answers) = mpsc::unbounded_channel();
        let halves = c(&["x test --shard=1/2", "x test --shard=2/2"]);
        let mut away = Away { id: "z".into(), ws: "/nowhere".into(), at: "refs/z".into(), hub, answers, taken: true, began: tokio::time::Instant::now(), ran: HashMap::new(), heavy: halves.clone(), halves: whole };
        tx.send(Answer::Ran(CheckRan { command: "x test".into(), ran: true, ok: true, ms: 9, output: String::new() })).ok().unwrap();
        for left in [&halves[..], &halves[1..]] {
            assert!(matches!(away.next(left).await, Some((c, Some((v, _)))) if c == left[0] && v.ok && v.command == left[0]));
        }
    }

    #[tokio::test]
    async fn an_agent_hears_each_failure_when_its_found_and_how_it_all_went() {
        let d = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| crate::board::git(d.path(), args).unwrap_or_else(|| panic!("{args:?}"));
        for a in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["config", "commit.gpgsign", "false"], &["commit", "-q", "--allow-empty", "-m", "feat: start"]] {
            git(a);
        }
        let known = crate::passed::here(d.path()).await.unwrap();
        std::fs::write(d.path().join("since"), "loose").unwrap();
        let (hub, _kept) = mpsc::unbounded_channel();
        let (tx, answers) = mpsc::unbounded_channel();
        let ran = |command: &str, ok: bool, output: &str| Answer::Ran(CheckRan { command: command.into(), ran: true, ok, ms: 1, output: output.into() });
        for a in [ran("a", true, ""), ran("b", false, "test one ... ok\ntest menu_closes ... FAILED")] {
            tx.send(a).ok().unwrap();
        }
        let away = Away { id: "x".into(), ws: d.path().into(), at: "refs/x".into(), hub, answers, taken: true, began: tokio::time::Instant::now(), ran: HashMap::new(), heavy: vec!["a".into(), "b".into()], halves: HashMap::new() };
        let suites = Suites { ws: d.path().into(), root: d.path().into(), verify: vec![], base: "HEAD".into(), changed: vec![], sha: "0123456789ab".into(), known };
        let heard = std::sync::Mutex::new(Vec::new());
        let (last, problems) = suites.run(away, |t| heard.lock().unwrap().push(t)).await;
        let heard = heard.into_inner().unwrap();
        assert!(heard.len() == 1 && heard[0].contains("commit 012345678") && heard[0].contains("- menu_closes") && heard[0].contains("you've changed things since"), "{heard:?}");
        assert!(problems == Some(1) && last.contains("1 of 2 failed, as you heard:\n✗ b") && !last.contains("menu_closes"), "{last}");
    }

    #[tokio::test]
    async fn one_failure_run_again_never_holds_up_word_of_the_others() {
        let d = tempfile::tempdir().unwrap();
        let ws = d.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let git = |args: &[&str]| crate::board::git(&ws, args).unwrap_or_else(|| panic!("{args:?}"));
        for a in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["config", "commit.gpgsign", "false"], &["commit", "-q", "--allow-empty", "-m", "feat: start"]] {
            git(a);
        }
        let known = crate::passed::here(&ws).await.unwrap();
        let (hub, _kept) = mpsc::unbounded_channel();
        let (tx, answers) = mpsc::unbounded_channel();
        let (began, go) = (d.path().join("began"), d.path().join("go"));
        let slow = format!("touch {}; until [ -f {} ]; do sleep 0.05; done; echo 'test one ... ok'", began.display(), go.display());
        let ran = |command: &str, output: &str| Answer::Ran(CheckRan { command: command.into(), ran: true, ok: false, ms: 1, output: output.into() });
        tx.send(ran(&slow, "test one ... ok\ntest menu_closes ... FAILED")).ok().unwrap();
        let halves = ["x test --shard=1/2", "x test --shard=2/2"].map(str::to_owned).to_vec();
        let heavy = std::iter::once(slow.clone()).chain(halves.clone()).collect();
        let away = Away { id: "x".into(), ws: ws.clone(), at: "refs/x".into(), hub, answers, taken: true, began: tokio::time::Instant::now(), ran: HashMap::new(), heavy, halves: HashMap::from([("x test".to_owned(), halves)]) };
        let suites = Suites { ws: ws.clone(), root: ws.clone(), verify: vec![], base: "HEAD".into(), changed: vec![], sha: "0123456789ab".into(), known };
        let heard = std::sync::Mutex::new(Vec::new());
        let told = |t: String| {
            heard.lock().unwrap().push(t);
            std::fs::write(&go, "").unwrap();
        };
        let meanwhile = async {
            while !began.exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            tx.send(ran("x test", "test two ... ok\ntest colours_read ... FAILED")).ok().unwrap();
            std::fs::write(ws.join("since"), "loose").unwrap();
        };
        let both = async { tokio::join!(suites.run(away, told), meanwhile) };
        let ((last, problems), ()) = tokio::time::timeout(Duration::from_secs(30), both).await.expect("the second failure is told while the first is still run again");
        let heard = heard.into_inner().unwrap();
        assert!(heard.len() == 1 && heard[0].contains("✗ x test\n") && heard[0].contains("- colours_read"), "a suite cut in two is told once: {heard:?}");
        assert!(problems == Some(1) && last.contains("1 of 2 failed"), "{last}");
    }

    #[test]
    fn heavy_checks_are_spread_so_the_boxes_finish_together() {
        let min = |m: u64| m * 60_000;
        let took = BTreeMap::from([("sweeps".to_owned(), Took { ms: min(14), whole: false, cut: 0 }), ("look".to_owned(), Took { ms: min(9), whole: false, cut: 0 }), ("e2e".to_owned(), Took { ms: min(9), whole: true, cut: 0 }), ("motion".to_owned(), Took { ms: min(3), whole: false, cut: 0 })]);
        let boxes = plan(&[h("sweeps", true), h("look", true), h("e2e", true), h("motion", true)], &took, 5);
        let runs: Vec<&str> = boxes.iter().flatten().map(|p| p.run.as_str()).collect();
        assert!(["sweeps --shard=1/4", "sweeps --shard=4/4", "look --shard=1/3", "look --shard=3/3", "e2e", "motion"].iter().all(|r| runs.contains(r)) && runs.len() == 9, "what was no faster in pieces stays whole: {runs:?}");
        let longest = boxes.iter().map(|b| b.iter().map(|p| p.ms).sum::<u64>()).max().unwrap();
        assert!(longest <= min(11), "35 minutes of checks in {} min on {} boxes", longest / 60_000, boxes.len());
        let first = plan(&[h("a", true), h("b", true)], &BTreeMap::new(), MOST_BOXES);
        assert_eq!((first.len(), first.iter().flatten().filter(|p| p.run.contains("--shard")).count()), (2, 0), "how long it takes whole is learned first");
        assert_eq!(plan(&[h("a", true), h("b", true), h("c", true)], &BTreeMap::new(), 2).len(), 2);
        assert_eq!(plan(&[Heavy { command: "x a b c d e f g h".into(), splits: true, specs: 8, loose: true }], &BTreeMap::new(), 5).iter().flatten().filter(|p| p.run.contains(" --no-deps --shard=")).count(), 3, "named specs are guessed from how many there are");
    }

    #[test]
    fn a_check_in_pieces_passes_only_when_every_piece_did() {
        let took = BTreeMap::from([("s".to_owned(), Took { ms: 8 * 60_000, whole: false, cut: 0 })]);
        let boxes = plan(&[h("s", true), h("t", false)], &took, 5);
        let ran = |command: &str, ran: bool, ok: bool| CheckRan { command: command.into(), ran, ok, ms: 5, output: format!("{command} {ok}") };
        let mut g = Gathered::new(&boxes);
        assert_eq!(g.add(ran("s", true, true)), None);
        let (whole, sum) = g.add(ran("s", true, true)).unwrap();
        assert!(whole.ran && whole.ok && whole.ms == 5 && sum == 10);
        let mut g = Gathered::new(&boxes);
        assert_eq!(g.add(ran("s", true, true)), None);
        let (whole, _) = g.add(ran("s", false, false)).unwrap();
        assert!(!whole.ran && !whole.ok, "a box that broke says nothing about the work");
        let mut g = Gathered::new(&boxes);
        let (whole, _) = g.add(ran("s", true, false)).unwrap();
        assert!(whole.ran && !whole.ok && whole.output == "s false", "one failure is enough to say so at once");
        assert_eq!(g.add(ran("s", true, true)), None, "and it's said once");
        assert_eq!(g.add(ran("never asked", true, true)), None);
    }

    #[test]
    fn it_learns_how_long_each_takes_and_how_finely_to_cut_it() {
        let took = |ms: u64, whole: bool, cut: usize| Took { ms, whole, cut };
        let mut t = BTreeMap::new();
        learn(&mut t, "s", 1, 600_000, 600_000);
        assert_eq!(t["s"], took(600_000, false, 0));
        learn(&mut t, "s", 2, 660_000, 330_000);
        assert_eq!(t["s"], took(600_000, false, 0), "starting twice isn't the check's own time");
        learn(&mut t, "s", 3, 720_000, 480_000);
        assert_eq!(t["s"], took(600_000, false, 4), "one piece was far longer than the others: cut finer next time");
        let pieces = plan(&[h("s", true)], &t, 12);
        assert_eq!(pieces.iter().flatten().count(), 4);
        assert!(queue(&pieces).iter().map(|p| p.ms).is_sorted_by(|a, b| a >= b));
        learn(&mut t, "s", 2, 1_200_000, 600_000);
        assert_eq!(t["s"], took(600_000, true, 0), "each piece ran nearly all of it");
        learn(&mut t, "s", 1, 500_000, 500_000);
        assert_eq!(t["s"], took(500_000, true, 0));
    }

    #[test]
    fn a_helper_runs_each_check_on_the_exact_work_and_keeps_no_key() {
        let d = tempfile::tempdir().unwrap();
        let (home, repo, bare) = (d.path().join("home"), d.path().join("repo"), d.path().join("origin.git"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        let git = |dir: &Path, args: &[&str]| crate::board::git(dir, args).unwrap_or_else(|| panic!("{args:?}"));
        for a in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["config", "commit.gpgsign", "false"]] {
            git(&repo, a);
        }
        std::fs::write(repo.join("a.txt"), "old\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-qm", "feat: start"]);
        git(d.path(), &["clone", "-q", "--bare", repo.to_str().unwrap(), bare.to_str().unwrap()]);
        git(&repo, &["remote", "add", "origin", bare.to_str().unwrap()]);
        std::fs::write(repo.join("a.txt"), "new\n").unwrap();
        git(&repo, &["commit", "-qam", "feat: new"]);
        let sha = git(&repo, &["rev-parse", "HEAD"]);
        git(&repo, &["push", "-q", "origin", "HEAD:refs/tessel/check/x"]);
        git(&repo, &["reset", "-q", "--hard", "HEAD~1"]);
        let bin = d.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("timeout"), "#!/bin/sh\nshift\nexec \"$@\"\n").unwrap();
        std::fs::set_permissions(bin.join("timeout"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let b64 = |s: &str| {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD.encode(s)
        };
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let sh = |script: &str, env: &[(&str, String)]| {
            let out = std::process::Command::new("sh").arg("-c").arg(script).env("HOME", &home).env("PATH", &path).env("REPO", &repo).envs(env.iter().cloned()).output().unwrap();
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        let items = [b64("cat a.txt; cat made; echo \"key:$GHT:\""), b64("echo 'test x ... FAILED'; exit 3")].join(" ");
        sh(RUN, &[("GHT", "secret".into()), ("AT", "refs/tessel/check/x".into()), ("SHA", sha.clone()), ("SETUP", b64("echo setup > made")), ("FIRST", b64("echo first >> made")), ("ITEMS", items.clone())]);
        let look = |n: &str| seen(&sh(LOOK, &[("N", n.into())]));
        assert!(matches!(look("0"), Seen::Done { ok: true, output, .. } if output == "new\nsetup\nfirst\nkey::\n"));
        assert!(matches!(look("1"), Seen::Done { ok: false, output, .. } if output.contains("x ... FAILED")));
        assert_eq!(look("2"), Seen::Waiting);
        sh(MORE, &[("N", "2".into()), ("ITEM", b64("cat a.txt made; exit 1"))]);
        assert!(matches!(look("2"), Seen::Done { ok: false, output, .. } if output == "new\nsetup\nfirst\n"), "one more on the same box, on the same work");
        sh(RUN, &[("GHT", String::new()), ("AT", "refs/tessel/check/gone".into()), ("SHA", sha), ("SETUP", String::new()), ("FIRST", String::new()), ("ITEMS", items)]);
        assert!(matches!(look("0"), Seen::Failed(why) if why.starts_with("couldn't fetch the work")));
    }
}
