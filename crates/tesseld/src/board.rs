use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use tessel_proto::proof::{Proof, Verdict};
use tessel_proto::task::{Risk, Task, TaskState, hands_on};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Land {
    Main,
    PullRequest,
    Branch(String),
    Keep,
}

pub fn parse_land(s: &str) -> Land {
    match s.trim() {
        "main" => Land::Main,
        "pr" | "open" | "merge" | "pull-request" => Land::PullRequest,
        "keep" => Land::Keep,
        other => match other.strip_prefix("branch:").map(str::trim).filter(|b| !b.is_empty()) {
            Some(b) => Land::Branch(b.to_owned()),
            None => Land::PullRequest,
        },
    }
}

#[derive(Clone, Debug)]
pub struct Factory {
    pub model: Option<String>,
    pub land: Option<Land>,
    pub lands: Option<String>,
    pub auto_land: bool,
    pub fix_rounds: u32,
    pub checkup_ready: bool,
    pub issues: Option<String>,
    pub required_checks: Vec<String>,
    pub review_rounds: u32,
    pub merge_auto: bool,
    pub risky_auto: bool,
    pub decides_itself: bool,
    pub actions_off: bool,
}

pub fn factory(root: &Path) -> Factory {
    let (t, _) = crate::setup::merged(root, root);
    let f = t.get("factory").and_then(toml::Value::as_table);
    let get = |k: &str| f.and_then(|f| f.get(k));
    Factory {
        model: get("model").and_then(toml::Value::as_str).map(str::to_owned),
        land: get("land").and_then(toml::Value::as_str).map(parse_land),
        lands: get("land").and_then(toml::Value::as_str).map(|l| l.trim().to_owned()),
        auto_land: get("auto_land").and_then(toml::Value::as_bool).unwrap_or(false),
        fix_rounds: get("fix_rounds").and_then(toml::Value::as_integer).map_or(3, |n| n.clamp(0, 5) as u32),
        checkup_ready: get("checkup").and_then(toml::Value::as_str) != Some("draft"),
        issues: get("issues").and_then(toml::Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned),
        merge_auto: get("merge").and_then(toml::Value::as_str).map(str::trim) == Some("auto"),
        risky_auto: get("risky").and_then(toml::Value::as_str).map(str::trim) == Some("auto"),
        decides_itself: get("decide").and_then(toml::Value::as_str).map(str::trim) == Some("self"),
        actions_off: get("actions").and_then(toml::Value::as_str).map(str::trim) == Some("off"),
        review_rounds: get("review_rounds").and_then(toml::Value::as_integer).map_or(3, |n| n.clamp(0, 6) as u32),
        required_checks: get("required_checks").and_then(toml::Value::as_array).map(|a| a.iter().filter_map(toml::Value::as_str).map(str::to_owned).collect()).unwrap_or_default(),
    }
}

fn machines_on(os: &str, arch: &str, actions_off: bool) -> String {
    let actions = "GitHub Actions is off in this repository and stays off: never turn it on, never push a trigger for it, and don't count on a workflow running";
    let rest = "This holds even where the spec asks for it: don't plan it, file it, wait on it, or hold work back for it. When the product also has to run somewhere else, write that part, check it as far as this machine can (types, a check for that target, tests around the calls to the system), and list it in the README as not tried there yet.";
    match (os, actions_off) {
        ("linux", _) => format!(
            "## Where this runs\nEvery build, test and screenshot runs on Linux ({arch}). There is no Mac, Windows machine or phone here, and none will come.{} {rest}",
            if actions_off { format!(" {actions}.") } else { String::new() }
        ),
        (_, true) => format!("## Where this runs\n{actions}. {rest}"),
        _ => String::new(),
    }
}

pub fn machines(repo: &Path) -> String {
    machines_on(std::env::consts::OS, std::env::consts::ARCH, factory(repo).actions_off)
}

pub fn knowing(machines: &str, prompt: &str) -> String {
    if machines.is_empty() { prompt.to_owned() } else { format!("{machines}\n\n{prompt}") }
}

pub fn new_id(taken: impl Fn(&str) -> bool) -> String {
    loop {
        let u = uuid::Uuid::new_v4().simple().to_string();
        let id = format!("t{}", &u[..5]);
        if !taken(&id) {
            return id;
        }
    }
}

pub fn repo_root(path: &Path) -> std::path::PathBuf {
    let out = std::process::Command::new("git").arg("-C").arg(path).args(["rev-parse", "--path-format=absolute", "--git-common-dir"]).output();
    match out {
        Ok(o) if o.status.success() => {
            let common = std::path::PathBuf::from(String::from_utf8_lossy(&o.stdout).trim());
            if common.file_name().is_some_and(|n| n == ".git") { common.parent().map(Path::to_path_buf).unwrap_or(common) } else { common }
        }
        _ => path.to_path_buf(),
    }
}

pub fn done(t: &Task) -> bool {
    match t.state {
        TaskState::Dropped => true,
        TaskState::Landed => t.landed.is_some() || t.pr.is_none(),
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    pub tasks: usize,
    pub chain: usize,
    pub widest: usize,
}

pub const LONGEST_CHAIN: usize = 4;
pub const PLAN_AT_ONCE: usize = 8;
pub const MOST_PARTS: usize = tessel_proto::task::MOST_PARTS;

pub fn oversized<'a>(plan: &[&'a Task]) -> Vec<(&'a Task, usize)> {
    let mut out: Vec<(&Task, usize)> = plan.iter().filter(|t| t.state != TaskState::Dropped).map(|t| (*t, tessel_proto::task::parts(&t.spec).len())).filter(|(_, n)| *n > MOST_PARTS).collect();
    out.sort_by_key(|(t, _)| t.created_ms);
    out
}

pub fn took_brief(mut minutes: Vec<u64>) -> String {
    if minutes.len() < 3 {
        return String::new();
    }
    minutes.sort_unstable();
    let middle = minutes[minutes.len() / 2];
    if middle <= 40 {
        return String::new();
    }
    format!("\n\nHow long the last {} steps in this project really took, from start to merged: {middle} minutes in the middle, {} at most. That's what a step costs here with its checks and review, however small it sounded in the plan, so make them smaller than feels natural and let more of them run side by side.", minutes.len(), minutes[minutes.len() - 1])
}

pub fn split_prompt(big: &[(&Task, usize)]) -> String {
    let lines: Vec<String> = big.iter().map(|(t, n)| format!("- {} “{}”: {n} parts", t.id, t.title)).collect();
    format!(
        "Nothing has started yet. These tasks are too big for one builder; everything after them waits while one agent works through the list, and its review has to hold all of it at once:\n{}\n\nSplit each one so no task has more than {MOST_PARTS} parts and each owns files of its own: file the smaller tasks with tessel_task op add (same `after` as the one they replace, whole specs of their own, each with its Parts and Owns lines), then op drop the big one. Dropping it also takes it off every task that waited for it, so give those the new ids they need with op note (id, text: why, after: all the ids it waits for). Leave the rest of the plan as it is. When parts truly can't be built apart, keep them together and say so in that task with op note. Then stop.",
        lines.join("\n")
    )
}

pub fn shape(plan: &[&Task]) -> Option<Shape> {
    let ids: std::collections::HashSet<&str> = plan.iter().map(|t| t.id.as_str()).collect();
    let by_id: HashMap<&str, &Task> = plan.iter().map(|t| (t.id.as_str(), *t)).collect();
    let mut level: HashMap<&str, usize> = HashMap::new();
    fn depth<'a>(id: &'a str, by_id: &HashMap<&'a str, &'a Task>, ids: &std::collections::HashSet<&str>, level: &mut HashMap<&'a str, usize>, seen: &mut Vec<&'a str>) -> Option<usize> {
        if let Some(&l) = level.get(id) {
            return Some(l);
        }
        if seen.contains(&id) {
            return None;
        }
        seen.push(id);
        let t = by_id.get(id)?;
        let mut l = 1;
        for d in t.deps.iter().filter(|d| ids.contains(d.as_str())) {
            l = l.max(1 + depth(d.as_str(), by_id, ids, level, seen)?);
        }
        seen.pop();
        level.insert(id, l);
        Some(l)
    }
    for t in plan {
        depth(t.id.as_str(), &by_id, &ids, &mut level, &mut Vec::new())?;
    }
    let chain = level.values().copied().max().unwrap_or(0);
    let widest = (1..=chain).map(|l| level.values().filter(|&&x| x == l).count()).max().unwrap_or(0);
    Some(Shape { tasks: plan.len(), chain, widest })
}

pub fn reshape_prompt(s: Option<Shape>) -> String {
    let what = match s {
        None => "Some of the tasks you filed wait on each other in a circle, so none of them can ever start.".to_owned(),
        Some(s) => format!("Your plan has {} tasks, but its longest chain is {} in a row and at most {} can run at once: nearly everything waits on something, so it'll take {} rounds of build, review and merge.", s.tasks, s.chain, s.widest, s.chain),
    };
    format!(
        "{what} Nothing has started. Reshape it so most tasks run at the same time, the way a team splits work: the first task lays down only what the others can't start without (the types, the interfaces between parts, and a fake that stands in for what isn't built yet), in about 15 minutes, and every other task waits only on what it truly can't be built without, usually just that first one. Aim for a longest chain of {LONGEST_CHAIN} or fewer. Change what a task waits for with tessel_task op note (id, text: why, after: every id it should wait for, empty for none, alone: true). Then stop."
    )
}

pub const FEW_LEFT: usize = 3;
pub const FEW_KINDS: usize = 8;
pub const FINISHED_EARLY: &str = "finished early: it's checked once ";

pub fn stood_on<'a>(t: &Task, tasks: &'a BTreeMap<String, Task>) -> Option<&'a Task> {
    if t.branch.is_some() || t.resume.is_some() || t.walk || t.plan || !t.also.is_empty() || tessel_proto::task::hands_on(&t.spec) {
        return None;
    }
    let mut first = blocked_by(t, tasks);
    if first.is_empty() {
        let mine = tessel_proto::task::owns(&t.spec);
        first = tasks.values().filter(|x| x.id != t.id && x.state.active() && tessel_proto::task::in_the_way(&mine, x).is_some()).collect();
    }
    let [d] = first[..] else { return None };
    let going = matches!(d.state, TaskState::Running | TaskState::Proving | TaskState::Landing | TaskState::Checking);
    (going && d.early.is_some() && d.stands.is_none() && d.repo == t.repo && d.land == t.land).then_some(d)
}

pub fn finished_early(t: &Task) -> bool {
    t.state == TaskState::Running && t.stands.as_ref().is_some_and(|s| !s.free) && t.notes.iter().rev().find(|n| n.by == "tessel").is_some_and(|n| n.text.starts_with(FINISHED_EARLY))
}

pub fn stands_brief(s: &tessel_proto::task::Stands) -> String {
    format!(
        "\n\nYou start before “{}” has landed: it passed nearly all its checks, and its code so far is already in your workspace. Build on it as it is. Don't change or fix its part: its own agent is doing that, and its final version is brought in under your work before you're checked. If something of its is wrong or missing and you can't go on without it, say so in your last message.",
        s.title
    )
}

pub fn ready(tasks: &BTreeMap<String, Task>) -> Vec<String> {
    let planning = |t: &Task| t.parent.as_ref().and_then(|p| tasks.get(p)).is_some_and(|p| p.plan && p.state == TaskState::Running);
    let mut out: Vec<&Task> = tasks
        .values()
        .filter(|t| t.state == TaskState::Ready && !planning(t) && (t.deps.iter().all(|d| tasks.get(d).is_some_and(done)) || stood_on(t, tasks).is_some()))
        .collect();
    out.sort_by_key(|t| t.created_ms);
    out.into_iter().map(|t| t.id.clone()).collect()
}

pub fn pick(tasks: &BTreeMap<String, Task>, parallel: usize) -> Vec<String> {
    pick_but(tasks, parallel, &Default::default(), &Default::default())
}

