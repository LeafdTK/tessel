use super::door_state::{listening, starts_with};
use super::*;
use std::path::Path;
use tessel_proto::task::{PAGE_UP, Start, Task, TaskEventKind as Kind, TaskState, hands_on};

const ASK_EVERY: Millis = 1000;
const LEAVES: Millis = 8000;
const GIVES_UP: Millis = 4 * 60 * 1000;
const START: &str = "start";
const WEB: [&str; 15] = ["vite", "next", "astro", "nuxt", "react-router", "remix", "webpack", "parcel", "gatsby", "ng ", "svelte-kit", "rsbuild", "http-server", "docusaurus", "vitepress"];

const GET_UP: &str = "Get it running now, on $TESSEL_PORT and kept up, with live reload if it has it: [scripts.run.dev] in .tessel/settings.toml says how when it's there. Start the one app that shows the work named above: for a component library that's its docs or gallery, not the product that uses it. Change nothing in the code for that. Once it answers, write how to $TESSEL_SHOTS/start, so next time it opens without you: on the first line the one command that starts it from a fresh checkout, its install step included, on the second the path of the page to look at. Then, if they haven't said what to change yet, stop with one line.";

pub struct Opening {
    term: Option<TermId>,
    run: String,
    since: Millis,
    asked: Millis,
    state: Stage,
    leaving: Option<TermId>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Coming,
    Up,
    Agent,
}

fn guess(ws: &Path) -> Option<Start> {
    let there = |f: &str| ws.join(f).is_file();
    if !there("package.json") {
        return there("index.html").then(|| Start::new("exec python3 -m http.server $TESSEL_PORT --bind 127.0.0.1", "")).flatten();
    }
    let package: serde_json::Value = serde_json::from_slice(&std::fs::read(ws.join("package.json")).ok()?).ok()?;
    if !package["workspaces"].is_null() || ["pnpm-workspace.yaml", "turbo.json", "nx.json", "lerna.json"].iter().any(|f| there(f)) {
        return None;
    }
    let script = ["dev", "start"].into_iter().find(|s| package["scripts"][s].as_str().is_some_and(|c| WEB.iter().any(|w| format!("{c} ").contains(w))))?;
    let (install, with) = match () {
        () if there("pnpm-lock.yaml") => ("pnpm install --frozen-lockfile --prefer-offline", "pnpm"),
        () if there("yarn.lock") => ("yarn install", "yarn"),
        () if there("bun.lock") || there("bun.lockb") => ("bun install", "bun"),
        () if there("package-lock.json") => ("npm ci --prefer-offline --no-audit --no-fund", "npm"),
        () => ("npm install --prefer-offline --no-audit --no-fund", "npm"),
    };
    Start::new(&format!("export PORT=$TESSEL_PORT; {install} && exec {with} run {script}"), "")
}

pub(super) fn how(task: Option<&Task>, ws: &Path, root: &Path) -> Option<Start> {
    let held = crate::held::of(ws).or_else(|| crate::held::of(root)).is_some();
    let named = |t: &Task| tessel_proto::task::wants_to_see(&t.spec).and_then(|see| named(&crate::setup::load(ws, root), see));
    let known = task.filter(|_| !held).and_then(|t| t.starts.clone().or_else(|| named(t)).or_else(|| Start::in_page(&t.spec)));
    let serve = || crate::rules::config(ws).serve.or_else(|| crate::rules::config(root).serve);
    known
        .or_else(|| starts_with(&crate::setup::load(ws, root), serve().as_deref()).map(|run| Start { run, at: String::new() }))
        .or_else(|| guess(ws).filter(|_| !held))
}

fn named(scripts: &tessel_proto::WorkspaceScripts, see: &str) -> Option<Start> {
    let plain = |w: &str| w.to_lowercase().trim_end_matches('s').to_owned();
    let words: Vec<String> = see.split(|c: char| !c.is_alphanumeric() && c != '-').filter(|w| !w.is_empty()).map(plain).collect();
    let mut said: Vec<&tessel_proto::ScriptAction> = scripts.actions.iter().filter(|a| an_app(&a.id) && words.contains(&plain(&a.id))).collect();
    said.sort_by_key(|a| super::door_state::is_dev(&a.id));
    said.first().and_then(|a| Start::new(&a.command, ""))
}

