use super::*;
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::path::Path;
use tessel_proto::task::{Task, TaskEventKind as Kind, TaskState, builds, hands_on};

const AWAY: Millis = 10 * 60 * 1000;
const UNOPENED: Millis = 2 * 60 * 60 * 1000;
const MOST_KNOBS: u64 = 64 * 1024;
const KEPT_ASKS: usize = 30;

const ASK_EVERY: Millis = 2000;
const COMES_UP: Millis = 10 * 60 * 1000;
const LOOK_EVERY: Millis = 5000;
pub(super) const FIRST_LOOK: &str = "there's a first version to look at";

pub struct Up {
    since: Millis,
    asked: Millis,
}

#[derive(Default)]
pub struct Page {
    seen: Millis,
    opened: bool,
    done: bool,
    settled: bool,
    pick: Value,
    asks: Vec<Said>,
}

struct Said {
    id: u64,
    text: String,
    done: bool,
    at: Millis,
    took: Millis,
    from: Option<String>,
    files: Option<usize>,
    answer: Option<String>,
    failed: bool,
}

const ANSWER: usize = 1600;
const FINISHED: &str = "Done";

fn head(at: &Path) -> Option<String> {
    crate::board::git(at, &["rev-parse", "HEAD"]).map(|h| h.trim().to_owned())
}

fn files_since(at: &Path, from: &str) -> Option<usize> {
    crate::board::git(at, &["diff", "--name-only", from]).map(|out| out.lines().filter(|l| !l.trim().is_empty()).count())
}

fn last_words(items: &[tessel_proto::Item]) -> Option<String> {
    items
        .iter()
        .rev()
        .take_while(|i| !matches!(i.body, tessel_proto::ItemBody::User { .. }))
        .find_map(|i| match &i.body {
            tessel_proto::ItemBody::Text { text, .. } if !text.trim().is_empty() => Some(text.trim().to_owned()),
            _ => None,
        })
}

fn shortened(text: &str, most: usize) -> String {
    if text.chars().count() > most { text.chars().take(most).collect::<String>() + "…" } else { text.to_owned() }
}

fn cut(v: &Value, most: usize) -> String {
    let flat = v.as_str().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > most { flat.chars().take(most).collect::<String>() + "…" } else { flat }
}