pub fn pick_but(tasks: &BTreeMap<String, Task>, parallel: usize, unready: &std::collections::HashSet<String>, settled: &std::collections::HashSet<String>) -> Vec<String> {
    let mut active = tasks.values().filter(|t| t.state.active() && !hands_on(&t.spec)).count();
    let mut per_plan: HashMap<&str, usize> = HashMap::new();
    let mut writing: Vec<&Task> = Vec::new();
    for t in tasks.values().filter(|t| t.state.active()) {
        if let Some(p) = &t.parent {
            *per_plan.entry(p.as_str()).or_default() += 1;
        }
        if !t.changes.is_empty() || !settled.contains(&t.id) {
            writing.push(t);
        }
    }
    let mut out = Vec::new();
    let (pages, work): (Vec<String>, Vec<String>) = ready(tasks).into_iter().partition(|id| hands_on(&tasks[id].spec));
    out.extend(pages);
    for id in work {
        if active >= parallel {
            break;
        }
        let Some(t) = tasks.get(&id) else { continue };
        let plan = t.parent.as_deref();
        if plan.is_some_and(|p| unready.contains(p)) {
            continue;
        }
        if plan.is_some_and(|p| per_plan.get(p).copied().unwrap_or(0) >= PLAN_AT_ONCE) {
            continue;
        }
        let mine = tessel_proto::task::owns(&t.spec);
        let under = stood_on(t, tasks).map(|d| d.id.as_str());
        if writing.iter().any(|w| under != Some(w.id.as_str()) && tessel_proto::task::in_the_way(&mine, w).is_some()) {
            continue;
        }
        writing.push(t);
        if let Some(p) = plan {
            *per_plan.entry(p).or_default() += 1;
        }
        active += 1;
        out.push(id);
    }
    out
}

pub fn waits_on(tasks: &BTreeMap<String, Task>, task: &str, other: &str) -> bool {
    let (mut left, mut seen) = (vec![task.to_owned()], std::collections::HashSet::new());
    while let Some(id) = left.pop() {
        if id == other {
            return true;
        }
        if seen.insert(id.clone())
            && let Some(t) = tasks.get(&id)
        {
            left.extend(t.deps.iter().cloned());
        }
    }
    false
}

pub fn blocked_on(task: &Task, tasks: &BTreeMap<String, Task>) -> Vec<String> {
    let Some(o) = task.outcome.as_ref().filter(|o| o.kind == "blocked") else { return Vec::new() };
    let mut out: Vec<String> = Vec::new();
    for word in o.why.split(|c: char| !c.is_ascii_alphanumeric()) {
        let waits = tasks.get(word).is_some_and(|x| !done(x) && !x.state.finished() && x.state != TaskState::Draft && (x.parent == task.parent || x.repo == task.repo));
        if waits && !out.iter().any(|x| x == word) && !waits_on(tasks, word, &task.id) {
            out.push(word.to_owned());
        }
    }
    out
}

pub fn blocked_by<'a>(task: &Task, tasks: &'a BTreeMap<String, Task>) -> Vec<&'a Task> {
    task.deps.iter().filter_map(|d| tasks.get(d)).filter(|x| !done(x)).collect()
}