fn an_app(id: &str) -> bool {
    let id = id.to_lowercase();
    !["test", "lint", "build", "check", "format", "fmt", "type", "e2e", "clean", "deploy", "release", "migrate", "seed"].iter().any(|w| id.contains(w))
}

pub(super) fn at_page(url: String, at: &str) -> String {
    match url.split_once("/?") {
        Some((host, key)) if !at.is_empty() => format!("{host}{at}{}{key}", if at.contains('?') { '&' } else { '?' }),
        _ => url,
    }
}

fn latest<'a>(of: impl Iterator<Item = &'a Task>) -> Option<Start> {
    of.filter(|t| t.starts.is_some()).max_by_key(|t| t.updated_ms).and_then(|t| t.starts.clone())
}

impl Hub {
    pub(super) fn known_start(&self, id: &str) -> Option<Start> {
        let t = self.tasks.get(id)?;
        let pages = |of: &str| latest(self.tasks.values().filter(|p| p.tweaks.as_deref() == Some(of)));
        let steps = |goal: &str| latest(self.tasks.values().filter(|s| s.parent.as_deref() == Some(goal) && s.state == TaskState::Landed));
        let goal = t.parent.as_deref();
        t.starts.clone().or_else(|| pages(id)).or_else(|| if t.plan { steps(id) } else { goal.and_then(|g| pages(g).or_else(|| steps(g))) })
    }

    pub(super) fn starts_now(&mut self, id: &str, session: SessionId) {
        let at = self.agent_shots(session).join(START);
        let small = std::fs::metadata(&at).is_ok_and(|m| m.is_file() && m.len() <= 4096);
        let Some(said) = small.then(|| std::fs::read_to_string(&at).ok()).flatten().and_then(|s| Start::read(&s)) else { return };
        if let Some(t) = self.tasks.get_mut(id).filter(|t| t.starts.as_ref() != Some(&said)) {
            t.starts = Some(said);
            self.task_saved(id);
        }
    }

    fn unopened(&self, session: SessionId) -> Option<&Task> {
        let live = self.sessions.get(&session).filter(|l| l.state.items().is_empty() && !l.state.turn_open())?;
        self.tasks.values().find(|t| t.session == Some(live.state.meta.id) && t.state == TaskState::Running && hands_on(&t.spec))
    }

    pub(super) fn being_set_up(&self, session: SessionId) -> bool {
        self.after_setup.values().any(|w| w.1 == session)
    }

    pub(super) fn coming_up(&self, session: SessionId) -> bool {
        self.being_set_up(session) || self.openings.get(&session).is_some_and(|o| o.state == Stage::Coming)
    }

    pub(super) fn with_its_brief(&self, session: SessionId, text: String) -> String {
        let Some(t) = self.unopened(session) else { return text };
        let up = match self.openings.get(&session) {
            Some(o) if o.state != Stage::Agent => format!("It's running already: tessel started it with `{}`, in a terminal of its own. Leave it up, and start it again only if it stops. If they want to see another app of this repository, start that one in its place on the same port, and write how to $TESSEL_SHOTS/start: the command on the first line, the path to look at on the second.", o.run),
            Some(o) if !o.run.is_empty() => format!("{GET_UP}\n\nTessel tried `{}` and nothing answered: find out why.", o.run),
            _ => GET_UP.to_owned(),
        };
        let first = if text.is_empty() { String::new() } else { format!("\n\nTheir first message:\n\n{text}") };
        format!("{}\n\n{up}{first}", self.brief_of(t))
    }

    pub(super) fn open_page(&mut self, session: SessionId) {
        let Some(id) = self.unopened(session).map(|t| t.id.clone()).filter(|_| !self.openings.contains_key(&session) && !self.being_set_up(session)) else { return };
        let now = now_ms();
        let mut o = Opening { term: None, run: String::new(), since: now, asked: 0, state: Stage::Coming, leaving: None };
        match self.app_started(session) {
            Ok((term, start)) => {
                if let Some(t) = self.tasks.get_mut(&id).filter(|t| t.starts.is_none() && tessel_proto::task::wants_to_see(&t.spec).is_some()) {
                    t.starts = Some(start.clone());
                }
                self.record(&id, Kind::Started, format!("starting its app: {}", start.run));
                (o.term, o.run) = (Some(term), start.run);
                self.openings.insert(session, o);
            }
            Err(_) => {
                self.openings.insert(session, o);
                self.agent_opens(&id, session, "nothing says how its app starts: its agent finds out");
            }
        }
        self.task_saved(&id);
    }

