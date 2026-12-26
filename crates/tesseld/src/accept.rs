use tessel_proto::task::{Accept, Task};

pub const LEAST: usize = 5;
pub const MOST: usize = 12;
pub const NEEDS: [&str; 4] = ["screen", "docker", "cluster", "network"];

pub fn tidy(list: Vec<Accept>) -> Result<Vec<Accept>, String> {
    let mut out: Vec<Accept> = Vec::new();
    for a in list {
        let title = a.title.trim().to_owned();
        if title.is_empty() {
            return Err("every item needs a title: what the person does".into());
        }
        if a.expect.trim().is_empty() {
            return Err(format!("“{title}” doesn't say what to expect: write what the person sees when it works"));
        }
        if let Some(n) = a.needs.iter().find(|n| !NEEDS.contains(&n.trim())) {
            return Err(format!("“{title}” needs {n:?}, which isn't one of {}", NEEDS.join(", ")));
        }
        let wanted = if a.id.trim().is_empty() { &title } else { &a.id };
        let base: String = crate::workflow::slug(wanted).chars().take(32).collect::<String>().trim_matches('-').to_owned();
        let base = if base.is_empty() { "item".to_owned() } else { base };
        let id = (1..).map(|n| if n == 1 { base.clone() } else { format!("{base}-{n}") }).find(|i| !out.iter().any(|x| x.id == *i)).unwrap_or(base);
        out.push(Accept { id, title, steps: a.steps.trim().to_owned(), expect: a.expect.trim().to_owned(), needs: a.needs.iter().map(|n| n.trim().to_owned()).collect(), hidden: a.hidden });
    }
    if out.len() > MOST {
        return Err(format!("{} items is too many to walk: keep the {MOST} that matter most", out.len()));
    }
    Ok(out)
}

pub fn pick(goal: &[Accept], ids: &[Accept]) -> Result<Vec<Accept>, String> {
    let mut out: Vec<Accept> = Vec::new();
    for want in ids {
        let Some(a) = goal.iter().find(|a| a.id == want.id.trim()) else {
            let open: Vec<&str> = goal.iter().filter(|a| !a.hidden).map(|a| a.id.as_str()).collect();
            return Err(if open.is_empty() { "record the goal's acceptance list first (op accept, items)".into() } else { format!("the goal's list has no {:?}: it has {}", want.id, open.join(", ")) });
        };
        if a.hidden {
            return Err(format!("{:?} is kept back for the final walk: leave it out of the steps", a.id));
        }
        if !out.iter().any(|x| x.id == a.id) {
            out.push(a.clone());
        }
    }
    Ok(out)
}

pub fn gap(goal: &[Accept], steps: &[&Task]) -> Option<String> {
    if goal.is_empty() {
        return Some("there's no acceptance list".into());
    }
    if goal.len() < LEAST {
        return Some(format!("the acceptance list has {} of at least {LEAST} items", goal.len()));
    }
    if !goal.iter().any(|a| a.hidden) {
        return Some("no item is kept back as hidden".into());
    }
    let missed: Vec<&str> = goal.iter().filter(|a| !a.hidden && !steps.iter().any(|t| t.accept.iter().any(|x| x.id == a.id))).map(|a| a.id.as_str()).collect();
    (!missed.is_empty()).then(|| format!("no step finishes {}", missed.join(", ")))
}

pub fn list_brief() -> String {
    format!(
        "\n\nBefore you file any step, record the goal's acceptance list with tessel_task (op accept, items: a list). It's how everyone will know the goal is done: when every step has landed, someone who hasn't seen the code builds the app and does each item, and the goal only closes when they all work for real. \
Write {LEAST} to {MOST} items, each one thing a person does with the finished app, in their words: \
{{\"title\": \"Stop a server\", \"steps\": \"start `python3 -m http.server 8123`, find 8123 in the list, press Stop, confirm\", \"expect\": \"it leaves the list within two seconds and `lsof -i :8123` shows nothing\", \"needs\": [\"screen\"]}}. \
`expect` names something to check outside the app too (a command, a file, the other end), so made-up data can't pass. It's about the running app only: never a pull request, its screenshots, a review, a merge or a deploy, which all come after the item is tried. Keep an item to what one step finishes: five screens built by five steps are five items. `needs` is any of {}. \
Cover the main job, the empty and the failing case, long names and lots of data, and changing the window's size when there is one. \
Mark 2 or 3 of them \"hidden\": true: nobody building it sees those, so choose ones a careful builder would get right anyway. \
Then give each step the ids it finishes with op add's accept. Every item that isn't hidden belongs to at least one step: the one after which it works from end to end. Never mention the hidden ones in a step.",
        NEEDS.join(", ")
    )
}

