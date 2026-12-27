use super::*;
use std::path::Path;
use tessel_proto::AppPlace;
use tessel_proto::task::Start;

const KEPT: &str = "places.json";
const NEEDS: usize = 2;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Place {
    dir: String,
    root: String,
    #[serde(default)]
    start: Option<Start>,
    #[serde(default)]
    page: String,
    #[serde(default)]
    term: Option<TermId>,
    #[serde(skip, default = "now_ms")]
    since: Millis,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Runs {
    No,
    Yes(TermId),
    Leaving,
    Ended(TermId, i32),
}

pub(super) fn load(home: &Path) -> HashMap<SessionId, Place> {
    std::fs::read(home.join(KEPT)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

impl Hub {
    fn places_saved(&self) {
        let at = self.cfg.paths.home.join(KEPT);
        let part = at.with_extension("json.part");
        if let Ok(all) = serde_json::to_vec_pretty(&self.places)
            && let Err(e) = std::fs::write(&part, all).and_then(|()| std::fs::rename(&part, &at))
        {
            eprintln!("tesseld: keeping what's open: {e}");
        }
    }

    pub(super) fn app_folder(&self, session: SessionId) -> Option<(String, String)> {
        if let Some(p) = self.places.get(&session) {
            return Some((p.dir.clone(), p.root.clone()));
        }
        let meta = &self.sessions.get(&session)?.state.meta;
        let root = meta.worktree.as_ref().map_or_else(|| meta.cwd.clone(), |w| w.repo.clone());
        Some((meta.cwd.clone(), root))
    }

    pub(super) fn has_place(&self, session: SessionId) -> bool {
        self.places.contains_key(&session)
    }

    pub(super) fn places_known(&self) -> impl Iterator<Item = (String, SessionId)> + '_ {
        self.places.iter().map(|(s, p)| (p.dir.clone(), *s))
    }

    fn place_runs(&self, session: SessionId) -> Runs {
        let Some(id) = self.places.get(&session).and_then(|p| p.term) else { return Runs::No };
        match self.terms.get(&id).filter(|t| t.info.session == Some(session)) {
            None => Runs::No,
            Some(t) if t.info.exited.is_some() => Runs::Ended(id, t.info.exited.unwrap_or(-1)),
            Some(t) if t.closing => Runs::Leaving,
            Some(_) => Runs::Yes(id),
        }
    }

    fn own_copy(&self, session: SessionId, said: &str) -> Result<(String, String), String> {
        let copies = self.cfg.paths.workspaces.canonicalize().map_err(|_| "there are no copies here yet: make one with git worktree add first".to_owned())?;
        let dir = crate::projects::expand(said.trim());
        let dir = dir.canonicalize().map_err(|_| format!("there's no folder {}", dir.display()))?;
        if !dir.starts_with(&copies) || dir == copies {
            return Err(format!("only a copy of your own opens this way: make one with git worktree add under {}", copies.display()));
        }
        if !dir.join(".git").exists() {
            return Err(format!("{} isn't the top of a copy: give the folder git worktree add made, and say in run which folder inside it to start", dir.display()));
        }
        let theirs = |l: &Live| Path::new(&l.state.meta.cwd).canonicalize().is_ok_and(|c| c.starts_with(&dir));
        if self.sessions.iter().any(|(id, l)| *id != session && theirs(l)) {
            return Err(format!("{} belongs to another agent: make a copy of your own", dir.display()));
        }
        let root = crate::board::repo_root(&dir);
        Ok((dir.to_string_lossy().into_owned(), root.to_string_lossy().into_owned()))
    }

    pub(super) fn place_taken(&mut self, client: ClientId, session: SessionId, asked: &AppPlace, see: &str) -> Result<bool, String> {
        let own = self.asking_agent(client).is_none_or(|me| me == session);
        if !own || !self.is_foreman(session) || self.support_guard(session).is_some() {
            return Err("only the main agent opens a copy of its own this way".into());
        }
        let (dir, root) = self.own_copy(session, &asked.dir)?;
        let start = match asked.run.trim() {
            "" => super::open_state::named(&crate::setup::load(Path::new(&dir), Path::new(&root)), see),
            run => Some(Start::new(run, "").ok_or("run has to be one line")?),
        };
        let was = self.places.get(&session).cloned();
        let same = was.as_ref().is_some_and(|p| p.dir == dir && (start.is_none() || p.start == start));
        if !same {
            self.place_sleeps(session);
        }
        let kept = was.filter(|_| same);
        let page = if asked.page.trim().is_empty() { kept.as_ref().map(|p| p.page.clone()).unwrap_or_default() } else { asked.page.trim().to_owned() };
        let term = if same { kept.as_ref().and_then(|p| p.term) } else { self.places.get(&session).and_then(|p| p.term).filter(|_| self.place_runs(session) == Runs::Leaving) };
        self.places.insert(session, Place { dir, root, start: start.or_else(|| kept.and_then(|p| p.start)), page, term, since: now_ms() });
        self.places_saved();
        let _ = std::fs::create_dir_all(self.cfg.paths.home.join("knobs"));
        match self.place_runs(session) {
            Runs::Leaving => Ok(false),
            Runs::Yes(_) | Runs::Ended(..) => Ok(true),
            Runs::No => self.place_fits(session),
        }
    }

    fn place_fits(&mut self, session: SessionId) -> Result<bool, String> {
        if crate::guard::room(NEEDS) {
            return Ok(true);
        }
        let unwatched: Vec<SessionId> = self.places.keys().copied().filter(|s| *s != session && matches!(self.place_runs(*s), Runs::Yes(_)) && !self.place_in_use(*s, self.cfg.page_away / 10)).collect();
        let leaving = self.places.keys().any(|s| self.place_runs(*s) == Runs::Leaving);
        for s in &unwatched {
            self.place_sleeps(*s);
        }
        if unwatched.is_empty() && !leaving {
            return Err("this computer is short of memory right now, so an app can't run here: hand this one to a task, and its link opens in a computer of its own".into());
        }
        Ok(false)
    }

    fn place_in_use(&self, session: SessionId, within: Duration) -> bool {
        let Some(p) = self.places.get(&session) else { return false };
        let last = p.since.max(self.page_seen(session));
        self.sessions.get(&session).is_some_and(|l| l.state.turn_open()) || now_ms().saturating_sub(last) < within.as_millis() as Millis
    }

    fn place_sleeps(&mut self, session: SessionId) {
        if let Runs::Yes(id) = self.place_runs(session)
            && let Some(t) = self.terms.get_mut(&id)
        {
            t.closing = true;
            t.send(crate::term::Cmd::Hangup);
        }
    }

    pub(super) fn place_starts_with(&self, session: SessionId) -> Option<Result<(String, Start), String>> {
        let p = self.places.get(&session)?;
        let start = p.start.clone().or_else(|| super::open_state::how(None, Path::new(&p.dir), Path::new(&p.root))).map(|s| Start::new(&s.run, if p.page.is_empty() { &s.at } else { &p.page }).unwrap_or(s));
        Some(start.map(|s| (p.dir.clone(), s)).ok_or_else(|| "the repository doesn't say how to start it: give run, one line that installs what it needs and starts the app on $TESSEL_PORT".to_owned()))
    }

    pub(super) fn place_started(&mut self, session: SessionId) -> Result<(TermId, Start), String> {
        let (dir, start) = self.place_starts_with(session).ok_or("nothing is open here")??;
        match self.place_runs(session) {
            Runs::Yes(id) => return Ok((id, start)),
            Runs::Leaving => return Err("it's still stopping: ask again in a few seconds".into()),
            Runs::Ended(_, code) => {
                if let Some(p) = self.places.get_mut(&session) {
                    p.term = None;
                }
                self.places_saved();
                return Err(format!("`{}` ended with exit code {code}", start.run));
            }
            Runs::No => {}
        }
        let old: Vec<TermId> = self.terms.iter().filter(|(_, t)| t.info.session == Some(session) && t.info.exited.is_some() && t.info.command.first() == Some(&start.run)).map(|(id, _)| *id).collect();
        for id in old {
            self.forget_term(id);
        }
        let made = self.open_term(Some(session), dir, vec![start.run.clone()], 120, 40, true).map_err(|e| e.message)?;
        if let Some(p) = self.places.get_mut(&session) {
            p.term = Some(made.id);
        }
        self.places_saved();
        Ok((made.id, start))
    }

    pub(super) fn place_wakes(&mut self, session: SessionId) {
        if self.has_place(session) && self.place_runs(session) == Runs::No && matches!(self.place_fits(session), Ok(true)) {
            let _ = self.place_started(session);
        }
    }

    pub(super) fn places_tick(&mut self) {
        let gone: Vec<SessionId> = self.places.iter().filter(|(s, p)| !self.sessions.contains_key(s) || !Path::new(&p.dir).is_dir()).map(|(s, _)| *s).collect();
        for s in &gone {
            self.place_sleeps(*s);
            if let Some(p) = self.places.remove(s) {
                self.ports.release(&p.dir);
            }
        }
        if !gone.is_empty() {
            self.places_saved();
        }
        let left: Vec<SessionId> = self.places.keys().copied().filter(|s| matches!(self.place_runs(*s), Runs::Yes(_)) && !self.place_in_use(*s, self.cfg.page_away)).collect();
        for s in left {
            self.place_sleeps(s);
        }
    }
}