pub fn risk(p: &Proof) -> Risk {
    if p.risky || p.verdict == Verdict::Failed {
        Risk::High
    } else if p.verdict != Verdict::Proven || p.files > 10 || p.findings.iter().any(|f| f.confirmed != Some(false) && f.severity != tessel_proto::proof::Severity::Note) {
        Risk::Medium
    } else {
        Risk::Low
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Next {
    Fix(String),
    Review(Option<String>),
    Land,
}

pub const MOST_ROUNDS: u32 = 2;
pub const MOST_WHILE_SHRINKING: u32 = 5;
const A_TEST: &str = "test: ";

pub const SENT_BACK: &str = "sent back by the reviewer: ";
pub const ALSO: &str = "the reviewer read it along with the checks and wants more: ";
pub const EARLY: &str = "read early by the reviewer: ";
pub const EARLY_FINE: &str = "read early, and on the right path: ";
pub const SO_FAR: &str = "Nothing yet: this is an early look, and nothing lands on your word. The agent is still building this. What's missing may simply be next, so never list unbuilt parts, or tests, screenshots and docs that are still to come. \
Look for what gets expensive when it's found at the end: the task misread, an approach that can't get there, a part that's written and wrong, a case its design can't handle, something the project already has built again. \
Answer \"change\" with those, numbered, worst first, each with the file and what to do instead. Answer \"land\" when what's there is on the right path.";
pub fn only_merged(files: &[String]) -> String {
    format!(
        "\n\nYou approved this work already. It came back because others landed first or a check failed, and since then its agent changed only these files: {}. Everything else is exactly what you approved, so the change below shows only them. Decide one thing: is what changed since right, with nothing lost, doubled or broken? \"land\" when it is. Anything you'd have liked different in what you approved isn't a reason now: name it in \"why\".",
        files.join(", ")
    )
}

pub const APPROVED: &str = "approved: ";
pub const ALONG: &str = "The agent already gets everything below to fix, whatever you decide. Don't repeat any of it. Answer \"change\" only with what this list misses, and \"land\" when it misses nothing.\n\n";

pub fn theirs_to_land(f: &Factory, risk: Option<Risk>) -> bool {
    risk == Some(Risk::High) && !f.risky_auto
}

pub fn merges_itself(f: &Factory, everywhere: bool, risk: Option<Risk>) -> bool {
    if risk == Some(Risk::High) {
        return f.risky_auto;
    }
    everywhere || f.merge_auto || (f.auto_land && risk == Some(Risk::Low))
}

pub fn merges(land: Option<&str>, f: &Factory, everywhere: bool, risk: Option<Risk>) -> bool {
    match land {
        Some("open") => false,
        Some("merge" | "main") => merges_itself(f, true, risk),
        _ => merges_itself(f, everywhere, risk),
    }
}

pub fn keep_ends(text: &str, most: usize) -> String {
    let n = text.chars().count();
    if n <= most {
        return text.to_owned();
    }
    let tail = most / 4;
    let head: String = text.chars().take(most - tail).collect();
    let end: String = text.chars().skip(n - tail).collect();
    format!("{}\n…\n{}", head.trim_end(), end.trim_start())
}

pub fn review_rounds(t: &Task) -> u32 {
    t.notes.iter().filter(|n| n.by == "tessel" && n.text.starts_with(SENT_BACK)).count() as u32
}

pub const UNTESTED: &str = "No tests ran on this, because the project has no test command yet";

pub fn untested(p: &Proof) -> bool {
    p.files > 0 && !p.verify.iter().any(|v| v.ok) && p.later.is_empty()
}

fn someone_merges_it(task: &Task, f: &Factory) -> bool {
    match task.land.as_deref() {
        Some("open") => return true,
        Some("merge") => return false,
        _ => {}
    }
    match task.land.as_deref().map(parse_land).or_else(|| f.land.clone()) {
        Some(Land::Keep) => true,
        Some(Land::PullRequest) => !f.decides_itself,
        Some(Land::Branch(b)) => own_branch(&b) && !f.decides_itself && !f.merge_auto && !is_default(&task.repo, &b),
        _ => false,
    }
}

const SHARED: [&str; 14] = ["main", "master", "trunk", "dev", "develop", "staging", "stage", "production", "prod", "release", "releases", "deploy", "env", "hotfix"];

fn own_branch(b: &str) -> bool {
    b.split_once('/').is_some_and(|(first, rest)| !rest.is_empty() && !SHARED.contains(&first.to_lowercase().as_str()))
}

fn is_default(repo: &str, b: &str) -> bool {
    git(Path::new(repo), &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"]).is_some_and(|d| d.trim().strip_prefix("origin/") == Some(b))
}

pub fn merged_by_someone_later(task: &Task, f: &Factory) -> bool {
    someone_merges_it(task, f) && (task.land.as_deref() == Some("open") || (!f.decides_itself && !f.merge_auto))
}

pub fn more_rounds(attempts: u32, f: &Factory, shrinking: bool) -> bool {
    let most = if shrinking && f.fix_rounds > 0 { MOST_WHILE_SHRINKING } else { f.fix_rounds.min(MOST_ROUNDS) };
    attempts < most
}

pub fn shrinking(before: &[String], now: &[String]) -> bool {
    let fixed = !before.is_empty() && before.iter().all(|b| b.starts_with(A_TEST) && !now.contains(b));
    !now.is_empty() && (now.len() < before.len() || (fixed && now.len() == before.len()))
}

pub fn problems(p: &Proof) -> Vec<String> {
    let mut all: Vec<String> = p.standing().filter(|f| f.severity == tessel_proto::proof::Severity::Block).map(|f| format!("{} {}", f.file.as_deref().unwrap_or(""), f.title)).collect();
    for v in p.verify.iter().filter(|v| !v.ok) {
        let tests = crate::proof::named_failures(&v.output);
        if tests.is_empty() {
            all.push(v.command.clone());
        }
        all.extend(tests.into_iter().map(|t| format!("{A_TEST}{t}")));
    }
    all.extend(p.tried.iter().filter(|t| !t.ok && !t.broken).map(|t| t.title.clone()));
    all.sort();
    all.dedup();
    all
}

fn kind_of(problem: &str) -> &str {
    let Some(test) = problem.strip_prefix(A_TEST) else { return problem };
    let from = test.find(" › ").unwrap_or(0);
    let to = test[from..].find(|c: char| c.is_ascii_digit()).map_or(test.len(), |at| from + at);
    if to > from + 8 { test[..to].trim_end() } else { test }
}

pub fn kinds_left(p: &Proof) -> usize {
    let hidden: usize = p.verify.iter().filter(|v| !v.ok).flat_map(|v| v.output.lines()).filter_map(|l| l.strip_prefix("- and ")?.strip_suffix(" more")?.parse::<usize>().ok()).sum();
    let all = problems(p);
    all.iter().map(|x| kind_of(x)).collect::<std::collections::BTreeSet<_>>().len() + hidden
}

pub fn nearly_done(p: &Proof) -> bool {
    p.standing().filter(|f| f.severity == tessel_proto::proof::Severity::Block).count() <= FEW_LEFT && kinds_left(p) <= FEW_KINDS
}

pub fn after_proof(task: &Task, p: &Proof, f: &Factory, shrinking: bool) -> Next {
    match p.verdict {
        Verdict::Failed if more_rounds(task.attempts, f, shrinking) && !p.skipped => Next::Fix(format!(
            "Checking your change found problems. Fix the ones that are real and say in a line which aren't and why, commit, then stop: it's checked again.\n\n{}",
            p.report()
        )),
        Verdict::Failed => Next::Review(Some(format!("still failing after {} fix rounds", task.attempts))),
        Verdict::Broken => Next::Review(Some(p.problem.clone().unwrap_or_else(|| "it couldn't be checked".into()))),
        _ if untested(p) && !someone_merges_it(task, f) => Next::Review(Some(UNTESTED.into())),
        _ => Next::Land,
    }
}

pub fn mode<'a>(autonomy: &'a str, bother: &str) -> &'a str {
    match autonomy {
        "custom" if bother.trim().is_empty() => "agent",
        "me" | "agent" | "ui" | "full" | "custom" => autonomy,
        _ => "agent",
    }
}

pub const LEAN_REVIEW_DIFF: usize = 40_000;

pub fn lean_diff(diff: &str) -> String {
    if diff.chars().count() <= LEAN_REVIEW_DIFF {
        return diff.to_owned();
    }
    let kept: String = diff.chars().take(LEAN_REVIEW_DIFF).collect();
    format!("{kept}\n… (the rest is cut; read the files for it)")
}

pub fn tiebreak_prompt(t: &Task, report: &str, diff: &str, autonomy: &str, bother: &str, deadlock: &str, bar: &Bar) -> String {
    format!(
        "The agent and its checks went back and forth and couldn't agree: {}\n\
You break the tie. Read the code yourself and don't take either side's word. If the objection is wrong, or doesn't matter for what was asked, land it. \
If the agent is wrong, answer \"change\" and say exactly what to do: it gets one last round. \
Only ask the person when the task itself is unclear or it's a product choice.\n\n{}",
        deadlock.trim(),
        final_review_prompt(t, report, diff, autonomy, bother, bar)
    )
}

const GOAL: &str = "\n\nThis task is one step of a larger goal. The whole goal, as the person gave it:\n\n";
const OTHERS: &str = "\n\n## Built by other tasks of the same goal\n";

pub fn as_a_step(spec: &str, goal: &str, others: &[String]) -> String {
    let mut s = spec.trim().to_owned();
    if !others.is_empty() {
        s.push_str(OTHERS);
        s.push_str(&others.iter().map(|o| format!("- {}", o.trim())).collect::<Vec<_>>().join("\n"));
        s.push_str("\nLeave their work to them. What they add can be missing or do nothing yet, as long as nothing here pretends to do it.");
    }
    if !goal.trim().is_empty() {
        s.push_str(GOAL);
        s.push_str(goal.trim());
    }
    s
}

pub fn own_part(t: &Task) -> String {
    let own = t.spec.split(GOAL).next().unwrap_or_default().trim();
    let mut s = t.title.clone();
    if !own.is_empty() {
        s.push_str("\n\n");
        s.extend(own.chars().take(6000));
    }
    for n in t.notes.iter().filter(|n| n.by == "you") {
        s.push_str(&format!("\n\nAlso asked: {}", n.text));
    }
    s
}

pub fn final_review_prompt(t: &Task, report: &str, diff: &str, autonomy: &str, bother: &str, bar: &Bar) -> String {
    let mode = mode(autonomy, bother);
    let full = mode == "full";
    let mut p = String::from(
        "You are the final reviewer of a change another agent made, standing in for the person who asked for it so they don't have to review it themselves. \
Be the reviewer they would be: skeptical, specific, and on their side. Read the code yourself; the agent's account of what it did is a claim to check, not evidence. \
Land it only if it does what was asked, completely, and clears every item of the bar below that applies. \
Look for security problems on purpose, not only bugs: who may do this, where input ends up, secrets, and data shown to the wrong person. \
Send it back with \"change\" when something specific is wrong or missing that the agent can fix: name the bar item it fails and say exactly what to do. \
Read the whole change before you answer and list everything that has to change, numbered, worst first. Each problem you leave for later costs the person another full round of fixing and checking, so never stop at the first one. ",
    );
    const CHOOSE: &str = "When the task leaves a product or design choice open, pick the reading that best fits the task and the product as it is, land it, and say in \"why\" which choice you made. ";
    match mode {
        "full" => {
            p.push_str("Nobody will answer questions: the person runs this hands-off, so never answer \"ask\". ");
            p.push_str(CHOOSE);
        }
        "ui" => {
            p.push_str("Ask the person with \"ask\" only for a choice about how something looks or reads on screen, and set \"visual\" to true when you do. Decide everything else yourself, as nobody else will look. ");
            p.push_str(CHOOSE);
        }
        "custom" => p.push_str(&format!("Ask the person only when this applies: {}. Otherwise decide yourself, as nobody else will look. To ask, answer \"ask\". ", bother.trim().trim_end_matches('.'))),
        _ => p.push_str("Ask the person with \"ask\" only for a decision only they can make: a product or design choice, a risk you can't judge, or a task that's unclear. "),
    }
    if !full {
        p.push_str(
            "When you ask, give 2 or 3 concrete options they can pick between, each with a short label of a few words and what it does. \
Set \"visual\" to true only when the choice is about how something looks or reads on screen and seeing each option would settle it. ",
        );
    }
    p.push_str("You can read the repository (Read, Grep, Glob). Judge it the way the person below would: scope creep and unverified UI count against it; taste they haven't stated doesn't.\n");
    let steering = if bar.steering.trim().is_empty() { STEERING } else { bar.steering.as_str() };
    p.push_str(&format!("\n## {}\n", steering.trim()));
    let rubric = if bar.rubric.trim().is_empty() { RUBRIC } else { bar.rubric.as_str() };
    p.push_str(&format!("\n## The bar\n{}\n", rubric.trim()));
    if drawn(t) {
        p.push_str(&format!("\nWhen the diff changes what a person sees or touches, it's also held to these. Go through all of them now and name every one that fails in this answer, so the agent hears it once; a missing test or picture is a reason by itself only when the code doesn't show that it holds:\n{}\n", CRAFT.trim()));
    }
    if !bar.guidance.is_empty() {
        p.push_str(&format!("\nThe repository's own rules are in {}: read them before deciding, and hold the change to them.\n", bar.guidance.join(", ")));
    }
    p.push_str(&format!("\n## The task\n{}\n", t.title));
    if !t.spec.trim().is_empty() {
        p.push_str(&format!("\n{}\n", t.spec.trim()));
    }
    for n in t.notes.iter().filter(|n| n.by == "you") {
        p.push_str(&format!("\nAlso asked: {}\n", n.text));
    }
    if let Some(s) = &t.summary {
        p.push_str(&format!("\n## What the agent says it did\n{s}\n"));
    }
    p.push_str(&format!("\n## What the checks found\n{report}\n"));
    let before: Vec<&str> = t.notes.iter().filter(|n| n.by == "tessel").filter_map(|n| [SENT_BACK, ALSO, EARLY].iter().find_map(|p| n.text.strip_prefix(p))).collect();
    if !before.is_empty() {
        p.push_str(&format!(
            "\n## What you already sent it back for\nCheck that these are fixed. Send it back again only for one that isn't, or for something new that breaks what the task asked for in normal use. A new edge case in a test script or a helper isn't worth another round: land it and name it in \"why\".\n{}\n",
            before.iter().map(|w| format!("- {w}")).collect::<Vec<_>>().join("\n")
        ));
    }
    if let Some(why) = t.notes.iter().rev().filter(|n| n.by == "tessel").find_map(|n| n.text.strip_prefix(APPROVED)) {
        p.push_str(&format!("\n## You approved it before\n{why}\nIt came back only because of what others landed meanwhile. Send it back for what that broke, or for something that breaks what the task asked for in normal use; name anything else in \"why\" and land it.\n"));
    }
    if !bar.trail.is_empty() {
        p.push_str(&format!("\n## What the agent did, in order (its last {} steps)\nWork here that doesn't serve the task, or a long detour, is a finding: ask what it was for.\n{}\n", bar.trail.len(), bar.trail.iter().map(|s| format!("- {s}")).collect::<Vec<_>>().join("\n")));
    }
    if !bar.shots.is_empty() {
        p.push_str(&format!("\n## Screenshots of it running\nLook at each with Read before deciding anything about how it looks or behaves:\n{}\n", bar.shots.iter().map(|s| format!("- {s}")).collect::<Vec<_>>().join("\n")));
    }
    let diff: String = diff.chars().take(100_000).collect();
    p.push_str(&format!("\n## The change\n```diff\n{diff}\n```\n"));
    if full {
        p.push_str("\n## Answer\nEnd with one ```json block and nothing after it: {\"decision\": \"land\" | \"change\", \"why\": \"one plain sentence the person reads\", \"change\": \"everything to change, numbered, when you send it back\"}.\n");
    } else {
        p.push_str("\n## Answer\nEnd with one ```json block and nothing after it: {\"decision\": \"land\" | \"change\" | \"ask\", \"why\": \"one plain sentence the person reads\", \"change\": \"everything to change, numbered, when you send it back\", \"options\": [{\"label\": \"a few words\", \"what\": \"what this option does, concretely\"}], \"visual\": true | false}. Give options and visual only when you ask.\n");
    }
    p
}

#[derive(Clone, Debug, PartialEq)]
pub enum Decision {
    Land(String),
    Change(String, String),
    Ask { why: String, options: Vec<(String, String)>, visual: bool },
}

pub fn decided(text: &str) -> Result<Decision, String> {
    let said = crate::proof::json_tail(text).and_then(|v| v.get("decision").and_then(serde_json::Value::as_str).map(str::trim).map(str::to_owned));
    match said.as_deref() {
        Some("land" | "change" | "ask") => Ok(read_decision(text)),
        _ => Err("its answer had no decision in it".into()),
    }
}

pub fn read_decision(text: &str) -> Decision {
    let v = crate::proof::json_tail(text).unwrap_or_default();
    let s = |k: &str| v.get(k).and_then(serde_json::Value::as_str).map(str::trim).filter(|x| !x.is_empty()).map(str::to_owned);
    let why = s("why").unwrap_or_else(|| "the reviewer didn't say why".into());
    match s("decision").as_deref() {
        Some("land") => Decision::Land(why),
        Some("change") => Decision::Change(why.clone(), s("change").unwrap_or(why)),
        _ => {
            let options: Vec<(String, String)> = v
                .get("options")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|o| {
                    let f = |k: &str| o.get(k).and_then(serde_json::Value::as_str).map(str::trim).unwrap_or_default().to_owned();
                    let (label, what) = (f("label"), f("what"));
                    let label = if label.is_empty() { what.chars().take(40).collect() } else { label };
                    (!label.is_empty()).then_some((label, what))
                })
                .take(3)
                .collect();
            let visual = !options.is_empty() && v.get("visual").and_then(serde_json::Value::as_bool).unwrap_or(false);
            Decision::Ask { why, options, visual }
        }
    }
}

pub fn option_prompt(base: &str, label: &str, what: &str) -> String {
    format!(
        "The final review has a question for the person, and they'll pick between options by seeing each one. Make this one so they can see it.\n\n\
Start from commit {base}: run `git reset --hard {base}` in this workspace first (it's your own worktree, so that's safe). \
Then make this option, and only this: {label}: {what}\n\n\
Commit it, then stop. Don't run the checks: it's screenshotted next."
    )
}

pub fn plan_prompt(t: &Task) -> String {
    let mut p = format!(
        "Plan this task, don't do it: split it into as many small tasks as it takes (usually 2 to 8, at most 20), each making one change that can be checked on its own. If it's already a list of separate things, file one task per item. Read only what you need to plan well. \
The tasks run at the same time, each in its own copy of the repository, like a team. Shape the plan for that: \
when several tasks share code, the first task lays down only what the others can't start without: the folders and empty files each will fill, the types and interfaces between the parts, and a stand-in the tests can use for what isn't built yet (never shown in the app itself). \
Everyone waits for that first task, so keep it to what a builder finishes in about 15 minutes. Anything others can start without is a task of its own beside them, even when it sounds like groundwork: research, documentation, a docs or demo app, lint rules and scanners, extra test helpers, screenshots, filling in the shared parts. Say in each spec what its author may assume about the parts still being built. \
A task that needs nothing from the first one waits on nothing. \
Up to {PLAN_AT_ONCE} of a plan's tasks run at once. \
Split by feature, not by layer, and give each task files of its own so no two tasks edit the same file: end each spec with a line `Owns:` and the files or folders it changes, in backticks. Two tasks that own the same files never run at once. \
A task waits only on what it truly can't be built without; keep the longest chain to {LONGEST_CHAIN} or fewer (shared base, features, then whatever joins them up). \
If the goal has a user interface, design comes before the screens: write the design brief into the specs yourself, as you plan (what each screen is for, what's on it and where, how it looks and feels, in the person's taste below when there is one). The tasks before the screens build the design system every screen uses (from the project's own design, when it has one below), and set up a way to take screenshots of the real app, as `look` under [proof] in .tessel/settings.toml: one command that saves pictures of every screen into $TESSEL_SHOTS at three sizes (the smallest the app allows, its usual size, and a wide 1440x900, where the content has to use the room), and which later tasks add their screens to; every task that changes the interface ends with screenshots of what it changed, which its review checks against the brief. \
Every task costs about 10 minutes on top of its work (its sandbox, checks, review and merge), so fold tiny ones together, but split anything that would take a builder over 40 minutes. \
Above its Owns line give each spec a line `Parts:` naming, with commas between, the separate things it builds or changes: each screen, each component with behaviour of its own, each behaviour, endpoint or script (small ones that are nearly the same count as one). Name them all, honestly: \"every component in this folder\" is as many parts as the folder has kinds of component. No task has more than {MOST_PARTS}; more is two tasks side by side. \
When a task is truly hard to get right (a race, a live migration, security design, a tricky algorithm), add a line `Tough:` with the reason to its spec: a stronger, slower model builds it. Most tasks aren't. \
The tasks can't talk to each other, only build on what's merged: if one needs the shared interfaces changed, that's a task of its own. \
File them in order with tessel_task (op add, ready: true, and after: the ids of tasks each one needs done first), each with a title and a spec that says what done looks like and ends with its Owns line. \
If the repository has no checks yet (no `verify` under [proof] in .tessel/settings.toml), the first task sets them up with as little as possible: a test runner, `verify` commands that run it, and one passing test; every task that changes code comes after it and adds the tests for what it builds, which fail without its code. \
Don't change any files. Then stop with one line listing what you filed.\n\n{}",
        t.title
    );
    if !t.spec.trim().is_empty() {
        p.push_str("\n\n");
        p.push_str(t.spec.trim());
    }
    p
}