    pub(super) fn apps_beside(&self, session: SessionId, shown: Option<&Start>) -> Vec<String> {
        let Some(live) = self.sessions.get(&session) else { return Vec::new() };
        let cwd = Path::new(&live.state.meta.cwd);
        let root = live.state.meta.worktree.as_ref().map_or(cwd, |w| Path::new(&w.repo));
        crate::setup::load(cwd, root).actions.iter().filter(|a| an_app(&a.id) && shown.is_none_or(|s| s.run != a.command)).map(|a| a.id.clone()).collect()
    }

    pub(super) fn other_app(&mut self, client: ClientId, page: Option<&str>, see: &str) -> Option<Response> {
        let id = page?.to_owned();
        let t = self.tasks.get(&id).filter(|t| hands_on(&t.spec) && t.state == TaskState::Running)?;
        if let Some((at, fleet)) = self.placed.get(&id).cloned().zip(self.fleet.clone()) {
            let by = self.asking_agent(client)?;
            let (answer, _) = tokio::sync::oneshot::channel();
            let _ = fleet.send(crate::workers::Cmd::Link { worker: at.worker, remote: at.remote, port: None, close: false, edits: true, see: see.to_owned(), answer });
            self.tweaks_up.insert(id.clone(), super::page_state::Up::now());
            if let Some(t) = self.tasks.get_mut(&id) {
                t.filed_by = Some(by);
            }
            return Some(Response::AppLink { url: None, task: Some(id), port: 0, running: false, apps: Vec::new() });
        }
        let session = t.session?;
        if self.being_set_up(session) || self.openings.get(&session).is_none_or(|o| o.state == Stage::Agent) {
            return None;
        }
        let live = self.sessions.get(&session)?;
        let cwd = Path::new(&live.state.meta.cwd);
        let root = live.state.meta.worktree.as_ref().map_or(cwd, |w| Path::new(&w.repo));
        let start = named(&crate::setup::load(cwd, root), see)?;
        let was = self.openings[&session].run.clone();
        if was == start.run {
            return None;
        }
        let leaving = self.running_it(session, &was);
        if let Some(t) = leaving.and_then(|t| self.terms.get_mut(&t)) {
            t.closing = true;
            t.send(crate::term::Cmd::Hangup);
        }
        self.record(&id, Kind::Started, format!("showing another of its apps: {}", start.run));
        self.openings.insert(session, Opening { term: None, run: start.run.clone(), since: now_ms(), asked: 0, state: Stage::Coming, leaving });
        if let Some(t) = self.tasks.get_mut(&id) {
            t.starts = Some(start);
        }
        self.task_saved(&id);
        None
    }

    fn agent_opens(&mut self, id: &str, session: SessionId, why: &str) {
        if let Some(o) = self.openings.get_mut(&session) {
            o.state = Stage::Agent;
        }
        self.record(id, Kind::Started, why);
        let brief = self.with_its_brief(session, String::new());
        if let Err(e) = self.send_as_is(session, Uuid::new_v4(), brief, Vec::new()) {
            self.hold(id, tessel_proto::task::FailureClass::Infra, format!("its agent couldn't be started: {}", e.message));
        }
    }

