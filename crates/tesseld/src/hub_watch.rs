use super::calendar_state::About;
use super::*;
use tessel_proto::task::{Task, TaskState};

const KICK_EVERY: std::time::Duration = std::time::Duration::from_secs(60 * 60);
pub(super) const STOPPED: &str = "This repository's work stopped moving";

fn still_open(t: &Task) -> bool {
    !t.state.finished() && (!t.plan || (t.state == TaskState::Review && t.tried.is_empty()))
}

pub(super) fn stalled(tasks: &[&Task], moved_ms: u64, now: u64, stall_ms: u64) -> bool {
    let open: Vec<&&Task> = tasks.iter().filter(|t| still_open(t)).collect();
    !open.is_empty() && !open.iter().any(|t| t.state.active() || t.state == TaskState::Checking) && now.saturating_sub(moved_ms) >= stall_ms
}

fn line(text: &str, most: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > most { format!("{}…", flat.chars().take(most).collect::<String>()) } else { flat }
}

pub(super) fn brief(repo: &str, tasks: &[&Task], minutes: u64) -> String {
    let by_id: HashMap<&str, &&Task> = tasks.iter().map(|t| (t.id.as_str(), t)).collect();
    let mut out = format!("{STOPPED}: nothing in {repo} has run or changed for {minutes} minutes, and this is what's still open.\n\n");
    for t in tasks.iter().filter(|t| still_open(t)) {
        out.push_str(&format!("- {} [{}] {}", t.id, t.state.word(), t.title));
        let waits: Vec<String> = t.deps.iter().map(|d| match by_id.get(d.as_str()) {
            Some(x) => format!("{} ({})", d, x.state.word()),
            None => d.clone(),
        }).collect();
        if !waits.is_empty() {
            out.push_str(&format!("; waits on {}", waits.join(", ")));
        }
        if let Some(pr) = &t.pr {
            out.push_str(&format!("; PR {pr}"));
        }
        if let Some(a) = &t.ask {
            out.push_str(&format!("; asks: {}", line(a, 240)));
        }
        if let Some(n) = t.notes.last() {
            out.push_str(&format!("; last: {}", line(&n.text, 200)));
        }
        out.push('\n');
    }
    let mut landed: Vec<&&Task> = tasks.iter().filter(|t| t.state == TaskState::Landed).collect();
    landed.sort_by_key(|t| std::cmp::Reverse(t.updated_ms));
    if !landed.is_empty() {
        out.push_str("\nLanded lately: ");
        out.push_str(&landed.iter().take(8).map(|t| t.title.as_str()).collect::<Vec<_>>().join("; "));
        out.push('\n');
    }
    out.push_str("\nNobody is here to unstick it, so you do: find out why it stopped (check GitHub for what's already merged) and fix it with your tools. Drop tasks whose work is already on main, start tasks left as drafts, re-file landings for finished work that's stuck, and change what tasks wait for with op note and after. If a plan was set aside but everything its goal asked for is already on main, ask for its final walk (op walk, its id): someone uses the finished app, and that decides whether the goal is done. Never drop or land a goal yourself. Don't ask: decide, and record each call with op decide. Then stop with one line: what was wrong and what you did.");
    out
}

impl Hub {
    pub(super) fn watch_goals(&mut self) {
        if self.rests() || crate::workers::is_worker(&self.cfg.paths.home) {
            return;
        }
        let now = now_ms();
        let stall_ms = self.cfg.stall.as_millis() as u64;
        let mut repos: HashMap<String, Vec<&Task>> = HashMap::new();
        for t in self.tasks.values().filter(|t| !t.cleared) {
            repos.entry(t.repo.clone()).or_default().push(t);
        }
        let mut due: Vec<(String, String, usize)> = Vec::new();
        for (repo, tasks) in &repos {
            if self.kicked.get(repo).is_some_and(|at| at.elapsed() < KICK_EVERY) {
                continue;
            }
            let moved = self.last_moved(tasks);
            if !stalled(tasks, moved, now, stall_ms) || !crate::board::factory(std::path::Path::new(repo)).decides_itself {
                continue;
            }
            let open = tasks.iter().filter(|t| still_open(t)).count();
            due.push((repo.clone(), brief(repo, tasks, now.saturating_sub(moved) / 60_000), open));
        }
        for (repo, text, open) in due {
            self.kicked.insert(repo.clone(), std::time::Instant::now());
            let name = std::path::Path::new(&repo).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_else(|| repo.clone());
            match self.foreman(repo.clone(), text) {
                Ok(_) => self.ping_person(format!("{name} stopped moving ({open} open, nothing running). Its factory agent is on it; what it decides shows under Decided for you."), About::Repo { repo }),
                Err(e) => self.ping_person(format!("{name} stopped moving ({open} open, nothing running), and its factory agent couldn't start: {}", e.message), About::Repo { repo }),
            }
        }
    }