pub fn relist_prompt(gap: &str) -> String {
    format!(
        "The plan isn't ready: {gap}. Nothing starts until it is.{}\n\nFor steps you've filed already, set what each one finishes with tessel_task op accept, id: the step's id, accept: [item ids]. Then stop with one line saying what you changed.",
        list_brief()
    )
}

pub fn step_brief(list: &[Accept]) -> String {
    if list.is_empty() {
        return String::new();
    }
    let mut out = String::from("\n\nWhen this lands, a person can do these for real. Someone tries each one on the running app before it merges, and checks it against the world outside the app:\n");
    for a in list {
        out.push_str(&format!("- {}{}: {}\n", a.title, if a.steps.is_empty() { String::new() } else { format!(" ({})", a.steps) }, a.expect));
    }
    out.push_str("\nWhen one of these covers more than this task asks for, only your part of it is yours; the rest belongs to another task. Made-up data belongs in tests only. The app itself never shows sample data, a fake log or a pretend result: when something isn't connected yet, leave it out or say so on the screen. Try each item yourself first, on the running app.");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(title: &str, hidden: bool) -> Accept {
        Accept { title: title.into(), expect: "it works".into(), hidden, ..Default::default() }
    }

    fn step(ids: &[&str]) -> Task {
        serde_json::from_value(serde_json::json!({"id": "s", "title": "s", "repo": "/r", "created_ms": 0, "updated_ms": 0, "accept": ids.iter().map(|i| serde_json::json!({"id": i})).collect::<Vec<_>>()})).unwrap()
    }

    #[test]
    fn a_list_gets_ids_and_refuses_items_nobody_could_check() {
        let list = tidy(vec![item("Stop a server", false), item("Stop a server", true)]).unwrap();
        assert_eq!(list.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["stop-a-server", "stop-a-server-2"]);
        assert!(tidy(vec![Accept { title: "Search".into(), ..Default::default() }]).unwrap_err().contains("what to expect"));
        assert!(tidy(vec![Accept { needs: vec!["a mac".into()], ..item("Search", false) }]).unwrap_err().contains("screen, docker, cluster, network"));
        assert!(tidy((0..13).map(|i| item(&format!("do {i}"), false)).collect()).unwrap_err().contains("too many"));
    }

    #[test]
    fn a_plan_is_ready_once_every_open_item_belongs_to_a_step() {
        let mut goal = tidy((0..5).map(|i| item(&format!("do {i}"), false)).collect()).unwrap();
        let steps = [step(&["do-0", "do-1"]), step(&["do-2", "do-3"])];
        let refs: Vec<&Task> = steps.iter().collect();
        assert_eq!(gap(&[], &refs).as_deref(), Some("there's no acceptance list"));
        assert_eq!(gap(&goal[..3], &refs).as_deref(), Some("the acceptance list has 3 of at least 5 items"));
        assert_eq!(gap(&goal, &refs).as_deref(), Some("no item is kept back as hidden"));
        goal[0].hidden = true;
        assert_eq!(gap(&goal, &refs).as_deref(), Some("no step finishes do-4"));
        goal[4].hidden = true;
        assert_eq!(gap(&goal, &refs), None, "and nobody has to cover what's hidden");
    }

    #[test]
    fn a_step_takes_items_from_the_goal_but_never_a_hidden_one() {
        let goal = tidy(vec![item("Stop a server", false), item("Survive a crash", true)]).unwrap();
        let id = |i: &str| Accept { id: i.into(), ..Default::default() };
        assert_eq!(pick(&goal, &[id("stop-a-server")]).unwrap()[0].expect, "it works", "the step gets the whole item, not just its id");
        assert!(pick(&goal, &[id("survive-a-crash")]).unwrap_err().contains("kept back"));
        let unknown = pick(&goal, &[id("fly")]).unwrap_err();
        assert!(unknown.contains("stop-a-server") && !unknown.contains("survive"), "{unknown}");
        assert!(pick(&[], &[id("fly")]).unwrap_err().contains("list first"));
    }
}