    pub(super) fn openings_tick(&mut self) {
        let sessions = &self.sessions;
        self.openings.retain(|s, _| sessions.contains_key(s));
        let new: Vec<SessionId> = self.tasks.values().filter(|t| t.state == TaskState::Running && hands_on(&t.spec) && !self.placed.contains_key(&t.id)).filter_map(|t| t.session).filter(|s| !self.openings.contains_key(s)).collect();
        for s in new {
            self.open_page(s);
        }
        let now = now_ms();
        let due: Vec<SessionId> = self.openings.iter().filter(|(_, o)| o.state == Stage::Coming && now.saturating_sub(o.asked) >= ASK_EVERY).map(|(s, _)| *s).collect();
        for session in due {
            let Some(id) = self.task_of(session) else { continue };
            let o = &self.openings[&session];
            let gone = |t: TermId| self.terms.get(&t).is_none_or(|t| t.info.exited.is_some());
            if o.term.is_none() {
                if o.leaving.is_some_and(|t| !gone(t)) && now.saturating_sub(o.since) < LEAVES {
                    continue;
                }
                let term = self.app_started(session).ok().map(|(t, _)| t);
                if let Some(o) = self.openings.get_mut(&session) {
                    (o.term, o.leaving) = (term, None);
                }
                if term.is_some() {
                    continue;
                }
            }
            let o = &self.openings[&session];
            let ended = o.term.is_none_or(|t| self.terms.get(&t).is_none_or(|t| t.info.exited.is_some()));
            let late = now.saturating_sub(o.since) >= GIVES_UP;
            if (ended || late) && self.unopened(session).is_none() {
                self.record(&id, Kind::Started, "its app didn't come up");
                if let Some(o) = self.openings.get_mut(&session) {
                    o.state = Stage::Up;
                }
                self.task_saved(&id);
                continue;
            }
            if ended || late {
                self.agent_opens(&id, session, if ended { "its app didn't start: its agent finds out why" } else { "its app isn't answering: its agent finds out why" });
                self.task_saved(&id);
                continue;
            }
            if let Some(o) = self.openings.get_mut(&session) {
                o.asked = now;
            }
            let Some(cwd) = self.sessions.get(&session).map(|l| l.state.meta.cwd.clone()) else { continue };
            let (block, known, tx) = (self.ports.of(&cwd), self.known_procs(), self.tx.clone());
            tokio::spawn(async move {
                if listening(block, known, session).await.is_some() {
                    let _ = tx.send(HubMsg::PageUp { session });
                }
            });
        }
    }

    pub(super) fn page_up(&mut self, session: SessionId) {
        let Some(o) = self.openings.get_mut(&session).filter(|o| o.state == Stage::Coming) else { return };
        o.state = Stage::Up;
        let took = now_ms().saturating_sub(o.since) / 1000;
        if let Some(id) = self.task_of(session) {
            if self.tasks.get(&id).is_some_and(|t| t.only_open() == Some(false)) {
                self.note(&id, "tessel", PAGE_UP);
            }
            self.record(&id, Kind::Started, format!("{PAGE_UP}, {took} s after it was started"));
            self.task_saved(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_website_says_how_it_starts_and_a_repository_of_many_apps_doesnt() {
        let dir = tempfile::tempdir().unwrap();
        let put = |f: &str, s: &str| std::fs::write(dir.path().join(f), s).unwrap();
        let run = || guess(dir.path()).map(|s| s.run);
        assert_eq!(run(), None);
        put("index.html", "<h1>hi</h1>");
        assert!(run().unwrap().contains("http.server"));
        put("package.json", r#"{"scripts": {"dev": "tsc --watch"}}"#);
        assert_eq!(run(), None, "watching files isn't a website");
        put("package.json", r#"{"scripts": {"dev": "vite dev", "start": "vite preview"}}"#);
        assert!(run().unwrap().ends_with("npm install --prefer-offline --no-audit --no-fund && exec npm run dev"));
        put("pnpm-lock.yaml", "");
        assert!(run().unwrap().ends_with("&& exec pnpm run dev"));
        put("pnpm-workspace.yaml", "");
        assert_eq!(run(), None, "which of its apps they mean is a guess");
    }

    #[test]
    fn the_app_they_name_is_picked_before_the_usual_one() {
        let run = |id: &str| tessel_proto::ScriptAction { id: id.into(), command: format!("run {id}"), icon: None, default: false };
        let scripts = tessel_proto::WorkspaceScripts { setup: None, archive: None, actions: vec![run("dev"), run("docs"), run("test")], copy: vec![], concurrent: true, from: vec![] };
        let pick = |see: &str| named(&scripts, see).map(|s| s.run);
        assert_eq!(pick("a dev link to the component library's Docs").as_deref(), Some("run docs"));
        assert_eq!(pick("the dev app").as_deref(), Some("run dev"));
        assert_eq!(pick("run the test"), None, "tests aren't an app");
        assert_eq!(pick("the library"), None);
    }

    #[test]
    fn a_link_opens_on_the_page_the_work_is_on() {
        let url = || "https://sb-x.vercel.run/?tessel=k".to_owned();
        assert_eq!(at_page(url(), ""), url());
        assert_eq!(at_page(url(), "/library"), "https://sb-x.vercel.run/library?tessel=k");
        assert_eq!(at_page(url(), "/library?tab=1"), "https://sb-x.vercel.run/library?tab=1&tessel=k");
    }
}
