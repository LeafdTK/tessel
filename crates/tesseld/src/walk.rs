use tessel_proto::proof::{Finding, How, Severity, Tried};
use tessel_proto::task::{Accept, Task, TaskState};

pub const FIX_ROUNDS: usize = 3;
const POLISH_ROUNDS: usize = 2;
const LOST_WALKS: usize = 2;
const MOST_WALKS: usize = 6;
pub const UNMERGED: &str = "Its steps are done, but these still have an open pull request, so the app can't be tried whole: ";

#[derive(Clone, Debug, PartialEq)]
pub struct Fix {
    pub title: String,
    pub spec: String,
    pub accept: Vec<Accept>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Next {
    Wait,
    Walk,
    Fix(Vec<Fix>),
    Ask(String),
    Done(String),
}

fn failed(t: &Tried) -> bool {
    !t.ok && !t.broken
}

fn quoted<'a>(titles: impl Iterator<Item = &'a str>) -> String {
    titles.map(|t| format!("“{t}”")).collect::<Vec<_>>().join(", ")
}

fn cut(s: &str, most: usize) -> String {
    if s.chars().count() <= most { s.to_owned() } else { format!("{}…", s.chars().take(most - 1).collect::<String>()) }
}

fn what_happened(t: &Tried) -> String {
    let how = if t.how == Some(How::StandIn) { "It only looks like it works: what's on screen is made up. " } else { "" };
    format!("{how}{}", t.said)
}

fn fixes(goal: &Task, bad: &[&Tried], rough: &[&Finding]) -> Vec<Fix> {
    let mut out: Vec<Fix> = bad
        .iter()
        .map(|t| {
            let item = goal.accept.iter().find(|a| a.id == t.id).cloned().unwrap_or_else(|| Accept { id: t.id.clone(), title: t.title.clone(), expect: "it works for real".into(), ..Default::default() });
            Fix {
                title: cut(&format!("Make it work: {}", item.title), 90),
                spec: format!(
                    "Someone who hadn't seen the code used the finished app, and this didn't work.\n\nWhat they did: {}\nIt works when: {}\nWhat happened: {}\n\nFind out why on the running app first, fix the cause, and add a test that fails without the fix.",
                    if item.steps.is_empty() { &item.title } else { &item.steps },
                    item.expect,
                    what_happened(t)
                ),
                accept: vec![Accept { hidden: false, ..item }],
            }
        })
        .collect();
    if !rough.is_empty() {
        let list: String = rough.iter().map(|f| format!("- {}{}{}\n", f.file.as_deref().map(|s| format!("{s}: ")).unwrap_or_default(), f.title, if f.why.is_empty() { String::new() } else { format!(". {}", f.why) })).collect();
        out.push(Fix {
            title: "Fix what people would trip over".into(),
            spec: format!("Someone who hadn't seen the code used the finished app and looked at each of its screens. These are what a person would trip over:\n\n{list}\nFix each one where it comes from, not only on the screen it was seen on: if a name is cut badly on one list, it's cut badly on all of them."),
            accept: rough
                .iter()
                .enumerate()
                .map(|(i, f)| Accept {
                    id: format!("trip-{}", i + 1),
                    title: f.title.clone(),
                    steps: f.file.as_deref().map(|s| format!("go to the screen in {s}, at both sizes")).unwrap_or_else(|| "go where it happened, at both sizes".into()),
                    expect: format!("this no longer happens, there or on any screen like it: {}", if f.why.is_empty() { &f.title } else { &f.why }),
                    needs: vec!["screen".into()],
                    hidden: false,
                })
                .collect(),
        });
    }
    out
}

fn left_open(kids: &[&Task]) -> Vec<Task> {
    kids.iter().filter(|t| !t.walk && t.state == TaskState::Landed && t.landed.is_none()).map(|t| (*t).clone()).collect()
}

pub fn tidy_prompt(goal: &Task, kids: &[&Task]) -> String {
    let list: String = left_open(kids).iter().map(|t| format!("- {} “{}”, {}\n", t.id, t.title, t.pr.as_deref().unwrap_or("no pull request"))).collect();
    format!(
        "Every step of “{}” ({}) is finished, but it can't be tried whole yet: these still have a pull request that never merged.\n\n{list}\nFor each one, look at what's on main and decide:\n- If other work already brought in what it does, drop it (op drop, with text saying which pull request replaced it). That closes its pull request.\n- If something in it is still missing from main, file a task for that part (op add with goal: {}, ready: true), then drop the old one.\n\nDon't wait on the person. The final walk starts by itself once none of them is open.",
        goal.title, goal.id, goal.id
    )
}