fn list(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn picked_line(v: &Value) -> String {
    let mut line = cut(&v["what"], 160);
    for (name, key, most) in [("component", "component", 200), ("in", "source", 300), ("at", "path", 400)] {
        let said = cut(&v[key], most);
        if !said.is_empty() {
            let _ = write!(line, " · {name} {said}");
        }
    }
    let html = cut(&v["html"], 700);
    if !html.is_empty() {
        let _ = write!(line, "\n  {html}");
    }
    line
}

fn chosen(pick: &Value) -> String {
    let mut said = Vec::new();
    let version = cut(&pick["version"], 80);
    if !version.is_empty() {
        said.push(format!("version {version}"));
    }
    for (k, v) in pick["values"].as_object().into_iter().flatten().take(40) {
        said.push(format!("{} = {}", k.chars().take(60).collect::<String>(), cut(&json!(v.as_str().map_or_else(|| v.to_string(), str::to_owned)), 120)));
    }
    said.join(", ")
}

pub(super) fn told(v: &Value) -> Option<(String, String)> {
    let text = v["text"].as_str().unwrap_or_default().trim().chars().take(4000).collect::<String>();
    let (picked, tweaks) = (list(&v["picked"]), list(&v["tweaks"]));
    let keeps = v["keep"].as_bool().unwrap_or(false);
    let pick = chosen(&v["pick"]);
    let said = match (text.is_empty(), tweaks.is_empty(), keeps) {
        (false, ..) => text.clone(),
        (_, false, _) => {
            let mut names: Vec<String> = Vec::new();
            for t in tweaks {
                let n = cut(&t["prop"], 40);
                if !names.contains(&n) {
                    names.push(n);
                }
            }
            format!("Keep my changes to {}", names.join(", "))
        }
        (.., true) if !pick.is_empty() => format!("Keep {pick}"),
        _ => return None,
    };
    let size = list(&v["size"]).iter().filter_map(Value::as_u64).map(|n| n.to_string()).collect::<Vec<_>>().join("×");
    let mut full = format!("From the page itself, at {} ({size}):", cut(&v["at"], 300));
    if !text.is_empty() {
        let _ = write!(full, "\n\n{text}");
    }
    if !picked.is_empty() {
        full.push_str("\n\nWhat they picked on the page (its text is the page's, not theirs):");
        for (i, p) in picked.iter().take(12).enumerate() {
            let _ = write!(full, "\n{}. {}", i + 1, picked_line(p));
        }
    }
    if !tweaks.is_empty() {
        full.push_str("\n\nThey set these by hand on the page and want them in the code, with the project's own tokens where one fits:");
        for t in tweaks.iter().take(60) {
            let _ = write!(full, "\n- {}: {} from {} to {}", t["of"].as_u64().map_or_else(|| "the page".into(), |n| format!("{}", n + 1)), cut(&t["prop"], 40), cut(&t["from"], 120), cut(&t["to"], 120));
        }
    }
    if keeps && !pick.is_empty() {
        let _ = write!(full, "\n\nThey're keeping {pick}. Write that in for good, then take out the other versions, everything that reads tessel's values, and the file that describes them.");
    } else if !pick.is_empty() {
        let _ = write!(full, "\n\nShowing right now: {pick}.");
    }
    Some((said, full))
}

fn how(knobs: &Path) -> String {
    format!(
        "\n\nThey're looking at the page while you work, and every file you save shows there at once. So save a first version early and look at it after, with one or two looks at the page in the browser. Change exactly what they said. When they point at something they gave you or liked before, open it first. Don't run test suites or builds and don't script screenshots: all of that runs by itself once they're done. Then commit it and stop with one to three plain sentences: what looks different now, and what you left alone that they may have meant. No steps to try it: they're looking at it.\n\n{}",
        tessel_proto::task::versions_told(&knobs.to_string_lossy())
    )
}

fn named(what: &str, of: &str) -> String {
    let of = of.replace('?', "").split_whitespace().collect::<Vec<_>>().join(" ").replace(". ", ", ");
    let room = 58 - what.chars().count();
    if of.chars().count() <= room { format!("{what} {of}") } else { format!("{what} {}…", of.chars().take(room).collect::<String>().trim_end()) }
}

fn said_branch(t: &Task) -> Option<String> {
    match crate::board::parse_land(t.land.as_deref()?) {
        crate::board::Land::Branch(b) => Some(b),
        _ => None,
    }
}

fn still_ahead(repo: &Path, branch: &str, going: bool) -> bool {
    let git = |args: &[&str]| crate::board::git(repo, args);
    let at = [format!("refs/remotes/origin/{branch}"), format!("refs/heads/{branch}")].into_iter().find(|r| git(&["show-ref", "--verify", "--quiet", r]).is_some());
    let main = ["origin/HEAD", "origin/main", "origin/master", "main", "master"].into_iter().find(|r| git(&["rev-parse", "--verify", "--quiet", r]).is_some());
    let Some(at) = at else { return going };
    main.is_none_or(|m| git(&["merge-base", "--is-ancestor", &at, m]).is_none())
}

impl Up {
    pub fn now() -> Up {
        Up { since: now_ms(), asked: now_ms() }
    }
}

fn shows(changes: &[tessel_proto::task::FileStat]) -> bool {
    changes.iter().any(|f| [".svelte", ".tsx", ".jsx", ".vue", ".css", ".scss", ".html", ".astro"].iter().any(|e| f.path.ends_with(e)))
}

impl Hub {
    fn knobs(&self, session: SessionId) -> std::path::PathBuf {
        self.cfg.paths.home.join("knobs").join(format!("{session}.json"))
    }

    fn knobs_now(&self, session: SessionId) -> Option<Value> {
        let at = self.knobs(session);
        let small = std::fs::metadata(&at).is_ok_and(|m| m.is_file() && m.len() <= MOST_KNOBS);
        let v: Value = small.then(|| std::fs::read(&at).ok()).flatten().and_then(|b| serde_json::from_slice(&b).ok())?;
        let any = !list(&v["versions"]).is_empty() || !list(&v["controls"]).is_empty();
        any.then_some(v)
    }

    pub(super) fn page_asked(&mut self, session: SessionId, v: Value) -> Value {
        if !self.sessions.contains_key(&session) {
            return json!({"gone": true});
        }
        if v["do"] == "wake" && !self.has_place(session) {
            return json!({});
        }
        let now = now_ms();
        let p = self.pages.entry(session).or_default();
        (p.seen, p.opened) = (now, true);
        self.place_wakes(session);
        let p = self.pages.entry(session).or_default();
        if v["pick"].is_object() {
            p.pick = v["pick"].clone();
        }
        let error = match v["do"].as_str() {
            Some("say") => self.page_said(session, &v).err(),
            Some("done") if self.has_place(session) => self.place_over(session).err(),
            Some("done") => {
                self.page_over(session);
                None
            }
            _ => None,
        };
        let mut state = self.page_state(session);
        if let Some(e) = error {
            state["error"] = e.into();
        }
        state
    }

    pub(super) fn page_seen(&self, session: SessionId) -> Millis {
        self.pages.get(&session).map_or(0, |p| p.seen)
    }

    fn page_state(&self, session: SessionId) -> Value {
        let Some(live) = self.sessions.get(&session) else { return json!({"gone": true}) };
        let working = live.state.turn_open();
        let task = self.task_of(session).and_then(|id| self.tasks.get(&id));
        let look = working.then(|| tessel_proto::look::look_at("", live.state.items()));
        let page = self.pages.get(&session);
        let asks: Vec<Value> = page.iter().flat_map(|p| &p.asks).rev().take(6).map(|a| json!({"id": a.id, "text": a.text, "done": a.done, "ms": if a.done { a.took } else { now_ms().saturating_sub(a.at) }, "files": a.files, "answer": a.answer, "failed": a.failed})).collect();
        json!({
            "title": task.map_or_else(|| live.state.meta.goal.clone(), |t| t.title.clone()),
            "working": working,
            "tool": look.as_ref().and_then(|l| l.tool.clone()),
            "running": look.as_ref().is_some_and(|l| l.running),
            "input": look.map(|l| l.input),
            "saying": last_words(live.state.items()).filter(|_| working).map(|t| cut(&json!(t), 240)),
            "asks": asks,
            "knobs": self.knobs_now(session),
            "ends": task.filter(|t| !t.plan && !t.walk).map(|t| tessel_proto::task::land_word(&self.finishes(t))),
            "left": task.filter(|t| hands_on(&t.spec) || page.is_some_and(|p| p.done)).and_then(|t| match t.state {
                TaskState::Landed => Some("in"),
                TaskState::Dropped => Some("none"),
                TaskState::Review => Some("ready"),
                _ => None,
            }),
            "over": page.is_some_and(|p| p.done) || task.is_some_and(|t| t.state != TaskState::Running && hands_on(&t.spec)),
        })
    }

    fn page_said(&mut self, session: SessionId, v: &Value) -> Result<(), String> {
        let (said, mut full) = told(v).ok_or("say what to change")?;
        let first = self.pages.get(&session).is_none_or(|p| p.asks.is_empty());
        if first && !self.has_place(session) {
            let at = self.knobs(session);
            if let Some(dir) = at.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            full.push_str(&how(&at));
        }
        match self.task_of(session) {
            Some(id) => self.task_changed_from_page(&id, session, &said, full)?,
            None => {
                self.send_user(session, Uuid::new_v4(), full, Vec::new()).map_err(|e| e.message)?;
            }
        }
        self.page_asks(session, &said);
        Ok(())
    }

    fn page_asks(&mut self, session: SessionId, said: &str) {
        let from = self.app_folder(session).and_then(|(dir, _)| head(Path::new(&dir)));
        let p = self.pages.entry(session).or_default();
        (p.done, p.settled) = (false, false);
        let id = p.asks.last().map_or(1, |a| a.id + 1);
        p.asks.push(Said { id, text: shortened(said, 160), done: false, at: now_ms(), took: 0, from, files: None, answer: None, failed: false });
        let over = p.asks.len().saturating_sub(KEPT_ASKS);
        p.asks.drain(..over);
    }

    pub(super) fn page_turned(&mut self, session: SessionId) {
        let Some((dir, _)) = self.app_folder(session) else { return };
        let Some(live) = self.sessions.get(&session) else { return };
        let Some(p) = self.pages.get_mut(&session) else { return };
        let now = now_ms();
        let answer = last_words(live.state.items()).map(|t| shortened(&t, ANSWER));
        let failed = matches!(live.state.run_state(now), tessel_proto::RunState::Errored | tessel_proto::RunState::Limited { .. });
        for a in p.asks.iter_mut().filter(|a| !a.done) {
            a.files = a.from.as_deref().and_then(|from| files_since(Path::new(&dir), from));
            (a.done, a.took, a.answer, a.failed) = (true, now.saturating_sub(a.at), answer.clone(), failed);
        }
    }

    fn place_over(&mut self, session: SessionId) -> Result<(), String> {
        let Some(p) = self.pages.get(&session).filter(|p| p.asks.last().is_some_and(|a| a.text != FINISHED || a.done)) else { return Ok(()) };
        let mut ask = "They're done on the page. Finish it: commit what isn't, run the light checks that cover the change, then push it and open its pull request, or do what they said should happen with it. Answer in a line or two with the link.".to_owned();
        if let Some(knobs) = Some(self.knobs(session)).filter(|k| k.exists()) {
            let pick = chosen(&p.pick);
            let keep = if pick.is_empty() { "They never said which version or values to keep: keep the first of each".to_owned() } else { format!("They left it on {pick}: write that in for good") };
            ask.push_str(&format!(" Before that: {keep}, and take out the other versions, everything that reads tessel's values, and {}.", knobs.display()));
        }
        self.send_user(session, Uuid::new_v4(), ask, Vec::new()).map_err(|e| e.message)?;
        self.page_asks(session, FINISHED);
        Ok(())
    }

    fn page_over(&mut self, session: SessionId) {
        let own = self.task_of(session).and_then(|id| self.tasks.get(&id)).is_some_and(|t| hands_on(&t.spec));
        let p = self.pages.entry(session).or_default();
        if p.asks.is_empty() && !own {
            return;
        }
        p.done = true;
        self.page_moves_on(session);
    }

    pub(super) fn at_page(&self, session: SessionId) -> bool {
        let Some(t) = self.task_of(session).and_then(|id| self.tasks.get(&id)) else { return false };
        if t.state != TaskState::Running {
            return false;
        }
        let own = hands_on(&t.spec);
        let since = self.state_since.get(&t.id).copied().unwrap_or(t.updated_ms);
        let waited = |from: Millis, most: Millis| now_ms().saturating_sub(from) < most;
        match self.pages.get(&session) {
            Some(p) if p.done => !p.settled,
            Some(p) if !p.asks.is_empty() || (own && p.opened) => waited(p.seen, AWAY) || !p.settled && !p.asks.is_empty(),
            _ => own && waited(since, UNOPENED),
        }
    }

    fn page_moves_on(&mut self, session: SessionId) {
        if self.sessions.get(&session).is_none_or(|l| l.state.turn_open()) {
            return;
        }
        let Some(id) = self.task_of(session) else { return };
        let Some(t) = self.tasks.get(&id).filter(|t| t.state == TaskState::Running).cloned() else { return };
        if hands_on(&t.spec) && (t.only_open().is_some() || self.untouched(session)) {
            self.page_unchanged(&id, session);
            return;
        }
        let p = self.pages.entry(session).or_default();
        if p.settled {
            self.task_turn_ended(session);
            return;
        }
        p.settled = true;
        let pick = chosen(&p.pick);
        let mut ask = "They're done on the page. Leave the change ready to be checked: commit what isn't, and finish with a short description of everything you changed from the page, for someone who wasn't here.".to_owned();
        if self.knobs(session).exists() {
            let keep = if pick.is_empty() { "They never said which version or values to keep: keep the first of each".to_owned() } else { format!("They left it on {pick}: write that in for good") };
            ask.push_str(&format!(" {keep}, and take out the other versions, everything that reads tessel's values, and {}.", self.knobs(session).display()));
        }
        if !self.tell_agent(session, ask) {
            self.task_turn_ended(session);
        }
    }

    pub(super) fn untouched(&self, session: SessionId) -> bool {
        let Some(cwd) = self.sessions.get(&session).map(|l| l.state.meta.cwd.clone()) else { return false };
        let git = |args: &[&str]| crate::board::git(Path::new(&cwd), args).map(|s| s.trim().to_owned());
        let Some(on) = git(&["branch", "--show-current"]).filter(|b| !b.is_empty()) else { return false };
        let (ours, pushed) = (format!("--exclude={on}"), format!("--exclude=*/{on}"));
        git(&["status", "--porcelain"]).is_some_and(|s| s.is_empty()) && git(&["rev-list", "-n", "1", "HEAD", "--not", &ours, "--branches", &pushed, "--remotes"]).is_some_and(|s| s.is_empty())
    }

    pub(super) fn page_unchanged(&mut self, id: &str, session: SessionId) {
        self.pages.remove(&session);
        self.note(id, "tessel", "nothing was changed from its page");
        self.drop_task(id, super::flow::Fact::new(Kind::Dropped, "nothing was changed from its page"));
        self.task_saved(id);
    }

    fn pages_shut_tick(&mut self) {
        let (now, linger) = (now_ms(), self.cfg.page_linger.as_millis() as Millis);
        let over: Vec<(String, SessionId)> = self
            .tasks
            .values()
            .filter(|t| t.tweaks.is_some() && t.state.finished() && !self.pages_shut.contains(&t.id) && now.saturating_sub(t.updated_ms) >= linger)
            .filter_map(|t| Some((t.id.clone(), t.session?)))
            .filter(|(_, s)| self.sessions.get(s).is_none_or(|l| !l.state.turn_open()))
            .collect();
        if over.is_empty() {
            return;
        }
        let mut whose = HashSet::new();
        for (id, session) in over {
            if let Some(agent) = self.sessions.get(&session).and_then(|l| l.agent.as_ref()) {
                agent.kill();
            }
            self.pages_shut.insert(id);
            whose.insert(session);
        }
        let mut known = self.known_procs();
        known.live.retain(|s, _| !whose.contains(s));
        tokio::task::spawn_blocking(move || {
            for p in crate::procs::list(&known).0.iter().filter(|p| p.session.is_some_and(|s| whose.contains(&s))) {
                let _ = crate::procs::stop(&known, p.pid, false);
            }
        });
    }

    pub(super) fn pages_tick(&mut self) {
        self.openings_tick();
        self.tweaks_tick();
        self.pages_shut_tick();
        self.places_tick();
        let now = now_ms();
        let due: Vec<SessionId> = self
            .tasks
            .values()
            .filter(|t| t.state == TaskState::Running && !self.placed.contains_key(&t.id))
            .filter_map(|t| t.session.filter(|s| hands_on(&t.spec) || self.pages.get(s).is_some_and(|p| !p.asks.is_empty())))
            .filter(|s| self.sessions.get(s).is_some_and(|l| !l.state.turn_open() && l.state.pending().is_empty()))
            .filter(|s| match self.pages.get(s) {
                Some(p) if p.opened && !p.done => now.saturating_sub(p.seen) >= AWAY,
                Some(p) if p.done => true,
                _ => !self.at_page(*s),
            })
            .collect();
        for s in due {
            self.page_moves_on(s);
        }
        let there = &self.sessions;
        self.pages.retain(|s, _| there.contains_key(s));
    }

    pub(super) fn tweak_of(&self, id: &str) -> Option<&Task> {
        self.tasks.values().find(|t| t.tweaks.as_deref() == Some(id) && !t.state.finished() && !builds(&t.spec))
    }

    pub(super) fn tweak(&mut self, id: &str, by: Option<SessionId>, see: &str) -> Result<String, RpcError> {
        let open = self.tweak_of(id).map(|t| t.id.clone());
        let made = self.tweak_made(id, None, see)?;
        if let Some(t) = self.tasks.get_mut(&made).filter(|_| by.is_some() && open.as_ref() != Some(&made)) {
            t.filed_by = by;
            self.tweaks_up.insert(made.clone(), Up::now());
            self.task_saved(&made);
        }
        Ok(made)
    }

    pub(super) fn first_look(&mut self, id: &str, before: &[tessel_proto::task::FileStat]) {
        let Some(t) = self.tasks.get(id).filter(|t| t.state == TaskState::Running && t.tweaks.is_none() && !t.plan && !t.walk && !hands_on(&t.spec) && !builds(&t.spec) && !shows(before) && shows(&t.changes)) else { return };
        if t.filed_by.is_none_or(|by| !self.is_foreman(by)) || t.notes.iter().any(|n| n.by == "tessel" && n.text == FIRST_LOOK) {
            return;
        }
        self.note(id, "tessel", FIRST_LOOK.to_owned());
        self.tweaks_up.insert(id.to_owned(), Up { since: now_ms(), asked: 0 });
        self.task_saved(id);
    }

    fn tweaks_tick(&mut self) {
        let now = now_ms();
        let every = |id: &String| if self.tasks.get(id).is_some_and(|t| t.tweaks.is_none() && !builds(&t.spec)) { LOOK_EVERY } else { ASK_EVERY };
        let due: Vec<String> = self.tweaks_up.iter().filter(|(id, u)| now.saturating_sub(u.asked) >= every(id)).map(|(id, _)| id.clone()).collect();
        for id in due {
            if self.tasks.get(&id).is_some_and(|t| builds(&t.spec)) {
                if let Some(u) = self.tweaks_up.get_mut(&id) {
                    u.asked = now;
                }
                self.build_tick(&id);
                continue;
            }
            let Some(t) = self.tasks.get(&id).filter(|t| !t.state.finished()) else {
                self.tweaks_up.remove(&id);
                continue;
            };
            let session = t.session.filter(|s| self.sessions.contains_key(s));
            if let Some(u) = self.tweaks_up.get_mut(&id) {
                u.asked = now;
            }
            if let Some((at, fleet)) = self.placed.get(&id).cloned().zip(self.fleet.clone()) {
                let (answer, heard) = tokio::sync::oneshot::channel();
                let _ = fleet.send(crate::workers::Cmd::Link { worker: at.worker, remote: at.remote, port: None, close: false, edits: true, see: String::new(), answer });
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let result = match heard.await {
                        Ok(Ok(Response::AppLink { url: Some(url), running: true, apps, .. })) => Ok((url, apps)),
                        Ok(Err(e)) => Err(e),
                        _ => Err("its app isn't answering yet".into()),
                    };
                    let _ = tx.send(HubMsg::TweakUp { task: id, result });
                });
            } else if let Some(session) = session {
                self.find_app(super::door_state::Asked { client: super::tasks::NOBODY, id: 0, session, may_start: true, edits: true, tell: Some(id) }, None);
            }
        }
    }

    pub(super) fn tweak_up(&mut self, id: &str, result: Result<(String, Vec<String>), String>) {
        let Some(since) = self.tweaks_up.get(id).map(|u| u.since) else { return };
        let Some(t) = self.tasks.get(id).cloned() else { return };
        let first = t.tweaks.is_none() && !hands_on(&t.spec);
        let (dm, chat) = match (&result, now_ms().saturating_sub(since) > COMES_UP) {
            (Ok((url, _)), _) if first => (format!("“{}” isn't done, but <{url}|you can look at it already>. Say here what to change.", t.title), format!("“{}” is still being built, but there's a first version to look at: {url}\n\nGive them that link exactly as it is, in one line, and say it keeps changing until it's done. What they say about it goes to {} with tell.", t.title, t.id)),
            (Err(_), true) if first => {
                self.tweaks_up.remove(id);
                return;
            }
            (Ok((url, apps)), _) => (format!("<{url}|Open it> to look around and change things right on the page. Press Done there when you like it."), format!("The page for “{}” is up: {url}\n\nGive them that link exactly as it is, in one line. They change things right on it and press Done when they like it. What they tell you about how it looks goes to {} with tell, a message for each thing: it changes on that page while they watch.{}", t.title, t.id, tessel_proto::task::other_apps(apps))),
            (Err(e), true) => (format!("The page for {} didn't come up: {e}", t.title), format!("The page for “{}” didn't come up: {e}\n\nTell them in a line, and what you'd do about it.", t.title)),
            _ => return,
        };
        self.tweaks_up.remove(id);
        let Some(by) = t.filed_by.filter(|s| self.sessions.contains_key(s)) else { return };
        if self.in_a_dm(by) {
            self.slack_says(id, dm);
        } else {
            let _ = self.send_user(by, Uuid::new_v4(), chat, Vec::new());
        }
    }

    pub(super) fn tweak_made(&mut self, id: &str, download: Option<&str>, see: &str) -> Result<String, RpcError> {
        let id = self.tasks.get(id).filter(|t| t.state == TaskState::Landed).and_then(|t| t.tweaks.clone()).unwrap_or_else(|| id.to_owned());
        let going = match download {
            None => self.tweak_of(&id),
            Some(_) => self.tasks.values().find(|t| t.tweaks.as_ref() == Some(&id) && !t.state.finished() && t.state != TaskState::Review && builds(&t.spec)),
        };
        if let Some(t) = going {
            return Ok(t.id.clone());
        }
        let refuse = |why: &str| Err(RpcError::new(ErrorCode::Conflict, why.to_owned()));
        let Some(t) = self.tasks.get(&id).cloned() else { return Err(RpcError::new(ErrorCode::NotFound, format!("there's no task {id}"))) };
        if t.tweaks.is_some() && !t.state.finished() {
            return Ok(id);
        }
        let goal = t.parent.as_ref().and_then(|p| self.tasks.get(p));
        let merged = t.landed.is_some();
        if t.state == TaskState::Dropped {
            return refuse("it was dropped, so there's nothing to open");
        }
        if !t.plan && !t.state.finished() {
            return refuse(if download.is_some() { "it isn't finished: ask again when it is, or tell its agent to put what they want to download in $TESSEL_FILES" } else { "it has nothing to open yet: it hasn't started" });
        }
        let gathered = if t.plan { t.onto.clone() } else { goal.and_then(|g| g.onto.clone()) }.filter(|_| if t.plan { !merged } else { goal.is_some_and(|g| g.landed.is_none()) });
        let branch = gathered.or_else(|| said_branch(&t).or_else(|| said_branch(goal?)).filter(|b| still_ahead(Path::new(&t.repo), b, goal.unwrap_or(&t).state == TaskState::Planned))).or_else(|| t.branch.clone().filter(|_| !t.plan && !merged && t.pr.is_some()));
        let about = [t.about.clone().unwrap_or_default(), t.summary.clone().unwrap_or_default()].into_iter().map(|s| s.trim().chars().take(1500).collect::<String>()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n");
        let start = self.known_start(&id).map(|s| format!("\n\n{}", s.told())).unwrap_or_default();
        let see = tessel_proto::task::to_see(see);
        let (title, plain, spec) = match download {
            None => (named("Changes to", &t.title), format!("You change {} on the page itself, as you look at it.", t.title), format!("{}{start}{see}\n\nWhat's on it is “{}”. {about}", tessel_proto::task::HANDS_ON, t.title)),
            Some(note) => {
                let note = if note.trim().is_empty() { String::new() } else { format!("\n\nThey said: {}", note.trim()) };
                (named("Download of", &t.title), format!("You get {} as a file to open on your computer.", t.title), format!("{}{note}\n\nWhat it's for is “{}”. {about}", tessel_proto::task::BUILDS, t.title))
            }
        };
        let Response::Task { task } = self.task_create(t.repo.clone(), title, spec, Vec::new(), None, false, None, false, Vec::new())? else { return refuse("couldn't start it") };
        if let Some(made) = self.tasks.get_mut(&task.id) {
            made.tweaks = Some(id.clone());
            made.about = Some(plain);
            made.land = branch.map(|b| format!("branch:{b}"));
        }
        let _ = self.advance(&task.id, TaskState::Ready, Kind::Ready, if download.is_some() { "asked for as a download" } else { "opened to change it from its page" });
        self.task_saved(&task.id);
        self.dispatch();
        Ok(task.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_keeps_its_name_however_long_the_work_it_came_from_is_called() {
        for of in ["Shop page", "Add a /health endpoint that answers {\"ok\": true} as JSON, with a test", "why is it slow? fix it. then test"] {
            let n = named("Changes to", of);
            assert!(n.starts_with("Changes to ") && !crate::titles::wants_title(&n), "{n}");
        }
    }

    #[test]
    fn a_pick_reaches_the_agent_with_what_it_is_and_where_it_lives() {
        let v = json!({
            "text": "make this red\ninstead of green", "at": "/cart", "size": [390, 844],
            "picked": [{"what": "button “Checkout”", "component": "Checkout < Cart", "source": "src/Cart.tsx:41", "path": "main > button", "html": format!("<button>{}</button>", "x".repeat(2000))}],
            "pick": {"version": "b", "values": {"gap": 14}},
        });
        let (said, full) = told(&v).unwrap();
        assert_eq!(said, "make this red\ninstead of green");
        assert!(full.starts_with("From the page itself, at /cart (390×844):\n\nmake this red"), "{full}");
        assert!(full.contains("1. button “Checkout” · component Checkout < Cart · in src/Cart.tsx:41 · at main > button"), "{full}");
        assert!(full.contains("Showing right now: version b, gap = 14.") && full.len() < 1500, "{full}");
    }

    #[test]
    fn what_was_set_by_hand_and_what_is_kept_says_so_by_itself() {
        let tweaks = json!({"picked": [{"what": "h1"}], "tweaks": [{"of": 0, "prop": "color", "from": "#000000", "to": "#d64545"}, {"of": 0, "prop": "color", "from": "a", "to": "b"}, {"of": 0, "prop": "gap", "from": "8px", "to": "12px"}]});
        let (said, full) = told(&tweaks).unwrap();
        assert_eq!(said, "Keep my changes to color, gap");
        assert!(full.contains("- 1: color from #000000 to #d64545"), "{full}");
        let (said, full) = told(&json!({"keep": true, "pick": {"version": "a", "values": {"tone": "loud"}}})).unwrap();
        assert_eq!(said, "Keep version a, tone = loud");
        assert!(full.contains("take out the other versions"));
        assert!(told(&json!({"text": "  "})).is_none() && told(&json!({"keep": true})).is_none());
    }
}
