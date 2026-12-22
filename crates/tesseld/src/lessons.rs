use std::io::Write as _;
use std::path::{Path, PathBuf};
use tessel_proto::Millis;
use tessel_proto::task::{Lesson, TaskAct};

pub const TOLD: usize = 5;
const LONGEST: usize = 400;

fn file(home: &Path, repo: &str) -> PathBuf {
    let name = Path::new(repo).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    home.join("lessons").join(format!("{name}.jsonl"))
}

pub fn from_act(act: &TaskAct, task: &str, title: &str, at_ms: Millis) -> Option<Lesson> {
    let (dropped, why) = match act {
        TaskAct::Change { text } if !text.starts_with(tessel_proto::task::FINISH_PR) => (false, text),
        TaskAct::Drop { why } => (true, why),
        _ => return None,
    };
    let why = why.split_whitespace().collect::<Vec<_>>().join(" ");
    if why.is_empty() {
        return None;
    }
    let why = if why.chars().count() > LONGEST { format!("{}…", why.chars().take(LONGEST).collect::<String>().trim_end()) } else { why };
    Some(Lesson { at_ms, task: task.to_owned(), title: title.to_owned(), dropped, why })
}

pub fn keep(home: &Path, repo: &str, lesson: &Lesson) -> std::io::Result<()> {
    if load(home, repo).last().is_some_and(|l| l.task == lesson.task && l.why == lesson.why) {
        return Ok(());
    }
    let path = file(home, repo);
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(f, "{}", serde_json::to_string(lesson)?)
}

pub fn load(home: &Path, repo: &str) -> Vec<Lesson> {
    let raw = std::fs::read_to_string(file(home, repo)).unwrap_or_default();
    raw.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

pub fn brief(home: &Path, repo: &str) -> String {
    let all = load(home, repo);
    if all.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = all.iter().rev().take(TOLD).map(line).collect();
    format!("\n\nWhat the person sent back or turned down in this repository lately, newest first. Don't make them say any of it again:\n{}", lines.join("\n"))
}

fn line(l: &Lesson) -> String {
    format!("- {} “{}”: {}", if l.dropped { "Dropped" } else { "Sent back" }, l.title, l.why)
}

pub fn ask_rules(goal: &str, since: &[Lesson]) -> String {
    let lines: Vec<String> = since.iter().rev().take(12).rev().map(line).collect();
    format!(
        "The goal “{goal}” is done. While it ran, the person sent these back or turned them down:\n{}\n\nIf any of it would hold for whatever they build next, write it as a rule: one plain line each, three at most, nothing that's already in how they want things. Put them to the person in a single question they can pick several answers from, then record each one they pick with op remember. If none of it goes beyond this goal, do nothing and say so in one line.",
        lines.join("\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> PathBuf {
        std::env::temp_dir().join(format!("tessel-lessons-{}", uuid::Uuid::new_v4().simple()))
    }

    #[test]
    fn only_a_reason_is_a_lesson() {
        let change = |t: &str| TaskAct::Change { text: t.into() };
        assert_eq!(from_act(&change("  too much\n text "), "t1", "List", 5).unwrap().why, "too much text");
        assert!(from_act(&change("  "), "t1", "List", 5).is_none());
        assert!(from_act(&TaskAct::Drop { why: String::new() }, "t1", "List", 5).is_none(), "dropping without a word teaches nothing");
        assert!(from_act(&TaskAct::Drop { why: "wrong idea".into() }, "t1", "List", 5).unwrap().dropped);
        assert!(from_act(&TaskAct::Land, "t1", "List", 5).is_none());
        assert!(from_act(&change(&format!("{} in it", tessel_proto::task::FINISH_PR)), "t1", "List", 5).is_none(), "the app's own words aren't the person's");
        assert!(from_act(&change(&"é".repeat(900)), "t1", "List", 5).unwrap().why.chars().count() <= LONGEST + 1);
    }

    #[test]
    fn agents_are_told_the_last_five() {
        let home = home();
        assert_eq!(brief(&home, "/r/app"), "");
        for i in 0..7 {
            keep(&home, "/r/app", &Lesson { at_ms: i, task: format!("t{i}"), title: format!("Task {i}"), dropped: i == 6, why: format!("reason {i}") }).unwrap();
        }
        let last = load(&home, "/r/app").pop().unwrap();
        keep(&home, "/r/app", &last).unwrap();
        assert_eq!(load(&home, "/r/app").len(), 7, "sent twice, kept once");
        let b = brief(&home, "/r/app");
        assert!(b.contains("Dropped “Task 6”: reason 6") && b.contains("Sent back “Task 2”: reason 2") && !b.contains("reason 1"), "{b}");
        assert!(b.find("reason 6") < b.find("reason 2"));
        assert_eq!(brief(&home, "/r/other"), "", "another repository's are its own");
        let _ = std::fs::remove_dir_all(home);
    }
}