pub fn next(goal: &Task, kids: &[&Task]) -> Next {
    if kids.iter().any(|t| !t.state.finished()) {
        return Next::Wait;
    }
    let steps: Vec<&&Task> = kids.iter().filter(|t| !t.walk && t.state == TaskState::Landed).collect();
    if steps.is_empty() {
        return Next::Ask("None of its steps landed, so there's nothing to try.".into());
    }
    let unmerged = left_open(kids);
    if !unmerged.is_empty() {
        return Next::Ask(format!("{UNMERGED}{}.", quoted(unmerged.iter().map(|t| t.title.as_str()))));
    }
    let since = goal.notes.iter().rev().find(|n| n.by == "you").map_or(0, |n| n.at_ms);
    let walks: Vec<&&Task> = kids.iter().filter(|t| t.walk && t.created_ms > since).collect();
    let Some(last) = walks.iter().max_by_key(|t| t.created_ms) else { return Next::Walk };
    if last.state != TaskState::Landed || last.tried.is_empty() {
        let lost = walks.iter().filter(|t| t.state != TaskState::Landed || t.tried.is_empty()).count();
        return if lost < LOST_WALKS { Next::Walk } else { Next::Ask("Nobody could try the finished app: its last walks stopped before they said anything.".into()) };
    }
    if steps.iter().any(|t| t.created_ms > last.created_ms) {
        return Next::Walk;
    }
    let rounds = walks.iter().filter(|t| t.state == TaskState::Landed).count();
    let rough: Vec<&Finding> = last.found.iter().filter(|f| f.severity == Severity::Block || (f.severity == Severity::Warn && rounds <= POLISH_ROUNDS)).collect();
    let times = |id: &str| walks.iter().flat_map(|w| &w.tried).filter(|t| t.id == id && failed(t)).count();
    let (stuck, bad): (Vec<&Tried>, Vec<&Tried>) = last.tried.iter().filter(|t| failed(t)).partition(|t| times(&t.id) > FIX_ROUNDS);
    let again = !bad.is_empty() || rough.iter().any(|f| f.severity == Severity::Warn) || (!rough.is_empty() && rounds <= FIX_ROUNDS);
    if again && rounds < MOST_WALKS {
        return Next::Fix(fixes(goal, &bad, &rough));
    }
    let works = last.tried.iter().filter(|t| t.ok).count();
    let all = last.tried.len();
    let mut left = Vec::new();
    let named = |them: &[&Tried]| quoted(them.iter().map(|t| t.title.as_str()));
    if !stuck.is_empty() {
        left.push(format!("{} still {} after {FIX_ROUNDS} rounds of fixes.", named(&stuck), if stuck.len() == 1 { "doesn't" } else { "don't" }));
    }
    if !bad.is_empty() {
        left.push(format!("{} {} yet.", named(&bad), if bad.len() == 1 { "doesn't" } else { "don't" }));
    }
    if !rough.is_empty() {
        left.push(format!("Still hard to use: {}.", rough.iter().map(|f| f.title.as_str()).collect::<Vec<_>>().join("; ")));
    }
    for t in last.tried.iter().filter(|t| t.broken) {
        left.push(format!("“{}” couldn't be tried: {}", t.title, cut(&t.said, 300)));
    }
    if left.is_empty() {
        return Next::Done(format!("all {all} things on its list work for real"));
    }
    let more: Vec<String> = stuck.iter().chain(&bad).map(|t| format!("**{}**: {}", t.title, what_happened(t))).collect();
    let more = if more.is_empty() { String::new() } else { format!("\n\n{}", more.join("\n\n")) };
    Next::Ask(format!("{works} of {all} things on its list work for real. {}{more}", left.join(" ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(v: serde_json::Value) -> Task {
        let mut base = serde_json::json!({"id": "t", "title": "T", "repo": "/r", "updated_ms": 0, "created_ms": 1});
        base.as_object_mut().unwrap().extend(v.as_object().unwrap().clone());
        serde_json::from_value(base).unwrap()
    }

    fn goal() -> Task {
        task(serde_json::json!({"id": "g", "plan": true, "state": "planned", "accept": [{"id": "logs", "title": "Read a log", "steps": "open it", "expect": "the real lines"}, {"id": "odd", "title": "Odd names", "expect": "whole", "hidden": true}]}))
    }

    fn step(at: u64) -> Task {
        task(serde_json::json!({"id": "s", "state": "landed", "landed": "abc", "created_ms": at}))
    }

    fn walk(at: u64, logs: &str, how: &str, found: serde_json::Value) -> Task {
        let accept = goal().accept;
        let mut t = task(serde_json::json!({"id": "w", "walk": true, "state": "landed", "landed": "walk", "created_ms": at, "found": found}));
        t.tried = vec![crate::tryout::result(&accept[0], logs, how, "five lines"), crate::tryout::result(&accept[1], "pass", "real", "ok")];
        t
    }

    #[test]
    fn landing_every_step_isnt_the_end_someone_has_to_use_it() {
        let g = goal();
        assert_eq!(next(&g, &[&task(serde_json::json!({"state": "running"}))]), Next::Wait);
        assert_eq!(next(&g, &[&step(2)]), Next::Walk);
        let done = next(&g, &[&step(2), &walk(3, "pass", "real", serde_json::json!([]))]);
        assert_eq!(done, Next::Done("all 2 things on its list work for real".into()));
        assert_eq!(next(&g, &[&step(2), &walk(3, "pass", "real", serde_json::json!([])), &step(4)]), Next::Walk, "a step after the walk means another walk");
    }

    #[test]
    fn a_pull_request_that_never_merged_isnt_done() {
        let open = task(serde_json::json!({"title": "Shell", "state": "landed", "pr": "https://github.com/o/r/pull/3"}));
        let Next::Ask(why) = next(&goal(), &[&step(2), &open]) else { panic!() };
        assert!(why.starts_with(UNMERGED) && why.contains("“Shell”"), "{why}");
    }

    #[test]
    fn made_up_data_files_a_fix_and_after_three_rounds_it_asks() {
        let g = goal();
        let fake = |at| walk(at, "pass", "stand_in", serde_json::json!([]));
        let Next::Fix(f) = next(&g, &[&step(2), &fake(3)]) else { panic!() };
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].title, "Make it work: Read a log");
        assert!(f[0].spec.contains("what's on screen is made up") && f[0].accept[0].id == "logs");
        let all = [step(2), fake(3), step(4), fake(5), step(6), fake(7), step(8), fake(9)];
        let refs: Vec<&Task> = all.iter().collect();
        let Next::Ask(why) = next(&g, &refs) else { panic!() };
        assert!(why.starts_with("1 of 2 things") && why.contains("“Read a log” still doesn't after 3 rounds of fixes.\n\n**Read a log**") && why.contains("made up"), "{why}");
        let mut told = g.clone();
        told.notes.push(tessel_proto::task::TaskNote { at_ms: 8, by: "you".into(), text: "use the real cluster".into() });
        assert!(matches!(next(&told, &refs), Next::Fix(_)), "what the person says starts the count again");
    }

    #[test]
    fn something_that_only_just_broke_gets_its_own_rounds() {
        let g = goal();
        let flip = |at: u64, odd: &str| {
            let mut w = walk(at, "pass", "real", serde_json::json!([]));
            w.tried[1] = crate::tryout::result(&g.accept[1], odd, "real", "cut");
            w
        };
        let fake = |at| walk(at, "pass", "stand_in", serde_json::json!([]));
        let all = [step(2), fake(3), step(4), fake(5), step(6), fake(7), step(8), flip(9, "fail")];
        let Next::Fix(f) = next(&g, &all.iter().collect::<Vec<_>>()) else { panic!("its first failure isn't its fourth") };
        assert_eq!(f.iter().map(|f| f.title.as_str()).collect::<Vec<_>>(), ["Make it work: Odd names"]);
        let more = [step(2), flip(3, "pass"), step(4), flip(5, "pass"), step(6), flip(7, "pass"), step(8), flip(9, "pass"), step(10), flip(11, "fail"), step(12), flip(13, "fail")];
        let Next::Ask(why) = next(&g, &more.iter().collect::<Vec<_>>()) else { panic!("six walks are enough") };
        assert!(why.contains("“Odd names” doesn't yet.") && !why.contains("3 rounds"), "{why}");
    }

    #[test]
    fn whats_hard_to_use_is_fixed_too_but_not_forever() {
        let rough = || serde_json::json!([{"lens": "use", "file": "pods", "severity": "warn", "title": "Names look the same", "why": "cut in the middle"}]);
        let g = goal();
        let ok = |at| walk(at, "pass", "real", rough());
        let Next::Fix(f) = next(&g, &[&step(2), &ok(3)]) else { panic!() };
        assert!(f[0].spec.contains("- pods: Names look the same. cut in the middle"), "{}", f[0].spec);
        assert_eq!((f[0].accept.len(), f[0].accept[0].title.as_str()), (1, "Names look the same"), "each one is tried again before it lands");
        assert!(matches!(next(&g, &[&step(2), &ok(3), &step(4), &ok(5), &step(6), &ok(7)]), Next::Done(_)), "small things don't keep a working app open");
    }

    #[test]
    fn what_couldnt_be_tried_goes_to_the_person_with_whats_missing() {
        let Next::Ask(why) = next(&goal(), &[&step(2), &walk(3, "not_run", "", serde_json::json!([]))]) else { panic!() };
        assert_eq!(why, "1 of 2 things on its list work for real. “Read a log” couldn't be tried: five lines");
        let lost = |at| task(serde_json::json!({"walk": true, "state": "dropped", "created_ms": at}));
        assert_eq!(next(&goal(), &[&step(2), &lost(3)]), Next::Walk);
        assert!(matches!(next(&goal(), &[&step(2), &lost(3), &lost(4)]), Next::Ask(_)));
    }
}