    pub(super) fn stopped(&self, repo: &str) -> bool {
        let tasks: Vec<&Task> = self.tasks.values().filter(|t| !t.cleared && t.repo == repo).collect();
        stalled(&tasks, self.last_moved(&tasks), now_ms(), self.cfg.stall.as_millis() as u64)
    }

    fn last_moved(&self, tasks: &[&Task]) -> u64 {
        tasks.iter().map(|t| self.state_since.get(&t.id).copied().unwrap_or(t.updated_ms)).max().unwrap_or(0)
    }

    pub(super) fn ping_now(&self, text: String) {
        let Some(user) = crate::profile::load(&self.cfg.paths.home).slack_askers.first().cloned().filter(|u| !u.trim().is_empty()) else { return };
        let (home, stub) = (self.cfg.paths.home.clone(), self.cfg.slack.clone());
        tokio::spawn(async move {
            let Ok(api) = crate::slack::connect(home, stub).await else { return };
            let Ok(open) = api.call("conversations.open", &[("users", user)]).await else { return };
            let Some(channel) = open["channel"]["id"].as_str().map(str::to_owned) else { return };
            let _ = api.call("chat.postMessage", &[("channel", channel), ("text", text)]).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str, state: TaskState, deps: &[&str]) -> Task {
        let mut t: Task = serde_json::from_value(serde_json::json!({"id": id, "title": format!("Task {id}"), "repo": "/r", "created_ms": 1, "updated_ms": 1})).unwrap();
        t.state = state;
        t.deps = deps.iter().map(|d| (*d).to_owned()).collect();
        t
    }

    #[test]
    fn work_has_stopped_when_something_is_open_nothing_runs_and_nothing_changed_for_a_while() {
        let (waiting, landed, running) = (task("a", TaskState::Ready, &["b"]), task("c", TaskState::Landed, &[]), task("d", TaskState::Running, &[]));
        let stall = 20 * 60_000;
        assert!(stalled(&[&waiting, &landed], 0, stall, stall));
        assert!(!stalled(&[&waiting, &landed], 0, stall - 1, stall), "not yet");
        assert!(!stalled(&[&waiting, &running], 0, stall, stall), "an agent at work isn't a stall, however long it takes");
        assert!(!stalled(&[&landed], 0, stall, stall), "all done isn't a stall");
        let mut plan = task("p", TaskState::Planned, &[]);
        plan.plan = true;
        assert!(!stalled(&[&plan, &landed], 0, stall, stall), "a plan waiting on its finished steps isn't work");
        plan.state = TaskState::Review;
        plan.ask = Some("8 of its 19 tasks landed; the rest were dropped".into());
        assert!(stalled(&[&plan, &landed], 0, stall, stall), "but a goal set aside half done is");
    }

    #[test]
    fn the_brief_shows_what_waits_on_what_and_why() {
        let mut stuck = task("t75438", TaskState::Review, &[]);
        stuck.title = "Land scale, restart, delete (PR #24)".into();
        stuck.ask = Some("its sandbox broke 3 times (its sandbox ran out of disk): it needs a look".into());
        let waiting = task("t3ed43", TaskState::Ready, &["t75438"]);
        let mut done = task("t05ebd", TaskState::Landed, &[]);
        done.title = "Live log streaming".into();
        let b = brief("/apps/mooring", &[&stuck, &waiting, &done], 240);
        assert!(b.contains("t3ed43 [queued]") || b.contains("t3ed43 ["), "{b}");
        assert!(b.contains("waits on t75438 ("), "{b}");
        assert!(b.contains("asks: its sandbox broke 3 times"), "{b}");
        assert!(b.contains("Landed lately: Live log streaming"), "{b}");
        assert!(b.contains("240 minutes") && b.contains("Don't ask"), "{b}");
    }
}