fn attachment_dir(home: &Path, id: &str) -> std::path::PathBuf {
    home.join("tasks").join(id)
}

pub fn save_attachments(home: &Path, id: &str, attachments: &[tessel_proto::Attachment]) -> std::io::Result<Vec<String>> {
    use base64::Engine as _;
    let dir = attachment_dir(home, id);
    std::fs::create_dir_all(&dir)?;
    let mut names = Vec::new();
    for (n, a) in attachments.iter().enumerate() {
        let base = Path::new(&a.name).file_name().map(|f| f.to_string_lossy().into_owned()).filter(|f| !f.is_empty() && !f.starts_with('.')).unwrap_or_else(|| format!("file-{n}"));
        let name = if names.contains(&base) { format!("{n}-{base}") } else { base };
        let bytes = base64::engine::general_purpose::STANDARD.decode(&a.data).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        std::fs::write(dir.join(&name), bytes)?;
        std::fs::write(dir.join(format!(".{name}.type")), &a.media_type)?;
        names.push(name);
    }
    Ok(names)
}

pub fn load_attachments(home: &Path, t: &Task) -> Vec<tessel_proto::Attachment> {
    use base64::Engine as _;
    let dir = attachment_dir(home, &t.id);
    t.attachments
        .iter()
        .filter_map(|name| {
            let bytes = std::fs::read(dir.join(name)).ok()?;
            let media_type = std::fs::read_to_string(dir.join(format!(".{name}.type"))).unwrap_or_else(|_| "application/octet-stream".into());
            Some(tessel_proto::Attachment { name: name.clone(), media_type, data: base64::engine::general_purpose::STANDARD.encode(bytes), element: None })
        })
        .collect()
}

pub fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Swatch {
    pub base: String,
    pub why: String,
}

fn swatch_file(home: &Path, id: &str) -> std::path::PathBuf {
    attachment_dir(home, id).join(".swatch")
}

pub fn save_swatch(home: &Path, id: &str, s: &Swatch) {
    let _ = std::fs::create_dir_all(attachment_dir(home, id));
    if let Ok(b) = serde_json::to_vec(s) {
        let _ = std::fs::write(swatch_file(home, id), b);
    }
}

pub fn load_swatch(home: &Path, id: &str) -> Option<Swatch> {
    serde_json::from_slice(&std::fs::read(swatch_file(home, id)).ok()?).ok()
}

pub fn forget_swatch(home: &Path, id: &str) {
    let _ = std::fs::remove_file(swatch_file(home, id));
}

pub const STEERING: &str = include_str!("steering.md");

pub const RUBRIC: &str = include_str!("rubric.md");
const CRAFT: &str = include_str!("craft.md");
const DRAWN: &[&str] = &[".tsx", ".jsx", ".vue", ".svelte", ".css", ".scss", ".less", ".html", ".erb", ".astro", ".qml", ".slint", ".storyboard"];
const SEEN: &[&str] = &["ui", "ux", "interface", "screen", "page", "layout", "sidebar", "toolbar", "navbar", "menu", "dropdown", "popover", "tooltip", "dialog", "modal", "drawer", "sheet", "overlay", "toast", "button", "checkbox", "slider", "tab", "tabs", "card", "icon", "chart", "dashboard", "component", "animation", "animate", "motion", "css", "responsive", "mobile", "hover", "redesign"];

pub fn drawn(t: &Task) -> bool {
    let own = own_part(t);
    let own = own.split(OTHERS).next().unwrap_or_default();
    let owned = tessel_proto::task::owns(own);
    let text = own.to_lowercase();
    owned.iter().any(|p| DRAWN.iter().any(|e| p.ends_with(e))) || {
        let said: std::collections::HashSet<&str> = text.split(|c: char| !c.is_alphanumeric()).collect();
        SEEN.iter().filter(|w| said.contains(*w) || said.contains(format!("{w}s").as_str())).count() >= 2
    }
}

pub fn craft_brief(t: &Task) -> String {
    if !drawn(t) {
        return String::new();
    }
    format!("\n\nWhat interface work gets sent back for most. Build it in from the start, and before you stop give each one that applies here a test that acts it out (change the data while it's open, remove the focused item, a 360 px window) or a picture. The project's own rules win where they differ:\n{}", CRAFT.trim())
}

pub const REVIEW: &str = ".tessel/review.md";

#[derive(Clone, Debug, Default)]
pub struct Bar {
    pub steering: String,
    pub rubric: String,
    pub guidance: Vec<String>,
    pub shots: Vec<String>,
    pub trail: Vec<String>,
}

pub fn bar(home: &Path, root: &Path, ws: &Path, shots: &[String]) -> Bar {
    let mut rubric = RUBRIC.trim().to_owned();
    if let Some(t) = taste(home) {
        rubric.push_str(&format!("\n\nThe person you review for adds, for every repository:\n{t}"));
    }
    if let Some(own) = std::fs::read_to_string(root.join(REVIEW)).ok().filter(|s| !s.trim().is_empty()) {
        rubric.push_str(&format!("\n\nThis repository adds:\n{}", own.trim()));
    }
    let guidance = crate::rules::GUIDANCE.iter().filter(|g| ws.join(g).exists()).map(|g| (*g).to_owned()).collect();
    Bar { steering: steering(home), rubric, guidance, shots: shots.to_vec(), trail: Vec::new() }
}

pub fn trail(items: &[tessel_proto::Item], most: usize) -> Vec<String> {
    let s = |v: &serde_json::Value, k: &str| v.get(k).and_then(serde_json::Value::as_str).map(|x| x.lines().next().unwrap_or_default().chars().take(160).collect::<String>());
    let mut out: Vec<String> = items
        .iter()
        .filter_map(|i| match &i.body {
            tessel_proto::ItemBody::Tool { tool, input, .. } => {
                let what = match tool.as_str() {
                    "Bash" => s(input, "command"),
                    "Read" | "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => s(input, "file_path"),
                    "Grep" | "Glob" => s(input, "pattern"),
                    "WebFetch" => s(input, "url"),
                    "WebSearch" => s(input, "query"),
                    "Task" | "Agent" => s(input, "description"),
                    _ => None,
                };
                Some(match what {
                    Some(w) => format!("{tool}: {w}"),
                    None => tool.clone(),
                })
            }
            _ => None,
        })
        .collect();
    if out.len() > most {
        out.drain(..out.len() - most);
    }
    out
}

#[derive(Clone, Debug)]
pub struct Checked {
    pub true_: bool,
    pub why: String,
    pub next: String,
    pub changes: Vec<tessel_proto::task::FileStat>,
    pub cost: f64,
    pub usage: tessel_proto::TurnUsage,
}

pub fn outcome_prompt(t: &Task, kind: &str, why: &str, diff: &str) -> String {
    let word = tessel_proto::task::outcome_word(kind);
    let mut p = format!(
        "An agent working on the task below reports: {word}. Its reason: {why}\n\n\
Check that it's really true before the person is told; don't take its word. Read the code yourself (Read, Grep, Glob).\n\
- CAN'T REPRODUCE is true only if it tried every reasonable way to reproduce the problem (running it, the tests, a failing test written for it, the logs, data or steps the report gives) and none showed it. If any way is left to try, it isn't true yet: say exactly what to try.\n\
- ALREADY DONE is true only if the code already does everything the task asks. If anything is left to write or change, say what.\n\
- MANUALLY BLOCKED is true only if it needs something only the person can give (a decision, or data that exists nowhere else) and there's no way around it. Missing access or credentials alone is not a block: it isn't true unless the agent first built the closest thing it could itself (ran the service and its dependencies locally, a local cluster with the same networking and ingress, its own test accounts and secrets, realistic seeded data), tried to reproduce there, and says why that still can't answer the question. If it didn't, it isn't true: say what to stand up and try. When it is true, say exactly what's needed.\n\
- PARTIAL is true if what's left really can't be done in this task and the done part works on its own. Say what's left.\n\
- NO ROOT CAUSE is true when it really tried to find the cause (reproduced it, or tried to, with realistic data and load; tested its hypotheses) and the report says what it suspects, the evidence for and against, and what to measure next. If an obvious way to find the cause was never tried, say what.\n"
    );
    p.push_str(&format!("\n## The task\n{}\n", t.title));
    if !t.spec.trim().is_empty() {
        p.push_str(&format!("\n{}\n", t.spec.trim()));
    }
    if let Some(s) = &t.summary {
        p.push_str(&format!("\n## What the agent said last\n{s}\n"));
    }
    let diff: String = diff.chars().take(60_000).collect();
    p.push_str(&format!("\n## Its change so far\n```diff\n{diff}\n```\n"));
    p.push_str("\n## Answer\nEnd with one ```json block and nothing after it: {\"true\": true | false, \"why\": \"one short plain sentence the person reads first: when it's true, what they need to know or do, without hashes, ids or counts\", \"next\": \"what to try or do next, when it isn't true\"}.\n");
    p
}

pub fn read_checked(text: &str) -> (bool, String, String) {
    let v = crate::proof::json_tail(text).unwrap_or_default();
    let s = |k: &str| v.get(k).and_then(serde_json::Value::as_str).map(str::trim).unwrap_or("").to_owned();
    (v.get("true").and_then(serde_json::Value::as_bool).unwrap_or(false), s("why"), s("next"))
}

pub const TASTE: &str = "taste.md";

pub fn taste(home: &std::path::Path) -> Option<String> {
    std::fs::read_to_string(home.join(TASTE)).ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

pub fn remember(home: &std::path::Path, text: &str) -> Result<bool, String> {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return Err("say what to remember".into());
    }
    let had = taste(home).unwrap_or_default();
    if had.lines().any(|l| l.trim_start_matches(['-', ' ']).eq_ignore_ascii_case(&line)) {
        return Ok(false);
    }
    let next = if had.is_empty() { format!("- {line}\n") } else { format!("{had}\n- {line}\n") };
    std::fs::write(home.join(TASTE), next).map_err(|e| e.to_string())?;
    Ok(true)
}

pub fn taste_brief(home: &std::path::Path) -> String {
    taste(home).map(|t| format!("\n\nHow the person you work for wants things, in every repository (hold your work to it; they shouldn't have to say it again):\n{t}")).unwrap_or_default()
}

pub fn steering(home: &std::path::Path) -> String {
    std::fs::read_to_string(home.join("steering.md")).ok().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| STEERING.to_owned())
}

const OWN_IT: &str = "You own this change from start to finish. When the answer isn't in the code (how a library works, what a version changed, a known issue), look it up on the web instead of guessing. \
Hand wide reading or a part that stands on its own to a subagent when that saves time or keeps your own context clean, not for what takes a few calls. No two of them edit the same files, and what they bring back is yours to check. \
A reviewer who hasn't seen any of this reads the whole change afterwards.\n\n\
Your time goes on waiting for commands, so don't wait for nothing. Run anything that takes over a minute in the background and carry on with something else; you're told when it ends. Never sleep to wait for it: when there's nothing else left to do, wait on the thing itself. \
Give each command a timeout close to what it should take, so one that hangs costs you a minute and not ten. Run checks that don't touch each other at the same time. \
Run only the checks for what you just changed. Tessel runs the whole set itself, once you stop and again before your work merges.\n\n\
The person follows along by what you write. When you begin a part, write one plain sentence about what you're doing and why, together with its first command: no command names, no file paths.\n\n\
The person can open the app from this task: when the repository has something to look at in a browser, [scripts.run.dev] in .tessel/settings.toml starts it on $TESSEL_PORT. Add it when it's missing, and keep it working.";

const JUST_ACTS: [&str; 2] = ["land it", "take it as it is"];

pub fn asked_since(t: &Task) -> String {
    let asked: Vec<&str> = t.notes.iter().filter(|n| n.by == "you" && !n.text.contains(": sent to w-") && !JUST_ACTS.contains(&n.text.as_str())).map(|n| n.text.trim()).filter(|a| !a.is_empty()).collect();
    if asked.is_empty() {
        return String::new();
    }
    let asked: String = asked.iter().map(|a| format!("\n\n{a}")).collect();
    format!("\n\nAsked for since then, the newest last. Do what isn't done yet:{asked}")
}

pub const LEAVE_START: &str = "\n\nWhen people open what you changed in a browser, also write $TESSEL_SHOTS/start, so they can open it later without you: on the first line the one command that starts it on $TESSEL_PORT from a fresh checkout (its install step included, only the app that shows this work, with made-up data if it needs a backend), on the second the path of the page to look at, like /settings.";

pub const CHECKS: &str = "Tessel runs the project's whole list of checks itself the moment you stop, so don't run that list yourself. While you work, run only what covers what you changed: one test file, one package, a type check. A whole browser suite is refused here: run the one spec you touched, at one size. Start servers and long commands in the background and keep working on something else while they run: never sit in a sleep or a wait loop for minutes. Before you write a script of your own to take or compare pictures, look for the one the project has.\n\n\
Use the whole computer: `nproc` says how many cores there are. When a run takes over a minute while cores sit idle (Playwright with `workers: 1` or without `fullyParallel`, a script that visits pages one by one), give it more workers, or split it into shards on ports of their own. \
A check you add to the project runs again on every later change, so it has to be quick: aim for under two minutes. Let its tests run side by side, each worker with its own server or session when they would share state, and build once. Never get there by dropping tests or making them less strict.";

pub fn task_prompt(t: &Task) -> String {
    let mut p = t.title.clone();
    if !t.spec.trim().is_empty() {
        p.push_str("\n\n");
        p.push_str(t.spec.trim());
    }
    p.push_str(&asked_since(t));
    p.push_str(&format!("\n\n{OWN_IT}"));
    p.push_str("\n\nFor a bug, reproduce it first: with realistic data and load when the report says it errors or takes something down, and in the real runtime when the code runs inside a container. Find the cause before you change anything, and write a test that fails on the base commit and passes with your fix. A test that can't fail proves nothing; never delete or weaken a test to get past a check.\n\nYour last message becomes the pull request's description, for someone who wasn't here. Write it in plain sentences, in this order: what changed and why, in a short paragraph; then `How to try it:` with the steps someone follows to see it working (where to click or what to run, and what they should see). For a bug, end with one line starting `Root cause:` saying what it was.\n\nShow it working. When the change has anything to see (a web page, an app screen, a terminal UI, a chart, a generated file), run it the way a user would and save PNG screenshots of it working into the folder $TESSEL_SHOTS: they go in the pull request, and the reviewer looks at them before anything lands. Pick the tool that fits what you built: for a website, tessel_browser's screenshot saves there by itself, and take a phone-width one too (for example `npx -y playwright@1 screenshot --viewport-size=390,844 <url> \"$TESSEL_SHOTS/<name>-phone.png\"`); for anything else, a simulator, the app's own screenshot command, or a capture of the terminal. Name each file for what it shows. If nothing in the change can be seen, say so in one line.");
    p.push_str(LEAVE_START);
    p.push_str(&format!("\n\n{}", crate::tryout::NOT_YOURS));
    p.push_str(&format!("\n\n{CHECKS}"));
    p.push_str("\n\nWhen your work is done, commit and stop. Tessel pushes it, opens or updates the pull request, and merges it: landing isn't your job, so never report an outcome for work that's done but not merged yet.");
    p.push_str("\n\nIf you find the work is already done, you can't reproduce the problem after trying every way you can (running it, the tests, writing a failing test, the logs or steps in the report), or you're blocked by something only the person can give, commit anything useful and report it with tessel_task op outcome (kind: already_done, cant_reproduce or blocked; text: why, and what you tried; for blocked, start with one line `Needed: ` saying exactly what the person has to give you).\n\nMissing access is not a reason to stop. Use real access when you have it; when you don't (production, a cluster, a third-party account, a secret), build the closest thing yourself and work there: run the service and what it depends on locally (containers, a local database, a local Kubernetes cluster such as kind or k3d with the same networking and ingress as the real one), make your own test accounts, tokens and secrets, and seed realistic data. Report blocked only when even that can't answer the question, and say what you built and why it wasn't enough. If you can only do part of it, commit that part and report kind partial with what's left. It's checked before anyone believes it.");
    if !t.also.is_empty() {
        let name = |r: &str| std::path::Path::new(r).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        let others: Vec<String> = t.also.iter().map(|a| name(&a.repo)).collect();
        p.push_str(&format!(
            "\n\nThis task spans {} repositories, each checked out for you on its own branch: you start in {}, and {} {} added as working directories. Commit in every repository you change. {} land before {}, so keep their changes backward compatible: add, don't remove or rename anything {} uses today.",
            others.len() + 1,
            name(&t.repo),
            others.join(", "),
            if others.len() == 1 { "is" } else { "are" },
            others.join(", "),
            name(&t.repo),
            name(&t.repo),
        ));
    }
    p
}

const LISTED_NOTES: usize = 14;
const LISTED_NOTE: usize = 400;
const LISTED_WHOLE_MS: u64 = 60 * 60_000;

pub(crate) fn for_a_list(t: &Task, now: u64) -> Task {
    let mut t = t.clone();
    if !matches!(t.state, TaskState::Landed | TaskState::Dropped) || now.saturating_sub(t.updated_ms) < LISTED_WHOLE_MS {
        return t;
    }
    let from = t.notes.len().saturating_sub(LISTED_NOTES);
    let mut i = 0;
    t.notes.retain(|n| {
        i += 1;
        i > from || n.by == "decided"
    });
    for n in &mut t.notes {
        if let Some((at, _)) = n.text.char_indices().nth(LISTED_NOTE) {
            n.text.truncate(at);
            n.text.push('…');
        }
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;
    use tessel_proto::proof::{Finding, Severity};

    #[test]
    fn everyone_is_told_which_machines_exist() {
        let hub = machines_on("linux", "x86_64", true);
        assert!(hub.contains("no Mac") && hub.contains("Actions is off") && hub.contains("even where the spec asks"), "{hub}");
        assert!(!machines_on("linux", "x86_64", false).contains("Actions"));
        assert_eq!(machines_on("macos", "aarch64", false), "", "on a person's own Mac there's nothing to rule out");
        assert_eq!(knowing("", "Do it."), "Do it.");
        assert!(knowing(&hub, "Do it.").ends_with("\n\nDo it."));
    }

    fn task(id: &str, state: TaskState, deps: &[&str], at: u64) -> Task {
        Task { about: None, tweaks: None, starts: None,
            id: id.into(),
            title: format!("do {id}"),
            spec: String::new(),
            repo: "/r".into(),
            state,
            deps: deps.iter().map(|d| (*d).to_owned()).collect(),
            parent: None,
            session: None,
            notes: vec![],
            plan: false,
            attempts: 0, troubles: vec![],
            proof_cost_usd: 0.0,
            budget_usd: None,
            risk: None,
            landed: None,
            pr: None,
            issue: None,
            attachments: vec![],
            land: None,
            ask: None,
            summary: None,
            changes: vec![],
            review: None,
            cleared: false,
            shots: vec![],
            files: Vec::new(),
            options: vec![],
            building: None,
            source: None,
            filed_by: None,
            link: None,
            failure: None,
            tokens: None,
            week_share: None,
            also: Vec::new(),
            outcome: None, snoozed: None, branch: None, resume: None, early: None, live: None, stands: None, accept: Vec::new(), walk: false, tried: Vec::new(), found: Vec::new(), due_ms: None, onto: None, finish: None, worker: None,
            created_ms: at,
            updated_ms: at,
        }
    }

    #[test]
    fn a_page_someone_opened_never_takes_the_place_of_work() {
        let mut all: BTreeMap<String, Task> = [task("open", TaskState::Running, &[], 1), task("page", TaskState::Ready, &[], 2), task("a", TaskState::Running, &[], 3), task("b", TaskState::Ready, &[], 4), task("c", TaskState::Ready, &[], 5)].into_iter().map(|t| (t.id.clone(), t)).collect();
        for id in ["open", "page"] {
            all.get_mut(id).unwrap().spec = tessel_proto::task::HANDS_ON.into();
        }
        assert_eq!(pick(&all, 2), ["page", "b"], "the open page counts for nothing");
        assert_eq!(pick(&all, 1), ["page"], "and one opens even when every place is taken");
        let note = |by: &str, text: &str| tessel_proto::task::TaskNote { at_ms: 1, by: by.into(), text: text.into() };
        let open = all.get_mut("open").unwrap();
        assert_eq!(open.only_open(), Some(false), "still coming up");
        open.notes.push(note("tessel", tessel_proto::task::PAGE_UP));
        assert_eq!(open.only_open(), Some(true));
        open.notes.push(note("you", "make it red"));
        assert_eq!(open.only_open(), None, "someone's working on it now");
    }

    #[test]
    fn a_step_that_leaves_files_to_another_runs_beside_it() {
        let mut all: BTreeMap<String, Task> = [task("tokens", TaskState::Running, &[], 1), task("springs", TaskState::Ready, &[], 2), task("materials", TaskState::Ready, &[], 3), task("colours", TaskState::Ready, &[], 4)].into_iter().map(|t| (t.id.clone(), t)).collect();
        for (id, owns) in [("tokens", "`ui/src/tokens/` (except `springs.ts`, `springs.css`, `materials.css`), `ui/docs/tokens.md`"), ("springs", "`ui/src/motion/`, `ui/src/tokens/springs.ts`"), ("materials", "`ui/src/tokens/materials.css`"), ("colours", "`ui/src/tokens/colours.css`")] {
            all.get_mut(id).unwrap().spec = format!("Do it.\n\nOwns: {owns}");
        }
        assert_eq!(pick(&all, 8), ["springs", "materials"], "only the one that writes in the same place waits");
        all.get_mut("tokens").unwrap().changes = vec![tessel_proto::task::FileStat { path: "ui/src/tokens/materials.css".into(), added: 90, removed: 40 }];
        assert_eq!(pick(&all, 8), ["springs", "colours"], "once it is known what it changes, only that is taken, whatever it said");
    }

    #[test]
    fn a_step_says_what_other_tasks_build_and_carries_the_whole_goal() {
        let others = ["Command palette".to_owned(), "Detail panel".to_owned()];
        let spec = as_a_step("Build the shell.", "What: a port list.\nAcceptance: it stops one.", &others);
        assert!(spec.starts_with("Build the shell.") && spec.contains("- Command palette\n- Detail panel") && spec.contains("Acceptance: it stops one."));
        let mut t: Task = serde_json::from_value(serde_json::json!({"id": "t1", "title": "Shell", "repo": "/r", "created_ms": 1, "updated_ms": 1})).unwrap();
        t.spec = spec;
        t.notes.push(tessel_proto::task::TaskNote { at_ms: 1, by: "you".into(), text: "make it calmer".into() });
        let own = own_part(&t);
        assert!(own.contains("Command palette") && own.contains("make it calmer") && !own.contains("Acceptance: it stops one."), "{own}");
        assert_eq!(as_a_step("Alone.", "", &[]), "Alone.");
    }

    #[test]
    fn a_step_with_too_much_in_it_is_named_and_the_planner_hears_how_long_steps_really_take() {
        let mut big = task("t1", TaskState::Ready, &[], 1);
        big.spec = "Parts: dialogs, sheets, menus, toasts, the palette, tooltips, popovers\nOwns: `src/`".into();
        let mut fine = task("t2", TaskState::Ready, &[], 2);
        fine.spec = "Parts: dialogs, menus, toasts, tooltips".into();
        let mut gone = big.clone();
        gone.state = TaskState::Dropped;
        assert_eq!(oversized(&[&big, &fine, &gone]).iter().map(|(t, n)| (t.id.as_str(), *n)).collect::<Vec<_>>(), [("t1", 7)]);
        assert!(split_prompt(&oversized(&[&big])).contains("- t1 “") && plan_prompt(&big).contains("`Parts:`"));
        assert!(took_brief(vec![118, 45, 162, 126, 136]).contains("last 5 steps in this project really took, from start to merged: 126 minutes in the middle, 162 at most"));
        assert_eq!((took_brief(vec![120, 90]), took_brief(vec![5, 12, 30])), (String::new(), String::new()), "too few to tell, or short enough");
    }

    #[test]
    fn work_that_was_approved_once_comes_back_only_for_what_broke_since() {
        let mut t = task("t1", TaskState::Proving, &[], 1);
        assert!(!final_review_prompt(&t, "", "+x", "full", "", &Bar::default()).contains("You approved it before"));
        t.notes.push(tessel_proto::task::TaskNote { at_ms: 1, by: "tessel".into(), text: format!("{APPROVED}The menu opens.") });
        assert!(final_review_prompt(&t, "", "+x", "full", "", &Bar::default()).contains("## You approved it before\nThe menu opens."));
        assert!(only_merged(&["a.rs".into(), "b.rs".into()]).contains("changed only these files: a.rs, b.rs."));
    }

    #[test]
    fn interface_work_hears_what_it_gets_sent_back_for_and_its_reviewer_checks_the_same() {
        let made = |title: &str, spec: &str| -> Task { serde_json::from_value(serde_json::json!({"id": "t1", "title": title, "repo": "/r", "spec": spec, "created_ms": 1, "updated_ms": 1})).unwrap() };
        let menu = made("Build the menus", "Each opens from its button.");
        assert!(craft_brief(&menu).contains("change the data while it's open") && craft_brief(&menu).contains("keyboard never gets lost"));
        assert!(final_review_prompt(&menu, "", "+x", "full", "", &Bar::default()).contains("name every one that fails in this answer"));
        assert!(drawn(&made("Finish the shell", "Do it.\n\nOwns: `src/shell/Nav.tsx`")));
        for quiet in [made("Retry image pushes", "The push fails on a page boundary.\n\nOwns: `internal/push.go`"), made("Add the migration", &as_a_step("One table.", "A dashboard with charts and buttons.", &["Build the menu dialog".to_owned()]))] {
            assert!(craft_brief(&quiet).is_empty(), "{}", quiet.title);
            assert!(!final_review_prompt(&quiet, "", "+x", "full", "", &Bar::default()).contains("Nothing pops"));
        }
    }

    #[test]
    fn a_list_carries_only_the_end_of_an_old_task() {
        let note = |i: u64, by: &str| tessel_proto::task::TaskNote { at_ms: i, by: by.into(), text: format!("{i} {}", "é".repeat(600)) };
        let mut t = task("t1", TaskState::Running, &[], 1);
        t.updated_ms = 1;
        t.notes = (0..100).map(|i| note(i, if i == 3 { "decided" } else { "tessel" })).collect();
        let later = super::LISTED_WHOLE_MS + 2;
        assert_eq!(super::for_a_list(&t, later).notes, t.notes);
        t.state = TaskState::Landed;
        assert_eq!(super::for_a_list(&t, 2).notes, t.notes);
        let listed = super::for_a_list(&t, later).notes;
        assert_eq!(listed.len(), 15);
        assert_eq!((listed[0].at_ms, listed[14].at_ms), (3, 99));
        assert!(listed.iter().all(|n| n.text.chars().count() == super::LISTED_NOTE + 1));
    }

    #[test]
    fn the_final_reviewer_lands_sends_back_or_asks_and_says_why() {
        assert_eq!(read_decision("ok\n```json\n{\"decision\": \"land\", \"why\": \"Does what was asked.\"}\n```"), Decision::Land("Does what was asked.".into()));
        assert_eq!(read_decision("```json\n{\"decision\": \"change\", \"why\": \"Misses the empty cart.\", \"change\": \"Handle an empty cart.\"}\n```"), Decision::Change("Misses the empty cart.".into(), "Handle an empty cart.".into()));
        assert!(matches!(read_decision("I'm not sure"), Decision::Ask { .. }), "anything unclear goes to the person");
        assert!(decided("I'm not sure").is_err(), "an answer with no decision is never taken as one");
        assert!(decided("```json\n{\"decision\": \"lgtm\"}\n```").is_err());
        assert_eq!(decided("```json\n{\"decision\": \"land\", \"why\": \"ok\"}\n```"), Ok(Decision::Land("ok".into())));
        let mut t = task("a", TaskState::Proving, &[], 0);
        t.summary = Some("Added coupons.".into());
        let p = final_review_prompt(&t, "proven", "+x", "agent", "", &Bar::default());
        assert!(p.contains("Added coupons.") && p.contains("\"decision\"") && p.contains("+x"));
        assert!(p.contains("\"ask\"") && p.contains("\"options\"") && p.contains("\"visual\""));
    }

    #[test]
    fn a_question_comes_with_at_most_three_options_and_says_whether_seeing_them_decides_it() {
        let asked = read_decision(
            "```json\n{\"decision\": \"ask\", \"why\": \"Which color for the badge?\", \"visual\": true, \"options\": [{\"label\": \"Green\", \"what\": \"Green badge\"}, {\"label\": \"Blue\", \"what\": \"Blue badge\"}, {\"label\": \"\", \"what\": \"Gray badge\"}, {\"label\": \"Red\", \"what\": \"Red badge\"}, {}]}\n```",
        );
        let Decision::Ask { why, options, visual } = asked else { panic!("{asked:?}") };
        assert_eq!(why, "Which color for the badge?");
        assert!(visual);
        assert_eq!(options, vec![("Green".to_owned(), "Green badge".to_owned()), ("Blue".to_owned(), "Blue badge".to_owned()), ("Gray badge".to_owned(), "Gray badge".to_owned())]);
        assert_eq!(read_decision("```json\n{\"decision\": \"ask\", \"why\": \"Unclear.\", \"visual\": true}\n```"), Decision::Ask { why: "Unclear.".into(), options: vec![], visual: false }, "nothing to see without options");
        assert_eq!(read_decision("```json\n{\"decision\": \"ask\", \"why\": \"Which?\", \"options\": \"pick one\"}\n```"), Decision::Ask { why: "Which?".into(), options: vec![], visual: false });
        let p = option_prompt("abc123", "Green", "Green badge");
        assert!(p.contains("git reset --hard abc123") && p.contains("Green: Green badge") && p.contains("Commit it, then stop"));
    }

    #[test]
    fn hands_off_the_reviewer_is_told_nobody_answers_and_to_choose_for_itself() {
        let t = task("a", TaskState::Proving, &[], 0);
        let p = final_review_prompt(&t, "proven", "+x", "full", "", &Bar::default());
        assert!(p.contains("Nobody will answer questions") && p.contains("which choice you made"));
        assert!(!p.contains("\"options\""), "no options to offer when nobody picks");
    }

    #[test]
    fn the_reviewer_bothers_the_person_only_as_often_as_they_said() {
        let t = task("a", TaskState::Proving, &[], 0);
        let ui = final_review_prompt(&t, "proven", "+x", "ui", "", &Bar::default());
        assert!(ui.contains("only for a choice about how something looks") && ui.contains("which choice you made") && ui.contains("\"options\""));
        let custom = final_review_prompt(&t, "proven", "+x", "custom", "it changes billing.", &Bar::default());
        assert!(custom.contains("Ask the person only when this applies: it changes billing. Otherwise decide yourself, as nobody else will look."), "{custom}");
        assert_eq!(mode("custom", "  "), "agent", "a rule left empty is no rule");
        assert_eq!(mode("sometimes", ""), "agent");
        assert_eq!(mode("ui", ""), "ui");
    }

    #[test]
    fn a_planner_is_told_to_file_tasks_not_to_write_code() {
        let mut t = task("a", TaskState::Ready, &[], 0);
        t.title = "Add billing".into();
        t.spec = "Stripe, monthly plans.".into();
        let p = plan_prompt(&t);
        assert!(p.contains("don't do it") && p.contains("tessel_task") && p.contains("after:") && p.contains("Don't change any files"));
        assert!(p.ends_with("Add billing\n\nStripe, monthly plans."));
    }

    #[test]
    fn only_ready_tasks_whose_blockers_landed_are_picked_oldest_first() {
        let all: BTreeMap<String, Task> = [
            task("a", TaskState::Ready, &[], 3),
            task("b", TaskState::Ready, &["c"], 1),
            task("c", TaskState::Running, &[], 2),
            task("d", TaskState::Draft, &[], 0),
            task("e", TaskState::Ready, &["f"], 5),
            task("f", TaskState::Landed, &[], 4),
            task("g", TaskState::Ready, &["gone"], 0),
        ]
        .into_iter()
        .map(|t| (t.id.clone(), t))
        .collect();
        assert_eq!(ready(&all), vec!["a", "e"]);
        assert_eq!(blocked_by(&all["b"], &all).iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), vec!["c"]);
    }

    #[test]
    fn a_plans_shape_is_its_longest_chain_and_how_many_run_at_once() {
        let waterfall: Vec<Task> = (0..6).map(|i| task(&format!("w{i}"), TaskState::Ready, &[], i)).enumerate().map(|(i, mut t)| {
            if i > 0 {
                t.deps = vec![format!("w{}", i - 1)];
            }
            t
        }).collect();
        let refs: Vec<&Task> = waterfall.iter().collect();
        assert_eq!(shape(&refs), Some(Shape { tasks: 6, chain: 6, widest: 1 }));
        let mut team = vec![task("base", TaskState::Ready, &["done-before"], 0)];
        team.extend((0..5).map(|i| task(&format!("f{i}"), TaskState::Ready, &["base"], 1)));
        team.push(task("join", TaskState::Ready, &["f0", "f1", "f2", "f3", "f4"], 2));
        let refs: Vec<&Task> = team.iter().collect();
        assert_eq!(shape(&refs), Some(Shape { tasks: 7, chain: 3, widest: 5 }), "what's outside the plan doesn't lengthen it");
        let circle = [task("a", TaskState::Ready, &["b"], 0), task("b", TaskState::Ready, &["a"], 0)];
        assert_eq!(shape(&circle.iter().collect::<Vec<_>>()), None);
    }

    #[test]
    fn a_step_blocked_on_another_task_waits_for_it_and_never_in_a_circle() {
        let all: BTreeMap<String, Task> = [task("t00001", TaskState::Running, &[], 1), task("t00002", TaskState::Running, &[], 2), task("t00003", TaskState::Ready, &["t00001"], 3), task("t00004", TaskState::Landed, &[], 4)].into_iter().map(|t| (t.id.clone(), t)).collect();
        let blocked = |id: &str, why: &str| {
            let t = Task { outcome: Some(tessel_proto::task::Outcome { kind: "blocked".into(), why: why.into(), confirmed: false }), ..all[id].clone() };
            blocked_on(&t, &all)
        };
        assert_eq!(blocked("t00001", "Blocked on t00002, which has not landed (t00002)."), ["t00002"]);
        assert!(blocked("t00001", "It needs what t00003 makes").is_empty(), "t00003 waits for this one already");
        assert!(blocked("t00001", "t00001 can't go on: t00004 landed without it, and tfffff isn't here").is_empty());
        assert!(blocked_on(&all["t00001"], &all).is_empty(), "only when it reports being blocked");
    }

    #[test]
    fn two_tasks_that_change_the_same_files_take_turns_and_a_plan_runs_five_at_once() {
        let owning = |id: &str, owns: &str, state: TaskState| {
            let mut t = task(id, state, &[], 0);
            t.spec = format!("Do it.\nOwns: `{owns}`");
            t
        };
        let all: BTreeMap<String, Task> = [
            owning("running", "crates/app/src/", TaskState::Running),
            owning("inside", "crates/app/src/table.rs", TaskState::Ready),
            owning("elsewhere", "crates/core/src/helm.rs", TaskState::Ready),
            owning("same-as-elsewhere", "crates/core/src/helm.rs", TaskState::Ready),
            task("says-nothing", TaskState::Ready, &[], 0),
        ]
        .into_iter()
        .map(|t| (t.id.clone(), t))
        .collect();
        let picked = pick(&all, 8);
        assert!(!picked.contains(&"inside".to_owned()), "it writes inside what's running");
        assert!(picked.contains(&"says-nothing".to_owned()));
        assert_eq!(picked.iter().filter(|p| p.contains("elsewhere")).count(), 1, "two ready ones on the same file: one now, one after");
        let settled = ["running".to_owned()].into_iter().collect();
        assert!(pick_but(&all, 8, &Default::default(), &settled).contains(&"inside".to_owned()), "one that has changed nothing after a while is reading, not writing");

        let mut plan = task("p", TaskState::Planned, &[], 0);
        plan.plan = true;
        let mut all: BTreeMap<String, Task> = (0..8).map(|i| {
            let mut t = task(&format!("k{i}"), TaskState::Ready, &[], i);
            t.parent = Some("p".into());
            t
        }).map(|t| (t.id.clone(), t)).collect();
        all.insert("p".into(), plan);
        assert_eq!(pick(&all, 8).len(), PLAN_AT_ONCE);
        assert_eq!(pick(&all, 3).len(), 3, "and the hub's own limit still holds");
    }

    #[test]
    fn what_the_person_wants_is_remembered_once_and_every_reviewer_and_builder_gets_it() {
        let home = std::env::temp_dir().join(format!("tessel-taste-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&home).unwrap();
        assert_eq!(taste_brief(&home), "", "nothing said, nothing added");
        assert_eq!(remember(&home, "Look like Linear, not Apple Music."), Ok(true));
        assert_eq!(remember(&home, "  look like linear,   not Apple Music. "), Ok(false), "said twice is still one rule");
        assert_eq!(remember(&home, "No walls of text."), Ok(true));
        assert!(remember(&home, "   ").is_err());
        assert_eq!(taste(&home).unwrap(), "- Look like Linear, not Apple Music.\n- No walls of text.");
        let root = home.join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let bar = bar(&home, &root, &root, &[]);
        assert!(bar.rubric.contains("for every repository") && bar.rubric.contains("No walls of text"), "the reviewer holds work to it");
        assert!(taste_brief(&home).contains("Look like Linear") && taste_brief(&home).contains("shouldn't have to say it again"), "and builders are told it");
        let plan = plan_prompt(&task("p", TaskState::Ready, &[], 0));
        assert!(plan.contains("design comes before the screens") && plan.contains("screenshots"), "an app with a face is designed first");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_task_starts_early_on_one_that_is_nearly_done_and_never_on_less() {
        let mut first = task("d", TaskState::Running, &[], 0);
        first.branch = Some("tessel/d".into());
        let on = |first: &Task, edit: &dyn Fn(&mut Task)| {
            let mut t = task("n", TaskState::Ready, &["d", "old"], 1);
            t.spec = "Owns: ui/".into();
            edit(&mut t);
            let all: BTreeMap<String, Task> = [first.clone(), task("old", TaskState::Landed, &[], 0), t].into_iter().map(|t| (t.id.clone(), t)).collect();
            pick(&all, 4).contains(&"n".to_owned())
        };
        assert!(!on(&first, &|_| {}), "nothing checked yet");
        first.early = Some("refs/tessel/early/d-abc".into());
        first.changes = (0..40).map(|n| tessel_proto::task::FileStat { path: format!("ui/{n}.ts"), added: 90, removed: 0 }).collect();
        assert!(on(&first, &|_| {}), "it builds on that code, so touching the same files is fine");
        assert!(!on(&first, &|t| t.branch = Some("tessel/n".into())), "one that already has work of its own waits");
        assert!(!on(&first, &|t| t.walk = true));
        assert!(!on(&first, &|t| t.land = Some("branch:other".into())), "they'd land in different places");
        for state in [TaskState::Review, TaskState::Ready] {
            assert!(!on(&Task { state, ..first.clone() }, &|_| {}), "{state:?}: it could be a long wait");
        }
        let under = Some(tessel_proto::task::Stands { at: "x".into(), task: "z".into(), title: "Z".into(), free: false });
        assert!(!on(&Task { stands: under, ..first.clone() }, &|_| {}), "never two deep");
        let mut two = task("n", TaskState::Ready, &["d", "e"], 1);
        two.repo = first.repo.clone();
        let all: BTreeMap<String, Task> = [first, task("e", TaskState::Running, &[], 0), two].into_iter().map(|t| (t.id.clone(), t)).collect();
        assert!(ready(&all).is_empty(), "two unfinished ones are too much to build on");
    }

    #[test]
    fn a_task_held_back_only_by_files_starts_on_nearly_done_work_too() {
        let change = |dir: &str| (0..40).map(|n| tessel_proto::task::FileStat { path: format!("{dir}/{n}.ts"), added: 90, removed: 0 }).collect::<Vec<_>>();
        let mut first = task("d", TaskState::Running, &[], 0);
        first.changes = change("ui");
        let mut t = task("n", TaskState::Ready, &[], 1);
        t.spec = "Owns: ui/".into();
        let all = |list: Vec<Task>| -> BTreeMap<String, Task> { list.into_iter().map(|t| (t.id.clone(), t)).collect() };
        assert!(pick(&all(vec![first.clone(), t.clone()]), 4).is_empty(), "it's changing the same files and isn't close to done");
        first.early = Some("refs/tessel/early/d-abc".into());
        let both = all(vec![first.clone(), t.clone()]);
        assert_eq!(pick(&both, 4), ["n"]);
        assert_eq!(stood_on(&both["n"], &both).map(|d| d.id.as_str()), Some("d"));
        let mut other = task("e", TaskState::Running, &[], 0);
        other.changes = change("ui");
        assert!(pick(&all(vec![first.clone(), other, t.clone()]), 4).is_empty(), "two in the way are too much to build on");
        first.changes = change("docs");
        let apart = all(vec![first, t]);
        assert!(stood_on(&apart["n"], &apart).is_none() && pick(&apart, 4) == ["n"], "nothing in the way: it starts from what has landed");
    }

    #[test]
    fn a_plans_tasks_wait_until_its_planner_is_done() {
        let mut plan = task("p", TaskState::Running, &[], 0);
        plan.plan = true;
        let mut kid = task("k", TaskState::Ready, &[], 1);
        kid.parent = Some("p".into());
        let mut all: BTreeMap<String, Task> = [plan, kid].into_iter().map(|t| (t.id.clone(), t)).collect();
        assert!(ready(&all).is_empty(), "a plan still being made could change");
        all.get_mut("p").unwrap().state = TaskState::Planned;
        assert_eq!(ready(&all), vec!["k"]);
    }

    #[test]
    fn work_waiting_on_a_pull_request_starts_once_it_has_merged() {
        let mut dep = task("p", TaskState::Landed, &[], 1);
        dep.pr = Some("https://github.com/o/r/pull/1".into());
        let mut all: BTreeMap<String, Task> = [dep, task("n", TaskState::Ready, &["p"], 2)].into_iter().map(|t| (t.id.clone(), t)).collect();
        assert!(ready(&all).is_empty(), "a pull request that is only ready isn't on main yet");
        assert_eq!(blocked_by(&all["n"], &all).len(), 1);
        all.get_mut("p").unwrap().landed = Some("abc1234".into());
        assert_eq!(ready(&all), vec!["n"]);
    }

    #[test]
    fn a_failed_proof_goes_back_to_the_agent_a_few_times_then_to_you() {
        let f = Factory { model: None, land: Some(Land::Main), lands: None, auto_land: true, fix_rounds: 2, checkup_ready: true, issues: None, required_checks: Vec::new(), review_rounds: 3, merge_auto: false, risky_auto: false, decides_itself: false, actions_off: false };
        let failed = Proof { verdict: Verdict::Failed, ..Default::default() };
        let mut t = task("a", TaskState::Proving, &[], 0);
        assert!(matches!(after_proof(&t, &failed, &f, false), Next::Fix(m) if m.contains("Fix the ones that are real")));
        t.attempts = 2;
        assert!(matches!(after_proof(&t, &failed, &f, false), Next::Review(Some(_))), "two failed attempts: it stops and reports instead of stacking commits");
        assert!(matches!(after_proof(&t, &failed, &f, true), Next::Fix(_)), "fewer problems than last time: it's nearly there");
        let list = |n: usize| (0..n).map(|i| format!("problem {i}")).collect::<Vec<_>>();
        assert!(shrinking(&list(6), &list(1)) && !shrinking(&list(1), &list(1)) && !shrinking(&list(1), &list(3)) && !shrinking(&[], &list(1)));
        let suite = |tests: &[&str]| {
            let output = format!("Failed, {} tests:\n{}\n\nmore", tests.len(), tests.iter().map(|t| format!("- {t}")).collect::<Vec<_>>().join("\n"));
            problems(&Proof { verify: vec![tessel_proto::proof::Verified { command: "pnpm test:e2e".into(), ok: false, output, ms: 1, rule: None }], ..Default::default() })
        };
        assert!(shrinking(&suite(&["a", "b", "c"]), &suite(&["a"])), "one suite, fewer of its tests");
        assert!(shrinking(&suite(&["a"]), &suite(&["b"])), "what it was told is fixed, something else turned up");
        assert!(!shrinking(&suite(&["a"]), &suite(&["a"])) && !shrinking(&suite(&["a"]), &suite(&["b", "c"])));
        assert!(!shrinking(&["x.rs it leaks".into()], &["x.rs memory leaks".into()]), "a reviewer's rewording isn't progress");
        assert!(!more_rounds(MOST_WHILE_SHRINKING, &f, true), "and even that ends");
        assert!(!more_rounds(0, &Factory { fix_rounds: 0, ..f.clone() }, true), "a repository that wants none gets none");
        let skipped = Proof { skipped: true, ..failed.clone() };
        t.attempts = 0;
        assert!(matches!(after_proof(&t, &skipped, &f, false), Next::Review(_)), "a proof that skipped its reviewers isn't worth another round");
    }

    #[test]
    fn the_final_reviewer_is_held_to_the_bar_the_repository_s_rules_and_what_it_looked_like() {
        let t = task("a", TaskState::Proving, &[], 0);
        let plain = final_review_prompt(&t, "proven", "+x", "agent", "", &Bar::default());
        assert!(plain.contains("## The bar") && plain.contains("The real fix, not a workaround"), "the built-in bar is always there");
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join(".tessel")).unwrap();
        std::fs::write(root.path().join(REVIEW), "Commit scopes come from commitlint.config.cjs.\n").unwrap();
        std::fs::write(root.path().join("AGENTS.md"), "rules\n").unwrap();
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("steering.md"), "Never use polling where a watch exists.\n").unwrap();
        let b = bar(home.path(), root.path(), root.path(), &["/shots/cart.png".to_owned()]);
        let p = final_review_prompt(&t, "proven", "+x", "agent", "", &b);
        assert!(p.contains("This repository adds:\nCommit scopes come from commitlint.config.cjs."));
        assert!(p.contains("Never use polling where a watch exists.") && !p.contains(STEERING.trim()), "your own steering replaces the built-in one");
        assert!(p.contains("read them before deciding") && p.contains("AGENTS.md"));
        assert!(p.contains("- /shots/cart.png"));
        assert!(p.find("## The bar").unwrap() < p.find("## The change").unwrap());
        let item = |tool: &str, input: serde_json::Value| tessel_proto::Item { id: tessel_proto::ItemId("i".into()), parent: None, seq: 1, order: 1, created_ms: 0, body: tessel_proto::ItemBody::Tool { tool: tool.into(), input, status: tessel_proto::ToolStatus::Ok, output: None, started_ms: None, finished_ms: None } };
        let items = vec![item("Bash", serde_json::json!({"command": "curl https://example.com/relay\nmore"})), item("Edit", serde_json::json!({"file_path": "src/a.ts"})), item("TodoWrite", serde_json::json!({}))];
        assert_eq!(trail(&items, 2), ["Edit: src/a.ts", "TodoWrite"], "the last steps, one line each");
        let with = Bar { trail: trail(&items, 10), ..b };
        assert!(final_review_prompt(&t, "proven", "+x", "agent", "", &with).contains("- Bash: curl https://example.com/relay\n- Edit: src/a.ts"));
    }

    #[test]
    fn you_merge_unless_the_repository_says_auto_and_risky_code_waits_unless_it_says_so_too() {
        let mut f = Factory { model: None, land: None, lands: None, auto_land: false, fix_rounds: 2, checkup_ready: true, issues: None, required_checks: Vec::new(), review_rounds: 3, merge_auto: false, risky_auto: false, decides_itself: false, actions_off: false };
        assert!(!merges_itself(&f, false, Some(Risk::Low)), "by default the pull request waits for your click");
        f.merge_auto = true;
        assert!(merges_itself(&f, false, Some(Risk::Medium)));
        assert!(!merges_itself(&f, false, Some(Risk::High)), "auth, infra and migrations still wait for you");
        assert!(!merges_itself(&f, true, Some(Risk::High)), "even when everything else merges itself");
        assert!(theirs_to_land(&f, Some(Risk::High)) && !theirs_to_land(&f, Some(Risk::Medium)));
        f.risky_auto = true;
        assert!(!theirs_to_land(&f, Some(Risk::High)));
        assert!(merges_itself(&f, false, Some(Risk::High)));
    }

    #[test]
    fn a_long_last_message_keeps_its_ending_where_the_root_cause_is() {
        let long = format!("{}\nRoot cause: the cache never expired.", "x".repeat(10_000));
        let kept = keep_ends(&long, 6000);
        assert!(kept.chars().count() <= 6003 && kept.ends_with("Root cause: the cache never expired."));
        assert_eq!(keep_ends("short", 6000), "short");
    }

    #[test]
    fn a_land_setting_it_doesn_t_know_opens_a_pull_request_never_touches_main() {
        assert_eq!(parse_land("main"), Land::Main);
        assert_eq!(parse_land("pr"), Land::PullRequest);
        assert_eq!(parse_land("branch: staging"), Land::Branch("staging".into()));
        assert_eq!(parse_land("mian"), Land::PullRequest);
        assert_eq!(parse_land(""), Land::PullRequest);
    }

    #[test]
    fn only_a_small_clean_proven_change_lands_by_itself_and_only_when_asked_to() {
        let f = Factory { model: None, land: Some(Land::Main), lands: None, auto_land: true, fix_rounds: 2, checkup_ready: true, issues: None, required_checks: Vec::new(), review_rounds: 3, merge_auto: false, risky_auto: false, decides_itself: false, actions_off: false };
        let t = task("a", TaskState::Proving, &[], 0);
        let tested = vec![tessel_proto::proof::Verified { command: "cargo test".into(), ok: true, output: String::new(), ms: 1, rule: None }];
        let clean = Proof { verdict: Verdict::Proven, files: 2, verify: tested, ..Default::default() };
        assert_eq!(risk(&clean), Risk::Low);
        assert_eq!(after_proof(&t, &clean, &f, false), Next::Land, "a passing proof goes on to the final review");
        let untested = Proof { verify: Vec::new(), ..clean.clone() };
        assert_eq!(after_proof(&t, &untested, &f, false), Next::Review(Some(UNTESTED.into())), "reviewers alone never send a change on to land");
        let to = |land: &str| Task { land: Some(land.into()), ..t.clone() };
        for (land, by_itself, goes_on) in [("keep", false, true), ("keep", true, true), ("branch:tessel/t1-x", false, true), ("branch:tessel/t1-x", true, false), ("branch:feat/ui-library", false, true), ("branch:feat/ui-library", true, false), ("branch:release/2.0", false, false), ("branch:staging", false, false), ("main", false, false)] {
            for f in [Factory { decides_itself: by_itself, ..f.clone() }, Factory { merge_auto: by_itself, ..f.clone() }] {
                assert_eq!(after_proof(&to(land), &untested, &f, false) == Next::Land, goes_on, "{land} {by_itself}");
            }
        }
        assert_eq!(after_proof(&to("pr"), &untested, &f, false), Next::Land, "a pull request is where someone looks, so missing tests don't hold it");
        assert_eq!(after_proof(&to("pr"), &untested, &Factory { merge_auto: true, ..f.clone() }, false), Next::Land, "it still merges only once GitHub's checks pass");
        assert_eq!(after_proof(&to("pr"), &untested, &Factory { decides_itself: true, ..f.clone() }, false), Next::Review(Some(UNTESTED.into())), "nobody looks at one it merges on its own proof");
        let near_auth = Proof { risky: true, ..clean.clone() };
        assert_eq!(risk(&near_auth), Risk::High);
        let warned = Proof { findings: vec![Finding { lens: "scope".into(), rule: None, file: None, line: None, severity: Severity::Warn, title: "x".into(), why: String::new(), confirmed: None }], ..clean.clone() };
        assert_eq!(risk(&warned), Risk::Medium);
        assert_eq!(risk(&Proof { files: 30, ..clean }), Risk::Medium);
    }

    #[test]
    fn a_spec_says_its_tough_with_a_line_and_a_reason() {
        use tessel_proto::task::tough;
        assert!(tough("Move the rows.\nTough: two writers race on the same row\nOwns: `a.rs`"));
        assert!(tough("- **Tough:** a live migration"));
        for no in ["This one is tough: be careful", "Tough:", "tough", ""] {
            assert!(!tough(no), "{no}");
        }
        assert!(plan_prompt(&task("a", TaskState::Ready, &[], 0)).contains("`Tough:`"), "and planners know the line");
    }

    #[test]
    fn a_task_s_attachments_are_kept_beside_it_and_come_back_whole() {
        use base64::Engine as _;
        let home = tempfile::tempdir().unwrap();
        let a = |name: &str, bytes: &[u8]| tessel_proto::Attachment { name: name.into(), media_type: "image/png".into(), data: base64::engine::general_purpose::STANDARD.encode(bytes), element: None };
        let names = save_attachments(home.path(), "t1", &[a("../../etc/shot.png", b"one"), a("shot.png", b"two")]).unwrap();
        assert_eq!(names, vec!["shot.png", "1-shot.png"], "a name can't climb out of the task's folder, and two don't clash");
        let mut t = task("t1", TaskState::Ready, &[], 0);
        t.attachments = names;
        let back = load_attachments(home.path(), &t);
        assert_eq!(back.iter().map(|x| (x.name.as_str(), x.media_type.as_str())).collect::<Vec<_>>(), vec![("shot.png", "image/png"), ("1-shot.png", "image/png")]);
        assert_eq!(base64::engine::general_purpose::STANDARD.decode(&back[1].data).unwrap(), b"two");
    }

    #[test]
    fn an_agent_s_claim_is_checked_against_what_would_make_it_true() {
        let t = task("a", TaskState::Running, &[], 0);
        let p = outcome_prompt(&t, "cant_reproduce", "the page loads fine", "");
        assert!(p.contains("reports: CAN'T REPRODUCE") && p.contains("If any way is left to try, it isn't true yet"));
        assert_eq!(read_checked("ok\n```json\n{\"true\": false, \"why\": \"never ran it with 10 components\", \"next\": \"add 10 components, then load the page\"}\n```"), (false, "never ran it with 10 components".to_owned(), "add 10 components, then load the page".to_owned()));
        assert!(!read_checked("no json at all").0, "no clear yes is a no");
    }

    #[test]
    fn the_same_test_at_six_sizes_is_one_thing_left_to_fix() {
        let failed = |tests: &[&str]| {
            let list: String = tests.iter().map(|t| format!("- {t}\n")).collect();
            tessel_proto::proof::Verified { command: "pnpm test:look".into(), ok: false, output: format!("Failed, {} tests:\n{list}", tests.len()), ms: 1, rule: None }
        };
        let of = |tests: &[&str]| kinds_left(&Proof { verify: vec![failed(tests)], ..Default::default() });
        assert_eq!(of(&["tests/look/spacing.spec.ts › an open pod card shows everything at 1100 by 900 after a crash", "tests/look/spacing.spec.ts › an open pod card shows everything at 1440 by 780 with no exit"]), 1);
        assert_eq!(of(&["tests/a.spec.ts › contrast › screens/app", "tests/a.spec.ts › contrast › screens/logs", "tests/b.spec.ts › 2 rows"]), 3);
        assert_eq!(of(&["tests/a.spec.ts › one", "and 140 more"]), 141, "what isn't listed counts too");
        let many = Proof { verify: vec![failed(&["a › one", "a › two", "a › three", "a › four", "a › five", "a › six", "a › seven", "a › eight"])], ..Default::default() };
        assert!(nearly_done(&many));
        let found: tessel_proto::proof::Finding = serde_json::from_value(serde_json::json!({"severity": "block", "title": "It leaks", "lens": "correctness"})).unwrap();
        let findings = |n: usize| Proof { findings: (0..n).map(|i| tessel_proto::proof::Finding { title: format!("It leaks {i}"), ..found.clone() }).collect(), ..Default::default() };
        assert!(nearly_done(&findings(3)) && !nearly_done(&findings(4)), "what a reviewer finds can change how it's built");
    }

    #[test]
    fn the_task_prompt_carries_what_you_asked_for_since() {
        let mut t = task("a", TaskState::Ready, &[], 0);
        t.spec = "Use the existing theme tokens.".into();
        t.notes.push(tessel_proto::task::TaskNote { at_ms: 1, by: "you".into(), text: "keep the old shortcut".into() });
        t.notes.push(tessel_proto::task::TaskNote { at_ms: 2, by: "tessel".into(), text: "proved: failed".into() });
        let p = task_prompt(&t);
        assert!(p.starts_with("do a\n\nUse the existing theme tokens."));
        assert!(p.contains("Do what isn't done yet:\n\nkeep the old shortcut\n") && !p.contains("proved: failed"));
        assert!(p.contains("look it up on the web") && p.contains("to a subagent when") && p.contains("A reviewer who hasn't seen any of this") && p.contains("one plain sentence about what you're doing"), "{p}");
        assert!(!p.contains("tessel_prove"), "how a task works is the agent's to know, not something shown as yours");
    }
}
